//! Lists and rows as parameters (declare-lists), against a real PostgreSQL (`FERRUM_ERP_PARAMS_TEST_DATABASE_URL`, default
//! `postgres://ferrum:ferrum@localhost:5432/ferrum_erp_params_test`; reset first). Every action of ERP and its add-ons
//! that takes a list declares it, with each row's fields: the gate refuses a row key, an item or a shape the declaration
//! does not have before the handler runs, and lets a well-formed list through to the record (here an id of nothing, so
//! the next thing it meets is "not found"; the suites that call these actions on real records show the handlers take
//! the declared rows).

mod common;

use common::{T, run};
use ferrum_kernel::Error;
use serde_json::json;
use std::path::Path;
use uuid::Uuid;

#[test]
fn every_list_parameter_is_declared() {
    run(scenario());
}

async fn scenario() {
    let url = std::env::var("FERRUM_ERP_PARAMS_TEST_DATABASE_URL").unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum_erp_params_test".into());
    // The add-ons' packages as they are declared (their hooks are not needed: the gate checks before any handler).
    let t = T::boot(url, |packages, _| {
        for dir in ["addons/finance/packages/finance", "addons/procurement/packages/procurement"] {
            packages.push(ferrum_meta::catalog::load_package_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join(dir)).expect("an add-on's package"));
        }
    })
    .await;
    let nothing = Uuid::now_v7();
    let some = Uuid::now_v7().to_string();
    // (entity, action, a well-formed call, a call with what the declaration does not have)
    let cases = [
        (
            "SalesOrder",
            "update_items",
            json!({"items": [{"line": 1, "qty": "2"}, {"item": some, "qty": 1}]}),
            json!({"items": [{"line": 1, "qty": "2", "rate": "9"}]}),
        ),
        (
            "PurchaseOrder",
            "update_items",
            json!({"items": [{"line": 1, "schedule_date": "2026-12-01"}]}),
            json!({"items": [{"line": 1, "delivery_date": "2026-12-01"}]}),
        ),
        (
            "BankTransaction",
            "reconcile",
            json!({"vouchers": [{"payment_document": "JournalEntry", "payment_entry": some, "allocated_amount": "5"}]}),
            json!({"vouchers": [{"payment_document": "JournalEntry", "payment_entry": some, "reference": "x"}]}),
        ),
        ("Subscription", "change_plans", json!({"plans": [{"plan": some, "qty": "1"}]}), json!({"plans": [{"plan": some, "qty": "1", "id": some}]})),
        // Declared `ask: false`: checked at the gate like any other, never asked by the record page (procurement_it).
        ("MaterialRequest", "make_purchase_order", json!({"items": [some]}), json!({"items": [{"line": some}]})),
        ("MaterialRequest", "make_rfq", json!({"items": [some], "suppliers": [some]}), json!({"suppliers": ["not an id"]})),
        ("MaterialRequest", "make_work_order", json!({"items": [some]}), json!({"items": [7]})),
        ("MaterialRequest", "make_stock_entry", json!({"items": [some]}), json!({"items": "all"})),
        ("RequestForQuotation", "send", json!({"suppliers": [some]}), json!({"suppliers": [{"supplier": some}]})),
    ];
    for (entity, action, good, bad) in cases {
        let e = t.k.run_action(&t.ctx, entity, nothing, action, bad.clone()).await.unwrap_err();
        assert!(matches!(e, Error::Validation(_)), "{entity}.{action} refuses {bad} at the gate: {e:?}");
        let e = t.k.run_action(&t.ctx, entity, nothing, action, good.clone()).await.unwrap_err();
        assert!(matches!(e, Error::NotFound(_)), "{entity}.{action} lets {good} through to the record: {e:?}");
    }
}
