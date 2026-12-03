//! What holding a plan gives (`SubscriptionAccess`), and the question other apps ask before they let someone in:
//! `finance.subscription_access.holds {customer?}` answers `{holds, seats, subscriptions}` for today.
//!
//! Who may ask about a NAMED customer: the workspace's people with read on Subscription (the gate checked read on
//! the access); an outside person only for one of their own customers (`customers_of` their sign-in address), any
//! other is not found; an app through its granted use (`ctx.app`) or the engine (`is_system`), which must name the
//! customer. Without a customer, the person's own customers are asked about.

use ferrum_domain::util::{id, sys};
use ferrum_kernel::{Action, Doc, DocHook, Error, HookCtx, Result};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Value, json};
use uuid::Uuid;

/// The customers `holds` answers about, by who asks.
async fn whose(hc: &mut HookCtx<'_>, named: Option<Uuid>) -> Result<Vec<Uuid>> {
    let app = hc.ctx.is_system || hc.ctx.app.is_some();
    match named {
        Some(c) if app => Ok(vec![c]),
        Some(c) if hc.ctx.outside => {
            let mine = ferrum_app_erp::portal::customers_of(hc.kernel, &sys(hc.ctx), hc.tx, &hc.ctx.email.clone()).await?;
            if mine.contains(&c) { Ok(vec![c]) } else { Err(Error::NotFound("customer".into())) }
        }
        Some(c) => {
            hc.ctx.require("Subscription", Action::Read)?;
            Ok(vec![c])
        }
        None if app => Err(Error::field("customer", "name the customer")),
        None => ferrum_app_erp::portal::customers_of(hc.kernel, &sys(hc.ctx), hc.tx, &hc.ctx.email.clone()).await,
    }
}

/// Whether `customers` hold `access` today, and with how many seats: subscriptions trialling, active or past due,
/// started, not paused, and not past a cancellation or end date (exact on the day one takes effect, before the
/// daily status refresh), whose plans give it.
async fn holds(hc: &mut HookCtx<'_>, access: Uuid, params: &Value) -> Result<Value> {
    let named = match params.get("customer").and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()) {
        None => None,
        Some(v) => Some(v.parse::<Uuid>().map_err(|_| Error::field("customer", "is not an id"))?),
    };
    let customers = whose(hc, named).await?;
    let today = hc.ctx.today();
    let rows: Vec<(Uuid, Decimal)> = sqlx::query_as(
        "select s.id, sum(p.qty) from e_subscription s \
         join e_subscription__plans p on p.tenant_id = s.tenant_id and p.parent_id = s.id and p.qty > 0 \
         join e_subscription_plan__access a on a.tenant_id = s.tenant_id and a.parent_id = p.plan and a.access = $2 \
         where s.tenant_id = $1 and s.customer = any($3) and s.status in ('Trialling', 'Active', 'Past Due') \
         and (s.cancellation_date is null or s.cancellation_date >= $4) and (s.end_date is null or s.end_date >= $4) \
         and (s.paused_from is null or s.paused_from > $4) and s.start_date <= $4 \
         group by s.id order by s.id",
    )
    .bind(hc.ctx.tenant)
    .bind(access)
    .bind(&customers)
    .bind(today)
    .fetch_all(&mut **hc.tx)
    .await?;
    let seats: Decimal = rows.iter().map(|r| r.1).sum();
    Ok(json!({"holds": !rows.is_empty(), "seats": seats.floor().to_i64().unwrap_or(0), "subscriptions": rows.iter().map(|r| r.0).collect::<Vec<_>>()}))
}

pub struct AccessHook;

#[async_trait::async_trait]
impl DocHook for AccessHook {
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        if name != "holds" {
            return Ok(None);
        }
        let access = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
        holds(hc, access, params).await.map(Some)
    }
}
