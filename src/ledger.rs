//! Posting engine for the universal journal plus the AR/AP open-item subledger.
//!
//! Every financial effect goes through `post`: lines are merged, signs normalized, rounded,
//! checked to balance exactly and appended. The database re-checks balance at commit and
//! refuses edits, deletes and postings into closed periods. Cancellation appends reversals.

use crate::util::round;
use chrono::NaiveDate;
use ferrum_kernel::{Ctx, Error, Kernel, Result, Tx};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug, Clone, Default)]
pub struct Line {
    pub account: Uuid,
    /// Positive = debit, negative = credit (company currency).
    pub amount: Decimal,
    /// Same sign convention, in the transaction currency.
    pub amount_txn: Decimal,
    pub currency: String,
    pub exchange_rate: Decimal,
    pub customer: Option<Uuid>,
    pub supplier: Option<Uuid>,
    pub cost_center: Option<Uuid>,
    pub project: Option<Uuid>,
    pub against: Option<(String, Uuid)>,
    pub remarks: Option<String>,
    /// The workspace's own accounting dimensions on this line, by code (`crate::dimensions`).
    pub dims: crate::dimensions::Dims,
    /// The item the line is for: read by dimension defaults, not kept.
    pub item: Option<Uuid>,
}

impl Line {
    pub fn new(account: Uuid, amount: Decimal, currency: &str) -> Line {
        Line { account, amount, amount_txn: amount, currency: currency.to_string(), exchange_rate: Decimal::ONE, ..Default::default() }
    }
    pub fn txn(mut self, amount_txn: Decimal, currency: &str, rate: Decimal) -> Line {
        self.amount_txn = amount_txn;
        self.currency = currency.to_string();
        self.exchange_rate = rate;
        self
    }
    pub fn customer(mut self, c: Option<Uuid>) -> Line {
        self.customer = c;
        self
    }
    pub fn supplier(mut self, s: Option<Uuid>) -> Line {
        self.supplier = s;
        self
    }
    pub fn cost_center(mut self, c: Option<Uuid>) -> Line {
        self.cost_center = c;
        self
    }
    pub fn project(mut self, p: Option<Uuid>) -> Line {
        self.project = p;
        self
    }
    pub fn against(mut self, entity: &str, id: Uuid) -> Line {
        self.against = Some((entity.to_string(), id));
        self
    }
    pub fn remarks(mut self, r: impl Into<String>) -> Line {
        self.remarks = Some(r.into());
        self
    }
    pub fn dims(mut self, d: crate::dimensions::Dims) -> Line {
        self.dims = d;
        self
    }
    pub fn item(mut self, i: Option<Uuid>) -> Line {
        self.item = i;
        self
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub company: Uuid,
    pub posting_date: NaiveDate,
    pub source_entity: String,
    pub source_id: Uuid,
    pub source_number: Option<String>,
    pub memo: Option<String>,
    pub lines: Vec<Line>,
    /// Set when this entry reverses another one.
    pub reversal_of: Option<Uuid>,
    /// The finance book it adjusts alone; `None`, every book has it.
    pub finance_book: Option<Uuid>,
}

impl Entry {
    pub fn new(company: Uuid, posting_date: NaiveDate, source_entity: &str, source_id: Uuid, source_number: Option<String>) -> Entry {
        Entry {
            company,
            posting_date,
            source_entity: source_entity.to_string(),
            source_id,
            source_number,
            memo: None,
            lines: vec![],
            reversal_of: None,
            finance_book: None,
        }
    }
}

type MergeKey = (Uuid, Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<(String, Uuid)>, String, crate::dimensions::Dims, String, i8);

/// `v` at `precision` places, rounded as a company rounds (`Company::rounding`: half up, or half to
/// even), as the calculation rounds a document's base figures. Every conversion into the company's
/// currency rounds so: an amount converted at a rate anywhere (an invoice, its payment, its return,
/// its write-off) then comes to the one figure.
pub fn round_as(v: Decimal, precision: u32, rounding: ferrum_calc::Rounding) -> Decimal {
    let strategy = match rounding {
        ferrum_calc::Rounding::HalfUp => rust_decimal::RoundingStrategy::MidpointAwayFromZero,
        ferrum_calc::Rounding::HalfEven => rust_decimal::RoundingStrategy::MidpointNearestEven,
    };
    let mut x = v.round_dp_with_strategy(precision, strategy);
    x.rescale(precision);
    x
}

/// What [`post_as`] appended: the entry (none when every line netted to nothing) and its merged, rounded totals.
pub struct Posted {
    pub entry: Option<Uuid>,
    pub debit: Decimal,
    pub credit: Decimal,
}

/// Appends one balanced journal entry. Returns `None` when every line nets to zero. Lines take
/// their dimensions' defaults first and are refused a dimension value that is not one, or an
/// account's required dimension left empty.
pub async fn post(tx: &mut Tx, ctx: &Ctx, entry: Entry, precision: u32) -> Result<Option<Uuid>> {
    Ok(post_as(tx, ctx, entry, precision, ferrum_calc::Rounding::HalfUp, None).await?.entry)
}

/// [`post`], for a caller whose lines are not ERP's own (`offered`'s `post_entry {merge: true}`): with `offered =
/// Some(max)`, more than `max` lines after merging, and merged lines that do not balance, are the caller's to hear
/// (`lines`), not an internal fault. Merged lines are rounded in `rounding` (the company's mode for an offered call).
pub async fn post_as(tx: &mut Tx, ctx: &Ctx, mut entry: Entry, precision: u32, rounding: ferrum_calc::Rounding, offered: Option<usize>) -> Result<Posted> {
    // A reversal mirrors what it reverses, whatever the dimensions say now.
    if entry.reversal_of.is_none() {
        crate::dimensions::prepare(tx, ctx, entry.company, &mut entry.lines).await?;
    }
    // A journal entry has the rule in its own hooks (and marks its lines); an exchange revaluation's lines change the
    // company's figure alone; a reversal mirrors what it reverses.
    let lacking = if entry.reversal_of.is_none() && !matches!(entry.source_entity.as_str(), "JournalEntry" | "ExchangeRevaluation") {
        own_currency(tx, ctx, &mut entry).await?
    } else {
        Vec::new()
    };
    let mut merged: BTreeMap<MergeKey, Line> = BTreeMap::new();
    for l in entry.lines {
        // A line in another currency than the company's keeps its own rate and side: merged across them, its amount in
        // that currency would take the side of the company figure, or be dropped with a company figure of nothing.
        let (rate, side) = if l.exchange_rate != Decimal::ONE || l.amount_txn != l.amount {
            (
                l.exchange_rate.normalize().to_string(),
                if l.amount_txn > Decimal::ZERO {
                    1
                } else if l.amount_txn < Decimal::ZERO {
                    -1
                } else {
                    0
                },
            )
        } else {
            (String::new(), 0)
        };
        let key = (l.account, l.customer, l.supplier, l.cost_center, l.project, l.against.clone(), l.currency.clone(), l.dims.clone(), rate, side);
        match merged.get_mut(&key) {
            Some(m) => {
                m.amount += l.amount;
                m.amount_txn += l.amount_txn;
                if m.remarks.is_none() {
                    m.remarks = l.remarks;
                }
            }
            None => {
                merged.insert(key, l);
            }
        }
    }
    let lines: Vec<Line> = merged
        .into_values()
        .map(|mut l| {
            l.amount = round_as(l.amount, precision, rounding);
            l.amount_txn = round(l.amount_txn, 9);
            l
        })
        .filter(|l| !l.amount.is_zero())
        .collect();
    if let Some(max) = offered
        && lines.len() > max
    {
        return Err(Error::field("lines", format!("merges to more than {max} lines")));
    }
    if lines.is_empty() {
        return Ok(Posted { entry: None, debit: Decimal::ZERO, credit: Decimal::ZERO });
    }
    let debit: Decimal = lines.iter().filter(|l| l.amount > Decimal::ZERO).map(|l| l.amount).sum();
    let credit: Decimal = lines.iter().filter(|l| l.amount < Decimal::ZERO).map(|l| -l.amount).sum();
    if debit != credit {
        if offered.is_some() {
            return Err(Error::field("lines", format!("debits {debit} and credits {credit} differ: an entry balances")));
        }
        return Err(Error::Internal(format!("unbalanced posting for {} {}: debit {debit} credit {credit}", entry.source_entity, entry.source_id)));
    }
    let entry_id = Uuid::now_v7();
    let line_rows: Vec<Value> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let (dr, cr) = if l.amount > Decimal::ZERO { (l.amount, Decimal::ZERO) } else { (Decimal::ZERO, -l.amount) };
            let (drt, crt) = if l.amount_txn > Decimal::ZERO { (l.amount_txn, Decimal::ZERO) } else { (Decimal::ZERO, -l.amount_txn) };
            json!({
                "tenant_id": ctx.tenant, "entry_id": entry_id, "line_no": i, "company_id": entry.company,
                "posting_date": entry.posting_date, "account_id": l.account, "customer_id": l.customer, "supplier_id": l.supplier,
                "debit": dr.to_string(), "credit": cr.to_string(), "currency": l.currency,
                "debit_txn": drt.to_string(), "credit_txn": crt.to_string(), "exchange_rate": l.exchange_rate.to_string(),
                "cost_center_id": l.cost_center, "project_id": l.project, "dims": l.dims,
                "against_entity": l.against.as_ref().map(|a| a.0.clone()), "against_id": l.against.as_ref().map(|a| a.1),
                "remarks": l.remarks, "finance_book_id": entry.finance_book,
            })
        })
        .collect();
    sqlx::query(
        "insert into journal_entry (tenant_id, id, company_id, posting_date, source_entity, source_id, source_number, memo, \
         total_debit, total_credit, created_by, reversal_of, finance_book_id) values ($1, $2, $3, $4, $5, $6, $7, $8, $9::numeric, $9::numeric, $10, $11, $12)",
    )
    .bind(ctx.tenant)
    .bind(entry_id)
    .bind(entry.company)
    .bind(entry.posting_date)
    .bind(&entry.source_entity)
    .bind(entry.source_id)
    .bind(&entry.source_number)
    .bind(&entry.memo)
    .bind(debit.to_string())
    .bind((!ctx.user.is_nil()).then_some(ctx.user))
    .bind(entry.reversal_of)
    .bind(entry.finance_book)
    .execute(&mut **tx)
    .await?;
    sqlx::query("insert into journal_line select * from jsonb_populate_recordset(null::journal_line, $1::jsonb)")
        .bind(Value::Array(line_rows))
        .execute(&mut **tx)
        .await?;
    if !lacking.is_empty() {
        // Told in the posting's own transaction: nobody hears of an entry that does not post.
        let what = entry.source_number.clone().unwrap_or_else(|| format!("{} {}", entry.source_entity, entry.source_id));
        let body = crate::accounting::without_rate_notice(&what, &lacking);
        crate::accounting::tell_accounts_managers(
            tx,
            ctx.tenant,
            Some(entry.company),
            &format!("{what} posted without a rate"),
            &body,
            &entry.source_entity,
            Some(entry.source_id),
        )
        .await?;
    }
    Ok(Posted { entry: Some(entry_id), debit, credit })
}

