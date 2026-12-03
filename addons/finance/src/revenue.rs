//! Revenue contracts (erp-15, docs/revenue-contracts.md): a contract with a customer, its transaction price allocated
//! to its performance obligations by their standalone selling prices. Invoice lines that name the contract are billing:
//! they book to the contract's liability. Revenue is recognised per obligation as it is satisfied (over a period by the
//! day, or at a point in time), and what is earned ahead of billing is a contract asset. Billed is counted from the
//! invoices under the contract's row lock, never kept as a running total.

use crate::common::installed;
use async_trait::async_trait;
use chrono::{Datelike, Duration, NaiveDate};
use ferrum_app_erp::ledger::{self, Entry, Line};
use ferrum_domain::util::{Company, company, d, id, money, round, rows, s, sys};
use ferrum_kernel::{Ctx, Doc, DocHook, Error, FieldError, HookCtx, Kernel, Result, Tx};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

const ENTITY: &str = "RevenueContract";

/// `total` allocated in proportion to `prices`, each part at `p` decimals; the last takes what rounding left, so the
/// parts add up to the total exactly.
pub fn allocate(total: Decimal, prices: &[Decimal], p: u32) -> Vec<Decimal> {
    let sum: Decimal = prices.iter().sum();
    let mut used = Decimal::ZERO;
    prices
        .iter()
        .enumerate()
        .map(|(i, sp)| {
            if i + 1 == prices.len() {
                total - used
            } else {
                let part = if sum.is_zero() { Decimal::ZERO } else { round(total * sp / sum, p) };
                used += part;
                part
            }
        })
        .collect()
}

/// What an obligation has earned through `through` (erp-16 8.1): over time, by the day from its start (or the day after
/// its last prospective change, from what it had then) to its end; at a point in time, all of it once satisfied on or
/// before that day; by progress, its share at the progress reported on or before that day; taken out, what it had.
pub fn earned_by(o: &Doc, through: NaiveDate, p: u32) -> Decimal {
    let amount = d(o, "allocated_amount");
    if o.get("removed").and_then(Value::as_bool).unwrap_or(false) {
        return d(o, "recognised");
    }
    match s(o, "method") {
        Some("Point in Time") => match day(o, "satisfied_on") {
            Some(on) if on <= through => amount,
            _ => Decimal::ZERO,
        },
        Some("By Progress") => match day(o, "progress_on") {
            Some(on) if on <= through => round(amount * d(o, "progress_percent") / Decimal::ONE_HUNDRED, p),
            _ => d(o, "recognised"),
        },
        _ => match (day(o, "start_date"), day(o, "end_date")) {
            (Some(start), Some(end)) => {
                let base = d(o, "base_amount");
                let from = day(o, "base_date").map_or(start, |b| start.max(b + Duration::days(1)));
                if from > end {
                    // Everything after the change was its last day: all of it.
                    return if through >= from.min(end) { amount } else { base };
                }
                base + ferrum_app_erp::deferred::earned(amount - base, from, end, through, p)
            }
            _ => Decimal::ZERO,
        },
    }
}

/// A change's new allocation (erp-16 8.2) over `rows` (the obligations as changed; removed ones marked): catch-up
/// spreads the whole price over the live ones by standalone price; prospective keeps what each recognised and spreads
/// the rest by each one's unsatisfied share of its standalone price, setting each over-time one's base on the day
/// before the change. Answers the rows with their allocation.
pub fn reallocate(mut rows: Vec<Doc>, price: Decimal, catch_up: bool, before: NaiveDate, p: u32) -> Result<Vec<Doc>> {
    let live: Vec<usize> = (0..rows.len()).filter(|&i| !rows[i].get("removed").and_then(Value::as_bool).unwrap_or(false)).collect();
    if catch_up {
        let parts = allocate(price, &live.iter().map(|&i| d(&rows[i], "standalone_price")).collect::<Vec<_>>(), p);
        for (&i, part) in live.iter().zip(parts) {
            rows[i].insert("allocated_amount".into(), money(part));
        }
        return Ok(rows);
    }
    let rest = price - rows.iter().map(|o| d(o, "recognised")).sum::<Decimal>();
    let weights: Vec<Decimal> = live
        .iter()
        .map(|&i| {
            let (sp, done, allocated) = (d(&rows[i], "standalone_price"), d(&rows[i], "recognised"), d(&rows[i], "allocated_amount"));
            if allocated.is_zero() { sp } else { (sp * (Decimal::ONE - done / allocated)).max(Decimal::ZERO) }
        })
        .collect();
    if weights.iter().sum::<Decimal>().is_zero() {
        if rest.is_zero() {
            return Ok(rows);
        }
        return Err(Error::invalid("nothing is left to allocate the change to"));
    }
    for (&i, share) in live.iter().zip(allocate(rest, &weights, p)) {
        let done = d(&rows[i], "recognised");
        rows[i].insert("allocated_amount".into(), money(done + share));
        if s(&rows[i], "method").is_none_or(|m| m == "Over Time") {
            rows[i].insert("base_amount".into(), money(done));
            rows[i].insert("base_date".into(), json!(before.to_string()));
        }
    }
    Ok(rows)
}

fn day(doc: &Doc, k: &str) -> Option<NaiveDate> {
    s(doc, k).and_then(|v| v.get(..10)).and_then(|v| v.parse().ok())
}

