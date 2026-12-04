//! Automatic Payments (the `finance_payments` connector package, with Payments; S3-5, design/S3-subscriptions.md 2.2.5,
//! 2.6, F3-F7, as amended by design/S1-payments.md 2.17.1): a subscription's renewal invoice, or an invoice marked to be
//! taken from the customer's saved method, gets one Collection per installment in its own submission's transaction (the
//! unique `(invoice, installment)` refuses a second); on its day the upkeep takes it from the customer's default saved
//! method (`payments.payment_method.list`, then `.charge`, key `collect:{collection}:{attempt}`); a refusal is retried
//! on the company's days and given up cleanly (the subscription cancelled with today as its last day).
//!
//! Payments' events are hints: each is claimed once (`outbox::first_time`), then the payment is READ and the collection
//! follows what it says now; a daily repair reads the payments still under way, so a lost event changes nothing.
//! Amounts are never more than what the invoice still owes, read under the invoice's row lock.

use crate::common::{claim_daily, notify_user, opt_date};
use async_trait::async_trait;
use chrono::{Duration, NaiveDate};
use ferrum_domain::util::{d, elevated, get, id, money, rows, s, sys};
use ferrum_kernel::capability::Invocation;
use ferrum_kernel::outbox::{self, Event};
use ferrum_kernel::{Ctx, Doc, DocHook, Error, EventSink, HookCtx, Kernel, Result, Tx};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) const PACKAGE: &str = "finance_payments";
/// Payments' operations Automatic Payments uses (Y10, Y11, Y9, Y4, Y2, Y7): each declared in its package.
pub(crate) const LIST: &str = "payments.payment_method.list";
pub(crate) const CHARGE: &str = "payments.payment_method.charge";
pub(crate) const SET_UP: &str = "payments.payment_method.create";
pub(crate) const VOID: &str = "payments.payment_intent.void";
pub(crate) const READ: &str = "payments.payment_intent.read";
pub(crate) const ACCOUNT: &str = "payments.payment_account.read";
/// Who claims Payments' events here.
const CONSUMER: &str = "finance.collections";
/// States a try may start from.
const TRIABLE: [&str; 3] = ["Scheduled", "Failed", "Action Required"];
/// A person's tries of one collection in a day.
const PERSON_TRIES: i64 = 3;

pub(crate) fn installed(ctx: &Ctx) -> bool {
    ctx.schema.packages.iter().any(|p| p == PACKAGE)
}

/// Payments' operation `capability` on `input`, as Finance, in `tx`, once per `key` (a query takes none).
pub(crate) async fn call(k: &Kernel, ctx: &Ctx, tx: &mut Tx, capability: &str, input: Value, key: Option<String>) -> Result<Value> {
    let mut inv = Invocation::new(capability, input);
    if let Some(key) = key {
        inv = inv.key(key);
    }
    Ok(k.call_tx(&crate::keys::handle(k)?, ctx, tx, &inv).await?.result)
}

/// The rows a list answered (a list, or `{rows: [...]}`).
pub(crate) fn listed(v: &Value) -> Vec<Value> {
    v.as_array().or_else(|| v.get("rows").and_then(Value::as_array)).cloned().unwrap_or_default()
}

/// A payment as a collection reads it (Y2's mapping).
#[derive(Debug, Clone, PartialEq)]
enum Seen {
    Sent,
    Succeeded,
    Failed(String),
    RequiresAction(Option<String>),
    Cancelled,
}

fn seen(p: &Value) -> Seen {
    let flag = |f: &str| p.get(f).and_then(Value::as_bool).unwrap_or(false);
    match p.get("status").and_then(Value::as_str).unwrap_or_default() {
        "Awaiting Payer" if flag("needs_payer") => Seen::RequiresAction(p.get("pay_url").and_then(Value::as_str).map(str::to_string)),
        "Captured" if !flag("late") => Seen::Succeeded,
        "Failed" => Seen::Failed(p.get("failure_reason").and_then(Value::as_str).unwrap_or("the payment failed").to_string()),
        "Voided" | "Expired" => Seen::Cancelled,
        _ => Seen::Sent,
    }
}

/// The payment `intent` read now.
async fn read(k: &Kernel, ctx: &Ctx, tx: &mut Tx, intent: Uuid) -> Result<Seen> {
    Ok(seen(&call(k, ctx, tx, READ, json!({"id": intent.to_string()}), None).await?))
}

/// The company's retry days: rising whole numbers 1 to 60, at most ten; anything else is 3 5 7.
pub(crate) fn retry_days(raw: Option<&str>) -> Vec<i64> {
    let days: Option<Vec<i64>> =
        raw.map(|r| r.split(|c: char| c == ',' || c.is_whitespace()).filter(|x| !x.is_empty()).map(|x| x.parse().ok()).collect()).unwrap_or(None);
    match days {
        Some(d) if !d.is_empty() && d.len() <= 10 && d.iter().all(|x| (1..=60).contains(x)) && d.windows(2).all(|w| w[0] < w[1]) => d,
        _ => vec![3, 5, 7],
    }
}