/// The rule of a journal entry's lines (accounting 0.4.1) for every other caller of [`post`]: a line given in the company's
/// currency on an account kept in another carries that currency's amount at the entry's day's rate, so the account's own
/// balance moves and no caller has to change. With no rate, or when the amount is less than that currency's smallest unit
/// at it, the line is posted as before 0.4.1, in the company's currency alone; the lines so left are returned ("500 INR on
/// USD Bank (why)") for the accounts managers' notice. Company figures are never changed, so the entry balances as given.
async fn own_currency(tx: &mut Tx, ctx: &Ctx, entry: &mut Entry) -> Result<Vec<String>> {
    let accounts: Vec<Uuid> = entry.lines.iter().map(|l| l.account).collect();
    // Each account kept in another currency than the company's: its name, that currency's id, code and places, the
    // company's currency (id and code) and how it rounds.
    type Kept = (Uuid, String, Uuid, String, i32, Uuid, String, String);
    let kept: Vec<Kept> = sqlx::query_as(
        "select a.id, coalesce(a.account_name, ''), c.id, c.code, coalesce(c.precision, 2)::int4, k.id, k.code, coalesce(co.rounding_mode, '') \
         from e_account a join e_company co on co.tenant_id = a.tenant_id and co.id = $3 \
         join e_currency k on k.tenant_id = co.tenant_id and k.id = co.default_currency \
         join e_currency c on c.tenant_id = a.tenant_id and c.id = a.account_currency \
         where a.tenant_id = $1 and a.id = any($2) and a.account_currency <> co.default_currency",
    )
    .bind(ctx.tenant)
    .bind(&accounts)
    .bind(entry.company)
    .fetch_all(&mut **tx)
    .await?;
    let mut lacking = Vec::new();
    for l in entry.lines.iter_mut() {
        let Some((_, name, cur, code, places, base, base_code, rounding)) = kept.iter().find(|k| k.0 == l.account) else { continue };
        // Given in another currency (the account's, or a party's): its own amount stands.
        if l.currency.trim() != base_code || l.amount.is_zero() {
            continue;
        }
        let rounding = if rounding == "Half Even" { ferrum_calc::Rounding::HalfEven } else { ferrum_calc::Rounding::HalfUp };
        let rate = day_rate(tx, ctx.tenant, *cur, *base, entry.posting_date).await?;
        let txn = rate.map(|r| round_as(l.amount / r, (*places).max(0) as u32, rounding)).filter(|t| !t.is_zero());
        match (rate, txn) {
            (Some(r), Some(txn)) => {
                l.amount_txn = txn;
                l.currency = code.clone();
                l.exchange_rate = r;
            }
            (Some(r), None) => lacking.push(format!("{} {base_code} on {name} (less than the smallest amount of {code} at {r})", l.amount.abs())),
            (None, _) => lacking.push(format!("{} {base_code} on {name} (no rate from {code} to {base_code} on {})", l.amount.abs(), entry.posting_date)),
        }
    }
    Ok(lacking)
}

