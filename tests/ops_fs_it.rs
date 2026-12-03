//! Stock issued and an invoice drafted for another app's record (erp-ops-fs: `inventory.company.issue_stock`, `cancel_issue`,
//! `stock_available`, `selling.company.draft_invoice`), called the way an app calls them (`Kernel::call_tx` with the vault handle
//! its registration took, in its own transaction) against a real PostgreSQL (`FERRUM_ERP_OPS_FS_TEST_DATABASE_URL`,
//! reset first). Each acts for the person: their rights decide. An issue moves stock and posts once under one key, and
//! is refused without the right, in a closed period and below zero stock; a drafted invoice totals what the same lines
//! entered by hand total; a caller who may not read the customer is refused. Called directly the caller's rights decide;
//! called by the app through its granted use, the grant does (DECISIONS 21 Nov), and rates and discounts are kept.

use ferrum_kernel::capability::{Invocation, Receipt};
use ferrum_kernel::tenant::NewTenant;
use ferrum_kernel::vault::Vault;
use ferrum_kernel::{Ctx, Db, DbConfig, Doc, Error, HookRegistry, Kernel, KernelSettings, ListQuery, Result};
use ferrum_meta::Catalog;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const CALLER: &str = r#"
package: caller
version: 0.1.0
label: Caller
depends: [inventory, selling]
uses:
  - {capability: inventory.company.issue_stock, version: '^0.1'}
  - {capability: inventory.company.cancel_issue, version: '^0.1'}
  - {capability: inventory.company.stock_available, version: '^0.1'}
  - {capability: selling.company.draft_invoice, version: '^0.2'}
"#;
const JOB: &str = r#"
- name: CallerJob
  label: Caller Job
  kind: master
  title_field: title
  fields:
    - {name: title, type: data, required: true}
"#;

fn obj(v: Value) -> Doc {
    v.as_object().cloned().unwrap()
}

fn n(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn dec(v: &Value) -> Decimal {
    match v {
        Value::Number(x) => Decimal::from_str(&x.to_string()).unwrap(),
        _ => Decimal::from_str(v.as_str().unwrap_or("0")).unwrap(),
    }
}

fn uid(v: &Value) -> Uuid {
    v.as_str().unwrap().parse().unwrap()
}

fn opener(url: &str) -> ferrum_kernel::vault::Opener {
    ferrum_kernel::vault::Opener {
        database_url: url.to_string(),
        file: "/nonexistent/root.key".into(),
        kdf: ferrum_kernel::vault::Kdf { m_kib: 64, t: 1, p: 1 },
        ..Default::default()
    }
}

async fn call(k: &Kernel, vault: &Vault, ctx: &Ctx, inv: Invocation) -> Result<Receipt> {
    let mut tx = k.db.tenant_tx(ctx.tenant).await.unwrap();
    let done = k.call_tx(vault, ctx, &mut tx, &inv).await?;
    tx.commit().await.unwrap();
    Ok(done)
}

fn says(e: &Error, needle: &str) -> bool {
    format!("{e:?}").contains(needle)
}

#[test]
fn stock_and_invoices_for_another_apps_record() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().thread_stack_size(16 << 20).build().unwrap();
    rt.block_on(async { tokio::spawn(scenario()).await.unwrap() });
}