/// A collection's tries as the kernel takes them back (no engine keys).
fn tries_of(c: &Doc) -> Vec<Doc> {
    rows(c, "tries")
        .into_iter()
        .map(|r| {
            let mut t = Doc::new();
            for f in ["attempt", "tried_on", "by", "payment_intent", "amount", "outcome", "reason"] {
                if let Some(v) = r.get(f).filter(|v| !v.is_null()) {
                    t.insert(f.into(), v.clone());
                }
            }
            t
        })
        .collect()
}

/// Writes a collection's own fields and, when given, its tries, as the engine.
async fn save(k: &Kernel, ctx: &Ctx, tx: &mut Tx, cid: Uuid, values: Value, tries: Option<Vec<Doc>>) -> Result<()> {
    if let Some(t) = tries {
        k.set_child_rows_tx(&sys(ctx), tx, "Collection", "tries", cid, t).await?;
    }
    k.set_values_tx(&sys(ctx), tx, "Collection", cid, values.as_object().cloned().unwrap_or_default()).await
}

/// What the invoice (or its installment) still owes, read under the invoice's row lock.
async fn owed(ctx: &Ctx, tx: &mut Tx, inv: &Doc, installment: i64) -> Result<Decimal> {
    let outstanding = d(inv, "outstanding_amount");
    if installment == 0 {
        return Ok(outstanding);
    }
    let iid = id(inv, "id").unwrap_or_default();
    let schedules = crate::terms::schedules(tx, ctx.tenant, "e_sales_invoice", &[iid]).await?;
    let due = opt_date(inv, "due_date").or_else(|| opt_date(inv, "posting_date")).unwrap_or_else(|| ctx.today());
    let open = crate::terms::open_installments(schedules.get(&iid), d(inv, "grand_total"), outstanding, due);
    Ok(open.get((installment - 1).max(0) as usize).map_or(Decimal::ZERO, |x| x.1))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum By {
    Schedule,
    Person,
}

impl By {
    fn word(self) -> &'static str {
        if self == By::Schedule { "Schedule" } else { "Person" }
    }
}

