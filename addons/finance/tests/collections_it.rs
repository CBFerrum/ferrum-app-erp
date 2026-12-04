//! Automatic Payments (S3-5, design/S3-subscriptions.md 2.2.5, 2.6, F3-F7, amended by design/S1-payments.md 2.17.1):
//! renewals and installments taken from the customer's saved method through Payments (a stand-in modelling
//! final/INTERFACES-finops.md Y2, Y4, Y7, Y9-Y13), retried and given up cleanly, against a real PostgreSQL
//! (`FERRUM_FINANCE_COLLECTIONS_TEST_DATABASE_URL`, default `ferrum_finance_collections_test`; reset first).

#[path = "../../../tests/common/mod.rs"]
mod common;
#[path = "fake_payments/mod.rs"]
mod fake_payments;
use chrono::Duration;
use common::*;
use fake_payments::{CHARGES, GRANT};
use ferrum_kernel::{Ctx, Error};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use uuid::Uuid;

#[test]
fn collections_take_saved_methods() {
    run(scenario());
}

fn n(s: &str) -> Decimal {
    s.parse().unwrap()
}

struct S<'a> {
    t: &'a T,
    inr: Value,
    plan: String,
    account: String,
    who: std::sync::atomic::AtomicU32,
}

impl S<'_> {
    /// A customer with a default saved method (none with `method: false`), and a subscription starting today billed at
    /// once, due today: its invoice and that invoice's collection.
    async fn customer(&self, method: bool) -> String {
        let n = self.who.fetch_add(1, Ordering::SeqCst) + 1;
        let c = self.t.insert("Customer", json!({"customer_name": format!("Payer {n}"), "email": format!("p{n}@pay.test")})).await["id"]
            .as_str()
            .unwrap()
            .to_string();
        if method {
            self.t
                .insert("PaymentMethod", json!({"account": self.account, "customer": c, "company": self.t.company, "currency": self.inr, "status": "Active", "is_default": true, "label": "Visa 4242"}))
                .await;
        }
        c
    }
    async fn subscription(&self, customer: &str, autopay: bool) -> (Uuid, Uuid) {
        let today = self.t.ctx.today();
        let s = uid(&self
            .t
            .insert(
                "Subscription",
                json!({"company": self.t.company, "customer": customer, "start_date": today.to_string(), "billing_anchor": today.to_string(),
                                           "days_until_due": 0, "autopay": autopay, "plans": [{"plan": self.plan, "qty": "1"}]}),
            )
            .await);
        let r = self.t.action("Subscription", s, "generate_invoices", json!({})).await.expect("billed");
        (s, r["invoices"][0].as_str().unwrap().parse().unwrap())
    }
    async fn collection(&self, invoice: Uuid) -> Option<Uuid> {
        self.t.sql::<(Uuid,)>("select id from e_collection where invoice = $1 order by installment", invoice).await.first().map(|r| r.0)
    }
    async fn get(&self, c: Uuid) -> serde_json::Map<String, Value> {
        self.t.get("Collection", c).await
    }
    async fn state(&self, c: Uuid) -> String {
        self.get(c).await["state"].as_str().unwrap_or_default().to_string()
    }
    async fn upkeep(&self) {
        ferrum_finance::maintenance(&self.t.k, self.t.ctx.tenant).await.expect("upkeep");
    }
    async fn events(&self) {
        while self.t.k.dispatch_outbox_once().await.expect("events") > 0 {}
    }
    async fn new_day(&self) {
        let mut tx = self.t.k.db.tenant_tx(self.t.ctx.tenant).await.unwrap();
        sqlx::query("delete from fin_daily_run where task in ('collections', 'subscriptions')").execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }
    async fn sql(&self, q: &str, c: Uuid) {
        let mut tx = self.t.k.db.tenant_tx(self.t.ctx.tenant).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(q.to_string())).bind(c).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }
    async fn intents(&self, invoice: Uuid) -> i64 {
        self.t.sql::<(i64,)>("select count(*) from e_payment_intent where invoice = $1::text", invoice).await[0].0
    }
    async fn sent(&self, template: &str, c: Uuid) -> i64 {
        self.t.sql::<(i64,)>(&format!("select count(*) from message_send where template = '{template}' and record_id = $1"), c).await[0].0
    }
    async fn outstanding(&self, inv: Uuid) -> Decimal {
        dec(&self.t.get("SalesInvoice", inv).await["outstanding_amount"])
    }
}