/// The rate from currency `from` to `to` on `on`, as Exchange Rate gives it: the latest given from one to the other by
/// that day, else the latest the other way round, inverted.
async fn day_rate(tx: &mut Tx, tenant: Uuid, from: Uuid, to: Uuid, on: NaiveDate) -> Result<Option<Decimal>> {
    let found: Option<(Decimal, bool)> = sqlx::query_as(
        "select rate, from_currency = $2 from e_exchange_rate where tenant_id = $1 and valid_from <= $4 and rate <> 0 \
         and ((from_currency = $2 and to_currency = $3) or (from_currency = $3 and to_currency = $2)) \
         order by from_currency = $2 desc, valid_from desc limit 1",
    )
    .bind(tenant)
    .bind(from)
    .bind(to)
    .bind(on)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(found.map(|(r, direct)| if direct { r } else { (Decimal::ONE / r).round_dp(9) }))
}

/// Has a reading transaction see, through `journal_line_in_book`, the common ledger and `book`'s own
/// entries; without a book, the common ledger alone.
pub async fn read_book(tx: &mut Tx, book: Option<Uuid>) -> Result<()> {
    if let Some(book) = book {
        sqlx::query("select set_config('ferrum.finance_book', $1, true)").bind(book.to_string()).execute(&mut **tx).await?;
    }
    Ok(())
}

