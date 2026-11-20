//! The financial report designer (S8-E1): a statement laid out as data, a `FinancialReport` record of rows and
//! columns. A row takes accounts (by number range, root type, account type or group), or is a heading, a formula over
//! other rows or the profit not yet closed to equity; a column is a period, a year to date or a balance, each shifted
//! back by periods or years, or a formula over other columns. Nothing here names a country or a standard: their layouts
//! are records, seeded by their add-ons.
//!
//! The statement runs as the built-in report `financial_statement` (`reports.rs`), which the platform lets run only by
//! someone who reads every journal entry of the company (a company scope is fine), and the action `run` is that same
//! report: a figure is never shown to someone who may not read the entries it sums. Amounts are exact decimals, rounded
//! to the company currency's precision only when written; formulas (parsed by `ferrum_calc`, nothing else evaluated)
//! work on the exact values.

use crate::periods::{self, Compare};
use crate::reports::{Acc, CLOSING_SOURCES, accounts, balances_where, dims, label, natural};
use crate::util::{b, id, money, round, rows};
use async_trait::async_trait;
use chrono::NaiveDate;
use ferrum_calc::formula::Formula;
use ferrum_domain::reports::{Params, ReportCompany, col, fy_start, today};
use ferrum_kernel::query::Filter;
use ferrum_kernel::{Ctx, Doc, DocHook, Error, HookCtx, Kernel, Result, Tx};
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const ENTITY: &str = "FinancialReport";
const MAX_ROWS: usize = 300;
const MAX_COLUMNS: usize = 12;
const MAX_UNPLACED: usize = 50;

/// A text field, trimmed; none when empty.
fn txt<'a>(doc: &'a Doc, k: &str) -> Option<&'a str> {
    doc.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty())
}

fn kind(doc: &Doc) -> &str {
    txt(doc, "kind").unwrap_or("Accounts")
}

fn code(doc: &Doc) -> &str {
    txt(doc, "code").unwrap_or_default()
}

/// How many steps back a column's `offset_` field says (stored as zero or less).
fn back(doc: &Doc, k: &str) -> u32 {
    doc.get(k).and_then(Value::as_i64).map_or(0, |v| v.clamp(-60, 0).unsigned_abs() as u32)
}

pub struct FinancialReportHook;

#[async_trait]
impl DocHook for FinancialReportHook {
    async fn validate(&self, _hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        check(doc).map(|_| ())
    }

    /// `run`: the built-in report on this layout, as the caller, so the same rule decides who sees its figures.
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        if name != "run" {
            return Ok(None);
        }
        let mut raw: HashMap<String, String> =
            params.as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect();
        raw.retain(|_, v| !v.trim().is_empty());
        if let Some(company) = txt(doc, "company") {
            raw.entry("company".into()).or_insert_with(|| company.to_string());
        }
        raw.insert("report".into(), txt(doc, "id").ok_or_else(|| Error::internal("a layout without its id"))?.to_string());
        ferrum_domain::reports::run(hc.kernel, hc.ctx, "financial_statement", &raw).await.map(Some)
    }
}

/// Account numbers in order: as whole numbers when both are digits (999 before 1000), else as text.
fn by_number(a: &str, b: &str) -> Ordering {
    let digits = |x: &str| x.bytes().all(|c| c.is_ascii_digit());
    if digits(a) && digits(b) {
        let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
        a.len().cmp(&b.len()).then_with(|| a.cmp(b))
    } else {
        a.cmp(b)
    }
}

/// Whether an account `number` lies in `[lo, hi]` (either end may be open); an account without a number is outside
/// any range.
fn in_range(number: Option<&str>, lo: Option<&str>, hi: Option<&str>) -> bool {
    if lo.is_none() && hi.is_none() {
        return true;
    }
    let Some(n) = number.map(str::trim).filter(|n| !n.is_empty()) else { return false };
    lo.is_none_or(|lo| by_number(n, lo) != Ordering::Less) && hi.is_none_or(|hi| by_number(n, hi) != Ordering::Greater)
}

