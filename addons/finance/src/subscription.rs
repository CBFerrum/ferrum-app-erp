//! Subscriptions: customers billed once per period for their plans.
//!
//! Periods follow the billing anchor (the billing start when there is none): after the trial the
//! first period runs to the next anchor boundary, prorated by the day when the subscription
//! prorates, then whole periods follow, the last one cut at the end or cancellation date. Each
//! period's invoice is made `generate_invoice_days_before` days before the period starts and is
//! dated that day. The period is claimed in `fin_subscription_period` in the same transaction as
//! its invoice, so retries, catch-up after downtime and concurrent runs never bill it twice.
//!
//! Once invoicing has started, plans change through the Change Plans action: the periods already
//! invoiced from the effective date on get a supplementary invoice (more) or a credit note (less)
//! for their remaining days. Cancelling at the period end stops billing after the current period;
//! cancelling immediately also credits the unused days.

use crate::common::{claim_daily, installed, notify_user, opt_date};
use crate::rules::{Interval, Period, bracket};
use async_trait::async_trait;
use chrono::{Duration, NaiveDate};
use ferrum_domain::util::{b, d, elevated, get, id, money, rows, s, sys};
use ferrum_kernel::{Action, Ctx, Doc, DocHook, Error, FieldError, HookCtx, Kernel, Result, Tx};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

const MAX_CATCH_UP: usize = 400;
/// Plan rows one change may name.
const MAX_PLANS: usize = 50;
/// Plan changes a customer may make to one subscription in a day.
const CUSTOMER_CHANGES_A_DAY: i64 = 5;

/// A plan line of a subscription with its plan's terms.
#[derive(Debug, Clone)]
pub struct PlanLine {
    pub plan: Uuid,
    pub item: Uuid,
    pub name: String,
    /// The row's agreed price, else the plan's.
    pub price: Decimal,
    /// The row's agreed price as given (none: the plan's).
    pub agreed: Option<Decimal>,
    pub qty: Decimal,
    pub interval: Interval,
    pub count: u32,
    pub currency: Uuid,
    /// The plan's item loads stored value: never prorated, charged or credited mid-period.
    pub stored_value: bool,
    pub setup_fee: Decimal,
    pub setup_item: Option<Uuid>,
    pub trial_days: i64,
    pub max_qty: Option<Decimal>,
    pub offered: bool,
    pub may_pause: bool,
}

/// A subscription as billing sees it.
#[derive(Debug, Clone)]
pub struct Sub {
    pub id: Uuid,
    pub number: String,
    pub company: Uuid,
    pub customer: Uuid,
    pub currency: Uuid,
    pub interval: Interval,
    pub count: u32,
    pub start: NaiveDate,
    pub trial_end: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
    pub billing_start: NaiveDate,
    pub anchor: NaiveDate,
    pub cancellation: Option<NaiveDate>,
    pub at_period_end: bool,
    pub days_before: i64,
    pub days_until_due: i64,
    pub submit: bool,
    pub prorate: bool,
    pub tax_template: Option<Uuid>,
    pub cost_center: Option<Uuid>,
    pub created_by: Option<Uuid>,
    pub plans: Vec<PlanLine>,
    pub prepaid_until: Option<NaiveDate>,
    pub paused_from: Option<NaiveDate>,
    pub resume_on: Option<NaiveDate>,
    pub pending_from: Option<NaiveDate>,
    pub pending_plans: Vec<Doc>,
}

