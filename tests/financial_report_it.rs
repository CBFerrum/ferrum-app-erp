//! The financial report designer (S8-E1) against a real PostgreSQL (`FERRUM_ERP_FINREP_TEST_DATABASE_URL`, default
//! `postgres://ferrum:ferrum@localhost:5432/ferrum_erp_finrep_test`; reset first). A layout is a record of rows
//! (accounts, headings, formulas, the profit not yet closed) and columns (periods, years to date, balances, formulas);
//! the statement it gives is read from the books as its caller may read them, in exact amounts at the currency's
//! precision. One workspace; each part runs on its own task, so one part's failure is named and the others still run.

mod common;
use chrono::{Datelike, Duration, NaiveDate};
use common::*;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

#[test]
fn financial_report() {
    run(scenario());
}

fn n(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn row<'a>(statement: &'a Value, label: &str) -> &'a Value {
    statement["rows"].as_array().unwrap().iter().find(|r| r["account"] == json!(label)).unwrap_or_else(|| panic!("no row {label}: {statement}"))
}

fn amount(statement: &Value, label: &str, column: &str) -> Decimal {
    dec(&row(statement, label)[column])
}

/// A layout of `rows` and `columns`, saved by the administrator; the error's text when refused.
async fn layout(t: &T, name: &str, rows: Value, columns: Value) -> Result<String, String> {
    let doc = t.k.insert(&t.ctx, "FinancialReport", obj(json!({"report_name": name, "rows": rows, "columns": columns}))).await.map_err(|e| format!("{e:?}"))?;
    Ok(doc["id"].as_str().unwrap().to_string())
}

/// The statement through the declared operation, as `ctx`.
async fn run_as(t: &T, ctx: &ferrum_kernel::Ctx, id: &str, params: Value) -> Result<Value, String> {
    let mut p = params.as_object().cloned().unwrap_or_default();
    p.entry("company").or_insert(json!(t.company));
    t.k.run_action(ctx, "FinancialReport", id.parse().unwrap(), "run", Value::Object(p)).await.map_err(|e| format!("{e:?}"))
}

fn day(d: NaiveDate) -> String {
    d.to_string()
}

async fn journal(t: &T, on: NaiveDate, debit: &str, credit: &str, amount: &str) {
    let (dr, cr) = (t.account(debit).await, t.account(credit).await);
    t.post(
        "JournalEntry",
        json!({"company": t.company, "posting_date": day(on), "accounts": [{"account": dr, "debit": amount}, {"account": cr, "credit": amount}]}),
    )
    .await;
}

async fn scenario() {
    let url = std::env::var("FERRUM_ERP_FINREP_TEST_DATABASE_URL").unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum_erp_finrep_test".into());
    let t = Arc::new(T::boot(url, |_, _| {}).await);
    let today = t.ctx.today();
    // Last fiscal year, so a comparison a year back has entries of its own.
    let fy = ferrum_domain::reports::fy_start(today, 4);
    let last_start = NaiveDate::from_ymd_opt(fy.year() - 1, fy.month(), 1).unwrap();
    t.insert(
        "FiscalYear",
        json!({"year_name": format!("FY {}", last_start.year()), "company": t.company, "start_date": day(last_start), "end_date": day(fy - Duration::days(1))}),
    )
    .await;
    let a_year_ago = ferrum_app_erp::periods::add_months(today, -12);
    journal(&t, a_year_ago, "Cash", "Capital Stock", "1000").await;
    journal(&t, a_year_ago, "Cash", "Sales", "300").await;
    journal(&t, today, "Cash", "Capital Stock", "2500").await;
    journal(&t, today, "Cash", "Sales", "700.10").await;
    journal(&t, today, "Rent", "Cash", "120.05").await;

    let mut failed = Vec::new();
    macro_rules! part {
        ($name:ident) => {
            if let Err(e) = tokio::spawn($name(t.clone())).await {
                failed.push(format!("{}: {e}", stringify!($name)));
            }
        };
    }
    part!(balance_sheet_by_type_balances_with_unclosed_profit);
    part!(income_statement_by_type_equals_profit_and_loss);
    part!(range_compares_numbers_as_numbers);
    part!(account_in_no_row_is_unplaced);
    part!(previous_year_column_matches_balance_sheet_compare);
    part!(formula_cycle_refused);
    part!(formula_naming_a_missing_code_refused);
    part!(division_by_zero_is_empty);
    part!(only_callers_reading_every_journal_entry);
    part!(dashboard_chart_runs_it_by_layout_name);
    assert!(failed.is_empty(), "parts that failed: {failed:#?}");
}

async fn seeded(t: &T, name: &str) -> String {
    t.find_one("FinancialReport", json!({"report_name": name})).await["id"].as_str().unwrap().to_string()
}