/// One try of a collection (upkeep, Try Now, Pay Now), under the collection's row lock and then the invoice's. Answers
/// the collection's state and payment after it. A refusal of the charge is a failed try with Payments' words, never
/// retried the same day.
pub(crate) async fn attempt(k: &Kernel, ctx: &Ctx, tx: &mut Tx, cid: Uuid, by: By) -> Result<Value> {
    let engine = sys(ctx);
    let c = k.get_tx(&engine, tx, "Collection", cid, true).await?;
    let state = s(&c, "state").unwrap_or("Scheduled").to_string();
    let today = ctx.today();
    let answer = |state: &str, intent: Option<Uuid>| json!({"collection": cid, "state": state, "payment_intent": intent});
    if !TRIABLE.contains(&state.as_str()) || (by == By::Schedule && opt_date(&c, "next_attempt_on").is_some_and(|n| n > today)) {
        return Ok(answer(&state, id(&c, "payment_intent")));
    }
    let mut tries = tries_of(&c);
    if by == By::Person {
        let mine = tries.iter().filter(|t| s(t, "by") == Some("Person") && opt_date(t, "tried_on") == Some(today)).count() as i64;
        if mine >= PERSON_TRIES {
            return Err(Error::invalid("tried three times today: try again tomorrow or update your payment method"));
        }
    }
    let invoice = id(&c, "invoice").ok_or_else(|| Error::internal("a collection without its invoice"))?;
    let inv = k.get_tx(&engine, tx, "SalesInvoice", invoice, true).await?;
    if inv.get("docstatus").and_then(Value::as_i64) != Some(1) {
        save(k, ctx, tx, cid, json!({"state": "Stopped", "last_reason": "the invoice was cancelled", "next_attempt_on": null}), None).await?;
        return Ok(answer("Stopped", id(&c, "payment_intent")));
    }
    let installment = c.get("installment").and_then(Value::as_i64).unwrap_or(0);
    let amount = d(&c, "amount").min(owed(ctx, tx, &inv, installment).await?);
    if amount <= Decimal::ZERO {
        save(k, ctx, tx, cid, json!({"state": "Paid", "last_reason": "paid another way", "next_attempt_on": null}), None).await?;
        refresh_subscription(k, ctx, tx, &c).await?;
        return Ok(answer("Paid", id(&c, "payment_intent")));
    }
    let attempts = c.get("attempts").and_then(Value::as_i64).unwrap_or(0);
    // A payment waiting for the customer is ended before a new one: void it, and wait for it to end.
    if state == "Action Required"
        && let Some(old) = id(&c, "payment_intent")
    {
        match read(k, ctx, tx, old).await? {
            Seen::Succeeded => {
                save(k, ctx, tx, cid, json!({"state": "Paid", "next_attempt_on": null}), None).await?;
                refresh_subscription(k, ctx, tx, &c).await?;
                return Ok(answer("Paid", Some(old)));
            }
            Seen::Sent | Seen::RequiresAction(_) => {
                if let Err(e) =
                    call(k, ctx, tx, VOID, json!({"id": old.to_string(), "params": {"reason": "a new try"}}), Some(format!("collect-cancel:{cid}:{attempts}")))
                        .await
                {
                    tracing::info!(collection = %cid, "the old payment was not voided: {e}");
                }
                save(k, ctx, tx, cid, json!({"last_reason": "waiting for the earlier payment to end"}), None).await?;
                return Ok(answer("Action Required", Some(old)));
            }
            Seen::Failed(_) | Seen::Cancelled => {}
        }
    }
    let n = attempts + 1;
    let mut try_row = |intent: Option<Uuid>, outcome: &str, reason: Option<String>| {
        tries.push(
            json!({"attempt": n, "tried_on": today.to_string(), "by": by.word(), "payment_intent": intent.map(|i| i.to_string()), "amount": money(amount),
                   "outcome": outcome, "reason": reason})
            .as_object()
            .cloned()
            .unwrap_or_default(),
        );
    };
    let customer = id(&inv, "customer").ok_or_else(|| Error::internal("an invoice without its customer"))?;
    let filters = json!([
        ["customer", "=", customer.to_string()],
        ["company", "=", s(&inv, "company")],
        ["currency", "=", s(&inv, "currency")],
        ["is_default", "=", true],
        ["status", "=", "Active"]
    ]);
    let method = listed(&call(k, ctx, tx, LIST, json!({"filters": filters, "limit": 1}), None).await?)
        .first()
        .and_then(|m| m.get("id").and_then(Value::as_str))
        .map(str::to_string);
    let refused = match method {
        None => Err("no saved payment method".to_string()),
        Some(m) => {
            let params = json!({"amount": money(amount), "description": s(&inv, "number").unwrap_or("invoice"), "invoice": invoice.to_string(),
                                "source_entity": "SalesInvoice", "source_id": invoice.to_string(), "purpose": format!("installment:{installment}")});
            match call(k, ctx, tx, CHARGE, json!({"id": m, "params": params}), Some(format!("collect:{cid}:{n}"))).await {
                Ok(r) => Ok(r
                    .get("intent")
                    .and_then(Value::as_str)
                    .and_then(|i| i.parse::<Uuid>().ok())
                    .ok_or_else(|| Error::internal("Payments answered without its intent"))?),
                Err(Error::Unavailable(m)) => return Err(Error::Unavailable(m)),
                Err(e) => Err(refusal(&e)),
            }
        }
    };
    match refused {
        Ok(intent) => {
            try_row(Some(intent), "Sent", None);
            save(k, ctx, tx, cid, json!({"attempts": n, "state": "Charging", "payment_intent": intent.to_string(), "last_reason": null}), Some(tries)).await?;
            Ok(answer("Charging", Some(intent)))
        }
        Err(reason) => {
            try_row(None, "Failed", Some(reason.clone()));
            save(k, ctx, tx, cid, json!({"attempts": n, "state": "Failed", "last_reason": reason}), Some(tries)).await?;
            if by == By::Schedule {
                let fresh = k.get_tx(&engine, tx, "Collection", cid, false).await?;
                fail(k, ctx, tx, &fresh, None).await?;
            } else {
                // A person's try never moves the schedule; nothing again today.
                let next = opt_date(&c, "next_attempt_on").unwrap_or(today).max(today + Duration::days(1));
                save(k, ctx, tx, cid, json!({"next_attempt_on": next.to_string()}), None).await?;
            }
            let after = k.get_tx(&engine, tx, "Collection", cid, false).await?;
            Ok(answer(s(&after, "state").unwrap_or("Failed"), None))
        }
    }
}

/// Payments' words for a refused call.
fn refusal(e: &Error) -> String {
    match e {
        Error::Invalid(m) | Error::Forbidden(m) | Error::Conflict(m) => m.clone(),
        other => other.to_string(),
    }
}