/// The contract, locked, refused unless submitted and Active.
async fn active(k: &Kernel, ctx: &Ctx, tx: &mut Tx, contract: Uuid) -> Result<Doc> {
    let c = k.get_tx(&sys(ctx), tx, ENTITY, contract, true).await?;
    if c.get("docstatus").and_then(Value::as_i64) != Some(1) || s(&c, "status") != Some("Active") {
        return Err(Error::invalid(format!("revenue contract {} is not active", s(&c, "number").unwrap_or_default())));
    }
    Ok(c)
}

/// Recognises contract `contract` through `through` (I1: what is due is worked out from what each obligation has
/// recognised, under the contract's row lock, in the transaction that posts). Answers the amount and each
/// obligation's part, by its line number.
pub async fn recognise(k: &Kernel, ctx: &Ctx, tx: &mut Tx, contract: Uuid, through: NaiveDate) -> Result<(Decimal, Vec<(usize, Decimal)>)> {
    if through > ctx.today() {
        return Err(Error::field("through", "is a day to come"));
    }
    let c = active(k, ctx, tx, contract).await?;
    let co = company(k, &sys(ctx), tx, id(&c, "company").unwrap_or_default()).await?;
    let liability = id(&c, "contract_liability_account").ok_or_else(|| Error::field("contract_liability_account", "is required"))?;
    let mut entry = Entry::new(co.id, through, ENTITY, contract, s(&c, "number").map(str::to_string));
    entry.memo = Some(format!("Revenue recognised through {through}"));
    let (mut total, mut parts, mut recognised) = (Decimal::ZERO, Vec::new(), Decimal::ZERO);
    for (i, o) in rows(&c, "obligations").iter().enumerate() {
        let due = earned_by(o, through, co.precision) - d(o, "recognised");
        let mut now = d(o, "recognised");
        if !due.is_zero() {
            let income = id(o, "income_account").ok_or_else(|| Error::field("income_account", "is required"))?;
            entry.lines.push(Line::new(liability, due, &co.currency_code));
            entry.lines.push(Line::new(income, -due, &co.currency_code).cost_center(id(o, "cost_center")));
            now += due;
            let mut v = Doc::new();
            v.insert("recognised".into(), money(now));
            v.insert("recognised_through".into(), json!(through.to_string()));
            let line = id(o, "id").ok_or_else(|| Error::internal("an obligation without its id"))?;
            k.set_child_values_tx(&sys(ctx), tx, ENTITY, "obligations", line, v).await?;
            total += due;
            parts.push((i + 1, due));
        }
        recognised += now;
    }
    if !entry.lines.is_empty() {
        ledger::post(tx, ctx, entry, co.precision).await?;
    }
    settle(k, ctx, tx, &c, &co, Some(recognised), None, through).await?;
    Ok((total, parts))
}

/// Writes what is recognised and billed (each when given) and keeps the contract asset at what is earned beyond billing
/// (posting the change between the asset and the liability on `on`), and the status.
#[allow(clippy::too_many_arguments)]
async fn settle(k: &Kernel, ctx: &Ctx, tx: &mut Tx, c: &Doc, co: &Company, recognised: Option<Decimal>, billed: Option<Decimal>, on: NaiveDate) -> Result<()> {
    let cid = id(c, "id").ok_or_else(|| Error::internal("a contract without its id"))?;
    let recognised = recognised.unwrap_or_else(|| d(c, "recognised_amount"));
    let billed = billed.unwrap_or_else(|| d(c, "billed_amount"));
    let target = (recognised - billed).max(Decimal::ZERO);
    let change = target - d(c, "asset_amount");
    if !change.is_zero() {
        let asset = id(c, "contract_asset_account").ok_or_else(|| Error::field("contract_asset_account", "is required"))?;
        let liability = id(c, "contract_liability_account").ok_or_else(|| Error::field("contract_liability_account", "is required"))?;
        let mut entry = Entry::new(co.id, on, ENTITY, cid, s(c, "number").map(str::to_string));
        entry.memo = Some("Contract asset: revenue earned ahead of billing".into());
        entry.lines.push(Line::new(asset, change, &co.currency_code));
        entry.lines.push(Line::new(liability, -change, &co.currency_code));
        ledger::post(tx, ctx, entry, co.precision).await?;
    }
    let price = d(c, "transaction_price");
    let status = if recognised == price && billed == price { "Completed" } else { "Active" };
    let mut v = Doc::new();
    v.insert("recognised_amount".into(), money(recognised));
    v.insert("billed_amount".into(), money(billed));
    v.insert("asset_amount".into(), money(target));
    v.insert("status".into(), json!(status));
    k.set_values_tx(&sys(ctx), tx, ENTITY, cid, v).await
}

/// What the submitted sales invoices other than `except` bill under the contract (I4: counted, never kept as a running
/// total).
async fn billed(ctx: &Ctx, tx: &mut Tx, contract: Uuid, except: Uuid) -> Result<Decimal> {
    let ent = ctx.schema.entity("SalesInvoice").ok_or_else(|| Error::invalid("selling is not installed here"))?;
    let lines = ent.children.get("items").map(|c| c.table.clone()).ok_or_else(|| Error::internal("sales invoice lines"))?;
    let q = ferrum_kernel::ddl::q;
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "select coalesce(sum(coalesce(l.base_net_amount, l.net_amount)), 0) from {} i join {} l on l.tenant_id = i.tenant_id and l.parent_id = i.id \
         where i.tenant_id = $1 and i.docstatus = 1 and i.id <> $3 and l.fin_revenue_contract = $2",
        q(&ent.table),
        q(&lines)
    )))
    .bind(ctx.tenant)
    .bind(contract)
    .bind(except)
    .fetch_one(&mut **tx)
    .await?)
}

