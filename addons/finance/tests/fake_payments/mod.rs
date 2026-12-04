//! The stand-in for Payments (package.yaml beside this file): the operations and events Automatic Payments uses, as
//! final/INTERFACES-finops.md words them, with switches for the outcome of a charge and for Finance's grant.
#![allow(dead_code)]

use ferrum_domain::util::{d, elevated, id, s, sys};
use ferrum_kernel::{Doc, DocHook, Error, HookCtx, HookRegistry, Kernel, Result};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use uuid::Uuid;

pub const PACKAGE: &str = include_str!("package.yaml");
pub const ENTITIES: &str = include_str!("entities.yaml");

/// What the next charge does: "captured", "failed", "action" (the payer must confirm), "with_people" (under way for
/// two people to settle).
pub static OUTCOME: Mutex<&'static str> = Mutex::new("captured");
/// Whether Finance holds "Charge Saved Methods" on the account.
pub static GRANT: AtomicBool = AtomicBool::new(true);
/// Charges that ran (a repeat answered from a receipt does not run).
pub static CHARGES: AtomicUsize = AtomicUsize::new(0);

pub fn set(outcome: &'static str) {
    *OUTCOME.lock().unwrap() = outcome;
}

pub fn packages() -> Vec<ferrum_meta::Package> {
    ferrum_meta::catalog::load_embedded(&[("payments", "package.yaml", PACKAGE), ("payments", "entities/payments.yaml", ENTITIES)]).expect("the stand-in")
}

pub fn register(hooks: &mut HookRegistry) {
    hooks.app("payments", &[], |h| {
        h.register("PaymentMethod", std::sync::Arc::new(Methods)).register("PaymentIntent", std::sync::Arc::new(Intents));
    });
    hooks.own("payments", &["payments".to_string()]);
}

const LIVE: [&str; 4] = ["Open", "Awaiting Payer", "Processing", "Authorized"];

async fn event(hc: &mut HookCtx<'_>, name: &str, intent: Uuid, p: &Doc) -> Result<()> {
    let payload = json!({"intent": intent, "status": p.get("status"), "customer": p.get("customer"), "method": p.get("method"), "source_entity": p.get("source_entity"),
                         "source_id": p.get("source_id"), "purpose": p.get("purpose"), "amount": p.get("amount"), "pay_url": p.get("pay_url"),
                         "reason": p.get("failure_reason")});
    ferrum_kernel::outbox::enqueue(hc.tx, hc.ctx.tenant, &format!("payments.{name}"), Some("PaymentIntent"), Some(intent), payload).await
}