async fn scenario() {
    let t = T::boot(url("FERRUM_FINANCE_COLLECTIONS_TEST_DATABASE_URL", "ferrum_finance_collections_test"), |packages, hooks| {
        packages.extend(ferrum_finance::packages().expect("finance and automatic payments"));
        packages.extend(fake_payments::packages());
        hooks.app("finance", &[], ferrum_finance::register);
        // Finance owns its packages, so the uses Automatic Payments declares are Finance's (as the server registers it).
        hooks.own("finance", &ferrum_finance::packages().unwrap().iter().map(|p| p.name().to_string()).collect::<Vec<_>>());
        fake_payments::register(hooks);
    })
    .await;
    let admin: Ctx = t.ctx.clone();
    let today = admin.today();
    let inr = t.find_one("Currency", json!({"code": "INR"})).await["id"].clone();
    let group = t.find_one("ItemGroup", json!({"group_name": "Services"})).await["id"].clone();
    let nos = t.find_one("Uom", json!({"uom_name": "Nos"})).await["id"].clone();
    let svc =
        t.insert("Item", json!({"item_code": "PLAN", "item_name": "Plan", "item_group": group, "stock_uom": nos, "is_stock_item": false})).await["id"].clone();
    let plan = t
        .insert(
            "SubscriptionPlan",
            json!({"plan_name": "Monthly", "item": svc, "currency": inr, "price": "100", "billing_interval": "Month", "interval_count": 1}),
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let account = t.insert("PaymentAccount", json!({"account_name": "Cards", "company": t.company, "currency": inr, "sets_up": true})).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let s = S { t: &t, inr: inr.clone(), plan, account, who: std::sync::atomic::AtomicU32::new(0) };

    // ── a_renewal_invoice_gets_one_collection_in_its_transaction (guard: the unique (invoice, installment)) ──
    let c1 = s.customer(true).await;
    let (sub1, inv1) = s.subscription(&c1, true).await;
    let col1 = s.collection(inv1).await.expect("a collection with the invoice");
    let d = s.get(col1).await;
    assert_eq!(
        (d["state"].clone(), d["installment"].clone(), dec(&d["amount"]), d["due_on"].clone()),
        (json!("Scheduled"), json!(0), n("100"), json!(today.to_string()))
    );
    let again =
        t.k.insert(
            &ferrum_domain::util::sys(&admin),
            "Collection",
            obj(json!({"company": t.company, "customer": c1, "invoice": inv1.to_string(), "installment": 0, "amount": "100", "due_on": today.to_string()})),
        )
        .await;
    assert!(again.is_err(), "a second for the same installment is refused: {again:?}");

    // ── a_refused_submission_leaves_no_collection: the invoice's submit refused, nothing of it stays ──
    let c2 = s.customer(true).await;
    let year = t.find_one("FiscalYear", json!({"company": t.company})).await;
    let month = today.format("%Y-%m-01").to_string();
    t.action("FiscalYear", uid(&year), "close_period", json!({"period_start": month})).await.expect("close this month");
    let (_, draft) = s.subscription(&c2, true).await;
    assert_eq!(t.get("SalesInvoice", draft).await["docstatus"], json!(0), "left a draft");
    assert!(s.collection(draft).await.is_none(), "no collection without a submitted invoice");
    s.sql("update accounting_period set status = 'open' where tenant_id = (select tenant_id from e_subscription limit 1) and $1::uuid is not null", draft)
        .await;

    // ── autopay_off_makes_no_collection ──
    let c3 = s.customer(true).await;
    let (_, inv3) = s.subscription(&c3, false).await;
    assert!(s.collection(inv3).await.is_none());

    // ── upkeep_charges_a_scheduled_collection_once ──
    let before = CHARGES.load(Ordering::SeqCst);
    s.upkeep().await;
    assert_eq!(s.state(col1).await, "Charging");
    s.upkeep().await;
    assert_eq!(s.intents(inv1).await, 1, "one payment for the try");

    // ── success_marks_paid_and_clears_past_due ──
    s.events().await;
    assert_eq!(s.state(col1).await, "Paid");
    assert_eq!(s.outstanding(inv1).await, Decimal::ZERO);
    assert_ne!(t.get("Subscription", sub1).await["status"], json!("Past Due"));

    // ── two_upkeeps_make_one_intent_per_attempt: two at once, one try (the collection's row lock) ──
    let c4 = s.customer(true).await;
    let (_, inv4) = s.subscription(&c4, true).await;
    let (a, b) = tokio::join!(ferrum_finance::maintenance(&t.k, admin.tenant), ferrum_finance::maintenance(&t.k, admin.tenant));
    a.and(b).expect("both run");
    assert_eq!(s.intents(inv4).await, 1);
    assert_eq!(CHARGES.load(Ordering::SeqCst) - before, 2, "one charge for each of the two collections");
    s.events().await;

    // ── a_lost_commit_repeats_the_same_key: a try whose transaction was lost asks again under the same key, and Payments
    // charges nothing more. (The gate answers a repeated record action with the record as it is now, not the first
    // answer; here the first try's payment already settled the invoice, so the collection is Paid with nothing taken.)
    let c5 = s.customer(true).await;
    let (_, inv5) = s.subscription(&c5, true).await;
    let col5 = s.collection(inv5).await.unwrap();
    s.upkeep().await;
    let first: Value = s.get(col5).await["payment_intent"].clone();
    let charged = CHARGES.load(Ordering::SeqCst);
    // The collection's row as if the commit after the charge were lost: back to Scheduled with no attempt.
    s.sql("update e_collection set state = 'Scheduled', attempts = 0, payment_intent = null where id = $1", col5).await;
    let _ = ferrum_finance::maintenance(&t.k, admin.tenant).await;
    assert_eq!((CHARGES.load(Ordering::SeqCst), s.intents(inv5).await), (charged, 1), "the same key charges once");
    assert_eq!(s.state(col5).await, "Paid", "the first try's payment settled the invoice: nothing is left to take");
    let _ = first;
    s.events().await;

    // ── the_amount_never_exceeds_what_is_owed (guard: the amount ≤ outstanding check) ──
    let c6 = s.customer(true).await;
    let (_, inv6) = s.subscription(&c6, true).await;
    let col6 = s.collection(inv6).await.unwrap();
    let inv = t.get("SalesInvoice", inv6).await;
    let bank = t.get("Company", t.company.parse().unwrap()).await["default_bank_account"].clone();
    t.post(
        "PaymentEntry",
        json!({"company": t.company, "payment_type": "Receive", "customer": c6, "bank_account": bank, "paid_amount": "60", "references": [{"invoice": inv["id"], "allocated_amount": "60"}]}),
    )
    .await;
    s.upkeep().await;
    let tried = s.get(col6).await;
    assert_eq!(dec(&tried["tries"][0]["amount"]), n("40"), "only what is still owed");
    s.events().await;

    // ── refusals_follow_the_retry_days_then_cancel ──
    fake_payments::set("failed");
    let c7 = s.customer(true).await;
    let (sub7, inv7) = s.subscription(&c7, true).await;
    let col7 = s.collection(inv7).await.unwrap();
    s.upkeep().await;
    s.events().await;
    let d = s.get(col7).await;
    assert_eq!((d["state"].clone(), d["next_attempt_on"].clone()), (json!("Failed"), json!((today + Duration::days(3)).to_string())), "3 days after the first");
    assert_eq!(s.sent("finance_payments.payment_failed", col7).await, 1);
    for _ in 0..3 {
        s.sql("update e_collection set next_attempt_on = current_date where id = $1", col7).await;
        s.upkeep().await;
        s.events().await;
    }
    assert_eq!(s.state(col7).await, "Gave Up");
    let sd = t.get("Subscription", sub7).await;
    assert_eq!((sd["status"].clone(), sd["cancellation_date"].clone()), (json!("Cancelled"), json!(today.to_string())));
    assert_eq!(s.sent("finance_payments.payment_stopped", col7).await, 1);

    // ── requires_action_messages_and_counts ──
    fake_payments::set("action");
    let c8 = s.customer(true).await;
    let (_, inv8) = s.subscription(&c8, true).await;
    let col8 = s.collection(inv8).await.unwrap();
    s.upkeep().await;
    s.events().await;
    let d = s.get(col8).await;
    assert_eq!((d["state"].clone(), d["scheduled_failures"].clone()), (json!("Action Required"), json!(1)), "it counts as a refused try");
    assert_eq!(s.sent("finance_payments.payment_needs_you", col8).await, 1);

    // ── an_event_twice_is_applied_once (guard: first_time) ──
    let ev: i64 = t
        .sql::<(i64,)>(
            "select id from outbox where topic = 'payments.intent_requires_action' and record_id = (select payment_intent from e_collection where id = $1)",
            col8,
        )
        .await[0]
        .0;
    // Delivered again: the event made dead and replayed, the dispatcher's own receipts taken away so Finance's sink is
    // called again; only Finance's own claim (outbox::first_time) stands between it and a second count.
    {
        let mut tx = t.k.db.tenant_tx(admin.tenant).await.unwrap();
        sqlx::query("update outbox set dead = true where id = $1").bind(ev).execute(&mut *tx).await.unwrap();
        sqlx::query("delete from event_receipt where event_id = $1 and consumer <> 'finance.collections'").bind(ev).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }
    t.k.replay_event(&admin, ev).await.expect("delivered again");
    s.events().await;
    assert_eq!(s.get(col8).await["scheduled_failures"], json!(1), "not counted twice");
    assert_eq!(s.sent("finance_payments.payment_needs_you", col8).await, 1);

    // ── an_action_required_intent_is_cancelled_before_a_new_try / a_void_is_waited_for_before_a_new_try ──
    let old8: Uuid = s.get(col8).await["payment_intent"].as_str().unwrap().parse().unwrap();
    fake_payments::set("captured");
    t.action("Collection", col8, "retry", json!({})).await.expect("try now");
    let closing: Option<String> = t.sql::<(Option<String>,)>("select closing from e_payment_intent where id = $1", old8).await[0].0.clone();
    assert_eq!(closing.as_deref(), Some("Void"), "the old one is voided first");
    assert_eq!(s.intents(inv8).await, 1, "no new payment while the old one closes");
    assert_eq!(s.state(col8).await, "Action Required");
    fake_payments::confirm_void(&t.k, admin.tenant, old8).await;
    s.events().await;
    t.action("Collection", col8, "retry", json!({})).await.expect("try now, the old one ended");
    assert_eq!(s.intents(inv8).await, 2);
    s.events().await;
    assert_eq!(s.state(col8).await, "Paid");

    // ── a_stale_event_is_ignored: the old payment's failure after a newer one ──
    let mut tx = t.k.db.tenant_tx(admin.tenant).await.unwrap();
    ferrum_kernel::outbox::enqueue(&mut tx, admin.tenant, "payments.intent_failed", Some("PaymentIntent"), Some(old8), json!({"intent": old8})).await.unwrap();
    tx.commit().await.unwrap();
    s.events().await;
    assert_eq!(s.state(col8).await, "Paid", "an older payment's word changes nothing");

    // ── a_late_success_of_an_older_intent_is_flagged / a_capture_after_a_void_is_returned_by_payments ──
    fake_payments::capture_later(&t.k, admin.tenant, old8).await;
    s.events().await;
    let d = s.get(col8).await;
    assert_eq!(d["state"], json!("Paid"));
    assert!(
        d["tries"].as_array().unwrap().iter().any(|r| r["payment_intent"] == json!(old8.to_string()) && r["outcome"] == json!("Paid")),
        "the older try shows it was taken: {d:?}"
    );
    assert_eq!(s.intents(inv8).await, 2, "nothing is charged again: Payments returns the extra money");

    // ── a_saved_method_brings_the_retry_forward ──
    fake_payments::set("failed");
    let c9 = s.customer(true).await;
    let (_, inv9) = s.subscription(&c9, true).await;
    let col9 = s.collection(inv9).await.unwrap();
    s.upkeep().await;
    s.events().await;
    assert_ne!(s.get(col9).await["next_attempt_on"], json!(today.to_string()));
    let saved = |method: Uuid| {
        let (t, c9, tenant) = (&t, c9.clone(), admin.tenant);
        async move {
            let mut tx = t.k.db.tenant_tx(tenant).await.unwrap();
            ferrum_kernel::outbox::enqueue(&mut tx, tenant, "payments.method_saved", None, None, json!({"method": method, "customer": c9, "default": true}))
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
    };
    // review 14: an event naming a method Payments does not have changes nothing; the method read back does
    saved(Uuid::now_v7()).await;
    s.events().await;
    assert_ne!(s.get(col9).await["next_attempt_on"], json!(today.to_string()), "the payload alone is not believed");
    let method: Uuid = t.sql::<(Uuid,)>("select id from e_payment_method where customer = $1 and is_default", c9.parse().unwrap()).await[0].0;
    saved(method).await;
    s.events().await;
    assert_eq!(s.get(col9).await["next_attempt_on"], json!(today.to_string()));

    // ── pay_now_refused_while_charging_and_after_three_tries ──
    fake_payments::set("with_people");
    let c10 = s.customer(true).await;
    let (sub10, inv10) = s.subscription(&c10, true).await;
    let col10 = s.collection(inv10).await.unwrap();
    s.upkeep().await;
    let r = t.action("Subscription", sub10, "pay_now", json!({})).await.expect("pay now");
    assert_eq!(r["collections"][0]["state"], json!("Charging"), "left alone while charging");
    assert_eq!(s.intents(inv10).await, 1);
    // ── a_charge_waiting_for_two_people_blocks_a_new_try ──
    let e = t.action("Collection", col10, "retry", json!({})).await.unwrap_err();
    assert!(!e.is_empty(), "no try while it is under way");
    s.new_day().await;
    s.upkeep().await;
    assert_eq!((s.state(col10).await, s.intents(inv10).await), ("Charging".to_string(), 1), "the daily read leaves it under way");
    fake_payments::set("failed");
    s.sql("update e_collection set state = 'Failed' where id = $1", col10).await;
    s.sql("update e_payment_intent set status = 'Failed' where invoice = $1::text", inv10).await;
    for _ in 0..3 {
        t.action("Subscription", sub10, "pay_now", json!({})).await.expect("a person's try");
        s.events().await;
        s.sql("update e_collection set state = 'Failed' where id = $1", col10).await;
    }
    let e = t.action("Subscription", sub10, "pay_now", json!({})).await.unwrap_err();
    assert!(e.contains("tried three times today"), "{e}");

    // ── installments_are_collected_on_their_days ──
    fake_payments::set("captured");
    let c11 = s.customer(true).await;
    let due2 = today + Duration::days(30);
    let inv = t
        .post("SalesInvoice", json!({"company": t.company, "customer": c11, "fin_autopay": true, "due_date": due2.to_string(), "items": [{"item": svc, "qty": "1", "price_list_rate": "100"}],
                                     "fin_payment_schedule": [{"due_date": today.to_string(), "payment_amount": "40"}, {"due_date": due2.to_string(), "payment_amount": "60"}]}))
        .await;
    let inv11 = uid(&inv);
    let rows =
        t.sql::<(i32, Decimal, chrono::NaiveDate)>("select installment, amount, due_on from e_collection where invoice = $1 order by installment", inv11).await;
    assert_eq!(rows, vec![(1, n("40"), today), (2, n("60"), due2)]);
    s.upkeep().await;
    s.events().await;
    assert_eq!(s.outstanding(inv11).await, n("60"), "only the first installment's day has come");

    // ── a_cancelled_invoice_stops_its_collection ──
    let c12 = s.customer(true).await;
    let inv = t
        .post(
            "SalesInvoice",
            json!({"company": t.company, "customer": c12, "fin_autopay": true, "items": [{"item": svc, "qty": "1", "price_list_rate": "100"}]}),
        )
        .await;
    let col12 = s.collection(uid(&inv)).await.unwrap();
    t.k.cancel(&admin, "SalesInvoice", uid(&inv), None).await.expect("cancelled");
    s.upkeep().await;
    assert_eq!((s.state(col12).await, s.intents(uid(&inv)).await), ("Stopped".to_string(), 0));

    // ── lost_events_are_repaired_from_the_intent (guard: the read before acting) ──
    let c13 = s.customer(true).await;
    let (_, inv13) = s.subscription(&c13, true).await;
    let col13 = s.collection(inv13).await.unwrap();
    s.upkeep().await;
    s.sql("delete from outbox where record_id = (select payment_intent from e_collection where id = $1)", col13).await;
    s.sql("update e_collection__tries set tried_on = current_date - 3 where parent_id = $1", col13).await;
    s.new_day().await;
    s.upkeep().await;
    assert_eq!(s.state(col13).await, "Paid", "read from the payment, not the lost event");

    // ── a_person_without_write_cannot_retry_or_stop ──
    let user = t.k.create_user(&admin, "viewer@pay.test", "Viewer", Some("Correct-Horse-9"), &["Stock User".into()], false).await.expect("user");
    let viewer = t.k.load_ctx(admin.tenant, user, None, "it".into()).await.unwrap();
    for (name, p) in [("retry", json!({})), ("stop", json!({"reason": "no"}))] {
        let tried = t.k.run_action(&viewer, "Collection", col9, name, p).await;
        assert!(matches!(tried, Err(Error::Forbidden(_)) | Err(Error::NotFound(_))), "{name}: {tried:?}");
    }

    // ── no_grant_fails_the_try_with_payments_words ──
    GRANT.store(false, Ordering::SeqCst);
    let c14 = s.customer(true).await;
    let (_, inv14) = s.subscription(&c14, true).await;
    let col14 = s.collection(inv14).await.unwrap();
    s.upkeep().await;
    let d = s.get(col14).await;
    assert_eq!(d["state"], json!("Failed"));
    assert!(d["last_reason"].as_str().unwrap_or_default().contains("holds no grant to charge saved methods"), "{d:?}");
    assert_ne!(d["next_attempt_on"], json!(today.to_string()), "not tried again the same day");
    GRANT.store(true, Ordering::SeqCst);

    // ── a_renewal_on_a_manual_capture_account_is_taken_at_once ──
    s.sql("update e_payment_account set capture = 'Manual' where id = $1", s.account.parse().unwrap()).await;
    let c15 = s.customer(true).await;
    let (_, inv15) = s.subscription(&c15, true).await;
    s.upkeep().await;
    s.events().await;
    assert_eq!(s.state(s.collection(inv15).await.unwrap()).await, "Paid", "a charge is captured at once whatever the account says");

    // ── the_notice_before_a_charge_is_sent_once (days 3; two upkeeps; one message) ──
    t.k.update(&admin, "Company", t.company.parse().unwrap(), obj(json!({"fin_charge_notice_days": 3})), None).await.expect("notice days");
    let c16 = s.customer(true).await;
    let inv = t
        .post(
            "SalesInvoice",
            json!({"company": t.company, "customer": c16, "fin_autopay": true, "due_date": (today + Duration::days(2)).to_string(),
                                     "items": [{"item": svc, "qty": "1", "price_list_rate": "100"}]}),
        )
        .await;
    let col16 = s.collection(uid(&inv)).await.unwrap();
    s.new_day().await;
    s.upkeep().await;
    s.new_day().await;
    s.upkeep().await;
    assert_eq!(s.sent("finance_payments.charge_ahead", col16).await, 1);
    assert_eq!(s.state(col16).await, "Scheduled", "not taken before its day");

    // ── a_reversed_capture_is_a_failed_try (review 15): a Paid collection whose payment is taken back is owed again ──
    let intent1: Uuid = s.get(col1).await["payment_intent"].as_str().unwrap().parse().unwrap();
    s.sql("update e_payment_intent set status = 'Processing' where id = $1", intent1).await;
    let mut tx = t.k.db.tenant_tx(admin.tenant).await.unwrap();
    ferrum_kernel::outbox::enqueue(&mut tx, admin.tenant, "payments.intent_capture_reversed", Some("PaymentIntent"), Some(intent1), json!({"intent": intent1}))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    s.events().await;
    let d = s.get(col1).await;
    assert_eq!((d["state"].clone(), d["last_reason"].clone()), (json!("Failed"), json!("the payment was taken back")), "{d:?}");
    assert_ne!(d["next_attempt_on"], Value::Null, "the retry schedule applies");
}