/// Each contract `invoice` bills, in id order (several contracts on one invoice lock in one order).
fn contracts_of(invoice: &Doc) -> BTreeSet<Uuid> {
    rows(invoice, "items").iter().filter_map(|r| id(r, "fin_revenue_contract")).collect()
}

/// The invoice's billing under each of its contracts changed: `submitting` counts its own lines, cancelling leaves them
/// out. A submit that brings billed above the contract's price is refused.
async fn billing_changed(k: &Kernel, ctx: &Ctx, tx: &mut Tx, invoice: &Doc, submitting: bool) -> Result<()> {
    let inv = id(invoice, "id").ok_or_else(|| Error::internal("an invoice without its id"))?;
    let on = day(invoice, "posting_date").unwrap_or_else(|| ctx.today());
    for contract in contracts_of(invoice) {
        let c = k.get_tx(&sys(ctx), tx, ENTITY, contract, true).await?;
        let co = company(k, &sys(ctx), tx, id(&c, "company").unwrap_or_default()).await?;
        let mut total = billed(ctx, tx, contract, inv).await?;
        if submitting {
            let rate = d(invoice, "conversion_rate");
            let rate = if rate.is_zero() { Decimal::ONE } else { rate };
            for r in rows(invoice, "items").iter().filter(|r| id(r, "fin_revenue_contract") == Some(contract)) {
                total += if r.get("base_net_amount").is_some_and(|v| !v.is_null()) {
                    d(r, "base_net_amount")
                } else {
                    round(d(r, "net_amount") * rate, co.precision)
                };
            }
            let price = d(&c, "transaction_price");
            if total > price + Decimal::new(5, 3) {
                return Err(Error::invalid(format!("the contract's price is {}; this would bring what is billed to {}", price.normalize(), total.normalize())));
            }
        }
        settle(k, ctx, tx, &c, &co, None, Some(total), on).await?;
    }
    Ok(())
}

/// The revenue contract document.
pub struct ContractHook;

#[async_trait]
impl DocHook for ContractHook {
    async fn before_validate(&self, hc: &mut HookCtx<'_>, doc: &mut Doc) -> Result<()> {
        if doc.get("docstatus").and_then(Value::as_i64).unwrap_or(0) != 0 {
            return Ok(());
        }
        let Some(cid) = id(doc, "company") else { return Ok(()) };
        let co = company(hc.kernel, &sys(hc.ctx), hc.tx, cid).await?;
        if id(doc, "contract_liability_account").is_none()
            && let Some(a) = co.account("default_deferred_revenue_account")
        {
            doc.insert("contract_liability_account".into(), json!(a));
        }
        let prices: Vec<Decimal> = rows(doc, "obligations").iter().map(|o| d(o, "standalone_price")).collect();
        let parts = allocate(d(doc, "transaction_price"), &prices, co.precision);
        if let Some(Value::Array(obligations)) = doc.get_mut("obligations") {
            for (o, part) in obligations.iter_mut().zip(parts) {
                o["allocated_amount"] = money(part);
            }
        }
        doc.insert("status".into(), json!("Draft"));
        Ok(())
    }

