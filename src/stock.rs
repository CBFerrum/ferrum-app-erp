//! Inventory engine: append-only moves, locked balances, moving-average, FIFO or standard-cost valuation.
//!
//! Each move is valued once, from the balance state at posting time; nothing is ever re-valued
//! later (no repost cascades). Balances are locked in a fixed (item, warehouse) order so
//! concurrent postings cannot deadlock, and quantity checks happen under that lock, so stock can
//! never go negative unless the company allows it. A FIFO receipt into negative stock first covers
//! what is short at its own cost (the difference from what the shortfall left at goes to stock
//! adjustment, as a move of value alone), so the open layers always hold what the balance holds. A standard-cost item's
//! balance is always worth its quantity times the company's standard for it (`standard_cost`): each move is posted at
//! the value its document offers and the balance is then topped up or down to the standard by a move of value alone,
//! booked to the variance account the caller names (docs/standard-cost.md).

use crate::ledger::{Entry, Line};
use crate::util::{Company, round};
use chrono::{DateTime, NaiveDate, Utc};
use ferrum_kernel::{Ctx, Error, Result, Tx};
use rust_decimal::Decimal;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

#[derive(Debug, Clone, Default)]
pub struct MoveIn {
    pub item: Uuid,
    pub warehouse: Uuid,
    /// Signed: positive receives, negative issues.
    pub qty: Decimal,
    /// Incoming unit cost (company currency) for receipts; ignored for issues.
    pub rate: Option<Decimal>,
    /// Forces the move's value (used by reversals so they cancel exactly).
    pub exact_value: Option<Decimal>,
    /// FIFO: the layer to retire when reversing a receipt.
    pub reverse_layer_of: Option<Uuid>,
    pub reversal_of: Option<Uuid>,
    pub batch_no: Option<String>,
    pub serials: Vec<String>,
    pub source_line: Option<Uuid>,
    /// The move may take a disabled or expired batch: it writes stock off, sends it back to the
    /// supplier, moves it within the company or revalues it. See [`check_batches`].
    pub unusable_batch_ok: bool,
    /// Standard cost: where a difference from the standard is booked; none, the stock adjustment account.
    pub variance_account: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct Posted {
    pub move_id: Uuid,
    pub item: Uuid,
    pub warehouse: Uuid,
    pub qty: Decimal,
    pub rate: Decimal,
    /// Signed value in company currency (negative for issues).
    pub value: Decimal,
    pub source_line: Option<Uuid>,
}

/// The valuation method of a standard-cost item.
pub const STANDARD: &str = "Standard Cost";

#[derive(sqlx::FromRow, Clone)]
struct ItemInfo {
    id: Uuid,
    item_code: String,
    is_stock_item: bool,
    valuation_method: Option<String>,
    has_serial_no: bool,
    has_batch_no: bool,
}

#[derive(sqlx::FromRow)]
struct Bal {
    item_id: Uuid,
    warehouse_id: Uuid,
    qty: Decimal,
    value: Decimal,
    valuation_rate: Decimal,
}

pub fn parse_serials(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or_default().split(['\n', ',']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

/// Stock that leaves for use (sold, delivered, consumed in production) may not come from a
/// disabled batch or one past its expiry on the posting date; writing it off (a material issue),
/// sending it back to the supplier, moving it to another warehouse (quarantine, scrap), counting or
/// revaluing it, cancelling a posting and anything coming in stay allowed. Batches are the
/// stock-ops add-on's: without it there is nothing to check.
async fn check_batches(tx: &mut Tx, ctx: &Ctx, on: NaiveDate, moves: &[MoveIn], items: &HashMap<Uuid, ItemInfo>) -> Result<()> {
    let (ki, kb): (Vec<Uuid>, Vec<String>) = moves
        .iter()
        .filter(|m| m.qty < Decimal::ZERO && m.reversal_of.is_none() && !m.unusable_batch_ok)
        .filter_map(|m| Some((m.item, m.batch_no.clone().filter(|b| !b.is_empty())?)))
        .unzip();
    let Some(batch) = ctx.schema.entity("Batch").filter(|_| !ki.is_empty()) else { return Ok(()) };
    let bad: Option<(Uuid, String, Option<NaiveDate>, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select item, batch_id, expiry_date, coalesce(disabled, false) from {} where tenant_id = $1 \
         and (item, batch_id) in (select * from unnest($2::uuid[], $3::text[])) and (coalesce(disabled, false) or expiry_date < $4) \
         order by batch_id limit 1",
        ferrum_kernel::ddl::q(&batch.table)
    )))
    .bind(ctx.tenant)
    .bind(&ki)
    .bind(&kb)
    .bind(on)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((item, b, expiry, disabled)) = bad else { return Ok(()) };
    let code = items.get(&item).map_or("the item", |i| i.item_code.as_str());
    Err(Error::invalid(match (disabled, expiry) {
        (true, _) => format!("batch {b} of {code} is disabled; write it off, return it or move it to another warehouse instead"),
        (false, e) => format!(
            "batch {b} of {code} expired on {}; write it off, return it or move it to another warehouse instead",
            e.map(|e| e.to_string()).unwrap_or_default()
        ),
    }))
}

/// Locks the balance rows of `keys` in a deterministic order (creating missing ones), so
/// concurrent postings cannot deadlock. Documents that post in several steps (transfers,
/// manufacturing) call this first with every key they will touch; later locks are re-entrant.
///
/// The items' standards are locked first, shared (`FOR SHARE`, by item id): a Standard Cost Update takes them for
/// update, so a change of standard and a posting never interleave, and both take the two kinds of lock in one order.
pub async fn lock_balances(tx: &mut Tx, tenant: Uuid, company: Uuid, keys: &[(Uuid, Uuid)]) -> Result<BTreeMap<(Uuid, Uuid), (Decimal, Decimal, Decimal)>> {
    let mut keys = keys.to_vec();
    keys.sort();
    keys.dedup();
    let (ki, kw): (Vec<Uuid>, Vec<Uuid>) = keys.iter().copied().unzip();
    sqlx::query("select 1 from standard_cost where tenant_id = $1 and company_id = $2 and item_id = any($3) order by item_id for share")
        .bind(tenant)
        .bind(company)
        .bind(&ki)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "insert into stock_balance (tenant_id, item_id, warehouse_id, company_id) select $1, i, w, $2 from unnest($3::uuid[], $4::uuid[]) as t(i, w) \
         order by i, w on conflict do nothing",
    )
    .bind(tenant)
    .bind(company)
    .bind(&ki)
    .bind(&kw)
    .execute(&mut **tx)
    .await?;
    let rows: Vec<Bal> = sqlx::query_as(
        "select item_id, warehouse_id, qty, value, valuation_rate from stock_balance where tenant_id = $1 \
         and (item_id, warehouse_id) in (select * from unnest($2::uuid[], $3::uuid[])) order by item_id, warehouse_id for update",
    )
    .bind(tenant)
    .bind(&ki)
    .bind(&kw)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().map(|b| ((b.item_id, b.warehouse_id), (b.qty, b.value, b.valuation_rate))).collect())
}