pub async fn period_open(tx: &mut Tx, tenant: Uuid, company: Uuid, on: NaiveDate) -> Result<bool> {
    let closed: Option<bool> = sqlx::query_scalar(
        "select true from accounting_period where tenant_id = $1 and company_id = $2 and $3 between period_start and period_end and status = 'closed'",
    )
    .bind(tenant)
    .bind(company)
    .bind(on)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(closed.is_none())
}

/// Where to date the reversal of a document's stock and ledger postings: on the document's own
/// date and time while its period is open (so reports never show a phantom gap), else on today,
/// the workspace's day, at the present moment.
pub async fn reversal_point(tx: &mut Tx, ctx: &Ctx, company: Uuid, doc: &ferrum_kernel::Doc) -> Result<(NaiveDate, chrono::DateTime<chrono::Utc>)> {
    let on = crate::util::date(doc, "posting_date")?;
    if period_open(tx, ctx.tenant, company, on).await? { Ok((on, crate::util::posting_ts(doc)?)) } else { Ok((ctx.today(), chrono::Utc::now())) }
}

#[derive(sqlx::FromRow)]
struct LineRow {
    account_id: Uuid,
    debit: rust_decimal::Decimal,
    credit: rust_decimal::Decimal,
    currency: String,
    debit_txn: rust_decimal::Decimal,
    credit_txn: rust_decimal::Decimal,
    exchange_rate: rust_decimal::Decimal,
    customer_id: Option<Uuid>,
    supplier_id: Option<Uuid>,
    cost_center_id: Option<Uuid>,
    project_id: Option<Uuid>,
    against_entity: Option<String>,
    against_id: Option<Uuid>,
    dims: Value,
}

