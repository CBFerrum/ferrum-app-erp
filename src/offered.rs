//! What ERP offers other apps through the gate (the platform's docs/app-contract.md, *Using another app's
//! operations*), so they call an operation with a contract instead of compiling against ERP's code: post to the
//! ledger and reverse what was posted for a record of theirs (`accounting.company.post_entry`,
//! `accounting.company.reverse_entries`), find or make a person's customer (`selling.company.customer_for`), the
//! customers an address belongs to (`selling.company.customers_of`), and price a document as a sales or purchase
//! order would be (`selling.company.price_document`). docs/contracts.md lists their inputs.
//!
//! Posting is an app's, never a person's: an app's call runs as the system (`Kernel::call_tx`), and a person or an
//! agent asking directly is refused; people post through journal entries. A key the app gives makes the call happen
//! once (the gate's receipt, in the caller's transaction).

use crate::ledger::{self, Entry, Line};
use crate::pricing::{Side, calculate};
use crate::util::{company, id, s, sys};
use ferrum_kernel::{Action, Doc, DocHook, Error, FieldError, HookCtx, Result};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// Lines in one posting, and lines in one priced document, at most.
const MAX_LINES: usize = 500;

fn text<'a>(params: &'a Value, k: &str) -> Option<&'a str> {
    params.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty())
}

fn uuid_of(params: &Value, k: &str) -> Result<Option<Uuid>> {
    match text(params, k) {
        None => Ok(None),
        Some(v) => v.parse().map(Some).map_err(|_| Error::field(k, "is not an id")),
    }
}

fn date_of(params: &Value, k: &str) -> Result<Option<chrono::NaiveDate>> {
    match text(params, k) {
        None => Ok(None),
        Some(v) => ferrum_kernel::value::parse_date(v).map(Some).map_err(|m| Error::field(k, m)),
    }
}

/// A list given as JSON text (or, from code, as a list), 1 to `max` rows.
fn list(params: &Value, k: &str, max: usize) -> Result<Vec<Value>> {
    let v = match params.get(k) {
        Some(Value::String(t)) => serde_json::from_str(t).map_err(|e| Error::field(k, format!("is not JSON: {e}")))?,
        Some(v) => v.clone(),
        None => Value::Null,
    };
    match v {
        Value::Array(a) if !a.is_empty() && a.len() <= max => Ok(a),
        _ => Err(Error::field(k, format!("give 1 to {max} lines"))),
    }
}

fn amount(row: &Value, k: &str, i: usize) -> Result<Decimal> {
    match row.get(k) {
        None | Some(Value::Null) => Ok(Decimal::ZERO),
        Some(v) => ferrum_kernel::value::parse_decimal(v).map_err(|m| Error::Validation(vec![FieldError::new(k, m).in_row("lines", i)])),
    }
}

/// The record a posting (`source_entity`, `source_id`) or a settlement (`payment_entity`, `payment_id`) is for: an
/// entity this workspace has, and a record of it that exists.
async fn source(hc: &mut HookCtx<'_>, params: &Value, entity_key: &str, id_key: &str) -> Result<(String, Uuid)> {
    let entity = text(params, entity_key).ok_or_else(|| Error::field(entity_key, "name the entity of the record it is for"))?.to_string();
    let Some(ent) = hc.ctx.schema.entity(&entity) else {
        return Err(Error::field(entity_key, format!("{entity} is not an entity of this workspace")));
    };
    // An app posts, reverses and settles for its own records only: never ERP's documents nor another app's.
    if let Some(app) = hc.ctx.app.as_deref()
        && hc.kernel.hooks.package_owner(&ent.package) != Some(app)
    {
        return Err(Error::field(entity_key, format!("{entity} is not a record of the calling app")));
    }
    let source = uuid_of(params, id_key)?.ok_or_else(|| Error::field(id_key, "give the record's id"))?;
    match hc.kernel.get_tx(&sys(hc.ctx), hc.tx, &entity, source, false).await {
        Ok(_) => Ok((entity, source)),
        Err(Error::NotFound(_)) => Err(Error::field(id_key, format!("no {entity} has this id"))),
        Err(e) => Err(e),
    }
}

/// Posting is for an app's call (which runs as the system) and ERP's own code.
fn only_apps(hc: &HookCtx<'_>) -> Result<()> {
    // An app's call through its declared use names the app (so `source` can hold it to its own records); a bare
    // system context (an elevated invoke) is refused as a person is.
    if hc.ctx.is_system && hc.ctx.app.is_some() {
        Ok(())
    } else {
        Err(Error::Forbidden("an app posts to the ledger for its own records; people post journal entries".into()))
    }
}