fn code_ok(c: &str) -> bool {
    let mut chars = c.chars();
    c.len() <= 20 && chars.next().is_some_and(|f| f.is_ascii_alphabetic()) && chars.all(|x| x.is_ascii_alphanumeric() || x == '_')
}

/// The codes a formula names.
fn names(f: &Formula, out: &mut Vec<String>) {
    match f {
        Formula::Col(c) => out.push(c.clone()),
        Formula::Neg(x) => names(x, out),
        Formula::Op(_, a, b) => {
            names(a, out);
            names(b, out);
        }
        Formula::Call(_, args) => args.iter().for_each(|a| names(a, out)),
        Formula::Num(_) => {}
    }
}

/// The formula lines in an order where each comes after the formula lines it names; the code of a line on a cycle
/// when there is one.
fn order(lines: &[Doc], fs: &[Option<Formula>]) -> std::result::Result<Vec<usize>, String> {
    let at: HashMap<&str, usize> = lines.iter().enumerate().map(|(i, l)| (code(l), i)).collect();
    // 0: not seen, 1: being visited, 2: placed.
    fn visit(
        i: usize,
        lines: &[Doc],
        fs: &[Option<Formula>],
        at: &HashMap<&str, usize>,
        state: &mut [u8],
        out: &mut Vec<usize>,
    ) -> std::result::Result<(), String> {
        match state[i] {
            2 => return Ok(()),
            1 => return Err(code(&lines[i]).to_string()),
            _ => {}
        }
        let Some(f) = &fs[i] else {
            state[i] = 2;
            return Ok(());
        };
        state[i] = 1;
        let mut deps = Vec::new();
        names(f, &mut deps);
        for d in deps {
            if let Some(&j) = at.get(d.as_str()) {
                visit(j, lines, fs, at, state, out)?;
            }
        }
        state[i] = 2;
        out.push(i);
        Ok(())
    }
    let mut state = vec![0u8; lines.len()];
    let mut out = Vec::new();
    for i in 0..lines.len() {
        visit(i, lines, fs, &at, &mut state, &mut out)?;
    }
    Ok(out)
}

/// Each line's formula, parsed, by its position (none for a line that is not one), and the order to work them out in.
/// Refuses a malformed or repeated code, a formula naming a code its table does not have, and a cycle.
fn formulas(lines: &[Doc], what: &str, field: &str) -> Result<(Vec<Option<Formula>>, Vec<usize>)> {
    let mut seen = HashSet::new();
    for l in lines {
        let c = code(l);
        if !code_ok(c) {
            return Err(Error::field(field, format!("the {what} code '{c}' must start with a letter and be at most 20 letters, digits or _")));
        }
        if !seen.insert(c) {
            return Err(Error::field(field, format!("two {what}s have the code {c}")));
        }
    }
    let mut out = Vec::new();
    for l in lines {
        if kind(l) != "Formula" {
            out.push(None);
            continue;
        }
        let c = code(l);
        let text = txt(l, "formula").ok_or_else(|| Error::field(field, format!("{what} {c} is a formula and needs one")))?;
        let f = Formula::parse(text, &|name| if seen.contains(name) { Ok(name.to_string()) } else { Err(format!("there is no {what} {name}")) })
            .map_err(|e| Error::field(field, format!("{what} {c}: {e}")))?;
        out.push(Some(f));
    }
    let ordered = order(lines, &out).map_err(|c| Error::field(field, format!("{what} {c}'s formula comes back to itself (a cycle)")))?;
    Ok((out, ordered))
}

/// A layout as it may be saved and run: its rows' and columns' formulas and their orders.
type Checked = ((Vec<Option<Formula>>, Vec<usize>), (Vec<Option<Formula>>, Vec<usize>));

