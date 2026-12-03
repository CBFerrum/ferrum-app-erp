//! "Your subscriptions" on the workspace's portal (S3-4, design/S3-subscriptions.md 2.11, F11): site `finance`, a
//! portal person's own subscriptions only, every write with an Idempotency-Key and the operations' customer rules,
//! against a real PostgreSQL (`FERRUM_FINANCE_PORTAL_TEST_DATABASE_URL`, default `ferrum_finance_portal_test`).

#[path = "../../../tests/common/mod.rs"]
mod common;
use chrono::{Datelike, Months};
use common::*;
use ferrum_kernel::{Ctx, Error, Result, SiteRequest, SiteResponse};
use serde_json::{Value, json};
use uuid::Uuid;

#[test]
fn subscriptions_in_the_portal() {
    run(scenario());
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
    let (bob_c, bob) = person("bob@portal.test", "Bob").await;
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