/// The ids of `ids` that are rows of `table` in this workspace (and of `company`, not groups, where asked): one query.
async fn existing(hc: &mut HookCtx<'_>, table: &str, ids: &BTreeSet<Uuid>, company: Option<Uuid>) -> Result<HashSet<Uuid>> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let list: Vec<Uuid> = ids.iter().copied().collect();
    let sql = match company {
        None => format!("select id from {table} where tenant_id = $1 and id = any($2)"),
        Some(_) => format!("select id from {table} where tenant_id = $1 and id = any($2) and company = $3 and not coalesce(is_group, false)"),
    };
    let found: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(hc.ctx.tenant).bind(&list).bind(company).fetch_all(&mut **hc.tx).await?;
    Ok(found.into_iter().collect())
}

/// One line as given, its ids read.
struct Given {
    account: Uuid,
    dr: Decimal,
    cr: Decimal,
    txn: Option<(Decimal, String, Decimal)>,
    customer: Option<Uuid>,
    supplier: Option<Uuid>,
    cost_center: Option<Uuid>,
    project: Option<Uuid>,
    item: Option<Uuid>,
    against: Option<(String, Uuid)>,
    remarks: Option<String>,
}

/// `post_entry {posting_date, source_entity, source_id, source_number?, memo?, finance_book?, merge?, lines}`: one
/// balanced entry for the
/// app's record. Each line: `account`, `debit` or `credit` in the company's currency, and as needed `currency`,
/// `amount_txn` (signed, debit positive, at most its currency's decimals) and `exchange_rate` for another currency (a
/// line in the company's currency on an account kept in another takes that one's amount at the day's rate:
/// `ledger::post`), `customer`, `supplier`,
/// `cost_center`, `project`, `against_entity` with `against_id`, `remarks`. Every id must name a record that is there
/// (the company's own, for accounts and cost centers): the ledger keeps a line for ever, so it never points at nothing.
/// `finance_book`: the entry adjusts that book alone, and has no party line. `merge`: up to 20000 lines of up to 9
/// decimals, merged and rounded as `ledger::post` does, and only then required to balance.
async fn post_entry(hc: &mut HookCtx<'_>, doc: &Doc, params: &Value) -> Result<Value> {
    only_apps(hc)?;
    let cid = id(doc, "id").ok_or_else(|| Error::internal("company without id"))?;
    let co = company(hc.kernel, hc.ctx, hc.tx, cid).await?;
    let merge = params.get("merge") == Some(&Value::Bool(true));
    let max = if merge { 20000 } else { MAX_LINES };
    let book = uuid_of(params, "finance_book")?;
    if let Some(b) = book {
        let table = hc.ctx.schema.entity("FinanceBook").map(|e| e.table.clone()).ok_or_else(|| Error::internal("FinanceBook is not installed"))?;
        if existing(hc, &table, &BTreeSet::from([b]), None).await?.is_empty() {
            return Err(Error::field("finance_book", "no finance book has this id"));
        }
    }
    let on = date_of(params, "posting_date")?.ok_or_else(|| Error::field("posting_date", "is required"))?;
    let (entity, source_id) = source(hc, params, "source_entity", "source_id").await?;
    let rows = list(params, "lines", max)?;
    // The lines as given, each id read.
    let mut given = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let bad = |k: &str, m: &str| Error::Validation(vec![FieldError::new(k, m).in_row("lines", i)]);
        let link = |k: &str| match row.get(k).and_then(Value::as_str).filter(|v| !v.is_empty()) {
            None => Ok(None),
            Some(v) => v.parse::<Uuid>().map(Some).map_err(|_| bad(k, "is not an id")),
        };
        let account = link("account")?.ok_or_else(|| bad("account", "is required"))?;
        let (dr, cr) = (amount(row, "debit", i)?, amount(row, "credit", i)?);
        if dr < Decimal::ZERO || cr < Decimal::ZERO || (!dr.is_zero() && !cr.is_zero()) {
            return Err(bad("debit", "give a debit or a credit, not below zero"));
        }
        if merge {
            if dr.normalize().scale() > 9 || cr.normalize().scale() > 9 {
                return Err(bad("debit", "has more than 9 decimals"));
            }
        } else if dr.round_dp(co.precision) != dr || cr.round_dp(co.precision) != cr {
            return Err(bad("debit", &format!("has more than the company currency's {} decimals", co.precision)));
        }
        let txn = match row.get("currency").and_then(Value::as_str).filter(|c| !c.is_empty() && *c != co.currency_code) {
            None => None,
            Some(cur) => {
                let txn = amount(row, "amount_txn", i)?;
                let rate = match row.get("exchange_rate") {
                    Some(v) if !v.is_null() => ferrum_kernel::value::parse_decimal(v).map_err(|m| bad("exchange_rate", &m))?,
                    _ => return Err(bad("exchange_rate", "is required with another currency")),
                };
                if txn.is_zero() || (txn > Decimal::ZERO) != (dr > cr) {
                    return Err(bad("amount_txn", "is the line's amount in its currency, with the same sign"));
                }
                // As a journal entry's: an amount finer than its currency is refused, never posted.
                let places: Option<i32> = sqlx::query_scalar("select coalesce(precision, 2)::int4 from e_currency where tenant_id = $1 and code = $2")
                    .bind(hc.ctx.tenant)
                    .bind(cur)
                    .fetch_optional(&mut **hc.tx)
                    .await?;
                if let Some(p) = places
                    && txn.normalize().scale() > p.max(0) as u32
                {
                    return Err(bad("amount_txn", &format!("has more than {cur}'s {p} decimals")));
                }
                Some((txn, cur.to_string(), rate))
            }
        };
        let (customer, supplier) = (link("customer")?, link("supplier")?);
        if customer.is_some() && supplier.is_some() {
            return Err(bad("supplier", "a line has one party: a customer or a supplier"));
        }
        let against = match (row.get("against_entity").and_then(Value::as_str).filter(|e| !e.is_empty()), link("against_id")?) {
            (Some(e), Some(a)) => Some((e.to_string(), a)),
            (None, None) => None,
            _ => return Err(bad("against_id", "give against_entity and against_id together")),
        };
        given.push(Given {
            account,
            dr,
            cr,
            txn,
            customer,
            supplier,
            cost_center: link("cost_center")?,
            project: link("project")?,
            item: link("item")?,
            against,
            remarks: row.get("remarks").and_then(Value::as_str).filter(|r| !r.is_empty()).map(|r| r.chars().take(1000).collect()),
        });
    }
    // What is there, one query a kind over the call's distinct ids.
    let ids = |f: fn(&Given) -> Option<Uuid>| given.iter().filter_map(f).collect::<BTreeSet<Uuid>>();
    let account_ids: Vec<Uuid> = ids(|g| Some(g.account)).into_iter().collect();
    let types: HashMap<Uuid, String> = sqlx::query_as::<_, (Uuid, String)>(
        "select id, coalesce(account_type, '') from e_account where tenant_id = $1 and company = $2 and not coalesce(is_group, false) and id = any($3)",
    )
    .bind(hc.ctx.tenant)
    .bind(cid)
    .bind(&account_ids)
    .fetch_all(&mut **hc.tx)
    .await?
    .into_iter()
    .collect();
    let customers = existing(hc, "e_customer", &ids(|g| g.customer), None).await?;
    let suppliers = existing(hc, "e_supplier", &ids(|g| g.supplier), None).await?;
    let projects = existing(hc, "e_project", &ids(|g| g.project), None).await?;
    let items = existing(hc, "e_item", &ids(|g| g.item), None).await?;
    let cost_centers = existing(hc, "e_cost_center", &ids(|g| g.cost_center), Some(cid)).await?;
    let mut against_found: HashSet<(String, Uuid)> = HashSet::new();
    let entities: BTreeSet<String> = given.iter().filter_map(|g| g.against.as_ref().map(|a| a.0.clone())).collect();
    for e in entities {
        let Some(table) = hc.ctx.schema.entity(&e).map(|x| x.table.clone()) else { continue };
        let of: BTreeSet<Uuid> = given.iter().filter_map(|g| g.against.as_ref().filter(|a| a.0 == e).map(|a| a.1)).collect();
        for found in existing(hc, &table, &of, None).await? {
            against_found.insert((e.clone(), found));
        }
    }
    let mut errors = Vec::new();
    let mut lines = Vec::with_capacity(given.len());
    let (mut debit, mut credit) = (Decimal::ZERO, Decimal::ZERO);
    for (i, g) in given.into_iter().enumerate() {
        let mut bad = |k: &str, m: &str| errors.push(FieldError::new(k, m).in_row("lines", i));
        match types.get(&g.account) {
            None => bad("account", "is not a ledger account of this company"),
            Some(typ) => {
                // A book's entry adjusts that book alone: a party's balance is the same in every book
                // (the journal entry's rule, `accounting.rs`).
                if book.is_some() && (g.customer.is_some() || g.supplier.is_some() || typ == "Receivable" || typ == "Payable") {
                    bad("account", "a finance book's entry has no receivable, payable or party line");
                }
                // The journal entry's rule: a receivable or payable line needs its party.
                let party = g.customer.map(|_| "Customer").or(g.supplier.map(|_| "Supplier"));
                if party.is_none()
                    && let Some((_, m)) = crate::accounting::party_problem(None, typ)
                {
                    bad(if typ == "Payable" { "supplier" } else { "customer" }, m);
                }
            }
        }
        if g.customer.is_some_and(|c| !customers.contains(&c)) {
            bad("customer", "is not a customer of this workspace");
        }
        if g.supplier.is_some_and(|c| !suppliers.contains(&c)) {
            bad("supplier", "is not a supplier of this workspace");
        }
        if g.project.is_some_and(|c| !projects.contains(&c)) {
            bad("project", "is not a project of this workspace");
        }
        if g.item.is_some_and(|c| !items.contains(&c)) {
            bad("item", "is not an item of this workspace");
        }
        if g.cost_center.is_some_and(|c| !cost_centers.contains(&c)) {
            bad("cost_center", "is not a cost center of this company (nor a group)");
        }
        if let Some(a) = g.against.as_ref().filter(|a| !against_found.contains(a)) {
            bad("against_id", &format!("no {} has this id", a.0));
        }
        debit += g.dr;
        credit += g.cr;
        let mut l = Line::new(g.account, g.dr - g.cr, &co.currency_code);
        if let Some((txn, cur, rate)) = &g.txn {
            l = l.txn(*txn, cur, *rate);
        }
        l = l.customer(g.customer).supplier(g.supplier).cost_center(g.cost_center).project(g.project).item(g.item);
        if let Some((e, a)) = &g.against {
            l = l.against(e, *a);
        }
        if let Some(r) = g.remarks {
            l = l.remarks(r);
        }
        lines.push(l);
    }
    if !errors.is_empty() {
        return Err(Error::Validation(errors));
    }
    let entry = Entry {
        memo: text(params, "memo").map(|m| m.chars().take(1000).collect()),
        lines,
        finance_book: book,
        ..Entry::new(cid, on, &entity, source_id, text(params, "source_number").map(str::to_string))
    };
    if merge {
        // Balanced once merged and rounded: `post_as` says so on `lines` when not.
        let p = ledger::post_as(hc.tx, hc.ctx, entry, co.precision, co.rounding, Some(2000)).await?;
        return Ok(json!({"entry": p.entry, "debit": p.debit.to_string(), "credit": p.credit.to_string()}));
    }
    if debit != credit {
        return Err(Error::field("lines", format!("debits {debit} and credits {credit} differ: an entry balances")));
    }
    let posted = ledger::post(hc.tx, hc.ctx, entry, co.precision).await?;
    Ok(json!({"entry": posted, "debit": debit.to_string(), "credit": credit.to_string()}))
}

