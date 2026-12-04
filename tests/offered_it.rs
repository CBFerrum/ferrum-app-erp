//! What ERP offers other apps through the gate (src/offered.rs, docs/contracts.md "Operations through the gate"),
//! called the way an app calls them: `Kernel::call_tx` with the vault handle its registration took, in its own
//! transaction, against a real PostgreSQL (`FERRUM_ERP_OFFERED_TEST_DATABASE_URL`, reset first). A posting balances
//! to the cent or nothing is written; one key posts once, however many times and however concurrently it is asked;
//! a person cannot post; a reversal reverses once; a person's customer is found or made once; a document is priced.

use chrono::Utc;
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

mod common;

/// The calling app: a record of its own the postings are for, and the operations it declares it uses.
const CALLER: &str = r#"
package: caller
version: 0.1.0
label: Caller
depends: [accounting, selling]
uses:
  - {capability: accounting.company.post_entry, version: '^0.4'}
  - {capability: accounting.company.reverse_entries, version: '^0.4'}
  - {capability: accounting.company.allocate, version: '^0.4.4'}
  - {capability: accounting.company.unallocate, version: '^0.4.4'}
  - {capability: selling.company.customer_for, version: '^0.2'}
  - {capability: selling.company.customers_of, version: '^0.2'}
  - {capability: selling.company.price_document, version: '^0.2'}
"#;
const VOUCHER: &str = r#"
- name: CallerVoucher
  label: Caller Voucher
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

/// The caller's call for `ctx`'s person in a transaction of its own, committed when it is done.
async fn call(k: &Kernel, vault: &Vault, ctx: &Ctx, inv: Invocation) -> Result<Receipt> {
    let mut tx = k.db.tenant_tx(ctx.tenant).await.unwrap();
    let done = k.call_tx(vault, ctx, &mut tx, &inv).await?;
    tx.commit().await.unwrap();
    Ok(done)
}

fn refused(e: &Error, needle: &str) -> bool {
    match e {
        Error::Invalid(m) | Error::Forbidden(m) => m.contains(needle),
        Error::Validation(fs) => fs.iter().any(|f| f.message.contains(needle)),
        other => other.to_string().contains(needle),
    }
}

#[test]
fn erp_offers_its_operations_through_the_gate() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().thread_stack_size(16 << 20).build().unwrap();
    rt.block_on(async { tokio::spawn(scenario()).await.unwrap() });
}

