//! Revenue contracts (erp-15), against a real PostgreSQL (`FERRUM_FINANCE_REVENUE_TEST_DATABASE_URL`, default
//! `postgres://ferrum:ferrum@localhost:5432/ferrum_finance_revenue_test`; reset first). After every step the general
//! ledger equals the contracts (I2): the liability holds billed less recognised plus the asset, the asset account what
//! is earned beyond billing.

#[path = "../../../tests/common/mod.rs"]
mod common;
use chrono::{Datelike, Duration};
use common::*;
use ferrum_kernel::Error;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

#[test]
fn revenue_contracts() {
    run(scenario());
}

fn n(s: &str) -> Decimal {
    s.parse().unwrap()
}

async fn gl(t: &T, account: &str) -> Decimal {
    let q = "select coalesce(sum(l.debit - l.credit), 0) from journal_line l where l.account_id = $1";
    t.sql::<(Decimal,)>(q, account.parse().unwrap()).await[0].0.normalize()
}

/// I2 over the company's contracts.
async fn check(t: &T, liability: &str, asset: &str, step: &str) {
    let q = "select coalesce(sum(billed_amount - recognised_amount + asset_amount), 0), coalesce(sum(asset_amount), 0) from e_revenue_contract \
             where company = $1 and docstatus = 1";
    let (owed, earned): (Decimal, Decimal) = t.sql(q, t.company.parse().unwrap()).await[0];
    assert_eq!((-gl(t, liability).await, gl(t, asset).await), (owed.normalize(), earned.normalize()), "{step}: the ledger equals the contracts");
}