/// `reverse_entries {source_entity, source_id, on?, as_original?}`: every entry posted for the record and not reversed
/// yet, in every company that holds one (each in its original's company, a book's entry into the same book), reversed
/// on `on` (today when empty), or with `as_original` on its original's date (`on` where that period is closed), once;
/// nothing left, `{reversed: 0, on}`.
async fn reverse_entries(hc: &mut HookCtx<'_>, doc: &Doc, params: &Value) -> Result<Value> {
    only_apps(hc)?;
    let cid = id(doc, "id").ok_or_else(|| Error::internal("company without id"))?;
    let co = company(hc.kernel, hc.ctx, hc.tx, cid).await?;
    let (entity, source_id) = source(hc, params, "source_entity", "source_id").await?;
    let on = date_of(params, "on")?.unwrap_or_else(|| hc.ctx.today());
    let reversed = if params.get("as_original") == Some(&Value::Bool(true)) {
        ledger::reverse(hc.tx, hc.ctx, &entity, source_id, on, co.precision).await?
    } else {
        ledger::reverse_on(hc.tx, hc.ctx, &entity, source_id, on, co.precision).await?
    };
    Ok(json!({"reversed": reversed, "on": on}))
}

/// `allocate {open_item, payment_entity, payment_id, on, amount, base_amount?}`: `amount` (the item's currency and
/// sign) of one of the company's open items settled for the caller's record, under the item's row lock
/// (`ledger::allocate`'s `for update`); answers the company-currency amount taken, for the caller to post.
async fn allocate(hc: &mut HookCtx<'_>, doc: &Doc, params: &Value) -> Result<Value> {
    only_apps(hc)?;
    let cid = id(doc, "id").ok_or_else(|| Error::internal("company without id"))?;
    let (entity, pid) = source(hc, params, "payment_entity", "payment_id").await?;
    let on = date_of(params, "on")?.ok_or_else(|| Error::field("on", "is required"))?;
    let item = uuid_of(params, "open_item")?.ok_or_else(|| Error::field("open_item", "is required"))?;
    let ours: Option<i32> = sqlx::query_scalar("select 1 from open_item where tenant_id = $1 and id = $2 and company_id = $3")
        .bind(hc.ctx.tenant)
        .bind(item)
        .bind(cid)
        .fetch_optional(&mut **hc.tx)
        .await?;
    if ours.is_none() {
        return Err(Error::field("open_item", "is not an open item of this company"));
    }
    let decimal = |k: &str| match params.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(t)) if t.trim().is_empty() => Ok(None),
        Some(v) => ferrum_kernel::value::parse_decimal(v).map(Some).map_err(|m| Error::field(k, m)),
    };
    let amount = decimal("amount")?.filter(|a| !a.is_zero()).ok_or_else(|| Error::field("amount", "is required, not zero"))?;
    let base = decimal("base_amount")?.unwrap_or(amount);
    let mut taken = ledger::allocate(hc.kernel, hc.tx, hc.ctx, cid, item, &entity, pid, on, amount, base).await?;
    // In the company currency's places, as every amount the ledger answers.
    taken.rescale(company(hc.kernel, hc.ctx, hc.tx, cid).await?.precision);
    Ok(json!({"base_amount": taken.to_string()}))
}