/// Appends reversing entries for every not-yet-reversed entry of a source document. The
/// reversal is dated like the original unless that period is closed (then it is dated `fallback`).
pub async fn reverse(tx: &mut Tx, ctx: &Ctx, source_entity: &str, source_id: Uuid, fallback: NaiveDate, precision: u32) -> Result<usize> {
    reversed(tx, ctx, source_entity, source_id, Err(fallback), precision).await
}

/// The same, with every reversal dated `on`: for a reversal that has a day of its own, such as an
/// accrual's, the day after. The database refuses it when that day's period is closed.
pub async fn reverse_on(tx: &mut Tx, ctx: &Ctx, source_entity: &str, source_id: Uuid, on: NaiveDate, precision: u32) -> Result<usize> {
    reversed(tx, ctx, source_entity, source_id, Ok(on), precision).await
}

/// `when`: `Ok(day)` dates every reversal that day; `Err(fallback)` dates it like its original, or
/// `fallback` when the original's period is closed.
async fn reversed(
    tx: &mut Tx,
    ctx: &Ctx,
    source_entity: &str,
    source_id: Uuid,
    when: std::result::Result<NaiveDate, NaiveDate>,
    precision: u32,
) -> Result<usize> {
    let entries: Vec<(Uuid, Uuid, NaiveDate, Option<String>, Option<Uuid>)> = sqlx::query_as(
        "select e.id, e.company_id, e.posting_date, e.source_number, e.finance_book_id from journal_entry e \
         where e.tenant_id = $1 and e.source_entity = $2 and e.source_id = $3 and e.reversal_of is null \
         and not exists (select 1 from journal_entry r where r.tenant_id = e.tenant_id and r.reversal_of = e.id) order by e.created_at",
    )
    .bind(ctx.tenant)
    .bind(source_entity)
    .bind(source_id)
    .fetch_all(&mut **tx)
    .await?;
    for (entry_id, company, date, number, book) in &entries {
        let lines: Vec<LineRow> = sqlx::query_as(
            "select account_id, debit, credit, currency, debit_txn, credit_txn, exchange_rate, customer_id, supplier_id, cost_center_id, \
             project_id, against_entity, against_id, dims from journal_line where tenant_id = $1 and entry_id = $2 and posting_date = $3 order by line_no",
        )
        .bind(ctx.tenant)
        .bind(entry_id)
        .bind(date)
        .fetch_all(&mut **tx)
        .await?;
        let on = match when {
            Ok(day) => day,
            Err(fallback) => {
                if period_open(tx, ctx.tenant, *company, *date).await? {
                    *date
                } else {
                    fallback
                }
            }
        };
        let reversed: Vec<Line> = lines
            .into_iter()
            .map(|l| Line {
                account: l.account_id,
                amount: l.credit - l.debit,
                amount_txn: l.credit_txn - l.debit_txn,
                currency: l.currency.trim().to_string(),
                exchange_rate: l.exchange_rate,
                customer: l.customer_id,
                supplier: l.supplier_id,
                cost_center: l.cost_center_id,
                project: l.project_id,
                against: l.against_entity.zip(l.against_id),
                remarks: Some("Reversal".into()),
                dims: crate::dimensions::of(Some(&l.dims)),
                item: None,
            })
            .collect();
        post(
            tx,
            ctx,
            Entry {
                company: *company,
                posting_date: on,
                source_entity: source_entity.to_string(),
                source_id,
                source_number: number.clone(),
                memo: Some(format!("Reversal of {entry_id}")),
                lines: reversed,
                reversal_of: Some(*entry_id),
                // A book's entry is reversed in that book.
                finance_book: *book,
            },
            precision,
        )
        .await?;
    }
    Ok(entries.len())
}