fn check(doc: &Doc) -> Result<Checked> {
    let (rs, cs) = (rows(doc, "rows"), rows(doc, "columns"));
    if rs.is_empty() || rs.len() > MAX_ROWS {
        return Err(Error::field("rows", format!("a layout has 1 to {MAX_ROWS} rows")));
    }
    if cs.is_empty() || cs.len() > MAX_COLUMNS {
        return Err(Error::field("columns", format!("a layout has 1 to {MAX_COLUMNS} columns")));
    }
    if cs.iter().all(|c| b(c, "hidden")) {
        return Err(Error::field("columns", "at least one column must show"));
    }
    if cs.iter().any(|c| code(c) == "account") {
        return Err(Error::field("columns", "the code account is the rows' label: choose another"));
    }
    for r in rs.iter().filter(|r| kind(r) == "Accounts") {
        let c = code(r);
        let (lo, hi) = (txt(r, "accounts_from"), txt(r, "accounts_to"));
        if lo.is_none() && hi.is_none() && ["root_type", "account_type", "parent_account"].iter().all(|k| txt(r, k).is_none()) {
            return Err(Error::field("rows", format!("row {c} takes accounts: give a number range, a root type, an account type or a group")));
        }
        if let (Some(lo), Some(hi)) = (lo, hi)
            && by_number(lo, hi) == Ordering::Greater
        {
            return Err(Error::field("rows", format!("row {c}: its range starts at {lo}, after its end {hi}")));
        }
    }
    Ok((formulas(&rs, "row", "rows")?, formulas(&cs, "column", "columns")?))
}

/// The layout a run names: its id, else its name; as the caller reads layouts.
async fn layout(k: &Kernel, tx: &mut Tx, ctx: &Ctx, given: &str) -> Result<Doc> {
    let id = match given.parse::<Uuid>() {
        Ok(id) => id,
        Err(_) => k
            .find_tx(ctx, tx, ENTITY, &[Filter::eq("report_name", given)], None, 1)
            .await?
            .first()
            .and_then(|d| d.get("id")?.as_str()?.parse().ok())
            .ok_or_else(|| Error::NotFound(format!("Financial Report Layout {given}")))?,
    };
    k.get_tx(ctx, tx, ENTITY, id, false).await
}

/// Works out the formula `lines` of one line of figures `vals` (by code) in `ordered` order.
fn work_out(lines: &[Doc], fs: &[Option<Formula>], ordered: &[usize], vals: &mut [Option<Decimal>]) {
    let mut named: Map<String, Value> =
        lines.iter().zip(vals.iter()).map(|(l, v)| (code(l).to_string(), v.map_or(Value::Null, |d| json!(d.to_string())))).collect();
    for &i in ordered {
        if let Some(f) = &fs[i] {
            vals[i] = f.eval(&named);
            named.insert(code(&lines[i]).to_string(), vals[i].map_or(Value::Null, |d| json!(d.to_string())));
        }
    }
}