/// `unallocate {payment_entity, payment_id, posting_date}`: every live settlement the record made in this company
/// reversed once, dated `posting_date` while its period is open, else today (`ledger::reversal_point`'s rule). The
/// caller's key makes it once per key: a record settled again later is unsettled under a new key.
async fn unallocate(hc: &mut HookCtx<'_>, doc: &Doc, params: &Value) -> Result<Value> {
    only_apps(hc)?;
    let cid = id(doc, "id").ok_or_else(|| Error::internal("company without id"))?;
    let (entity, pid) = source(hc, params, "payment_entity", "payment_id").await?;
    let posting_date = date_of(params, "posting_date")?.ok_or_else(|| Error::field("posting_date", "is required"))?;
    let on = if ledger::period_open(hc.tx, hc.ctx.tenant, cid, posting_date).await? { posting_date } else { hc.ctx.today() };
    let items = ledger::unallocate_in(hc.kernel, hc.tx, hc.ctx, Some(cid), &entity, pid, on).await?;
    Ok(json!({"on": on, "items": items}))
}

/// The company's operations of the accounting package.
pub struct LedgerOps;

#[async_trait::async_trait]
impl DocHook for LedgerOps {
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        match name {
            "post_entry" => post_entry(hc, doc, params).await.map(Some),
            "reverse_entries" => reverse_entries(hc, doc, params).await.map(Some),
            "allocate" => allocate(hc, doc, params).await.map(Some),
            "unallocate" => unallocate(hc, doc, params).await.map(Some),
            _ => Ok(None),
        }
    }
}