// ───────────── open items (receivables / payables) ─────────────

#[derive(Debug, Clone)]
pub struct OpenItem {
    pub id: Uuid,
    pub company: Uuid,
    pub entity: String,
    pub number: Option<String>,
    pub customer: Option<Uuid>,
    pub supplier: Option<Uuid>,
    pub account: Uuid,
    pub posting_date: NaiveDate,
    pub due_date: Option<NaiveDate>,
    pub currency: String,
    pub exchange_rate: Decimal,
    pub amount: Decimal,
    pub base_amount: Decimal,
}

pub async fn open_item(tx: &mut Tx, ctx: &Ctx, o: &OpenItem) -> Result<()> {
    if o.amount.is_zero() {
        return Ok(());
    }
    sqlx::query(
        "insert into open_item (tenant_id, id, company_id, entity, number, party_kind, customer_id, supplier_id, account_id, posting_date, \
         due_date, currency, exchange_rate, amount, base_amount, outstanding, base_outstanding) \
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13::numeric, $14::numeric, $15::numeric, $14::numeric, $15::numeric)",
    )
    .bind(ctx.tenant)
    .bind(o.id)
    .bind(o.company)
    .bind(&o.entity)
    .bind(&o.number)
    .bind(if o.customer.is_some() { "customer" } else { "supplier" })
    .bind(o.customer)
    .bind(o.supplier)
    .bind(o.account)
    .bind(o.posting_date)
    .bind(o.due_date)
    .bind(&o.currency)
    .bind(o.exchange_rate.to_string())
    .bind(o.amount.to_string())
    .bind(o.base_amount.to_string())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct OpenItemRow {
    pub id: Uuid,
    pub entity: String,
    pub number: Option<String>,
    pub customer_id: Option<Uuid>,
    pub supplier_id: Option<Uuid>,
    pub account_id: Uuid,
    pub currency: String,
    pub exchange_rate: Decimal,
    pub amount: Decimal,
    pub outstanding: Decimal,
    pub base_outstanding: Decimal,
    pub due_date: Option<NaiveDate>,
    pub status: String,
}

pub async fn load_open_item(tx: &mut Tx, tenant: Uuid, id: Uuid, lock: bool) -> Result<Option<OpenItemRow>> {
    let sql = if lock {
        "select id, entity, number, customer_id, supplier_id, account_id, trim(currency) as currency, exchange_rate, amount, outstanding, \
         base_outstanding, due_date, status from open_item where tenant_id = $1 and id = $2 for update"
    } else {
        "select id, entity, number, customer_id, supplier_id, account_id, trim(currency) as currency, exchange_rate, amount, outstanding, \
         base_outstanding, due_date, status from open_item where tenant_id = $1 and id = $2"
    };
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(tenant).bind(id).fetch_optional(&mut **tx).await?)
}

