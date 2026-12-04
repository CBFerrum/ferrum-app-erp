//! Stored value a customer holds, used without a code (S3-3, design/S3-subscriptions.md 2.2.6, F14): their own
//! balance or session pack pays their invoice, a credit note goes back onto it, and an invoice lists what can pay it,
//! against a real PostgreSQL (`FERRUM_ERP_SV_HELD_TEST_DATABASE_URL`, default `ferrum_erp_sv_held_test`; reset first).

mod common;
use common::*;
use ferrum_app_erp::stored_value;
use ferrum_kernel::capability::Invocation;
use ferrum_kernel::{Ctx, Error};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

#[test]
fn held_stored_value_pays_without_a_code() {
    run(scenario());
}

fn n(s: &str) -> Decimal {
    s.parse().unwrap()
}

async fn scenario() {
    let t = T::boot(url("FERRUM_ERP_SV_HELD_TEST_DATABASE_URL", "ferrum_erp_sv_held_test"), |_, _| {}).await;
    let admin = t.ctx.clone();
    let c = t.company.clone();
    let current = t.find_one("Account", json!({"account_name": "Current Liabilities", "company": c})).await["id"].clone();
    let liability =
        t.insert("Account", json!({"account_name": "Store Credit", "company": c, "parent_account": current, "root_type": "Liability"})).await["id"].clone();
    let packs =
        t.insert("Account", json!({"account_name": "Prepaid Packages", "company": c, "parent_account": current, "root_type": "Liability"})).await["id"].clone();
    let (income, goodwill) = (t.account("Other Income").await, t.account("Administrative Expenses").await);
    let group = t.find_one("ItemGroup", json!({"group_name": "Services"})).await["id"].clone();
    let nos = t.find_one("Uom", json!({"uom_name": "Nos"})).await["id"].clone();
    let item = |code: &str, rate: &str, extra: Value| {
        let mut v = json!({"item_code": code, "item_name": code, "item_group": group, "stock_uom": nos, "is_stock_item": false, "standard_rate": rate});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let t = &t;
        async move { t.insert("Item", v).await["id"].clone() }
    };
    let credit_kind = t
        .insert(
            "StoredValueKind",
            json!({"kind_name": "Credit", "company": c, "held_by": "Customer", "liability_account": liability, "adjustment_account": goodwill}),
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let bearer_kind =
        t.insert("StoredValueKind", json!({"kind_name": "Gift", "company": c, "liability_account": liability, "adjustment_account": goodwill})).await["id"]
            .as_str()
            .unwrap()
            .to_string();
    let yoga = item("YOGA", "100", json!({})).await;
    let other_work = item("WORK", "100", json!({})).await;
    let classes = t
        .insert(
            "StoredValueKind",
            json!({"kind_name": "Classes", "company": c, "holds": "Units", "unit_name": "class", "items": [{"item": yoga}],
                   "held_by": "Customer", "liability_account": packs, "income_account": income}),
        )
        .await["id"]
        .clone();
    let pack = item("TEN", "900", json!({"stored_value_kind": classes, "stored_value_units": "10"})).await;
    let customer = |name: &str, email: &str| {
        let t = &t;
        let v = json!({"customer_name": name, "email": email});
        async move { t.insert("Customer", v).await["id"].as_str().unwrap().to_string() }
    };
    let (ann, bob) = (customer("Ann", "ann@sv.test").await, customer("Bob", "bob@sv.test").await);
    let issue = |kind: &str, amount: &str, holder: Option<&str>, key: &str| {
        let (t, kind, amount, key) = (&t, kind.parse::<Uuid>().unwrap(), n(amount), key.to_string());
        let holder = holder.map(|h| h.parse::<Uuid>().unwrap());
        async move {
            let mut tx = t.k.db.tenant_tx(t.ctx.tenant).await.unwrap();
            let out = stored_value::issue(&t.k, &t.ctx, &mut tx, kind, amount, "goodwill", holder, None, None, &key).await.expect("issued");
            tx.commit().await.unwrap();
            out["account"].as_str().unwrap().parse::<Uuid>().unwrap()
        }
    };
    let bill = |who: &str, it: &Value, qty: &str| t.post("SalesInvoice", json!({"company": c, "customer": who, "items": [{"item": it, "qty": qty}]}));
    let gate = |ctx: &Ctx, account: Uuid, op: &str, params: Value, key: &str| {
        let inv = Invocation::new(format!("accounting.stored_value_account.{op}"), json!({"id": account.to_string(), "params": params})).key(key);
        let (k, ctx) = (t.k.clone(), ctx.clone());
        async move { k.invoke(&ctx, inv).await.map(|r| r.result) }
    };
    let balance = |a: Uuid| {
        let t = &t;
        async move { dec(&t.get("StoredValueAccount", a).await["balance"]) }
    };
    let owed = |i: &serde_json::Map<String, Value>| {
        let (t, i) = (&t, i["id"].as_str().unwrap().parse::<Uuid>().unwrap());
        async move { dec(&t.get("SalesInvoice", i).await["outstanding_amount"]) }
    };

    // ── a_held_account_pays_its_holders_invoice ──
    let anns = issue(&credit_kind, "250", Some(&ann), "i-1").await;
    let inv = bill(&ann, &other_work, "2").await;
    let r = gate(&admin, anns, "redeem_held", json!({"invoice": inv["id"]}), "r-1").await.expect("paid from Ann's credit");
    assert_eq!((dec(&r["amount"]), dec(&r["balance"])), (n("200"), n("50")), "{r:?}");
    assert_eq!(owed(&inv).await, Decimal::ZERO);

    // ── a_held_account_never_pays_another_customers_invoice (guard: the holder check) ──
    let bobs_bill = bill(&bob, &other_work, "1").await;
    let e = gate(&admin, anns, "redeem_held", json!({"invoice": bobs_bill["id"]}), "r-2").await.unwrap_err();
    assert!(format!("{e:?}").contains("it is held by another customer"), "{e:?}");
    assert_eq!(balance(anns).await, n("50"));

    // ── a_bearer_card_needs_its_code ──
    let card = issue(&bearer_kind, "100", None, "i-2").await;
    let e = gate(&admin, card, "redeem_held", json!({"invoice": bobs_bill["id"]}), "r-3").await.unwrap_err();
    assert!(format!("{e:?}").contains("a card held by the bearer is used with its code"), "{e:?}");

    // ── an_outside_person_uses_only_their_own_account ──
    let mut as_bob = ferrum_domain::util::elevated(&admin);
    as_bob.outside = true;
    as_bob.email = "bob@sv.test".into();
    let e = gate(&as_bob, anns, "redeem_held", json!({"invoice": inv["id"]}), "r-4").await.unwrap_err();
    assert!(matches!(e, Error::NotFound(_)), "another's account is not found: {e:?}");
    let bobs = issue(&credit_kind, "40", Some(&bob), "i-3").await;
    gate(&as_bob, bobs, "redeem_held", json!({"invoice": bobs_bill["id"], "amount": "40"}), "r-5").await.expect("Bob pays from his own");
    assert_eq!(owed(&bobs_bill).await, n("60"));

    // ── two_redemptions_of_the_last_unit_make_one (guard: the row lock) ──
    let bought = bill(&ann, &pack, "1").await;
    let pack_account: Uuid = t
        .sql::<(Uuid,)>(
            "select account_id from stored_value_entry where source_id = $1 and entry_type = 'issue'",
            bought["id"].as_str().unwrap().parse().unwrap(),
        )
        .await[0]
        .0;
    assert_eq!(balance(pack_account).await, n("10"));
    let nine = bill(&ann, &yoga, "9").await;
    gate(&admin, pack_account, "redeem_held", json!({"invoice": nine["id"]}), "u-1").await.expect("nine classes");
    assert_eq!(balance(pack_account).await, n("1"));
    let (one_a, one_b) = (bill(&ann, &yoga, "1").await, bill(&ann, &yoga, "1").await);
    let mut first = t.k.db.tenant_tx(admin.tenant).await.unwrap();
    t.k.invoke_tx(
        &admin,
        &mut first,
        &Invocation::new("accounting.stored_value_account.redeem_held", json!({"id": pack_account.to_string(), "params": {"invoice": one_a["id"]}})).key("u-2"),
    )
    .await
    .expect("the first takes the last class");
    let second = {
        let (k, ctx, id) = (t.k.clone(), admin.clone(), one_b["id"].clone());
        tokio::spawn(async move {
            k.invoke(
                &ctx,
                Invocation::new("accounting.stored_value_account.redeem_held", json!({"id": pack_account.to_string(), "params": {"invoice": id}})).key("u-3"),
            )
            .await
        })
    };
    assert!(holds_up(&t.k, &mut first, &second).await, "the second waits on the account's lock");
    first.commit().await.unwrap();
    assert!(second.await.unwrap().is_err(), "nothing is left for the second");
    assert_eq!(balance(pack_account).await, Decimal::ZERO);

    // ── units_pay_only_covered_lines (guard: the covered-lines rule) ──
    let more = issue(classes.as_str().unwrap(), "3", Some(&ann), "i-4").await;
    let mixed = t.post("SalesInvoice", json!({"company": c, "customer": ann, "items": [{"item": yoga, "qty": "1"}, {"item": other_work, "qty": "1"}]})).await;
    let e = gate(&admin, more, "redeem_held", json!({"invoice": mixed["id"], "units": "2"}), "u-4").await.unwrap_err();
    assert!(format!("{e:?}").contains("need 1 more"), "only the yoga line is covered: {e:?}");
    let r = gate(&admin, more, "redeem_held", json!({"invoice": mixed["id"]}), "u-5").await.expect("one class");
    assert_eq!((dec(&r["units"]), dec(&r["balance"])), (n("1"), n("2")), "{r:?}");
    assert_eq!(owed(&mixed).await, n("100"), "the other line is still owed");

    // ── refund_held_gives_units_back_once (the invoice paid in full first, so the note's credit is the customer's) ──
    let bank = t.get("Company", c.parse().unwrap()).await["default_bank_account"].clone();
    t.post("PaymentEntry", json!({"company": c, "payment_type": "Receive", "customer": ann, "bank_account": bank, "paid_amount": "100", "references": [{"invoice": mixed["id"], "allocated_amount": "100"}]}))
        .await;
    let note = t
        .post("SalesInvoice", json!({"company": c, "customer": ann, "is_return": true, "return_against": mixed["id"], "items": [{"item": yoga, "qty": "-1"}]}))
        .await;
    let e = gate(&admin, more, "refund_held", json!({"credit_note": note["id"]}), "b-1").await.unwrap_err();
    assert!(format!("{e:?}").contains("how many units come back"), "{e:?}");
    // never more units than the note returns (review 5)
    let e = gate(&admin, more, "refund_held", json!({"credit_note": note["id"], "units": "50"}), "b-0").await.unwrap_err();
    assert!(format!("{e:?}").contains("the credit note gives back at most 1 more"), "{e:?}");
    assert_eq!(balance(more).await, n("2"));
    let back = gate(&admin, more, "refund_held", json!({"credit_note": note["id"], "units": "1"}), "b-2").await.expect("back onto the pack");
    assert_eq!(dec(&back["balance"]), n("3"));
    let again = gate(&admin, more, "refund_held", json!({"credit_note": note["id"], "units": "1"}), "b-2").await.expect("the same key");
    assert_eq!(again, back, "once");
    assert!(gate(&admin, more, "refund_held", json!({"credit_note": note["id"], "units": "1"}), "b-3").await.is_err(), "nothing left on the note");
    assert_eq!(balance(more).await, n("3"));

    // ── make_refund_gives_back_the_units_the_note_returns_once (review 3): two classes paid a sale; a note returning one
    // gives back one, a second note one more, and never more than were redeemed for the sale ──
    let paid_by_pack = bill(&ann, &yoga, "2").await;
    gate(&admin, more, "redeem_held", json!({"invoice": paid_by_pack["id"]}), "u-6").await.expect("two classes");
    assert_eq!(balance(more).await, n("1"));
    let refund = |note: &serde_json::Map<String, Value>, params: Value| {
        let (t, note) = (&t, uid(note));
        async move {
            let made = t.action("SalesInvoice", note, "make_refund", params).await.expect("refund drafted");
            t.get("PaymentEntry", made["id"].as_str().unwrap().parse().unwrap()).await
        }
    };
    let one_back = || {
        t.post(
            "SalesInvoice",
            json!({"company": c, "customer": ann, "is_return": true, "return_against": paid_by_pack["id"], "items": [{"item": yoga, "qty": "-1"}]}),
        )
    };
    let first_note = one_back().await;
    let draft = refund(&first_note, json!({})).await;
    assert_eq!((draft["stored_value_account"].clone(), dec(&draft["stored_value_units"])), (json!(more.to_string()), n("1")), "the one class the note returns");
    t.submit("PaymentEntry", uid(&draft)).await;
    assert_eq!(balance(more).await, n("2"));
    let second_note = one_back().await;
    let too_many = refund(&second_note, json!({"units": "2"})).await;
    let e = t.k.submit(&admin, "PaymentEntry", uid(&too_many), None).await.unwrap_err();
    assert!(format!("{e:?}").contains("the credit note gives back at most 1 more"), "{e:?}");
    assert_eq!(balance(more).await, n("2"), "nothing came back");
    let draft = refund(&second_note, json!({})).await;
    assert_eq!(dec(&draft["stored_value_units"]), n("1"));
    t.submit("PaymentEntry", uid(&draft)).await;
    assert_eq!(balance(more).await, n("3"), "two classes back for two returned, no more");

    // ── options_list_usable_accounts_earliest_expiring_first ──
    let soon = issue(&credit_kind, "30", Some(&ann), "i-5").await;
    {
        let mut tx = t.k.db.tenant_tx(admin.tenant).await.unwrap();
        sqlx::query("update e_stored_value_account set expires_on = current_date + 10 where id = $1").bind(soon).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }
    let open = bill(&ann, &yoga, "1").await;
    let options =
        t.k.run_action(&admin, "SalesInvoice", open["id"].as_str().unwrap().parse().unwrap(), "stored_value_options", json!({})).await.expect("options");
    let listed: Vec<Value> = options["accounts"].as_array().unwrap().iter().map(|a| a["account"].clone()).collect();
    assert_eq!(listed.first(), Some(&json!(soon.to_string())), "the earliest expiring first: {options:?}");
    assert!(listed.contains(&json!(anns.to_string())) && listed.contains(&json!(more.to_string())), "{options:?}");
    assert!(!listed.contains(&json!(bobs.to_string())) && !listed.contains(&json!(card.to_string())), "only Ann's held accounts");
    let e = t.k.run_action(&as_bob, "SalesInvoice", open["id"].as_str().unwrap().parse().unwrap(), "stored_value_options", json!({})).await.unwrap_err();
    assert!(matches!(e, Error::NotFound(_)), "{e:?}");

    // ── a_repeat_with_the_same_key_pays_once ──
    let twice = bill(&ann, &other_work, "1").await;
    let first = gate(&admin, anns, "redeem_held", json!({"invoice": twice["id"], "amount": "20"}), "k-1").await.expect("paid");
    let again = gate(&admin, anns, "redeem_held", json!({"invoice": twice["id"], "amount": "20"}), "k-1").await.expect("repeat");
    assert_eq!(first, again);
    assert_eq!((owed(&twice).await, balance(anns).await), (n("80"), n("30")));

    // ── a_person_without_write_is_refused ──
    let user = t.k.create_user(&admin, "seller@sv.test", "Seller", Some("Correct-Horse-9"), &["Sales User".into()], false).await.expect("user");
    let seller = t.k.load_ctx(admin.tenant, user, None, "it".into()).await.unwrap();
    let e = gate(&seller, anns, "redeem_held", json!({"invoice": twice["id"], "amount": "1"}), "w-1").await.unwrap_err();
    assert!(matches!(e, Error::Forbidden(_) | Error::NotFound(_)), "{e:?}");
    assert_eq!(balance(anns).await, n("30"));
}