    async fn validate(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        let mut errors = Vec::new();
        let obligations = rows(doc, "obligations");
        if obligations.iter().map(|o| d(o, "standalone_price")).sum::<Decimal>() <= Decimal::ZERO {
            errors.push(FieldError::new("obligations", "give the obligations standalone selling prices above zero"));
        }
        for (i, o) in obligations.iter().enumerate() {
            if s(o, "method") != Some("Point in Time")
                && let (Some(start), Some(end)) = (day(o, "start_date"), day(o, "end_date"))
                && end < start
            {
                errors.push(FieldError::new("end_date", "is before the start").in_row("obligations", i));
            }
        }
        let cid = id(doc, "company");
        let mut accounts: Vec<(String, Uuid)> =
            ["contract_liability_account", "contract_asset_account"].iter().filter_map(|f| Some((f.to_string(), id(doc, f)?))).collect();
        accounts.extend(obligations.iter().filter_map(|o| Some(("income_account".to_string(), id(o, "income_account")?))));
        for (field, a) in accounts {
            let of: Option<Uuid> = sqlx::query_scalar("select company from e_account where tenant_id = $1 and id = $2")
                .bind(hc.ctx.tenant)
                .bind(a)
                .fetch_optional(&mut **hc.tx)
                .await?
                .flatten();
            if of != cid {
                errors.push(FieldError::new(field, "is an account of another company"));
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(Error::Validation(errors)) }
    }

    async fn on_submit(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        let cid = id(doc, "id").ok_or_else(|| Error::internal("a contract without its id"))?;
        let mut v = Doc::new();
        v.insert("status".into(), json!("Active"));
        hc.kernel.set_values_tx(&sys(hc.ctx), hc.tx, ENTITY, cid, v).await
    }

    async fn before_cancel(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        let cid = id(doc, "id").ok_or_else(|| Error::internal("a contract without its id"))?;
        if billed_lines(hc.ctx, hc.tx, cid).await? {
            return Err(Error::invalid("submitted sales invoices bill this contract: cancel them first"));
        }
        Ok(())
    }

    async fn on_cancel(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        let cid = id(doc, "id").ok_or_else(|| Error::internal("a contract without its id"))?;
        let co = company(hc.kernel, &sys(hc.ctx), hc.tx, id(doc, "company").unwrap_or_default()).await?;
        ledger::reverse(hc.tx, hc.ctx, ENTITY, cid, hc.ctx.today(), co.precision).await?;
        let mut v = Doc::new();
        v.insert("status".into(), json!("Cancelled"));
        hc.kernel.set_values_tx(&sys(hc.ctx), hc.tx, ENTITY, cid, v).await
    }

    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        let cid = id(doc, "id").ok_or_else(|| Error::internal("a contract without its id"))?;
        let yesterday = hc.ctx.today() - Duration::days(1);
        match name {
            "recognise" => {
                let through = date_param(params, "through")?.unwrap_or(yesterday);
                let (amount, parts) = recognise(hc.kernel, hc.ctx, hc.tx, cid, through).await?;
                let parts: Vec<Value> = parts.into_iter().map(|(line, a)| json!({"line": line, "amount": money(a)})).collect();
                Ok(Some(json!({"recognised": money(amount), "through": through.to_string(), "obligations": parts})))
            }
            "satisfy" => {
                let on = date_param(params, "on")?.unwrap_or(hc.ctx.today());
                if on > hc.ctx.today() {
                    return Err(Error::field("on", "is a day to come"));
                }
                let line = params.get("line").and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(0);
                let c = active(hc.kernel, hc.ctx, hc.tx, cid).await?;
                let obligations = rows(&c, "obligations");
                let o = usize::try_from(line)
                    .ok()
                    .and_then(|l| obligations.get(l.wrapping_sub(1)))
                    .ok_or_else(|| Error::field("line", "is not an obligation of this contract"))?;
                if s(o, "method") != Some("Point in Time") {
                    return Err(Error::field("line", "is satisfied over time, not on a day"));
                }
                if s(o, "satisfied_on").is_some() {
                    return Err(Error::field("line", "is satisfied already"));
                }
                let mut v = Doc::new();
                v.insert("satisfied_on".into(), json!(on.to_string()));
                hc.kernel.set_child_values_tx(&sys(hc.ctx), hc.tx, ENTITY, "obligations", id(o, "id").unwrap_or_default(), v).await?;
                let (amount, _) = recognise(hc.kernel, hc.ctx, hc.tx, cid, on).await?;
                Ok(Some(json!({"line": line, "satisfied_on": on.to_string(), "recognised": money(amount)})))
            }
            "set_progress" => set_progress(hc, cid, params).await.map(Some),
            "modify" => modify(hc, cid, params).await.map(Some),
            _ => Ok(None),
        }
    }
}

fn number_param(params: &Value, k: &str) -> Result<Option<Decimal>> {
    match params.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(v)) if v.trim().is_empty() => Ok(None),
        Some(v) => {
            let text = v.as_str().map_or_else(|| v.to_string(), str::to_string);
            text.trim().parse::<Decimal>().map(Some).map_err(|_| Error::field(k, "is not a number"))
        }
    }
}

/// `set_progress {line, percent, on?}`: a by-progress obligation's percent complete as of a day, then its revenue
/// recognised through that day (less, when progress was lowered).
async fn set_progress(hc: &mut HookCtx<'_>, cid: Uuid, params: &Value) -> Result<Value> {
    let on = date_param(params, "on")?.unwrap_or(hc.ctx.today());
    if on > hc.ctx.today() {
        return Err(Error::field("on", "is a day to come"));
    }
    let percent = number_param(params, "percent")?.ok_or_else(|| Error::field("percent", "is required"))?;
    if percent < Decimal::ZERO || percent > Decimal::ONE_HUNDRED {
        return Err(Error::field("percent", "is 0 to 100"));
    }
    let line = params.get("line").and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(0);
    let c = active(hc.kernel, hc.ctx, hc.tx, cid).await?;
    let obligations = rows(&c, "obligations");
    let o = usize::try_from(line)
        .ok()
        .and_then(|l| obligations.get(l.wrapping_sub(1)))
        .ok_or_else(|| Error::field("line", "is not an obligation of this contract"))?;
    if s(o, "method") != Some("By Progress") || o.get("removed").and_then(Value::as_bool).unwrap_or(false) {
        return Err(Error::field("line", "is not recognised by progress"));
    }
    if day(o, "progress_on").is_some_and(|last| on < last) {
        return Err(Error::field("on", "is before the progress last reported"));
    }
    let mut v = Doc::new();
    v.insert("progress_percent".into(), money(percent));
    v.insert("progress_on".into(), json!(on.to_string()));
    hc.kernel.set_child_values_tx(&sys(hc.ctx), hc.tx, ENTITY, "obligations", id(o, "id").unwrap_or_default(), v).await?;
    let (amount, _) = recognise(hc.kernel, hc.ctx, hc.tx, cid, on).await?;
    Ok(json!({"line": line, "percent": money(percent), "recognised": money(amount)}))
}

/// Keys an obligation of `modify` may carry (anything else is refused).
const OBLIGATION_KEYS: &[&str] = &["line", "obligation", "standalone_price", "method", "start_date", "end_date", "income_account", "cost_center", "item"];

