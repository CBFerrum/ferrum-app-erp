//! "Your subscriptions" on the workspace's portal (S3-4, design/S3-subscriptions.md 2.11, F11): site `finance`, a
//! portal person's own subscriptions only, every write with an Idempotency-Key and the operations' customer rules,
//! against a real PostgreSQL (`FERRUM_FINANCE_PORTAL_TEST_DATABASE_URL`, default `ferrum_finance_portal_test`).

#[path = "../../../tests/common/mod.rs"]
mod common;
#[path = "fake_payments/mod.rs"]
mod fake_payments;
use chrono::{Datelike, Months};
use common::*;
use ferrum_kernel::{Ctx, Error, Result, SiteRequest, SiteResponse};
use serde_json::{Value, json};
use uuid::Uuid;

#[test]
fn subscriptions_in_the_portal() {
    run(scenario());
}

#[test]
fn payments_in_the_portal() {
    run(payments());
}

async fn ask(t: &T, who: &Ctx, method: &str, path: &str, body: Value, key: Option<&str>) -> Result<SiteResponse> {
    let site = t.k.hooks.site("finance").expect("finance's endpoints").clone();
    let mut headers = serde_json::Map::new();
    if let Some(k) = key {
        headers.insert("Idempotency-Key".into(), json!(k));
    }
    let req = SiteRequest {
        tenant: who.tenant,
        user: Some(who.clone()),
        method: method.into(),
        path: path.into(),
        query: Default::default(),
        headers,
        body: if body.is_null() { vec![] } else { serde_json::to_vec(&body).unwrap() },
        client_ip: "203.0.113.9".into(),
    };
    site.handle(&t.k, req).await
}

fn json_of(r: &SiteResponse) -> Value {
    serde_json::from_slice(&r.body).unwrap()
}