/// The company's operations of the selling package that other apps use.
pub struct PartyOps;

#[async_trait::async_trait]
impl DocHook for PartyOps {
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        let out = match name {
            "customer_for" => {
                if !hc.ctx.is_system {
                    hc.ctx.require("Customer", Action::Create)?;
                }
                let name = text(params, "name").ok_or_else(|| Error::field("name", "is required"))?;
                let name: String = name.chars().take(140).collect();
                let (customer, created) =
                    crate::portal::customer_for(hc.kernel, &sys(hc.ctx), hc.tx, &name, text(params, "email"), text(params, "phone")).await?;
                json!({"customer": customer, "created": created})
            }
            "customers_of" => {
                if !hc.ctx.is_system {
                    hc.ctx.require("Customer", Action::Read)?;
                }
                let email = text(params, "email").ok_or_else(|| Error::field("email", "is required"))?;
                json!({"customers": crate::portal::customers_of(hc.kernel, &sys(hc.ctx), hc.tx, email).await?})
            }
            "price_document" => price_document(hc, doc, params).await?,
            _ => return Ok(None),
        };
        Ok(Some(out))
    }
}

/// `price_document {document, side?}`: the document (a sales order's fields, or a purchase order's on the buying
/// side) with its prices, discounts, taxes and totals, as an order of the company would have them; nothing is saved.
async fn price_document(hc: &mut HookCtx<'_>, company_doc: &Doc, params: &Value) -> Result<Value> {
    let side = match text(params, "side") {
        None | Some("Selling") => Side::Selling,
        Some("Buying") => Side::Buying,
        Some(_) => return Err(Error::field("side", "Selling or Buying")),
    };
    let mut doc: Doc = match params.get("document") {
        Some(Value::String(t)) => serde_json::from_str(t).map_err(|e| Error::field("document", format!("is not a JSON object: {e}")))?,
        Some(Value::Object(m)) => m.clone(),
        _ => return Err(Error::field("document", "give the document as a JSON object")),
    };
    let items = doc.get("items").and_then(Value::as_array).map_or(0, Vec::len);
    if items == 0 || items > MAX_LINES {
        return Err(Error::field("document", format!("give it 1 to {MAX_LINES} items")));
    }
    let entity = if side == Side::Selling { "SalesOrder" } else { "PurchaseOrder" };
    let ent = hc.ctx.schema.entity(entity).cloned().ok_or_else(|| Error::invalid(format!("{entity} is not installed here")))?;
    // Only what a new order would carry: no id, so nothing is read back from a stored one.
    doc.remove("id");
    doc.insert("company".into(), json!(id(company_doc, "id").unwrap_or_default().to_string()));
    if s(&doc, "posting_date").is_none() {
        doc.insert("posting_date".into(), json!(hc.ctx.today().to_string()));
    }
    calculate(hc.kernel, hc.ctx, hc.tx, &ent, &mut doc, side).await?;
    Ok(json!({"document": doc}))
}

