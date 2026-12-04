//! The Finance dashboard (S8-E2): the package's Studio items install with Studio, and each figure is read with the
//! viewer's own rights. Against a real PostgreSQL (`FERRUM_FINANCE_DASHBOARD_TEST_DATABASE_URL`, default
//! `postgres://ferrum:ferrum@localhost:5432/ferrum_finance_dashboard_test`; reset first).

use ferrum_kernel::tenant::NewTenant;
use ferrum_kernel::{Ctx, Db, DbConfig, Doc, HookRegistry, Kernel, KernelSettings, ListQuery};
use ferrum_meta::Catalog;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

fn obj(v: Value) -> Doc {
    v.as_object().cloned().unwrap()
}

fn uid(doc: &Doc) -> Uuid {
    doc["id"].as_str().unwrap().parse().unwrap()
}

fn opener(url: &str) -> ferrum_kernel::vault::Opener {
    ferrum_kernel::vault::Opener {
        database_url: url.to_string(),
        file: "/nonexistent/root.key".into(),
        kdf: ferrum_kernel::vault::Kdf { m_kib: 64, t: 1, p: 1 },
        ..Default::default()
    }
}

#[test]
fn finance_items_install() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().thread_stack_size(16 << 20).build().unwrap();
    rt.block_on(async { tokio::spawn(scenario()).await.unwrap() });
}

/// The ids of a dashboard's items the viewer was given.
fn ids(d: &Value) -> Vec<String> {
    d["items"].as_array().into_iter().flatten().filter_map(|i| i["i"].as_str().map(str::to_string)).collect()
}

fn item<'a>(d: &'a Value, i: &str) -> &'a Value {
    d["items"].as_array().and_then(|a| a.iter().find(|x| x["i"] == i)).unwrap_or_else(|| panic!("no item {i}: {d}"))
}