async fn balance_sheet_by_type_balances_with_unclosed_profit(t: Arc<T>) {
    let id = seeded(&t, "Balance Sheet by Type").await;
    let today = day(t.ctx.today());
    let s = run_as(&t, &t.ctx, &id, json!({"to_date": today})).await.expect("run");
    let bs = t.report("balance_sheet", &[("as_of", &today)]).await;
    assert_eq!(amount(&s, "Assets", "C1"), dec(&bs["totals"]["assets"]), "{s}");
    assert_eq!(amount(&s, "Assets", "C1"), amount(&s, "Liabilities and Equity", "C1"), "the sheet balances: {s}");
    assert_eq!(amount(&s, "Unclosed Profit", "C1"), amount(&bs, "Profit/loss not yet closed to equity", "amount"), "{s}");
    assert_eq!(amount(&s, "Unclosed Profit", "C1"), n("880.05"), "300 + 700.10 - 120.05: {s}");
    assert!(s["meta"]["unplaced"].as_array().is_none_or(|u| u.is_empty()), "every account has a row: {s}");
    assert_eq!(s["meta"]["currency"], json!("INR"));
    assert_eq!(row(&s, "Liabilities and Equity")["_bold"], json!(true));
}

async fn income_statement_by_type_equals_profit_and_loss(t: Arc<T>) {
    let id = seeded(&t, "Income Statement by Type").await;
    let (from, to) = (day(t.ctx.today() - Duration::days(40)), day(t.ctx.today()));
    let s = run_as(&t, &t.ctx, &id, json!({"from_date": from, "to_date": to})).await.expect("run");
    let pl = t.report("profit_and_loss", &[("from_date", &from), ("to_date", &to)]).await;
    assert_eq!(amount(&s, "Net Profit", "C1"), dec(&pl["totals"]["net_profit"]), "{s}");
    assert_eq!(amount(&s, "Income", "C1"), dec(&pl["totals"]["income"]));
    assert_eq!(amount(&s, "Expenses", "C1"), dec(&pl["totals"]["expense"]));
    // Each account beneath its row, with the ledger to drill into.
    let sales = row(&s, "4110 - Sales");
    assert_eq!(dec(&sales["C1"]), n("700.10"));
    assert_eq!(sales["_drill"]["report"], json!("general_ledger"));
    // The same period a year before, and the change.
    assert_eq!(amount(&s, "Net Profit", "C3"), amount(&s, "Net Profit", "C1") - amount(&s, "Net Profit", "C2"), "{s}");
    // Amounts are exact text at the currency's precision, never a float.
    assert!(row(&s, "Net Profit")["C1"].is_string(), "{s}");
}

async fn range_compares_numbers_as_numbers(t: Arc<T>) {
    let id = layout(
        &t,
        "Range",
        json!([{"code": "R10", "label": "Cash and receivables", "kind": "Accounts", "accounts_from": "999", "accounts_to": "1131"}]),
        json!([{"code": "C1", "label": "Now", "kind": "Balance"}]),
    )
    .await
    .expect("saved");
    let s = run_as(&t, &t.ctx, &id, json!({"to_date": day(t.ctx.today())})).await.expect("run");
    let expected: Vec<(Option<Decimal>,)> = t
        .sql(
            "select sum(l.debit - l.credit) from journal_line l join e_account a on a.id = l.account_id \
             where l.company_id = $1 and a.account_number ~ '^[0-9]+$' and a.account_number::numeric between 999 and 1131",
            t.company.parse().unwrap(),
        )
        .await;
    let expected = expected[0].0.unwrap_or_default();
    assert!(!expected.is_zero());
    assert_eq!(amount(&s, "Cash and receivables", "C1"), expected, "1111 and 1131 lie between 999 and 1131 as numbers, not as text: {s}");
    let reversed = layout(
        &t,
        "Range the wrong way",
        json!([{"code": "R10", "label": "Backwards", "kind": "Accounts", "accounts_from": "1131", "accounts_to": "999"}]),
        json!([{"code": "C1", "label": "Now", "kind": "Balance"}]),
    )
    .await
    .unwrap_err();
    assert!(reversed.contains("R10"), "{reversed}");
}