/// The gate's key for a route's write (the add-ons' screens): the request's `Idempotency-Key`, 8 to 200 characters,
/// or a key made for this one request when it sends none (a retry without one is a new request, as before the route
/// went through the gate; each operation's own state check refuses a second release or decision).
pub fn request_key(req: &ferrum_kernel::SiteRequest) -> Result<String> {
    let sent = req.headers.iter().find(|(h, _)| h.eq_ignore_ascii_case("idempotency-key")).map(|(_, v)| v);
    match sent.map(|v| v.as_str().map(str::trim)) {
        None => Ok(Uuid::now_v7().to_string()),
        Some(Some(k)) if (8..=200).contains(&k.chars().count()) => Ok(k.to_string()),
        Some(_) => Err(Error::field("Idempotency-Key", "is 8 to 200 characters")),
    }
}

// ───────────────────────────── stock and invoices for another app's record (erp-ops-fs) ─────────────────────────────

/// Who an operation for another app's record acts as (DECISIONS, 21 Nov, "whose right it is"): called directly by a
/// person or an agent, the caller, with their own rights; called by an app through a granted use (`Kernel::call_tx`
/// runs it as the system on the person's behalf, naming the app), the engine, the administrator's grant being the
/// right, with the person still recorded as who acted. Every input is checked either way.
fn acting(hc: &HookCtx<'_>) -> ferrum_kernel::Ctx {
    hc.ctx.clone()
}

/// A direct caller's right to `action` on `entity`; an app's call has its grant instead, a change (run as the system)
/// and a query alike (the platform names the app on a granted use's query: `ctx.app`).
fn may(hc: &HookCtx<'_>, entity: &str, action: Action) -> Result<()> {
    if hc.ctx.is_system || hc.ctx.app.is_some() { Ok(()) } else { hc.ctx.require(entity, action).map(|_| ()) }
}

/// An app's call through its granted use leaves an audit entry on the record it made or changed, naming the app beside
/// the person (the entry's actor); a direct call needs none (its own audit names the person).
async fn told_app(hc: &mut HookCtx<'_>, entity: &str, record: Uuid, operation: &str) -> Result<()> {
    let Some(app) = hc.ctx.app.clone() else { return Ok(()) };
    ferrum_kernel::audit::record(hc.tx, hc.ctx, entity, record, "app_call", None, json!({"app": app, "operation": operation})).await
}

/// The company's default accounts an issue for another app's record may be charged to, by role.
const CHARGE_TO: &[&str] = &["cogs_account", "stock_adjustment_account", "default_expense_account"];

/// `reference {entity, id, label}`: the caller's record, kept on ERP's as plain fields (no link to an app that may
/// not be installed).
fn reference(params: &Value) -> Result<Value> {
    let r = params.get("reference").filter(|r| r.is_object()).ok_or_else(|| Error::field("reference", "name the record this is for"))?;
    let entity = text(r, "entity").ok_or_else(|| Error::field("reference.entity", "is required"))?;
    let rid = uuid_of(r, "id").map_err(|_| Error::field("reference.id", "is not an id"))?.ok_or_else(|| Error::field("reference.id", "is required"))?;
    let label: String = text(r, "label").unwrap_or_default().chars().take(140).collect();
    Ok(json!({"reference_entity": entity.chars().take(80).collect::<String>(), "reference_id": rid, "reference_label": label}))
}

/// The `lines` rows, each `qty` a number above zero (named `lines[i].qty` when not).
fn lines(params: &Value) -> Result<Vec<Value>> {
    let rows = list(params, "lines", MAX_LINES)?;
    for (i, row) in rows.iter().enumerate() {
        let qty = amount(row, "qty", i)?;
        if qty <= Decimal::ZERO {
            return Err(Error::Validation(vec![FieldError::new("qty", "must be more than zero").in_row("lines", i)]));
        }
    }
    Ok(rows)
}