#[allow(clippy::too_many_arguments)]
pub async fn post_moves(
    tx: &mut Tx,
    ctx: &Ctx,
    company: &Company,
    source_entity: &str,
    source_id: Uuid,
    posting_date: NaiveDate,
    ts: DateTime<Utc>,
    moves: Vec<MoveIn>,
    serial_out_status: &str,
) -> Result<Vec<Posted>> {
    if moves.is_empty() {
        return Ok(vec![]);
    }
    let p = company.precision;
    let item_ids: Vec<Uuid> = moves.iter().map(|m| m.item).collect();
    let items: HashMap<Uuid, ItemInfo> = sqlx::query_as::<_, ItemInfo>(
        "select id, item_code, is_stock_item, valuation_method, has_serial_no, has_batch_no from e_item where tenant_id = $1 and id = any($2)",
    )
    .bind(ctx.tenant)
    .bind(&item_ids)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|i| (i.id, i))
    .collect();
    let wh_ids: Vec<Uuid> = moves.iter().map(|m| m.warehouse).collect();
    let warehouses: HashMap<Uuid, (Uuid, bool, String)> =
        sqlx::query_as::<_, (Uuid, Uuid, bool, String)>("select id, company, is_group, warehouse_name from e_warehouse where tenant_id = $1 and id = any($2)")
            .bind(ctx.tenant)
            .bind(&wh_ids)
            .fetch_all(&mut **tx)
            .await?
            .into_iter()
            .map(|(id, c, g, n)| (id, (c, g, n)))
            .collect();
    for m in &moves {
        let item = items.get(&m.item).ok_or_else(|| Error::invalid("item not found"))?;
        if !item.is_stock_item {
            return Err(Error::invalid(format!("{} is not a stock item", item.item_code)));
        }
        let (wc, group, name) = warehouses.get(&m.warehouse).ok_or_else(|| Error::invalid("warehouse not found"))?;
        if *wc != company.id {
            return Err(Error::invalid(format!("warehouse {name} belongs to another company")));
        }
        if *group {
            return Err(Error::invalid(format!("{name} is a group warehouse; choose a leaf warehouse")));
        }
        if m.qty.is_zero() {
            return Err(Error::invalid(format!("quantity of {} is zero", item.item_code)));
        }
        if item.has_serial_no && (m.qty.fract() != Decimal::ZERO || Decimal::from(m.serials.len()) != m.qty.abs()) {
            return Err(Error::invalid(format!("{} is serialized: give exactly {} serial number(s) (one per line)", item.item_code, m.qty.abs())));
        }
        if item.has_batch_no && m.batch_no.as_deref().unwrap_or_default().is_empty() {
            return Err(Error::invalid(format!("{} is batch-tracked: a batch number is required", item.item_code)));
        }
    }

    check_batches(tx, ctx, posting_date, &moves, &items).await?;

    let keys: Vec<(Uuid, Uuid)> = moves.iter().map(|m| (m.item, m.warehouse)).collect();
    let mut bal = lock_balances(tx, ctx.tenant, company.id, &keys).await?;
    // Standard cost: each such item's standard for the company, read under the lock just taken; none is a refusal.
    let std_items: Vec<Uuid> = items.values().filter(|i| i.valuation_method.as_deref() == Some(STANDARD)).map(|i| i.id).collect();
    let standards: HashMap<Uuid, Decimal> = if std_items.is_empty() {
        HashMap::new()
    } else {
        sqlx::query_as::<_, (Uuid, Decimal)>("select item_id, rate from standard_cost where tenant_id = $1 and company_id = $2 and item_id = any($3)")
            .bind(ctx.tenant)
            .bind(company.id)
            .bind(&std_items)
            .fetch_all(&mut **tx)
            .await?
            .into_iter()
            .collect()
    };
    if let Some(i) = std_items.iter().find(|i| !standards.contains_key(i)) {
        return Err(Error::invalid(format!(
            "{} is valued at standard cost and has no standard for {}: submit a Standard Cost Update first",
            items[i].item_code,
            company.name()
        )));
    }

    let mut posted = Vec::with_capacity(moves.len());
    // Value the engine changes on its own, per warehouse: booked to stock adjustment at the end.
    let (mut revalued, mut cancelling, mut from_standard) = (Vec::new(), false, false);
    for m in moves {
        let item = &items[&m.item];
        let fifo = item.valuation_method.as_deref() == Some("FIFO");
        let standard = standards.get(&m.item).copied();
        let (q, v, r) = bal.get(&(m.item, m.warehouse)).copied().unwrap_or_default();
        let move_id = Uuid::now_v7();
        let (rate, value, nq, mut nv, nr);
        // FIFO: the units of a receipt that cover a shortfall and the shortfall's change of value; taking a
        // receipt back, that change to reverse.
        let (mut covered, mut shortfall, mut undo) = (Decimal::ZERO, Decimal::ZERO, None);
        if m.qty > Decimal::ZERO {
            let unit = m.rate.unwrap_or(standard.unwrap_or(r));
            if unit < Decimal::ZERO {
                return Err(Error::invalid(format!("negative rate for {}", item.item_code)));
            }
            value = m.exact_value.map(|x| x.abs()).unwrap_or_else(|| round(m.qty * unit, p));
            rate = (value / m.qty).round_dp(12);
            // A FIFO receipt into negative stock first covers what is short, at its own cost rather than the
            // value the shortfall left at; only what is left over opens a layer.
            if fifo && q < Decimal::ZERO {
                covered = (-q).min(m.qty);
                let left_at = if covered == -q { -v } else { round(v * covered / q, p) };
                let costs = if covered == m.qty { value } else { round(value * covered / m.qty, p) };
                shortfall = left_at - costs;
            }
            nq = q + m.qty;
            nv = v + shortfall + value;
            nr = if nq > Decimal::ZERO { (nv / nq).round_dp(12).max(Decimal::ZERO) } else { rate };
        } else {
            let need = -m.qty;
            if q < need && !company.allow_negative_stock {
                let wname = &warehouses[&m.warehouse].2;
                return Err(Error::invalid(format!(
                    "not enough stock of {} in {wname}: available {}, required {}",
                    item.item_code,
                    q.normalize(),
                    need.normalize()
                )));
            }
            if m.reversal_of.is_none()
                && let Some(others) = crate::reservation::check_issue(tx, ctx, source_entity, m.source_line, m.item, m.warehouse, q, need).await?
            {
                let wname = &warehouses[&m.warehouse].2;
                return Err(Error::invalid(format!(
                    "{} of {} in {wname} is held for other orders: {} is free, and {} is required",
                    others.normalize(),
                    item.item_code,
                    (q - others).max(Decimal::ZERO).normalize(),
                    need.normalize()
                )));
            }
            if let Some(batch) = m.batch_no.as_deref().filter(|b| !b.is_empty()) {
                let in_batch: Decimal = sqlx::query_scalar(
                    "select coalesce(sum(qty), 0) from stock_move where tenant_id = $1 and item_id = $2 and warehouse_id = $3 and batch_no = $4",
                )
                .bind(ctx.tenant)
                .bind(m.item)
                .bind(m.warehouse)
                .bind(batch)
                .fetch_one(&mut **tx)
                .await?;
                if in_batch < need && !company.allow_negative_stock {
                    return Err(Error::invalid(format!("batch {batch} of {} has only {} available", item.item_code, in_batch.normalize())));
                }
            }
            let mut out = if let Some(x) = m.exact_value {
                if let Some(receipt) = m.reverse_layer_of.filter(|_| fifo) {
                    undo = retire(tx, ctx.tenant, receipt, source_id, &item.item_code, &warehouses[&m.warehouse].2).await?;
                }
                x.abs()
            } else if fifo {
                consume_layers(tx, ctx.tenant, m.item, m.warehouse, need, r, p).await?
            } else if let Some(std) = standard {
                round(need * std, p)
            } else if q == need {
                v
            } else {
                round(need * r, p)
            };
            nq = q - need;
            // A standard item's balance is set to the standard below; its value is never a residue.
            if nq.is_zero() && standard.is_none() {
                // Take the residue with the last unit so stock value and the ledger stay equal.
                out = v;
            }
            value = -out;
            rate = if need.is_zero() { Decimal::ZERO } else { (out / need).round_dp(12) };
            nv = v - out;
            nr = if nq > Decimal::ZERO { (nv / nq).round_dp(12).max(Decimal::ZERO) } else { r };
        }
        if !shortfall.is_zero() {
            revalue(tx, ctx, company.id, &m, (posting_date, ts), source_id, (move_id, None), (rate, shortfall), (q, v + shortfall), None).await?;
            revalued.push((m.warehouse, shortfall, None));
        }
        let serial_text = (!m.serials.is_empty()).then(|| m.serials.join("\n"));
        sqlx::query(
            "insert into stock_move (tenant_id, id, company_id, item_id, warehouse_id, posting_date, posting_ts, qty, valuation_rate, value, \
             qty_after, value_after, batch_no, serial_no, source_entity, source_id, source_line_id, reversal_of) \
             values ($1, $2, $3, $4, $5, $6, $7, $8::numeric, $9::numeric, $10::numeric, $11::numeric, $12::numeric, $13, $14, $15, $16, $17, $18)",
        )
        .bind(ctx.tenant)
        .bind(move_id)
        .bind(company.id)
        .bind(m.item)
        .bind(m.warehouse)
        .bind(posting_date)
        .bind(ts)
        .bind(m.qty.to_string())
        .bind(rate.to_string())
        .bind(value.to_string())
        .bind(nq.to_string())
        .bind(nv.to_string())
        .bind(&m.batch_no)
        .bind(&serial_text)
        .bind(source_entity)
        .bind(source_id)
        .bind(m.source_line)
        .bind(m.reversal_of)
        .execute(&mut **tx)
        .await?;
        if let Some((of, change)) = undo {
            nv -= change;
            revalue(tx, ctx, company.id, &m, (posting_date, ts), source_id, (move_id, Some(of)), (rate, -change), (nq, nv), None).await?;
            revalued.push((m.warehouse, -change, None));
            cancelling = true;
        }
        // Standard cost: the balance is worth its quantity at the standard; what the move left above or below that is a
        // move of value alone, booked to the variance account the caller named (I1, docs/standard-cost.md).
        let nr = match standard {
            Some(std) => {
                let target = round(nq * std, p);
                let delta = target - nv;
                if !delta.is_zero() {
                    revalue(tx, ctx, company.id, &m, (posting_date, ts), source_id, (move_id, None), (std, delta), (nq, target), m.variance_account).await?;
                    revalued.push((m.warehouse, delta, m.variance_account));
                    from_standard = true;
                }
                nv = target;
                std
            }
            None => nr,
        };
        if fifo && m.qty > covered {
            sqlx::query(
                "insert into cost_layer (tenant_id, id, item_id, warehouse_id, posting_ts, qty_in, qty_remaining, unit_cost, source_move_id) \
                 values ($1, $2, $3, $4, $5, $6::numeric, $6::numeric, $7::numeric, $8)",
            )
            .bind(ctx.tenant)
            .bind(Uuid::now_v7())
            .bind(m.item)
            .bind(m.warehouse)
            .bind(ts)
            .bind((m.qty - covered).to_string())
            .bind(rate.to_string())
            .bind(move_id)
            .execute(&mut **tx)
            .await?;
        }
        for serial in &m.serials {
            let n = if m.qty > Decimal::ZERO {
                sqlx::query(
                    "insert into serial_no (tenant_id, item_id, serial, warehouse_id, status, last_move_id) values ($1, $2, $3, $4, 'in_stock', $5) \
                     on conflict (tenant_id, item_id, serial) do update set warehouse_id = excluded.warehouse_id, status = 'in_stock', \
                     last_move_id = excluded.last_move_id, updated_at = now() where serial_no.status <> 'in_stock'",
                )
                .bind(ctx.tenant)
                .bind(m.item)
                .bind(serial)
                .bind(m.warehouse)
                .bind(move_id)
                .execute(&mut **tx)
                .await?
                .rows_affected()
            } else {
                sqlx::query(
                    "update serial_no set status = $5, warehouse_id = null, last_move_id = $6, updated_at = now() \
                     where tenant_id = $1 and item_id = $2 and serial = $3 and warehouse_id = $4 and status = 'in_stock'",
                )
                .bind(ctx.tenant)
                .bind(m.item)
                .bind(serial)
                .bind(m.warehouse)
                .bind(serial_out_status)
                .bind(move_id)
                .execute(&mut **tx)
                .await?
                .rows_affected()
            };
            if n == 0 {
                return Err(Error::invalid(if m.qty > Decimal::ZERO {
                    format!("serial {serial} of {} is already in stock", item.item_code)
                } else {
                    format!("serial {serial} of {} is not in stock in this warehouse", item.item_code)
                }));
            }
        }
        bal.insert((m.item, m.warehouse), (nq, nv, nr));
        posted.push(Posted { move_id, item: m.item, warehouse: m.warehouse, qty: m.qty, rate, value, source_line: m.source_line });
    }
    for ((item, wh), (q, v, r)) in &bal {
        sqlx::query(
            "update stock_balance set qty = $4::numeric, value = $5::numeric, valuation_rate = $6::numeric, updated_at = now() \
             where tenant_id = $1 and item_id = $2 and warehouse_id = $3",
        )
        .bind(ctx.tenant)
        .bind(item)
        .bind(wh)
        .bind(q.to_string())
        .bind(v.to_string())
        .bind(r.to_string())
        .execute(&mut **tx)
        .await?;
    }
    let why = if cancelling { "taken back on cancelling" } else { "covered by" };
    let memo = if from_standard {
        format!("Difference from standard cost on {source_entity}")
    } else {
        format!("Negative stock at the receipt's cost, {why} {source_entity}")
    };
    book_differences(tx, ctx, company, posting_date, source_id, memo, &revalued).await?;
    Ok(posted)
}