async fn scenario() {
    let url =
        std::env::var("FERRUM_ERP_OFFERED_TEST_DATABASE_URL").unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum_erp_offered_test".into());
    let db = Db::connect(DbConfig { url: url.clone(), max_connections: 10, ..Default::default() }).await.expect("connect");
    sqlx::raw_sql("drop schema if exists vault cascade; drop schema if exists public cascade; create schema public;").execute(&db.pool).await.expect("reset");
    ferrum_kernel::vault::open(&db, opener(&url), false).await.expect("the vault");
    let mut packages = ferrum_domain::packages().expect("the shared packages");
    packages.extend(ferrum_app_erp::packages().expect("ERP's packages"));
    packages
        .extend(ferrum_meta::catalog::load_embedded(&[("caller", "package.yaml", CALLER), ("caller", "entities/voucher.yaml", VOUCHER)]).expect("the caller"));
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
            slug: "off".into(),
            name: "Offered Co".into(),
            admin_email: "admin@off.test".into(),
            admin_password: "Correct-Horse-9".into(),
            admin_name: None,
            packages: ["core", "accounting", "inventory", "selling", "caller"].iter().map(|s| s.to_string()).collect(),
            settings: None,
        })
        .await
        .unwrap();
    let session = k.login("off", "admin@off.test", "Correct-Horse-9").await.unwrap();
    let admin: Ctx = k.load_ctx(tenant, session.user, Some(session.token_version), "it".into()).await.unwrap();
    let find = |entity: &'static str, filters: Value| {
        let (k, ctx) = (k.clone(), admin.clone());
        async move {
            let q = ListQuery { filters: ferrum_kernel::query::parse_filters(&filters).unwrap(), ..Default::default() };
            k.list(&ctx, entity, &q).await.unwrap().rows.remove(0)
        }
    };
    let inr = find("Currency", json!({"code": "INR"})).await;
    let company = k.insert(&admin, "Company", obj(json!({"company_name": "Offered Co", "abbr": "OC", "default_currency": inr["id"]}))).await.unwrap();
    let company = k.get(&admin, "Company", uid(&company["id"]), false).await.unwrap();
    let cid = uid(&company["id"]);
    let (receivable, bank) = (uid(&company["default_receivable_account"]), uid(&company["default_bank_account"]));
    let group: Uuid = uid(&find("Account", json!({"company": cid.to_string(), "is_group": true})).await["id"]);
    let voucher = uid(&k.insert(&admin, "CallerVoucher", obj(json!({"title": "V-1"}))).await.unwrap()["id"]);
    let today = Utc::now().date_naive().to_string();
    let post = |lines: Value, source: Uuid| {
        Invocation::new(
            "accounting.company.post_entry",
            json!({"id": cid.to_string(), "params": {"posting_date": today, "source_entity": "CallerVoucher", "source_id": source.to_string(),
                   "source_number": "V-1", "lines": lines.to_string()}}),
        )
    };
    let entries = |source: Uuid| {
        let k = k.clone();
        async move {
            let mut tx = k.db.tenant_tx(tenant).await.unwrap();
            let n: i64 = sqlx::query_scalar("select count(*) from journal_entry where tenant_id = $1 and source_id = $2")
                .bind(tenant)
                .bind(source)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            n
        }
    };
    let globex = uid(&k.insert(&admin, "Customer", obj(json!({"customer_name": "Globex"}))).await.unwrap()["id"]);
    let balanced = json!([{"account": receivable, "debit": "100.10", "customer": globex}, {"account": bank, "credit": "100.10", "remarks": "paid"}]);

    // ── a posting balances to the cent, or nothing is written ──
    let e = call(
        &k,
        &vault,
        &admin,
        post(json!([{"account": receivable, "debit": "100.10", "customer": globex}, {"account": bank, "credit": "100.00"}]), voucher).key("u-1"),
    )
    .await
    .unwrap_err();
    assert!(refused(&e, "differ: an entry balances"), "{e:?}");
    let e = call(
        &k,
        &vault,
        &admin,
        post(json!([{"account": receivable, "debit": "0.001", "customer": globex}, {"account": bank, "credit": "0.001"}]), voucher).key("u-2"),
    )
    .await
    .unwrap_err();
    assert!(refused(&e, "decimals"), "a fraction of a cent is refused, not rounded: {e:?}");
    let e = call(&k, &vault, &admin, post(json!([{"account": group, "debit": "1"}, {"account": bank, "credit": "1"}]), voucher).key("u-3")).await.unwrap_err();
    assert!(refused(&e, "not a ledger account of this company"), "{e:?}");
    let e = call(&k, &vault, &admin, post(balanced.clone(), Uuid::now_v7()).key("u-4")).await.unwrap_err();
    assert!(refused(&e, "no CallerVoucher has this id"), "{e:?}");
    // Every id a line gives names a record that is there: the ledger keeps a line for ever.
    let with = |extra: Value| {
        let mut l = json!({"account": bank, "debit": "10"});
        l.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json!([l, {"account": receivable, "credit": "10", "customer": globex}])
    };
    // a_line_with_a_customer_of_no_one_is_refused
    let e = call(
        &k,
        &vault,
        &admin,
        post(json!([{"account": receivable, "debit": "10", "customer": Uuid::now_v7()}, {"account": bank, "credit": "10"}]), voucher).key("u-5"),
    )
    .await
    .unwrap_err();
    assert!(refused(&e, "is not a customer of this workspace"), "{e:?}");
    // a_cost_center_of_another_company_is_refused
    let other = k.insert(&admin, "Company", obj(json!({"company_name": "Other Co", "abbr": "OT", "default_currency": inr["id"]}))).await.unwrap();
    let elsewhere = find("CostCenter", json!({"company": other["id"]})).await;
    let e = call(&k, &vault, &admin, post(with(json!({"cost_center": elsewhere["id"]})), voucher).key("u-6")).await.unwrap_err();
    assert!(refused(&e, "is not a cost center of this company"), "{e:?}");
    // a_receivable_line_without_its_customer_is_refused (the journal entry's rule)
    let e = call(&k, &vault, &admin, post(json!([{"account": receivable, "debit": "10"}, {"account": bank, "credit": "10"}]), voucher).key("u-7"))
        .await
        .unwrap_err();
    assert!(refused(&e, "receivable/payable lines need a party"), "{e:?}");
    // against_must_exist
    let e =
        call(&k, &vault, &admin, post(with(json!({"against_entity": "CallerVoucher", "against_id": Uuid::now_v7()})), voucher).key("u-8")).await.unwrap_err();
    assert!(refused(&e, "no CallerVoucher has this id"), "{e:?}");
    let e = call(&k, &vault, &admin, post(with(json!({"against_entity": "NoSuchThing", "against_id": voucher})), voucher).key("u-9")).await.unwrap_err();
    assert!(refused(&e, "no NoSuchThing has this id"), "{e:?}");
    // A closed period is the database's refusal, in its words, not an internal error.
    let year = find("FiscalYear", json!({"company": cid.to_string()})).await;
    let start = year["start_date"].as_str().unwrap().to_string();
    k.run_action(&admin, "FiscalYear", uid(&year["id"]), "close_period", json!({"period_start": start})).await.expect("close the first month");
    let mut early = post(balanced.clone(), voucher).key("u-10");
    early.input["params"]["posting_date"] = json!(start);
    let e = call(&k, &vault, &admin, early).await.unwrap_err();
    assert!(matches!(e, Error::Invalid(_) | Error::Validation(_)) && refused(&e, "is closed"), "{e:?}");
    assert_eq!(entries(voucher).await, 0, "nothing refused was written");

    // ── one key posts once: repeated, and racing ──
    let first = call(&k, &vault, &admin, post(balanced.clone(), voucher).key("v1-issue")).await.expect("post");
    let again = call(&k, &vault, &admin, post(balanced.clone(), voucher).key("v1-issue")).await.expect("repeat");
    assert_eq!((first.repeated, again.repeated), (false, true));
    assert!(first.result["entry"].is_string(), "{:?}", first.result);
    assert_eq!(entries(voucher).await, 1);
    let e = call(&k, &vault, &admin, post(json!([{"account": receivable, "debit": "5"}, {"account": bank, "credit": "5"}]), voucher).key("v1-issue"))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("input") || refused(&e, "other input"), "the same key with other lines is refused: {e:?}");
    let race = (0..4)
        .map(|_| {
            let (k, vault, admin, inv) = (k.clone(), vault.clone(), admin.clone(), post(balanced.clone(), voucher).key("v1-race"));
            tokio::spawn(async move { call(&k, &vault, &admin, inv).await })
        })
        .collect::<Vec<_>>();
    let mut made = 0;
    for r in race {
        if !r.await.unwrap().expect("each racer is answered").repeated {
            made += 1;
        }
    }
    assert_eq!(made, 1, "four racers with one key make one posting");
    assert_eq!(entries(voucher).await, 2);
    let net: Decimal = {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query_scalar("select coalesce(sum(debit) - sum(credit), 0) from journal_line where tenant_id = $1 and entry_id in (select id from journal_entry where source_id = $2)")
            .bind(tenant)
            .bind(voucher)
            .fetch_one(&mut *tx)
            .await
            .unwrap()
    };
    assert_eq!(net, Decimal::ZERO, "every posting balances");

    // ── a person, or an agent, cannot post: only an app's call ──
    let e = k.invoke(&admin, post(balanced.clone(), voucher).key("by-hand")).await.unwrap_err();
    assert!(refused(&e, "an app posts to the ledger"), "{e:?}");
    assert_eq!(entries(voucher).await, 2);

    // ── reversing reverses once ──
    let reverse = |key: &str| {
        Invocation::new(
            "accounting.company.reverse_entries",
            json!({"id": cid.to_string(), "params": {"source_entity": "CallerVoucher", "source_id": voucher.to_string()}}),
        )
        .key(key)
    };
    let r = call(&k, &vault, &admin, reverse("v1-cancel")).await.expect("reverse");
    assert_eq!(r.result["reversed"], json!(2));
    let r = call(&k, &vault, &admin, reverse("v1-cancel-again")).await.expect("reverse again");
    assert_eq!(r.result["reversed"], json!(0), "nothing is reversed twice");
    let receivable_net: Decimal = {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query_scalar("select coalesce(sum(debit - credit), 0) from journal_line where tenant_id = $1 and account_id = $2")
            .bind(tenant)
            .bind(receivable)
            .fetch_one(&mut *tx)
            .await
            .unwrap()
    };
    assert_eq!(receivable_net, n("0"));

    // ── a person's customer, found or made once ──
    let customer_for = |key: &str, email: &str| {
        Invocation::new("selling.company.customer_for", json!({"id": cid.to_string(), "params": {"name": "Ada Guest", "email": email}})).key(key)
    };
    let made = call(&k, &vault, &admin, customer_for("guest-1", "Ada@Guest.test")).await.expect("customer_for");
    assert_eq!(made.result["created"], json!(true));
    let found = call(&k, &vault, &admin, customer_for("guest-2", "ada@guest.test ")).await.expect("customer_for again");
    assert_eq!((found.result["created"].clone(), found.result["customer"].clone()), (json!(false), made.result["customer"].clone()));
    let of = call(&k, &vault, &admin, Invocation::new("selling.company.customers_of", json!({"id": cid.to_string(), "params": {"email": "ada@guest.test"}})))
        .await
        .expect("customers_of");
    assert_eq!(of.result["customers"], json!([made.result["customer"]]));

    // ── a document priced as an order would be, nothing saved ──
    let group_of_items = find("ItemGroup", json!({"group_name": "Services"})).await;
    let nos = find("Uom", json!({"uom_name": "Nos"})).await;
    let item = k
        .insert(
            &admin,
            "Item",
            obj(json!({"item_code": "SVC", "item_name": "Service", "item_group": group_of_items["id"], "stock_uom": nos["id"], "is_stock_item": false,
                       "standard_rate": "250.50"})),
        )
        .await
        .unwrap();
    // A query through the gate answers as its caller (Ferrum #314), so a price typed on an item line is a person's and is
    // dropped as on any order of theirs (`pricing::guards_typed_price`): the item's own price fills it.
    let document = json!({"customer": made.result["customer"], "items": [{"item": item["id"], "qty": "2", "price_list_rate": "999"}]}).to_string();
    let priced = call(&k, &vault, &admin, Invocation::new("selling.company.price_document", json!({"id": cid.to_string(), "params": {"document": document}})))
        .await
        .expect("price_document");
    let doc = &priced.result["document"];
    let total = ferrum_kernel::value::parse_decimal(&doc["grand_total"]).unwrap();
    assert_eq!(total, n("501.00"), "{doc}");
    let orders: i64 = {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query_scalar("select count(*) from e_sales_order where tenant_id = $1").bind(tenant).fetch_one(&mut *tx).await.unwrap()
    };
    assert_eq!(orders, 0, "nothing is saved");

    // ── N6: a line given in the company's currency on an account kept in another, as a journal entry's ──
    // At the day's 83.10 it carries its dollars and its reversal mirrors them; with no rate it posts as before and the
    // accounts managers are told once; an amount finer than its currency is refused.
    let usd = find("Currency", json!({"code": "USD"})).await;
    let banks = find("Account", json!({"company": cid.to_string(), "account_name": "Bank Accounts"})).await;
    let usd_bank = uid(&k
        .insert(
            &admin,
            "Account",
            obj(json!({"account_name": "USD Bank", "company": cid.to_string(), "parent_account": banks["id"], "root_type": "Asset", "account_type": "Bank",
                       "account_currency": usd["id"]})),
        )
        .await
        .unwrap()["id"]);
    let yesterday = (Utc::now().date_naive() - chrono::Days::new(1)).to_string();
    k.insert(&admin, "ExchangeRate", obj(json!({"from_currency": usd["id"], "to_currency": inr["id"], "valid_from": yesterday, "rate": "83.10"})))
        .await
        .unwrap();
    let books = k.create_user(&admin, "books@off.test", "Books", Some("Correct-Horse-9"), &["Accounts Manager".into()], false).await.unwrap();
    let on_day = |day: &str, lines: Value, source: Uuid| {
        Invocation::new(
            "accounting.company.post_entry",
            json!({"id": cid.to_string(), "params": {"posting_date": day, "source_entity": "CallerVoucher", "source_id": source.to_string(), "lines": lines.to_string()}}),
        )
    };
    let fresh = async || uid(&k.insert(&admin, "CallerVoucher", obj(json!({"title": "V-N6"}))).await.unwrap()["id"]);
    // Each ledger line `source` put on the dollar bank: currency, amount in it, company figure (debit positive), rate.
    let on_usd_bank = async |source: Uuid| {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        let rows: Vec<(String, Decimal, Decimal, Decimal)> = sqlx::query_as(
            "select trim(l.currency), l.debit_txn - l.credit_txn, l.debit - l.credit, l.exchange_rate from journal_line l \
             join journal_entry e on e.tenant_id = l.tenant_id and e.id = l.entry_id where e.tenant_id = $1 and e.source_id = $2 and l.account_id = $3 \
             order by e.created_at",
        )
        .bind(tenant)
        .bind(source)
        .bind(usd_bank)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        rows
    };
    let v1 = fresh().await;
    call(&k, &vault, &admin, on_day(&today, json!([{"account": usd_bank, "credit": "831"}, {"account": bank, "debit": "831"}]), v1).key("n6-1"))
        .await
        .expect("posted at the day's rate");
    assert_eq!(on_usd_bank(v1).await, vec![("USD".to_string(), n("-10"), n("-831"), n("83.10"))], "ten dollars out at 83.10");
    call(
        &k,
        &vault,
        &admin,
        Invocation::new(
            "accounting.company.reverse_entries",
            json!({"id": cid.to_string(), "params": {"source_entity": "CallerVoucher", "source_id": v1.to_string()}}),
        )
        .key("n6-2"),
    )
    .await
    .expect("reversed");
    assert_eq!(
        on_usd_bank(v1).await,
        vec![("USD".to_string(), n("-10"), n("-831"), n("83.10")), ("USD".to_string(), n("10"), n("831"), n("83.10"))],
        "the reversal mirrors it"
    );
    let early = (Utc::now().date_naive() - chrono::Days::new(30)).to_string();
    let v2 = fresh().await;
    call(&k, &vault, &admin, on_day(&early, json!([{"account": usd_bank, "credit": "500"}, {"account": bank, "debit": "500"}]), v2).key("n6-3"))
        .await
        .expect("posts as before with no rate");
    assert_eq!(on_usd_bank(v2).await, vec![("INR".to_string(), n("-500"), n("-500"), n("1"))]);
    let told: i64 = {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query_scalar("select count(*) from notification where tenant_id = $1 and user_id = $2 and record_id = $3")
            .bind(tenant)
            .bind(books)
            .bind(v2)
            .fetch_one(&mut *tx)
            .await
            .unwrap()
    };
    assert_eq!(told, 1, "the accounts manager is told once");
    let v3 = fresh().await;
    let e = call(
        &k,
        &vault,
        &admin,
        on_day(
            &today,
            json!([{"account": usd_bank, "debit": "8.31", "currency": "USD", "amount_txn": "0.105", "exchange_rate": "79.14"}, {"account": bank, "credit": "8.31"}]),
            v3,
        )
        .key("n6-4"),
    )
    .await
    .unwrap_err();
    assert!(refused(&e, "decimals"), "a fraction of a cent of USD is refused: {e:?}");

    // ── ERP-L: books, merged lines, reversals dated like their originals, settlements ──
    let account = |name: &'static str| async move { uid(&find("Account", json!({"company": cid.to_string(), "account_name": name})).await["id"]) };
    // The standard chart has no depreciation accounts: an expense against a fixed asset stands for them.
    let (depreciation, accumulated) = (account("Administrative Expenses").await, account("Plant and Machinery").await);
    let (cash, sales) = (account("Cash").await, account("Sales").await);
    let tax_book = uid(&k.insert(&admin, "FinanceBook", obj(json!({"finance_book_name": "Tax"}))).await.unwrap()["id"]);
    let with_params = |mut inv: Invocation, extra: Value| {
        inv.input["params"].as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        inv
    };
    // Debit less credit on `account`: in the common books (no book), or in `book`'s own entries.
    let net_on = async |account: Uuid, book: Option<Uuid>| -> Decimal {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query_scalar(
            "select coalesce(sum(debit - credit), 0) from journal_line where tenant_id = $1 and account_id = $2 and finance_book_id is not distinct from $3",
        )
        .bind(tenant)
        .bind(account)
        .bind(book)
        .fetch_one(&mut *tx)
        .await
        .unwrap()
    };

    // a_book_entry_adjusts_its_book_alone
    let vb = fresh().await;
    let common_before = net_on(depreciation, None).await;
    call(
        &k,
        &vault,
        &admin,
        with_params(
            post(json!([{"account": depreciation, "debit": "100.00"}, {"account": accumulated, "credit": "100.00"}]), vb),
            json!({"finance_book": tax_book}),
        )
        .key("book-1"),
    )
    .await
    .expect("a book's entry");
    assert_eq!(net_on(depreciation, None).await, common_before, "the common trial balance is unchanged");
    assert_eq!(net_on(depreciation, Some(tax_book)).await, n("100.00"), "the Tax book shows it");
    let r = call(
        &k,
        &vault,
        &admin,
        Invocation::new(
            "accounting.company.reverse_entries",
            json!({"id": cid.to_string(), "params": {"source_entity": "CallerVoucher", "source_id": vb.to_string()}}),
        )
        .key("book-2"),
    )
    .await
    .expect("reversed");
    assert_eq!(r.result["reversed"], json!(1));
    assert_eq!(net_on(depreciation, Some(tax_book)).await, n("0"), "put back in the Tax book");
    assert_eq!(net_on(depreciation, None).await, common_before, "and not in the common books");

    // a_book_entry_refuses_a_party_line (guard: the book check of post_entry)
    let e = call(
        &k,
        &vault,
        &admin,
        with_params(
            post(json!([{"account": receivable, "debit": "10", "customer": globex}, {"account": bank, "credit": "10"}]), vb),
            json!({"finance_book": tax_book}),
        )
        .key("book-3"),
    )
    .await
    .unwrap_err();
    assert!(matches!(e, Error::Validation(_)) && format!("{e:?}").contains("account"), "refused on lines[0].account: {e:?}");
    assert!(refused(&e, "a finance book's entry has no receivable, payable or party line"), "{e:?}");

    // an_unknown_finance_book_is_refused
    let e = call(&k, &vault, &admin, with_params(post(balanced.clone(), vb), json!({"finance_book": Uuid::now_v7()})).key("book-4")).await.unwrap_err();
    assert!(refused(&e, "no finance book has this id"), "{e:?}");

    // merge_takes_fine_amounts_and_rounds_the_merged_lines
    let vm = fresh().await;
    let third = json!({"account": cash, "debit": "0.333"});
    let p = call(
        &k,
        &vault,
        &admin,
        with_params(post(json!([third, third, third, {"account": sales, "credit": "1.00"}]), vm), json!({"merge": true})).key("merge-1"),
    )
    .await
    .expect("merged");
    assert_eq!((p.result["debit"].clone(), p.result["credit"].clone()), (json!("1.00"), json!("1.00")), "{:?}", p.result);
    let lines: i64 = {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query_scalar("select count(*) from journal_line where tenant_id = $1 and entry_id = $2")
            .bind(tenant)
            .bind(uid(&p.result["entry"]))
            .fetch_one(&mut *tx)
            .await
            .unwrap()
    };
    assert_eq!((entries(vm).await, lines), (1, 2), "one entry, two lines");
    let mut many: Vec<Value> = (0..500).map(|_| json!({"account": cash, "debit": "0.01"})).collect();
    many.push(json!({"account": sales, "credit": "5.00"}));
    call(&k, &vault, &admin, with_params(post(Value::Array(many.clone()), vm), json!({"merge": true})).key("merge-2")).await.expect("501 lines with merge");

    // merged_lines_round_in_the_company_s_mode (review 9): half even, 0.125 merges to 0.12 and 0.875 to 0.88, which
    // balance 1.00; half up would make 1.01 and refuse
    let set_mode = async |mode: &str| {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query("update e_company set rounding_mode = $2 where id = $1").bind(cid).bind(mode).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    };
    set_mode("Half Even").await;
    let p = call(
        &k,
        &vault,
        &admin,
        with_params(
            post(json!([{"account": cash, "debit": "0.125"}, {"account": depreciation, "debit": "0.875"}, {"account": sales, "credit": "1.00"}]), vm),
            json!({"merge": true}),
        )
        .key("merge-even"),
    )
    .await
    .expect("balanced in half even");
    assert_eq!((p.result["debit"].clone(), p.result["credit"].clone()), (json!("1.00"), json!("1.00")), "{:?}", p.result);
    set_mode("").await;

    // merged_lines_that_do_not_balance_are_refused (guard: post_as's balance check for an offered call)
    let third = json!({"account": cash, "debit": "0.331"});
    let e = call(
        &k,
        &vault,
        &admin,
        with_params(post(json!([third, third, third, {"account": sales, "credit": "1.00"}]), vm), json!({"merge": true})).key("merge-3"),
    )
    .await
    .unwrap_err();
    assert!(refused(&e, "debits 0.99 and credits 1.00 differ: an entry balances"), "{e:?}");
    assert!(!matches!(e, Error::Internal(_)), "the caller's to hear, not an internal fault: {e:?}");

    // without_merge_501_lines_and_a_third_decimal_are_refused_as_before
    let e = call(&k, &vault, &admin, post(Value::Array(many), vm).key("merge-4")).await.unwrap_err();
    assert!(refused(&e, "give 1 to 500 lines"), "{e:?}");
    let e = call(&k, &vault, &admin, post(json!([{"account": cash, "debit": "0.333"}, {"account": sales, "credit": "0.333"}]), vm).key("merge-5"))
        .await
        .unwrap_err();
    assert!(refused(&e, "has more than the company currency's 2 decimals"), "{e:?}");

    // as_original_dates_reversals_like_their_entries_and_today_in_a_closed_period: A in the fiscal year's second month,
    // B in its third, then the second month is closed (the first already is).
    let fy_start = chrono::NaiveDate::parse_from_str(&start, "%Y-%m-%d").unwrap();
    let month = |m: u32, day: u64| (fy_start.checked_add_months(chrono::Months::new(m)).unwrap() + chrono::Days::new(day)).to_string();
    let (a_day, b_day) = (month(1, 14), month(2, 9));
    let vr = fresh().await;
    let pair = json!([{"account": depreciation, "debit": "10"}, {"account": cash, "credit": "10"}]);
    call(&k, &vault, &admin, on_day(&a_day, pair.clone(), vr).key("orig-a")).await.expect("entry A");
    call(&k, &vault, &admin, on_day(&b_day, pair.clone(), vr).key("orig-b")).await.expect("entry B");
    k.run_action(&admin, "FiscalYear", uid(&year["id"]), "close_period", json!({"period_start": month(1, 0)})).await.expect("close A's month");
    let as_original = |key: &str| {
        Invocation::new(
            "accounting.company.reverse_entries",
            json!({"id": cid.to_string(), "params": {"source_entity": "CallerVoucher", "source_id": vr.to_string(), "on": today, "as_original": true}}),
        )
        .key(key)
    };
    let r = call(&k, &vault, &admin, as_original("orig-rev-1")).await.expect("reversed as the originals");
    assert_eq!((r.result["reversed"].clone(), r.result["on"].clone()), (json!(2), json!(today)));
    let dates: Vec<(chrono::NaiveDate, Option<Uuid>)> = {
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        sqlx::query_as("select r.posting_date, r.reversal_of from journal_entry r where r.tenant_id = $1 and r.source_id = $2 and r.reversal_of is not null")
            .bind(tenant)
            .bind(vr)
            .fetch_all(&mut *tx)
            .await
            .unwrap()
    };
    let mut days: Vec<String> = dates.iter().map(|d| d.0.to_string()).collect();
    days.sort();
    let mut want = vec![b_day.clone(), today.clone()];
    want.sort();
    assert_eq!(days, want, "B on its own day, A on `on` (its month is closed)");
    let r = call(&k, &vault, &admin, as_original("orig-rev-2")).await.expect("again");
    assert_eq!((r.result["reversed"].clone(), r.result["on"].clone()), (json!(0), json!(today)));

    // Settlements: a submitted invoice of 100.00 to Globex.
    let fee = k
        .insert(&admin, "Item", obj(json!({"item_code": "FEE", "item_name": "Fee", "item_group": group_of_items["id"], "stock_uom": nos["id"], "is_stock_item": false, "standard_rate": "100.00"})))
        .await
        .unwrap();
    let invoice = async || {
        let d = k
            .insert(
                &admin,
                "SalesInvoice",
                obj(json!({"company": cid.to_string(), "customer": globex.to_string(), "items": [{"item": fee["id"], "qty": "1"}]})),
            )
            .await
            .unwrap();
        let d = k.submit(&admin, "SalesInvoice", uid(&d["id"]), None).await.unwrap();
        assert_eq!(common::dec(&d["grand_total"]), n("100.00"), "{d:?}");
        uid(&d["id"])
    };
    let allocate = |item: Uuid, payer: Uuid, amount: &str, key: &str| {
        Invocation::new(
            "accounting.company.allocate",
            json!({"id": cid.to_string(), "params": {"open_item": item.to_string(), "payment_entity": "CallerVoucher", "payment_id": payer.to_string(),
                   "on": today, "amount": amount}}),
        )
        .key(key)
    };
    let outstanding = async |item: Uuid| -> (Decimal, String) {
        let o: Decimal = {
            let mut tx = k.db.tenant_tx(tenant).await.unwrap();
            sqlx::query_scalar("select outstanding from open_item where tenant_id = $1 and id = $2").bind(tenant).bind(item).fetch_one(&mut *tx).await.unwrap()
        };
        let d = k.get(&admin, "SalesInvoice", item, false).await.unwrap();
        (o, d["status"].as_str().unwrap_or_default().to_string())
    };

    // allocate_settles_and_the_invoice_shows_what_is_left
    let inv1 = invoice().await;
    let payer = fresh().await;
    let a = call(&k, &vault, &admin, allocate(inv1, payer, "40.00", "alloc-1")).await.expect("allocated");
    assert_eq!(a.result["base_amount"], json!("40.00"));
    assert_eq!(outstanding(inv1).await, (n("60.00"), "Partly Paid".to_string()));
    let again = call(&k, &vault, &admin, allocate(inv1, payer, "40.00", "alloc-1")).await.expect("repeat");
    assert!(again.repeated && again.result == a.result, "{:?}", again.result);
    assert_eq!(outstanding(inv1).await.0, n("60.00"), "settled once");

    // allocate_refuses_more_than_is_outstanding
    let e = call(&k, &vault, &admin, allocate(inv1, payer, "61.00", "alloc-2")).await.unwrap_err();
    assert!(refused(&e, "the allocated amount exceeds what is outstanding on the invoice"), "{e:?}");
    // allocate_refuses_another_companys_item (guard: the company check of allocate)
    let e = call(
        &k,
        &vault,
        &admin,
        Invocation::new(
            "accounting.company.allocate",
            json!({"id": other["id"], "params": {"open_item": inv1.to_string(), "payment_entity": "CallerVoucher", "payment_id": payer.to_string(), "on": today, "amount": "1.00"}}),
        )
        .key("alloc-3"),
    )
    .await
    .unwrap_err();
    assert!(refused(&e, "is not an open item of this company"), "{e:?}");
    assert_eq!(outstanding(inv1).await.0, n("60.00"));

    // two_allocations_of_the_last_amount_make_one (guard: the `for update` in ledger::allocate): the app's allocation
    // holds the Company's row; ERP's own receipt of the same invoice takes no lock of it and meets it only on the item.
    let inv2 = invoice().await;
    let mut first = k.db.tenant_tx(tenant).await.unwrap();
    k.call_tx(&vault, &admin, &mut first, &allocate(inv2, fresh().await, "100.00", "race-1")).await.expect("the first takes it");
    let second = {
        let (k, admin) = (k.clone(), admin.clone());
        let pe = json!({"company": cid.to_string(), "payment_type": "Receive", "customer": globex.to_string(), "bank_account": bank.to_string(), "paid_amount": "100.00",
                        "references": [{"invoice": inv2.to_string(), "allocated_amount": "100.00"}]});
        tokio::spawn(async move {
            let d = k.insert(&admin, "PaymentEntry", obj(pe)).await?;
            k.submit(&admin, "PaymentEntry", uid(&d["id"]), None).await
        })
    };
    assert!(common::holds_up(&k, &mut first, &second).await, "the receipt waits on the item's row lock");
    first.commit().await.unwrap();
    let e = second.await.unwrap().unwrap_err();
    assert!(refused(&e, "exceeds what is outstanding") || refused(&e, "more than the outstanding amount"), "{e:?}");
    assert_eq!(outstanding(inv2).await.0, n("0"));

    // unallocate_dates_by_the_period_and_gives_back_once: settled on a day of the fourth month, which is then closed.
    let inv3 = invoice().await;
    let late = fresh().await;
    let d_day = month(3, 5);
    let mut on_d = allocate(inv3, late, "100.00", "un-1");
    on_d.input["params"]["on"] = json!(d_day);
    call(&k, &vault, &admin, on_d).await.expect("settled");
    k.run_action(&admin, "FiscalYear", uid(&year["id"]), "close_period", json!({"period_start": month(2, 0)})).await.expect("close the third month");
    k.run_action(&admin, "FiscalYear", uid(&year["id"]), "close_period", json!({"period_start": month(3, 0)})).await.expect("close the fourth month");
    let unallocate = |key: &str| {
        Invocation::new(
            "accounting.company.unallocate",
            json!({"id": cid.to_string(), "params": {"payment_entity": "CallerVoucher", "payment_id": late.to_string(), "posting_date": d_day}}),
        )
        .key(key)
    };
    let u = call(&k, &vault, &admin, unallocate("un-2")).await.expect("unallocated");
    assert_eq!((u.result["on"].clone(), u.result["items"].clone()), (json!(today), json!([inv3])));
    assert_eq!(outstanding(inv3).await.0, n("100.00"));
    let u = call(&k, &vault, &admin, unallocate("un-3")).await.expect("again");
    assert_eq!(u.result["items"], json!([]), "given back once");
    assert_eq!(outstanding(inv3).await.0, n("100.00"));
    // nor an elevated invoke that names no app (re-read NEW-a): it would skip the own-records check
    let e = k.invoke(&ferrum_domain::util::elevated(&admin), allocate(inv3, payer, "1.00", "by-elevated-1")).await.unwrap_err();
    assert!(refused(&e, "an app posts to the ledger"), "{e:?}");
    assert_eq!(outstanding(inv3).await.0, n("100.00"));

    // unallocate_gives_back_only_in_the_calling_company (review 12)
    let inv5 = invoice().await;
    let payer5 = fresh().await;
    call(&k, &vault, &admin, allocate(inv5, payer5, "30.00", "un-co-1")).await.expect("settled in this company");
    let u = call(
        &k,
        &vault,
        &admin,
        Invocation::new(
            "accounting.company.unallocate",
            json!({"id": other["id"], "params": {"payment_entity": "CallerVoucher", "payment_id": payer5.to_string(), "posting_date": today}}),
        )
        .key("un-co-2"),
    )
    .await
    .expect("asked of the other company");
    assert_eq!(u.result["items"], json!([]), "nothing of it there");
    assert_eq!(outstanding(inv5).await.0, n("70.00"), "this company's settlement stays");

    // a_person_cannot_allocate_or_unallocate (guard: only_apps in both)
    let manager: Ctx = k.load_ctx(tenant, books, None, "it".into()).await.unwrap();
    let e = k.invoke(&manager, allocate(inv3, payer, "1.00", "by-hand-1")).await.unwrap_err();
    assert!(refused(&e, "an app posts to the ledger"), "{e:?}");
    let e = k.invoke(&manager, unallocate("by-hand-2")).await.unwrap_err();
    assert!(refused(&e, "an app posts to the ledger"), "{e:?}");
    assert_eq!(outstanding(inv3).await.0, n("100.00"));

    // an_app_settles_and_reverses_only_its_own_records (review 1): ERP's own receipt of 100.00 cannot be unsettled by an
    // app, nor the invoice's entries reversed; the invoice stays Paid.
    let inv4 = invoice().await;
    let pe = json!({"company": cid.to_string(), "payment_type": "Receive", "customer": globex.to_string(), "bank_account": bank.to_string(), "paid_amount": "100.00",
                    "references": [{"invoice": inv4.to_string(), "allocated_amount": "100.00"}]});
    let pe = k.insert(&admin, "PaymentEntry", obj(pe)).await.unwrap();
    let pe = uid(&k.submit(&admin, "PaymentEntry", uid(&pe["id"]), None).await.unwrap()["id"]);
    assert_eq!(outstanding(inv4).await, (n("0"), "Paid".to_string()));
    let e = call(
        &k,
        &vault,
        &admin,
        Invocation::new(
            "accounting.company.unallocate",
            json!({"id": cid.to_string(), "params": {"payment_entity": "PaymentEntry", "payment_id": pe.to_string(), "posting_date": today}}),
        )
        .key("own-1"),
    )
    .await
    .unwrap_err();
    assert!(refused(&e, "PaymentEntry is not a record of the calling app"), "{e:?}");
    let e = call(
        &k,
        &vault,
        &admin,
        Invocation::new(
            "accounting.company.reverse_entries",
            json!({"id": cid.to_string(), "params": {"source_entity": "SalesInvoice", "source_id": inv4.to_string()}}),
        )
        .key("own-2"),
    )
    .await
    .unwrap_err();
    assert!(refused(&e, "SalesInvoice is not a record of the calling app"), "{e:?}");
    assert_eq!(outstanding(inv4).await, (n("0"), "Paid".to_string()), "still settled");
}