/// `inventory.company.issue_stock {warehouse, posting_date?, reference, lines: [{item, qty, uom?, batch?,
/// serial?}]}`: a Material Issue from the warehouse for the caller's record, made and submitted as the person, by the
/// stock entry's own path (valuation, posting, the period's lock, the negative-stock rule).
async fn issue_stock(hc: &mut HookCtx<'_>, cid: Uuid, params: &Value) -> Result<Value> {
    let me = acting(hc);
    hc.kernel.get_tx(&me, hc.tx, "Company", cid, false).await?;
    let warehouse = uuid_of(params, "warehouse")?.ok_or_else(|| Error::field("warehouse", "is required"))?;
    let owned: Option<Uuid> = sqlx::query_scalar("select company from e_warehouse where tenant_id = $1 and id = $2")
        .bind(hc.ctx.tenant)
        .bind(warehouse)
        .fetch_optional(&mut **hc.tx)
        .await?
        .flatten();
    if owned != Some(cid) {
        return Err(Error::field("warehouse", "is not a warehouse of this company"));
    }
    let on = date_of(params, "posting_date")?.unwrap_or_else(|| me.today());
    let refs = reference(params)?;
    // What the issue is charged to: one of the company's own default accounts, by its role, never an account the
    // caller picks; none named, the stock entry's own default (the stock adjustment account).
    let charge = match text(params, "charge_to") {
        None => None,
        Some(role) => {
            if !CHARGE_TO.contains(&role) {
                return Err(Error::field("charge_to", format!("one of {}", CHARGE_TO.join(", "))));
            }
            let co = company(hc.kernel, &sys(hc.ctx), hc.tx, cid).await?;
            Some(co.account(role).ok_or_else(|| Error::field("charge_to", format!("the company has no {role} set")))?)
        }
    };
    let items: Vec<Value> = lines(params)?
        .iter()
        .map(|l| {
            json!({"item": l.get("item"), "qty": l.get("qty"), "uom": l.get("uom"), "source_warehouse": warehouse,
                   "batch_no": l.get("batch"), "serial_no": l.get("serial"), "expense_account": charge})
        })
        .collect();
    let draft = json!({"purpose": "Material Issue", "company": cid, "posting_date": on, "items": items});
    let made = hc.kernel.insert_tx(&me, hc.tx, "StockEntry", draft.as_object().cloned().unwrap_or_default()).await?;
    let entry = id(&made, "id").ok_or_else(|| Error::internal("a stock entry without its id"))?;
    // Read-only, so set by the engine: the record it is for.
    hc.kernel.set_values_tx(&sys(hc.ctx), hc.tx, "StockEntry", entry, refs.as_object().cloned().unwrap_or_default()).await?;
    let done = hc.kernel.submit_tx(&me, hc.tx, "StockEntry", entry, None).await?;
    told_app(hc, "StockEntry", entry, "inventory.company.issue_stock").await?;
    let co = company(hc.kernel, &sys(hc.ctx), hc.tx, cid).await?;
    Ok(json!({"id": entry, "name": done.get("number"), "value": {"amount": done.get("total_amount"), "currency": co.currency_code}}))
}

/// `selling.company.draft_invoice {customer, currency?, due_date?, tax_template?, reference, lines:
/// [{item?, description, qty, rate}]}`: a draft Sales Invoice for the caller's record, made as the person and priced
/// and taxed by the invoice's own calculation; a person or a later call submits it.
async fn draft_invoice(hc: &mut HookCtx<'_>, cid: Uuid, params: &Value) -> Result<Value> {
    let me = acting(hc);
    may(hc, "SalesInvoice", Action::Create)?;
    hc.kernel.get_tx(&me, hc.tx, "Company", cid, false).await?;
    let customer = uuid_of(params, "customer")?.ok_or_else(|| Error::field("customer", "is required"))?;
    hc.kernel.get_tx(&me, hc.tx, "Customer", customer, false).await.map_err(|e| match e {
        Error::NotFound(_) => Error::field("customer", "is not a customer you may read"),
        e => e,
    })?;
    let refs = reference(params)?;
    let rows = lines(params)?;
    let mut items = Vec::new();
    for (i, l) in rows.iter().enumerate() {
        let rate = amount(l, "rate", i)?;
        if rate < Decimal::ZERO {
            return Err(Error::Validation(vec![FieldError::new("rate", "cannot be below zero").in_row("lines", i)]));
        }
        let discount = amount(l, "discount_percent", i)?;
        if discount < Decimal::ZERO || discount > Decimal::ONE_HUNDRED {
            return Err(Error::Validation(vec![FieldError::new("discount_percent", "is 0 to 100").in_row("lines", i)]));
        }
        let description = text(l, "description").ok_or_else(|| Error::Validation(vec![FieldError::new("description", "is required").in_row("lines", i)]))?;
        items.push(json!({"item": l.get("item"), "description": description, "qty": l.get("qty"), "price_list_rate": rate.to_string(),
                          "discount_percent": discount.to_string()}));
    }
    let mut draft = json!({"company": cid, "customer": customer, "items": items});
    for (k, v) in refs.as_object().into_iter().flatten() {
        draft[k] = v.clone();
    }
    for k in ["currency", "due_date", "tax_template"] {
        if let Some(v) = text(params, k) {
            draft[k] = json!(v);
        }
    }
    // The operation is the authority for the rate: made with the engine's rights (the caller's identity kept), so a
    // field rule that drops a typed price for this person does not apply; the right was checked above.
    let made = hc.kernel.insert_tx(&crate::util::elevated(&me), hc.tx, "SalesInvoice", draft.as_object().cloned().unwrap_or_default()).await?;
    let inv = id(&made, "id").ok_or_else(|| Error::internal("an invoice without its id"))?;
    told_app(hc, "SalesInvoice", inv, "selling.company.draft_invoice").await?;
    let code: Option<String> = sqlx::query_scalar("select code from e_currency where tenant_id = $1 and id = $2")
        .bind(hc.ctx.tenant)
        .bind(id(&made, "currency"))
        .fetch_optional(&mut **hc.tx)
        .await?;
    Ok(json!({"id": inv, "name": made.get("number"), "total": {"amount": made.get("grand_total"), "currency": code}}))
}