async fn scenario() {
    let t = T::boot(url("FERRUM_FINANCE_PORTAL_TEST_DATABASE_URL", "ferrum_finance_portal_test"), |packages, hooks| {
        packages.extend(ferrum_finance::packages_without_payments().expect("finance"));
        hooks.app("finance", &[], ferrum_finance::register);
    })
    .await;
    let admin = t.ctx.clone();
    let c = t.company.clone();
    let today = admin.today();
    let a = today.with_day(1).unwrap().checked_sub_months(Months::new(1)).unwrap();
    let inr = t.find_one("Currency", json!({"code": "INR"})).await["id"].clone();
    let group = t.find_one("ItemGroup", json!({"group_name": "Services"})).await["id"].clone();
    let nos = t.find_one("Uom", json!({"uom_name": "Nos"})).await["id"].clone();
    let svc = t.insert("Item", json!({"item_code": "SVC", "item_name": "Service", "item_group": group, "stock_uom": nos, "is_stock_item": false})).await["id"]
        .clone();
    let plan = |name: &str, offered: bool| {
        let v = json!({"plan_name": name, "item": svc, "currency": inr, "price": "100", "billing_interval": "Month", "interval_count": 1, "offered_to_customers": offered});
        let t = &t;
        async move { t.insert("SubscriptionPlan", v).await["id"].as_str().unwrap().to_string() }
    };
    let (basic, plus, staff_only) = (plan("Basic", true).await, plan("Plus", true).await, plan("Staff Only", false).await);
    let person = |email: &'static str, name: &'static str| {
        let t = &t;
        async move {
            let customer = t.insert("Customer", json!({"customer_name": name, "email": email})).await["id"].as_str().unwrap().to_string();
            let id = t.k.create_user(&t.ctx, email, name, None, &[], false).await.expect("user");
            t.k.set_user_kind(&t.ctx, id, "portal").await.expect("portal");
            (customer, t.k.load_ctx(t.ctx.tenant, id, None, "it".into()).await.expect("ctx"))
        }
    };
    let (ann_c, ann) = person("ann@portal.test", "Ann").await;
    let (bob_c, _bob) = person("bob@portal.test", "Bob").await;
    let sub = |customer: &str| {
        let v =
            json!({"company": c, "customer": customer, "start_date": a.to_string(), "billing_anchor": a.to_string(), "plans": [{"plan": basic, "qty": "1"}]});
        let t = &t;
        async move { uid(&t.insert("Subscription", v).await) }
    };
    let (anns, bobs) = (sub(&ann_c).await, sub(&bob_c).await);
    for s in [anns, bobs] {
        t.action("Subscription", s, "generate_invoices", json!({})).await.expect("billed");
    }

    // ── portal_lists_only_the_persons_subscriptions ──
    let r = ask(&t, &ann, "GET", "/portal/subscriptions", Value::Null, None).await.expect("listed");
    let listed = json_of(&r)["subscriptions"].as_array().unwrap().iter().map(|s| s["id"].clone()).collect::<Vec<_>>();
    assert_eq!(listed, vec![json!(anns.to_string())]);
    assert_eq!(json_of(&r)["subscriptions"][0]["plans"][0]["plan_name"], json!("Basic"));

    // ── portal_answers_404_for_another_persons (guard: the ownership check) ──
    for (method, path) in [("GET", format!("/portal/subscriptions/{bobs}/plans")), ("POST", format!("/portal/subscriptions/{bobs}/cancel"))] {
        let e = ask(&t, &ann, method, &path, json!({}), Some("key-0000-1")).await.unwrap_err();
        assert!(matches!(e, Error::NotFound(_)), "{method} {path}: {e:?}");
    }
    assert_eq!(t.get("Subscription", bobs).await["cancellation_date"], Value::Null, "Bob's is untouched");
    let e = ask(&t, &ann, "GET", &format!("/portal/subscriptions/{}/plans", Uuid::now_v7()), Value::Null, None).await.unwrap_err();
    assert!(matches!(e, Error::NotFound(_)), "{e:?}");

    // ── portal_needs_an_idempotency_key ──
    let r = ask(&t, &ann, "POST", &format!("/portal/subscriptions/{anns}/keep"), json!({}), None).await.expect("answered");
    assert_eq!(r.status, 400);
    assert!(String::from_utf8_lossy(&r.body).contains("send an Idempotency-Key"));
    let e = ask(&t, &ann, "POST", &format!("/portal/subscriptions/{anns}/keep"), json!({}), Some("short")).await.unwrap_err();
    assert!(format!("{e:?}").contains("8 to 200"), "{e:?}");

    // ── preview_changes_nothing ──
    let r = ask(
        &t,
        &ann,
        "POST",
        &format!("/portal/subscriptions/{anns}/preview"),
        json!({"plans": [{"plan": plus, "qty": "2"}], "when": "Now"}),
        Some("preview-0001"),
    )
    .await
    .expect("previewed");
    assert!(json_of(&r)["invoices"].is_array(), "{:?}", json_of(&r));
    let d = t.get("Subscription", anns).await;
    assert_eq!(d["plans"][0]["plan"], json!(basic), "nothing kept");
    let made: i64 = t.sql::<(i64,)>("select count(*) from e_sales_invoice where ext->>'fin_subscription' = $1::text", anns).await[0].0;
    assert_eq!(made, 2, "only the two months billed before");

    // ── portal_actions_apply_customer_rules ──
    let e = ask(&t, &ann, "POST", &format!("/portal/subscriptions/{anns}/change"), json!({"plans": [{"plan": staff_only, "qty": "1"}]}), Some("change-0001"))
        .await
        .unwrap_err();
    assert!(format!("{e:?}").contains("is not a plan customers may choose"), "{e:?}");
    let e = ask(&t, &ann, "POST", &format!("/portal/subscriptions/{anns}/cancel"), json!({"date": today.to_string()}), Some("cancel-0001")).await.unwrap_err();
    assert!(format!("{e:?}").contains("a customer cancels at the end of the period"), "{e:?}");
    let r = ask(&t, &ann, "POST", &format!("/portal/subscriptions/{anns}/cancel"), json!({}), Some("cancel-0002")).await.expect("cancelled at the end");
    assert_eq!(json_of(&r)["subscription"]["cancel_at_period_end"], json!(true));
    let again = ask(&t, &ann, "POST", &format!("/portal/subscriptions/{anns}/cancel"), json!({}), Some("cancel-0002")).await.expect("the same key");
    assert_eq!(json_of(&again)["result"], json_of(&r)["result"], "a repeat answers the first");
    ask(&t, &ann, "POST", &format!("/portal/subscriptions/{anns}/keep"), json!({}), Some("keep-0001")).await.expect("kept");
    let r = ask(
        &t,
        &ann,
        "POST",
        &format!("/portal/subscriptions/{anns}/change"),
        json!({"plans": [{"plan": plus, "qty": "1"}], "when": "Next Period"}),
        Some("change-0002"),
    )
    .await
    .expect("an offered plan from the next period");
    assert!(json_of(&r)["subscription"]["pending_from"].is_string());
}