/// `modify {treatment, transaction_price?, obligations?, remove?, reason, on?}` (erp-16 7, 8.2): a submitted contract's
/// new price and obligations, allocated by the treatment, the change kept in its history, its effect through the day
/// in the ledger; all in one transaction under the contract's row lock.
async fn modify(hc: &mut HookCtx<'_>, cid: Uuid, params: &Value) -> Result<Value> {
    let today = hc.ctx.today();
    let on = date_param(params, "on")?.unwrap_or(today);
    if on > today {
        return Err(Error::field("on", "is a day to come"));
    }
    let catch_up = match params.get("treatment").and_then(Value::as_str) {
        Some("Catch-up") => true,
        Some("Prospective") => false,
        _ => return Err(Error::field("treatment", "Prospective or Catch-up")),
    };
    let reason =
        params.get("reason").and_then(Value::as_str).map(str::trim).filter(|r| !r.is_empty()).ok_or_else(|| Error::field("reason", "say why"))?.to_string();
    let c = hc.kernel.get_tx(&sys(hc.ctx), hc.tx, ENTITY, cid, true).await?;
    if c.get("docstatus").and_then(Value::as_i64) != Some(1) || s(&c, "status") == Some("Cancelled") {
        return Err(Error::invalid("only a submitted contract that is not cancelled can change"));
    }
    let co = company(hc.kernel, &sys(hc.ctx), hc.tx, id(&c, "company").unwrap_or_default()).await?;
    let before = on - Duration::days(1);
    // Prospective: what was earned under the old terms is fixed first (I6).
    let c = if catch_up {
        c
    } else {
        if s(&c, "status") == Some("Active") {
            recognise(hc.kernel, hc.ctx, hc.tx, cid, before).await?;
        }
        hc.kernel.get_tx(&sys(hc.ctx), hc.tx, ENTITY, cid, true).await?
    };
    let old_price = d(&c, "transaction_price");
    let price = number_param(params, "transaction_price")?.unwrap_or(old_price);
    let mut obligations = rows(&c, "obligations");
    let given: Vec<Value> = match params.get("obligations") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.clone(),
        Some(Value::String(t)) if t.trim().is_empty() => vec![],
        Some(Value::String(t)) => serde_json::from_str::<Vec<Value>>(t).map_err(|e| Error::field("obligations", format!("is not a list: {e}")))?,
        Some(_) => return Err(Error::field("obligations", "is not a list")),
    };
    if given.len() > 100 {
        return Err(Error::field("obligations", "at most 100"));
    }
    let mut errors = Vec::new();
    for (i, g) in given.iter().enumerate() {
        let Some(g) = g.as_object() else {
            errors.push(FieldError::new("obligations", "is not an object").in_row("obligations", i));
            continue;
        };
        if let Some(k) = g.keys().find(|k| !OBLIGATION_KEYS.contains(&k.as_str())) {
            errors.push(FieldError::new(k.clone(), "is not a field of an obligation").in_row("obligations", i));
            continue;
        }
        let line = g.get("line").and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()));
        let target = match line {
            Some(l) => match usize::try_from(l).ok().filter(|l| (1..=obligations.len()).contains(l)) {
                Some(l) => l - 1,
                None => {
                    errors.push(FieldError::new("line", "is not an obligation of this contract").in_row("obligations", i));
                    continue;
                }
            },
            None => {
                obligations.push(Doc::new());
                obligations.len() - 1
            }
        };
        let o = &mut obligations[target];
        let had = d(o, "recognised");
        if !had.is_zero() && g.get("method").and_then(Value::as_str).is_some_and(|m| Some(m) != s(o, "method")) {
            errors.push(FieldError::new("method", "cannot change once revenue was recognised").in_row("obligations", i));
            continue;
        }
        for (k, v) in g.iter().filter(|(k, _)| k.as_str() != "line") {
            o.insert(k.clone(), v.clone());
        }
        if s(o, "method").is_none() {
            o.insert("method".into(), json!("Over Time"));
        }
        if s(o, "obligation").is_none() || id(o, "income_account").is_none() {
            errors.push(FieldError::new("obligation", "an obligation and its income account are required").in_row("obligations", i));
        }
        if s(o, "method") == Some("Over Time") {
            match (day(o, "start_date"), day(o, "end_date")) {
                (Some(start), Some(end)) if end >= start && end >= on => {}
                _ => errors
                    .push(FieldError::new("end_date", "an over-time obligation runs from its start to an end on or after the change").in_row("obligations", i)),
            }
        }
        for f in ["income_account", "cost_center"] {
            let Some(a) = id(o, f) else { continue };
            let table = if f == "income_account" { "e_account" } else { "e_cost_center" };
            let of: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("select company from {table} where tenant_id = $1 and id = $2")))
                .bind(hc.ctx.tenant)
                .bind(a)
                .fetch_optional(&mut **hc.tx)
                .await?
                .flatten();
            if of != Some(co.id) {
                errors.push(FieldError::new(f, "is not of the contract's company").in_row("obligations", i));
            }
        }
    }
    let removing: Vec<usize> = match params.get("remove").and_then(Value::as_str).filter(|r| !r.trim().is_empty()) {
        None => vec![],
        Some(r) => r
            .split(',')
            .map(|x| x.trim().parse::<usize>().map_err(|_| Error::field("remove", "give obligation numbers separated by commas")))
            .collect::<Result<_>>()?,
    };
    for l in removing {
        match obligations.get_mut(l.wrapping_sub(1)) {
            Some(o) if d(o, "recognised").is_zero() => {
                o.insert("removed".into(), json!(true));
                o.insert("allocated_amount".into(), money(Decimal::ZERO));
            }
            Some(_) => errors.push(FieldError::new("remove", format!("obligation {l} has revenue recognised: it stays"))),
            None => errors.push(FieldError::new("remove", format!("{l} is not an obligation of this contract"))),
        }
    }
    let recognised: Decimal = obligations.iter().map(|o| d(o, "recognised")).sum();
    if price < d(&c, "billed_amount") {
        errors.push(FieldError::new("transaction_price", "is below what was billed: credit what was billed beyond it first"));
    }
    if price < recognised {
        errors.push(FieldError::new("transaction_price", "is below what is already recognised"));
    }
    if !errors.is_empty() {
        return Err(Error::Validation(errors));
    }
    let obligations = reallocate(obligations, price, catch_up, before, co.precision)?;
    let child = hc.ctx.schema.entity("RevenueObligation").cloned().ok_or_else(|| Error::internal("RevenueObligation"))?;
    // Only the row's id and its own fields: the engine's row keys (`idx`, the parent's) are set by the store.
    let keep = |r: Doc| -> Doc { r.into_iter().filter(|(k, _)| k == "id" || (k != "idx" && child.field(k).is_some())).collect() };
    let stored: Vec<Doc> = obligations.into_iter().map(keep).collect();
    hc.kernel.set_child_rows_tx(&sys(hc.ctx), hc.tx, ENTITY, "obligations", cid, stored).await?;
    let mut history: Vec<Doc> = rows(&c, "modifications").into_iter().map(|r| r.into_iter().filter(|(k, _)| k != "idx").collect()).collect();
    history.push(
        json!({"changed_on": on.to_string(), "treatment": if catch_up { "Catch-up" } else { "Prospective" }, "old_price": money(old_price), "new_price": money(price), "reason": reason})
            .as_object()
            .cloned()
            .unwrap_or_default(),
    );
    hc.kernel.set_child_rows_tx(&sys(hc.ctx), hc.tx, ENTITY, "modifications", cid, history).await?;
    let mut v = Doc::new();
    v.insert("transaction_price".into(), money(price));
    v.insert("status".into(), json!("Active"));
    hc.kernel.set_values_tx(&sys(hc.ctx), hc.tx, ENTITY, cid, v).await?;
    let (amount, _) = recognise(hc.kernel, hc.ctx, hc.tx, cid, on.min(today)).await?;
    let after = hc.kernel.get_tx(&sys(hc.ctx), hc.tx, ENTITY, cid, false).await?;
    let lines: Vec<Value> =
        rows(&after, "obligations").iter().enumerate().map(|(i, o)| json!({"line": i + 1, "allocated_amount": o.get("allocated_amount")})).collect();
    Ok(json!({"transaction_price": money(price), "obligations": lines, "recognised": money(amount)}))
}

