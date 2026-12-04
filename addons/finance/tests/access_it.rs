//! What a plan gives and who holds it (S3-2, design/S3-subscriptions.md 2.2.2, `holds`, F12, F13), against a real
//! PostgreSQL (`FERRUM_FINANCE_ACCESS_TEST_DATABASE_URL`, default `ferrum_finance_access_test`; reset first). The
//! answer is `{holds, seats, subscriptions}` for today; the ending event is raised once per end date.

#[path = "../../../tests/common/mod.rs"]
mod common;
use chrono::{Datelike, Duration, Months};
use common::*;
use ferrum_kernel::capability::Invocation;
use ferrum_kernel::vault::Vault;
use ferrum_kernel::{Ctx, Error, Result};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// An app that asks whether its visitor's customer holds an access.
const CALLER: &str = r#"
package: gatekeeper
version: 0.1.0
label: Gatekeeper
depends: [finance]
uses:
  - {capability: finance.subscription_access.holds, version: '^0.3'}
"#;

#[test]
fn access_is_held_and_ending_is_told() {
    run(scenario());
}

async fn ask(t: &T, ctx: &Ctx, access: Uuid, customer: Option<&str>) -> Result<Value> {
    let params = customer.map_or(json!({}), |c| json!({"customer": c}));
    t.k.invoke(ctx, Invocation::new("finance.subscription_access.holds", json!({"id": access.to_string(), "params": params}))).await.map(|r| r.result)
}