/// `inventory.company.cancel_issue {entry}`: an issue made by `issue_stock` cancelled by the stock entry's own path (its
/// reversal, the period's lock), as the person; asked again of a cancelled one, it answers the same and changes nothing.
async fn cancel_issue(hc: &mut HookCtx<'_>, cid: Uuid, params: &Value) -> Result<Value> {
    let me = acting(hc);
    let entry = uuid_of(params, "entry")?.ok_or_else(|| Error::field("entry", "is required"))?;
    let doc = hc.kernel.get_tx(&me, hc.tx, "StockEntry", entry, true).await?;
    if id(&doc, "company") != Some(cid) || s(&doc, "reference_entity").is_none() || s(&doc, "purpose") != Some("Material Issue") {
        return Err(Error::field("entry", "is not an issue made for another app's record in this company"));
    }
    let done = match doc.get("docstatus").and_then(Value::as_i64) {
        Some(1) => {
            let done = hc.kernel.cancel_tx(&me, hc.tx, "StockEntry", entry, None).await?;
            told_app(hc, "StockEntry", entry, "inventory.company.cancel_issue").await?;
            done
        }
        Some(2) => doc,
        _ => return Err(Error::field("entry", "is not submitted")),
    };
    Ok(json!({"id": entry, "name": done.get("number"), "status": "Cancelled"}))
}

/// `inventory.company.stock_available {lines: [{item, warehouse}]}`: what is in each warehouse of the company, from
/// the balance the stock entry's submit checks, as the person may read stock there; no value, no cost.
async fn stock_available(hc: &mut HookCtx<'_>, cid: Uuid, params: &Value) -> Result<Value> {
    // An app's query through its use reads as the engine: quantities only, as the contract says (no cost, no value).
    let me = if hc.ctx.app.is_some() { sys(hc.ctx) } else { acting(hc) };
    may(hc, "StockEntry", Action::Read)?;
    let mut out = Vec::new();
    for (i, l) in list(params, "lines", MAX_LINES)?.iter().enumerate() {
        let named = |k: &str| uuid_of(l, k).ok().flatten().ok_or_else(|| Error::Validation(vec![FieldError::new(k, "is required").in_row("lines", i)]));
        let (item, warehouse) = (named("item")?, named("warehouse")?);
        let wh = hc.kernel.get_tx(&me, hc.tx, "Warehouse", warehouse, false).await.map_err(|e| match e {
            Error::NotFound(_) => Error::Validation(vec![FieldError::new("warehouse", "is not a warehouse you may read").in_row("lines", i)]),
            e => e,
        })?;
        if id(&wh, "company") != Some(cid) {
            return Err(Error::Validation(vec![FieldError::new("warehouse", "is not this company's").in_row("lines", i)]));
        }
        let row: Option<(Decimal, Option<String>)> = sqlx::query_as(
            "select coalesce(b.qty, 0), u.uom_name from e_item i left join stock_balance b on b.tenant_id = i.tenant_id and b.item_id = i.id and b.warehouse_id = $3 \
             left join e_uom u on u.tenant_id = i.tenant_id and u.id = i.stock_uom where i.tenant_id = $1 and i.id = $2",
        )
        .bind(hc.ctx.tenant)
        .bind(item)
        .bind(warehouse)
        .fetch_optional(&mut **hc.tx)
        .await?;
        let (qty, uom) = row.ok_or_else(|| Error::Validation(vec![FieldError::new("item", "is not an item here").in_row("lines", i)]))?;
        out.push(json!({"item": item, "warehouse": warehouse, "qty": qty.normalize().to_string(), "uom": uom}));
    }
    Ok(json!({"lines": out}))
}

/// The company's stock operations for other apps' records (inventory package).
pub struct StockOps;

#[async_trait::async_trait]
impl DocHook for StockOps {
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        let cid = id(doc, "id").ok_or_else(|| Error::internal("company without id"))?;
        match name {
            "issue_stock" => issue_stock(hc, cid, params).await.map(Some),
            "cancel_issue" => cancel_issue(hc, cid, params).await.map(Some),
            "stock_available" => stock_available(hc, cid, params).await.map(Some),
            _ => Ok(None),
        }
    }
}

/// An invoice drafted for another app's record (`selling.company.draft_invoice`).
pub struct InvoiceOps;

#[async_trait::async_trait]
impl DocHook for InvoiceOps {
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        if name != "draft_invoice" {
            return Ok(None);
        }
        let cid = id(doc, "id").ok_or_else(|| Error::internal("company without id"))?;
        draft_invoice(hc, cid, params).await.map(Some)
    }
}