/// Whether a submitted sales invoice line names the contract (a credit note's that brings the total to zero too).
async fn billed_lines(ctx: &Ctx, tx: &mut Tx, contract: Uuid) -> Result<bool> {
    let ent = ctx.schema.entity("SalesInvoice").ok_or_else(|| Error::invalid("selling is not installed here"))?;
    let lines = ent.children.get("items").map(|c| c.table.clone()).ok_or_else(|| Error::internal("sales invoice lines"))?;
    let q = ferrum_kernel::ddl::q;
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "select exists (select 1 from {} i join {} l on l.tenant_id = i.tenant_id and l.parent_id = i.id where i.tenant_id = $1 and i.docstatus = 1 \
         and l.fin_revenue_contract = $2)",
        q(&ent.table),
        q(&lines)
    )))
    .bind(ctx.tenant)
    .bind(contract)
    .fetch_one(&mut **tx)
    .await?)
}

fn date_param(params: &Value, k: &str) -> Result<Option<NaiveDate>> {
    match params.get(k).and_then(Value::as_str).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(v) => v.get(..10).and_then(|v| v.parse().ok()).map(Some).ok_or_else(|| Error::field(k, "is not a date")),
    }
}

/// A sales invoice's lines that bill a contract.
pub struct InvoiceHook;