/// Appends a move of value alone: a FIFO receipt's change of the value of the shortfall it covers, or its reversal, or
/// a standard-cost item's difference from its standard (`variance_account`: where it was booked).
/// It is the `StockValueAdjustment` of the document, like the entry that books it, and its line is the move it goes
/// with.
#[allow(clippy::too_many_arguments)]
async fn revalue(
    tx: &mut Tx,
    ctx: &Ctx,
    company: Uuid,
    m: &MoveIn,
    (on, ts): (NaiveDate, DateTime<Utc>),
    source_id: Uuid,
    (with, reversal_of): (Uuid, Option<Uuid>),
    (rate, value): (Decimal, Decimal),
    (qty_after, value_after): (Decimal, Decimal),
    variance_account: Option<Uuid>,
) -> Result<()> {
    sqlx::query(
        "insert into stock_move (tenant_id, id, company_id, item_id, warehouse_id, posting_date, posting_ts, qty, valuation_rate, value, \
         qty_after, value_after, source_entity, source_id, source_line_id, reversal_of, variance_account) \
         values ($1, $2, $3, $4, $5, $6, $7, 0, $8::numeric, $9::numeric, $10::numeric, $11::numeric, 'StockValueAdjustment', $12, $13, $14, $15)",
    )
    .bind(ctx.tenant)
    .bind(Uuid::now_v7())
    .bind(company)
    .bind(m.item)
    .bind(m.warehouse)
    .bind(on)
    .bind(ts)
    .bind(rate.to_string())
    .bind(value.to_string())
    .bind(qty_after.to_string())
    .bind(value_after.to_string())
    .bind(source_id)
    .bind(with)
    .bind(reversal_of)
    .bind(variance_account)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Takes back a FIFO receipt (its move `receipt`): the layer it opened, which nothing may have taken from, and what it
/// covered of a shortfall, which is exact only while no other document has moved the item in the warehouse since.
/// Answers the receipt's change of the shortfall's value (its move and value), to reverse with it.
async fn retire(tx: &mut Tx, tenant: Uuid, receipt: Uuid, source_id: Uuid, code: &str, wname: &str) -> Result<Option<(Uuid, Decimal)>> {
    let (qty, after, seq, item, wh): (Decimal, Decimal, i64, Uuid, Uuid) =
        sqlx::query_as("select qty, qty_after, seq, item_id, warehouse_id from stock_move where tenant_id = $1 and id = $2")
            .bind(tenant)
            .bind(receipt)
            .fetch_one(&mut **tx)
            .await?;
    let covered = (qty - after).max(Decimal::ZERO).min(qty);
    if covered > Decimal::ZERO {
        let since: bool = sqlx::query_scalar(
            "select exists (select 1 from stock_move where tenant_id = $1 and item_id = $2 and warehouse_id = $3 and seq > $4 and source_id <> $5)",
        )
        .bind(tenant)
        .bind(item)
        .bind(wh)
        .bind(seq)
        .bind(source_id)
        .fetch_one(&mut **tx)
        .await?;
        if since {
            return Err(Error::invalid(format!(
                "{code} in {wname} has moved since this receipt covered what was short; cancel the later documents first, or return the goods"
            )));
        }
    }
    if covered < qty {
        let n = sqlx::query("update cost_layer set qty_remaining = 0 where tenant_id = $1 and source_move_id = $2 and qty_remaining = qty_in")
            .bind(tenant)
            .bind(receipt)
            .execute(&mut **tx)
            .await?
            .rows_affected();
        if n == 0 {
            return Err(Error::invalid(format!("stock of {code} from this receipt has already been used; cancel the documents that consumed it first")));
        }
    }
    Ok(sqlx::query_as(
        "select id, value from stock_move where tenant_id = $1 and source_entity = 'StockValueAdjustment' and source_id = $2 and source_line_id = $3",
    )
    .bind(tenant)
    .bind(source_id)
    .bind(receipt)
    .fetch_optional(&mut **tx)
    .await?)
}

/// Books value the engine changed on its own, `(warehouse, change, account)`, between the warehouse's stock account and
/// `account` (none: the stock adjustment account), as the document's `StockValueAdjustment`: a ledger reversal of the
/// document never undoes it.
async fn book_differences(
    tx: &mut Tx,
    ctx: &Ctx,
    company: &Company,
    on: NaiveDate,
    source_id: Uuid,
    memo: String,
    changes: &[(Uuid, Decimal, Option<Uuid>)],
) -> Result<()> {
    let mut entry = Entry::new(company.id, on, "StockValueAdjustment", source_id, None);
    for &(wh, change, to) in changes.iter().filter(|c| !c.1.is_zero()) {
        let account: Option<Uuid> =
            sqlx::query_scalar("select account from e_warehouse where tenant_id = $1 and id = $2").bind(ctx.tenant).bind(wh).fetch_one(&mut **tx).await?;
        let account = match account {
            Some(a) => a,
            None => company.require("default_inventory_account", "default inventory account")?,
        };
        let adjust = match to {
            Some(a) => a,
            None => company.require("stock_adjustment_account", "stock adjustment account")?,
        };
        entry.lines.push(Line::new(account, change, &company.currency_code));
        entry.lines.push(Line::new(adjust, -change, &company.currency_code).remarks(memo.clone()));
    }
    if entry.lines.is_empty() {
        return Ok(());
    }
    entry.memo = Some(memo);
    crate::ledger::post(tx, ctx, entry, company.precision).await?;
    Ok(())
}

async fn consume_layers(tx: &mut Tx, tenant: Uuid, item: Uuid, wh: Uuid, need: Decimal, fallback_rate: Decimal, p: u32) -> Result<Decimal> {
    let layers: Vec<(Uuid, Decimal, Decimal)> = sqlx::query_as(
        "select id, qty_remaining, unit_cost from cost_layer where tenant_id = $1 and item_id = $2 and warehouse_id = $3 and qty_remaining > 0 \
         order by posting_ts, seq for update",
    )
    .bind(tenant)
    .bind(item)
    .bind(wh)
    .fetch_all(&mut **tx)
    .await?;
    let mut left = need;
    let mut value = Decimal::ZERO;
    for (id, remaining, cost) in layers {
        if left.is_zero() {
            break;
        }
        let take = left.min(remaining);
        value += take * cost;
        left -= take;
        sqlx::query("update cost_layer set qty_remaining = qty_remaining - $3::numeric where tenant_id = $1 and id = $2")
            .bind(tenant)
            .bind(id)
            .bind(take.to_string())
            .execute(&mut **tx)
            .await?;
    }
    // Negative stock (when allowed) is valued at the last known rate.
    value += left * fallback_rate;
    Ok(round(value, p))
}

#[derive(sqlx::FromRow)]
struct MoveRow {
    id: Uuid,
    item_id: Uuid,
    warehouse_id: Uuid,
    qty: Decimal,
    value: Decimal,
    batch_no: Option<String>,
    serial_no: Option<String>,
    source_line_id: Option<Uuid>,
    variance_account: Option<Uuid>,
}

/// Appends exact reversals for every not-yet-reversed move of a source document.
///
/// The last units of an item carry whatever value is left, so reversing a moving-average receipt
/// after part of it was issued can take out less value than it brought in. That difference is
/// booked to the stock adjustment account (as `StockValueAdjustment`, so a ledger reversal of the
/// document never undoes it), keeping the stock accounts equal to the stock ledger.
pub async fn reverse_moves(
    tx: &mut Tx,
    ctx: &Ctx,
    company: &Company,
    source_entity: &str,
    source_id: Uuid,
    posting_date: NaiveDate,
    ts: DateTime<Utc>,
) -> Result<Vec<Posted>> {
    // A standard-cost move's difference from the standard is taken back to the account it was booked to.
    let rows: Vec<MoveRow> = sqlx::query_as(
        "select m.id, m.item_id, m.warehouse_id, m.qty, m.value, m.batch_no, m.serial_no, m.source_line_id, \
         (select a.variance_account from stock_move a where a.tenant_id = m.tenant_id and a.source_entity = 'StockValueAdjustment' \
          and a.source_line_id = m.id and a.reversal_of is null limit 1) as variance_account from stock_move m \
         where m.tenant_id = $1 and m.source_entity = $2 and m.source_id = $3 and m.reversal_of is null \
         and not exists (select 1 from stock_move r where r.tenant_id = m.tenant_id and r.reversal_of = m.id) order by m.seq desc",
    )
    .bind(ctx.tenant)
    .bind(source_entity)
    .bind(source_id)
    .fetch_all(&mut **tx)
    .await?;
    let originals: Vec<Decimal> = rows.iter().map(|r| r.value).collect();
    let moves: Vec<MoveIn> = rows
        .into_iter()
        .map(|r| MoveIn {
            item: r.item_id,
            warehouse: r.warehouse_id,
            qty: -r.qty,
            rate: (r.qty < Decimal::ZERO).then(|| (r.value.abs() / r.qty.abs()).round_dp(12)),
            exact_value: Some(r.value.abs()),
            reverse_layer_of: (r.qty > Decimal::ZERO).then_some(r.id),
            reversal_of: Some(r.id),
            batch_no: r.batch_no,
            serials: parse_serials(r.serial_no.as_deref()),
            source_line: r.source_line_id,
            // Cancelling puts back what was posted, expired or not.
            unusable_batch_ok: true,
            variance_account: r.variance_account,
        })
        .collect();
    // Reversed issues put serials back in stock; reversed receipts take them out.
    let posted = post_moves(tx, ctx, company, source_entity, source_id, posting_date, ts, moves, "consumed").await?;
    let diffs: Vec<(Uuid, Decimal, Option<Uuid>)> = posted.iter().zip(originals).map(|(p, original)| (p.warehouse, p.value + original, None)).collect();
    book_differences(tx, ctx, company, posting_date, source_id, format!("Stock value difference on cancelling {source_entity}"), &diffs).await?;
    Ok(posted)
}

/// What a change of standard did to one item: its standard before (none when it had none), what is on hand in the
/// company, and the change of its stock value.
#[derive(Debug, Clone, Default)]
pub struct StandardChange {
    pub previous: Option<Decimal>,
    pub qty: Decimal,
    pub change: Decimal,
}

/// A Standard Cost Update's change of standards, `(item, new standard)` (docs/standard-cost.md): the standards are
/// locked for update (by item id) before any balance, so a posting in flight finishes first and a later one reads the
/// new standard; each balance of a standard-cost item is set to its quantity at the new standard by a move of value
/// alone, and the change is booked between the warehouse's stock account and the company's standard cost revaluation
/// account (empty: stock adjustment) in one entry of the update. An item on another method takes the standard only.
pub async fn set_standards(
    tx: &mut Tx,
    ctx: &Ctx,
    company: &Company,
    (doc_id, number): (Uuid, Option<String>),
    (on, ts): (NaiveDate, DateTime<Utc>),
    rates: &[(Uuid, Decimal)],
) -> Result<HashMap<Uuid, StandardChange>> {
    let (ids, new): (Vec<Uuid>, Vec<String>) = rates.iter().map(|(i, r)| (*i, r.to_string())).unzip();
    let fresh: Vec<Uuid> = sqlx::query_scalar(
        "insert into standard_cost (tenant_id, company_id, item_id, rate) select $1, $2, i, r::numeric from unnest($3::uuid[], $4::text[]) as t(i, r) \
         order by i on conflict do nothing returning item_id",
    )
    .bind(ctx.tenant)
    .bind(company.id)
    .bind(&ids)
    .bind(&new)
    .fetch_all(&mut **tx)
    .await?;
    let held: Vec<(Uuid, Decimal)> =
        sqlx::query_as("select item_id, rate from standard_cost where tenant_id = $1 and company_id = $2 and item_id = any($3) order by item_id for update")
            .bind(ctx.tenant)
            .bind(company.id)
            .bind(&ids)
            .fetch_all(&mut **tx)
            .await?;
    let mut out: HashMap<Uuid, StandardChange> =
        held.iter().map(|(i, r)| (*i, StandardChange { previous: (!fresh.contains(i)).then_some(*r), ..Default::default() })).collect();
    let keys: Vec<(Uuid, Uuid)> =
        sqlx::query_as("select item_id, warehouse_id from stock_balance where tenant_id = $1 and company_id = $2 and item_id = any($3)")
            .bind(ctx.tenant)
            .bind(company.id)
            .bind(&ids)
            .fetch_all(&mut **tx)
            .await?;
    let bal = lock_balances(tx, ctx.tenant, company.id, &keys).await?;
    let standard: Vec<Uuid> = sqlx::query_scalar("select id from e_item where tenant_id = $1 and id = any($2) and valuation_method = $3")
        .bind(ctx.tenant)
        .bind(&ids)
        .bind(STANDARD)
        .fetch_all(&mut **tx)
        .await?;
    let rate: HashMap<Uuid, Decimal> = rates.iter().copied().collect();
    let p = company.precision;
    let to = match company.account("standard_cost_revaluation_account") {
        Some(a) => a,
        None => company.require("stock_adjustment_account", "stock adjustment account")?,
    };
    let mut entry = Entry::new(company.id, on, "StandardCostUpdate", doc_id, number);
    for (&(item, wh), &(q, v, _)) in &bal {
        let c = out.entry(item).or_default();
        c.qty += q;
        if !standard.contains(&item) {
            continue;
        }
        let new = rate[&item];
        let target = round(q * new, p);
        let delta = target - v;
        sqlx::query("update stock_balance set value = $4::numeric, valuation_rate = $5::numeric, updated_at = now() where tenant_id = $1 and item_id = $2 and warehouse_id = $3")
            .bind(ctx.tenant)
            .bind(item)
            .bind(wh)
            .bind(target.to_string())
            .bind(new.to_string())
            .execute(&mut **tx)
            .await?;
        if delta.is_zero() {
            continue;
        }
        sqlx::query(
            "insert into stock_move (tenant_id, id, company_id, item_id, warehouse_id, posting_date, posting_ts, qty, valuation_rate, value, \
             qty_after, value_after, source_entity, source_id, variance_account) \
             values ($1, $2, $3, $4, $5, $6, $7, 0, $8::numeric, $9::numeric, $10::numeric, $11::numeric, 'StandardCostUpdate', $12, $13)",
        )
        .bind(ctx.tenant)
        .bind(Uuid::now_v7())
        .bind(company.id)
        .bind(item)
        .bind(wh)
        .bind(on)
        .bind(ts)
        .bind(new.to_string())
        .bind(delta.to_string())
        .bind(q.to_string())
        .bind(target.to_string())
        .bind(doc_id)
        .bind(to)
        .execute(&mut **tx)
        .await?;
        c.change += delta;
        let account: Option<Uuid> =
            sqlx::query_scalar("select account from e_warehouse where tenant_id = $1 and id = $2").bind(ctx.tenant).bind(wh).fetch_one(&mut **tx).await?;
        let account = match account {
            Some(a) => a,
            None => company.require("default_inventory_account", "default inventory account")?,
        };
        entry.lines.push(Line::new(account, delta, &company.currency_code));
        entry.lines.push(Line::new(to, -delta, &company.currency_code).remarks("Change of standard cost".into()));
    }
    if !entry.lines.is_empty() {
        entry.memo = Some("Stock revalued at the new standard cost".into());
        crate::ledger::post(tx, ctx, entry, p).await?;
    }
    sqlx::query(
        "update standard_cost s set rate = t.r::numeric, set_by = $3, updated_at = now() from unnest($4::uuid[], $5::text[]) as t(i, r) \
         where s.tenant_id = $1 and s.company_id = $2 and s.item_id = t.i",
    )
    .bind(ctx.tenant)
    .bind(company.id)
    .bind(doc_id)
    .bind(&ids)
    .bind(&new)
    .execute(&mut **tx)
    .await?;
    Ok(out)
}

/// Current valuation rate of an item in a warehouse (falls back to any warehouse of the company).
pub async fn valuation_rate(tx: &mut Tx, tenant: Uuid, company: Uuid, item: Uuid, wh: Option<Uuid>) -> Result<Decimal> {
    if let Some(w) = wh {
        let r: Option<Decimal> = sqlx::query_scalar("select valuation_rate from stock_balance where tenant_id = $1 and item_id = $2 and warehouse_id = $3")
            .bind(tenant)
            .bind(item)
            .bind(w)
            .fetch_optional(&mut **tx)
            .await?;
        if let Some(r) = r.filter(|r| *r > Decimal::ZERO) {
            return Ok(r);
        }
    }
    let r: Option<Decimal> = sqlx::query_scalar(
        "select case when sum(qty) > 0 then sum(value) / sum(qty) else null end from stock_balance where tenant_id = $1 and company_id = $2 and item_id = $3",
    )
    .bind(tenant)
    .bind(company)
    .bind(item)
    .fetch_one(&mut **tx)
    .await?;
    Ok(r.unwrap_or(Decimal::ZERO).round_dp(12))
}

/// The company's warehouse holding `kind` goods (`Transit`, `Rejected`): the one its setting `setting` names,
/// else its first enabled warehouse of that kind, else one made now beside its other warehouses (under an
/// advisory lock, so two postings at once make one).
pub async fn kind_warehouse(k: &ferrum_kernel::Kernel, ctx: &Ctx, tx: &mut Tx, company: Uuid, setting: &str, kind: &str) -> Result<Uuid> {
    let sctx = crate::util::sys(ctx);
    let co = k.get_tx(&sctx, tx, "Company", company, false).await?;
    if let Some(w) = crate::util::id(&co, setting) {
        return Ok(w);
    }
    sqlx::query("select pg_advisory_xact_lock(hashtext($1))").bind(format!("ferrum:warehouse:{company}:{kind}")).execute(&mut **tx).await?;
    let found: Option<Uuid> = sqlx::query_scalar(
        "select id from e_warehouse where tenant_id = $1 and company = $2 and warehouse_type = $3 and not coalesce(is_group, false) \
         and not coalesce(disabled, false) order by created_at, id limit 1",
    )
    .bind(ctx.tenant)
    .bind(company)
    .bind(kind)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(w) = found {
        return Ok(w);
    }
    let parent: Option<Uuid> =
        sqlx::query_scalar("select id from e_warehouse where tenant_id = $1 and company = $2 and is_group order by created_at, id limit 1")
            .bind(ctx.tenant)
            .bind(company)
            .fetch_optional(&mut **tx)
            .await?;
    let input =
        serde_json::json!({"warehouse_name": kind, "company": company.to_string(), "warehouse_type": kind, "parent_warehouse": parent.map(|p| p.to_string())});
    let made = k.insert_tx(&sctx, tx, "Warehouse", input.as_object().cloned().unwrap_or_default()).await?;
    crate::util::id(&made, "id").ok_or_else(|| Error::internal("a warehouse without its id"))
}

/// Whether a warehouse holds goods that are not available (in transit, rejected).
pub async fn unavailable(tx: &mut Tx, tenant: Uuid, warehouse: Uuid) -> Result<bool> {
    let kind: Option<Option<String>> = sqlx::query_scalar("select warehouse_type from e_warehouse where tenant_id = $1 and id = $2")
        .bind(tenant)
        .bind(warehouse)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(kind.flatten().is_some_and(|k| k != "Stock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_parsing() {
        assert_eq!(parse_serials(Some("A1\nA2, A3\n\n")), vec!["A1", "A2", "A3"]);
        assert!(parse_serials(None).is_empty());
    }
}