/// A scheduled try was refused (or waits for the customer, `confirm` their link): the next one on the company's days
/// after the first refusal, never before tomorrow; after the last, the collection gives up. The customer is told.
async fn fail(k: &Kernel, ctx: &Ctx, tx: &mut Tx, c: &Doc, confirm: Option<String>) -> Result<()> {
    let cid = id(c, "id").ok_or_else(|| Error::internal("no id"))?;
    let today = ctx.today();
    let company = get(k, ctx, tx, "Company", id(c, "company").unwrap_or_default()).await?;
    let days = retry_days(s(&company, "fpay_retry_days"));
    let failures = c.get("scheduled_failures").and_then(Value::as_i64).unwrap_or(0) + 1;
    let first = opt_date(c, "first_failed_on").unwrap_or(today);
    if failures as usize > days.len() {
        save(k, ctx, tx, cid, json!({"scheduled_failures": failures, "first_failed_on": first.to_string()}), None).await?;
        return give_up(k, ctx, tx, cid).await;
    }
    let next = (first + Duration::days(days[failures as usize - 1])).max(today + Duration::days(1));
    let state = if confirm.is_some() { "Action Required" } else { "Failed" };
    save(
        k,
        ctx,
        tx,
        cid,
        json!({"state": state, "scheduled_failures": failures, "first_failed_on": first.to_string(), "next_attempt_on": next.to_string()}),
        None,
    )
    .await?;
    let link = portal_link(k, ctx).await;
    let inv = get(k, ctx, tx, "SalesInvoice", id(c, "invoice").unwrap_or_default()).await?;
    let mut values = serde_json::Map::new();
    values.insert("amount".into(), json!(shown_amount(c)));
    values.insert("invoice".into(), json!(s(&inv, "number")));
    values.insert("next_try".into(), json!(next.to_string()));
    match confirm {
        Some(url) => {
            values.insert("confirm_link".into(), json!(url));
            tell(k, ctx, tx, c, "finance_payments.payment_needs_you", values).await
        }
        None => {
            values.insert("reason".into(), json!(s(c, "last_reason")));
            values.insert("link".into(), json!(link));
            tell(k, ctx, tx, c, "finance_payments.payment_failed", values).await
        }
    }
}

fn shown_amount(c: &Doc) -> String {
    money(d(c, "amount")).as_str().map(str::to_string).unwrap_or_default()
}

async fn portal_link(k: &Kernel, ctx: &Ctx) -> Option<String> {
    k.person_link(ctx.tenant, ferrum_kernel::notify::Audience::Outside, "/portal/subscriptions/").await
}

/// A message about collection `c` to its subscription's billing address, else its customer's.
async fn tell(k: &Kernel, ctx: &Ctx, tx: &mut Tx, c: &Doc, template: &str, values: serde_json::Map<String, Value>) -> Result<()> {
    let mut email = None;
    if let Some(sub) = id(c, "subscription") {
        email = s(&get(k, ctx, tx, "Subscription", sub).await?, "billing_email").map(str::to_string);
    }
    if email.is_none()
        && let Some(cust) = id(c, "customer")
    {
        email = s(&get(k, ctx, tx, "Customer", cust).await?, "email").map(str::to_string);
    }
    let Some(email) = email else { return Ok(()) };
    let m = ferrum_kernel::messages::Message {
        template: template.into(),
        entity: Some("Collection".into()),
        record: id(c, "id"),
        to: vec![ferrum_kernel::messages::Recipient { email: Some(email), ..Default::default() }],
        values,
        ..Default::default()
    };
    ferrum_kernel::messages::send(k, tx, &sys(ctx), &m).await.map(|_| ())
}

/// After the last scheduled try: a payment waiting for the customer is voided first (and waited for); the collection
/// gives up, its subscription is cancelled with today as its last day, and the customer is told; an installment
/// without a subscription leaves the invoice open and tells its creator.
async fn give_up(k: &Kernel, ctx: &Ctx, tx: &mut Tx, cid: Uuid) -> Result<()> {
    let engine = sys(ctx);
    let c = k.get_tx(&engine, tx, "Collection", cid, false).await?;
    if let Some(old) = id(&c, "payment_intent").filter(|_| s(&c, "state") == Some("Action Required")) {
        match read(k, ctx, tx, old).await? {
            Seen::Succeeded => return save(k, ctx, tx, cid, json!({"state": "Paid", "next_attempt_on": null}), None).await,
            Seen::Sent | Seen::RequiresAction(_) => {
                let n = c.get("attempts").and_then(Value::as_i64).unwrap_or(0);
                if let Err(e) =
                    call(k, ctx, tx, VOID, json!({"id": old.to_string(), "params": {"reason": "tries ended"}}), Some(format!("collect-cancel:{cid}:{n}"))).await
                {
                    tracing::info!(collection = %cid, "the old payment was not voided: {e}");
                }
                // Never assumed: the give-up waits for the void to end (its event or the daily read).
                return save(k, ctx, tx, cid, json!({"next_attempt_on": (ctx.today() + Duration::days(1)).to_string()}), None).await;
            }
            Seen::Failed(_) | Seen::Cancelled => {}
        }
    }
    let tries = c.get("attempts").and_then(Value::as_i64).unwrap_or(0);
    save(k, ctx, tx, cid, json!({"state": "Gave Up", "next_attempt_on": null}), None).await?;
    let inv = get(k, ctx, tx, "SalesInvoice", id(&c, "invoice").unwrap_or_default()).await?;
    let mut values = serde_json::Map::new();
    values.insert("amount".into(), json!(shown_amount(&c)));
    values.insert("invoice".into(), json!(s(&inv, "number")));
    values.insert("tries".into(), json!(tries));
    match id(&c, "subscription") {
        Some(sub) => {
            let sd = get(k, ctx, tx, "Subscription", sub).await?;
            if !matches!(s(&sd, "status"), Some("Cancelled" | "Completed")) && opt_date(&sd, "cancellation_date").is_none() {
                k.run_action_tx(
                    &elevated(ctx),
                    tx,
                    "Subscription",
                    sub,
                    "cancel_subscription",
                    &json!({"date": ctx.today().to_string(), "reason": format!("Unpaid after {tries} tries")}),
                )
                .await?;
            }
            values.insert("subscription".into(), json!(s(&sd, "number")));
            values.insert("ended_on".into(), json!(ctx.today().to_string()));
        }
        None => {
            let body = format!(
                "Taking {} for {} from the customer's saved method ended after {tries} tries: the invoice is still open.",
                shown_amount(&c),
                s(&inv, "number").unwrap_or_default()
            );
            notify_user(tx, ctx.tenant, None, id(&inv, "created_by"), "Automatic payment ended", &body, "SalesInvoice", id(&inv, "id")).await?;
        }
    }
    tell(k, ctx, tx, &c, "finance_payments.payment_stopped", values).await
}