impl Sub {
    /// The last day billed: the end or cancellation date, whichever comes first.
    pub fn stop(&self) -> Option<NaiveDate> {
        match (self.end_date, self.cancellation) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    pub fn period_from(&self, start: NaiveDate) -> Period {
        Period::from(self.anchor, self.interval, self.count, start)
    }

    /// The first day of the next period after today's.
    pub fn next_boundary(&self, today: NaiveDate) -> NaiveDate {
        bracket(self.anchor, self.interval, self.count, today).1
    }
}

/// A decimal the row gives, or none when it is empty.
fn opt_dec(doc: &Doc, k: &str) -> Option<Decimal> {
    match doc.get(k) {
        None | Some(Value::Null) => None,
        Some(Value::String(t)) if t.trim().is_empty() => None,
        Some(v) => ferrum_kernel::value::parse_decimal(v).ok(),
    }
}

pub async fn plan_lines(k: &Kernel, ctx: &Ctx, tx: &mut Tx, lines: &[Doc]) -> Result<Vec<PlanLine>> {
    let mut out = Vec::new();
    for r in lines {
        let Some(pid) = id(r, "plan") else { continue };
        let p = get(k, ctx, tx, "SubscriptionPlan", pid).await?;
        let item = id(&p, "item").ok_or_else(|| Error::invalid("the subscription plan has no item"))?;
        let stored_value: bool = sqlx::query_scalar("select stored_value_kind is not null from e_item where tenant_id = $1 and id = $2")
            .bind(ctx.tenant)
            .bind(item)
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or(false);
        let agreed = opt_dec(r, "price");
        out.push(PlanLine {
            plan: pid,
            item,
            name: s(&p, "plan_name").unwrap_or_default().to_string(),
            price: agreed.unwrap_or_else(|| d(&p, "price")),
            agreed,
            qty: d(r, "qty"),
            interval: s(&p, "billing_interval").and_then(Interval::parse).unwrap_or(Interval::Month),
            count: crate::common::int(&p, "interval_count").clamp(1, 1000) as u32,
            currency: id(&p, "currency").ok_or_else(|| Error::invalid("the subscription plan has no currency"))?,
            stored_value,
            setup_fee: d(&p, "setup_fee"),
            setup_item: id(&p, "setup_item"),
            trial_days: crate::common::int(&p, "trial_days").max(0),
            max_qty: opt_dec(&p, "max_qty"),
            offered: b(&p, "offered_to_customers"),
            may_pause: b(&p, "customers_may_pause"),
        });
    }
    Ok(out)
}

pub async fn load(k: &Kernel, ctx: &Ctx, tx: &mut Tx, doc: &Doc) -> Result<Sub> {
    let plans = plan_lines(k, ctx, tx, &rows(doc, "plans")).await?;
    let first = plans.first().ok_or_else(|| Error::field("plans", "add at least one plan"))?;
    let start = opt_date(doc, "start_date").ok_or_else(|| Error::field("start_date", "is required"))?;
    let trial_end = opt_date(doc, "trial_end");
    let billing_start = trial_end.map(|t| t + Duration::days(1)).unwrap_or(start).max(start);
    Ok(Sub {
        id: id(doc, "id").ok_or_else(|| Error::internal("no id"))?,
        number: s(doc, "number").unwrap_or_default().to_string(),
        company: id(doc, "company").ok_or_else(|| Error::field("company", "is required"))?,
        customer: id(doc, "customer").ok_or_else(|| Error::field("customer", "is required"))?,
        currency: first.currency,
        interval: first.interval,
        count: first.count,
        start,
        trial_end,
        end_date: opt_date(doc, "end_date"),
        billing_start,
        anchor: opt_date(doc, "billing_anchor").unwrap_or(billing_start),
        cancellation: opt_date(doc, "cancellation_date"),
        at_period_end: b(doc, "cancel_at_period_end"),
        days_before: crate::common::int(doc, "generate_invoice_days_before").max(0),
        days_until_due: crate::common::int(doc, "days_until_due").max(0),
        submit: b(doc, "submit_invoices"),
        prorate: b(doc, "prorate"),
        tax_template: id(doc, "tax_template"),
        cost_center: id(doc, "cost_center"),
        created_by: id(doc, "created_by"),
        plans,
        prepaid_until: opt_date(doc, "prepaid_until"),
        paused_from: opt_date(doc, "paused_from"),
        resume_on: opt_date(doc, "resume_on"),
        pending_from: opt_date(doc, "pending_from"),
        pending_plans: rows(doc, "pending_plans"),
    })
}

/// Billed periods of a subscription, paused spans left out: (first day, last day billed, invoice).
pub async fn logged(tx: &mut Tx, tenant: Uuid, sub: Uuid) -> Result<Vec<(NaiveDate, NaiveDate, Option<Uuid>)>> {
    Ok(sqlx::query_as(
        "select period_start, period_end, invoice_id from fin_subscription_period where tenant_id = $1 and subscription_id = $2 and not paused order by period_start",
    )
    .bind(tenant)
    .bind(sub)
    .fetch_all(&mut **tx)
    .await?)
}

/// Claims `[a, b]` for the subscription: billed (or paid elsewhere) when `paused` is false, never billed when true.
/// The primary key makes it once: a concurrent or repeated run gets `false`.
async fn claim(tx: &mut Tx, tenant: Uuid, sub: Uuid, a: NaiveDate, b: NaiveDate, paused: bool) -> Result<bool> {
    let claimed: Option<NaiveDate> = sqlx::query_scalar(
        "insert into fin_subscription_period (tenant_id, subscription_id, period_start, period_end, paused) values ($1, $2, $3, $4, $5) \
         on conflict do nothing returning period_start",
    )
    .bind(tenant)
    .bind(sub)
    .bind(a)
    .bind(b)
    .bind(paused)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(claimed.is_some())
}

/// Monthly recurring revenue of these plans, in their currency.
pub fn monthly(plans: &[PlanLine]) -> Decimal {
    plans.iter().map(|pl| Interval::monthly(pl.interval, pl.price * pl.qty, pl.count)).sum()
}

/// A subscription's plan changes, oldest first: the day each took effect, MRR before and after.
pub async fn changes(tx: &mut Tx, tenant: Uuid, sub: Uuid) -> Result<Vec<(NaiveDate, Decimal, Decimal)>> {
    Ok(sqlx::query_as(
        "select effective, mrr_before, mrr_after from fin_subscription_change where tenant_id = $1 and subscription_id = $2 order by effective, created_at",
    )
    .bind(tenant)
    .bind(sub)
    .fetch_all(&mut **tx)
    .await?)
}

/// MRR on a day: after the last change by then, before the first one if none had come, and
/// `current` (its plans now) for a subscription that never changed.
pub fn mrr_on(changes: &[(NaiveDate, Decimal, Decimal)], current: Decimal, on: NaiveDate) -> Decimal {
    match changes.iter().rev().find(|c| c.0 <= on) {
        Some(c) => c.2,
        None => changes.first().map_or(current, |c| c.1),
    }
}

/// Records a change of plans from `from`: what it replaces from that day on goes.
async fn record_change(tx: &mut Tx, tenant: Uuid, sub: Uuid, from: NaiveDate, before: Decimal, after: Decimal) -> Result<()> {
    let before = mrr_on(&changes(tx, tenant, sub).await?, before, from - Duration::days(1));
    sqlx::query("delete from fin_subscription_change where tenant_id = $1 and subscription_id = $2 and effective >= $3")
        .bind(tenant)
        .bind(sub)
        .bind(from)
        .execute(&mut **tx)
        .await?;
    sqlx::query("insert into fin_subscription_change (tenant_id, subscription_id, effective, mrr_before, mrr_after) values ($1, $2, $3, $4, $5)")
        .bind(tenant)
        .bind(sub)
        .bind(from)
        .bind(before)
        .bind(after)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// The first day not billed yet: the day after the claimed days that run on from the first one. A pause resumed
/// before billing reached it is claimed ahead (`resume`), and the days before it stay to be billed.
pub async fn next_start(tx: &mut Tx, tenant: Uuid, s: &Sub) -> Result<NaiveDate> {
    let claimed: Vec<(NaiveDate, NaiveDate)> =
        sqlx::query_as("select period_start, period_end from fin_subscription_period where tenant_id = $1 and subscription_id = $2 order by period_start")
            .bind(tenant)
            .bind(s.id)
            .fetch_all(&mut **tx)
            .await?;
    Ok(frontier(s.billing_start, &claimed))
}

/// The day after the claimed spans that run on without a gap from the first (`start` when none is claimed).
fn frontier(start: NaiveDate, claimed: &[(NaiveDate, NaiveDate)]) -> NaiveDate {
    let mut at = claimed.first().map_or(start, |c| c.0.min(start));
    for (a, b) in claimed {
        if *a > at {
            break;
        }
        at = at.max(*b + Duration::days(1));
    }
    at
}

/// The first claimed day after `start` (a pause claimed ahead of billing), where a period billed from `start` ends.
async fn claimed_after(tx: &mut Tx, tenant: Uuid, sub: Uuid, start: NaiveDate) -> Result<Option<NaiveDate>> {
    Ok(sqlx::query_scalar("select min(period_start) from fin_subscription_period where tenant_id = $1 and subscription_id = $2 and period_start > $3")
        .bind(tenant)
        .bind(sub)
        .bind(start)
        .fetch_one(&mut **tx)
        .await?)
}

/// The billed part of the period starting at `start` (cut at the stop date) and its share of a
/// full period: 1 for whole periods and without proration.
pub fn billed(s: &Sub, p: &Period) -> (NaiveDate, Decimal) {
    let end = s.stop().map_or(p.end, |x| x.min(p.end));
    let days = p.days_from(p.start, s.stop());
    let factor = if s.prorate { Decimal::from(days) / Decimal::from(p.full_days()) } else { Decimal::ONE };
    (end, factor)
}

/// Unit rate of a plan for `factor` of a period (to 9 decimals, like any stored rate).
fn rate(price: Decimal, factor: Decimal) -> Decimal {
    if factor == Decimal::ONE { price } else { (price * factor).round_dp(9) }
}

/// One invoice line: (plan, quantity, unit rate, note, its own service days when not the invoice's).
type Bill = (PlanLine, Decimal, Decimal, String, Option<(NaiveDate, NaiveDate)>);

/// Makes a subscription invoice (or credit note, with `return_against`) dated `posting` for
/// `(from, to)`, submitted when the subscription submits its invoices. A submission that fails
/// leaves the draft for the user and tells the subscription's creator.
#[allow(clippy::too_many_arguments)]
async fn invoice(
    k: &Kernel,
    ctx: &Ctx,
    tx: &mut Tx,
    s: &Sub,
    lines: Vec<Bill>,
    posting: NaiveDate,
    (from, to): (NaiveDate, NaiveDate),
    return_against: Option<Uuid>,
    submit: bool,
) -> Result<Option<Uuid>> {
    let items: Vec<Value> = lines
        .into_iter()
        .filter(|(_, qty, rate, _, _)| !qty.is_zero() && *rate > Decimal::ZERO)
        .map(|(p, qty, rate, note, days)| {
            let mut line = json!({"item": p.item.to_string(), "qty": money(qty), "price_list_rate": money(rate), "discount_percent": "0", "description": note,
                   "cost_center": s.cost_center.map(|c| c.to_string())});
            // The days a line pays for, or a credit note gives back, are its service period: a
            // deferred item's revenue is earned, or given back, over them (a set-up fee: its one day).
            let (a, b) = days.unwrap_or((from, to));
            line["service_start_date"] = json!(a.to_string());
            line["service_end_date"] = json!(b.to_string());
            line
        })
        .collect();
    if items.is_empty() {
        return Ok(None);
    }
    let mut input = Doc::new();
    input.insert("company".into(), json!(s.company.to_string()));
    input.insert("customer".into(), json!(s.customer.to_string()));
    input.insert("posting_date".into(), json!(posting.to_string()));
    input.insert("currency".into(), json!(s.currency.to_string()));
    input.insert("items".into(), Value::Array(items));
    if let Some(t) = s.tax_template {
        input.insert("tax_template".into(), json!(t.to_string()));
    }
    if let Some(c) = s.cost_center {
        input.insert("cost_center".into(), json!(c.to_string()));
    }
    match return_against {
        Some(orig) => {
            input.insert("is_return".into(), json!(true));
            input.insert("return_against".into(), json!(orig.to_string()));
        }
        None => {
            input.insert("due_date".into(), json!((posting + Duration::days(s.days_until_due)).to_string()));
        }
    }
    input.insert("fin_subscription".into(), json!(s.id.to_string()));
    input.insert("fin_subscription_period_start".into(), json!(from.to_string()));
    input.insert("fin_subscription_period_end".into(), json!(to.to_string()));
    let engine = elevated(ctx);
    let created = k.insert_tx(&engine, tx, "SalesInvoice", input).await?;
    let iid = id(&created, "id").ok_or_else(|| Error::internal("no id"))?;
    if submit {
        sqlx::query("savepoint fin_subscription_submit").execute(&mut **tx).await?;
        match k.submit_tx(&engine, tx, "SalesInvoice", iid, None).await {
            Ok(_) => {
                sqlx::query("release savepoint fin_subscription_submit").execute(&mut **tx).await?;
            }
            Err(e) => {
                sqlx::query("rollback to savepoint fin_subscription_submit").execute(&mut **tx).await?;
                let what = if return_against.is_some() { "credit note" } else { "invoice" };
                let body = format!("The {what} for {from} to {to} of subscription {} was left as a draft: {e}", s.number);
                notify_user(tx, ctx.tenant, None, s.created_by, &format!("Subscription {} {what} not submitted", s.number), &body, "SalesInvoice", Some(iid))
                    .await?;
            }
        }
    }
    Ok(Some(iid))
}

/// The plan rows of a subscription as the kernel takes them (no engine keys).
fn plan_rows(plans: &[Doc]) -> Vec<Doc> {
    plans
        .iter()
        .map(|r| {
            let mut row = Doc::new();
            for k in ["plan", "qty", "price"] {
                if let Some(v) = r.get(k).filter(|v| !v.is_null()) {
                    row.insert(k.into(), v.clone());
                }
            }
            row
        })
        .collect()
}

/// Clears a change waiting for a later period.
async fn clear_pending(k: &Kernel, ctx: &Ctx, tx: &mut Tx, sid: Uuid) -> Result<()> {
    k.set_child_rows_tx(&sys(ctx), tx, "Subscription", "pending_plans", sid, vec![]).await?;
    let mut v = Doc::new();
    v.insert("pending_from".into(), Value::Null);
    k.set_values_tx(&sys(ctx), tx, "Subscription", sid, v).await
}

/// A change recorded for a later period, applied once its day comes (under the subscription's lock, cleared in the
/// same transaction): the plans are replaced, and the MRR it makes is recorded from that day.
async fn apply_pending(k: &Kernel, ctx: &Ctx, tx: &mut Tx, s: &Sub, from: NaiveDate) -> Result<Sub> {
    let mut patch = Doc::new();
    patch.insert("plans".into(), Value::Array(plan_rows(&s.pending_plans).into_iter().map(Value::Object).collect()));
    k.update_tx(&elevated(ctx), tx, "Subscription", s.id, patch, None).await?;
    clear_pending(k, ctx, tx, s.id).await?;
    let fresh = k.get_tx(&sys(ctx), tx, "Subscription", s.id, false).await?;
    let after = load(k, ctx, tx, &fresh).await?;
    record_change(tx, ctx.tenant, s.id, from, monthly(&s.plans), monthly(&after.plans)).await?;
    Ok(after)
}

/// Bills every period whose invoice date has come by `as_of`, oldest first. Returns the invoices made. Days paid
/// elsewhere are claimed with no invoice; nothing is billed from a pause on; a change waiting for a period is applied
/// first; a plan's set-up fee comes once, with the first period invoiced when nothing was claimed before it.
pub async fn generate(k: &Kernel, ctx: &Ctx, tx: &mut Tx, doc: &Doc, as_of: NaiveDate) -> Result<Vec<Uuid>> {
    let mut s = load(k, ctx, tx, doc).await?;
    let mut start = next_start(tx, ctx.tenant, &s).await?;
    let mut made = Vec::new();
    for _ in 0..MAX_CATCH_UP {
        if s.stop().is_some_and(|stop| start > stop) {
            break;
        }
        if s.paused_from.is_some_and(|p| start >= p) {
            break;
        }
        if let Some(pf) = s.pending_from.filter(|pf| start >= *pf) {
            s = apply_pending(k, ctx, tx, &s, pf).await?;
        }
        // A period ends before a pause (still set, or claimed ahead by a resume): those days are not billed.
        let mut p = s.period_from(start);
        for cut in [s.paused_from, claimed_after(tx, ctx.tenant, s.id, start).await?].into_iter().flatten() {
            if cut > start {
                p.end = p.end.min(cut - Duration::days(1));
            }
        }
        if let Some(pu) = s.prepaid_until.filter(|pu| start <= *pu) {
            let mut end = p.end.min(pu);
            if let Some(stop) = s.stop() {
                end = end.min(stop);
            }
            // Counted, not invoiced: the order that started it was paid for these days.
            if !claim(tx, ctx.tenant, s.id, start, end, false).await? {
                break;
            }
            start = next_start(tx, ctx.tenant, &s).await?;
            continue;
        }
        let invoice_date = p.start - Duration::days(s.days_before);
        if invoice_date > as_of {
            break;
        }
        let (end, factor) = billed(&s, &p);
        // Read before the claim: no period of it was ever claimed, so this is its first invoice.
        let first: bool = sqlx::query_scalar("select not exists (select 1 from fin_subscription_period where tenant_id = $1 and subscription_id = $2)")
            .bind(ctx.tenant)
            .bind(s.id)
            .fetch_one(&mut **tx)
            .await?;
        // Claim the period first: a concurrent or repeated run finds it taken and bills nothing.
        if !claim(tx, ctx.tenant, s.id, p.start, end, false).await? {
            break;
        }
        let note = |pl: &PlanLine| {
            let mut n = format!("{}: {} to {end}", pl.name, p.start);
            if factor != Decimal::ONE && !pl.stored_value {
                n.push_str(&format!(" (prorated {} of {} days)", p.days_from(p.start, s.stop()), p.full_days()));
            }
            n
        };
        // A period billed in two parts (a pause began and ended inside it): a line that is not prorated (prorate off, or
        // a stored-value load) is billed once per period, in its first part; the second carries prorated lines only.
        let second_part: bool = p.start > p.full_start
            && sqlx::query_scalar(
                "select exists(select 1 from fin_subscription_period where tenant_id = $1 and subscription_id = $2 and not paused \
                 and invoice_id is not null and period_start >= $3 and period_start < $4)",
            )
            .bind(ctx.tenant)
            .bind(s.id)
            .bind(p.full_start)
            .bind(p.start)
            .fetch_one(&mut **tx)
            .await?;
        let mut lines: Vec<Bill> = s
            .plans
            .iter()
            .filter(|pl| !second_part || (s.prorate && !pl.stored_value))
            .map(|pl| (pl.clone(), pl.qty, if pl.stored_value { pl.price } else { rate(pl.price, factor) }, note(pl), None))
            .collect();
        if first {
            for pl in s.plans.iter().filter(|pl| pl.setup_fee > Decimal::ZERO) {
                let Some(item) = pl.setup_item else { continue };
                let fee = PlanLine { item, ..pl.clone() };
                lines.push((fee, Decimal::ONE, pl.setup_fee, format!("Set-up: {}", pl.name), Some((p.start, p.start))));
            }
        }
        // Nothing left to bill in this part: its days are claimed with no invoice.
        let inv = if lines.is_empty() { None } else { invoice(k, ctx, tx, &s, lines, invoice_date, (p.start, end), None, s.submit).await? };
        sqlx::query("update fin_subscription_period set invoice_id = $4 where tenant_id = $1 and subscription_id = $2 and period_start = $3")
            .bind(ctx.tenant)
            .bind(s.id)
            .bind(p.start)
            .bind(inv)
            .execute(&mut **tx)
            .await?;
        if let Some(i) = inv {
            apply_credits(k, ctx, tx, &s, i).await?;
        }
        made.extend(inv);
        start = next_start(tx, ctx.tenant, &s).await?;
    }
    Ok(made)
}

/// The subscription's open credit notes applied to its submitted invoice `inv` with one Payment Allocation, oldest
/// first, as far as the invoice is owed. A refusal (a closed period) is rolled back to its savepoint and the creator
/// told: the credit waits for the next invoice. The allocation's own checks against the open items stop a second
/// application of the same credit.
async fn apply_credits(k: &Kernel, ctx: &Ctx, tx: &mut Tx, s: &Sub, inv: Uuid) -> Result<()> {
    let owed: Option<(Decimal, String, NaiveDate)> = sqlx::query_as(
        "select o.outstanding, trim(o.currency), o.posting_date from open_item o join e_sales_invoice i on i.tenant_id = o.tenant_id and i.id = o.id \
         where o.tenant_id = $1 and o.id = $2 and i.docstatus = 1 and o.status <> 'cancelled' and o.outstanding > 0",
    )
    .bind(ctx.tenant)
    .bind(inv)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((mut left, currency, inv_day)) = owed else { return Ok(()) };
    let credits: Vec<(Uuid, Decimal, NaiveDate)> = sqlx::query_as(
        "select o.id, -o.outstanding, o.posting_date from open_item o join e_sales_invoice i on i.tenant_id = o.tenant_id and i.id = o.id \
         where o.tenant_id = $1 and (i.ext->>'fin_subscription') = $2 and i.ext ? 'fin_subscription' and coalesce(i.is_return, false) and i.docstatus = 1 \
         and o.outstanding < 0 and o.status <> 'cancelled' and trim(o.currency) = $3 order by o.posting_date, o.id",
    )
    .bind(ctx.tenant)
    .bind(s.id.to_string())
    .bind(&currency)
    .fetch_all(&mut **tx)
    .await?;
    let mut rows = Vec::new();
    let mut day = inv_day;
    for (credit, room, on) in credits {
        if left <= Decimal::ZERO {
            break;
        }
        let take = room.min(left);
        left -= take;
        day = day.max(on);
        rows.push(json!({"credit": credit.to_string(), "invoice": inv.to_string(), "allocated_amount": money(take)}));
    }
    if rows.is_empty() {
        return Ok(());
    }
    let mut input = Doc::new();
    input.insert("company".into(), json!(s.company.to_string()));
    input.insert("party_type".into(), json!("Customer"));
    input.insert("customer".into(), json!(s.customer.to_string()));
    input.insert("posting_date".into(), json!(day.to_string()));
    input.insert("allocations".into(), Value::Array(rows));
    input.insert("remarks".into(), json!(format!("Credit of subscription {} carried to its next invoice", s.number)));
    let engine = elevated(ctx);
    sqlx::query("savepoint fin_subscription_credit").execute(&mut **tx).await?;
    let done = async {
        let made = k.insert_tx(&engine, tx, "PaymentAllocation", input).await?;
        let aid = id(&made, "id").ok_or_else(|| Error::internal("no id"))?;
        k.submit_tx(&engine, tx, "PaymentAllocation", aid, None).await
    }
    .await;
    match done {
        Ok(_) => {
            sqlx::query("release savepoint fin_subscription_credit").execute(&mut **tx).await?;
        }
        Err(e) => {
            sqlx::query("rollback to savepoint fin_subscription_credit").execute(&mut **tx).await?;
            let body = format!("The credit of subscription {} was not applied to its new invoice: {e}. It waits for the next one.", s.number);
            notify_user(tx, ctx.tenant, None, s.created_by, &format!("Subscription {} credit not applied", s.number), &body, "SalesInvoice", Some(inv)).await?;
        }
    }
    Ok(())
}

/// Bills or credits the periods already invoiced from `from` on (up to `upto` when given) for quantity changes per
/// plan (`deltas`: the plan with the change in quantity): a supplementary invoice for increases, a credit note against
/// the period's invoice for decreases, each for the days left in the period. Without proration only periods starting
/// on or after `from` are adjusted. Plans that load stored value are never charged or credited mid-period; paused spans
/// are not billed periods.
async fn adjust(k: &Kernel, ctx: &Ctx, tx: &mut Tx, s: &Sub, from: NaiveDate, upto: Option<NaiveDate>, deltas: &[(PlanLine, Decimal)]) -> Result<Vec<Uuid>> {
    let deltas: Vec<&(PlanLine, Decimal)> = deltas.iter().filter(|(pl, _)| !pl.stored_value).collect();
    let mut made = Vec::new();
    if deltas.is_empty() {
        return Ok(made);
    }
    for (ps, pe, inv) in logged(tx, ctx.tenant, s.id).await? {
        let pe = upto.map_or(pe, |u| pe.min(u));
        if pe < from || pe < ps || (!s.prorate && ps < from) {
            continue;
        }
        let first = ps.max(from);
        let full = s.period_from(ps).full_days();
        let days = (pe - first).num_days() + 1;
        let factor = Decimal::from(days) / Decimal::from(full);
        let note = |pl: &PlanLine| {
            let mut n = format!("{}: {first} to {pe}", pl.name);
            if days != full {
                n.push_str(&format!(" (prorated {days} of {full} days)"));
            }
            n
        };
        // Dated when the change takes effect (never ahead of today, for periods billed in advance).
        let posting = from.max(ps).min(ctx.today().max(from));
        let ups: Vec<Bill> =
            deltas.iter().filter(|(_, q)| *q > Decimal::ZERO).map(|(pl, q)| (pl.clone(), *q, rate(pl.price, factor), note(pl), None)).collect();
        let downs: Vec<Bill> =
            deltas.iter().filter(|(_, q)| *q < Decimal::ZERO).map(|(pl, q)| (pl.clone(), *q, rate(pl.price, factor), note(pl), None)).collect();
        let submitted = match inv {
            Some(i) => {
                sqlx::query_scalar::<_, i16>("select docstatus from e_sales_invoice where tenant_id = $1 and id = $2")
                    .bind(ctx.tenant)
                    .bind(i)
                    .fetch_optional(&mut **tx)
                    .await?
                    == Some(1)
            }
            None => false,
        };
        if !ups.is_empty() {
            made.extend(invoice(k, ctx, tx, s, ups, posting, (first, pe), None, s.submit).await?);
        }
        if let Some(orig) = inv
            && !downs.is_empty()
        {
            made.extend(invoice(k, ctx, tx, s, downs, posting, (first, pe), Some(orig), s.submit && submitted).await?);
        }
    }
    Ok(made)
}

/// Status, current period and next invoice date as of `today`: Cancelled, then Completed, Paused (from its first
/// paused day), Trialling, Past Due, Active.
pub async fn derive(tx: &mut Tx, tenant: Uuid, s: &Sub, today: NaiveDate) -> Result<Doc> {
    let past_due: bool = sqlx::query_scalar(
        "select exists(select 1 from e_sales_invoice where tenant_id = $1 and (ext->>'fin_subscription') = $2 and ext ? 'fin_subscription' \
         and docstatus = 1 and not coalesce(is_return, false) and outstanding_amount > 0 and due_date < $3)",
    )
    .bind(tenant)
    .bind(s.id.to_string())
    .bind(today)
    .fetch_one(&mut **tx)
    .await?;
    let status = match (s.cancellation, s.end_date, s.trial_end) {
        (Some(c), _, _) if !s.at_period_end || today > c => "Cancelled",
        (_, Some(e), _) if today > e => "Completed",
        _ if s.paused_from.is_some_and(|p| p <= today) => "Paused",
        (_, _, Some(t)) if today <= t => "Trialling",
        _ if past_due => "Past Due",
        _ => "Active",
    };
    let current = if today < s.billing_start || s.stop().is_some_and(|x| today > x) {
        None
    } else {
        let (b, next) = bracket(s.anchor, s.interval, s.count, today);
        let end = next - Duration::days(1);
        Some((b.max(s.billing_start), s.stop().map_or(end, |x| x.min(end))))
    };
    let start = next_start(tx, tenant, s).await?;
    let next = if s.stop().is_some_and(|x| start > x) {
        None
    } else if s.paused_from.is_some_and(|p| p <= start) {
        // Billing has reached the pause: nothing until it is resumed, or the day it resumes by itself.
        s.resume_on.map(|r| s.period_from(r).start - Duration::days(s.days_before))
    } else {
        Some(s.period_from(start).start - Duration::days(s.days_before))
    };
    let mut v = Doc::new();
    v.insert("status".into(), json!(status));
    v.insert("current_period_start".into(), current.map(|c| json!(c.0.to_string())).unwrap_or(Value::Null));
    v.insert("current_period_end".into(), current.map(|c| json!(c.1.to_string())).unwrap_or(Value::Null));
    v.insert("next_invoice_date".into(), next.map(|n| json!(n.to_string())).unwrap_or(Value::Null));
    Ok(v)
}

pub(crate) async fn refresh(k: &Kernel, ctx: &Ctx, tx: &mut Tx, sid: Uuid) -> Result<Doc> {
    let doc = k.get_tx(&sys(ctx), tx, "Subscription", sid, true).await?;
    let s = load(k, ctx, tx, &doc).await?;
    let v = derive(tx, ctx.tenant, &s, ctx.today()).await?;
    k.set_values_tx(&sys(ctx), tx, "Subscription", sid, v).await?;
    k.get_tx(&sys(ctx), tx, "Subscription", sid, false).await
}

pub struct PlanHook;

#[async_trait]
impl DocHook for PlanHook {
    async fn after_save(&self, hc: &mut HookCtx<'_>, doc: &Doc, old: Option<&Doc>) -> Result<()> {
        let Some(old) = old else { return Ok(()) };
        let changed = ["billing_interval", "interval_count", "currency"].iter().any(|f| doc.get(*f) != old.get(*f));
        if changed {
            let used: bool = sqlx::query_scalar(
                "select exists(select 1 from e_subscription__plans p join e_subscription s on s.tenant_id = p.tenant_id and s.id = p.parent_id \
                 where p.tenant_id = $1 and p.plan = $2 and s.status not in ('Cancelled', 'Completed'))",
            )
            .bind(hc.ctx.tenant)
            .bind(id(doc, "id"))
            .fetch_one(&mut **hc.tx)
            .await?;
            if used {
                return Err(Error::invalid("subscriptions bill this plan: its interval and currency cannot change (create a new plan instead)"));
            }
        }
        Ok(())
    }
}

/// The plans `rows` refused for one of the plan's own limits: disabled with a quantity, more than its most.
async fn plan_problems(hc: &mut HookCtx<'_>, lines: &[Doc], table: &str) -> Result<Vec<FieldError>> {
    let plans = plan_lines(hc.kernel, hc.ctx, hc.tx, lines).await?;
    let mut errors = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (i, (p, r)) in plans.iter().zip(lines).enumerate() {
        if !seen.insert(p.plan) {
            errors.push(FieldError::new("plan", "appears twice").in_row(table, i));
        }
        let first = &plans[0];
        if (p.interval, p.count, p.currency) != (first.interval, first.count, first.currency) {
            errors.push(FieldError::new("plan", "all plans of a subscription bill on the same interval and in the same currency").in_row(table, i));
        }
        let plan = get(hc.kernel, hc.ctx, hc.tx, "SubscriptionPlan", p.plan).await?;
        if b(&plan, "disabled") && d(r, "qty") > Decimal::ZERO {
            errors.push(FieldError::new("plan", "this plan is disabled").in_row(table, i));
        }
        if let Some(most) = p.max_qty
            && p.qty > most
        {
            errors.push(FieldError::new("qty", format!("{} allows at most {}", p.name, most.normalize())).in_row(table, i));
        }
    }
    Ok(errors)
}

pub struct SubscriptionHook;

#[async_trait]
impl DocHook for SubscriptionHook {
    async fn before_validate(&self, hc: &mut HookCtx<'_>, doc: &mut Doc) -> Result<()> {
        let plans = plan_lines(hc.kernel, hc.ctx, hc.tx, &rows(doc, "plans")).await?;
        if let Some(first) = plans.first() {
            doc.insert("currency".into(), json!(first.currency.to_string()));
        }
        if crate::common::is_new(hc, doc).await? {
            if s(doc, "billing_email").is_none()
                && let Some(c) = id(doc, "customer")
            {
                let customer = get(hc.kernel, hc.ctx, hc.tx, "Customer", c).await?;
                if let Some(e) = s(&customer, "email") {
                    doc.insert("billing_email".into(), json!(e));
                }
            }
            // A plan's trial, unless the subscription has its own or was paid for from the start.
            let days = plans.iter().map(|p| p.trial_days).max().unwrap_or(0);
            if days > 0
                && opt_date(doc, "trial_end").is_none()
                && opt_date(doc, "prepaid_until").is_none()
                && let Some(start) = opt_date(doc, "start_date")
            {
                doc.insert("trial_end".into(), json!((start + Duration::days(days - 1)).to_string()));
            }
        }
        if plans.is_empty() || opt_date(doc, "start_date").is_none() || id(doc, "id").is_none() {
            return Ok(());
        }
        let s = load(hc.kernel, hc.ctx, hc.tx, doc).await?;
        for (k, v) in derive(hc.tx, hc.ctx.tenant, &s, hc.ctx.today()).await? {
            doc.insert(k, v);
        }
        Ok(())
    }

    async fn validate(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        let errors = plan_problems(hc, &rows(doc, "plans"), "plans").await?;
        if errors.is_empty() { Ok(()) } else { Err(Error::Validation(errors)) }
    }

    async fn after_save(&self, hc: &mut HookCtx<'_>, doc: &Doc, old: Option<&Doc>) -> Result<()> {
        let (Some(old), Some(sid)) = (old, id(doc, "id")) else { return Ok(()) };
        let periods = logged(hc.tx, hc.ctx.tenant, sid).await?;
        if periods.is_empty() {
            return Ok(());
        }
        for f in ["start_date", "trial_end", "billing_anchor", "customer", "company"] {
            if doc.get(f) != old.get(f) {
                return Err(Error::field(f, "cannot change once the subscription has been invoiced"));
            }
        }
        // Invoiced days stay billed: an earlier stop is a cancellation, which credits them.
        let last: Option<NaiveDate> = sqlx::query_scalar("select max(period_end) from fin_subscription_period where tenant_id = $1 and subscription_id = $2")
            .bind(hc.ctx.tenant)
            .bind(sid)
            .fetch_one(&mut **hc.tx)
            .await?;
        if doc.get("end_date") != old.get("end_date")
            && let (Some(end), Some(last)) = (opt_date(doc, "end_date"), last)
            && end < last
        {
            return Err(Error::field("end_date", "stop it earlier with Cancel Subscription, which credits the days"));
        }
        let plans = |x: &Doc| {
            let mut v: Vec<(String, String)> =
                rows(x, "plans").iter().map(|r| (s(r, "plan").unwrap_or_default().to_string(), d(r, "qty").normalize().to_string())).collect();
            v.sort();
            v
        };
        if !hc.ctx.is_system && plans(doc) != plans(old) {
            return Err(Error::field("plans", "plans of an invoiced subscription change through the Change Plans action, which prorates the period"));
        }
        Ok(())
    }

    async fn before_delete(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        if !logged(hc.tx, hc.ctx.tenant, id(doc, "id").unwrap_or_default()).await?.is_empty() {
            return Err(Error::invalid("this subscription has been invoiced; cancel it instead of deleting it"));
        }
        Ok(())
    }

    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        const OURS: [&str; 6] = ["generate_invoices", "change_plans", "cancel_subscription", "keep_subscription", "pause", "resume"];
        if !OURS.contains(&name) || !installed(hc.ctx) {
            return Ok(None);
        }
        if hc.ctx.outside && name == "generate_invoices" {
            return Err(Error::Forbidden("invoices are made by the workspace".into()));
        }
        hc.ctx.require("SalesInvoice", Action::Create)?;
        let sid = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
        let mut out = Doc::new();
        let made = match name {
            "generate_invoices" => {
                let today = hc.ctx.today();
                let as_of = date_param(params, "as_of")?.unwrap_or(today);
                if as_of > today {
                    return Err(Error::field("as_of", "invoices are not made ahead of their date"));
                }
                generate(hc.kernel, hc.ctx, hc.tx, doc, as_of).await?
            }
            "change_plans" => change_plans(hc, doc, params, &mut out).await?,
            "cancel_subscription" => cancel(hc, doc, params).await?,
            "keep_subscription" => keep(hc, doc).await?,
            "pause" => pause(hc, doc, params).await?,
            _ => resume(hc.kernel, hc.ctx, hc.tx, doc, date_param(params, "on")?).await?,
        };
        let refreshed = refresh(hc.kernel, hc.ctx, hc.tx, sid).await?;
        out.insert("invoices".into(), json!(made));
        for k in ["status", "next_invoice_date", "cancellation_date", "paused_from"] {
            out.insert(k.into(), refreshed.get(k).cloned().unwrap_or(Value::Null));
        }
        out.entry("pending_from").or_insert_with(|| refreshed.get("pending_from").cloned().unwrap_or(Value::Null));
        Ok(Some(Value::Object(out)))
    }
}

fn date_param(params: &Value, k: &str) -> Result<Option<NaiveDate>> {
    match params.get(k).and_then(Value::as_str).filter(|v| !v.trim().is_empty()) {
        Some(v) => ferrum_kernel::value::parse_date(v).map(Some).map_err(|m| Error::field(k, m)),
        None => Ok(None),
    }
}

/// The plans a change names: a list (or its JSON text) of `{plan, qty, price?}`, 1 to 50 rows.
fn wanted_plans(params: &Value) -> Result<Vec<Doc>> {
    let v = match params.get("plans") {
        Some(Value::String(t)) => serde_json::from_str(t).map_err(|e| Error::field("plans", format!("is not JSON: {e}")))?,
        Some(v) => v.clone(),
        None => Value::Null,
    };
    let list = v.as_array().filter(|a| !a.is_empty() && a.len() <= MAX_PLANS).ok_or_else(|| Error::field("plans", format!("give 1 to {MAX_PLANS} plans")))?;
    let mut out = Vec::new();
    for (i, r) in list.iter().enumerate() {
        let r = r.as_object().ok_or_else(|| Error::Validation(vec![FieldError::new("plan", "is required").in_row("plans", i)]))?;
        if id(r, "plan").is_none() {
            return Err(Error::Validation(vec![FieldError::new("plan", "is required").in_row("plans", i)]));
        }
        if opt_dec(r, "qty").is_none_or(|q| q <= Decimal::ZERO) {
            return Err(Error::Validation(vec![FieldError::new("qty", "must be more than zero").in_row("plans", i)]));
        }
        out.push(r.clone());
    }
    Ok(plan_rows(&out))
}

/// The first day a period starts on or after `x`: `x` itself when it is the next day not billed or a boundary.
fn period_start_on_or_after(s: &Sub, ns: NaiveDate, x: NaiveDate) -> NaiveDate {
    if x == ns {
        return x;
    }
    let (b, next) = bracket(s.anchor, s.interval, s.count, x);
    if b == x { x } else { next }
}

/// `change_plans {plans, when?, effective_date?}`. Now: the plans change from the effective day and the days already
/// invoiced from then are charged or credited by the day. Next Period: the change waits for the first period not yet
/// invoiced. A customer (`ctx.outside`) names only plans offered to customers or the plans they already hold (at their
/// agreed price), never a price or a day, and changes at most five times a day.
async fn change_plans(hc: &mut HookCtx<'_>, doc: &Doc, params: &Value, out: &mut Doc) -> Result<Vec<Uuid>> {
    let sid = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
    let today = hc.ctx.today();
    let mut wanted = wanted_plans(params)?;
    let effective = date_param(params, "effective_date")?;
    let before = load(hc.kernel, hc.ctx, hc.tx, doc).await?;
    if hc.ctx.outside {
        if wanted.iter().any(|r| opt_dec(r, "price").is_some()) {
            return Err(Error::field("plans", "a customer does not set a price"));
        }
        if effective.is_some() {
            return Err(Error::field("effective_date", "a customer's change takes effect today or from the next period"));
        }
        for (i, r) in wanted.iter_mut().enumerate() {
            let pid = id(r, "plan").unwrap_or_default();
            if let Some(held) = before.plans.iter().find(|p| p.plan == pid) {
                // Kept at the price agreed for it.
                if let Some(agreed) = held.agreed {
                    r.insert("price".into(), money(agreed));
                }
                continue;
            }
            let plan = get(hc.kernel, hc.ctx, hc.tx, "SubscriptionPlan", pid).await?;
            if !b(&plan, "offered_to_customers") {
                return Err(Error::Validation(vec![FieldError::new("plan", "is not a plan customers may choose").in_row("plans", i)]));
            }
        }
        let recent: i64 =
            sqlx::query_scalar("select count(*) from fin_customer_change where tenant_id = $1 and subscription_id = $2 and at > now() - interval '1 day'")
                .bind(hc.ctx.tenant)
                .bind(sid)
                .fetch_one(&mut **hc.tx)
                .await?;
        if recent >= CUSTOMER_CHANGES_A_DAY {
            return Err(Error::invalid("plans change at most five times a day: try again tomorrow"));
        }
        sqlx::query("insert into fin_customer_change (tenant_id, subscription_id) values ($1, $2)").bind(hc.ctx.tenant).bind(sid).execute(&mut **hc.tx).await?;
    }
    let errors = plan_problems(hc, &wanted, "plans").await?;
    if !errors.is_empty() {
        return Err(Error::Validation(errors));
    }
    if params.get("when").and_then(Value::as_str) == Some("Next Period") {
        let ns = next_start(hc.tx, hc.ctx.tenant, &before).await?;
        let earliest = ns.max(before.next_boundary(today));
        let from = match effective {
            Some(e) => period_start_on_or_after(&before, ns, e.max(earliest)),
            None => earliest,
        };
        let key = |rows: &[Doc]| {
            let mut v: Vec<(String, String, String)> = rows
                .iter()
                .map(|r| {
                    (
                        s(r, "plan").unwrap_or_default().to_string(),
                        d(r, "qty").normalize().to_string(),
                        opt_dec(r, "price").map(|p| p.normalize().to_string()).unwrap_or_default(),
                    )
                })
                .collect();
            v.sort();
            v
        };
        if key(&wanted) == key(&rows(doc, "plans")) {
            clear_pending(hc.kernel, hc.ctx, hc.tx, sid).await?;
            out.insert("pending_from".into(), Value::Null);
        } else {
            hc.kernel.set_child_rows_tx(&sys(hc.ctx), hc.tx, "Subscription", "pending_plans", sid, wanted).await?;
            let mut v = Doc::new();
            v.insert("pending_from".into(), json!(from.to_string()));
            hc.kernel.set_values_tx(&sys(hc.ctx), hc.tx, "Subscription", sid, v).await?;
            out.insert("pending_from".into(), json!(from.to_string()));
        }
        return Ok(vec![]);
    }
    let from = effective.unwrap_or(today);
    if from > today {
        return Err(Error::field("effective_date", "plan changes take effect today or on an earlier date"));
    }
    if from < before.start {
        return Err(Error::field("effective_date", "is before the subscription starts"));
    }
    clear_pending(hc.kernel, hc.ctx, hc.tx, sid).await?;
    out.insert("pending_from".into(), Value::Null);
    let mut patch = Doc::new();
    patch.insert("plans".into(), Value::Array(wanted.into_iter().map(Value::Object).collect()));
    let updated = hc.kernel.update_tx(&elevated(hc.ctx), hc.tx, "Subscription", sid, patch, None).await?;
    let after = load(hc.kernel, hc.ctx, hc.tx, &updated).await?;
    let mut deltas: BTreeMap<Uuid, (PlanLine, Decimal)> = BTreeMap::new();
    for p in &before.plans {
        deltas.insert(p.plan, (p.clone(), -p.qty));
    }
    for p in &after.plans {
        let e = deltas.entry(p.plan).or_insert((p.clone(), Decimal::ZERO));
        e.1 += p.qty;
        e.0 = p.clone();
    }
    let deltas: Vec<(PlanLine, Decimal)> = deltas.into_values().filter(|(_, q)| !q.is_zero()).collect();
    record_change(hc.tx, hc.ctx.tenant, sid, from, monthly(&before.plans), monthly(&after.plans)).await?;
    adjust(hc.kernel, hc.ctx, hc.tx, &after, from, None, &deltas).await
}

/// The pause's fields and a waiting change cleared.
async fn clear_pause(k: &Kernel, ctx: &Ctx, tx: &mut Tx, sid: Uuid) -> Result<()> {
    let mut v = Doc::new();
    v.insert("paused_from".into(), Value::Null);
    v.insert("resume_on".into(), Value::Null);
    v.insert("paused_by_staff".into(), json!(false));
    k.set_values_tx(&sys(ctx), tx, "Subscription", sid, v).await
}

/// `cancel_subscription {at_period_end?, date?, reason?}`: nothing billed after the last day; invoiced days after it
/// credited. A customer cancels only at the period end. A waiting change and a pause are cleared; a paused
/// subscription's last day is the day before its pause, whose days were credited already.
async fn cancel(hc: &mut HookCtx<'_>, doc: &Doc, params: &Value) -> Result<Vec<Uuid>> {
    let sid = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
    let today = hc.ctx.today();
    let s = load(hc.kernel, hc.ctx, hc.tx, doc).await?;
    if s.cancellation.is_some() {
        return Err(Error::invalid("this subscription is already cancelled"));
    }
    let given = date_param(params, "date")?;
    let mut at_period_end = params.get("at_period_end").and_then(Value::as_bool).unwrap_or(false);
    if hc.ctx.outside {
        if given.is_some() {
            return Err(Error::field("date", "a customer cancels at the end of the period"));
        }
        at_period_end = true;
    }
    let mut on = if at_period_end {
        if today < s.billing_start { s.billing_start - Duration::days(1) } else { s.next_boundary(today) - Duration::days(1) }
    } else {
        given.unwrap_or(today)
    };
    if on > today && !at_period_end {
        return Err(Error::field("date", "an immediate cancellation cannot be in the future (cancel at the period end instead)"));
    }
    on = on.max(s.start - Duration::days(1));
    if let Some(pf) = s.paused_from {
        on = on.min(pf - Duration::days(1));
    }
    let mut v = Doc::new();
    v.insert("cancellation_date".into(), json!(on.to_string()));
    v.insert("cancel_at_period_end".into(), json!(at_period_end));
    v.insert("cancelled_by_staff".into(), json!(!hc.ctx.outside));
    if let Some(r) = params.get("reason").and_then(Value::as_str).filter(|r| !r.trim().is_empty()) {
        v.insert("cancellation_reason".into(), json!(r.chars().take(2000).collect::<String>()));
    }
    hc.kernel.set_values_tx(&sys(hc.ctx), hc.tx, "Subscription", sid, v).await?;
    clear_pending(hc.kernel, hc.ctx, hc.tx, sid).await?;
    clear_pause(hc.kernel, hc.ctx, hc.tx, sid).await?;
    let deltas: Vec<(PlanLine, Decimal)> = s.plans.iter().map(|p| (p.clone(), -p.qty)).collect();
    // Days from the pause on were credited by the pause: only those before it are credited here.
    let upto = s.paused_from.map(|pf| pf - Duration::days(1));
    if upto.is_some_and(|u| u <= on) {
        return Ok(vec![]);
    }
    adjust(hc.kernel, hc.ctx, hc.tx, &s, on + Duration::days(1), upto, &deltas).await
}

/// `keep_subscription`: a cancellation at the period end that has not taken effect is withdrawn, and the periods it
/// credited are invoiced again.
async fn keep(hc: &mut HookCtx<'_>, doc: &Doc) -> Result<Vec<Uuid>> {
    let sid = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
    let today = hc.ctx.today();
    let s = load(hc.kernel, hc.ctx, hc.tx, doc).await?;
    let Some(c) = s.cancellation.filter(|c| s.at_period_end && *c >= today) else {
        return Err(Error::invalid("only a cancellation at the period end that has not taken effect can be withdrawn"));
    };
    if hc.ctx.outside && b(doc, "cancelled_by_staff") {
        return Err(Error::Forbidden("a cancellation the workspace set is withdrawn by the workspace".into()));
    }
    let mut v = Doc::new();
    v.insert("cancellation_date".into(), Value::Null);
    v.insert("cancel_at_period_end".into(), json!(false));
    v.insert("cancellation_reason".into(), Value::Null);
    v.insert("cancelled_by_staff".into(), json!(false));
    hc.kernel.set_values_tx(&sys(hc.ctx), hc.tx, "Subscription", sid, v).await?;
    let fresh = hc.kernel.get_tx(&sys(hc.ctx), hc.tx, "Subscription", sid, false).await?;
    let kept = load(hc.kernel, hc.ctx, hc.tx, &fresh).await?;
    if next_start(hc.tx, hc.ctx.tenant, &kept).await? > c + Duration::days(1) {
        let deltas: Vec<(PlanLine, Decimal)> = kept.plans.iter().map(|p| (p.clone(), p.qty)).collect();
        return adjust(hc.kernel, hc.ctx, hc.tx, &kept, c + Duration::days(1), None, &deltas).await;
    }
    Ok(vec![])
}

/// `pause {from?, resume_on?}`: nothing billed from the first day paused; invoiced days from then on credited. A
/// customer pauses only from the next period and only when every plan allows it.
async fn pause(hc: &mut HookCtx<'_>, doc: &Doc, params: &Value) -> Result<Vec<Uuid>> {
    let sid = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
    let today = hc.ctx.today();
    let s = load(hc.kernel, hc.ctx, hc.tx, doc).await?;
    if s.paused_from.is_some() {
        return Err(Error::invalid("this subscription is already paused"));
    }
    if s.cancellation.is_some_and(|c| !s.at_period_end || c < today) || s.end_date.is_some_and(|e| e < today) {
        return Err(Error::invalid("a cancelled or completed subscription is not paused"));
    }
    let ns = next_start(hc.tx, hc.ctx.tenant, &s).await?;
    let earliest = ns.max(s.next_boundary(today));
    let mut from = date_param(params, "from")?;
    if hc.ctx.outside {
        if from.is_some() {
            return Err(Error::field("from", "a customer pauses from the next period"));
        }
        if !s.plans.iter().all(|p| p.may_pause) {
            return Err(Error::invalid("these plans cannot be paused by a customer"));
        }
        from = Some(earliest);
    }
    let from = from.unwrap_or(earliest);
    if from < s.start {
        return Err(Error::field("from", "is before the subscription starts"));
    }
    let resume_on = date_param(params, "resume_on")?;
    if resume_on.is_some_and(|r| r <= from || r > from + Duration::days(366)) {
        return Err(Error::field("resume_on", "is after the pause begins and at most a year later"));
    }
    let made = if from < ns {
        let deltas: Vec<(PlanLine, Decimal)> = s.plans.iter().map(|p| (p.clone(), -p.qty)).collect();
        adjust(hc.kernel, hc.ctx, hc.tx, &s, from, None, &deltas).await?
    } else {
        vec![]
    };
    record_change(hc.tx, hc.ctx.tenant, sid, from, monthly(&s.plans), Decimal::ZERO).await?;
    let mut v = Doc::new();
    v.insert("paused_from".into(), json!(from.to_string()));
    v.insert("resume_on".into(), resume_on.map(|r| json!(r.to_string())).unwrap_or(Value::Null));
    v.insert("paused_by_staff".into(), json!(!hc.ctx.outside));
    hc.kernel.set_values_tx(&sys(hc.ctx), hc.tx, "Subscription", sid, v).await?;
    clear_pending(hc.kernel, hc.ctx, hc.tx, sid).await?;
    Ok(made)
}

/// `resume {on?}`: billed again from `on` (today; a customer resumes today). The paused span is claimed so it is never
/// billed; days the pause credited from `on` are invoiced again. Run by the daily upkeep on a scheduled `resume_on`,
/// under the subscription's lock: after the first run `paused_from` is empty, so it happens once.
async fn resume(k: &Kernel, ctx: &Ctx, tx: &mut Tx, doc: &Doc, on: Option<NaiveDate>) -> Result<Vec<Uuid>> {
    let sid = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
    let s = load(k, ctx, tx, doc).await?;
    let Some(pf) = s.paused_from else { return Err(Error::invalid("this subscription is not paused")) };
    if ctx.outside && b(doc, "paused_by_staff") {
        return Err(Error::Forbidden("a pause the workspace set is ended by the workspace".into()));
    }
    if ctx.outside && on.is_some() {
        return Err(Error::field("on", "a customer resumes today"));
    }
    let on = on.unwrap_or(ctx.today());
    if on < pf {
        return Err(Error::field("on", "is before the pause began"));
    }
    let ns = next_start(tx, ctx.tenant, &s).await?;
    // Billing may not have reached the pause yet: only the paused days are claimed; those before it are billed as
    // they come (`generate` ends a period at the claim).
    let paused = ns.max(pf);
    if on > paused {
        claim(tx, ctx.tenant, sid, paused, on - Duration::days(1), true).await?;
    }
    let mut made = vec![];
    if on < ns {
        let deltas: Vec<(PlanLine, Decimal)> = s.plans.iter().map(|p| (p.clone(), p.qty)).collect();
        made = adjust(k, ctx, tx, &s, on, None, &deltas).await?;
    }
    record_change(tx, ctx.tenant, sid, on, Decimal::ZERO, monthly(&s.plans)).await?;
    clear_pause(k, ctx, tx, sid).await?;
    Ok(made)
}

/// Bills what is due, then (once a day) carries out scheduled resumes and refreshes statuses: trial ends, completion,
/// cancellation at the period end, invoices past due.
pub async fn upkeep(k: &Kernel, ctx: &Ctx) -> Result<()> {
    let today = ctx.today();
    let mut tx = k.db.tenant_tx(ctx.tenant).await?;
    let due: Vec<Uuid> = sqlx::query_scalar(
        "select id from e_subscription where tenant_id = $1 and next_invoice_date <= $2 and status is not null \
             order by next_invoice_date, id limit 200",
    )
    .bind(ctx.tenant)
    .bind(today)
    .fetch_all(&mut *tx)
    .await?;
    let daily = claim_daily(&mut tx, ctx.tenant, "subscriptions", today).await?;
    tx.commit().await?;
    for sid in due {
        let mut tx = k.db.tenant_tx(ctx.tenant).await?;
        let run = async {
            let doc = k.get_tx(&sys(ctx), &mut tx, "Subscription", sid, true).await?;
            generate(k, ctx, &mut tx, &doc, today).await?;
            refresh(k, ctx, &mut tx, sid).await
        }
        .await;
        match run {
            Ok(_) => tx.commit().await?,
            Err(e) => {
                tx.rollback().await?;
                tracing::warn!(tenant = %ctx.tenant, subscription = %sid, "subscription billing failed: {e}");
            }
        }
    }
    if daily {
        let mut tx = k.db.tenant_tx(ctx.tenant).await?;
        let resuming: Vec<Uuid> =
            sqlx::query_scalar("select id from e_subscription where tenant_id = $1 and paused_from is not null and resume_on <= $2 order by resume_on, id")
                .bind(ctx.tenant)
                .bind(today)
                .fetch_all(&mut *tx)
                .await?;
        tx.commit().await?;
        for sid in resuming {
            let mut tx = k.db.tenant_tx(ctx.tenant).await?;
            let run = async {
                let doc = k.get_tx(&sys(ctx), &mut tx, "Subscription", sid, true).await?;
                // Read under the lock: a resume that already ran left nothing to resume.
                let Some(on) = opt_date(&doc, "resume_on").filter(|_| opt_date(&doc, "paused_from").is_some()) else { return Ok(()) };
                resume(k, ctx, &mut tx, &doc, Some(on)).await?;
                refresh(k, ctx, &mut tx, sid).await.map(|_| ())
            }
            .await;
            match run {
                Ok(()) => tx.commit().await?,
                Err(e) => {
                    tx.rollback().await?;
                    tracing::warn!(tenant = %ctx.tenant, subscription = %sid, "scheduled resume failed: {e}");
                }
            }
        }
        if let Err(e) = ending_notices(k, ctx).await {
            tracing::warn!(tenant = %ctx.tenant, "subscription ending notices failed: {e}");
        }
        let mut tx = k.db.tenant_tx(ctx.tenant).await?;
        let live: Vec<Uuid> = sqlx::query_scalar("select id from e_subscription where tenant_id = $1 and status not in ('Cancelled', 'Completed')")
            .bind(ctx.tenant)
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        for sid in live {
            let mut tx = k.db.tenant_tx(ctx.tenant).await?;
            match refresh(k, ctx, &mut tx, sid).await {
                Ok(_) => tx.commit().await?,
                Err(e) => {
                    tx.rollback().await?;
                    tracing::warn!(tenant = %ctx.tenant, subscription = %sid, "subscription status refresh failed: {e}");
                }
            }
        }
    }
    Ok(())
}

/// Once for each end date, its Renewal Notice days before it: `finance.subscription_ending`, raised under the
/// subscription's row lock in the transaction that records `ending_notified_for` (a compare and set read under the
/// lock, the only guard: a second run, or a second replica, finds the date already told; a moved end date is told again).
async fn ending_notices(k: &Kernel, ctx: &Ctx) -> Result<()> {
    let today = ctx.today();
    let mut tx = k.db.tenant_tx(ctx.tenant).await?;
    let ending: Vec<Uuid> = sqlx::query_scalar(
        "select id from e_subscription where tenant_id = $1 and end_date is not null and status not in ('Cancelled', 'Completed') \
         and coalesce(renewal_notice_days, 0) > 0 and end_date - renewal_notice_days::int <= $2 order by end_date, id",
    )
    .bind(ctx.tenant)
    .bind(today)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    for sid in ending {
        let mut tx = k.db.tenant_tx(ctx.tenant).await?;
        let run = async {
            let doc = k.get_tx(&sys(ctx), &mut tx, "Subscription", sid, true).await?;
            let Some(end) = opt_date(&doc, "end_date") else { return Ok(()) };
            let days = crate::common::int(&doc, "renewal_notice_days");
            if days <= 0 || opt_date(&doc, "ending_notified_for") == Some(end) || end - Duration::days(days) > today {
                return Ok(());
            }
            let s = load(k, ctx, &mut tx, &doc).await?;
            let payload = json!({"subscription": sid, "number": s.number, "customer": s.customer, "company": s.company, "end_date": end.to_string(),
                                 "currency": s.currency, "mrr": monthly(&s.plans).normalize().to_string()});
            ferrum_kernel::outbox::enqueue(&mut tx, ctx.tenant, "finance.subscription_ending", Some("Subscription"), Some(sid), payload).await?;
            let mut v = Doc::new();
            v.insert("ending_notified_for".into(), json!(end.to_string()));
            k.set_values_tx(&sys(ctx), &mut tx, "Subscription", sid, v).await
        }
        .await;
        match run {
            Ok(()) => tx.commit().await?,
            Err(e) => {
                tx.rollback().await?;
                tracing::warn!(tenant = %ctx.tenant, subscription = %sid, "subscription ending notice failed: {e}");
            }
        }
    }
    Ok(())
}