/// Settles `amount` (same sign as the item) of an open item, `base_amount` of it in the company's
/// currency; the database refuses over-allocation. A settlement that clears what is outstanding takes
/// all the item has left in the company's currency, whatever `base_amount` says: an invoice's base is
/// its parts' (net and each tax) rounded apart, which the caller's conversion of the whole can miss by
/// a unit. Answers the base taken, for the caller to post; unallocating gives back the same. The
/// item's invoice shows what is left on it ([`crate::flow::sync_invoice_outstanding`]), whoever settles it.
#[allow(clippy::too_many_arguments)]
pub async fn allocate(
    k: &Kernel,
    tx: &mut Tx,
    ctx: &Ctx,
    company: Uuid,
    item: Uuid,
    payment_entity: &str,
    payment_id: Uuid,
    on: NaiveDate,
    amount: Decimal,
    base_amount: Decimal,
) -> Result<Decimal> {
    let base: Option<(Decimal, String)> = sqlx::query_as(
        "select case when outstanding = $3::numeric then base_outstanding else $4::numeric end, entity from open_item \
         where tenant_id = $1 and id = $2 and status <> 'cancelled' \
         and abs(outstanding) >= abs($3::numeric) and sign(outstanding) * sign($3::numeric) >= 0 for update",
    )
    .bind(ctx.tenant)
    .bind(item)
    .bind(amount.to_string())
    .bind(base_amount.to_string())
    .fetch_optional(&mut **tx)
    .await?;
    let Some((base_amount, entity)) = base else {
        return Err(Error::invalid("the allocated amount exceeds what is outstanding on the invoice (or it was cancelled)"));
    };
    sqlx::query(
        "update open_item set outstanding = outstanding - $3::numeric, base_outstanding = base_outstanding - $4::numeric, \
         status = case when outstanding - $3::numeric = 0 then 'paid' else 'open' end, updated_at = now() where tenant_id = $1 and id = $2",
    )
    .bind(ctx.tenant)
    .bind(item)
    .bind(amount.to_string())
    .bind(base_amount.to_string())
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "insert into allocation (tenant_id, id, company_id, open_item_id, payment_entity, payment_id, posting_date, amount, base_amount) \
         values ($1, $2, $3, $4, $5, $6, $7, $8::numeric, $9::numeric)",
    )
    .bind(ctx.tenant)
    .bind(Uuid::now_v7())
    .bind(company)
    .bind(item)
    .bind(payment_entity)
    .bind(payment_id)
    .bind(on)
    .bind(amount.to_string())
    .bind(base_amount.to_string())
    .execute(&mut **tx)
    .await?;
    crate::flow::sync_invoice_outstanding(k, ctx, tx, &entity, item).await?;
    Ok(base_amount)
}

/// Reverses every allocation a payment made (append-only), restoring the items' outstanding and what
/// their invoices show. Returns the affected open-item ids.
pub async fn unallocate(k: &Kernel, tx: &mut Tx, ctx: &Ctx, payment_entity: &str, payment_id: Uuid, on: NaiveDate) -> Result<Vec<Uuid>> {
    unallocate_in(k, tx, ctx, None, payment_entity, payment_id, on).await
}