/// A payment the stand-in confirms as voided (Payments' provider answered), with its event.
pub async fn confirm_void(k: &Kernel, tenant: Uuid, intent: Uuid) {
    let mut tx = k.db.tenant_tx(tenant).await.unwrap();
    sqlx::query("update e_payment_intent set status = 'Voided', closing = null where id = $1").bind(intent).execute(&mut *tx).await.unwrap();
    ferrum_kernel::outbox::enqueue(
        &mut tx,
        tenant,
        "payments.intent_voided",
        Some("PaymentIntent"),
        Some(intent),
        json!({"intent": intent, "status": "Voided"}),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// A payment the stand-in settles later (Captured), with its event.
pub async fn capture_later(k: &Kernel, tenant: Uuid, intent: Uuid) {
    let mut tx = k.db.tenant_tx(tenant).await.unwrap();
    sqlx::query("update e_payment_intent set status = 'Captured', closing = null, with_people = false where id = $1")
        .bind(intent)
        .execute(&mut *tx)
        .await
        .unwrap();
    ferrum_kernel::outbox::enqueue(
        &mut tx,
        tenant,
        "payments.intent_captured",
        Some("PaymentIntent"),
        Some(intent),
        json!({"intent": intent, "status": "Captured"}),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

struct Methods;

#[async_trait::async_trait]
impl DocHook for Methods {
    async fn before_validate(&self, hc: &mut HookCtx<'_>, doc: &mut Doc) -> Result<()> {
        // Y9: a setup started by an app is Pending, one per account and customer.
        // A method a test seeds (a person's insert) or one already there is left as given; an app's create starts a setup.
        let there: bool = sqlx::query_scalar("select exists(select 1 from e_payment_method where tenant_id = $1 and id = $2)")
            .bind(hc.ctx.tenant)
            .bind(id(doc, "id"))
            .fetch_one(&mut **hc.tx)
            .await?;
        if hc.ctx.app.is_none() || there {
            return Ok(());
        }
        let open: Option<Uuid> =
            sqlx::query_scalar("select id from e_payment_method where tenant_id = $1 and account = $2 and customer = $3 and status = 'Pending'")
                .bind(hc.ctx.tenant)
                .bind(id(doc, "account"))
                .bind(id(doc, "customer"))
                .fetch_optional(&mut **hc.tx)
                .await?;
        if let Some(o) = open {
            return Err(Error::Conflict(format!("a setup for this customer is already open: {o}")));
        }
        let sets_up: bool = sqlx::query_scalar("select coalesce(sets_up, false) from e_payment_account where tenant_id = $1 and id = $2")
            .bind(hc.ctx.tenant)
            .bind(id(doc, "account"))
            .fetch_optional(&mut **hc.tx)
            .await?
            .unwrap_or(false);
        if !sets_up {
            return Err(Error::field("account", "this payment account cannot save a method without a payment"));
        }
        doc.insert("status".into(), json!("Pending"));
        doc.insert("setup_url".into(), json!(format!("https://pay.test/setup/{}", Uuid::now_v7())));
        doc.insert("setup_expires_at".into(), json!((chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339()));
        Ok(())
    }

    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        if name != "charge" {
            return Ok(None);
        }
        if !GRANT.load(Ordering::SeqCst) {
            return Err(Error::Forbidden("finance holds no grant to charge saved methods on this account".into()));
        }
        if s(doc, "status") == Some("Removing") {
            return Err(Error::invalid("remove is under way"));
        }
        if s(doc, "status") != Some("Active") {
            return Err(Error::invalid("this method is not active"));
        }
        let p = |k: &str| params.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let live: bool =
            sqlx::query_scalar("select exists(select 1 from e_payment_intent where tenant_id = $1 and source_id = $2 and purpose = $3 and status = any($4))")
                .bind(hc.ctx.tenant)
                .bind(p("source_id"))
                .bind(p("purpose"))
                .bind(LIVE.iter().map(|x| x.to_string()).collect::<Vec<_>>())
                .fetch_one(&mut **hc.tx)
                .await?;
        if live {
            return Err(Error::Conflict("a live payment of this record and purpose is there (payments_one_live)".into()));
        }
        CHARGES.fetch_add(1, Ordering::SeqCst);
        let outcome = *OUTCOME.lock().unwrap();
        let (status, needs, people, reason, topic) = match outcome {
            "failed" => ("Failed", false, false, Some("card declined"), Some("intent_failed")),
            "action" => ("Awaiting Payer", true, false, None, Some("intent_requires_action")),
            "with_people" => ("Processing", false, true, None, None),
            _ => ("Captured", false, false, None, Some("intent_captured")),
        };
        let values = json!({"status": status, "needs_payer": needs, "with_people": people, "failure_reason": reason, "amount": params.get("amount"),
                            "method": doc.get("id"), "invoice": p("invoice"), "customer": doc.get("customer"), "source_entity": p("source_entity"),
                            "source_id": p("source_id"), "purpose": p("purpose"),
                            "pay_url": if needs { json!("https://pay.test/confirm") } else { Value::Null }});
        let made = hc.kernel.insert_tx(&sys(hc.ctx), hc.tx, "PaymentIntent", values.as_object().cloned().unwrap_or_default()).await?;
        let intent = id(&made, "id").ok_or_else(|| Error::internal("no id"))?;
        if status == "Captured"
            && let Ok(invoice) = p("invoice").parse::<Uuid>()
        {
            // The receipt Payments books (S1's posting): a payment entry allocated to the invoice.
            let inv = hc.kernel.get_tx(&sys(hc.ctx), hc.tx, "SalesInvoice", invoice, false).await?;
            let amount = d(params.as_object().unwrap_or(&Doc::new()), "amount");
            let co = hc.kernel.get_tx(&sys(hc.ctx), hc.tx, "Company", id(&inv, "company").unwrap_or_default(), false).await?;
            let pe = json!({"company": inv.get("company"), "payment_type": "Receive", "customer": inv.get("customer"), "paid_amount": amount.to_string(),
                            "bank_account": co.get("default_bank_account"),
                            "references": [{"invoice": invoice, "allocated_amount": amount.to_string()}]});
            let e = elevated(hc.ctx);
            let pe = hc.kernel.insert_tx(&e, hc.tx, "PaymentEntry", pe.as_object().cloned().unwrap_or_default()).await?;
            hc.kernel.submit_tx(&e, hc.tx, "PaymentEntry", id(&pe, "id").unwrap_or_default(), None).await?;
        }
        if let Some(topic) = topic {
            event(hc, topic, intent, &made).await?;
        }
        Ok(Some(json!({"intent": intent, "number": Value::Null, "status": status, "pending": "Charge"})))
    }
}

struct Intents;

#[async_trait::async_trait]
impl DocHook for Intents {
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, _: &Value) -> Result<Option<Value>> {
        if name != "void" {
            return Ok(None);
        }
        let iid = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
        sqlx::query("update e_payment_intent set closing = 'Void' where id = $1").bind(iid).execute(&mut **hc.tx).await?;
        Ok(Some(json!({"status": doc.get("status"), "closing": "Void", "payable_until": Value::Null})))
    }
}