#[async_trait]
impl DocHook for InvoiceHook {
    async fn before_validate(&self, hc: &mut HookCtx<'_>, doc: &mut Doc) -> Result<()> {
        if !installed(hc.ctx) || doc.get("docstatus").and_then(Value::as_i64).unwrap_or(0) != 0 {
            return Ok(());
        }
        // A credit note's line bills back the contract its original line billed.
        let original = match id(doc, "return_against").filter(|_| doc.get("is_return").and_then(Value::as_bool).unwrap_or(false)) {
            Some(o) => Some(hc.kernel.get_tx(&sys(hc.ctx), hc.tx, "SalesInvoice", o, false).await?),
            None => None,
        };
        let mut liability: std::collections::HashMap<Uuid, Option<Uuid>> = std::collections::HashMap::new();
        let Some(Value::Array(items)) = doc.get_mut("items") else { return Ok(()) };
        for (i, r) in items.iter_mut().enumerate() {
            let Some(r) = r.as_object_mut() else { continue };
            if id(r, "fin_revenue_contract").is_none()
                && let (Some(o), Some(line)) = (&original, id(r, "return_line"))
                && let Some(c) = rows(o, "items").iter().find(|l| id(l, "id") == Some(line)).and_then(|l| id(l, "fin_revenue_contract"))
            {
                r.insert("fin_revenue_contract".into(), json!(c));
            }
            match id(r, "fin_revenue_contract") {
                Some(c) => {
                    if r.get("enable_deferred_revenue").and_then(Value::as_bool).unwrap_or(false) {
                        return Err(Error::Validation(vec![
                            FieldError::new("fin_revenue_contract", "a line on a revenue contract is not also deferred: the contract recognises it")
                                .in_row("items", i),
                        ]));
                    }
                    let to = match liability.get(&c) {
                        Some(a) => *a,
                        None => {
                            let a: Option<Uuid> =
                                sqlx::query_scalar("select contract_liability_account from e_revenue_contract where tenant_id = $1 and id = $2")
                                    .bind(hc.ctx.tenant)
                                    .bind(c)
                                    .fetch_optional(&mut **hc.tx)
                                    .await?
                                    .flatten();
                            liability.insert(c, a);
                            a
                        }
                    };
                    let Some(to) = to else { continue };
                    if id(r, "fin_own_income_account").is_none() && id(r, "income_account") != Some(to) {
                        let own = r.get("income_account").cloned().unwrap_or(Value::Null);
                        r.insert("fin_own_income_account".into(), own);
                    }
                    r.insert("income_account".into(), json!(to));
                }
                None => {
                    if let Some(own) = id(r, "fin_own_income_account") {
                        r.insert("income_account".into(), json!(own));
                        r.insert("fin_own_income_account".into(), Value::Null);
                    }
                }
            }
        }
        Ok(())
    }

    async fn validate(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        if !installed(hc.ctx) {
            return Ok(());
        }
        let mut errors = Vec::new();
        for (i, r) in rows(doc, "items").iter().enumerate() {
            let Some(c) = id(r, "fin_revenue_contract") else { continue };
            let row: Option<(i32, Option<String>, Option<Uuid>, Option<Uuid>)> =
                sqlx::query_as("select docstatus::int, status, company, customer from e_revenue_contract where tenant_id = $1 and id = $2")
                    .bind(hc.ctx.tenant)
                    .bind(c)
                    .fetch_optional(&mut **hc.tx)
                    .await?;
            let ok = row.is_some_and(|(ds, st, co, cu)| ds == 1 && st.as_deref() == Some("Active") && co == id(doc, "company") && cu == id(doc, "customer"));
            if !ok {
                errors.push(FieldError::new("fin_revenue_contract", "is not an active revenue contract of this company and customer").in_row("items", i));
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(Error::Validation(errors)) }
    }

    async fn on_submit(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        if !installed(hc.ctx) {
            return Ok(());
        }
        billing_changed(hc.kernel, hc.ctx, hc.tx, doc, true).await
    }

    async fn on_cancel(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        if !installed(hc.ctx) {
            return Ok(());
        }
        billing_changed(hc.kernel, hc.ctx, hc.tx, doc, false).await
    }
}

/// `finance.company.fin_recognise_contracts`: every active contract of the company recognised through a day, each on
/// its own (a savepoint): one that cannot be is left as it was and named.
pub struct CompanyRun;

#[async_trait]
impl DocHook for CompanyRun {
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        if name != "fin_recognise_contracts" || !installed(hc.ctx) {
            return Ok(None);
        }
        let cid = id(doc, "id").ok_or_else(|| Error::internal("a company without its id"))?;
        let through = date_param(params, "through")?.unwrap_or(hc.ctx.today() - Duration::days(1));
        let (n, amount, left) = recognise_all(hc.kernel, hc.ctx, hc.tx, Some(cid), through).await?;
        Ok(Some(json!({"contracts": n, "recognised": money(amount), "left": left})))
    }
}

async fn recognise_all(k: &Kernel, ctx: &Ctx, tx: &mut Tx, only: Option<Uuid>, through: NaiveDate) -> Result<(usize, Decimal, Vec<String>)> {
    let due: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        "select id, number from e_revenue_contract where tenant_id = $1 and docstatus = 1 and status = 'Active' and ($2::uuid is null or company = $2) order by id",
    )
    .bind(ctx.tenant)
    .bind(only)
    .fetch_all(&mut **tx)
    .await?;
    let (mut n, mut amount, mut left) = (0, Decimal::ZERO, Vec::new());
    for (cid, number) in due {
        sqlx::query("savepoint revenue_contract").execute(&mut **tx).await?;
        match recognise(k, ctx, tx, cid, through).await {
            Ok((a, _)) => {
                sqlx::query("release savepoint revenue_contract").execute(&mut **tx).await?;
                n += 1;
                amount += a;
            }
            Err(e) => {
                sqlx::query("rollback to savepoint revenue_contract").execute(&mut **tx).await?;
                left.push(format!("{} ({e})", number.unwrap_or_else(|| cid.to_string())));
            }
        }
    }
    Ok((n, amount, left))
}