async fn refresh_subscription(k: &Kernel, ctx: &Ctx, tx: &mut Tx, c: &Doc) -> Result<()> {
    if let Some(sub) = id(c, "subscription") {
        crate::subscription::refresh(k, ctx, tx, sub).await?;
    }
    Ok(())
}

/// Collection `cid` follows payment `intent` as read now (an event's, or the daily repair's), under its row lock.
async fn follow(k: &Kernel, ctx: &Ctx, tx: &mut Tx, cid: Uuid, intent: Uuid) -> Result<()> {
    let engine = sys(ctx);
    let c = k.get_tx(&engine, tx, "Collection", cid, true).await?;
    let now = read(k, ctx, tx, intent).await?;
    let mut tries = tries_of(&c);
    let Some(t) = tries.iter_mut().find(|t| id(t, "payment_intent") == Some(intent)) else { return Ok(()) };
    let by = if s(t, "by") == Some("Person") { By::Person } else { By::Schedule };
    let latest = id(&c, "payment_intent") == Some(intent);
    let state = s(&c, "state").unwrap_or_default().to_string();
    match now {
        Seen::Succeeded => {
            t.insert("outcome".into(), json!("Paid"));
            let values = if latest && state != "Paid" { json!({"state": "Paid", "next_attempt_on": null, "last_reason": null}) } else { json!({}) };
            save(k, ctx, tx, cid, values, Some(tries)).await?;
            refresh_subscription(k, ctx, tx, &c).await
        }
        Seen::Sent => {
            t.insert("outcome".into(), json!("Sent"));
            if latest && state == "Paid" {
                // Taken back (a capture reversed): the invoice is owed again, a failed try; the retry schedule applies
                // (a new try waits for this payment to end first).
                t.insert("reason".into(), json!("the payment was taken back"));
                save(k, ctx, tx, cid, json!({"state": "Failed", "last_reason": "the payment was taken back"}), Some(tries)).await?;
                return after_refusal(k, ctx, tx, cid, by, None).await;
            }
            save(k, ctx, tx, cid, json!({}), Some(tries)).await
        }
        Seen::Cancelled => {
            t.insert("outcome".into(), json!("Cancelled"));
            if latest && state == "Action Required" {
                // The void ended: a new try may be made.
                let next = opt_date(&c, "next_attempt_on").unwrap_or(ctx.today()).max(ctx.today());
                return save(k, ctx, tx, cid, json!({"next_attempt_on": next.to_string()}), Some(tries)).await;
            }
            if latest && state == "Charging" {
                t.insert("reason".into(), json!("the payment ended"));
                save(k, ctx, tx, cid, json!({"state": "Failed", "last_reason": "the payment ended"}), Some(tries)).await?;
                return after_refusal(k, ctx, tx, cid, by, None).await;
            }
            save(k, ctx, tx, cid, json!({}), Some(tries)).await
        }
        Seen::Failed(reason) => {
            t.insert("outcome".into(), json!("Failed"));
            t.insert("reason".into(), json!(reason));
            if !latest || state != "Charging" {
                return save(k, ctx, tx, cid, json!({}), Some(tries)).await;
            }
            save(k, ctx, tx, cid, json!({"state": "Failed", "last_reason": reason}), Some(tries)).await?;
            after_refusal(k, ctx, tx, cid, by, None).await
        }
        Seen::RequiresAction(url) => {
            t.insert("outcome".into(), json!("Action Required"));
            if !latest || state != "Charging" {
                return save(k, ctx, tx, cid, json!({}), Some(tries)).await;
            }
            save(k, ctx, tx, cid, json!({"state": "Action Required", "last_reason": "the customer's bank asks them to confirm"}), Some(tries)).await?;
            after_refusal(k, ctx, tx, cid, by, Some(url.unwrap_or_default())).await
        }
    }
}

/// A person's refused try keeps the schedule (tomorrow at the earliest); a scheduled one counts toward giving up.
async fn after_refusal(k: &Kernel, ctx: &Ctx, tx: &mut Tx, cid: Uuid, by: By, confirm: Option<String>) -> Result<()> {
    let c = k.get_tx(&sys(ctx), tx, "Collection", cid, false).await?;
    if by == By::Person {
        let next = opt_date(&c, "next_attempt_on").unwrap_or(ctx.today()).max(ctx.today() + Duration::days(1));
        return save(k, ctx, tx, cid, json!({"next_attempt_on": next.to_string()}), None).await;
    }
    fail(k, ctx, tx, &c, confirm).await
}