async fn account_in_no_row_is_unplaced(t: Arc<T>) {
    let id = layout(
        &t,
        "Assets only",
        json!([{"code": "R10", "label": "Assets", "kind": "Accounts", "root_type": "Asset"}]),
        json!([{"code": "C1", "label": "Now", "kind": "Balance"}]),
    )
    .await
    .expect("saved");
    let s = run_as(&t, &t.ctx, &id, json!({"to_date": day(t.ctx.today())})).await.expect("run");
    let unplaced: Vec<String> = s["meta"]["unplaced"].as_array().unwrap().iter().map(|u| u["account"].as_str().unwrap().to_string()).collect();
    assert!(unplaced.contains(&"3100 - Capital Stock".to_string()) && unplaced.contains(&"4110 - Sales".to_string()), "{unplaced:?}");
    assert!(!unplaced.iter().any(|u| u.contains("Cash")), "{unplaced:?}");
    assert_eq!(s["meta"]["unplaced_count"], json!(unplaced.len()));
    // With a row for the profit not yet closed, income and expense accounts are placed.
    let id = layout(
        &t,
        "Assets and profit",
        json!([{"code": "R10", "label": "Assets", "kind": "Accounts", "root_type": "Asset"}, {"code": "R20", "label": "Profit", "kind": "Unclosed Profit"}]),
        json!([{"code": "C1", "label": "Now", "kind": "Balance"}]),
    )
    .await
    .expect("saved");
    let s = run_as(&t, &t.ctx, &id, json!({"to_date": day(t.ctx.today())})).await.expect("run");
    let unplaced: Vec<String> = s["meta"]["unplaced"].as_array().unwrap().iter().map(|u| u["account"].as_str().unwrap().to_string()).collect();
    assert_eq!(unplaced, vec!["3100 - Capital Stock".to_string()], "{s}");
}

async fn previous_year_column_matches_balance_sheet_compare(t: Arc<T>) {
    let id = seeded(&t, "Balance Sheet by Type").await;
    let today = day(t.ctx.today());
    let s = run_as(&t, &t.ctx, &id, json!({"to_date": today})).await.expect("run");
    let bs = t.report("balance_sheet", &[("as_of", &today), ("compare", "Previous year")]).await;
    assert_eq!(amount(&s, "Assets", "C2"), amount(&bs, "Total Assets", "amount_1"), "{s}");
    assert_eq!(amount(&s, "Assets", "C2"), n("1300"), "{s}");
}

async fn formula_cycle_refused(t: Arc<T>) {
    let e = layout(
        &t,
        "Cycle",
        json!([{"code": "R10", "label": "A", "kind": "Formula", "formula": "[R20] + 1"}, {"code": "R20", "label": "B", "kind": "Formula", "formula": "[R10] * 2"}]),
        json!([{"code": "C1", "label": "Now", "kind": "Balance"}]),
    )
    .await
    .unwrap_err();
    assert!(e.contains("cycle") && e.contains("R10"), "{e}");
    let e = layout(
        &t,
        "Column cycle",
        json!([{"code": "R10", "label": "A", "kind": "Accounts", "root_type": "Asset"}]),
        json!([{"code": "C1", "label": "A", "kind": "Formula", "formula": "[C2]"}, {"code": "C2", "label": "B", "kind": "Formula", "formula": "[C1]"},
               {"code": "C3", "label": "C", "kind": "Balance"}]),
    )
    .await
    .unwrap_err();
    assert!(e.contains("cycle"), "{e}");
}

async fn formula_naming_a_missing_code_refused(t: Arc<T>) {
    let e = layout(
        &t,
        "Missing",
        json!([{"code": "R10", "label": "A", "kind": "Accounts", "root_type": "Asset"}, {"code": "R20", "label": "B", "kind": "Formula", "formula": "[R10] - [R99]"}]),
        json!([{"code": "C1", "label": "Now", "kind": "Balance"}]),
    )
    .await
    .unwrap_err();
    assert!(e.contains("R99"), "{e}");
    let e = layout(
        &t,
        "Missing column",
        json!([{"code": "R10", "label": "A", "kind": "Accounts", "root_type": "Asset"}]),
        json!([{"code": "C1", "label": "Now", "kind": "Balance"}, {"code": "C2", "label": "B", "kind": "Formula", "formula": "[C1] - [C9]"}]),
    )
    .await
    .unwrap_err();
    assert!(e.contains("C9"), "{e}");
    let e = layout(
        &t,
        "Bad code",
        json!([{"code": "1R", "label": "A", "kind": "Accounts", "root_type": "Asset"}]),
        json!([{"code": "C1", "label": "Now", "kind": "Balance"}]),
    )
    .await
    .unwrap_err();
    assert!(e.contains("1R"), "{e}");
}

async fn division_by_zero_is_empty(t: Arc<T>) {
    let id = layout(
        &t,
        "Ratios",
        json!([{"code": "R10", "label": "Assets", "kind": "Accounts", "root_type": "Asset"},
               {"code": "R20", "label": "Nothing", "kind": "Accounts", "account_type": "No Such Type"},
               {"code": "R30", "label": "Assets over nothing", "kind": "Formula", "formula": "[R10] / [R20]"},
               {"code": "R40", "label": "A third of the assets", "kind": "Formula", "formula": "[R10] / 3"}]),
        json!([{"code": "C1", "label": "Now", "kind": "Balance"}]),
    )
    .await
    .expect("saved");
    let s = run_as(&t, &t.ctx, &id, json!({"to_date": day(t.ctx.today())})).await.expect("run");
    assert_eq!(row(&s, "Assets over nothing")["C1"], Value::Null, "{s}");
    let third = row(&s, "A third of the assets")["C1"].as_str().unwrap().to_string();
    assert!(third.split('.').nth(1).is_none_or(|d| d.len() <= 2), "at the currency's precision: {third}");
    assert_eq!(n(&third), (amount(&s, "Assets", "C1") / Decimal::from(3)).round_dp(2));
}