/// Upkeep: once a day, every active contract recognised through the end of last month.
pub async fn upkeep(k: &Kernel, ctx: &Ctx) -> Result<()> {
    let today = ctx.today();
    let mut tx = k.db.tenant_tx(ctx.tenant).await?;
    if !installed(ctx) || !crate::common::claim_daily(&mut tx, ctx.tenant, "revenue_contracts", today).await? {
        return Ok(tx.rollback().await?);
    }
    let through = today.with_day(1).unwrap_or(today) - Duration::days(1);
    let (_, _, left) = recognise_all(k, ctx, &mut tx, None, through).await?;
    if !left.is_empty() {
        tracing::warn!(tenant = %ctx.tenant, "revenue contracts not recognised: {}", left.join("; "));
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    #[test]
    fn the_price_is_allocated_by_standalone_prices() {
        assert_eq!(allocate(n("100"), &[n("10"), n("10"), n("10")], 2), vec![n("33.33"), n("33.33"), n("33.34")]);
        // A discount is spread in proportion: 1,200 against 1,000 and 500.
        assert_eq!(allocate(n("1200"), &[n("1000"), n("500")], 2), vec![n("800"), n("400")]);
        assert_eq!(allocate(n("100"), &[n("1"), n("2")], 2).iter().sum::<Decimal>(), n("100"));
    }

    #[test]
    fn what_is_earned_by_method() {
        let day = |v: &str| v.parse::<NaiveDate>().unwrap();
        let over = json!({"method": "Over Time", "allocated_amount": "365", "start_date": "2026-01-01", "end_date": "2026-12-31"});
        let over = over.as_object().unwrap();
        assert_eq!(earned_by(over, day("2025-12-31"), 2), Decimal::ZERO, "before");
        assert_eq!(earned_by(over, day("2026-01-31"), 2), n("31"), "during");
        assert_eq!(earned_by(over, day("2027-03-01"), 2), n("365"), "after");
        let point = json!({"method": "Point in Time", "allocated_amount": "800", "satisfied_on": "2026-02-10"});
        let point = point.as_object().unwrap();
        assert_eq!(earned_by(point, day("2026-02-09"), 2), Decimal::ZERO);
        assert_eq!(earned_by(point, day("2026-02-10"), 2), n("800"));
        let unsatisfied = json!({"method": "Point in Time", "allocated_amount": "800"});
        assert_eq!(earned_by(unsatisfied.as_object().unwrap(), day("2030-01-01"), 2), Decimal::ZERO);
    }

    fn doc(v: Value) -> Doc {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn progress_earns_its_share() {
        let day = |v: &str| v.parse::<NaiveDate>().unwrap();
        // 400 allocated, 25% as of 1 March: 100 from that day; before it, what was recognised stays.
        let o = doc(json!({"method": "By Progress", "allocated_amount": "400", "progress_percent": "25", "progress_on": "2026-03-01", "recognised": "40"}));
        assert_eq!(earned_by(&o, day("2026-03-01"), 2), n("100"));
        assert_eq!(earned_by(&o, day("2026-02-28"), 2), n("40"));
    }

    #[test]
    fn an_over_time_obligation_with_a_base_earns_only_the_rest() {
        let day = |v: &str| v.parse::<NaiveDate>().unwrap();
        // 365 over 2026; changed on 1 April with 90 recognised and 455 allocated: from 1 April the other 365 run over
        // the 275 days left.
        let o = doc(
            json!({"method": "Over Time", "allocated_amount": "455", "base_amount": "90", "base_date": "2026-03-31", "start_date": "2026-01-01", "end_date": "2026-12-31"}),
        );
        assert_eq!(earned_by(&o, day("2026-03-31"), 2), n("90"), "nothing more before the change");
        assert_eq!(
            earned_by(&o, day("2026-04-30"), 2),
            n("90") + ferrum_app_erp::deferred::earned(n("365"), day("2026-04-01"), day("2026-12-31"), day("2026-04-30"), 2)
        );
        assert_eq!(earned_by(&o, day("2027-01-01"), 2), n("455"), "all of it by the end");
    }

    #[test]
    fn a_prospective_change_allocates_the_remainder_by_unsatisfied_price() {
        let day = |v: &str| v.parse::<NaiveDate>().unwrap();
        // Support 1,200 allocated, 300 recognised (a quarter done, so 3/4 of its 1,200 standalone price unsatisfied:
        // 900); training added at 300. New price 1,800: 1,500 left, split 900 : 300, so 1,125 and 375.
        let rows = vec![
            doc(json!({"method": "Over Time", "standalone_price": "1200", "allocated_amount": "1200", "recognised": "300"})),
            doc(json!({"method": "Point in Time", "standalone_price": "300"})),
        ];
        let out = reallocate(rows, n("1800"), false, day("2026-03-31"), 2).unwrap();
        assert_eq!((d(&out[0], "allocated_amount"), d(&out[1], "allocated_amount")), (n("1425"), n("375")), "300 kept plus 1,125");
        assert_eq!((d(&out[0], "base_amount"), s(&out[0], "base_date")), (n("300"), Some("2026-03-31")));
        assert!(out[1].get("base_amount").is_none(), "a point-in-time one takes no base");
    }

    #[test]
    fn a_catch_up_allocates_the_whole_price_again() {
        let day = |v: &str| v.parse::<NaiveDate>().unwrap();
        // 1,000 cut to 900 over 600 and 300 standalone: 600 and 300; a removed one gets nothing.
        let rows = vec![
            doc(json!({"standalone_price": "600", "allocated_amount": "666.67", "recognised": "300"})),
            doc(json!({"standalone_price": "300", "allocated_amount": "333.33"})),
            doc(json!({"standalone_price": "50", "removed": true, "allocated_amount": "0"})),
        ];
        let out = reallocate(rows, n("900"), true, day("2026-03-31"), 2).unwrap();
        assert_eq!(out.iter().map(|o| d(o, "allocated_amount")).collect::<Vec<_>>(), vec![n("600"), n("300"), n("0")]);
    }
}