/// The collection that made payment `intent` (its latest, or an older try's).
async fn collection_of(tx: &mut Tx, tenant: Uuid, intent: Uuid) -> Result<Option<Uuid>> {
    let latest: Option<Uuid> = sqlx::query_scalar("select id from e_collection where tenant_id = $1 and payment_intent = $2")
        .bind(tenant)
        .bind(intent)
        .fetch_optional(&mut **tx)
        .await?;
    if latest.is_some() {
        return Ok(latest);
    }
    Ok(sqlx::query_scalar("select parent_id from e_collection__tries where tenant_id = $1 and payment_intent = $2 limit 1")
        .bind(tenant)
        .bind(intent)
        .fetch_optional(&mut **tx)
        .await?)
}

/// Payments' events about the payments Finance asked for, and saved methods: hints, each claimed once.
pub struct Outcomes;

#[async_trait]
impl EventSink for Outcomes {
    async fn on_event(&self, k: &Kernel, ev: &Event) -> Result<()> {
        let topic = ev.topic.strip_prefix("payments.").unwrap_or_default();
        if !matches!(topic, "intent_captured" | "intent_failed" | "intent_requires_action" | "intent_voided" | "intent_capture_reversed" | "method_saved") {
            return Ok(());
        }
        let schema = k.registry.schema(ev.tenant_id).await?;
        if !schema.packages.iter().any(|p| p == PACKAGE) {
            return Ok(());
        }
        let ctx = Ctx::system(ev.tenant_id, schema);
        ferrum_kernel::with_retry(|| async {
            let mut tx = k.db.tenant_tx(ev.tenant_id).await?;
            if outbox::first_time(&mut tx, ev.tenant_id, CONSUMER, ev.id).await? {
                if topic == "method_saved" {
                    method_saved(k, &mut tx, &ctx, &ev.payload).await?;
                } else if let Some(intent) = ev.payload.get("intent").and_then(Value::as_str).and_then(|i| i.parse::<Uuid>().ok())
                    && let Some(cid) = collection_of(&mut tx, ev.tenant_id, intent).await?
                {
                    follow(k, &ctx, &mut tx, cid, intent).await?;
                }
            }
            tx.commit().await?;
            Ok(())
        })
        .await
    }
}

/// A new default method (F7): the customer's refused or waiting collections are tried at the next upkeep.
/// The event is a hint: the method is read back from Payments, and only an active default method counts, for its own
/// customer.
async fn method_saved(k: &Kernel, tx: &mut Tx, ctx: &Ctx, payload: &Value) -> Result<()> {
    let Some(method) = payload.get("method").and_then(Value::as_str) else { return Ok(()) };
    let filters = json!([["id", "=", method], ["status", "=", "Active"], ["is_default", "=", true]]);
    let found = listed(&call(k, ctx, tx, LIST, json!({"filters": filters, "limit": 1}), None).await?);
    let Some(customer) = found.first().and_then(|m| m.get("customer")).and_then(Value::as_str).and_then(|c| c.parse::<Uuid>().ok()) else {
        return Ok(());
    };
    let waiting: Vec<Uuid> =
        sqlx::query_scalar("select id from e_collection where tenant_id = $1 and customer = $2 and state in ('Failed', 'Action Required')")
            .bind(ctx.tenant)
            .bind(customer)
            .fetch_all(&mut **tx)
            .await?;
    for cid in waiting {
        k.get_tx(&sys(ctx), tx, "Collection", cid, true).await?;
        save(k, ctx, tx, cid, json!({"next_attempt_on": ctx.today().to_string()}), None).await?;
    }
    Ok(())
}

/// Collections for a submitted invoice (F3), in its submission's transaction: one per installment of its payment
/// schedule, or one for the whole invoice, where the invoice or its subscription pays automatically.
pub struct InvoiceCollections;

