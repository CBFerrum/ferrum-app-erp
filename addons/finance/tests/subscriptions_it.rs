//! A subscription's life (S3-1, design/S3-subscriptions.md 2.2.1, 2.6): trials, days paid elsewhere, set-up fees,
//! agreed prices, changes now and from the next period, a customer's own rules, keep, pause and resume, credit
//! carried forward, against a real PostgreSQL (`FERRUM_FINANCE_SUBSCRIPTIONS_TEST_DATABASE_URL`, default
//! `ferrum_finance_subscriptions_test`; reset first). Dates follow the workspace's day: periods are monthly from the
//! first day of the month two months back, so three periods have come due by today.

#[path = "../../../tests/common/mod.rs"]
mod common;
use chrono::{Datelike, Duration, Months, NaiveDate};
use common::*;
use ferrum_kernel::capability::Invocation;
use ferrum_kernel::vault::Vault;
use ferrum_kernel::{Ctx, Error};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// An app that cancels subscriptions for its records.
const CALLER: &str = r#"
package: subcaller
version: 0.1.0
label: Subscription Caller
depends: [finance]
uses:
  - {capability: finance.subscription.cancel_subscription, version: '^0.3'}
"#;

#[test]
fn subscriptions_have_a_life() {
    run(scenario());
}