/// The statement a layout gives (`report`: its id or name) over the company's books, narrowed as `p` says.
pub(crate) async fn statement(k: &Kernel, tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let doc = layout(k, tx, ctx, p.str("report").ok_or_else(|| Error::field("report", "is required"))?).await?;
    let name = txt(&doc, "report_name").unwrap_or_default().to_string();
    if id(&doc, "company").is_some_and(|c| c != co.id) {
        return Err(Error::field("company", format!("the layout {name} is for another company")));
    }
    let ((rf, rorder), (cf, corder)) = check(&doc)?;
    let (rs, cs) = (rows(&doc, "rows"), rows(&doc, "columns"));
    let accs = accounts(tx, ctx, co).await?;
    let root: HashMap<Uuid, &str> = accs.iter().map(|a| (a.id, a.root_type.as_str())).collect();
    let parent: HashMap<Uuid, Option<Uuid>> = accs.iter().map(|a| (a.id, a.parent_account)).collect();
    let leaf: Vec<&Acc> = accs.iter().filter(|a| !a.is_group.unwrap_or(false)).collect();
    let narrowed = dims(tx, ctx, p).await?;
    let to = p.date("to_date")?.unwrap_or_else(today);
    let from = p.date("from_date")?.unwrap_or_else(|| fy_start(to, co.fy_month));
    if from > to {
        return Err(Error::field("from_date", "must not be after the to date"));
    }

    // Each column's balances per account (debit minus credit) and its span; none for a formula column.
    let mut bal: Vec<Option<HashMap<Uuid, Decimal>>> = Vec::new();
    let mut span: Option<(Option<NaiveDate>, NaiveDate)> = None;
    for c in &cs {
        let how = kind(c);
        if how == "Formula" {
            bal.push(None);
            continue;
        }
        let (bp, by) = (back(c, "offset_periods"), back(c, "offset_years"));
        let shifted = |f: NaiveDate, t: NaiveDate| {
            let (f, t) = if bp > 0 { periods::before(f, t, Compare::PreviousPeriod, bp) } else { (f, t) };
            if by > 0 { periods::before(f, t, Compare::PreviousYear, by) } else { (f, t) }
        };
        let closing: &[&str] = if b(c, "exclude_closing") { CLOSING_SOURCES } else { &[] };
        let (f, t, skip) = match how {
            "Year To Date" => {
                let (_, t) = shifted(from, to);
                (Some(fy_start(t, co.fy_month)), t, closing)
            }
            "Balance" => {
                let t = if bp > 0 { periods::day_before(to, Compare::PreviousPeriod, bp) } else { to };
                let t = if by > 0 { periods::day_before(t, Compare::PreviousYear, by) } else { t };
                (None, t, &[][..])
            }
            _ => {
                let (f, t) = shifted(from, to);
                (Some(f), t, closing)
            }
        };
        span.get_or_insert((f, t));
        bal.push(Some(balances_where(tx, ctx, co, f, t, skip, &narrowed).await?));
    }

    let under = |a: &Acc, group: Uuid| {
        let mut at = a.parent_account;
        for _ in 0..64 {
            match at {
                Some(p) if p == group => return true,
                Some(p) => at = parent.get(&p).copied().flatten(),
                None => return false,
            }
        }
        false
    };
    let members = |r: &Doc| -> Vec<&Acc> {
        leaf.iter()
            .copied()
            .filter(|a| {
                in_range(a.account_number.as_deref(), txt(r, "accounts_from"), txt(r, "accounts_to"))
                    && txt(r, "root_type").is_none_or(|t| a.root_type == t)
                    && txt(r, "account_type").is_none_or(|t| a.account_type.as_deref() == Some(t))
                    && id(r, "parent_account").is_none_or(|g| under(a, g))
            })
            .collect()
    };
    let figure = |sign: Decimal, a: &Acc, b: &HashMap<Uuid, Decimal>| sign * natural(&a.root_type, b.get(&a.id).copied().unwrap_or_default());

    let has_unclosed = rs.iter().any(|r| kind(r) == "Unclosed Profit");
    let mut placed: HashSet<Uuid> = HashSet::new();
    let mut amt: Vec<Vec<Option<Decimal>>> = vec![vec![None; cs.len()]; rs.len()];
    let mut listed: Vec<Vec<&Acc>> = vec![Vec::new(); rs.len()];
    for (i, r) in rs.iter().enumerate() {
        let sign = if txt(r, "sign") == Some("Reversed") { -Decimal::ONE } else { Decimal::ONE };
        match kind(r) {
            "Accounts" => {
                let m = members(r);
                placed.extend(m.iter().map(|a| a.id));
                for (j, b) in bal.iter().enumerate() {
                    if let Some(b) = b {
                        amt[i][j] = Some(m.iter().map(|a| figure(sign, a, b)).sum());
                    }
                }
                listed[i] = m;
            }
            "Unclosed Profit" => {
                for (j, b) in bal.iter().enumerate() {
                    if let Some(b) = b {
                        // Income minus expense: credit positive.
                        amt[i][j] =
                            Some(sign * b.iter().filter(|(a, _)| matches!(root.get(*a), Some(&"Income" | &"Expense"))).map(|(_, v)| -*v).sum::<Decimal>());
                    }
                }
            }
            _ => {}
        }
    }
    // Row formulas in each column of figures, then column formulas in each row.
    for (j, b) in bal.iter().enumerate() {
        if b.is_some() {
            let mut col_vals: Vec<Option<Decimal>> = amt.iter().map(|r| r[j]).collect();
            work_out(&rs, &rf, &rorder, &mut col_vals);
            for (r, v) in amt.iter_mut().zip(col_vals) {
                r[j] = v;
            }
        }
    }
    for (i, r) in rs.iter().enumerate() {
        if kind(r) != "Heading" {
            work_out(&cs, &cf, &corder, &mut amt[i]);
        }
    }

    let shown: Vec<usize> = (0..cs.len()).filter(|&j| !b(&cs[j], "hidden")).collect();
    let written = |v: Option<Decimal>| v.map_or(Value::Null, |d| money(round(d, co.precision)));
    let put = |row: &mut Value, vals: &[Option<Decimal>]| {
        for &j in &shown {
            row[code(&cs[j])] = written(vals[j]);
        }
    };
    let all_zero = |vals: &[Option<Decimal>]| shown.iter().all(|&j| vals[j].is_some_and(|d| round(d, co.precision).is_zero()));
    let mut out = Vec::new();
    for (i, r) in rs.iter().enumerate() {
        let k = kind(r);
        if b(r, "hidden") || (k != "Heading" && all_zero(&amt[i]) && !b(&doc, "show_zero_rows")) {
            continue;
        }
        let indent = r.get("indent").and_then(Value::as_i64).unwrap_or(0).clamp(0, 4);
        let mut row = json!({"account": txt(r, "label").unwrap_or_default(), "_indent": indent, "_bold": b(r, "bold")});
        if k != "Heading" {
            put(&mut row, &amt[i]);
        }
        out.push(row);
        if k == "Accounts" && b(r, "show_accounts") {
            let sign = if txt(r, "sign") == Some("Reversed") { -Decimal::ONE } else { Decimal::ONE };
            for a in &listed[i] {
                let mut vals: Vec<Option<Decimal>> = bal.iter().map(|b| b.as_ref().map(|b| figure(sign, a, b))).collect();
                if vals.iter().all(|v| v.is_none_or(|d| d.is_zero())) {
                    continue;
                }
                work_out(&cs, &cf, &corder, &mut vals);
                let mut drill = json!({"company": co.id, "account": a.id});
                if let Some((f, t)) = span {
                    drill["to_date"] = json!(t);
                    if let Some(f) = f {
                        drill["from_date"] = json!(f);
                    }
                }
                let mut line = json!({"account": label(a), "account_id": a.id, "_indent": indent + 1, "_drill": {"report": "general_ledger", "params": drill}});
                put(&mut line, &vals);
                out.push(line);
            }
        }
    }

    // Accounts with a balance in some column that no row takes (income and expense are the unclosed profit's when the
    // layout has that row): the layout misses them, and the statement says so.
    let unplaced: Vec<&Acc> = leaf
        .iter()
        .copied()
        .filter(|a| !placed.contains(&a.id) && !(has_unclosed && matches!(a.root_type.as_str(), "Income" | "Expense")))
        .filter(|a| bal.iter().flatten().any(|b| b.get(&a.id).is_some_and(|v| !v.is_zero())))
        .collect();
    let mut columns = vec![col("account", "Account", "data")];
    columns.extend(shown.iter().map(|&j| col(code(&cs[j]), txt(&cs[j], "label").unwrap_or_default(), "currency")));
    Ok(json!({
        "columns": columns,
        "rows": out,
        "meta": {
            "layout": name, "from_date": from, "to_date": to,
            "unplaced": unplaced.iter().take(MAX_UNPLACED).map(|a| json!({"account": label(a), "root_type": a.root_type})).collect::<Vec<_>>(),
            "unplaced_count": unplaced.len(),
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_compare_as_numbers_and_text_as_text() {
        assert_eq!(by_number("999", "1000"), Ordering::Less);
        assert_eq!(by_number("0999", "999"), Ordering::Equal);
        assert_eq!(by_number("4000-A", "4000-B"), Ordering::Less);
        assert!(in_range(Some("1111"), Some("999"), Some("1131")));
        assert!(!in_range(None, Some("1"), None), "no number: outside any range");
        assert!(in_range(None, None, None), "no range: every account");
    }
}