/// [`unallocate`], only the settlements in `company` when one is named (an app's call is for one company).
pub async fn unallocate_in(
    k: &Kernel,
    tx: &mut Tx,
    ctx: &Ctx,
    company: Option<Uuid>,
    payment_entity: &str,
    payment_id: Uuid,
    on: NaiveDate,
) -> Result<Vec<Uuid>> {
    let rows: Vec<(Uuid, Uuid, Uuid, Decimal, Decimal, String)> = sqlx::query_as(
        "select a.id, a.company_id, a.open_item_id, a.amount, a.base_amount, o.entity from allocation a \
         join open_item o on o.tenant_id = a.tenant_id and o.id = a.open_item_id where a.tenant_id = $1 \
         and a.payment_entity = $2 and a.payment_id = $3 and a.reversal_of is null and ($4::uuid is null or a.company_id = $4) \
         and not exists (select 1 from allocation r where r.tenant_id = a.tenant_id and r.reversal_of = a.id)",
    )
    .bind(ctx.tenant)
    .bind(payment_entity)
    .bind(payment_id)
    .bind(company)
    .fetch_all(&mut **tx)
    .await?;
    let mut items: Vec<(Uuid, String)> = Vec::new();
    for (alloc, company, item, amount, base, entity) in rows {
        sqlx::query(
            "update open_item set outstanding = outstanding + $3::numeric, base_outstanding = base_outstanding + $4::numeric, \
             status = case when status = 'cancelled' then status else 'open' end, updated_at = now() where tenant_id = $1 and id = $2",
        )
        .bind(ctx.tenant)
        .bind(item)
        .bind(amount.to_string())
        .bind(base.to_string())
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "insert into allocation (tenant_id, id, company_id, open_item_id, payment_entity, payment_id, posting_date, amount, base_amount, reversal_of) \
             values ($1, $2, $3, $4, $5, $6, $7, $8::numeric, $9::numeric, $10)",
        )
        .bind(ctx.tenant)
        .bind(Uuid::now_v7())
        .bind(company)
        .bind(item)
        .bind(payment_entity)
        .bind(payment_id)
        .bind(on)
        .bind((-amount).to_string())
        .bind((-base).to_string())
        .bind(alloc)
        .execute(&mut **tx)
        .await?;
        if !items.iter().any(|(i, _)| *i == item) {
            items.push((item, entity));
        }
    }
    for (item, entity) in &items {
        crate::flow::sync_invoice_outstanding(k, ctx, tx, entity, *item).await?;
    }
    Ok(items.into_iter().map(|(item, _)| item).collect())
}

/// Cancels an open item; refused when payments are still allocated to it.
pub async fn cancel_open_item(tx: &mut Tx, ctx: &Ctx, id: Uuid) -> Result<()> {
    let (live, by_journal): (i64, Option<bool>) = sqlx::query_as(
        "select count(*), bool_or(a.payment_entity = 'JournalEntry') from allocation a where a.tenant_id = $1 and a.open_item_id = $2 \
         and a.reversal_of is null and not exists (select 1 from allocation r where r.tenant_id = a.tenant_id and r.reversal_of = a.id) \
         and not (a.payment_entity in ('SalesInvoice', 'PurchaseInvoice') and a.payment_id = $2)",
    )
    .bind(ctx.tenant)
    .bind(id)
    .fetch_one(&mut **tx)
    .await?;
    if by_journal == Some(true) {
        return Err(settled_by_journal());
    }
    if live > 0 {
        return Err(Error::invalid("payments are allocated to this document; cancel those payments first"));
    }
    sqlx::query("update open_item set status = 'cancelled', outstanding = 0, base_outstanding = 0, updated_at = now() where tenant_id = $1 and id = $2")
        .bind(ctx.tenant)
        .bind(id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// The refusal to cancel what a journal entry settled against (`settle_line`): that journal is never cancelled, so
/// "cancel those payments first" has no way through; the way back is a reversing journal.
pub(crate) fn settled_by_journal() -> Error {
    Error::invalid(
        "a journal entry settled what was owed against this, so it cannot be cancelled: book a reversing journal (its lines the other way round) instead",
    )
}