/// S3-6: Pay now and Update payment method on the portal, with Automatic Payments and Payments (a stand-in).
async fn payments() {
    let t = T::boot(url("FERRUM_FINANCE_PORTAL_PAY_TEST_DATABASE_URL", "ferrum_finance_portal_pay_test"), |packages, hooks| {
        packages.extend(ferrum_finance::packages().expect("finance and automatic payments"));
        packages.extend(fake_payments::packages());
        hooks.app("finance", &[], ferrum_finance::register);
        // Finance owns its packages, so the uses Automatic Payments declares are Finance's (as the server registers it).
        hooks.own("finance", &ferrum_finance::packages().unwrap().iter().map(|p| p.name().to_string()).collect::<Vec<_>>());
        fake_payments::register(hooks);
    })
    .await;
    let admin = t.ctx.clone();
    let today = admin.today();
    let inr = t.find_one("Currency", json!({"code": "INR"})).await["id"].clone();
    let group = t.find_one("ItemGroup", json!({"group_name": "Services"})).await["id"].clone();
    let nos = t.find_one("Uom", json!({"uom_name": "Nos"})).await["id"].clone();
    let svc = t.insert("Item", json!({"item_code": "SVC", "item_name": "Service", "item_group": group, "stock_uom": nos, "is_stock_item": false})).await["id"]
        .clone();
    let plan = t
        .insert(
            "SubscriptionPlan",
            json!({"plan_name": "Basic", "item": svc, "currency": inr, "price": "100", "billing_interval": "Month", "interval_count": 1}),
        )
        .await["id"]
        .clone();
    let account = t.insert("PaymentAccount", json!({"account_name": "Cards", "company": t.company, "currency": inr, "sets_up": true})).await["id"].clone();
    t.k.update(&admin, "Company", t.company.parse().unwrap(), obj(json!({"fpay_payment_account": account})), None).await.expect("the setup account");
    let customer = t.insert("Customer", json!({"customer_name": "Cara", "email": "cara@portal.test"})).await["id"].as_str().unwrap().to_string();
    t.insert("PaymentMethod", json!({"account": account, "customer": customer, "company": t.company, "currency": inr, "status": "Active", "is_default": true}))
        .await;
    let user = t.k.create_user(&admin, "cara@portal.test", "Cara", None, &[], false).await.expect("user");
    t.k.set_user_kind(&admin, user, "portal").await.expect("portal");
    let cara = t.k.load_ctx(admin.tenant, user, None, "it".into()).await.expect("ctx");
    let sub = uid(&t
        .insert(
            "Subscription",
            json!({"company": t.company, "customer": customer, "start_date": today.to_string(), "billing_anchor": today.to_string(),
                                       "days_until_due": 0, "autopay": true, "plans": [{"plan": plan, "qty": "1"}]}),
        )
        .await);
    t.action("Subscription", sub, "generate_invoices", json!({})).await.expect("billed");
    fake_payments::set("failed");
    ferrum_finance::maintenance(&t.k, admin.tenant).await.expect("upkeep");
    while t.k.dispatch_outbox_once().await.expect("events") > 0 {}

    // ── portal_pay_now_tries_the_open_collections ──
    let listed = ask(&t, &cara, "GET", "/portal/subscriptions", Value::Null, None).await.expect("listed");
    let mine = &json_of(&listed)["subscriptions"][0];
    assert_eq!(mine["payment"]["state"], json!("Failed"), "the banner's facts: {mine:?}");
    assert_eq!(mine["can_update_method"], json!(true));
    fake_payments::set("captured");
    let r = ask(&t, &cara, "POST", &format!("/portal/subscriptions/{sub}/pay"), json!({}), Some("pay-now-0001")).await.expect("paid now");
    assert_eq!(json_of(&r)["result"]["collections"][0]["state"], json!("Charging"), "{:?}", json_of(&r));
    while t.k.dispatch_outbox_once().await.expect("events") > 0 {}
    let paid: String = t.sql::<(String,)>("select state from e_collection where subscription = $1", sub).await[0].0.clone();
    assert_eq!(paid, "Paid");

    // ── a_contact_pays_from_the_invoice_page_not_the_saved_method (re-read NEW-c): Cara's colleague, a contact of the
    // customer, sees the subscription but no saved-method pay, and pressing it writes no try ──
    t.insert("Contact", json!({"first_name": "Dev", "customer": customer, "emails": [{"email": "dev@portal.test"}]})).await;
    let user = t.k.create_user(&admin, "dev@portal.test", "Dev", None, &[], false).await.expect("user");
    t.k.set_user_kind(&admin, user, "portal").await.expect("portal");
    let dev = t.k.load_ctx(admin.tenant, user, None, "it".into()).await.expect("ctx");
    let listed = ask(&t, &dev, "GET", "/portal/subscriptions", Value::Null, None).await.expect("listed");
    let theirs = &json_of(&listed)["subscriptions"][0];
    assert_eq!((theirs["id"].clone(), theirs["can_pay_now"].clone()), (json!(sub.to_string()), json!(false)), "{theirs:?}");
    assert_eq!(json_of(&ask(&t, &cara, "GET", "/portal/subscriptions", Value::Null, None).await.unwrap())["subscriptions"][0]["can_pay_now"], json!(true));
    let tries = async || {
        t.sql::<(i64,)>("select count(*) from e_collection__tries r join e_collection c on c.id = r.parent_id where c.subscription = $1", sub).await[0].0
    };
    let before = tries().await;
    let e = ask(&t, &dev, "POST", &format!("/portal/subscriptions/{sub}/pay"), json!({}), Some("pay-now-dev1")).await.unwrap_err();
    assert!(format!("{e:?}").contains("pay the invoice from its payment page"), "{e:?}");
    assert_eq!(tries().await, before, "no try is written");

    // ── portal_update_method_answers_the_setup_link ──
    let r = ask(
        &t,
        &cara,
        "POST",
        &format!("/portal/subscriptions/{sub}/payment-method"),
        json!({"return_url": "https://elsewhere.test/steal"}),
        Some("method-0001"),
    )
    .await
    .expect("a setup");
    let first = json_of(&r)["setup_url"].as_str().expect("where to go").to_string();
    assert!(first.starts_with("https://pay.test/setup/"), "{first}");
    let pending: i64 =
        t.sql::<(i64,)>("select count(*) from e_payment_method where customer = $1 and status = 'Pending'", customer.parse().unwrap()).await[0].0;
    assert_eq!(pending, 1);
    // review 13: the payer comes back to the portal's own page, never to an address the request named
    let back: Option<String> =
        t.sql::<(Option<String>,)>("select return_url from e_payment_method where customer = $1 and status = 'Pending'", customer.parse().unwrap()).await[0]
            .0
            .clone();
    assert!(!back.unwrap_or_default().contains("elsewhere.test"), "the request's address is not used");

    // ── a_second_setup_reuses_the_open_one ──
    let r = ask(&t, &cara, "POST", &format!("/portal/subscriptions/{sub}/payment-method"), json!({}), Some("method-0002")).await.expect("again, another key");
    assert_eq!(json_of(&r)["setup_url"], json!(first), "the open setup's link");
    let pending: i64 =
        t.sql::<(i64,)>("select count(*) from e_payment_method where customer = $1 and status = 'Pending'", customer.parse().unwrap()).await[0].0;
    assert_eq!(pending, 1, "no second setup");
}