fn n(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn ids(v: &Value) -> Vec<Uuid> {
    v["invoices"].as_array().map(|a| a.iter().map(|x| x.as_str().unwrap().parse().unwrap()).collect()).unwrap_or_default()
}

fn says(e: &str, needle: &str) -> bool {
    e.contains(needle)
}

/// A customer's own context, as Finance's portal and a store's page run it (`ctx.outside`, elevated by the page).
fn customer(admin: &Ctx) -> Ctx {
    let mut c = admin.clone();
    c.outside = true;
    ferrum_domain::util::elevated(&c)
}

async fn scenario() {
    let url = url("FERRUM_FINANCE_SUBSCRIPTIONS_TEST_DATABASE_URL", "ferrum_finance_subscriptions_test");
    let handle: Arc<Mutex<Option<Vault>>> = Arc::default();
    let kept = handle.clone();
    let t = T::boot(url, move |packages, hooks| {
        packages.extend(ferrum_finance::packages_without_payments().expect("finance"));
        packages.extend(ferrum_meta::catalog::load_embedded(&[("subcaller", "package.yaml", CALLER)]).expect("the caller"));
        hooks.app("finance", &[], ferrum_finance::register);
        hooks.app("subcaller", &[], move |h| *kept.lock().unwrap() = Some(h.vault()));
        hooks.own("subcaller", &["subcaller".to_string()]);
    })
    .await;
    let vault = handle.lock().unwrap().clone().expect("the caller's handle");
    let c = t.company.clone();
    let admin = t.ctx.clone();
    let today = admin.today();
    let m0 = today.with_day(1).unwrap();
    let a = m0.checked_sub_months(Months::new(2)).unwrap();
    let next = m0.checked_add_months(Months::new(1)).unwrap();
    let inr = t.find_one("Currency", json!({"code": "INR"})).await["id"].clone();
    let group = t.find_one("ItemGroup", json!({"group_name": "Services"})).await["id"].clone();
    let nos = t.find_one("Uom", json!({"uom_name": "Nos"})).await["id"].clone();
    let item = |code: &str| {
        let (t, group, nos) = (&t, group.clone(), nos.clone());
        let code = code.to_string();
        async move { uid(&t.insert("Item", json!({"item_code": code, "item_name": code, "item_group": group, "stock_uom": nos, "is_stock_item": false})).await) }
    };
    let (svc, setup, seat_item) = (item("SVC").await, item("SETUP").await, item("SEAT").await);
    let plan = |name: &str, it: Uuid, price: &str, extra: Value| {
        let mut v = json!({"plan_name": name, "item": it.to_string(), "currency": inr, "price": price, "billing_interval": "Month", "interval_count": 1});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let t = &t;
        async move { uid(&t.insert("SubscriptionPlan", v).await) }
    };
    let pro = plan("Pro", svc, "310", json!({})).await;
    let seats = plan("Seats", seat_item, "31", json!({"max_qty": "3", "offered_to_customers": true, "customers_may_pause": true})).await;
    let hidden = plan("Hidden", svc, "999", json!({})).await;
    let mut who = 0;
    let mut customer_named = async || {
        who += 1;
        uid(&t.insert("Customer", json!({"customer_name": format!("Customer {who}"), "email": format!("c{who}@subs.test")})).await).to_string()
    };
    let sub = |customer: String, start: NaiveDate, plans: Value, extra: Value| {
        let mut v = json!({"company": c, "customer": customer, "start_date": start.to_string(), "billing_anchor": start.with_day(1).unwrap().to_string(), "plans": plans});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let t = &t;
        async move { uid(&t.insert("Subscription", v).await) }
    };
    let generate = |id: Uuid| {
        let t = &t;
        async move { t.action("Subscription", id, "generate_invoices", json!({})).await.expect("generate") }
    };
    let total = |inv: Uuid| {
        let t = &t;
        async move { dec(&t.get("SalesInvoice", inv).await["grand_total"]) }
    };
    let periods = |id: Uuid| {
        let t = &t;
        async move {
            t.sql::<(NaiveDate, NaiveDate, Option<Uuid>, bool)>(
                "select period_start, period_end, invoice_id, paused from fin_subscription_period where subscription_id = $1 order by period_start",
                id,
            )
            .await
        }
    };
    let one = |p: &str, q: &str| json!([{"plan": p, "qty": q}]);
    let (pro_s, seats_s, hidden_s) = (pro.to_string(), seats.to_string(), hidden.to_string());

    // ── actions_declare_their_params_and_contracts: every action reached through the gate with its parameters ──
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({})).await;
    let gate =
        |name: &str, params: Value, key: &str| Invocation::new(format!("finance.subscription.{name}"), json!({"id": s.to_string(), "params": params})).key(key);
    t.k.invoke(&admin, gate("generate_invoices", json!({"as_of": today.to_string()}), "d-1")).await.expect("generate_invoices {as_of}");
    t.k.invoke(&admin, gate("change_plans", json!({"plans": [{"plan": pro_s, "qty": "2", "price": "300"}], "when": "Next Period"}), "d-2"))
        .await
        .expect("change_plans {plans, when}");
    t.k.invoke(&admin, gate("pause", json!({"from": next.to_string(), "resume_on": (next + Duration::days(40)).to_string()}), "d-3")).await.expect("pause");
    t.k.invoke(&admin, gate("resume", json!({"on": next.to_string()}), "d-4")).await.expect("resume {on}");
    t.k.invoke(&admin, gate("cancel_subscription", json!({"at_period_end": true, "reason": "moving"}), "d-5")).await.expect("cancel_subscription");
    t.k.invoke(&admin, gate("keep_subscription", json!({}), "d-6")).await.expect("keep_subscription");

    // ── an_app_cancels_at_period_end_through_the_gate ──
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({})).await;
    generate(s).await;
    let mut tx = t.k.db.tenant_tx(admin.tenant).await.unwrap();
    let done =
        t.k.call_tx(
            &vault,
            &admin,
            &mut tx,
            &Invocation::new("finance.subscription.cancel_subscription", json!({"id": s.to_string(), "params": {"at_period_end": true}})).key("sub-cancel:1"),
        )
        .await
        .expect("the app cancels");
    tx.commit().await.unwrap();
    assert_eq!(done.result["cancellation_date"], json!((next - Duration::days(1)).to_string()), "{:?}", done.result);
    let d = t.get("Subscription", s).await;
    // Not cancelled yet: it ends at the period end (its months before are unpaid, so it shows Past Due till then).
    assert!(d["status"] != json!("Cancelled") && d["cancel_at_period_end"] == json!(true), "{d:?}");

    // ── concurrent_runs_invoice_a_period_once (guard: the period claim's key): the action holds the subscription's row;
    // a run that does not lock it (as a company-wide job could) bills at the same time and meets the action only on the
    // claimed periods ──
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({})).await;
    let mut first = t.k.db.tenant_tx(admin.tenant).await.unwrap();
    let r = t
        .k
        .invoke_tx(&admin, &mut first, &Invocation::new("finance.subscription.generate_invoices", json!({"id": s.to_string(), "params": {}})).key("race-sub"))
        .await
        .expect("the action bills");
    let second = {
        let (k, ctx) = (t.k.clone(), admin.clone());
        tokio::spawn(async move {
            let mut tx = k.db.tenant_tx(ctx.tenant).await.unwrap();
            let doc = k.get_tx(&ferrum_domain::util::sys(&ctx), &mut tx, "Subscription", s, false).await.unwrap();
            let made = ferrum_finance::subscription::generate(&k, &ctx, &mut tx, &doc, ctx.today()).await.unwrap();
            tx.commit().await.unwrap();
            made
        })
    };
    assert!(holds_up(&t.k, &mut first, &second).await, "the second waits on the first's claim");
    first.commit().await.unwrap();
    let made_second = second.await.unwrap();
    assert_eq!((ids(&r.result).len(), made_second.len()), (3, 0), "three periods, each invoiced once");
    let rows = periods(s).await;
    assert_eq!(rows.len(), 3);
    let invoiced: i64 = t.sql::<(i64,)>("select count(*) from e_sales_invoice where ext->>'fin_subscription' = $1::text", s).await[0].0;
    assert_eq!(invoiced, 3, "no period has two invoices");

    // ── prepaid_days_are_claimed_without_an_invoice ──
    let paid_to = a.checked_add_months(Months::new(1)).unwrap() - Duration::days(1);
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({"prepaid_until": paid_to.to_string()})).await;
    let made = ids(&generate(s).await);
    let rows = periods(s).await;
    assert_eq!((rows[0].0, rows[0].1, rows[0].2), (a, paid_to, None), "the first month is counted, not invoiced");
    assert_eq!(made.len(), 2, "the two months after it are invoiced");

    // ── the_setup_fee_is_billed_once_with_the_first_invoiced_period ──
    let fee_plan = plan("With Set-up", svc, "100", json!({"setup_fee": "50", "setup_item": setup.to_string()})).await;
    let s = sub(customer_named().await, a, one(&fee_plan.to_string(), "1"), json!({})).await;
    let made = ids(&generate(s).await);
    assert_eq!(total(made[0]).await, n("150"), "the first invoice carries the fee");
    assert_eq!((total(made[1]).await, total(made[2]).await), (n("100"), n("100")), "once");
    let first = t.get("SalesInvoice", made[0]).await;
    let fee_line = first["items"].as_array().unwrap().iter().find(|l| l["item"] == json!(setup.to_string())).expect("the fee's line").clone();
    assert_eq!((fee_line["service_start_date"].clone(), fee_line["service_end_date"].clone()), (json!(a.to_string()), json!(a.to_string())));
    // Paid elsewhere from the start: no fee.
    let s = sub(customer_named().await, a, one(&fee_plan.to_string(), "1"), json!({"prepaid_until": paid_to.to_string()})).await;
    for inv in ids(&generate(s).await) {
        assert_eq!(total(inv).await, n("100"), "no set-up fee after days paid elsewhere");
    }

    // ── a_plan_trial_applies_when_none_is_given ──
    let trial = plan("Trial", svc, "10", json!({"trial_days": 14})).await;
    let s = sub(customer_named().await, today, one(&trial.to_string(), "1"), json!({})).await;
    assert_eq!(t.get("Subscription", s).await["trial_end"], json!((today + Duration::days(13)).to_string()));
    let s = sub(customer_named().await, today, one(&trial.to_string(), "1"), json!({"trial_end": (today + Duration::days(2)).to_string()})).await;
    assert_eq!(t.get("Subscription", s).await["trial_end"], json!((today + Duration::days(2)).to_string()), "its own trial stands");
    let s = sub(customer_named().await, today, one(&trial.to_string(), "1"), json!({"prepaid_until": today.to_string()})).await;
    assert_eq!(t.get("Subscription", s).await["trial_end"], Value::Null, "paid for: no trial");

    // ── an_agreed_price_bills_and_prorates: 200 agreed on a 310 plan, starting on the 11th of a month ──
    let mid = a + Duration::days(10);
    let s = sub(customer_named().await, mid, json!([{"plan": pro_s, "qty": "1", "price": "200"}]), json!({})).await;
    let made = ids(&generate(s).await);
    let full = (a.checked_add_months(Months::new(1)).unwrap() - a).num_days();
    let stub = (Decimal::from(200) * Decimal::from(full - 10) / Decimal::from(full)).round_dp(9).round_dp(2);
    assert_eq!(total(made[0]).await, stub, "the stub at the agreed price, by the day");
    assert_eq!(total(made[1]).await, n("200"), "a whole period at the agreed price");

    // ── next_period_changes_wait_and_apply_unprorated ──
    let s = sub(customer_named().await, a, one(&seats_s, "1"), json!({})).await;
    generate(s).await;
    let r = t.action("Subscription", s, "change_plans", json!({"plans": [{"plan": seats_s, "qty": "3"}], "when": "Next Period"})).await.expect("next period");
    assert_eq!((ids(&r).len(), r["pending_from"].clone()), (0, json!(next.to_string())), "nothing billed now: {r:?}");
    let d = t.get("Subscription", s).await;
    assert_eq!((d["pending_from"].clone(), d["plans"][0]["qty"].clone()), (json!(next.to_string()), d["plans"][0]["qty"].clone()));
    assert_eq!(dec(&d["plans"][0]["qty"]), n("1"), "the plans now are unchanged");
    // Its day comes when that period is invoiced: billed in advance (40 days before), the whole period at 3 seats.
    t.k.update(&admin, "Subscription", s, obj(json!({"generate_invoice_days_before": 40})), None).await.expect("bill ahead");
    let made = ids(&generate(s).await);
    assert_eq!(total(*made.last().unwrap()).await, n("93"), "3 seats × 31, not prorated");
    let d = t.get("Subscription", s).await;
    assert_eq!((dec(&d["plans"][0]["qty"]), d["pending_from"].clone()), (n("3"), Value::Null), "applied once and cleared");

    // ── customers_change_only_to_offered_plans_and_never_backdate (guard: the customer rules) ──
    let me = customer(&admin);
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({})).await;
    generate(s).await;
    let e = t.k.run_action(&me, "Subscription", s, "change_plans", json!({"plans": [{"plan": hidden_s, "qty": "1"}]})).await.unwrap_err();
    assert!(says(&format!("{e:?}"), "is not a plan customers may choose"), "{e:?}");
    let e =
        t.k.run_action(&me, "Subscription", s, "change_plans", json!({"plans": [{"plan": seats_s, "qty": "1"}], "effective_date": a.to_string()}))
            .await
            .unwrap_err();
    assert!(says(&format!("{e:?}"), "a customer's change takes effect today or from the next period"), "{e:?}");
    let e = t.k.run_action(&me, "Subscription", s, "change_plans", json!({"plans": [{"plan": seats_s, "qty": "1", "price": "1"}]})).await.unwrap_err();
    assert!(says(&format!("{e:?}"), "a customer does not set a price"), "{e:?}");
    t.k.run_action(&me, "Subscription", s, "change_plans", json!({"plans": [{"plan": pro_s, "qty": "1"}, {"plan": seats_s, "qty": "2"}]}))
        .await
        .expect("an offered plan beside one already held");

    // ── customers_change_at_most_five_times_a_day (guard: the count) ──
    let s = sub(customer_named().await, a, one(&seats_s, "1"), json!({})).await;
    for q in ["2", "3", "1", "2", "3"] {
        t.k.run_action(&me, "Subscription", s, "change_plans", json!({"plans": [{"plan": seats_s, "qty": q}], "when": "Next Period"}))
            .await
            .expect("within five");
    }
    let e = t.k.run_action(&me, "Subscription", s, "change_plans", json!({"plans": [{"plan": seats_s, "qty": "1"}], "when": "Next Period"})).await.unwrap_err();
    assert!(says(&format!("{e:?}"), "at most five times a day"), "{e:?}");
    t.action("Subscription", s, "change_plans", json!({"plans": [{"plan": seats_s, "qty": "1"}], "when": "Next Period"}))
        .await
        .expect("the workspace's people are not counted");

    // ── customers_cancel_only_at_period_end (guard: the customer rule) ──
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({})).await;
    generate(s).await;
    let e = t.k.run_action(&me, "Subscription", s, "cancel_subscription", json!({"date": today.to_string()})).await.unwrap_err();
    assert!(says(&format!("{e:?}"), "a customer cancels at the end of the period"), "{e:?}");
    let r = t.k.run_action(&me, "Subscription", s, "cancel_subscription", json!({})).await.expect("cancelled at the period end");
    assert_eq!((r["cancellation_date"].clone(), ids(&r).len()), (json!((next - Duration::days(1)).to_string()), 0), "nothing credited: {r:?}");
    assert_eq!(t.get("Subscription", s).await["cancel_at_period_end"], json!(true));

    // ── a_customer_does_not_undo_what_the_workspace_set (review 16) ──
    let s = sub(customer_named().await, a, one(&seats_s, "1"), json!({})).await;
    generate(s).await;
    t.action("Subscription", s, "pause", json!({})).await.expect("the workspace pauses");
    let e = t.k.run_action(&me, "Subscription", s, "resume", json!({})).await.unwrap_err();
    assert!(says(&format!("{e:?}"), "a pause the workspace set is ended by the workspace"), "{e:?}");
    let pf = t.get("Subscription", s).await["paused_from"].clone();
    t.action("Subscription", s, "resume", json!({"on": pf})).await.expect("the workspace resumes it");
    t.action("Subscription", s, "cancel_subscription", json!({"at_period_end": true})).await.expect("the workspace cancels at the end");
    let e = t.k.run_action(&me, "Subscription", s, "keep_subscription", json!({})).await.unwrap_err();
    assert!(says(&format!("{e:?}"), "a cancellation the workspace set is withdrawn by the workspace"), "{e:?}");
    t.action("Subscription", s, "keep_subscription", json!({})).await.expect("the workspace withdraws it");

    // ── keep_withdraws_the_cancellation_and_rebills_credited_periods ──
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({"generate_invoice_days_before": 40})).await;
    let billed = ids(&generate(s).await);
    assert_eq!(billed.len(), 4, "next month is billed ahead");
    let r = t.action("Subscription", s, "cancel_subscription", json!({"at_period_end": true})).await.expect("cancel at the end");
    let credited = ids(&r);
    assert_eq!((credited.len(), total(credited[0]).await), (1, n("-310")), "next month credited");
    let r = t.action("Subscription", s, "keep_subscription", json!({})).await.expect("kept");
    let rebilled = ids(&r);
    assert_eq!((rebilled.len(), total(rebilled[0]).await), (1, n("310")), "and billed again");
    let d = t.get("Subscription", s).await;
    assert_eq!((d["cancellation_date"].clone(), d["cancel_at_period_end"].clone()), (Value::Null, json!(false)));
    let e = t.action("Subscription", s, "keep_subscription", json!({})).await.unwrap_err();
    assert!(says(&e, "can be withdrawn") || says(&e, "is not available for this document"), "nothing to withdraw twice: {e}");

    // ── a_mid_period_pause_credits_and_resume_rebills_exactly ──
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({})).await;
    generate(s).await;
    let r = t.action("Subscription", s, "pause", json!({"from": today.to_string()})).await.expect("paused today");
    let credit = ids(&r);
    assert_eq!(credit.len(), 1, "the invoiced days from today are credited");
    let r = t.action("Subscription", s, "resume", json!({"on": today.to_string()})).await.expect("resumed today");
    let rebill = ids(&r);
    assert_eq!(rebill.len(), 1);
    assert_eq!(total(credit[0]).await + total(rebill[0]).await, Decimal::ZERO, "credited and billed again to the cent");
    assert_eq!(t.get("Subscription", s).await["paused_from"], Value::Null);

    // ── a_pause_from_next_period_bills_nothing_until_resumed: with no `from`, the pause begins at the next period's
    // start (the design's earliest: after today's period and after what is billed); resumed five days into it, the
    // paused days are claimed and the rest of that period is billed prorated ──
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({"generate_invoice_days_before": 40})).await;
    let r = t.action("Subscription", s, "pause", json!({})).await.expect("paused from the next period");
    assert_eq!(r["paused_from"], json!(next.to_string()), "the next period's start: {r:?}");
    let made = ids(&generate(s).await);
    assert_eq!(made.len(), 3, "only the months before the pause");
    let d = t.get("Subscription", s).await;
    assert_eq!(d["next_invoice_date"], Value::Null, "nothing until it is resumed");
    let on = next + Duration::days(5);
    let r = t.action("Subscription", s, "resume", json!({"on": on.to_string()})).await.expect("resumed");
    assert_eq!(ids(&r).len(), 0);
    let rows = periods(s).await;
    assert!(rows.iter().any(|p| p.3 && p.0 == next && p.1 == on - Duration::days(1)), "the paused days are claimed, never billed: {rows:?}");
    let made = ids(&generate(s).await);
    let days = Decimal::from((next.checked_add_months(Months::new(1)).unwrap() - next).num_days());
    assert_eq!(total(made[0]).await, (n("310") * (days - Decimal::from(5)) / days).round_dp(2), "billing goes on from the resume");

    // ── a_scheduled_resume_happens_once ──
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({})).await;
    generate(s).await;
    t.action("Subscription", s, "pause", json!({"from": m0.to_string(), "resume_on": today.max(m0 + Duration::days(1)).to_string()})).await.expect("pause");
    if today > m0 {
        ferrum_finance::maintenance(&t.k, admin.tenant).await.expect("upkeep");
        ferrum_finance::maintenance(&t.k, admin.tenant).await.expect("upkeep again");
        let d = t.get("Subscription", s).await;
        assert_eq!((d["paused_from"].clone(), d["resume_on"].clone()), (Value::Null, Value::Null), "resumed by the upkeep");
        let resumed: i64 = t.sql::<(i64,)>("select count(*) from fin_subscription_change where subscription_id = $1 and mrr_before = 0", s).await[0].0;
        assert_eq!(resumed, 1, "once");
    }

    // ── a_pause_ahead_of_billing_resumed_bills_the_days_before_it ──
    // Nothing billed yet (from `a`); paused from the 16th of `a`'s month, resumed on the first of this month: the 15 days
    // before the pause and this month are billed, the paused days never.
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({})).await;
    let pf = a + Duration::days(15);
    t.action("Subscription", s, "pause", json!({"from": pf.to_string()})).await.expect("paused ahead of billing");
    let r = t.action("Subscription", s, "resume", json!({"on": m0.to_string()})).await.expect("resumed before billing reached the pause");
    assert_eq!(ids(&r).len(), 0, "nothing was billed, nothing to bill again");
    let made = ids(&generate(s).await);
    let a_days = Decimal::from((a.checked_add_months(Months::new(1)).unwrap() - a).num_days());
    assert_eq!(made.len(), 2, "the days before the pause, then this month: {:?}", periods(s).await);
    assert_eq!(total(made[0]).await, (n("310") * Decimal::from(15) / a_days).round_dp(2), "15 days of {a_days}");
    assert_eq!(total(made[1]).await, n("310"), "this month whole");
    let rows: Vec<(NaiveDate, NaiveDate, bool)> = periods(s).await.into_iter().map(|p| (p.0, p.1, p.3)).collect();
    assert_eq!(rows, vec![(a, pf - Duration::days(1), false), (pf, m0 - Duration::days(1), true), (m0, next - Duration::days(1), false)]);

    // ── a_period_owes_its_days_less_its_paused_days (review 2 and 4): one rule, whether the pause was set before or after
    // the period's bill, and whether it was resumed inside the period, in a later one, or never. A 30-day month M at 300 a
    // month (10 a day), paused from its 11th; every month from M to this one is billed. "Before" bills between the pause
    // and the resume, as the upkeep would; "before, unbilled" resumes before billing ever reached the pause.
    let thirty = plan("Thirty", svc, "300", json!({})).await;
    let mut mm = m0.checked_sub_months(Months::new(1)).unwrap();
    while (mm.checked_add_months(Months::new(1)).unwrap() - mm).num_days() != 30 {
        mm = mm.checked_sub_months(Months::new(1)).unwrap();
    }
    let months = Decimal::from((m0.year() - mm.year()) * 12 + m0.month() as i32 - mm.month() as i32 + 1);
    let (pf, inside, later) = (mm + Duration::days(10), mm + Duration::days(20), mm.checked_add_months(Months::new(1)).unwrap());
    let billed_total = |id: Uuid| {
        let t = &t;
        async move {
            t.sql::<(Decimal,)>("select coalesce(sum(grand_total), 0) from e_sales_invoice where (ext->>'fin_subscription')::uuid = $1 and docstatus < 2", id)
                .await[0]
                .0
        }
    };
    for (when, resumed, want) in [
        ("before", Some(inside), n("300") * months - n("100")),
        ("before", Some(later), n("300") * months - n("200")),
        ("before", None, n("100")),
        ("before, unbilled", Some(inside), n("300") * months - n("100")),
        ("before, unbilled", Some(later), n("300") * months - n("200")),
        ("after", Some(inside), n("300") * months - n("100")),
        ("after", Some(later), n("300") * months - n("200")),
        ("after", None, n("100")),
    ] {
        let s = sub(customer_named().await, mm, one(&thirty.to_string(), "1"), json!({})).await;
        if when == "after" {
            generate(s).await;
        }
        t.action("Subscription", s, "pause", json!({"from": pf.to_string()})).await.expect("paused");
        if when == "before" {
            generate(s).await;
        }
        if let Some(on) = resumed {
            t.action("Subscription", s, "resume", json!({"on": on.to_string()})).await.expect("resumed");
        }
        generate(s).await;
        assert_eq!(billed_total(s).await, want, "paused {when} the bill, resumed {resumed:?}: {:?}", periods(s).await);
    }

    // ── cancelling_while_paused_credits_nothing_more ──
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({})).await;
    generate(s).await;
    t.action("Subscription", s, "pause", json!({"from": today.to_string()})).await.expect("paused");
    let r = t.action("Subscription", s, "cancel_subscription", json!({})).await.expect("cancelled");
    assert_eq!(ids(&r).len(), 0, "the pause credited the days already");
    assert_eq!(r["cancellation_date"], json!((today - Duration::days(1)).to_string()));
    let d = t.get("Subscription", s).await;
    assert_eq!((d["paused_from"].clone(), d["status"].clone()), (Value::Null, json!("Cancelled")));

    // ── stored_value_plan_lines_are_never_prorated_or_credited (drafts: a kind's posting is not this test's) ──
    let loads = item("CREDITS").await;
    let current = t.find_one("Account", json!({"account_name": "Current Liabilities", "company": c})).await["id"].clone();
    let liability =
        t.insert("Account", json!({"account_name": "Prepaid Credits", "company": c, "parent_account": current, "root_type": "Liability"})).await["id"].clone();
    let goodwill = t.account("Administrative Expenses").await;
    let kind =
        uid(&t.insert("StoredValueKind", json!({"kind_name": "Credits", "company": c, "liability_account": liability, "adjustment_account": goodwill})).await);
    {
        let mut tx = t.k.db.tenant_tx(admin.tenant).await.unwrap();
        sqlx::query("update e_item set stored_value_kind = $2 where id = $1").bind(loads).bind(kind).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }
    let credits = plan("Credits", loads, "100", json!({})).await;
    let s = sub(customer_named().await, mid, one(&credits.to_string(), "2"), json!({"submit_invoices": false})).await;
    let made = ids(&generate(s).await);
    assert_eq!(total(made[0]).await, n("200"), "the stub loads the whole of it");
    let r = t.action("Subscription", s, "change_plans", json!({"plans": [{"plan": credits.to_string(), "qty": "1"}]})).await.expect("fewer");
    assert_eq!(ids(&r).len(), 0, "never credited mid-period");

    // ── a_line_not_prorated_is_billed_once_per_period (re-read NEW-b): the 30-day month M paused from its 11th before it
    // was billed and resumed on its 21st is billed in two parts; a subscription with prorate off pays one full price for
    // M, and a stored-value plan loads once ──
    for (what, plans, extra, per_month) in [
        ("prorate off", one(&thirty.to_string(), "1"), json!({"prorate": false}), n("300")),
        ("a stored-value load", one(&credits.to_string(), "2"), json!({"submit_invoices": false}), n("200")),
    ] {
        let s = sub(customer_named().await, mm, plans, extra).await;
        t.action("Subscription", s, "pause", json!({"from": pf.to_string()})).await.expect("paused");
        generate(s).await;
        t.action("Subscription", s, "resume", json!({"on": inside.to_string()})).await.expect("resumed inside M");
        generate(s).await;
        assert_eq!(billed_total(s).await, per_month * months, "{what}: one full price a month, M's included: {:?}", periods(s).await);
    }

    // ── credit_notes_carry_to_the_next_invoice ──
    let who_owes = customer_named().await;
    let s = sub(who_owes.clone(), m0, one(&pro_s, "1"), json!({})).await;
    let first = ids(&generate(s).await);
    assert_eq!(first.len(), 1, "this month; next month's is billed on its day");
    let note = t
        .post(
            "SalesInvoice",
            json!({"company": c, "customer": who_owes, "is_return": true, "return_reason": "goodwill", "items": [{"item": svc.to_string(), "qty": "-1", "price_list_rate": "50"}]}),
        )
        .await;
    {
        let mut tx = t.k.db.tenant_tx(admin.tenant).await.unwrap();
        sqlx::query("update e_sales_invoice set ext = ext || jsonb_build_object('fin_subscription', $2::text) where id = $1")
            .bind(uid(&note))
            .bind(s.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    t.k.update(&admin, "Subscription", s, obj(json!({"generate_invoice_days_before": 365})), None).await.expect("bill further ahead");
    let later = ids(&generate(s).await);
    let owed = dec(&t.get("SalesInvoice", later[0]).await["outstanding_amount"]);
    assert_eq!(owed, n("260"), "the 50 credit is taken off the next invoice");
    assert_eq!(dec(&t.get("SalesInvoice", uid(&note)).await["outstanding_amount"]), Decimal::ZERO, "and used once");

    // ── max_quantity_is_enforced (guard: the plan's most) ──
    let e =
        t.k.insert(
            &admin,
            "Subscription",
            obj(json!({"company": c, "customer": customer_named().await, "start_date": a.to_string(), "plans": one(&seats_s, "4")})),
        )
        .await
        .unwrap_err();
    assert!(says(&format!("{e:?}"), "allows at most 3"), "{e:?}");
    let s = sub(customer_named().await, a, one(&seats_s, "3"), json!({})).await;
    let e = t.action("Subscription", s, "change_plans", json!({"plans": [{"plan": seats_s, "qty": "4"}]})).await.unwrap_err();
    assert!(says(&e, "allows at most 3"), "{e}");

    // ── the_end_date_cannot_move_before_invoiced_days ──
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({})).await;
    generate(s).await;
    let e = t.k.update(&admin, "Subscription", s, obj(json!({"end_date": (m0 - Duration::days(1)).to_string()})), None).await.unwrap_err();
    assert!(says(&format!("{e:?}"), "stop it earlier with Cancel Subscription"), "{e:?}");
    t.k.update(&admin, "Subscription", s, obj(json!({"end_date": (next + Duration::days(60)).to_string()})), None).await.expect("a later end is fine");

    // ── a_person_without_write_is_refused ──
    let user = t.k.create_user(&admin, "reader@subs.test", "Reader", Some("Correct-Horse-9"), &["Stock User".into()], false).await.expect("user");
    let reader = t.k.load_ctx(admin.tenant, user, None, "it".into()).await.unwrap();
    for (name, params) in [("pause", json!({})), ("change_plans", json!({"plans": [{"plan": pro_s, "qty": "2"}]})), ("cancel_subscription", json!({}))] {
        let tried = t.k.run_action(&reader, "Subscription", s, name, params).await;
        assert!(matches!(tried, Err(Error::Forbidden(_)) | Err(Error::NotFound(_))), "{name}: {tried:?}");
    }

    // ── billing_email_is_erased ──
    let s = sub(customer_named().await, a, one(&pro_s, "1"), json!({})).await;
    let d = t.get("Subscription", s).await;
    let email = d["billing_email"].as_str().expect("the customer's email by default").to_string();
    t.action("Subscription", s, "cancel_subscription", json!({"reason": "Too dear for Ann"})).await.expect("cancel");
    t.k.erase_personal_data(&admin, &email, "request").await.expect("erase");
    let d = t.get("Subscription", s).await;
    assert!(d["billing_email"].is_null() && d["cancellation_reason"].is_null(), "{d:?}");
}