async fn scenario() {
    let url = std::env::var("FERRUM_FINANCE_REVENUE_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum_finance_revenue_test".into());
    let t = T::boot(url, |packages, hooks| {
        packages.extend(ferrum_finance::packages().expect("finance"));
        ferrum_finance::register(hooks);
    })
    .await;
    let c = t.company.clone();
    let today = t.ctx.today();
    let start = ferrum_domain::reports::fy_start(today, 4);
    let yesterday = today - Duration::days(1);
    let sales = t.account("Sales").await;
    let liability = t.account("Deferred Revenue").await;
    let group = t.find_one("Account", json!({"account_name": "Current Assets", "company": c})).await["id"].clone();
    let asset =
        uid(&t.insert("Account", json!({"account_name": "Contract Assets", "company": c, "root_type": "Asset", "parent_account": group})).await).to_string();
    let acme = uid(&t.insert("Customer", json!({"customer_name": "Acme"})).await).to_string();
    let other = uid(&t.insert("Customer", json!({"customer_name": "Other"})).await).to_string();
    let contract = |price: &str, obligations: Value| json!({"company": c, "customer": acme, "transaction_price": price, "contract_asset_account": asset, "obligations": obligations});
    let invoice = |customer: &str, amount: &str, on: Value| json!({"company": c, "customer": customer, "items": [{"description": "Under contract", "qty": "1", "price_list_rate": amount, "income_account": sales, "fin_revenue_contract": on}]});

    // ── billing_credits_the_liability_and_recognition_moves_it_to_income: 1,200 against 1,000 and 500 ──
    let end = start + Duration::days(364);
    let obligations = json!([
        {"obligation": "Licence", "standalone_price": "1000", "method": "Point in Time", "income_account": sales},
        {"obligation": "A year of support", "standalone_price": "500", "method": "Over Time", "start_date": start.to_string(), "end_date": end.to_string(), "income_account": sales}
    ]);
    let rc = uid(&t.post("RevenueContract", contract("1200", obligations)).await);
    let doc = t.get("RevenueContract", rc).await;
    assert_eq!((dec(&doc["obligations"][0]["allocated_amount"]), dec(&doc["obligations"][1]["allocated_amount"])), (n("800"), n("400")));
    assert_eq!(doc["contract_liability_account"], json!(liability), "the company's deferred revenue account");
    let income = gl(&t, &sales).await;
    let inv = uid(&t.post("SalesInvoice", invoice(&acme, "1200", json!(rc.to_string()))).await);
    assert_eq!((gl(&t, &sales).await, -gl(&t, &liability).await), (income, n("1200")), "billing is not revenue");
    check(&t, &liability, &asset, "billed 1,200").await;
    let done = t.action("RevenueContract", rc, "satisfy", json!({"line": 1, "on": yesterday.to_string()})).await.expect("licence delivered");
    assert_eq!(dec(&done["recognised"]), n("800"));
    let twice = t.action("RevenueContract", rc, "satisfy", json!({"line": 1})).await;
    assert!(twice.is_err_and(|e| e.contains("already")), "an obligation is satisfied once");
    let support = ferrum_app_erp::deferred::earned(n("400"), start, end, yesterday, 2);
    let ran = t.action("RevenueContract", rc, "recognise", json!({})).await.expect("recognised");
    assert_eq!(dec(&ran["recognised"]), support, "{ran}");
    assert_eq!(gl(&t, &sales).await - income, n("800") + support);
    check(&t, &liability, &asset, "licence and support recognised").await;

    // ── recognition_runs_once: two runs through the same day post one entry ──
    let mut held = t.k.db.tenant_tx(t.ctx.tenant).await.unwrap();
    t.k.run_action_tx(&t.ctx, &mut held, "RevenueContract", rc, "recognise", &json!({"through": today.to_string()})).await.expect("first run");
    let second = {
        let (k, ctx) = (t.k.clone(), t.ctx.clone());
        let through = today.to_string();
        tokio::spawn(async move { k.run_action(&ctx, "RevenueContract", rc, "recognise", json!({"through": through})).await })
    };
    assert!(holds_up(&t.k, &mut held, &second).await, "the second run waits on the contract");
    held.commit().await.unwrap();
    assert_eq!(dec(&second.await.unwrap().expect("second run")["recognised"]), Decimal::ZERO, "nothing left due");
    check(&t, &liability, &asset, "two runs").await;

    // ── billing_past_the_price_is_refused; a line on another customer's contract is refused ──
    let past = t.try_post("SalesInvoice", invoice(&acme, "1", json!(rc.to_string()))).await.unwrap_err();
    assert!(past.contains("would bring what is billed to 1201"), "{past}");
    let theirs = t.k.insert(&t.ctx, "SalesInvoice", obj(invoice(&other, "10", json!(rc.to_string())))).await;
    assert!(theirs.is_err(), "another customer's contract: {theirs:?}");

    // ── a_line_cannot_be_both_deferred_and_on_a_contract; a_line_taken_off_a_contract_gets_its_income_account_back ──
    let mut both = invoice(&acme, "1", json!(rc.to_string()));
    both["items"][0]["enable_deferred_revenue"] = json!(true);
    both["items"][0]["service_start_date"] = json!(today.to_string());
    both["items"][0]["service_end_date"] = json!(today.to_string());
    assert!(t.k.insert(&t.ctx, "SalesInvoice", obj(both)).await.is_err_and(|e| format!("{e:?}").contains("not also deferred")));
    let draft = t.insert("SalesInvoice", invoice(&acme, "1", json!(rc.to_string()))).await;
    assert_eq!(draft["items"][0]["income_account"], json!(liability), "on the contract: its liability");
    let mut items = draft["items"].clone();
    items[0]["fin_revenue_contract"] = Value::Null;
    let off = t.k.update(&t.ctx, "SalesInvoice", uid(&draft), obj(json!({"items": items})), None).await.expect("taken off");
    assert_eq!(off["items"][0]["income_account"], json!(sales), "its own account back");
    t.k.delete(&t.ctx, "SalesInvoice", uid(&draft), None).await.expect("draft gone");

    // ── revenue_ahead_of_billing_is_a_contract_asset, and the invoice that follows takes it back ──
    let short = json!([{"obligation": "Setup", "standalone_price": "100", "method": "Over Time", "start_date": start.to_string(), "end_date": start.to_string(), "income_account": sales}]);
    let early = uid(&t.post("RevenueContract", contract("100", short)).await);
    t.action("RevenueContract", early, "recognise", json!({})).await.expect("earned before billing");
    assert_eq!(dec(&t.get("RevenueContract", early).await["asset_amount"]), n("100"));
    check(&t, &liability, &asset, "earned ahead of billing").await;
    let bill = uid(&t.post("SalesInvoice", invoice(&acme, "100", json!(early.to_string()))).await);
    let after = t.get("RevenueContract", early).await;
    assert_eq!((dec(&after["asset_amount"]), after["status"].clone()), (Decimal::ZERO, json!("Completed")));
    check(&t, &liability, &asset, "billed after").await;

    // ── a_contract_with_invoices_cannot_be_cancelled; cancelling_the_contract_reverses_what_it_recognised ──
    let refused = t.k.cancel(&t.ctx, "RevenueContract", early, None).await;
    assert!(refused.is_err_and(|e| format!("{e:?}").contains("cancel them first")));
    t.k.cancel(&t.ctx, "SalesInvoice", bill, None).await.expect("bill cancelled");
    check(&t, &liability, &asset, "bill cancelled").await;
    let before = gl(&t, &sales).await;
    t.k.cancel(&t.ctx, "RevenueContract", early, None).await.expect("contract cancelled");
    assert_eq!(gl(&t, &sales).await - before, n("100"), "its revenue reversed");
    assert_eq!(gl(&t, &asset).await, Decimal::ZERO, "and its asset");

    // ── recognise_needs_submit: an Accounts User may not run it ──
    let user = t.k.create_user(&t.ctx, "clerk@rc.test", "Clerk", Some("Correct-Horse-9"), &["Accounts User".into()], false).await.expect("user");
    let clerk = t.k.load_ctx(t.ctx.tenant, user, None, "it".into()).await.unwrap();
    let tried = t.k.run_action(&clerk, "RevenueContract", rc, "recognise", json!({})).await;
    assert!(matches!(tried, Err(Error::Forbidden(_))), "{tried:?}");

    // ── upkeep_recognises_through_last_month_end_once ──
    let later = json!([{"obligation": "Hosting", "standalone_price": "300", "method": "Over Time", "start_date": start.to_string(), "end_date": end.to_string(), "income_account": sales}]);
    let hosted = uid(&t.post("RevenueContract", contract("300", later)).await);
    ferrum_finance::maintenance(&t.k, t.ctx.tenant).await.expect("upkeep");
    let month_end = today.with_day0(0).map(|d| d - Duration::days(1)).unwrap_or(yesterday);
    let row = t.get("RevenueContract", hosted).await;
    assert_eq!(dec(&row["recognised_amount"]), ferrum_app_erp::deferred::earned(n("300"), start, end, month_end, 2), "{row:?}");
    let entries = "select count(*)::numeric from journal_entry where source_entity = 'RevenueContract' and source_id = $1";
    let once = t.sql::<(Decimal,)>(entries, hosted).await[0].0;
    ferrum_finance::maintenance(&t.k, t.ctx.tenant).await.expect("upkeep again");
    assert_eq!(t.sql::<(Decimal,)>(entries, hosted).await[0].0, once, "once");
    check(&t, &liability, &asset, "upkeep").await;
    let _ = inv;
}