#[async_trait]
impl DocHook for InvoiceCollections {
    async fn on_submit(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        if ferrum_domain::util::b(doc, "is_return") || d(doc, "outstanding_amount") <= Decimal::ZERO {
            return Ok(());
        }
        let sub = id(doc, "fin_subscription");
        let mut autopay = ferrum_domain::util::b(doc, "fin_autopay");
        if !autopay && let Some(sub) = sub {
            autopay = ferrum_domain::util::b(&get(hc.kernel, hc.ctx, hc.tx, "Subscription", sub).await?, "autopay");
        }
        if !autopay {
            return Ok(());
        }
        let iid = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
        let schedules = crate::terms::schedules(hc.tx, hc.ctx.tenant, "e_sales_invoice", &[iid]).await?;
        let due = opt_date(doc, "due_date").or_else(|| opt_date(doc, "posting_date")).unwrap_or_else(|| hc.ctx.today());
        let parts: Vec<(i64, NaiveDate, Decimal)> = match schedules.get(&iid) {
            Some(rows) if rows.len() > 1 && rows.iter().map(|r| r.amount).sum::<Decimal>() == d(doc, "grand_total") => {
                rows.iter().enumerate().map(|(i, r)| (i as i64 + 1, r.due, r.amount)).collect()
            }
            _ => vec![(0, due, d(doc, "outstanding_amount"))],
        };
        for (installment, due_on, amount) in parts {
            let v = json!({"company": s(doc, "company"), "customer": s(doc, "customer"), "invoice": iid.to_string(), "installment": installment,
                           "subscription": sub.map(|x| x.to_string()), "currency": s(doc, "currency"), "amount": money(amount), "due_on": due_on.to_string(),
                           "next_attempt_on": due_on.to_string(), "state": "Scheduled"});
            hc.kernel.insert_tx(&sys(hc.ctx), hc.tx, "Collection", v.as_object().cloned().unwrap_or_default()).await?;
        }
        Ok(())
    }
}

/// A collection's own actions: Try Now (a person's try) and Stop Collecting.
pub struct CollectionHook;

#[async_trait]
impl DocHook for CollectionHook {
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        let cid = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
        match name {
            "retry" => attempt(hc.kernel, hc.ctx, hc.tx, cid, By::Person).await.map(Some),
            "stop" => {
                let reason = params
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                    .ok_or_else(|| Error::field("reason", "is required"))?;
                let c = hc.kernel.get_tx(&sys(hc.ctx), hc.tx, "Collection", cid, true).await?;
                if !TRIABLE.contains(&s(&c, "state").unwrap_or_default()) {
                    return Err(Error::invalid("only a collection still to be taken can be stopped"));
                }
                save(hc.kernel, hc.ctx, hc.tx, cid, json!({"state": "Stopped", "last_reason": reason, "next_attempt_on": null}), None).await?;
                Ok(Some(json!({"state": "Stopped"})))
            }
            _ => Ok(None),
        }
    }
}

/// `finance_payments.subscription.pay_now`: what the subscription's submitted invoices owe today, asked now from the
/// customer's saved method, oldest first; a collection being charged is left alone.
pub(crate) async fn pay_now(k: &Kernel, ctx: &Ctx, tx: &mut Tx, sub: Uuid) -> Result<Value> {
    let today = ctx.today();
    let invoices: Vec<Uuid> = sqlx::query_scalar(
        "select id from e_sales_invoice where tenant_id = $1 and (ext->>'fin_subscription') = $2 and ext ? 'fin_subscription' and docstatus = 1 \
         and not coalesce(is_return, false) and outstanding_amount > 0 order by posting_date, id",
    )
    .bind(ctx.tenant)
    .bind(sub.to_string())
    .fetch_all(&mut **tx)
    .await?;
    let mut out = Vec::new();
    for iid in invoices {
        let inv = k.get_tx(&sys(ctx), tx, "SalesInvoice", iid, false).await?;
        let schedules = crate::terms::schedules(tx, ctx.tenant, "e_sales_invoice", &[iid]).await?;
        let due = opt_date(&inv, "due_date").unwrap_or(today);
        let open = crate::terms::open_installments(schedules.get(&iid), d(&inv, "grand_total"), d(&inv, "outstanding_amount"), due);
        let whole = open.len() <= 1;
        for (i, (part, left)) in open.iter().enumerate() {
            if *left <= Decimal::ZERO || part.due > today {
                continue;
            }
            let installment = if whole { 0 } else { i as i64 + 1 };
            let found: Option<Uuid> = sqlx::query_scalar("select id from e_collection where tenant_id = $1 and invoice = $2 and installment = $3")
                .bind(ctx.tenant)
                .bind(iid)
                .bind(installment)
                .fetch_optional(&mut **tx)
                .await?;
            let cid = match found {
                Some(c) => c,
                None => {
                    let v = json!({"company": s(&inv, "company"), "customer": s(&inv, "customer"), "invoice": iid.to_string(), "installment": installment,
                                   "subscription": sub.to_string(), "currency": s(&inv, "currency"), "amount": money(*left), "due_on": today.to_string(),
                                   "next_attempt_on": today.to_string(), "state": "Scheduled"});
                    let made = k.insert_tx(&sys(ctx), tx, "Collection", v.as_object().cloned().unwrap_or_default()).await?;
                    id(&made, "id").ok_or_else(|| Error::internal("no id"))?
                }
            };
            let state: Option<String> =
                sqlx::query_scalar("select state from e_collection where tenant_id = $1 and id = $2").bind(ctx.tenant).bind(cid).fetch_one(&mut **tx).await?;
            if state.as_deref() == Some("Charging") {
                out.push(json!({"collection": cid, "state": "Charging"}));
                continue;
            }
            let r = attempt(k, ctx, tx, cid, By::Person).await?;
            out.push(json!({"collection": cid, "state": r["state"]}));
        }
    }
    Ok(json!({"collections": out}))
}