async fn scenario() {
    let url = url("FERRUM_FINANCE_ACCESS_TEST_DATABASE_URL", "ferrum_finance_access_test");
    let handle: Arc<Mutex<Option<Vault>>> = Arc::default();
    let kept = handle.clone();
    let t = T::boot(url, move |packages, hooks| {
        packages.extend(ferrum_finance::packages_without_payments().expect("finance"));
        packages.extend(ferrum_meta::catalog::load_embedded(&[("gatekeeper", "package.yaml", CALLER)]).expect("the caller"));
        hooks.app("finance", &[], ferrum_finance::register);
        hooks.app("gatekeeper", &[], move |h| *kept.lock().unwrap() = Some(h.vault()));
        hooks.own("gatekeeper", &["gatekeeper".to_string()]);
    })
    .await;
    let vault = handle.lock().unwrap().clone().expect("the caller's handle");
    let admin = t.ctx.clone();
    let c = t.company.clone();
    let today = admin.today();
    let m0 = today.with_day(1).unwrap();
    let inr = t.find_one("Currency", json!({"code": "INR"})).await["id"].clone();
    let group = t.find_one("ItemGroup", json!({"group_name": "Services"})).await["id"].clone();
    let nos = t.find_one("Uom", json!({"uom_name": "Nos"})).await["id"].clone();
    let svc =
        uid(&t.insert("Item", json!({"item_code": "MEMBER", "item_name": "Membership", "item_group": group, "stock_uom": nos, "is_stock_item": false})).await);
    let gym = uid(&t.insert("SubscriptionAccess", json!({"access_name": "Gym"})).await);
    let pool = uid(&t.insert("SubscriptionAccess", json!({"access_name": "Pool"})).await);
    let plan = |name: &str, gives: Vec<Uuid>| {
        let v = json!({"plan_name": name, "item": svc.to_string(), "currency": inr, "price": "100", "billing_interval": "Month", "interval_count": 1,
                       "access": gives.iter().map(|g| json!({"access": g.to_string()})).collect::<Vec<_>>()});
        let t = &t;
        async move { uid(&t.insert("SubscriptionPlan", v).await) }
    };
    let gym_plan = plan("Gym Monthly", vec![gym]).await;
    let both = plan("Gym and Pool", vec![gym, pool]).await;
    let mut n = 0;
    let mut person = async || {
        n += 1;
        uid(&t.insert("Customer", json!({"customer_name": format!("Member {n}"), "email": format!("m{n}@gym.test")})).await).to_string()
    };
    let sub = |customer: &str, plans: Value, extra: Value| {
        let mut v = json!({"company": c, "customer": customer, "start_date": m0.to_string(), "plans": plans, "days_until_due": 3650});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let t = &t;
        async move { uid(&t.insert("Subscription", v).await) }
    };
    let held = |v: &Value| (v["holds"].as_bool().unwrap(), v["seats"].as_i64().unwrap(), v["subscriptions"].as_array().unwrap().len());

    // ── holds_answers_for_trialling_active_and_past_due_only ──
    let active = person().await;
    let s_active = sub(&active, json!([{"plan": gym_plan.to_string(), "qty": "1"}]), json!({})).await;
    assert_eq!(held(&ask(&t, &admin, gym, Some(&active)).await.unwrap()), (true, 1, 1), "active");
    assert_eq!(ask(&t, &admin, gym, Some(&active)).await.unwrap()["subscriptions"], json!([s_active.to_string()]));
    let trial = person().await;
    sub(&trial, json!([{"plan": gym_plan.to_string(), "qty": "1"}]), json!({"trial_end": (today + Duration::days(5)).to_string()})).await;
    assert!(ask(&t, &admin, gym, Some(&trial)).await.unwrap()["holds"].as_bool().unwrap(), "trialling");
    let late = person().await;
    let s_late = sub(
        &late,
        json!([{"plan": gym_plan.to_string(), "qty": "1"}]),
        json!({"start_date": m0.checked_sub_months(Months::new(2)).unwrap().to_string(), "days_until_due": 0}),
    )
    .await;
    t.action("Subscription", s_late, "generate_invoices", json!({})).await.expect("billed");
    assert_eq!(t.get("Subscription", s_late).await["status"], json!("Past Due"));
    assert!(ask(&t, &admin, gym, Some(&late)).await.unwrap()["holds"].as_bool().unwrap(), "past due still holds");
    let gone = person().await;
    let s_gone = sub(&gone, json!([{"plan": gym_plan.to_string(), "qty": "1"}]), json!({})).await;
    t.action("Subscription", s_gone, "cancel_subscription", json!({"date": (today - Duration::days(1)).max(m0).to_string()})).await.expect("cancelled");
    if today > m0 {
        assert_eq!(held(&ask(&t, &admin, gym, Some(&gone)).await.unwrap()), (false, 0, 0), "cancelled");
    }
    assert!(!ask(&t, &admin, pool, Some(&active)).await.unwrap()["holds"].as_bool().unwrap(), "a plan that does not give it");

    // ── holds_is_exact_on_the_last_day_before_the_refresh: an end date passed, the status not yet refreshed ──
    let ends = person().await;
    let s_ends = sub(&ends, json!([{"plan": gym_plan.to_string(), "qty": "1"}]), json!({})).await;
    let set_end = |day: chrono::NaiveDate| {
        let t = &t;
        async move {
            let mut tx = t.k.db.tenant_tx(t.ctx.tenant).await.unwrap();
            sqlx::query("update e_subscription set end_date = $2, status = 'Active' where id = $1").bind(s_ends).bind(day).execute(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
        }
    };
    set_end(today).await;
    assert!(ask(&t, &admin, gym, Some(&ends)).await.unwrap()["holds"].as_bool().unwrap(), "held through its last day");
    set_end(today - Duration::days(1)).await;
    assert!(!ask(&t, &admin, gym, Some(&ends)).await.unwrap()["holds"].as_bool().unwrap(), "not the day after, whatever the status says");

    // ── holds_sums_seats_of_matching_lines ──
    let team = person().await;
    sub(&team, json!([{"plan": gym_plan.to_string(), "qty": "3"}, {"plan": both.to_string(), "qty": "2"}]), json!({})).await;
    sub(&team, json!([{"plan": both.to_string(), "qty": "4"}]), json!({})).await;
    assert_eq!(held(&ask(&t, &admin, gym, Some(&team)).await.unwrap()), (true, 9, 2), "3 + 2 + 4 seats over two subscriptions");
    assert_eq!(held(&ask(&t, &admin, pool, Some(&team)).await.unwrap()), (true, 6, 2), "only the lines that give the pool");

    // ── a_paused_subscription_holds_nothing ──
    let resting = person().await;
    let s_rest = sub(&resting, json!([{"plan": gym_plan.to_string(), "qty": "1"}]), json!({})).await;
    t.action("Subscription", s_rest, "pause", json!({"from": today.to_string()})).await.expect("paused");
    assert_eq!(held(&ask(&t, &admin, gym, Some(&resting)).await.unwrap()), (false, 0, 0));

    // ── an_outside_person_asks_only_about_their_own (guard: the customers_of check) ──
    let mut outside = admin.clone();
    outside.outside = true;
    outside.email = "m1@gym.test".into();
    assert!(ask(&t, &outside, gym, Some(&active)).await.unwrap()["holds"].as_bool().unwrap(), "their own customer");
    assert!(ask(&t, &outside, gym, None).await.unwrap()["holds"].as_bool().unwrap(), "none named: their own customers");
    let e = ask(&t, &outside, gym, Some(&team)).await.unwrap_err();
    assert!(matches!(e, Error::NotFound(_)), "another's customer is not found: {e:?}");

    // ── staff_need_read_on_subscriptions (guard: the staff read on Subscription) ──
    let rule: ferrum_meta::types::PermissionDef = serde_json::from_value(json!({"entity": "SubscriptionAccess", "read": true})).unwrap();
    t.k.set_role_permission(&admin, "Door Staff", &rule).await.expect("role");
    let user = t.k.create_user(&admin, "door@gym.test", "Door", Some("Correct-Horse-9"), &["Door Staff".to_string()], false).await.expect("user");
    let door = t.k.load_ctx(admin.tenant, user, None, "it".into()).await.unwrap();
    let e = ask(&t, &door, gym, Some(&active)).await.unwrap_err();
    assert!(matches!(e, Error::Forbidden(_)), "{e:?}");
    let clerk = t.k.create_user(&admin, "clerk@gym.test", "Clerk", Some("Correct-Horse-9"), &["Accounts User".into()], false).await.expect("user");
    let clerk = t.k.load_ctx(admin.tenant, clerk, None, "it".into()).await.unwrap();
    assert!(ask(&t, &clerk, gym, Some(&active)).await.unwrap()["holds"].as_bool().unwrap(), "read on both");

    // ── an_app_asks_for_a_named_customer: elevated by the app, the customer named ──
    let call = |ctx: &Ctx, customer: Option<&str>| {
        let (t, vault) = (&t, vault.clone());
        let params = customer.map_or(json!({}), |c| json!({"customer": c}));
        let ctx = ctx.clone();
        async move {
            let mut tx = t.k.db.tenant_tx(ctx.tenant).await.unwrap();
            let r =
                t.k.call_tx(&vault, &ctx, &mut tx, &Invocation::new("finance.subscription_access.holds", json!({"id": gym.to_string(), "params": params})))
                    .await;
            tx.rollback().await.unwrap();
            r.map(|r| r.result)
        }
    };
    let engine = ferrum_domain::util::elevated(&door);
    assert!(call(&engine, Some(&active)).await.unwrap()["holds"].as_bool().unwrap());
    let e = call(&engine, None).await.unwrap_err();
    assert!(format!("{e:?}").contains("name the customer"), "{e:?}");

    // ── an_app_is_answered_for_a_named_customer_through_its_use: the person's own context, no finance right ──
    let stock = t.k.create_user(&admin, "desk@gym.test", "Desk", Some("Correct-Horse-9"), &["Stock User".into()], false).await.expect("user");
    let desk = t.k.load_ctx(admin.tenant, stock, None, "it".into()).await.unwrap();
    assert_eq!(held(&call(&desk, Some(&team)).await.unwrap()), (true, 9, 2), "the use stands in for the right");
    assert!(ask(&t, &desk, gym, Some(&team)).await.is_err(), "asked directly, refused");

    // ── deleting_an_access_in_use_is_refused ──
    let e = t.k.delete(&admin, "SubscriptionAccess", pool, None).await.unwrap_err();
    assert!(!matches!(e, Error::NotFound(_)), "a plan gives it: {e:?}");
    let spare = uid(&t.insert("SubscriptionAccess", json!({"access_name": "Sauna"})).await);
    t.k.delete(&admin, "SubscriptionAccess", spare, None).await.expect("one no plan gives");

    // ── the_ending_event_is_raised_once_per_end_date (guard: the ending_notified_for compare) ──
    let renewing = person().await;
    let end = today + Duration::days(20);
    let s_end = sub(&renewing, json!([{"plan": gym_plan.to_string(), "qty": "1"}]), json!({"end_date": end.to_string(), "renewal_notice_days": 30})).await;
    let raised = |s: Uuid| {
        let t = &t;
        async move { t.sql::<(i64,)>("select count(*) from outbox where topic = 'finance.subscription_ending' and record_id = $1", s).await[0].0 }
    };
    let new_day = || {
        let t = &t;
        async move {
            let mut tx = t.k.db.tenant_tx(t.ctx.tenant).await.unwrap();
            sqlx::query("delete from fin_daily_run where task = 'subscriptions'").execute(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
        }
    };
    new_day().await;
    ferrum_finance::maintenance(&t.k, admin.tenant).await.expect("upkeep");
    new_day().await;
    ferrum_finance::maintenance(&t.k, admin.tenant).await.expect("upkeep again");
    let seen = t.get("Subscription", s_end).await;
    assert_eq!(
        raised(s_end).await,
        1,
        "once for its end date: status {}, end {}, notice {}, notified for {}",
        seen["status"],
        seen["end_date"],
        seen["renewal_notice_days"],
        seen["ending_notified_for"]
    );
    let payload: Value =
        t.sql::<(Value,)>("select payload from outbox where topic = 'finance.subscription_ending' and record_id = $1", s_end).await[0].0.clone();
    assert_eq!((payload["end_date"].clone(), payload["customer"].clone()), (json!(end.to_string()), json!(renewing)));
    assert_eq!(t.get("Subscription", s_end).await["ending_notified_for"], json!(end.to_string()));

    // ── moving_the_end_date_raises_it_for_the_new_date ──
    let moved = end + Duration::days(5);
    t.k.update(&admin, "Subscription", s_end, obj(json!({"end_date": moved.to_string()})), None).await.expect("moved");
    new_day().await;
    ferrum_finance::maintenance(&t.k, admin.tenant).await.expect("upkeep");
    assert_eq!(raised(s_end).await, 2, "told again for the new date");

    // ── a_subscription_without_a_status_is_not_live: a half-made record (no status) is not billed, not told about and
    // gives no access, though it is due, ends within its notice and its plan gives the gym ──
    let blank_person = person().await;
    let blank = sub(
        &blank_person,
        json!([{"plan": gym_plan.to_string(), "qty": "1"}]),
        json!({"start_date": m0.checked_sub_months(Months::new(2)).unwrap().to_string(), "end_date": (today + Duration::days(20)).to_string(), "renewal_notice_days": 30}),
    )
    .await;
    {
        let mut tx = t.k.db.tenant_tx(admin.tenant).await.unwrap();
        sqlx::query("update e_subscription set status = null where id = $1").bind(blank).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }
    new_day().await;
    ferrum_finance::maintenance(&t.k, admin.tenant).await.expect("upkeep");
    let billed: i64 = t.sql::<(i64,)>("select count(*) from e_sales_invoice where (ext->>'fin_subscription')::uuid = $1", blank).await[0].0;
    assert_eq!((billed, raised(blank).await), (0, 0), "not billed, not told about");
    assert!(!ask(&t, &admin, gym, Some(&blank_person)).await.unwrap()["holds"].as_bool().unwrap(), "no access");
    assert_eq!(t.get("Subscription", blank).await["status"], Value::Null, "the upkeep left it alone");
}