async fn scenario() {
    let url = std::env::var("FERRUM_FINANCE_DASHBOARD_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum_finance_dashboard_test".into());
    let db = Db::connect(DbConfig { url: url.clone(), max_connections: 10, ..Default::default() }).await.expect("connect");
    sqlx::raw_sql("drop schema if exists vault cascade; drop schema if exists public cascade; create schema public;").execute(&db.pool).await.expect("reset");
    ferrum_kernel::vault::open(&db, opener(&url), false).await.expect("the vault");
    let mut packages = ferrum_domain::packages().expect("platform packages");
    packages.extend(ferrum_app_erp::packages().expect("ERP's packages"));
    packages.extend(ferrum_finance::packages_without_payments().expect("finance packages"));
    let studio_pkgs = ferrum_studio::packages().expect("studio packages");
    packages.extend(studio_pkgs.clone());
    // finance_items_install: a bad Studio item fails the catalog here, naming it.
    let catalog = Catalog::from_packages(packages).expect("catalog");
    let mut hooks = HookRegistry::default();
    ferrum_domain::register(&mut hooks);
    let erp_packages: Vec<String> = ferrum_app_erp::packages().unwrap().iter().map(|p| p.name().to_string()).collect();
    hooks.app("erp", &[], ferrum_app_erp::register);
    hooks.own("erp", &erp_packages);
    for source in ferrum_app_erp::reports() {
        ferrum_domain::reports::add_source(source);
    }
    hooks.app("finance", &[], ferrum_finance::register);
    for source in ferrum_finance::reports() {
        ferrum_domain::reports::add_source(source);
    }
    let studio: Vec<String> = studio_pkgs.iter().map(|p| p.name().to_string()).collect();
    hooks.app("studio", &studio, ferrum_studio::register).own("studio", &studio);
    let k = Kernel::boot(db, catalog, hooks, KernelSettings::default(), None).await.expect("boot");
    ferrum_domain::maintenance(&k).await.expect("partitions");
    // ...and Studio's own save checks run on every item as the workspace installs them.
    let tenant = k
        .create_tenant(NewTenant {
            slug: "books".into(),
            name: "Books Co".into(),
            admin_email: "admin@books.test".into(),
            admin_password: "Correct-Horse-9".into(),
            admin_name: None,
            packages: vec!["finance".into(), "studio".into()],
            settings: Some(json!({"fiscal_year_start_month": 1})),
        })
        .await
        .expect("finance_items_install: the workspace installs the dashboard's items");
    let session = k.login("books", "admin@books.test", "Correct-Horse-9").await.expect("login");
    let admin = k.load_ctx(tenant, session.user, Some(session.token_version), "it".into()).await.expect("ctx");
    let insert = |ctx: &Ctx, entity: &'static str, v: Value| {
        let (k, ctx) = (k.clone(), ctx.clone());
        async move { k.insert(&ctx, entity, obj(v)).await.unwrap_or_else(|e| panic!("insert {entity}: {e:?}")) }
    };
    let find_one = |entity: &'static str, filters: Value| {
        let (k, admin) = (k.clone(), admin.clone());
        async move {
            let q = ListQuery { filters: ferrum_kernel::query::parse_filters(&filters).unwrap(), ..Default::default() };
            let rows = k.list(&admin, entity, &q).await.unwrap().rows;
            assert_eq!(rows.len(), 1, "{entity} {filters}");
            rows[0].clone()
        }
    };
    let user = |email: &'static str, roles: &'static [&'static str]| {
        let (k, admin) = (k.clone(), admin.clone());
        async move {
            let roles: Vec<String> = roles.iter().map(|r| r.to_string()).collect();
            let id = k.create_user(&admin, email, email, Some("Correct-Horse-9"), &roles, false).await.expect("user");
            k.load_ctx(tenant, id, None, "it".into()).await.expect("ctx")
        }
    };

    // ───────────── a company, two invoices (100.00 and 250.00 net) and a credit note of 50.00, all this month ─────────────
    let inr = find_one("Currency", json!({"code": "INR"})).await;
    let company = insert(&admin, "Company", json!({"company_name": "Books Co", "abbr": "BC", "default_currency": inr["id"]})).await;
    let cid = uid(&company).to_string();
    let (services, nos) = (find_one("ItemGroup", json!({"group_name": "Services"})).await, find_one("Uom", json!({"uom_name": "Nos"})).await);
    let unit =
        json!({"item_code": "UNIT", "item_name": "UNIT", "item_group": services["id"], "stock_uom": nos["id"], "is_stock_item": false, "standard_rate": "1"});
    let unit = uid(&insert(&admin, "Item", unit).await).to_string();
    let customer = uid(&insert(&admin, "Customer", json!({"customer_name": "Acme"})).await).to_string();
    let accounts = user("accounts@books.test", &["Accounts Manager", "Studio User"]).await;
    let make = |qty: &'static str, is_return: bool| {
        let (k, ctx) = (k.clone(), accounts.clone());
        let doc = json!({"company": cid, "customer": customer, "is_return": is_return, "return_reason": if is_return { "goodwill" } else { "" },
                         "items": [{"item": unit, "qty": qty}]});
        async move {
            let d = k.insert(&ctx, "SalesInvoice", obj(doc)).await.unwrap_or_else(|e| panic!("insert: {e:?}"));
            k.submit(&ctx, "SalesInvoice", uid(&d), None).await.unwrap_or_else(|e| panic!("submit: {e:?}"))
        }
    };
    make("100", false).await;
    make("250", false).await;
    make("-50", true).await;

    // finance_items_install: the six items are Studio's, standard, finance's, and the dashboard is one of them.
    for (kind, count) in [("Dashboard", 1), ("NumberCard", 3), ("DashboardChart", 2)] {
        let mine = ferrum_studio::builder::list(&k, &admin, kind, None, None, Some("finance")).await.expect("list");
        assert_eq!(mine["rows"].as_array().map(|r| r.len()), Some(count), "finance_items_install: {kind}: {mine}");
        assert!(mine["rows"].as_array().unwrap().iter().all(|r| r["is_standard"] == json!(true) && r["package"] == json!("finance")), "{mine}");
    }
    let mine = ferrum_studio::builder::list(&k, &admin, "Dashboard", None, None, Some("finance")).await.expect("list");
    let id: Uuid = mine["rows"][0]["id"].as_str().unwrap().parse().unwrap();

    // An Accounts Manager opens it: the three cards and both charts, and this month's revenue is 100 + 250 - 50 = 300.00.
    let read = ferrum_studio::builder::dashboard_read(&k, &accounts, id, &serde_json::Map::new(), false).await.expect("the accounts manager opens it");
    let got = ids(&read);
    for i in ["rev", "ar", "ap", "months", "pl"] {
        assert!(got.contains(&i.to_string()), "finance_items_install: {i} for the accounts manager: {got:?}");
    }
    let revenue: Decimal = item(&read, "rev")["widget"]["value"].as_str().unwrap().parse().unwrap();
    assert_eq!(revenue, "300".parse::<Decimal>().unwrap(), "revenue this month: invoices less the credit note: {read}");

    // A person with no right on SalesInvoice, given the dashboard, sees the revenue card (and the chart of it) left out, never a zero.
    let outsider = user("outsider@books.test", &["Studio User"]).await;
    k.update(&admin, "Dashboard", id, obj(json!({"sharing": "everyone"})), None).await.expect("shared with everyone");
    let seen = ferrum_studio::builder::dashboard_read(&k, &outsider, id, &serde_json::Map::new(), false).await.expect("opens");
    let left = ids(&seen);
    assert!(!left.contains(&"rev".to_string()) && !left.contains(&"months".to_string()), "no right on SalesInvoice: the card is left out: {seen}");
}