/// A subscription's Pay Now (registered where Automatic Payments is installed).
pub struct PayNow;

#[async_trait]
impl DocHook for PayNow {
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, _: &Value) -> Result<Option<Value>> {
        if name != "pay_now" {
            return Ok(None);
        }
        let sub = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
        pay_now(hc.kernel, hc.ctx, hc.tx, sub).await.map(Some)
    }
}

/// Upkeep where Automatic Payments is installed: every collection whose day has come is tried, each in its own
/// transaction; once a day the payments still under way since before yesterday are read (a lost event repaired) and
/// the customers told of a charge their company's notice days ahead, once per try.
pub async fn upkeep(k: &Kernel, ctx: &Ctx) -> Result<()> {
    if !installed(ctx) {
        return Ok(());
    }
    let today = ctx.today();
    let mut tx = k.db.tenant_tx(ctx.tenant).await?;
    let due: Vec<Uuid> = sqlx::query_scalar(
        "select id from e_collection where tenant_id = $1 and state in ('Scheduled', 'Failed', 'Action Required') and next_attempt_on <= $2 \
         order by next_attempt_on, id limit 50",
    )
    .bind(ctx.tenant)
    .bind(today)
    .fetch_all(&mut *tx)
    .await?;
    let daily = claim_daily(&mut tx, ctx.tenant, "collections", today).await?;
    tx.commit().await?;
    for cid in due {
        let mut tx = k.db.tenant_tx(ctx.tenant).await?;
        match attempt(k, ctx, &mut tx, cid, By::Schedule).await {
            Ok(_) => tx.commit().await?,
            Err(e) => {
                tx.rollback().await?;
                tracing::warn!(tenant = %ctx.tenant, collection = %cid, "collection try failed: {e}");
            }
        }
    }
    if !daily {
        return Ok(());
    }
    let mut tx = k.db.tenant_tx(ctx.tenant).await?;
    let waiting: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "select c.id, c.payment_intent from e_collection c where c.tenant_id = $1 and c.state in ('Charging', 'Action Required') and c.payment_intent is not null \
         and not exists (select 1 from e_collection__tries t where t.tenant_id = c.tenant_id and t.parent_id = c.id and t.payment_intent = c.payment_intent and t.tried_on >= $2)",
    )
    .bind(ctx.tenant)
    .bind(today - Duration::days(1))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    for (cid, intent) in waiting {
        let mut tx = k.db.tenant_tx(ctx.tenant).await?;
        match follow(k, ctx, &mut tx, cid, intent).await {
            Ok(()) => tx.commit().await?,
            Err(e) => {
                tx.rollback().await?;
                tracing::warn!(tenant = %ctx.tenant, collection = %cid, "collection repair failed: {e}");
            }
        }
    }
    notices(k, ctx).await
}

/// The notice before an automatic charge (DECISIONS, S3 Q7): `fin_charge_notice_days` before a try, once per try
/// (`notified_for`, set under the collection's row lock in the sending transaction).
async fn notices(k: &Kernel, ctx: &Ctx) -> Result<()> {
    let today = ctx.today();
    let mut tx = k.db.tenant_tx(ctx.tenant).await?;
    let ahead: Vec<Uuid> = sqlx::query_scalar(
        "select c.id from e_collection c join e_company co on co.tenant_id = c.tenant_id and co.id = c.company \
         where c.tenant_id = $1 and coalesce(co.fin_charge_notice_days, 0) > 0 and c.state in ('Scheduled', 'Failed') \
         and c.next_attempt_on > $2 and c.next_attempt_on - co.fin_charge_notice_days::int <= $2 and c.notified_for is distinct from c.next_attempt_on",
    )
    .bind(ctx.tenant)
    .bind(today)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    for cid in ahead {
        let mut tx = k.db.tenant_tx(ctx.tenant).await?;
        let run = async {
            let c = k.get_tx(&sys(ctx), &mut tx, "Collection", cid, true).await?;
            let Some(on) = opt_date(&c, "next_attempt_on") else { return Ok(()) };
            if opt_date(&c, "notified_for") == Some(on) {
                return Ok(());
            }
            let inv = get(k, ctx, &mut tx, "SalesInvoice", id(&c, "invoice").unwrap_or_default()).await?;
            let mut values = serde_json::Map::new();
            values.insert("amount".into(), json!(shown_amount(&c)));
            values.insert("invoice".into(), json!(s(&inv, "number")));
            values.insert("on".into(), json!(on.to_string()));
            values.insert("link".into(), json!(portal_link(k, ctx).await));
            tell(k, ctx, &mut tx, &c, "finance_payments.charge_ahead", values).await?;
            save(k, ctx, &mut tx, cid, json!({"notified_for": on.to_string()}), None).await
        }
        .await;
        match run {
            Ok(()) => tx.commit().await?,
            Err(e) => {
                tx.rollback().await?;
                tracing::warn!(tenant = %ctx.tenant, collection = %cid, "charge notice failed: {e}");
            }
        }
    }
    Ok(())
}