async fn only_callers_reading_every_journal_entry(t: Arc<T>) {
    let id = seeded(&t, "Income Statement by Type").await;
    let k = &t.k;
    let own: ferrum_meta::types::PermissionDef = serde_json::from_value(json!({"entity": "JournalEntry", "read": true, "if_owner": true})).unwrap();
    k.set_role_permission(&t.ctx, "Own Journals", &own).await.expect("role");
    let layouts: ferrum_meta::types::PermissionDef = serde_json::from_value(json!({"entity": "FinancialReport", "read": true})).unwrap();
    k.set_role_permission(&t.ctx, "Own Journals", &layouts).await.expect("role");
    let clerk = k.create_user(&t.ctx, "own@finrep.test", "Own", Some("Correct-Horse-9"), &["Own Journals".into()], false).await.unwrap();
    let clerk = k.load_ctx(t.ctx.tenant, clerk, None, "it".into()).await.unwrap();
    let refused = run_as(&t, &clerk, &id, json!({})).await.unwrap_err();
    assert!(refused.contains("Forbidden"), "own entries only cannot see the books' figures: {refused}");
    let p: HashMap<String, String> = [("company".to_string(), t.company.clone()), ("report".to_string(), id.clone())].into();
    let refused = ferrum_domain::reports::run(k, &clerk, "financial_statement", &p).await;
    assert!(matches!(refused, Err(ferrum_kernel::Error::Forbidden(_))), "{refused:?}");
    // No right on journal entries at all: refused too, never a number.
    let none: ferrum_meta::types::PermissionDef = serde_json::from_value(json!({"entity": "FinancialReport", "read": true})).unwrap();
    k.set_role_permission(&t.ctx, "Layouts Only", &none).await.expect("role");
    let other = k.create_user(&t.ctx, "layouts@finrep.test", "Layouts", Some("Correct-Horse-9"), &["Layouts Only".into()], false).await.unwrap();
    let other = k.load_ctx(t.ctx.tenant, other, None, "it".into()).await.unwrap();
    assert!(run_as(&t, &other, &id, json!({})).await.unwrap_err().contains("Forbidden"));
    // An accounts manager reads every entry and gets the statement.
    let manager = k.create_user(&t.ctx, "books@finrep.test", "Books", Some("Correct-Horse-9"), &["Accounts Manager".into()], false).await.unwrap();
    let manager = k.load_ctx(t.ctx.tenant, manager, None, "it".into()).await.unwrap();
    let s = run_as(&t, &manager, &id, json!({})).await.expect("the manager runs it");
    assert!(s["rows"].as_array().is_some_and(|r| !r.is_empty()), "{s}");
}

async fn dashboard_chart_runs_it_by_layout_name(t: Arc<T>) {
    // A chart of the built-in report keeps its parameters as text: a layout's name keeps a shipped dashboard portable.
    let catalog = ferrum_domain::reports::catalog();
    let entry = catalog.as_array().unwrap().iter().find(|r| r["name"] == json!("financial_statement")).expect("in the catalog").clone();
    let report = entry["params"].as_array().unwrap().iter().find(|p| p["name"] == json!("report")).expect("a report parameter").clone();
    assert_eq!((report["type"].clone(), report["to"].clone(), report["required"].clone()), (json!("link"), json!("FinancialReport"), json!(true)));
    let today = day(t.ctx.today());
    let by_name = t.report("financial_statement", &[("report", "Income Statement by Type"), ("to_date", &today)]).await;
    let id = seeded(&t, "Income Statement by Type").await;
    let by_id = t.report("financial_statement", &[("report", &id), ("to_date", &today)]).await;
    assert_eq!(by_name["rows"], by_id["rows"]);
    assert_eq!(amount(&by_name, "Net Profit", "C1"), amount(&by_id, "Net Profit", "C1"));
    let missing = ferrum_domain::reports::run(
        &t.k,
        &t.ctx,
        "financial_statement",
        &[("company".to_string(), t.company.clone()), ("report".to_string(), "No Such Layout".to_string())].into(),
    )
    .await;
    assert!(matches!(missing, Err(ferrum_kernel::Error::NotFound(_))), "{missing:?}");
}
