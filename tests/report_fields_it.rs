//! K0-7 against a real PostgreSQL (`FERRUM_ERP_REPORTFIELDS_TEST_DATABASE_URL`, default
//! `postgres://ferrum:ferrum@localhost:5432/ferrum_erp_reportfields_test`; reset first): a report never groups, filters
//! or shows by a field its reader cannot read. A role reads journal entries but not the cost centre, nor the
//! remarks, of their lines: the ledger grouped by cost centre is refused (and so is narrowing by it), and the
//! columns it would have shown are left out, rows and all. The administrator's report is whole.
//! (The default grouping falling back to a readable one is in `addons/mfg-ops/tests/mfg_ops_it.rs`: ERP's own
//! statements have no default grouping.)

mod common;
use common::*;
use ferrum_kernel::Error;
use serde_json::{Value, json};
use std::collections::HashMap;

#[test]
fn report_fields() {
    run(scenario());
}

async fn scenario() {
    let url = url("FERRUM_ERP_REPORTFIELDS_TEST_DATABASE_URL", "ferrum_erp_reportfields_test");
    let t = T::boot(url, |_, _| {}).await;
    let c = t.company.clone();
    let (rent, cash) = (t.account("Rent").await, t.account("Cash").await);
    let plant = uid(&t.insert("CostCenter", json!({"cost_center_name": "Plant", "company": c})).await).to_string();
    t.post(
        "JournalEntry",
        json!({"company": c, "accounts": [{"account": rent, "debit": "40", "cost_center": plant, "remarks": "fuel"}, {"account": cash, "credit": "40"}]}),
    )
    .await;
    // A role that reads journal entries, accounts and companies, but not the cost centre or the remarks of a line.
    for rule in [
        json!({"entity": "JournalEntry", "read": true}),
        json!({"entity": "Account", "read": true}),
        json!({"entity": "Company", "read": true}),
        json!({"entity": "JournalEntryAccount", "read": true, "hide": ["cost_center", "remarks"]}),
    ] {
        let rule: ferrum_meta::types::PermissionDef = serde_json::from_value(rule).unwrap();
        t.k.set_role_permission(&t.ctx, "Ledger Readers", &rule).await.expect("role");
    }
    let id = t.k.create_user(&t.ctx, "ledger@fin.test", "Ledger", Some("Correct-Horse-9"), &["Ledger Readers".into()], false).await.expect("user");
    let reader = t.k.load_ctx(t.ctx.tenant, id, None, "it".into()).await.unwrap();
    let ask = |extra: &[(&str, &str)]| {
        let mut p: HashMap<String, String> = extra.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        p.insert("company".into(), c.clone());
        p
    };
    let run_as = |who: &ferrum_kernel::Ctx, name: &'static str, p: HashMap<String, String>| {
        let (k, who) = (t.k.clone(), who.clone());
        async move { ferrum_domain::reports::run(&k, &who, name, &p).await }
    };

    // a_report_refuses_grouping_by_a_field_the_caller_cannot_read: the ledger and the statements, a grouping, a
    // dimension filter and a cost centre filter alike; the same asks of the administrator are answered.
    for (name, p) in [
        ("general_ledger", ask(&[("group_by", "cost_center")])),
        ("trial_balance", ask(&[("group_by", "cost_center")])),
        ("profit_and_loss", ask(&[("group_by", "cost_center")])),
        ("general_ledger", ask(&[("dimension", "cost_center"), ("dimension_value", &plant)])),
        ("general_ledger", ask(&[("cost_center", &plant)])),
    ] {
        let e = run_as(&reader, name, p.clone()).await.unwrap_err();
        assert!(matches!(e, Error::Forbidden(_)), "{name} {p:?}: {e:?}");
        run_as(&t.ctx, name, p).await.unwrap_or_else(|e| panic!("the administrator reads it: {name}: {e:?}"));
    }

    // a_report_leaves_out_columns_the_caller_cannot_read: the ledger, ungrouped, shows the reader no remarks, in no row
    // either; the administrator's has them. Account and amounts stay.
    let seen = run_as(&reader, "general_ledger", ask(&[])).await.expect("the reader runs the ledger");
    let names = |r: &Value| r["columns"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(!names(&seen).contains(&"remarks".to_string()) && names(&seen).contains(&"account".to_string()), "{:?}", names(&seen));
    assert!(seen["rows"].as_array().unwrap().iter().all(|r| r.get("remarks").is_none()), "a left-out column is in no row: {seen}");
    let whole = run_as(&t.ctx, "general_ledger", ask(&[])).await.unwrap();
    assert!(names(&whole).contains(&"remarks".to_string()), "{:?}", names(&whole));
    assert!(whole["rows"].as_array().unwrap().iter().any(|r| r["remarks"] == json!("fuel")), "{whole}");
    // Grouped by what the reader may read (the administrator's grouping shows its column; the reader's would not be allowed).
    let grouped = run_as(&t.ctx, "general_ledger", ask(&[("group_by", "cost_center")])).await.unwrap();
    assert!(names(&grouped).contains(&"group".to_string()), "a grouped ledger names its group column: {:?}", names(&grouped));
}