async fn scenario() {
    let url = std::env::var("FERRUM_ERP_OPS_FS_TEST_DATABASE_URL").unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum_erp_ops_fs_test".into());
    let db = Db::connect(DbConfig { url: url.clone(), max_connections: 10, ..Default::default() }).await.expect("connect");
    sqlx::raw_sql("drop schema if exists vault cascade; drop schema if exists public cascade; create schema public;").execute(&db.pool).await.expect("reset");
    ferrum_kernel::vault::open(&db, opener(&url), false).await.expect("the vault");
    let mut packages = ferrum_domain::packages().expect("the shared packages");
    packages.extend(ferrum_app_erp::packages().expect("ERP's packages"));
    packages.extend(ferrum_meta::catalog::load_embedded(&[("caller", "package.yaml", CALLER), ("caller", "entities/job.yaml", JOB)]).expect("the caller"));
    let mut hooks = HookRegistry::default();
    ferrum_domain::register(&mut hooks);
    let erp_packages: Vec<String> = ferrum_app_erp::packages().unwrap().iter().map(|p| p.name().to_string()).collect();
    hooks.app("erp", &[], ferrum_app_erp::register);
    hooks.own("erp", &erp_packages);
    let handle: Arc<Mutex<Option<Vault>>> = Arc::default();
    let kept = handle.clone();
    hooks.app("caller", &[], move |h| *kept.lock().unwrap() = Some(h.vault()));
    hooks.own("caller", &["caller".to_string()]);
    let vault = handle.lock().unwrap().clone().expect("the caller's handle");
    let k: Arc<Kernel> = Kernel::boot(db, Catalog::from_packages(packages).unwrap(), hooks, KernelSettings::default(), None).await.expect("boot");
    ferrum_domain::maintenance(&k).await.expect("maintenance");
    let tenant = k
        .create_tenant(NewTenant {
            slug: "fs".into(),
            name: "Field Co".into(),
            admin_email: "admin@fs.test".into(),
            admin_password: "Correct-Horse-9".into(),
            admin_name: None,
            packages: ["core", "accounting", "inventory", "selling", "caller"].iter().map(|s| s.to_string()).collect(),
            settings: None,
        })
        .await
        .unwrap();
    let session = k.login("fs", "admin@fs.test", "Correct-Horse-9").await.unwrap();
    let admin: Ctx = k.load_ctx(tenant, session.user, Some(session.token_version), "it".into()).await.unwrap();
    let find = |entity: &'static str, filters: Value| {
        let (k, ctx) = (k.clone(), admin.clone());
        async move {
            let q = ListQuery { filters: ferrum_kernel::query::parse_filters(&filters).unwrap(), ..Default::default() };
            k.list(&ctx, entity, &q).await.unwrap().rows.remove(0)
        }
    };
    let sql_n = |q: &'static str, a: Uuid| {
        let k = k.clone();
        async move {
            let mut tx = k.db.tenant_tx(tenant).await.unwrap();
            let v: Option<Decimal> = sqlx::query_scalar(q).bind(tenant).bind(a).fetch_one(&mut *tx).await.unwrap();
            v.unwrap_or_default()
        }
    };
    let inr = find("Currency", json!({"code": "INR"})).await;
    let cid = uid(&k.insert(&admin, "Company", obj(json!({"company_name": "Field Co", "abbr": "FC", "default_currency": inr["id"]}))).await.unwrap()["id"]);
    let stores = uid(&find("Warehouse", json!({"company": cid.to_string(), "warehouse_name": "Stores"})).await["id"]);
    let group = find("ItemGroup", json!({"group_name": "Products"})).await;
    let nos = find("Uom", json!({"uom_name": "Nos"})).await;
    let filter = uid(&k
        .insert(
            &admin,
            "Item",
            obj(json!({"item_code": "FILTER", "item_name": "Filter", "item_group": group["id"], "stock_uom": nos["id"], "is_stock_item": true})),
        )
        .await
        .unwrap()["id"]);
    let receipt = k
        .insert(
            &admin,
            "StockEntry",
            obj(
                json!({"purpose": "Material Receipt", "company": cid, "items": [{"item": filter, "qty": "10", "basic_rate": "5", "target_warehouse": stores}]}),
            ),
        )
        .await
        .unwrap();
    k.submit(&admin, "StockEntry", uid(&receipt["id"]), None).await.expect("ten filters in");
    let job = uid(&k.insert(&admin, "CallerJob", obj(json!({"title": "Job 1"}))).await.unwrap()["id"]);
    let issue = |qty: &str, key: &str| {
        Invocation::new(
            "inventory.company.issue_stock",
            json!({"id": cid, "params": {"warehouse": stores, "reference": {"entity": "CallerJob", "id": job, "label": "Job 1"},
                   "lines": [{"item": filter, "qty": qty}]}}),
        )
        .key(key)
    };
    let held = || sql_n("select sum(qty) from stock_balance where tenant_id = $1 and item_id = $2", filter);
    let issues = || sql_n("select count(*)::numeric from e_stock_entry where tenant_id = $1 and reference_id = $2::uuid::text and docstatus = 1", job);

    // ── an issue moves stock and posts once under one key ──
    let first = call(&k, &vault, &admin, issue("3", "job-1-parts")).await.expect("issued");
    assert_eq!(first.result["value"]["currency"], json!("INR"), "{:?}", first.result);
    assert_eq!(dec(&first.result["value"]["amount"]), n("15"), "valued by the stock entry's own path: {:?}", first.result);
    let again = call(&k, &vault, &admin, issue("3", "job-1-parts")).await.expect("the same key again");
    assert!(again.repeated, "a repeat answers repeated");
    assert_eq!(held().await, n("7"), "three filters left once");
    assert_eq!(issues().await, n("1"), "one issue for the job");
    let entry = uid(&first.result["id"]);
    let posted = sql_n("select count(*)::numeric from journal_entry where tenant_id = $1 and source_id = $2", entry).await;
    assert_eq!(posted, n("1"), "posted once");
    let doc = k.get(&admin, "StockEntry", entry, false).await.unwrap();
    assert_eq!((doc["reference_entity"].clone(), doc["reference_label"].clone()), (json!("CallerJob"), json!("Job 1")));

    // ── refused: below zero, without the right, a line's quantity named, in a closed period ──
    let e = call(&k, &vault, &admin, issue("50", "job-1-too-many")).await.unwrap_err();
    assert!(!says(&e, "repeated") && held().await == n("7"), "fifty when seven are held is refused: {e:?}");
    let user = k.create_user(&admin, "sales@fs.test", "Sales", Some("Correct-Horse-9"), &["Sales User".into()], false).await.unwrap();
    let seller = k.load_ctx(tenant, user, None, "it".into()).await.unwrap();
    // Called directly, the caller's rights decide: a seller may not make stock entries.
    let e = k.invoke(&seller, issue("1", "job-1-seller")).await.unwrap_err();
    assert!(matches!(e, Error::Forbidden(_)) || says(&e, "Forbidden"), "the person's rights decide: {e:?}");
    assert_eq!(held().await, n("7"));
    // Called by the app through its granted use, the grant is the right: a technician with no ERP rights is served,
    // recorded as who acted.
    let user = k.create_user(&admin, "tech@fs.test", "Tech", Some("Correct-Horse-9"), &[], false).await.unwrap();
    let tech = k.load_ctx(tenant, user, None, "it".into()).await.unwrap();
    let by_use = call(&k, &vault, &tech, issue("1", "job-1-tech")).await.expect("served through the use");
    assert_eq!(held().await, n("6"));
    let made = k.get(&admin, "StockEntry", uid(&by_use.result["id"]), false).await.unwrap();
    assert_eq!(made["created_by"], json!(user.to_string()), "the person is who acted: {made:?}");
    // The audit names the app beside the person: an entry on the stock entry with the person as actor and the app.
    let audited = |entry: Uuid, op: &'static str| {
        let k = k.clone();
        async move {
            let mut tx = k.db.tenant_tx(tenant).await.unwrap();
            let row: Option<(Option<Uuid>, Option<String>)> = sqlx::query_as(
                "select actor, diff->>'app' from audit_event where tenant_id = $1 and entity = 'StockEntry' and record_id = $2 \
                 and action = 'app_call' and diff->>'operation' = $3",
            )
            .bind(tenant)
            .bind(entry)
            .bind(op)
            .fetch_optional(&mut *tx)
            .await
            .unwrap();
            row
        }
    };
    let by_use_id = uid(&by_use.result["id"]);
    assert_eq!(audited(by_use_id, "inventory.company.issue_stock").await, Some((Some(user), Some("caller".into()))), "person and app audited");
    let back = Invocation::new("inventory.company.cancel_issue", json!({"id": cid, "params": {"entry": by_use.result["id"]}})).key("job-1-tech-back");
    call(&k, &vault, &tech, back).await.expect("and cancelled through the use");
    assert_eq!(held().await, n("7"));
    assert_eq!(audited(by_use_id, "inventory.company.cancel_issue").await, Some((Some(user), Some("caller".into()))), "the cancel too");
    // Charged to the company's own cost of goods sold: that ledger and the stock ledger move by the valuation, and the
    // cancel moves them back; a role the company has no account for is refused by name.
    let cogs = Invocation::new(
        "inventory.company.issue_stock",
        json!({"id": cid, "params": {"warehouse": stores, "charge_to": "cogs_account", "reference": {"entity": "CallerJob", "id": job, "label": "Job 1"},
               "lines": [{"item": filter, "qty": "2"}]}}),
    )
    .key("job-1-cogs");
    let co_doc = k.get(&admin, "Company", cid, false).await.unwrap();
    let on = |role: &'static str| {
        let (k, account) = (k.clone(), uid(&co_doc[role]));
        async move {
            let mut tx = k.db.tenant_tx(tenant).await.unwrap();
            let v: Option<Decimal> = sqlx::query_scalar("select sum(debit - credit) from journal_line where tenant_id = $1 and account_id = $2")
                .bind(tenant)
                .bind(account)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            v.unwrap_or_default()
        }
    };
    let (cogs0, stock0) = (on("cogs_account").await, on("default_inventory_account").await);
    let charged = call(&k, &vault, &tech, cogs).await.expect("charged to cost of goods sold");
    assert_eq!(on("cogs_account").await - cogs0, n("10"), "two filters at 5 on cost of goods sold: {:?}", charged.result);
    assert_eq!(on("default_inventory_account").await - stock0, n("-10"), "and the stock ledger by the same");
    let back = Invocation::new("inventory.company.cancel_issue", json!({"id": cid, "params": {"entry": charged.result["id"]}})).key("job-1-cogs-back");
    call(&k, &vault, &tech, back).await.expect("cancelled");
    assert_eq!(on("cogs_account").await, cogs0, "the cancel reverses to the same account");
    assert_eq!(held().await, n("7"));
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update e_company set default_expense_account = null where tenant_id = $1 and id = $2")
            .bind(tenant)
            .bind(cid)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let none_set = Invocation::new(
        "inventory.company.issue_stock",
        json!({"id": cid, "params": {"warehouse": stores, "charge_to": "default_expense_account", "reference": {"entity": "CallerJob", "id": job},
               "lines": [{"item": filter, "qty": "1"}]}}),
    )
    .key("job-1-no-account");
    let e = call(&k, &vault, &tech, none_set).await.unwrap_err();
    assert!(says(&e, "default_expense_account"), "{e:?}");
    assert_eq!(held().await, n("7"));
    // A use the app did not declare is refused.
    let undeclared = Invocation::new("selling.company.customer_for", json!({"id": cid, "params": {"name": "Nobody"}})).key("job-1-undeclared");
    assert!(call(&k, &vault, &tech, undeclared).await.is_err(), "no use declared, no call");
    let e = call(&k, &vault, &admin, issue("0", "job-1-zero")).await.unwrap_err();
    assert!(says(&e, "lines") && says(&e, "qty"), "the field is named: {e:?}");
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query(
            "update accounting_period set status = 'closed' where tenant_id = $1 and company_id = $2 and current_date between period_start and period_end",
        )
        .bind(tenant)
        .bind(cid)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    let e = call(&k, &vault, &admin, issue("1", "job-1-closed")).await.unwrap_err();
    assert!(says(&e, "closed"), "a closed period is closed to issues too: {e:?}");
    assert_eq!(held().await, n("7"));
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update accounting_period set status = 'open' where tenant_id = $1 and company_id = $2")
            .bind(tenant)
            .bind(cid)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    // ── what is in the warehouse, without its cost; refused to someone who may not read stock ──
    let available = |who: &Ctx| {
        let inv = Invocation::new("inventory.company.stock_available", json!({"id": cid, "params": {"lines": [{"item": filter, "warehouse": stores}]}}));
        let (k, vault, who) = (k.clone(), vault.clone(), who.clone());
        async move { call(&k, &vault, &who, inv).await }
    };
    let seen = available(&admin).await.expect("read");
    assert_eq!(seen.result["lines"][0]["qty"], json!("7"), "{:?}", seen.result);
    assert!(!seen.result.to_string().contains("valuation") && seen.result["lines"][0].get("value").is_none(), "no cost: {:?}", seen.result);
    // stock_available_is_answered_to_the_app_for_a_person_without_stock_rights (ERP-Q; platform N2, PLATFORM-NEEDS 2
    // Dec: a query of a granted use runs with `ctx.app` set): the technician's own context through the use is served,
    // quantities only. Guard: `may()`'s `app.is_some()` arm (removed, this is refused).
    let through = available(&tech).await.expect("the technician through the use");
    assert_eq!(through.result["lines"][0]["qty"], seen.result["lines"][0]["qty"], "the same quantities as the submit path's balance");
    assert!(through.result["lines"][0].get("cost").is_none() && through.result["lines"][0].get("value").is_none(), "no cost, no value: {:?}", through.result);
    // the_same_person_asking_directly_is_refused
    let direct = Invocation::new("inventory.company.stock_available", json!({"id": cid, "params": {"lines": [{"item": filter, "warehouse": stores}]}}));
    assert!(k.invoke(&tech, direct).await.is_err(), "asked directly, the technician is refused");
    let engine = ferrum_domain::util::elevated(&tech);
    let asked = available(&engine).await.expect("asked as the engine through the use");
    assert_eq!(asked.result["lines"][0]["qty"], json!("7"), "quantities only, through the use");
    assert!(!asked.result.to_string().contains("valuation") && asked.result["lines"][0].get("value").is_none(), "no cost: {:?}", asked.result);
    let direct = Invocation::new("inventory.company.stock_available", json!({"id": cid, "params": {"lines": [{"item": filter, "warehouse": stores}]}}));
    assert!(k.invoke(&seller, direct).await.is_err(), "a seller asking directly, who may not read stock entries, reads no stock");

    // ── a cancel puts the stock back once, and a closed period refuses it ──
    let cancel = |entry: Uuid, key: &str| Invocation::new("inventory.company.cancel_issue", json!({"id": cid, "params": {"entry": entry}})).key(key);
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query(
            "update accounting_period set status = 'closed' where tenant_id = $1 and company_id = $2 and current_date between period_start and period_end",
        )
        .bind(tenant)
        .bind(cid)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    let e = call(&k, &vault, &admin, cancel(entry, "job-1-cancel-closed")).await.unwrap_err();
    assert!(says(&e, "closed"), "{e:?}");
    {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update accounting_period set status = 'open' where tenant_id = $1 and company_id = $2")
            .bind(tenant)
            .bind(cid)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let undone = call(&k, &vault, &admin, cancel(entry, "job-1-cancel")).await.expect("cancelled");
    assert_eq!(undone.result["status"], json!("Cancelled"));
    assert_eq!(held().await, n("10"), "the three are back");
    let twice = call(&k, &vault, &admin, cancel(entry, "job-1-cancel-again")).await.expect("asked again under another key");
    assert_eq!(twice.result["status"], json!("Cancelled"));
    assert_eq!(held().await, n("10"), "and only once");
    let e = call(&k, &vault, &admin, cancel(uid(&receipt["id"]), "job-1-cancel-receipt")).await.unwrap_err();
    assert!(says(&e, "entry"), "only an issue made for a record: {e:?}");

    // ── a drafted invoice totals what the same lines entered by hand total ──
    let globex = uid(&k.insert(&admin, "Customer", obj(json!({"customer_name": "Globex"}))).await.unwrap()["id"]);
    let lines = json!([{"description": "Two hours on site", "qty": "2", "rate": "45.50"}, {"description": "Call-out", "qty": "1", "rate": "20"}]);
    let draft = |key: &str| {
        Invocation::new(
            "selling.company.draft_invoice",
            json!({"id": cid, "params": {"customer": globex, "reference": {"entity": "CallerJob", "id": job, "label": "Job 1"}, "lines": lines}}),
        )
        .key(key)
    };
    let drafted = call(&k, &vault, &admin, draft("job-1-invoice")).await.expect("drafted");
    let by_hand = k
        .insert(
            &admin,
            "SalesInvoice",
            obj(json!({"company": cid, "customer": globex, "items": [
                {"description": "Two hours on site", "qty": "2", "price_list_rate": "45.50"}, {"description": "Call-out", "qty": "1", "price_list_rate": "20"}]})),
        )
        .await
        .unwrap();
    assert_eq!(dec(&drafted.result["total"]["amount"]), dec(&by_hand["grand_total"]), "{:?}", drafted.result);
    assert_eq!(dec(&drafted.result["total"]["amount"]), n("111"));
    assert_eq!(drafted.result["total"]["currency"], json!("INR"));
    let invoice = k.get(&admin, "SalesInvoice", uid(&drafted.result["id"]), false).await.unwrap();
    assert_eq!((invoice["docstatus"].clone(), invoice["reference_id"].clone()), (json!(0), json!(job.to_string())), "left a draft, for the job");
    let again = call(&k, &vault, &admin, draft("job-1-invoice")).await.expect("again");
    assert!(again.repeated);
    let drafts = sql_n("select count(*)::numeric from e_sales_invoice where tenant_id = $1 and reference_id = $2::uuid::text", job).await;
    assert_eq!(drafts, n("1"), "one draft per key");

    // ── a caller who may not read the customer is refused ──
    for rule in [
        json!({"entity": "Customer", "read": true, "if_owner": true}),
        json!({"entity": "SalesInvoice", "read": true, "create": true, "write": true}),
        json!({"entity": "Company", "read": true}),
    ] {
        let p: ferrum_meta::types::PermissionDef = serde_json::from_value(rule).unwrap();
        k.set_role_permission(&admin, "Own Customers", &p).await.expect("role");
    }
    let user = k.create_user(&admin, "own@fs.test", "Own", Some("Correct-Horse-9"), &["Own Customers".into()], false).await.unwrap();
    let own = k.load_ctx(tenant, user, None, "it".into()).await.unwrap();
    let e = k.invoke(&own, draft("job-1-own")).await.unwrap_err();
    assert!(says(&e, "customer"), "asked directly, the caller must read the customer: {e:?}");
    let drafts = sql_n("select count(*)::numeric from e_sales_invoice where tenant_id = $1 and reference_id = $2::uuid::text", job).await;
    assert_eq!(drafts, n("1"));

    // ── through the use, the rate and the discount given are kept, even on an item's line ──
    let priced = Invocation::new(
        "selling.company.draft_invoice",
        json!({"id": cid, "params": {"customer": globex, "reference": {"entity": "CallerJob", "id": job, "label": "Job 1"},
               "lines": [{"item": filter, "description": "Filter", "qty": "2", "rate": "12.50", "discount_percent": "10"}]}}),
    )
    .key("job-1-priced");
    let kept = call(&k, &vault, &tech, priced).await.expect("drafted for the technician");
    assert_eq!(dec(&kept.result["total"]["amount"]), n("22.5"), "2 x 12.50 less 10%: {:?}", kept.result);
    let named = "select count(*)::numeric from audit_event where tenant_id = $1 and entity = 'SalesInvoice' and record_id = $2 \
                 and action = 'app_call' and diff->>'app' = 'caller'";
    assert_eq!(sql_n(named, uid(&kept.result["id"])).await, n("1"), "the draft's audit names the app");
    let bad = Invocation::new(
        "selling.company.draft_invoice",
        json!({"id": cid, "params": {"customer": globex, "reference": {"entity": "CallerJob", "id": job}, "lines": [{"description": "x", "qty": "1", "rate": "1", "discount_percent": "120"}]}}),
    )
    .key("job-1-bad-discount");
    let e = call(&k, &vault, &tech, bad).await.unwrap_err();
    assert!(says(&e, "discount_percent"), "{e:?}");
}
