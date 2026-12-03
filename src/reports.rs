//! ERP's reports (the books and stock: trial balance to purchase register), computed straight
//! from the ledgers (journal lines, open items, stock moves) inside one read-only,
//! tenant-isolated transaction. The report framework they plug into is ferrum-domain's.

use crate::periods::{self, Compare};
use crate::util::money;
use chrono::NaiveDate;
use ferrum_domain::reports::{
    Params, ReportCompany, ReportSource, col, fy_start, param_def, period, read_tx, readable_choice, readable_columns, resolve_company, today,
};
use ferrum_kernel::{Ctx, Error, Kernel, Result, Tx};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

const MAX_ROWS: i64 = 10_000;

struct Def {
    name: &'static str,
    label: &'static str,
    module: &'static str,
    /// Reading this entity is what the report requires.
    entity: &'static str,
    params: &'static [&'static str],
}

const DEFS: &[Def] = &[
    Def {
        name: "trial_balance",
        label: "Trial Balance",
        module: "accounting",
        entity: "JournalEntry",
        params: &["company", "from_date", "to_date", "finance_book", "dimension", "dimension_value", "group_by"],
    },
    Def {
        name: "consolidated_trial_balance",
        label: "Consolidated Trial Balance",
        module: "accounting",
        entity: "JournalEntry",
        params: &["company", "from_date", "to_date", "finance_book"],
    },
    Def {
        name: "general_ledger",
        label: "General Ledger",
        module: "accounting",
        entity: "JournalEntry",
        params: &[
            "company",
            "from_date",
            "to_date",
            "account",
            "customer",
            "supplier",
            "cost_center",
            "project",
            "dimension",
            "dimension_value",
            "group_by",
            "exclude_closing",
            "finance_book",
        ],
    },
    Def {
        name: "profit_and_loss",
        label: "Profit and Loss",
        module: "accounting",
        entity: "JournalEntry",
        params: &[
            "company",
            "from_date",
            "to_date",
            "compare",
            "periods",
            "cost_center",
            "project",
            "dimension",
            "dimension_value",
            "group_by",
            "finance_book",
            "consolidated",
        ],
    },
    Def {
        name: "balance_sheet",
        label: "Balance Sheet",
        module: "accounting",
        entity: "JournalEntry",
        params: &["company", "as_of", "compare", "periods", "dimension", "dimension_value", "group_by", "finance_book", "consolidated"],
    },
    Def {
        name: "cash_flow",
        label: "Cash Flow",
        module: "accounting",
        entity: "JournalEntry",
        params: &["company", "from_date", "to_date", "compare", "periods", "dimension", "dimension_value", "group_by", "finance_book", "consolidated"],
    },
    Def {
        name: "deferred_revenue_and_expense",
        label: "Deferred Revenue and Expense",
        module: "accounting",
        entity: "JournalEntry",
        params: &["company", "deferred", "as_of"],
    },
    Def {
        name: "statement_of_account",
        label: "Statement of Account",
        module: "accounting",
        entity: "JournalEntry",
        params: &["company", "from_date", "to_date", "customer", "supplier", "currency"],
    },
    Def { name: "withholding", label: "Withholding", module: "accounting", entity: "JournalEntry", params: &["company", "from_date", "to_date"] },
    Def {
        name: "stored_value_liability",
        label: "Stored Value Outstanding",
        module: "accounting",
        entity: "StoredValueAccount",
        params: &["company", "as_of"],
    },
    Def {
        name: "stored_value_statement",
        label: "Stored Value Statement",
        module: "accounting",
        entity: "StoredValueAccount",
        params: &["company", "stored_value_account", "from_date", "to_date"],
    },
    Def {
        name: "stored_value_movement",
        label: "Stored Value Issued and Used",
        module: "accounting",
        entity: "StoredValueAccount",
        params: &["company", "from_date", "to_date"],
    },
    Def { name: "tax_summary", label: "Tax Summary", module: "accounting", entity: "JournalEntry", params: &["company", "from_date", "to_date"] },
    Def { name: "tax_return_documents", label: "Tax Return Box", module: "accounting", entity: "TaxReturn", params: &["company", "tax_return", "box"] },
    Def { name: "receivables", label: "Accounts Receivable", module: "selling", entity: "SalesInvoice", params: &["company", "as_of", "customer"] },
    Def { name: "payables", label: "Accounts Payable", module: "buying", entity: "PurchaseInvoice", params: &["company", "as_of", "supplier"] },
    Def { name: "stock_balance", label: "Stock Balance", module: "inventory", entity: "StockEntry", params: &["company", "as_of", "warehouse", "item"] },
    Def { name: "goods_in_transit", label: "Goods in Transit", module: "inventory", entity: "StockEntry", params: &["company", "item"] },
    Def {
        name: "stock_ledger",
        label: "Stock Ledger",
        module: "inventory",
        entity: "StockEntry",
        params: &["company", "from_date", "to_date", "warehouse", "item"],
    },
    Def {
        name: "sales_register",
        label: "Sales Register",
        module: "selling",
        entity: "SalesInvoice",
        params: &["company", "from_date", "to_date", "customer"],
    },
    Def { name: "promotions", label: "Promotions Given", module: "selling", entity: "Promotion", params: &["company", "from_date", "to_date"] },
    Def {
        name: "purchase_register",
        label: "Purchase Register",
        module: "buying",
        entity: "PurchaseInvoice",
        params: &["company", "from_date", "to_date", "supplier"],
    },
    Def {
        name: "financial_statement",
        label: "Financial Statement",
        module: "accounting",
        entity: "JournalEntry",
        params: &["report", "company", "from_date", "to_date", "finance_book", "cost_center", "project", "dimension", "dimension_value"],
    },
];

/// The parameters that are not the framework's standard ones.
fn param(name: &str) -> Value {
    match name {
        "compare" => json!({"name": name, "label": "Compare With", "type": "select", "options": ["Previous period", "Previous year"]}),
        "periods" => json!({"name": name, "label": "How Many To Compare", "type": "select", "options": ["1", "2", "3"], "default": "1"}),
        "cost_center" => json!({"name": name, "label": "Cost Center", "type": "link", "to": "CostCenter"}),
        "project" => json!({"name": name, "label": "Project", "type": "link", "to": "Project"}),
        "tax_return" => json!({"name": name, "label": "Tax Return", "type": "link", "to": "TaxReturn", "required": true}),
        "box" => json!({"name": name, "label": "Box", "type": "data", "required": true, "description": "The box's code"}),
        "dimension" => json!({"name": name, "label": "Dimension", "type": "data",
            "description": "An accounting dimension's code (cost_center and project included) to narrow to, with its value"}),
        "dimension_value" => json!({"name": name, "label": "Dimension Value", "type": "data", "description": "A list value, or a record's id"}),
        "group_by" => json!({"name": name, "label": "Group By Dimension", "type": "data",
            "description": "An accounting dimension's code (cost_center and project included): a column for each of its values, and one for lines without"}),
        "stored_value_account" => json!({"name": name, "label": "Account", "type": "link", "to": "StoredValueAccount", "required": true}),
        "exclude_closing" => json!({"name": name, "label": "Leave Out The Year-End Closing", "type": "check"}),
        "deferred" => json!({"name": name, "label": "Deferred", "type": "select", "options": ["Revenue", "Expense"], "default": "Revenue"}),
        "currency" => json!({"name": name, "label": "Currency", "type": "link", "to": "Currency", "description": "The party's own currency when empty"}),
        "consolidated" => json!({"name": name, "label": "Consolidated", "type": "check",
            "description": "The company and every company under it, in its currency, with their business with each other taken out"}),
        "report" => json!({"name": name, "label": "Layout", "type": "link", "to": "FinancialReport", "required": true,
            "description": "A layout's id or its name"}),
        "finance_book" => {
            json!({"name": name, "label": "Finance Book", "type": "link", "to": "FinanceBook", "description": "Empty: the common books. A book: the common entries and that book's own"})
        }
        other => param_def(other),
    }
}

/// The journal line field a dimension's code reads: cost centre and project are columns of the line, every other
/// dimension is a key of its `dimensions`.
pub fn dimension_field(code: &str) -> (&'static str, &str) {
    match code {
        "cost_center" => ("JournalEntryAccount", "cost_center"),
        "project" => ("JournalEntryAccount", "project"),
        _ => ("JournalEntryAccount", "dimensions"),
    }
}

/// K0-7: a report never groups or narrows by a field its caller cannot read (the groups, columns or the rows left
/// would reveal its values). Run before any SQL for every dimension the caller chose to group or filter by.
pub fn guard_choices(ctx: &Ctx, p: &Params<'_>) -> Result<()> {
    for key in ["group_by", "dimension", "cost_center", "project"] {
        let Some(code) = p.str(key).map(str::trim).filter(|c| !c.is_empty()) else { continue };
        // `cost_center` and `project` are filters by that field; `group_by` and `dimension` name a dimension's code.
        let (entity, field) = if matches!(key, "cost_center" | "project") { dimension_field(key) } else { dimension_field(code) };
        readable_choice(ctx, entity, field)?;
    }
    Ok(())
}

/// K0-7: leaves out of a report's `columns` (and out of every row and total) each column whose fields (`fields`: the
/// column's name and the fields of `entity` it shows, all of which must be readable) the caller cannot read.
pub fn keep_readable_columns(ctx: &Ctx, entity: &str, out: &mut Value, shown: &[(&str, &[&str])]) {
    let dropped: Vec<&str> = shown
        .iter()
        .filter(|(name, fields)| readable_columns(ctx, entity, fields.iter().map(|f| json!({"name": name, "field": f})).collect()).len() < fields.len())
        .map(|(name, _)| *name)
        .collect();
    if dropped.is_empty() {
        return;
    }
    if let Some(cols) = out.get_mut("columns").and_then(Value::as_array_mut) {
        cols.retain(|c| !c["name"].as_str().is_some_and(|n| dropped.contains(&n)));
    }
    for key in ["rows", "totals"] {
        let rows = match out.get_mut(key) {
            Some(Value::Array(a)) => a.iter_mut().collect::<Vec<_>>(),
            Some(o @ Value::Object(_)) => vec![o],
            _ => continue,
        };
        for r in rows {
            if let Value::Object(m) = r {
                m.retain(|k, _| !dropped.contains(&k.as_str()));
            }
        }
    }
}

/// ERP's reports. Each sums up every record of its entity, so it needs access to all of them
/// (a company scope is fine: reports run per company and check it).
pub struct ErpReports;

#[async_trait::async_trait]
impl ReportSource for ErpReports {
    fn catalog(&self) -> Vec<Value> {
        DEFS.iter()
            .map(|d| {
                json!({"name": d.name, "label": d.label, "module": d.module, "entity": d.entity, "scoped": false,
                       "params": d.params.iter().map(|p| param(p)).collect::<Vec<_>>()})
            })
            .collect()
    }

    async fn run(&self, k: &Kernel, ctx: &Ctx, name: &str, raw: &HashMap<String, String>) -> Result<Value> {
        let def = DEFS.iter().find(|d| d.name == name).ok_or_else(|| Error::NotFound(format!("report {name}")))?;
        let p = Params { raw };
        guard_choices(ctx, &p)?;
        let mut tx = read_tx(k, ctx).await?;
        let co = resolve_company(&mut tx, ctx, &p).await?;
        let book = p.uuid("finance_book")?;
        crate::ledger::read_book(&mut tx, book).await?;
        let book_name: Option<String> = match book {
            Some(b) => {
                sqlx::query_scalar("select finance_book_name from e_finance_book where tenant_id = $1 and id = $2")
                    .bind(ctx.tenant)
                    .bind(b)
                    .fetch_optional(&mut *tx)
                    .await?
            }
            None => None,
        };
        let mut out = match name {
            "trial_balance" => trial_balance(&mut tx, ctx, &co, &p).await?,
            "consolidated_trial_balance" => consolidated_trial_balance(k, &mut tx, ctx, &co, &p).await?,
            "general_ledger" => general_ledger(&mut tx, ctx, &co, &p).await?,
            "profit_and_loss" => profit_and_loss(k, &mut tx, ctx, &co, &p).await?,
            "balance_sheet" => balance_sheet(k, &mut tx, ctx, &co, &p).await?,
            "cash_flow" => cash_flow(k, &mut tx, ctx, &co, &p).await?,
            "deferred_revenue_and_expense" => deferred_lines(&mut tx, ctx, &co, &p).await?,
            "statement_of_account" => statement(&mut tx, ctx, &co, &p).await?,
            "receivables" => ageing(&mut tx, ctx, &co, &p, "customer").await?,
            "payables" => ageing(&mut tx, ctx, &co, &p, "supplier").await?,
            "stock_balance" => stock_balance(&mut tx, ctx, &co, &p).await?,
            "goods_in_transit" => goods_in_transit(&mut tx, ctx, &co, &p).await?,
            "stock_ledger" => stock_ledger(&mut tx, ctx, &co, &p).await?,
            "sales_register" => register(&mut tx, ctx, &co, &p, "customer").await?,
            "purchase_register" => register(&mut tx, ctx, &co, &p, "supplier").await?,
            "tax_summary" => tax_summary(&mut tx, ctx, &co, &p).await?,
            "tax_return_documents" => {
                let ret = p.uuid("tax_return")?.ok_or_else(|| Error::field("tax_return", "is required"))?;
                crate::tax_return::documents(k, ctx, &mut tx, ret, p.str("box").unwrap_or_default().trim()).await?
            }
            "promotions" => promotions(&mut tx, ctx, &co, &p).await?,
            "withholding" => withholding(&mut tx, ctx, &co, &p).await?,
            "stored_value_liability" => stored_value_liability(&mut tx, ctx, &co, &p).await?,
            "stored_value_statement" => stored_value_statement(&mut tx, ctx, &co, &p).await?,
            "stored_value_movement" => stored_value_movement(&mut tx, ctx, &co, &p).await?,
            "financial_statement" => crate::financial_report::statement(k, &mut tx, ctx, &co, &p).await?,
            _ => return Err(Error::NotFound(format!("report {name}"))),
        };
        tx.rollback().await?;
        if let Value::Object(m) = &mut out {
            m.insert("name".into(), json!(def.name));
            m.insert("label".into(), json!(def.label));
            let meta = m.entry("meta").or_insert_with(|| json!({}));
            if let Value::Object(meta) = meta {
                meta.insert("company".into(), json!(co.name));
                meta.insert("currency".into(), json!(co.currency));
                if let Some(b) = &book_name {
                    meta.insert("finance_book".into(), json!(b));
                }
            }
        }
        Ok(out)
    }
}

// ───────────────────────────── accounts ─────────────────────────────

#[derive(sqlx::FromRow, Clone)]
pub(crate) struct Acc {
    pub(crate) id: Uuid,
    pub(crate) parent_account: Option<Uuid>,
    account_name: String,
    pub(crate) account_number: Option<String>,
    pub(crate) is_group: Option<bool>,
    pub(crate) root_type: String,
    pub(crate) account_type: Option<String>,
    cash_flow_section: Option<String>,
}

pub(crate) fn natural(root: &str, debit_minus_credit: Decimal) -> Decimal {
    if matches!(root, "Asset" | "Expense") { debit_minus_credit } else { -debit_minus_credit }
}

pub(crate) fn label(a: &Acc) -> String {
    label_of(a.account_number.as_deref(), &a.account_name)
}

fn label_of(number: Option<&str>, name: &str) -> String {
    match number {
        Some(n) if !n.is_empty() => format!("{n} - {name}"),
        _ => name.to_string(),
    }
}

pub(crate) async fn accounts(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany) -> Result<Vec<Acc>> {
    Ok(sqlx::query_as::<_, Acc>(
        "select id, parent_account, account_name, account_number, is_group, root_type, account_type, cash_flow_section from e_account \
         where tenant_id = $1 and company = $2 order by account_number nulls last, account_name",
    )
    .bind(ctx.tenant)
    .bind(co.id)
    .fetch_all(&mut **tx)
    .await?)
}

/// What a statement can be narrowed to besides its period: a cost center (with every cost center
/// below it), a project and one value of any other accounting dimension (`dims @> {code: value}`,
/// served by the index `journal_line_dims`).
#[derive(Default, Clone)]
pub(crate) struct Dims {
    cost_centers: Option<Vec<Uuid>>,
    project: Option<Uuid>,
    dims: Option<Value>,
    /// A dimension's code whose lines are left out where they have a value (a group's last column).
    without: Option<String>,
}

/// The SQL that keeps a ledger line `l` within [`Dims`], its values bound at `$n` (cost centers),
/// `$n+1` (project), `$n+2` (dimension values) and `$n+3` (a code it must not have).
fn dims_sql(n: usize) -> String {
    format!(
        "(${n}::uuid[] is null or l.cost_center_id = any(${n})) and (${a}::uuid is null or l.project_id = ${a}) \
         and (${b}::jsonb is null or l.dims @> ${b}) and (${c}::text is null or case ${c} when 'cost_center' then l.cost_center_id is null \
         when 'project' then l.project_id is null else not (l.dims ? ${c}) end)",
        a = n + 1,
        b = n + 2,
        c = n + 3
    )
}

pub(crate) async fn dims(tx: &mut Tx, ctx: &Ctx, p: &Params<'_>) -> Result<Dims> {
    let mut d = cost_center_and_project(tx, ctx, p.uuid("cost_center")?, p.uuid("project")?).await?;
    match crate::dimensions::filter(p.str("dimension"), p.str("dimension_value"))? {
        crate::dimensions::Filter::None => {}
        crate::dimensions::Filter::CostCenter(c) => d.cost_centers = cost_center_and_project(tx, ctx, Some(c), None).await?.cost_centers,
        crate::dimensions::Filter::Project(x) => d.project = Some(x),
        crate::dimensions::Filter::Dims(v) => d.dims = Some(v),
    }
    Ok(d)
}

async fn cost_center_and_project(tx: &mut Tx, ctx: &Ctx, cost_center: Option<Uuid>, project: Option<Uuid>) -> Result<Dims> {
    let cost_centers = match cost_center {
        Some(root) => Some(
            sqlx::query_scalar(
                "with recursive t(id, depth) as (select id, 0 from e_cost_center where tenant_id = $1 and id = $2 \
                 union all select c.id, t.depth + 1 from e_cost_center c join t on c.parent_cost_center = t.id where c.tenant_id = $1 and t.depth < 64) \
                 select id from t",
            )
            .bind(ctx.tenant)
            .bind(root)
            .fetch_all(&mut **tx)
            .await?,
        ),
        None => None,
    };
    Ok(Dims { cost_centers, project, dims: None, without: None })
}

/// The columns a statement grouped by a dimension has: one per value its lines carry over the
/// period (named as the value is), then one for lines without; each the filter `base` narrowed to it.
async fn grouped(
    tx: &mut Tx,
    ctx: &Ctx,
    co: &ReportCompany,
    p: &Params<'_>,
    base: &Dims,
    from: Option<NaiveDate>,
    to: NaiveDate,
) -> Result<Option<Vec<(String, Dims)>>> {
    let Some(code) = p.str("group_by").map(str::trim).filter(|c| !c.is_empty()) else { return Ok(None) };
    if p.str("compare").is_some() {
        return Err(Error::field("group_by", "a statement is grouped by a dimension or compared with earlier periods, not both"));
    }
    let column = match code {
        "cost_center" => "l.cost_center_id::text",
        "project" => "l.project_id::text",
        _ => "l.dims ->> $3",
    };
    let values: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "select distinct {column} from journal_line_in_book l where l.tenant_id = $1 and l.company_id = $2 and ($4::date is null or l.posting_date >= $4) \
         and l.posting_date <= $5 and {column} is not null order by 1 limit 51"
    )))
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(code)
    .bind(from)
    .bind(to)
    .fetch_all(&mut **tx)
    .await?;
    if values.len() > 50 {
        return Err(Error::field("group_by", format!("{code} has more than 50 values in this period: narrow the report with a dimension filter first")));
    }
    let entity = match code {
        "cost_center" => Some("CostCenter".to_string()),
        "project" => Some("Project".to_string()),
        _ => crate::dimensions::load(tx, ctx).await?.into_iter().find(|d| d.code == code).and_then(|d| d.entity),
    };
    let mut out = Vec::new();
    for v in values {
        let mut d = base.clone();
        match code {
            "cost_center" => d.cost_centers = Some(vec![v.parse().map_err(|_| Error::internal("cost center id"))?]),
            "project" => d.project = Some(v.parse().map_err(|_| Error::internal("project id"))?),
            _ => d.dims = Some(merged(base.dims.as_ref(), code, Value::String(v.clone()))),
        }
        out.push((crate::dimensions::label(tx, ctx, entity.as_deref(), &v).await?, d));
    }
    out.push((format!("No {code}"), Dims { without: Some(code.to_string()), ..base.clone() }));
    Ok(Some(out))
}

fn merged(base: Option<&Value>, code: &str, v: Value) -> Value {
    let mut m = base.and_then(Value::as_object).cloned().unwrap_or_default();
    m.insert(code.to_string(), v);
    Value::Object(m)
}

/// Entries that close a year's income and expense into equity (the Finance module's Period
/// Closing Voucher). An income statement leaves them out, or a closed year would show no profit;
/// balance sheets and trial balances keep them.
pub const CLOSING_SOURCES: &[&str] = &["PeriodClosingVoucher"];

/// Account balances over a period, leaving out entries from the `skip` source entities and lines
/// outside the dimensions.
pub(crate) async fn balances_where(
    tx: &mut Tx,
    ctx: &Ctx,
    co: &ReportCompany,
    from: Option<NaiveDate>,
    to: NaiveDate,
    skip: &[&str],
    dims: &Dims,
) -> Result<HashMap<Uuid, Decimal>> {
    Ok(sqlx::query_as::<_, (Uuid, Decimal)>(sqlx::AssertSqlSafe(format!(
        "select l.account_id, sum(l.debit - l.credit) from journal_line_in_book l where l.tenant_id = $1 and l.company_id = $2 \
         and ($3::date is null or l.posting_date >= $3) and l.posting_date <= $4 \
         and (cardinality($5::text[]) = 0 or not exists (select 1 from journal_entry e where e.tenant_id = l.tenant_id and e.id = l.entry_id and e.source_entity = any($5))) \
         and {} group by l.account_id",
        dims_sql(6)
    )))
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(from)
    .bind(to)
    .bind(skip.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    .bind(&dims.cost_centers)
    .bind(dims.project)
    .bind(&dims.dims)
    .bind(&dims.without)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .collect())
}

/// One line of an indented account tree: the account, and its balance in each period compared,
/// rolled up from its children.
struct Node {
    account: String,
    id: Uuid,
    depth: usize,
    group: bool,
    amounts: Vec<Decimal>,
}

/// Indented account tree for one root type, with balances rolled up to groups, one amount per
/// period of `bals` (each a period's debit-minus-credit per account). An account shows when it had
/// activity in any of the periods.
fn tree(accs: &[Acc], bals: &[HashMap<Uuid, Decimal>], root: &str, precision: u32) -> (Vec<Node>, Vec<Decimal>) {
    let mut children: HashMap<Option<Uuid>, Vec<&Acc>> = HashMap::new();
    for a in accs.iter().filter(|a| a.root_type == root) {
        let parent = a.parent_account.filter(|p| accs.iter().any(|x| x.id == *p && x.root_type == root));
        children.entry(parent).or_default().push(a);
    }
    fn total(a: &Acc, children: &HashMap<Option<Uuid>, Vec<&Acc>>, bal: &HashMap<Uuid, Decimal>, depth: usize) -> Decimal {
        if depth > 64 {
            return Decimal::ZERO;
        }
        let own = natural(&a.root_type, bal.get(&a.id).copied().unwrap_or_default());
        own + children.get(&Some(a.id)).map(|cs| cs.iter().map(|c| total(c, children, bal, depth + 1)).sum::<Decimal>()).unwrap_or_default()
    }
    fn walk(a: &Acc, depth: usize, children: &HashMap<Option<Uuid>, Vec<&Acc>>, bals: &[HashMap<Uuid, Decimal>], precision: u32, out: &mut Vec<Node>) {
        if depth > 64 {
            return;
        }
        let totals: Vec<Decimal> = bals.iter().map(|b| total(a, children, b, depth)).collect();
        let has_activity = bals
            .iter()
            .any(|b| b.contains_key(&a.id) || children.get(&Some(a.id)).is_some_and(|cs| cs.iter().any(|c| total(c, children, b, depth + 1) != Decimal::ZERO)));
        if totals.iter().all(Decimal::is_zero) && !has_activity {
            return;
        }
        out.push(Node {
            account: label(a),
            id: a.id,
            depth,
            group: a.is_group.unwrap_or(false),
            amounts: totals.iter().map(|t| t.round_dp(precision)).collect(),
        });
        for c in children.get(&Some(a.id)).cloned().unwrap_or_default() {
            walk(c, depth + 1, children, bals, precision, out);
        }
    }
    let mut out = Vec::new();
    let mut sums = vec![Decimal::ZERO; bals.len()];
    for r in children.get(&None).cloned().unwrap_or_default() {
        for (sum, bal) in sums.iter_mut().zip(bals) {
            *sum += total(r, &children, bal, 0);
        }
        walk(r, 0, &children, bals, precision, &mut out);
    }
    (out, sums)
}

/// A statement's periods, the one asked for first and then those before it (`compare` and
/// `periods` say how many, up to three).
fn spans(p: &Params<'_>, from: NaiveDate, to: NaiveDate) -> Result<Vec<(NaiveDate, NaiveDate)>> {
    let Some(how) = compare(p)? else { return Ok(vec![(from, to)]) };
    Ok(std::iter::once((from, to)).chain((1..=count(p)).map(|k| periods::before(from, to, how, k))).collect())
}

/// The days of a balance sheet and its comparisons.
fn days(p: &Params<'_>, on: NaiveDate) -> Result<Vec<NaiveDate>> {
    let Some(how) = compare(p)? else { return Ok(vec![on]) };
    Ok(std::iter::once(on).chain((1..=count(p)).map(|k| periods::day_before(on, how, k))).collect())
}

fn compare(p: &Params<'_>) -> Result<Option<Compare>> {
    match p.str("compare") {
        None => Ok(None),
        Some(text) => Compare::parse(text).map(Some).ok_or_else(|| Error::field("compare", "choose Previous period or Previous year")),
    }
}

fn count(p: &Params<'_>) -> u32 {
    p.str("periods").and_then(|v| v.parse::<u32>().ok()).unwrap_or(1).clamp(1, 3)
}

/// The key of the amount of the `i`th period in a row: `amount`, then `amount_1`, `amount_2`...
fn key(i: usize) -> String {
    if i == 0 { "amount".into() } else { format!("amount_{i}") }
}

/// Puts a row's amounts in it, one for each period, and with comparisons how much the first moved
/// from the second and by what percentage of it.
fn amounts(row: &mut Value, a: &[Decimal]) {
    for (i, v) in a.iter().enumerate() {
        row[key(i)] = money(*v);
    }
    if a.len() > 1 {
        let change = a[0] - a[1];
        row["change"] = money(change);
        row["change_pct"] = if a[1].is_zero() { Value::Null } else { money((change / a[1].abs() * Decimal::ONE_HUNDRED).round_dp(2)) };
    }
}

fn node_rows(nodes: &[Node], indent: usize) -> Vec<Value> {
    nodes
        .iter()
        .map(|n| {
            let mut row = json!({"account": n.account, "account_id": n.id, "_indent": n.depth + indent, "_bold": n.group});
            amounts(&mut row, &n.amounts);
            row
        })
        .collect()
}

fn total_row(label: &str, a: &[Decimal]) -> Value {
    let mut row = json!({"account": label, "_bold": true});
    amounts(&mut row, a);
    row
}

/// The columns of a statement of accounts: the account, an amount for each period and, with more
/// than one, how much the first moved.
fn statement_columns(labels: &[String]) -> Vec<Value> {
    let mut cols = vec![col("account", "Account", "data")];
    if labels.len() == 1 {
        cols.push(col("amount", "Amount", "currency"));
        return cols;
    }
    cols.extend(labels.iter().enumerate().map(|(i, l)| col(&key(i), l, "currency")));
    cols.push(col("change", "Change", "currency"));
    cols.push(col("change_pct", "Change %", "percent"));
    cols
}

async fn trial_balance(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let (from, to) = period(p, co)?;
    let year_start = fy_start(from, co.fy_month);
    let accs = accounts(tx, ctx, co).await?;
    let dims = dims(tx, ctx, p).await?;
    if let Some(by) = grouped(tx, ctx, co, p, &dims, Some(from), to).await? {
        // Grouped: each account's movement in the period (debit less credit), a column per value.
        let mut bals = Vec::new();
        for (_, d) in &by {
            bals.push(balances_where(tx, ctx, co, Some(from), to, &[], d).await?);
        }
        let rows: Vec<Value> = accs
            .iter()
            .filter(|a| !a.is_group.unwrap_or(false))
            .filter(|a| bals.iter().any(|b| b.get(&a.id).is_some_and(|v| !v.is_zero())))
            .map(|a| {
                let mut row = json!({"account": label(a), "root_type": a.root_type});
                amounts(&mut row, &bals.iter().map(|b| b.get(&a.id).copied().unwrap_or_default()).collect::<Vec<_>>());
                row
            })
            .collect();
        return Ok(by_dimension(rows, &by, json!({"from_date": from, "to_date": to, "amounts": "movement in the period, debit less credit"})));
    }
    let before = balances_where(tx, ctx, co, None, from.pred_opt().unwrap_or(from), &[], &dims).await?;
    // Income and expense restart every fiscal year; earlier years show as one equity line.
    let pl_this_year = balances_where(tx, ctx, co, Some(year_start), from.pred_opt().unwrap_or(from), &[], &dims).await?;
    let movement: HashMap<Uuid, (Decimal, Decimal)> = sqlx::query_as::<_, (Uuid, Decimal, Decimal)>(sqlx::AssertSqlSafe(format!(
        "select l.account_id, sum(l.debit), sum(l.credit) from journal_line_in_book l where l.tenant_id = $1 and l.company_id = $2 \
         and l.posting_date between $3 and $4 and {} group by l.account_id",
        dims_sql(5)
    )))
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(from)
    .bind(to)
    .bind(&dims.cost_centers)
    .bind(dims.project)
    .bind(&dims.dims)
    .bind(&dims.without)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|(a, dr, cr)| (a, (dr, cr)))
    .collect();
    let has_before = from > NaiveDate::MIN;
    let mut tb = Tb::default();
    let mut prior_pl = Decimal::ZERO;
    for a in accs.iter().filter(|a| !a.is_group.unwrap_or(false)) {
        let pl = matches!(a.root_type.as_str(), "Income" | "Expense");
        let opening = if pl {
            let all = before.get(&a.id).copied().unwrap_or_default();
            let this = pl_this_year.get(&a.id).copied().unwrap_or_default();
            prior_pl += all - this;
            this
        } else {
            before.get(&a.id).copied().unwrap_or_default()
        };
        let (dr, cr) = movement.get(&a.id).copied().unwrap_or_default();
        if opening.is_zero() && dr.is_zero() && cr.is_zero() {
            continue;
        }
        tb.push(label(a), &a.root_type, opening, dr, cr);
    }
    if has_before && !prior_pl.is_zero() {
        tb.push(EARLIER_YEARS.into(), "Equity", prior_pl, Decimal::ZERO, Decimal::ZERO);
    }
    Ok(tb.report(json!({"from_date": from, "to_date": to})))
}

const EARLIER_YEARS: &str = "Profit/loss of earlier fiscal years (not yet closed)";

/// A trial balance being written: its rows and the totals of its six amount columns.
#[derive(Default)]
struct Tb {
    rows: Vec<Value>,
    totals: [Decimal; 6],
}

impl Tb {
    /// Adds an account's opening (debit minus credit) and its debits and credits in the period,
    /// the opening and the closing they make each shown as a debit or a credit.
    fn push(&mut self, name: String, root: &str, opening: Decimal, dr: Decimal, cr: Decimal) {
        let closing = opening + dr - cr;
        let cells = [opening.max(Decimal::ZERO), (-opening).max(Decimal::ZERO), dr, cr, closing.max(Decimal::ZERO), (-closing).max(Decimal::ZERO)];
        for (t, c) in self.totals.iter_mut().zip(cells) {
            *t += c;
        }
        self.rows.push(json!({
            "account": name, "root_type": root,
            "opening_debit": money(cells[0]), "opening_credit": money(cells[1]),
            "debit": money(cells[2]), "credit": money(cells[3]),
            "closing_debit": money(cells[4]), "closing_credit": money(cells[5]),
        }));
    }

    fn report(self, mut meta: Value) -> Value {
        let t = self.totals;
        meta["balanced"] = json!(t[0] == t[1] && t[2] == t[3] && t[4] == t[5]);
        let names = ["opening_debit", "opening_credit", "debit", "credit", "closing_debit", "closing_credit"];
        let total_obj: serde_json::Map<String, Value> = names.iter().zip(t).map(|(n, t)| (n.to_string(), money(t))).collect();
        json!({
            "columns": [col("account", "Account", "data"), col("root_type", "Type", "data"), col("opening_debit", "Opening (Dr)", "currency"),
                col("opening_credit", "Opening (Cr)", "currency"), col("debit", "Debit", "currency"), col("credit", "Credit", "currency"),
                col("closing_debit", "Closing (Dr)", "currency"), col("closing_credit", "Closing (Cr)", "currency")],
            "rows": self.rows,
            "totals": total_obj,
            "meta": meta,
        })
    }
}

// ───────────────────────────── groups of companies ─────────────────────────────

/// A company and every company under it, the parent first (a company is counted once however the
/// tree is drawn). Adding up a group's books takes being allowed to see each of its companies.
struct Group {
    /// (id, name, currency, currency code).
    members: Vec<(Uuid, String, Uuid, String)>,
    ids: Vec<Uuid>,
    /// The share of each company the group's owners hold through the chain above it (the parent's
    /// own: one); the rest of it is non-controlling interests (IFRS 10).
    held: HashMap<Uuid, Decimal>,
}

impl Group {
    async fn of(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany) -> Result<Group> {
        let rows: Vec<(Uuid, String, Option<Uuid>, Option<String>, Option<Uuid>, Option<Decimal>)> = sqlx::query_as(
            "with recursive g(id) as (select $2::uuid union select c.id from e_company c join g on c.parent_company = g.id where c.tenant_id = $1) \
             select c.id, c.company_name, c.default_currency, trim(cur.code), c.parent_company, c.ownership_percent from g \
             join e_company c on c.tenant_id = $1 and c.id = g.id \
             left join e_currency cur on cur.tenant_id = c.tenant_id and cur.id = c.default_currency order by c.id <> $2, c.company_name",
        )
        .bind(ctx.tenant)
        .bind(co.id)
        .fetch_all(&mut **tx)
        .await?;
        if !ctx.is_admin
            && !ctx.is_system
            && let Some(allowed) = ctx.scopes.get("Company")
            && let Some((_, name, ..)) = rows.iter().find(|m| !allowed.contains(&m.0))
        {
            return Err(Error::Forbidden(format!("you do not have access to {name}, a company of this group")));
        }
        let above: HashMap<Uuid, (Option<Uuid>, Decimal)> =
            rows.iter().map(|r| (r.0, (r.4, r.5.unwrap_or(Decimal::ONE_HUNDRED) / Decimal::ONE_HUNDRED))).collect();
        let held = rows.iter().map(|r| (r.0, held_through(r.0, co.id, &above))).collect();
        let members = rows
            .into_iter()
            .map(|(id, name, currency, code, ..)| match currency {
                Some(c) => Ok((id, name, c, code.unwrap_or_default())),
                None => Err(Error::invalid(format!("{name} has no default currency"))),
            })
            .collect::<Result<Vec<_>>>()?;
        let ids = members.iter().map(|m| m.0).collect();
        Ok(Group { members, ids, held })
    }

    /// How each company translates into the parent's currency up to `on` ([`Rates`]).
    async fn rates(&self, k: &Kernel, tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, on: NaiveDate, field: &str) -> Result<Rates> {
        let closing = self.closing_rates(k, tx, ctx, co, on, field).await?;
        let mut days = HashMap::new();
        for (id, _, currency, _) in self.members.iter().filter(|m| m.2 != self.members[0].2) {
            let rows: Vec<(NaiveDate, Decimal, bool)> = sqlx::query_as(
                "select valid_from, rate, from_currency = $2 from e_exchange_rate where tenant_id = $1 and valid_from <= $4 \
                 and ((from_currency = $2 and to_currency = $3) or (from_currency = $3 and to_currency = $2)) order by valid_from, id",
            )
            .bind(ctx.tenant)
            .bind(currency)
            .bind(self.members[0].2)
            .bind(on)
            .fetch_all(&mut **tx)
            .await?;
            let (direct, inverse): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| r.2);
            days.insert(*id, (direct.into_iter().map(|r| (r.0, r.1)).collect(), inverse.into_iter().map(|r| (r.0, r.1)).collect()));
        }
        Ok(Rates { closing, days })
    }

    /// Each company's rate into the parent's currency: its latest on or before `on`.
    async fn closing_rates(&self, k: &Kernel, tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, on: NaiveDate, field: &str) -> Result<HashMap<Uuid, Decimal>> {
        let mut rates = HashMap::new();
        for i in 0..self.members.len() {
            let id = self.members[i].0;
            rates.insert(id, self.rate_on(k, tx, ctx, co, id, on, field).await?);
        }
        Ok(rates)
    }

    /// A company's latest rate into the parent's currency on or before `on`.
    #[allow(clippy::too_many_arguments)]
    async fn rate_on(&self, k: &Kernel, tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, company: Uuid, on: NaiveDate, field: &str) -> Result<Decimal> {
        let (_, name, currency, code) = &self.members[self.position(company)];
        match crate::util::exchange_rate(k, ctx, tx, *currency, self.members[0].2, on).await {
            Err(Error::Validation(_)) => {
                Err(Error::field(field, format!("{name}: no exchange rate from {code} to {} on or before {on}; add one under Exchange Rate", co.currency)))
            }
            other => other,
        }
    }

    /// The group's cash and bank on `on` (`cash`: the companies' bank and cash accounts), each
    /// company's at its rate then.
    async fn cash_on(&self, k: &Kernel, tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, cash: &[Uuid], on: NaiveDate) -> Result<Decimal> {
        let held: Vec<(Uuid, Decimal)> = sqlx::query_as(
            "select company_id, sum(debit - credit) from journal_line_in_book where tenant_id = $1 and company_id = any($2) \
             and account_id = any($3) and posting_date <= $4 group by 1",
        )
        .bind(ctx.tenant)
        .bind(&self.ids)
        .bind(cash)
        .bind(on)
        .fetch_all(&mut **tx)
        .await?;
        let mut total = Decimal::ZERO;
        for (company, net) in held.into_iter().filter(|h| !h.1.is_zero()) {
            total += net * self.rate_on(k, tx, ctx, co, company, on, "from_date").await?;
        }
        Ok(total.round_dp(co.precision))
    }

    fn position(&self, company: Uuid) -> usize {
        self.members.iter().position(|m| m.0 == company).unwrap_or(usize::MAX)
    }

    fn names(&self) -> String {
        self.members.iter().map(|m| m.1.as_str()).collect::<Vec<_>>().join(", ")
    }

    /// The group, when the report is asked for one (`consolidated`).
    async fn asked(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Option<Group>> {
        if !p.str("consolidated").is_some_and(|v| v == "true" || v == "1") {
            return Ok(None);
        }
        if p.str("cost_center").is_some() || p.str("project").is_some() {
            return Err(Error::field("consolidated", "a cost center or a project is one company's; leave them empty to add up the group"));
        }
        Ok(Some(Group::of(tx, ctx, co).await?))
    }
}

/// How a group's companies translate into the parent's currency (IAS 21): assets and liabilities
/// at the closing rate; income, expense and equity at the rate of their own day where the books
/// have one (the latest on or before it, direct else inverted, as a document takes its rate), else
/// at the closing rate. What that leaves unbalanced in a company's books is its translation reserve.
struct Rates {
    closing: HashMap<Uuid, Decimal>,
    /// A foreign company's rates by day, in order: direct, and to be inverted.
    days: HashMap<Uuid, (Vec<(NaiveDate, Decimal)>, Vec<(NaiveDate, Decimal)>)>,
}

impl Rates {
    /// The rate a company's line on an account of `root` takes on `day`.
    fn of(&self, company: Uuid, root: &str, day: NaiveDate) -> Option<Decimal> {
        let closing = *self.closing.get(&company)?;
        let Some((direct, inverse)) = self.days.get(&company).filter(|_| matches!(root, "Income" | "Expense" | "Equity")) else { return Some(closing) };
        let latest = |v: &Vec<(NaiveDate, Decimal)>| v.iter().take_while(|(d, _)| *d <= day).last().map(|(_, r)| *r);
        let rate = match latest(direct) {
            Some(r) => Some(r),
            None => latest(inverse).filter(|r| !r.is_zero()).map(|r| (Decimal::ONE / r).round_dp(9)),
        };
        Some(rate.unwrap_or(closing))
    }

    /// What a line translated at the day's rate leaves over the closing rate: summed over a
    /// company's lines that stay in the group, the reserve that balances its translated books.
    fn reserve(&self, company: Uuid, root: &str, day: NaiveDate, net: Decimal) -> Decimal {
        match (self.of(company, root, day), self.closing.get(&company)) {
            (Some(rate), Some(closing)) => net * (rate - closing),
            _ => Decimal::ZERO,
        }
    }
}

// The SQL every group figure shares: the lines of the group's companies with their account and
// party ($1 the tenant, $2 the group's companies, $3 its parent).
macro_rules! group_lines {
    () => {
        "journal_line_in_book l join e_account a on a.tenant_id = l.tenant_id and a.id = l.account_id \
         left join e_customer c on c.tenant_id = l.tenant_id and c.id = l.customer_id \
         left join e_supplier s on s.tenant_id = l.tenant_id and s.id = l.supplier_id"
    };
}

/// The group company a line's customer or supplier represents.
macro_rules! party_company {
    () => {
        "case when coalesce(c.represents_company, s.represents_company) = any($2) then coalesce(c.represents_company, s.represents_company) end"
    };
}

/// Whether a line on an account marked Eliminate in Consolidation is business within the group:
/// its entry is with no customer or supplier outside it, and it is not the parent's own equity.
macro_rules! cancels {
    () => {
        "case when a.eliminate_in_consolidation and not (l.company_id = $3 and a.root_type = 'Equity') then not exists ( \
           select 1 from journal_line o left join e_customer oc on oc.tenant_id = o.tenant_id and oc.id = o.customer_id \
           left join e_supplier os on os.tenant_id = o.tenant_id and os.id = o.supplier_id \
           where o.tenant_id = l.tenant_id and o.posting_date = l.posting_date and o.entry_id = l.entry_id \
           and num_nonnulls(o.customer_id, o.supplier_id) = 1 and not coalesce(coalesce(oc.represents_company, os.represents_company) = any($2), false)) \
         else false end"
    };
}

/// The share of `company` the owners of `top` hold: each holding along the chain of parents up to
/// it, multiplied (`above`: a company's parent and the share of it that parent holds).
fn held_through(company: Uuid, top: Uuid, above: &HashMap<Uuid, (Option<Uuid>, Decimal)>) -> Decimal {
    let (mut share, mut at) = (Decimal::ONE, company);
    for _ in 0..64 {
        if at == top {
            return share;
        }
        match above.get(&at) {
            Some((Some(parent), part)) => {
                share *= *part;
                at = *parent;
            }
            _ => break,
        }
    }
    share
}

/// The non-controlling interests in a group's books (IFRS 10), from what each company holds and
/// earned itself: the share of it held outside the group (one less what the group's owners hold
/// through the chain above it) of its own net assets on `on` at its closing rate, and of its own
/// profit over `[from, to]` at the rate of each day ([`Rates`]). A company's investments in the
/// group's companies (asset accounts marked Eliminate in Consolidation, with no customer or
/// supplier) are left out of its net assets, so that a chain is not counted twice; what it owes or is
/// owed by the group's companies stays in, as it is that company's. Per company: (share outside,
/// net assets, profit, the interest in net assets, the interest in profit).
async fn non_controlling(
    tx: &mut Tx,
    ctx: &Ctx,
    co: &ReportCompany,
    g: &Group,
    rates: &Rates,
    from: Option<NaiveDate>,
    on: NaiveDate,
) -> Result<Vec<(Uuid, Decimal, Decimal, Decimal, Decimal, Decimal)>> {
    let outside: Vec<(Uuid, Decimal)> = g.members.iter().map(|m| (m.0, Decimal::ONE - g.held.get(&m.0).copied().unwrap_or(Decimal::ONE))).collect();
    if outside.iter().all(|o| o.1.is_zero()) {
        return Ok(vec![]);
    }
    let lines: Vec<(Uuid, String, NaiveDate, Decimal)> = sqlx::query_as(concat!(
        "select l.company_id, a.root_type, l.posting_date, sum(l.debit - l.credit) from ",
        group_lines!(),
        " where l.tenant_id = $1 and l.company_id = any($2) and l.posting_date <= $4 \
          and not (a.root_type = 'Asset' and a.eliminate_in_consolidation and l.customer_id is null and l.supplier_id is null) \
          and (a.root_type in ('Asset', 'Liability') or ($3::date is not null and l.posting_date >= $3 and a.root_type in ('Income', 'Expense') \
               and not exists (select 1 from journal_entry e where e.tenant_id = l.tenant_id and e.id = l.entry_id and e.source_entity = any($5)))) \
          group by 1, 2, 3"
    ))
    .bind(ctx.tenant)
    .bind(&g.ids)
    .bind(from)
    .bind(on)
    .bind(CLOSING_SOURCES.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    .fetch_all(&mut **tx)
    .await?;
    let mut figures: HashMap<Uuid, (Decimal, Decimal)> = HashMap::new();
    for (company, root, day, net) in lines {
        let Some(rate) = rates.of(company, &root, day) else { continue };
        let f = figures.entry(company).or_default();
        if matches!(root.as_str(), "Asset" | "Liability") {
            f.0 += net * rate;
        } else {
            f.1 -= net * rate;
        }
    }
    let r = |v: Decimal| v.round_dp(co.precision);
    Ok(outside
        .into_iter()
        .filter(|o| !o.1.is_zero())
        .map(|(company, share)| {
            let (assets, profit) = figures.get(&company).copied().unwrap_or_default();
            (company, share, r(assets), r(profit), r(assets * share), r(profit * share))
        })
        .collect())
}

/// The accounts of a group's companies: (id, company, name, number, root type, parent account), in chart order.
type GroupAcc = (Uuid, Uuid, String, Option<String>, String, Option<Uuid>);

async fn group_accounts(tx: &mut Tx, ctx: &Ctx, g: &Group) -> Result<Vec<GroupAcc>> {
    Ok(sqlx::query_as(
        "select id, company, account_name, account_number, root_type, parent_account from e_account where tenant_id = $1 and company = any($2) \
         order by account_number nulls last, account_name",
    )
    .bind(ctx.tenant)
    .bind(&g.ids)
    .fetch_all(&mut **tx)
    .await?)
}

/// The parent's account that the `i`th of `accs` is: the parent's own are themselves, another
/// company's the parent's with the same number, else the same name.
fn same_account(accs: &[GroupAcc], top: Uuid) -> impl Fn(usize) -> Option<usize> + '_ {
    let parents = || accs.iter().enumerate().filter(move |(_, a)| a.1 == top);
    let by_number: HashMap<&str, usize> = parents().filter_map(|(i, a)| a.3.as_deref().filter(|n| !n.is_empty()).map(|n| (n, i))).collect();
    let by_name: HashMap<&str, usize> = parents().map(|(i, a)| (a.2.as_str(), i)).collect();
    move |i| {
        let a = &accs[i];
        if a.1 == top {
            return Some(i);
        }
        a.3.as_deref().filter(|n| !n.is_empty()).and_then(|n| by_number.get(n)).or_else(|| by_name.get(a.2.as_str())).copied()
    }
}

/// Debit minus credit per account of the parent's chart over `[from, to]`, the group added up: each
/// company translated ([`Rates`]), business between them eliminated, entries from the `skip`
/// sources left out, and each account shown on the parent's that it is ([`same_account`]) or else on
/// the nearest one above it that is, at the least the parent's top account of its type. `.1` is the
/// translation reserve over the same days, as equity (credit positive).
#[allow(clippy::too_many_arguments)]
async fn group_balances(
    tx: &mut Tx,
    ctx: &Ctx,
    co: &ReportCompany,
    g: &Group,
    rates: &Rates,
    from: Option<NaiveDate>,
    to: NaiveDate,
    skip: &[&str],
) -> Result<(HashMap<Uuid, Decimal>, Decimal)> {
    let mut out: HashMap<Uuid, Decimal> = HashMap::new();
    let mut reserve = Decimal::ZERO;
    for m in group_moves(tx, ctx, co, g, from, to, skip).await? {
        let Some(rate) = rates.of(m.company, &m.root, m.day) else { continue };
        if !m.eliminated {
            reserve += rates.reserve(m.company, &m.root, m.day, m.net);
            *out.entry(m.shown).or_default() += m.net * rate;
        }
    }
    Ok((out.into_iter().map(|(a, v)| (a, v.round_dp(co.precision))).collect(), reserve.round_dp(co.precision)))
}

/// One day's lines of a group's company on one account: the account, the parent's account it
/// shows on (itself when eliminated), its root type, whether it is business within the group
/// (eliminated), and debit less credit.
struct GroupMove {
    company: Uuid,
    account: Uuid,
    shown: Uuid,
    root: String,
    day: NaiveDate,
    eliminated: bool,
    net: Decimal,
}

/// The lines of a group's companies over `[from, to]`, per company, account and day, entries from
/// the `skip` sources left out, each with the parent's account it shows on ([`group_balances`]).
#[allow(clippy::too_many_arguments)]
async fn group_moves(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, g: &Group, from: Option<NaiveDate>, to: NaiveDate, skip: &[&str]) -> Result<Vec<GroupMove>> {
    let accs = group_accounts(tx, ctx, g).await?;
    let index: HashMap<Uuid, usize> = accs.iter().enumerate().map(|(i, a)| (a.0, i)).collect();
    let same = same_account(&accs, co.id);
    let top = |root: &str| accs.iter().find(|a| a.1 == co.id && a.4 == root && a.5.is_none()).map(|a| a.0);
    let shown_on = |i: usize| -> Result<Uuid> {
        let mut j = i;
        for _ in 0..64 {
            if let Some(t) = same(j) {
                return Ok(accs[t].0);
            }
            match accs[j].5.and_then(|p| index.get(&p)) {
                Some(&up) => j = up,
                None => break,
            }
        }
        let a = &accs[i];
        top(&a.4).ok_or_else(|| Error::invalid(format!("{} has no {} account to show {} under", co.name, a.4, label_of(a.3.as_deref(), &a.2))))
    };
    // Per day, for the day's rate; the fourth marks business within the group, eliminated (and so
    // no part of the reserve: it nets out in its own company's books).
    let lines: Vec<(Uuid, Uuid, NaiveDate, bool, Decimal)> = sqlx::query_as(concat!(
        "select l.company_id, l.account_id, l.posting_date, (",
        party_company!(),
        ") is not null or ",
        cancels!(),
        ", sum(l.debit - l.credit) from ",
        group_lines!(),
        " where l.tenant_id = $1 and l.company_id = any($2) and ($4::date is null or l.posting_date >= $4) and l.posting_date <= $5 \
          and (cardinality($6::text[]) = 0 or not exists (select 1 from journal_entry e where e.tenant_id = l.tenant_id and e.id = l.entry_id and e.source_entity = any($6))) \
          group by 1, 2, 3, 4"
    ))
    .bind(ctx.tenant)
    .bind(&g.ids)
    .bind(co.id)
    .bind(from)
    .bind(to)
    .bind(skip.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    .fetch_all(&mut **tx)
    .await?;
    let mut out = Vec::with_capacity(lines.len());
    for (company, account, day, eliminated, net) in lines {
        let Some(&i) = index.get(&account) else { continue };
        let shown = if eliminated { account } else { shown_on(i)? };
        out.push(GroupMove { company, account, shown, root: accs[i].4.clone(), day, eliminated, net });
    }
    Ok(out)
}

/// The trial balance of a group: the company asked for and every company under it, each one
/// translated into the parent's currency at its latest rate on or before the end date and shown on
/// the parent's chart (by account number, else by name; an account the parent does not have shows
/// on its own, with its company's name). Business between the group's companies cancels out:
/// lines whose customer or supplier represents one of the group's companies, and lines on accounts
/// marked Eliminate in Consolidation unless their entry is with someone outside the group (a
/// customer or supplier that is not one of its companies). The parent's own equity stays: it is
/// the group's. An entry eliminated only in part (an intercompany sale booked to an account that is
/// not eliminated, say) leaves the intercompany difference; what two companies say they owe each
/// other is set side by side in `meta.intercompany_balances`. Companies in another currency are
/// translated as [`Rates`] says, and what that leaves is the foreign currency translation reserve.
async fn consolidated_trial_balance(k: &Kernel, tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let (from, to) = period(p, co)?;
    let year_start = fy_start(from, co.fy_month);
    let g = Group::of(tx, ctx, co).await?;
    let rates = g.rates(k, tx, ctx, co, to, "to_date").await?;
    let accs = group_accounts(tx, ctx, &g).await?;
    let index: HashMap<Uuid, usize> = accs.iter().enumerate().map(|(i, a)| (a.0, i)).collect();
    let same = same_account(&accs, co.id);
    // (company, account, the group company the line's party represents, whether it is on an
    // eliminated account in business within the group, the day, the balance before the period, the
    // part of it from this fiscal year, the period's debits and credits, and every debit and credit
    // up to the end): per day, for the day's rate.
    #[allow(clippy::type_complexity)]
    let lines: Vec<(Uuid, Uuid, Option<Uuid>, bool, NaiveDate, Decimal, Decimal, Decimal, Decimal, Decimal, Decimal)> = sqlx::query_as(concat!(
        "select l.company_id, l.account_id, ",
        party_company!(),
        ", ",
        cancels!(),
        ", l.posting_date, coalesce(sum(l.debit - l.credit) filter (where l.posting_date < $4), 0), \
           coalesce(sum(l.debit - l.credit) filter (where l.posting_date >= $5 and l.posting_date < $4), 0), \
           coalesce(sum(l.debit) filter (where l.posting_date >= $4), 0), coalesce(sum(l.credit) filter (where l.posting_date >= $4), 0), \
           sum(l.debit), sum(l.credit) from ",
        group_lines!(),
        " where l.tenant_id = $1 and l.company_id = any($2) and l.posting_date <= $6 group by 1, 2, 3, 4, 5"
    ))
    .bind(ctx.tenant)
    .bind(&g.ids)
    .bind(co.id)
    .bind(from)
    .bind(year_start)
    .bind(to)
    .fetch_all(&mut **tx)
    .await?;
    let mut sums: HashMap<usize, [Decimal; 3]> = HashMap::new();
    let mut eliminated: HashMap<Uuid, (Decimal, Decimal)> = HashMap::new();
    // What a group company's books say another owes it (a negative amount: what it owes the other).
    let mut owed: HashMap<(Uuid, Uuid), Decimal> = HashMap::new();
    let mut prior_pl = Decimal::ZERO;
    // The translation reserve: before the period, and over it.
    let (mut reserve_before, mut reserve) = (Decimal::ZERO, Decimal::ZERO);
    for (company, account, with, cancels, day, before, this_year, dr, cr, all_dr, all_cr) in lines {
        let Some(&i) = index.get(&account) else { continue };
        let Some(rate) = rates.of(company, &accs[i].4, day) else { continue };
        // Business within the group nets out in its own company's books, and is no part of the reserve.
        if !cancels && with.is_none() {
            let left = rates.reserve(company, &accs[i].4, day, all_dr - all_cr);
            reserve += left;
            if day < from {
                reserve_before += left;
            }
        }
        if let Some(with) = with {
            *owed.entry((company, with)).or_default() += (all_dr - all_cr) * rate;
        }
        if cancels || with.is_some() {
            let e = eliminated.entry(company).or_default();
            e.0 += all_dr * rate;
            e.1 += all_cr * rate;
            continue;
        }
        // Income and expense restart every fiscal year, as in a company's trial balance.
        let opening = if matches!(accs[i].4.as_str(), "Income" | "Expense") {
            prior_pl += (before - this_year) * rate;
            this_year
        } else {
            before
        };
        let s = sums.entry(same(i).unwrap_or(i)).or_default();
        s[0] += opening * rate;
        s[1] += dr * rate;
        s[2] += cr * rate;
    }
    let mut shown: Vec<usize> = sums.keys().copied().collect();
    shown.sort_by_key(|&i| (g.position(accs[i].1), i));
    let r = |v: Decimal| v.round_dp(co.precision);
    let mut tb = Tb::default();
    for i in shown {
        let [opening, dr, cr] = sums[&i].map(r);
        if opening.is_zero() && dr.is_zero() && cr.is_zero() {
            continue;
        }
        let (_, company, name, number, root, _) = &accs[i];
        let account = label_of(number.as_deref(), name);
        let account = if *company == co.id { account } else { format!("{account} ({})", g.members[g.position(*company)].1) };
        tb.push(account, root, opening, dr, cr);
    }
    if !r(prior_pl).is_zero() {
        tb.push(EARLIER_YEARS.into(), "Equity", r(prior_pl), Decimal::ZERO, Decimal::ZERO);
    }
    // What translation leaves, as the books' own figures would: credit when the closing rate made
    // the company's net assets worth more than the rates its income and equity were taken at.
    let (opening_reserve, moved) = (r(-reserve_before), r(-(reserve - reserve_before)));
    if !opening_reserve.is_zero() || !moved.is_zero() {
        tb.push(TRANSLATION_RESERVE.into(), "Equity", opening_reserve, moved.max(Decimal::ZERO), (-moved).max(Decimal::ZERO));
    }
    // What is left once the group's business with itself is taken out balances only if whole
    // entries were; the rest (and rounding the translated amounts) shows here.
    let t = tb.totals;
    let (opening, movement) = (t[0] - t[1], t[2] - t[3]);
    if !opening.is_zero() || !movement.is_zero() {
        tb.push(INTERCOMPANY_DIFFERENCE.into(), "Equity", -opening, (-movement).max(Decimal::ZERO), movement.max(Decimal::ZERO));
    }
    // Each pair once: what the first says the second owes it, and what the second says it owes.
    let mut balances = Vec::new();
    let mut disagree = Decimal::ZERO;
    for (x, (xid, xname, ..)) in g.members.iter().enumerate() {
        for (yid, yname, ..) in &g.members[x + 1..] {
            let says = r(owed.get(&(*xid, *yid)).copied().unwrap_or_default());
            let other = r(-owed.get(&(*yid, *xid)).copied().unwrap_or_default());
            if says.is_zero() && other.is_zero() {
                continue;
            }
            disagree += (says - other).abs();
            balances.push(json!({"company": xname, "counterparty": yname, "company_says": money(says), "counterparty_says": money(other), "difference": money(says - other)}));
        }
    }
    let companies: Vec<Value> = g
        .members
        .iter()
        .map(|(id, name, _, currency)| {
            let (dr, cr) = eliminated.get(id).copied().unwrap_or_default();
            json!({"company": name, "currency": currency, "rate": money(rates.closing[id]), "eliminated_debit": money(r(dr)), "eliminated_credit": money(r(cr))})
        })
        .collect();
    Ok(tb.report(json!({
        "from_date": from, "to_date": to, "rates_on": to, "companies": companies,
        "translation": "assets and liabilities at the closing rate; income, expense and equity at the rate of their day where the books have one, else the closing rate",
        "translation_reserve": money(r(reserve)),
        "intercompany_difference": money(-(opening + movement)),
        "intercompany_balances": balances, "intercompany_balances_disagree_by": money(disagree),
    })))
}

const INTERCOMPANY_DIFFERENCE: &str = "Intercompany difference (entries eliminated in part)";
const TRANSLATION_RESERVE: &str = "Foreign currency translation reserve";

async fn general_ledger(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let (from, to) = period(p, co)?;
    // A group account is every account below it: a figure of a statement opens the entries behind it.
    let accounts: Option<Vec<Uuid>> = match p.uuid("account")? {
        Some(root) => Some(
            sqlx::query_scalar(
                "with recursive t(id, depth) as (select id, 0 from e_account where tenant_id = $1 and company = $2 and id = $3 \
                 union all select a.id, t.depth + 1 from e_account a join t on a.parent_account = t.id where a.tenant_id = $1 and t.depth < 64) select id from t",
            )
            .bind(ctx.tenant)
            .bind(co.id)
            .bind(root)
            .fetch_all(&mut **tx)
            .await?,
        ),
        None => None,
    };
    let dims = dims(tx, ctx, p).await?;
    // The journal keeps the id it was posted under: a merged party is every id it has had.
    let customer = match p.uuid("customer")? {
        Some(id) => Some(ferrum_kernel::merge::merged_ids(tx, ctx.tenant, "Customer", id).await?),
        None => None,
    };
    let supplier = match p.uuid("supplier")? {
        Some(id) => Some(ferrum_kernel::merge::merged_ids(tx, ctx.tenant, "Supplier", id).await?),
        None => None,
    };
    let skip: Vec<String> =
        if p.str("exclude_closing").is_some_and(|v| v == "true" || v == "1") { CLOSING_SOURCES.iter().map(|s| s.to_string()).collect() } else { vec![] };
    let opening: Decimal = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "select coalesce(sum(l.debit - l.credit), 0) from journal_line_in_book l where l.tenant_id = $1 and l.company_id = $2 and l.posting_date < $3 \
         and ($4::uuid[] is null or l.account_id = any($4)) and ($5::uuid[] is null or l.customer_id = any($5)) and ($6::uuid[] is null or l.supplier_id = any($6)) \
         and {} \
         and (cardinality($7::text[]) = 0 or not exists (select 1 from journal_entry e where e.tenant_id = l.tenant_id and e.id = l.entry_id and e.source_entity = any($7)))",
        dims_sql(8)
    )))
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(from)
    .bind(&accounts)
    .bind(&customer)
    .bind(&supplier)
    .bind(&skip)
    .bind(&dims.cost_centers)
    .bind(dims.project)
    .bind(&dims.dims)
    .bind(&dims.without)
    .fetch_one(&mut **tx)
    .await?;
    // Grouped by a dimension: the lines by its value (those without it last), each value subtotalled.
    let group_by = p.str("group_by").map(str::trim).filter(|c| !c.is_empty());
    let group_col = match group_by {
        None => "null::text",
        Some("cost_center") => "l.cost_center_id::text",
        Some("project") => "l.project_id::text",
        Some(_) => "l.dims ->> $14",
    };
    #[allow(clippy::type_complexity)]
    let lines: Vec<(NaiveDate, String, String, Option<String>, Uuid, Option<String>, Decimal, Decimal, Option<String>, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select l.posting_date, coalesce(a.account_number || ' - ', '') || a.account_name, e.source_entity, e.source_number, e.source_id, \
         coalesce(c.customer_name, s.supplier_name), l.debit, l.credit, l.remarks, {group_col} \
         from journal_line_in_book l join journal_entry e on e.tenant_id = l.tenant_id and e.id = l.entry_id \
         join e_account a on a.tenant_id = l.tenant_id and a.id = l.account_id \
         left join e_customer c on c.tenant_id = l.tenant_id and c.id = l.customer_id \
         left join e_supplier s on s.tenant_id = l.tenant_id and s.id = l.supplier_id \
         where l.tenant_id = $1 and l.company_id = $2 and l.posting_date between $3 and $4 \
         and ($5::uuid[] is null or l.account_id = any($5)) and ($6::uuid[] is null or l.customer_id = any($6)) and ($7::uuid[] is null or l.supplier_id = any($7)) \
         and (cardinality($9::text[]) = 0 or e.source_entity <> all($9)) and {} and ($14::text is null or true) \
         order by {group_col} nulls last, l.posting_date, e.created_at, l.entry_id, l.line_no limit $8",
        dims_sql(10)
    )))
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(from)
    .bind(to)
    .bind(&accounts)
    .bind(&customer)
    .bind(&supplier)
    .bind(MAX_ROWS + 1)
    .bind(&skip)
    .bind(&dims.cost_centers)
    .bind(dims.project)
    .bind(&dims.dims)
    .bind(&dims.without)
    .bind(group_by)
    .fetch_all(&mut **tx)
    .await?;
    let truncated = lines.len() as i64 > MAX_ROWS;
    let group_entity = match group_by {
        Some("cost_center") => Some("CostCenter".to_string()),
        Some("project") => Some("Project".to_string()),
        Some(code) => crate::dimensions::load(tx, ctx).await?.into_iter().find(|d| d.code == code).and_then(|d| d.entity),
        None => None,
    };
    let mut names: HashMap<String, String> = HashMap::new();
    for v in lines.iter().filter_map(|l| l.9.clone()) {
        if let std::collections::hash_map::Entry::Vacant(e) = names.entry(v) {
            let name = crate::dimensions::label(tx, ctx, group_entity.as_deref(), e.key()).await?;
            e.insert(name);
        }
    }
    let mut balance = opening;
    let mut rows = vec![
        json!({"posting_date": from, "account": "Opening", "debit": money(opening.max(Decimal::ZERO)), "credit": money((-opening).max(Decimal::ZERO)), "balance": money(opening), "_bold": true}),
    ];
    let (mut tdr, mut tcr) = (Decimal::ZERO, Decimal::ZERO);
    // The group being written, and its debits and credits.
    let mut open: Option<(Option<String>, Decimal, Decimal)> = None;
    let group_name = |g: &Option<String>| match (g, group_by) {
        (Some(v), _) => names.get(v).cloned().unwrap_or_else(|| v.clone()),
        (None, Some(code)) => format!("No {code}"),
        (None, None) => String::new(),
    };
    let subtotal = |rows: &mut Vec<Value>, g: &Option<String>, dr: Decimal, cr: Decimal| {
        rows.push(json!({"account": format!("Total {}", group_name(g)), "group": group_name(g), "debit": money(dr), "credit": money(cr), "_bold": true}));
    };
    for (day, acc, entity, number, sid, party, dr, cr, remarks, g) in lines.into_iter().take(MAX_ROWS as usize) {
        if group_by.is_some() {
            match &mut open {
                Some((was, gdr, gcr)) if *was == g => {
                    *gdr += dr;
                    *gcr += cr;
                }
                _ => {
                    if let Some((was, gdr, gcr)) = open.take() {
                        subtotal(&mut rows, &was, gdr, gcr);
                    }
                    open = Some((g.clone(), dr, cr));
                }
            }
        }
        balance += dr - cr;
        tdr += dr;
        tcr += cr;
        rows.push(json!({"posting_date": day, "account": acc, "voucher_type": entity, "voucher_no": number, "voucher_id": sid, "party": party,
            "debit": money(dr), "credit": money(cr), "balance": money(balance), "remarks": remarks, "group": group_by.map(|_| group_name(&g))}));
    }
    if let Some((was, gdr, gcr)) = open {
        subtotal(&mut rows, &was, gdr, gcr);
    }
    rows.push(json!({"account": "Closing", "debit": money(tdr), "credit": money(tcr), "balance": money(balance), "_bold": true}));
    let mut out = json!({
        "columns": [col("posting_date", "Date", "date"), col("account", "Account", "data"), col("voucher_type", "Voucher Type", "data"),
            col("voucher_no", "Voucher No", "data"), col("party", "Party", "data"), col("debit", "Debit", "currency"), col("credit", "Credit", "currency"),
            col("balance", "Balance (Dr - Cr)", "currency"), col("remarks", "Remarks", "data")],
        "rows": rows,
        "meta": {"from_date": from, "to_date": to, "truncated": truncated},
    });
    // The column a grouped ledger shows its group in, and the line fields the others show (K0-7).
    let group_field = group_by.map(|c| dimension_field(c).1);
    let group_fields = [group_field.unwrap_or_default()];
    let mut shown: Vec<(&str, &[&str])> = vec![("party", &["customer", "supplier"][..]), ("remarks", &["remarks"][..])];
    if group_field.is_some() {
        if let Some(cols) = out["columns"].as_array_mut() {
            cols.push(col("group", "Group", "data"));
        }
        shown.push(("group", &group_fields[..]));
    }
    keep_readable_columns(ctx, "JournalEntryAccount", &mut out, &shown);
    Ok(out)
}

/// What each period of a statement came to, for the interface to head its columns with.
fn periods_meta(spans: &[(NaiveDate, NaiveDate)], labels: &[String], figures: &[(&str, &[Decimal])]) -> Vec<Value> {
    spans
        .iter()
        .enumerate()
        .map(|(i, (from, to))| {
            let mut m = json!({"key": key(i), "label": labels[i], "from_date": from, "to_date": to});
            for (name, values) in figures {
                m[*name] = money(values[i]);
            }
            m
        })
        .collect()
}

async fn profit_and_loss(k: &Kernel, tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let (from, to) = period(p, co)?;
    let spans = spans(p, from, to)?;
    let group = Group::asked(tx, ctx, co, p).await?;
    let dims = dims(tx, ctx, p).await?;
    let accs = accounts(tx, ctx, co).await?;
    let mut bals = Vec::new();
    // The part of each period's profit that is non-controlling interests', and how it is made up.
    let (mut minority, mut minority_of) = (Vec::new(), Vec::new());
    let by = match &group {
        Some(_) if p.str("group_by").is_some() => return Err(Error::field("group_by", "a group's consolidated statement is not grouped by a dimension")),
        Some(_) => None,
        None => grouped(tx, ctx, co, p, &dims, Some(from), to).await?,
    };
    if let Some(by) = &by {
        for (_, d) in by {
            bals.push(balances_where(tx, ctx, co, Some(from), to, CLOSING_SOURCES, d).await?);
        }
        return Ok(by_dimension(profit_and_loss_rows(&accs, &bals, co).0, by, json!({"from_date": from, "to_date": to})));
    }
    for (f, t) in &spans {
        bals.push(match &group {
            Some(g) => {
                let rates = g.rates(k, tx, ctx, co, *t, "to_date").await?;
                let parts = non_controlling(tx, ctx, co, g, &rates, Some(*f), *t).await?;
                minority.push(parts.iter().map(|p| p.5).sum::<Decimal>());
                minority_of.push(parts);
                group_balances(tx, ctx, co, g, &rates, Some(*f), *t, CLOSING_SOURCES).await?.0
            }
            None => balances_where(tx, ctx, co, Some(*f), *t, CLOSING_SOURCES, &dims).await?,
        });
    }
    let (mut rows, income, expense, net) = profit_and_loss_rows(&accs, &bals, co);
    let split = minority.iter().any(|m| !m.is_zero());
    let owners: Vec<Decimal> = net.iter().zip(minority.iter().chain(std::iter::repeat(&Decimal::ZERO))).map(|(n, m)| *n - *m).collect();
    if split {
        let mut row = json!({"account": "Attributable to owners of the parent", "_indent": 1});
        amounts(&mut row, &owners);
        rows.push(row);
        let mut row = json!({"account": "Attributable to non-controlling interests", "_indent": 1});
        amounts(&mut row, &minority);
        rows.push(row);
    }
    let labels: Vec<String> = spans.iter().map(|(f, t)| periods::label(*f, *t)).collect();
    let mut meta = json!({"from_date": from, "to_date": to, "periods": periods_meta(&spans, &labels, &[("income", &income), ("expense", &expense), ("net_profit", &net)])});
    if let Some(g) = &group {
        meta["companies"] = json!(g.names());
        if split {
            meta["non_controlling_interests"] = minority_json(g, &minority_of[0]);
        }
    }
    let mut totals = json!({"income": money(income[0]), "expense": money(expense[0]), "net_profit": money(net[0])});
    if split {
        totals["profit_attributable_to_owners"] = money(owners[0]);
        totals["profit_attributable_to_non_controlling_interests"] = money(minority[0]);
    }
    Ok(json!({
        "columns": statement_columns(&labels),
        "rows": rows,
        "totals": totals,
        "meta": meta,
    }))
}

/// Income and expense trees over `bals` (one per column), their totals and the net.
fn profit_and_loss_rows(accs: &[Acc], bals: &[HashMap<Uuid, Decimal>], co: &ReportCompany) -> (Vec<Value>, Vec<Decimal>, Vec<Decimal>, Vec<Decimal>) {
    let (inc_nodes, income) = tree(accs, bals, "Income", co.precision);
    let (exp_nodes, expense) = tree(accs, bals, "Expense", co.precision);
    let net: Vec<Decimal> = income.iter().zip(&expense).map(|(i, e)| *i - *e).collect();
    let mut rows = vec![json!({"account": "Income", "_bold": true})];
    rows.extend(node_rows(&inc_nodes, 1));
    rows.push(total_row("Total Income", &income));
    rows.push(json!({"account": "Expenses", "_bold": true}));
    rows.extend(node_rows(&exp_nodes, 1));
    rows.push(total_row("Total Expenses", &expense));
    let whole: Decimal = net.iter().sum();
    rows.push(total_row(if whole >= Decimal::ZERO { "Net Profit" } else { "Net Loss" }, &net));
    (rows, income, expense, net)
}

/// A statement grouped by a dimension: a column per value (`amount`, `amount_1`...) and the total of
/// them all, which is the statement as it would be without grouping.
fn by_dimension(rows: Vec<Value>, by: &[(String, Dims)], mut meta: Value) -> Value {
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|mut r| {
            if let Value::Object(m) = &mut r {
                m.remove("change");
                m.remove("change_pct");
                if m.contains_key("amount") {
                    let total: Decimal = (0..by.len()).filter_map(|i| m.get(&key(i)).and_then(Value::as_str).and_then(|v| v.parse::<Decimal>().ok())).sum();
                    m.insert("total".into(), money(total));
                }
            }
            r
        })
        .collect();
    let mut cols = vec![col("account", "Account", "data")];
    cols.extend(by.iter().enumerate().map(|(i, (l, _))| col(&key(i), l, "currency")));
    cols.push(col("total", "Total", "currency"));
    meta["groups"] = json!(by.iter().enumerate().map(|(i, (l, _))| json!({"key": key(i), "label": l})).collect::<Vec<_>>());
    json!({"columns": cols, "rows": rows, "meta": meta})
}

/// How the non-controlling interests are made up, company by company ([`non_controlling`]).
fn minority_json(g: &Group, parts: &[(Uuid, Decimal, Decimal, Decimal, Decimal, Decimal)]) -> Value {
    json!(parts
        .iter()
        .map(|(company, share, assets, profit, in_assets, in_profit)| {
            json!({"company": g.members[g.position(*company)].1, "held_outside_pct": money((*share * Decimal::ONE_HUNDRED).round_dp(4)),
                   "net_assets": money(*assets), "profit": money(*profit), "interest_in_net_assets": money(*in_assets), "interest_in_profit": money(*in_profit)})
        })
        .collect::<Vec<_>>())
}

async fn balance_sheet(k: &Kernel, tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let as_of = p.date("as_of")?.unwrap_or_else(today);
    let on = days(p, as_of)?;
    let group = Group::asked(tx, ctx, co, p).await?;
    let accs = accounts(tx, ctx, co).await?;
    let dims = dims(tx, ctx, p).await?;
    let by = match &group {
        Some(_) if p.str("group_by").is_some() => return Err(Error::field("group_by", "a group's consolidated statement is not grouped by a dimension")),
        Some(_) => None,
        None => grouped(tx, ctx, co, p, &dims, None, as_of).await?,
    };
    if let Some(by) = &by {
        let mut bals = Vec::new();
        for (_, d) in by {
            bals.push(balances_where(tx, ctx, co, None, as_of, &[], d).await?);
        }
        let mut rows = Vec::new();
        for (root, heading) in [("Asset", "Assets"), ("Liability", "Liabilities"), ("Equity", "Equity")] {
            let (nodes, total) = tree(&accs, &bals, root, co.precision);
            rows.push(json!({"account": heading, "_bold": true}));
            rows.extend(node_rows(&nodes, 1));
            if root == "Equity" {
                let (_, income) = tree(&accs, &bals, "Income", co.precision);
                let (_, expense) = tree(&accs, &bals, "Expense", co.precision);
                let unclosed: Vec<Decimal> = income.iter().zip(&expense).map(|(i, e)| *i - *e).collect();
                let mut open = json!({"account": "Profit/loss not yet closed to equity", "_indent": 1});
                amounts(&mut open, &unclosed);
                rows.push(open);
                rows.push(total_row("Total Equity", &total.iter().zip(&unclosed).map(|(e, u)| *e + *u).collect::<Vec<_>>()));
            } else {
                rows.push(total_row(&format!("Total {heading}"), &total));
            }
        }
        return Ok(by_dimension(rows, by, json!({"as_of": as_of})));
    }
    let mut bals = Vec::new();
    let mut reserves = Vec::new();
    // The part of each day's equity that is non-controlling interests', and how it is made up.
    let (mut minority, mut minority_of) = (Vec::new(), Vec::new());
    for day in &on {
        bals.push(match &group {
            Some(g) => {
                let rates = g.rates(k, tx, ctx, co, *day, "as_of").await?;
                let parts = non_controlling(tx, ctx, co, g, &rates, None, *day).await?;
                minority.push(parts.iter().map(|p| p.4).sum::<Decimal>());
                minority_of.push(parts);
                let (b, reserve) = group_balances(tx, ctx, co, g, &rates, None, *day, &[]).await?;
                reserves.push(reserve);
                b
            }
            None => balances_where(tx, ctx, co, None, *day, &[], &dims).await?,
        });
    }
    let reserves = reserves.iter().any(|r| !r.is_zero()).then_some(reserves);
    let (asset_nodes, assets) = tree(&accs, &bals, "Asset", co.precision);
    let (liab_nodes, liabilities) = tree(&accs, &bals, "Liability", co.precision);
    let (eq_nodes, equity) = tree(&accs, &bals, "Equity", co.precision);
    let (_, income) = tree(&accs, &bals, "Income", co.precision);
    let (_, expense) = tree(&accs, &bals, "Expense", co.precision);
    let unclosed: Vec<Decimal> = income.iter().zip(&expense).map(|(i, e)| *i - *e).collect();
    let mut all_equity: Vec<Decimal> = equity.iter().zip(&unclosed).map(|(e, u)| *e + *u).collect();
    for (e, r) in all_equity.iter_mut().zip(reserves.iter().flatten()) {
        *e += *r;
    }
    // A group's books are short by what was eliminated only in part (see the consolidated trial balance).
    let residue: Vec<Decimal> = match group {
        Some(_) => assets.iter().zip(&liabilities).zip(&all_equity).map(|((a, l), e)| *a - *l - *e).collect(),
        None => vec![],
    };
    let residue = residue.iter().any(|r| !r.is_zero()).then_some(residue);
    for (e, r) in all_equity.iter_mut().zip(residue.iter().flatten()) {
        *e += *r;
    }
    let total: Vec<Decimal> = liabilities.iter().zip(&all_equity).map(|(l, e)| *l + *e).collect();
    let mut rows = vec![json!({"account": "Assets", "_bold": true})];
    rows.extend(node_rows(&asset_nodes, 1));
    rows.push(total_row("Total Assets", &assets));
    rows.push(json!({"account": "Liabilities", "_bold": true}));
    rows.extend(node_rows(&liab_nodes, 1));
    rows.push(total_row("Total Liabilities", &liabilities));
    rows.push(json!({"account": "Equity", "_bold": true}));
    rows.extend(node_rows(&eq_nodes, 1));
    let mut open = json!({"account": "Profit/loss not yet closed to equity", "_indent": 1});
    amounts(&mut open, &unclosed);
    rows.push(open);
    if let Some(reserves) = &reserves {
        let mut row = json!({"account": TRANSLATION_RESERVE, "_indent": 1});
        amounts(&mut row, reserves);
        rows.push(row);
    }
    if let Some(residue) = &residue {
        let mut row = json!({"account": INTERCOMPANY_DIFFERENCE, "_indent": 1});
        amounts(&mut row, residue);
        rows.push(row);
    }
    // Of the group's equity, what non-controlling interests hold, and so what is the owners'.
    let split = minority.iter().any(|m| !m.is_zero());
    let owners: Vec<Decimal> = all_equity.iter().zip(minority.iter().chain(std::iter::repeat(&Decimal::ZERO))).map(|(e, m)| *e - *m).collect();
    if split {
        rows.push(total_row("Equity attributable to owners of the parent", &owners));
        let mut row = json!({"account": "Non-controlling interests", "_indent": 1});
        amounts(&mut row, &minority);
        rows.push(row);
    }
    rows.push(total_row("Total Equity", &all_equity));
    rows.push(total_row("Total Liabilities and Equity", &total));
    let labels: Vec<String> = on.iter().map(|d| d.format("%d %b %Y").to_string()).collect();
    let spans: Vec<(NaiveDate, NaiveDate)> = on.iter().map(|d| (*d, *d)).collect();
    let mut meta = json!({"as_of": as_of, "balanced": assets[0] == total[0], "difference": money(assets[0] - total[0]),
                          "periods": periods_meta(&spans, &labels, &[("assets", &assets), ("liabilities", &liabilities), ("equity", &all_equity)])});
    if let Some(g) = &group {
        meta["companies"] = json!(g.names());
        if split {
            meta["non_controlling_interests"] = minority_json(g, &minority_of[0]);
        }
    }
    let mut totals = json!({"assets": money(assets[0]), "liabilities": money(liabilities[0]), "equity": money(all_equity[0])});
    if split {
        totals["equity_attributable_to_owners"] = money(owners[0]);
        totals["non_controlling_interests"] = money(minority[0]);
    }
    Ok(json!({
        "columns": statement_columns(&labels),
        "rows": rows,
        "totals": totals,
        "meta": meta,
    }))
}

/// Where an account's change shows in the cash flow: the account's own choice, else by what it is
/// (fixed assets are investing, equity is financing, everything else operating).
fn section(a: &Acc) -> &'static str {
    match a.cash_flow_section.as_deref() {
        Some("Investing") => "investing",
        Some("Financing") => "financing",
        Some("Operating") => "operating",
        _ if a.account_type.as_deref() == Some("Fixed Asset") => "investing",
        _ if a.root_type == "Equity" => "financing",
        _ => "operating",
    }
}

/// The cash flow, by the indirect method: the profit of the period, adjusted for what moved in the
/// other accounts of the balance sheet, which the account's type or its own setting sorts into
/// operating, investing and financing activities. It must end where the bank and cash accounts did;
/// `meta.difference` says by how much it does not (it should always be nothing).
/// One period of a cash flow statement.
struct CashFigures {
    profit: Decimal,
    /// The cash each balance sheet account's movement brought in (or took out).
    impact: HashMap<Uuid, Decimal>,
    /// The part of the cash accounts' movement that was only revaluation.
    revalued: Decimal,
    /// The effect of exchange rates on cash: its revaluation, and for a group, cash translated at the
    /// rates of either end rather than of its days.
    exchange: Decimal,
    /// For a group: what business eliminated only in part left in the profit without a movement.
    residue: Decimal,
    opening: Decimal,
    closing: Decimal,
}

/// A group's cash flow over `[f, t]` (IAS 7.25-28): every flow translated at the rate of its day,
/// whatever it is booked to; business within the group left out; cash each company's bank and cash
/// accounts, at the rates of either end. What translating at those rates rather than at the flows'
/// own is the effect of exchange rates on cash.
#[allow(clippy::too_many_arguments)]
async fn group_cash_figures(k: &Kernel, tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, g: &Group, f: NaiveDate, t: NaiveDate) -> Result<CashFigures> {
    let cash: Vec<Uuid> =
        sqlx::query_scalar("select id from e_account where tenant_id = $1 and company = any($2) and root_type = 'Asset' and account_type in ('Bank', 'Cash')")
            .bind(ctx.tenant)
            .bind(&g.ids)
            .fetch_all(&mut **tx)
            .await?;
    let rates = g.rates(k, tx, ctx, co, t, "to_date").await?;
    let (mut profit, mut impact, mut moved) = (Decimal::ZERO, HashMap::new(), Decimal::ZERO);
    for m in group_moves(tx, ctx, co, g, Some(f), t, CLOSING_SOURCES).await? {
        if m.eliminated {
            continue;
        }
        let Some(rate) = rates.of(m.company, "Income", m.day) else { continue };
        let v = m.net * rate;
        if cash.contains(&m.account) {
            moved += v;
        } else if matches!(m.root.as_str(), "Income" | "Expense") {
            profit -= v;
        } else {
            *impact.entry(m.shown).or_default() -= v;
        }
    }
    let revalued: Vec<(Uuid, NaiveDate, Decimal)> = sqlx::query_as(
        "select l.company_id, l.posting_date, sum(l.debit - l.credit) from journal_line_in_book l \
         join journal_entry e on e.tenant_id = l.tenant_id and e.id = l.entry_id where l.tenant_id = $1 and l.company_id = any($2) \
         and l.account_id = any($3) and l.posting_date between $4 and $5 and e.source_entity = 'ExchangeRevaluation' group by 1, 2",
    )
    .bind(ctx.tenant)
    .bind(&g.ids)
    .bind(&cash)
    .bind(f)
    .bind(t)
    .fetch_all(&mut **tx)
    .await?;
    let revalued: Decimal = revalued.iter().filter_map(|(c, d, net)| rates.of(*c, "Income", *d).map(|r| *net * r)).sum();
    let opening = g.cash_on(k, tx, ctx, co, &cash, f.pred_opt().unwrap_or(f)).await?;
    let closing = g.cash_on(k, tx, ctx, co, &cash, t).await?;
    let residue = moved - profit - impact.values().copied().sum::<Decimal>();
    let r = |v: Decimal| v.round_dp(co.precision);
    Ok(CashFigures { profit: r(profit), impact, revalued: r(revalued), exchange: r(revalued + (closing - opening - moved)), residue, opening, closing })
}

async fn cash_flow(k: &Kernel, tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let (from, to) = period(p, co)?;
    let spans = spans(p, from, to)?;
    let group = Group::asked(tx, ctx, co, p).await?;
    let dims = dims(tx, ctx, p).await?;
    let accs = accounts(tx, ctx, co).await?;
    let cash = |a: &Acc| a.root_type == "Asset" && matches!(a.account_type.as_deref(), Some("Bank" | "Cash"));
    let by = match &group {
        Some(_) if p.str("group_by").is_some() => return Err(Error::field("group_by", "a group's consolidated statement is not grouped by a dimension")),
        Some(_) => None,
        None => grouped(tx, ctx, co, p, &dims, Some(from), to).await?,
    };
    // A column per period, or per value of the dimension it is grouped by.
    let cols: Vec<(NaiveDate, NaiveDate, Dims)> = match &by {
        Some(by) => by.iter().map(|(_, d)| (from, to, d.clone())).collect(),
        None => spans.iter().map(|(f, t)| (*f, *t, dims.clone())).collect(),
    };
    let mut per: Vec<CashFigures> = Vec::new();
    for (f, t, dims) in &cols {
        let dims = dims.clone();
        if let Some(g) = &group {
            per.push(group_cash_figures(k, tx, ctx, co, g, *f, *t).await?);
            continue;
        }
        let moves = balances_where(tx, ctx, co, Some(*f), *t, CLOSING_SOURCES, &dims).await?;
        let moved = |a: &Acc| moves.get(&a.id).copied().unwrap_or_default();
        let profit = -accs.iter().filter(|a| matches!(a.root_type.as_str(), "Income" | "Expense")).map(moved).sum::<Decimal>();
        let impact = accs
            .iter()
            .filter(|a| !cash(a) && matches!(a.root_type.as_str(), "Asset" | "Liability" | "Equity") && !moved(a).is_zero())
            .map(|a| (a.id, -moved(a)))
            .collect();
        let cash_at = |bal: HashMap<Uuid, Decimal>| accs.iter().filter(|a| cash(a)).map(|a| bal.get(&a.id).copied().unwrap_or_default()).sum::<Decimal>();
        let opening = cash_at(balances_where(tx, ctx, co, None, f.pred_opt().unwrap_or(*f), &[], &dims).await?);
        let closing = cash_at(balances_where(tx, ctx, co, None, *t, &[], &dims).await?);
        let exchange: Decimal = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "select coalesce(sum(l.debit - l.credit), 0) from journal_line_in_book l join journal_entry e on e.tenant_id = l.tenant_id and e.id = l.entry_id \
             join e_account a on a.tenant_id = l.tenant_id and a.id = l.account_id where l.tenant_id = $1 and l.company_id = $2 \
             and l.posting_date between $3 and $4 and e.source_entity = 'ExchangeRevaluation' and a.root_type = 'Asset' and a.account_type in ('Bank', 'Cash') and {}",
            dims_sql(5)
        )))
        .bind(ctx.tenant)
        .bind(co.id)
        .bind(f)
        .bind(t)
        .bind(&dims.cost_centers)
        .bind(dims.project)
        .bind(&dims.dims)
        .bind(&dims.without)
        .fetch_one(&mut **tx)
        .await?;
        per.push(CashFigures { profit, impact, revalued: exchange, exchange, residue: Decimal::ZERO, opening, closing });
    }
    let n = per.len();
    let column = |f: &dyn Fn(&CashFigures) -> Decimal| -> Vec<Decimal> { per.iter().map(f).collect() };
    let sum_of = |parts: &[Vec<Decimal>]| -> Vec<Decimal> { (0..n).map(|i| parts.iter().map(|c| c[i]).sum()).collect() };
    let section_rows = |which: &str| -> (Vec<Value>, Vec<Decimal>) {
        let mut rows = Vec::new();
        let mut total = vec![Decimal::ZERO; n];
        for a in accs.iter().filter(|a| section(a) == which) {
            let a_amounts: Vec<Decimal> = per.iter().map(|f| f.impact.get(&a.id).copied().unwrap_or_default().round_dp(co.precision)).collect();
            if a_amounts.iter().all(Decimal::is_zero) {
                continue;
            }
            for (t, v) in total.iter_mut().zip(&a_amounts) {
                *t += *v;
            }
            let mut row = json!({"account": label(a), "account_id": a.id, "section": which, "_indent": 1});
            amounts(&mut row, &a_amounts);
            rows.push(row);
        }
        (rows, total)
    };
    let profit = column(&|f| f.profit);
    let unrealised = column(&|f| -f.revalued);
    let exchange = column(&|f| f.exchange);
    let residue = column(&|f| f.residue.round_dp(co.precision));
    let (operating_rows, operating_lines) = section_rows("operating");
    let (investing_rows, investing) = section_rows("investing");
    let (financing_rows, financing) = section_rows("financing");
    let operating = sum_of(&[profit.clone(), operating_lines, unrealised.clone(), residue.clone()]);
    let net = sum_of(&[operating.clone(), investing.clone(), financing.clone(), exchange.clone()]);
    let opening = column(&|f| f.opening);
    let closing = column(&|f| f.closing);

    let mut rows = vec![json!({"account": "Cash flow from operating activities", "_bold": true})];
    let mut start = json!({"account": "Profit (loss) for the period", "section": "profit", "_indent": 1});
    amounts(&mut start, &profit);
    rows.push(start);
    rows.extend(operating_rows);
    if unrealised.iter().any(|v| !v.is_zero()) {
        let mut row = json!({"account": "Exchange gain (loss) on cash and bank, not yet realised", "section": "exchange", "_indent": 1});
        amounts(&mut row, &unrealised);
        rows.push(row);
    }
    if residue.iter().any(|v| !v.is_zero()) {
        let mut row = json!({"account": INTERCOMPANY_DIFFERENCE, "section": "operating", "_indent": 1});
        amounts(&mut row, &residue);
        rows.push(row);
    }
    rows.push(total_row("Net cash from operating activities", &operating));
    rows.push(json!({"account": "Cash flow from investing activities", "_bold": true}));
    rows.extend(investing_rows);
    rows.push(total_row("Net cash from investing activities", &investing));
    rows.push(json!({"account": "Cash flow from financing activities", "_bold": true}));
    rows.extend(financing_rows);
    rows.push(total_row("Net cash from financing activities", &financing));
    if exchange.iter().any(|v| !v.is_zero()) {
        rows.push(total_row("Effect of exchange rates on cash and bank", &exchange));
    }
    rows.push(total_row("Net increase (decrease) in cash", &net));
    let mut at_start = json!({"account": "Cash and bank at the start of the period"});
    amounts(&mut at_start, &opening);
    rows.push(at_start);
    rows.push(total_row("Cash and bank at the end of the period", &closing));
    if let Some(by) = &by {
        return Ok(by_dimension(rows, by, json!({"from_date": from, "to_date": to})));
    }
    let difference: Vec<Decimal> = (0..n).map(|i| closing[i] - opening[i] - net[i]).collect();
    let labels: Vec<String> = spans.iter().map(|(f, t)| periods::label(*f, *t)).collect();
    Ok(json!({
        "columns": statement_columns(&labels),
        "rows": rows,
        "totals": {"operating": money(operating[0]), "investing": money(investing[0]), "financing": money(financing[0]), "net_change": money(net[0]),
                   "opening": money(opening[0]), "closing": money(closing[0])},
        "meta": {"from_date": from, "to_date": to, "reconciled": difference[0].is_zero(), "difference": money(difference[0]),
                 "companies": group.as_ref().map(|g| g.names()),
                 "translation": group.as_ref().map(|_| "each flow at the rate of its day; cash at the rates of either end, the rest the effect of exchange rates"),
                 "periods": periods_meta(&spans, &labels, &[("operating", &operating), ("investing", &investing), ("financing", &financing), ("net_change", &net),
                                                           ("opening", &opening), ("closing", &closing), ("difference", &difference)])},
    }))
}

// ─────────────────────────── receivables / payables ───────────────────────────

/// A receivable or payable as it stood on a day: what was left of it then, in its currency and in the company's (what
/// the books held for it: its base less the base its settlements took).
pub struct Open {
    pub id: Uuid,
    pub entity: String,
    pub number: Option<String>,
    pub posted: NaiveDate,
    pub due: Option<NaiveDate>,
    pub party_name: Option<String>,
    pub currency: String,
    pub amount: Decimal,
    pub outstanding: Decimal,
    pub base: Decimal,
}

/// What `kind`'s parties (`customer` or `supplier`; with `party`, that one) still had open on `as_of`, earliest due
/// first, credits included (a credit note, a payment not yet set against anything): what the receivables and payables
/// reports age, and what a breakdown of them (Finance's by installment) divides, so that each says the same total.
/// True when more than [`MAX_ROWS`] items were open and the rest are left out.
pub async fn open_items(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, kind: &str, party: Option<Uuid>, as_of: NaiveDate) -> Result<(Vec<Open>, bool)> {
    let items: Vec<(Uuid, String, Option<String>, NaiveDate, Option<NaiveDate>, Option<String>, String, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "select o.id, o.entity, o.number, o.posting_date, o.due_date, coalesce(c.customer_name, s.supplier_name), o.currency, o.amount, \
         o.amount - x.amount, o.base_amount - x.base \
         from open_item o cross join lateral (select coalesce(sum(a.amount), 0) as amount, coalesce(sum(a.base_amount), 0) as base from allocation a \
           where a.tenant_id = o.tenant_id and a.open_item_id = o.id and a.posting_date <= $3) x \
         left join e_customer c on c.tenant_id = o.tenant_id and c.id = o.customer_id \
         left join e_supplier s on s.tenant_id = o.tenant_id and s.id = o.supplier_id \
         where o.tenant_id = $1 and o.company_id = $2 and o.party_kind = $4 and o.posting_date <= $3 and o.status <> 'cancelled' \
         and ($5::uuid is null or o.customer_id = $5 or o.supplier_id = $5) \
         order by coalesce(o.due_date, o.posting_date), o.posting_date limit $6",
    )
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(as_of)
    .bind(kind)
    .bind(party)
    .bind(MAX_ROWS + 1)
    .fetch_all(&mut **tx)
    .await?;
    let truncated = items.len() as i64 > MAX_ROWS;
    let open = items
        .into_iter()
        .take(MAX_ROWS as usize)
        .filter(|i| !i.8.is_zero())
        .map(|(id, entity, number, posted, due, party_name, currency, amount, outstanding, base)| Open {
            id,
            entity,
            number,
            posted,
            due,
            party_name,
            currency,
            amount,
            outstanding,
            base,
        })
        .collect();
    Ok((open, truncated))
}

async fn ageing(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>, kind: &str) -> Result<Value> {
    let as_of = p.date("as_of")?.unwrap_or_else(today);
    let (items, truncated) = open_items(tx, ctx, co, kind, p.uuid(kind)?, as_of).await?;
    let buckets = ["not_due", "d1_30", "d31_60", "d61_90", "d90_plus"];
    let mut totals: BTreeMap<&str, Decimal> = buckets.iter().map(|b| (*b, Decimal::ZERO)).collect();
    let mut total_outstanding = Decimal::ZERO;
    let mut rows = Vec::new();
    for Open { id: oid, entity, number, posted, due, party_name: name, currency, amount, outstanding, base } in items {
        let days = (as_of - due.unwrap_or(posted)).num_days();
        let bucket = match days {
            d if d <= 0 => "not_due",
            1..=30 => "d1_30",
            31..=60 => "d31_60",
            61..=90 => "d61_90",
            _ => "d90_plus",
        };
        *totals.entry(bucket).or_default() += base;
        total_outstanding += base;
        let mut row = json!({"party": name, "voucher_type": entity, "voucher_no": number, "voucher_id": oid, "posting_date": posted, "due_date": due,
            "currency": currency, "invoice_amount": money(amount), "outstanding": money(outstanding), "outstanding_base": money(base), "days_overdue": days.max(0)});
        for b in buckets {
            row[b] = money(if b == bucket { base } else { Decimal::ZERO });
        }
        rows.push(row);
    }
    let mut total_obj = serde_json::Map::new();
    total_obj.insert("outstanding_base".into(), money(total_outstanding));
    for (b, v) in totals {
        total_obj.insert(b.into(), money(v));
    }
    Ok(json!({
        "columns": [col("party", if kind == "customer" { "Customer" } else { "Supplier" }, "data"), col("voucher_no", "Voucher", "data"),
            col("posting_date", "Date", "date"), col("due_date", "Due Date", "date"), col("currency", "Currency", "data"),
            col("invoice_amount", "Invoice Amount", "currency"), col("outstanding", "Outstanding", "currency"),
            col("outstanding_base", "Outstanding (Company Currency)", "currency"), col("days_overdue", "Days Overdue", "int"),
            col("not_due", "Not Due", "currency"), col("d1_30", "1-30", "currency"), col("d31_60", "31-60", "currency"),
            col("d61_90", "61-90", "currency"), col("d90_plus", "90+", "currency")],
        "rows": rows,
        "totals": total_obj,
        "meta": {"as_of": as_of, "truncated": truncated},
    }))
}

// ───────────────────────────── statement of account ─────────────────────────────

const BUCKETS: [&str; 5] = ["current", "d1_30", "d31_60", "d61_90", "d90_plus"];

fn bucket(days: i64) -> usize {
    match days {
        d if d <= 0 => 0,
        1..=30 => 1,
        31..=60 => 2,
        61..=90 => 3,
        _ => 4,
    }
}

/// What each of a kind's parties still had open on `on`, by party and currency: each open item's
/// outstanding then (its amount less what was allocated to it by that day), in its age bucket.
async fn open_on(
    tx: &mut Tx,
    ctx: &Ctx,
    co: &ReportCompany,
    kind: &str,
    parties: Option<&[Uuid]>,
    on: NaiveDate,
) -> Result<HashMap<(Uuid, String), [Decimal; 5]>> {
    #[allow(clippy::type_complexity)]
    let items: Vec<(Uuid, String, Decimal, NaiveDate)> = sqlx::query_as(
        "select coalesce(o.customer_id, o.supplier_id), o.currency, \
         o.amount - coalesce((select sum(x.amount) from allocation x where x.tenant_id = o.tenant_id and x.open_item_id = o.id and x.posting_date <= $3), 0), \
         coalesce(o.due_date, o.posting_date) \
         from open_item o where o.tenant_id = $1 and o.company_id = $2 and o.party_kind = $4 and o.posting_date <= $3 and o.status <> 'cancelled' \
         and ($5::uuid[] is null or coalesce(o.customer_id, o.supplier_id) = any($5))",
    )
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(on)
    .bind(kind)
    .bind(parties)
    .fetch_all(&mut **tx)
    .await?;
    let mut out: HashMap<(Uuid, String), [Decimal; 5]> = HashMap::new();
    for (party, currency, outstanding, due) in items {
        out.entry((party, currency)).or_default()[bucket((on - due).num_days())] += outstanding;
    }
    Ok(out)
}

fn ageing_json(a: &[Decimal; 5]) -> serde_json::Map<String, Value> {
    BUCKETS.iter().zip(a).map(|(k, v)| (k.to_string(), money(*v))).collect()
}

/// A customer's or a supplier's statement over a period, in their currency: the opening balance,
/// each document that moved what they owe or are owed (invoices, debit and credit notes,
/// payments, refunds, opening invoices, journal entries) with a running balance, the closing
/// balance and its ageing on the closing day. Positive is what the customer owes, or what is owed
/// to the supplier. Without a party: every customer with a balance, for month-end.
async fn statement(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let (from, to) = period(p, co)?;
    let (kind, party) = match (p.uuid("customer")?, p.uuid("supplier")?) {
        (Some(c), _) => ("customer", Some(c)),
        (None, Some(s)) => ("supplier", Some(s)),
        _ => ("customer", None),
    };
    let sign = if kind == "customer" { Decimal::ONE } else { -Decimal::ONE };
    let (table, name_col, entity) = if kind == "customer" { ("e_customer", "customer_name", "Customer") } else { ("e_supplier", "supplier_name", "Supplier") };
    let Some(party) = party else { return statement_summary(tx, ctx, co, from, to).await };
    let ids = ferrum_kernel::merge::merged_ids(tx, ctx.tenant, entity, party).await?;
    let (name, own): (String, Option<String>) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select p.{name_col}, cu.code from {table} p left join e_currency cu on cu.tenant_id = p.tenant_id and cu.id = p.default_currency where p.tenant_id = $1 and p.id = $2"
    )))
    .bind(ctx.tenant)
    .bind(party)
    .fetch_one(&mut **tx)
    .await?;
    let asked: Option<String> = match p.uuid("currency")? {
        Some(c) => {
            sqlx::query_scalar("select code from e_currency where tenant_id = $1 and id = $2").bind(ctx.tenant).bind(c).fetch_optional(&mut **tx).await?
        }
        None => None,
    };
    let currency = asked.or(own).unwrap_or_else(|| co.currency.clone());
    let party_col = format!("{kind}_id");
    let (opening, closing_base): (Decimal, Decimal) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select coalesce(sum(l.debit_txn - l.credit_txn) filter (where l.posting_date < $4), 0), coalesce(sum(l.debit - l.credit), 0) \
         from journal_line_in_book l where l.tenant_id = $1 and l.company_id = $2 and l.{party_col} = any($3) and l.currency = $5 and l.posting_date <= $6"
    )))
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(&ids)
    .bind(from)
    .bind(&currency)
    .bind(to)
    .fetch_one(&mut **tx)
    .await?;
    #[allow(clippy::type_complexity)]
    let moved: Vec<(NaiveDate, String, Option<String>, Uuid, bool, Decimal, Option<NaiveDate>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select e.posting_date, e.source_entity, e.source_number, e.source_id, e.reversal_of is not null, sum(l.debit_txn - l.credit_txn), \
         (select o.due_date from open_item o where o.tenant_id = e.tenant_id and o.id = e.source_id) \
         from journal_line_in_book l join journal_entry e on e.tenant_id = l.tenant_id and e.id = l.entry_id \
         where l.tenant_id = $1 and l.company_id = $2 and l.{party_col} = any($3) and l.currency = $4 and l.posting_date between $5 and $6 \
         group by e.tenant_id, e.id, e.posting_date, e.source_entity, e.source_number, e.source_id, e.reversal_of, e.created_at \
         having sum(l.debit_txn - l.credit_txn) <> 0 order by e.posting_date, e.created_at, e.id limit $7"
    )))
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(&ids)
    .bind(&currency)
    .bind(from)
    .bind(to)
    .bind(MAX_ROWS + 1)
    .fetch_all(&mut **tx)
    .await?;
    let truncated = moved.len() as i64 > MAX_ROWS;
    // What each document is to the party: an invoice, a credit or debit note, a payment, a refund.
    let sources: Vec<Uuid> = moved.iter().map(|m| m.3).collect();
    let mut kinds: HashMap<Uuid, &'static str> = HashMap::new();
    if ctx.schema.entity("SalesInvoice").is_some() {
        let r: Vec<(Uuid, Option<bool>, Option<bool>)> =
            sqlx::query_as("select id, is_return, is_debit_note from e_sales_invoice where tenant_id = $1 and id = any($2)")
                .bind(ctx.tenant)
                .bind(&sources)
                .fetch_all(&mut **tx)
                .await?;
        kinds.extend(r.into_iter().map(|(i, ret, dn)| {
            (
                i,
                if ret == Some(true) {
                    "Credit Note"
                } else if dn == Some(true) {
                    "Debit Note"
                } else {
                    "Invoice"
                },
            )
        }));
    }
    if ctx.schema.entity("PurchaseInvoice").is_some() {
        let r: Vec<(Uuid, Option<bool>)> = sqlx::query_as("select id, is_return from e_purchase_invoice where tenant_id = $1 and id = any($2)")
            .bind(ctx.tenant)
            .bind(&sources)
            .fetch_all(&mut **tx)
            .await?;
        kinds.extend(r.into_iter().map(|(i, ret)| (i, if ret == Some(true) { "Debit Note" } else { "Bill" })));
    }
    let r: Vec<(Uuid, Option<bool>)> = sqlx::query_as("select id, is_refund from e_payment_entry where tenant_id = $1 and id = any($2)")
        .bind(ctx.tenant)
        .bind(&sources)
        .fetch_all(&mut **tx)
        .await?;
    kinds.extend(r.into_iter().map(|(i, refund)| (i, if refund == Some(true) { "Refund" } else { "Payment" })));
    let mut balance = sign * opening;
    let mut rows = vec![json!({"posting_date": from, "voucher_type": "Opening Balance", "balance": money(balance), "_bold": true})];
    for (day, source, number, sid, reversal, amount, due) in moved.into_iter().take(MAX_ROWS as usize) {
        balance += sign * amount;
        let what = match (kinds.get(&sid), source.as_str()) {
            (Some(k), _) => k.to_string(),
            (None, "OpeningInvoice") => "Opening Invoice".to_string(),
            (None, "JournalEntry") => "Journal Entry".to_string(),
            (None, other) => other.to_string(),
        };
        let what = if reversal { format!("{what} (cancelled)") } else { what };
        rows.push(json!({"posting_date": day, "voucher_type": what, "voucher_no": number, "voucher_id": sid, "due_date": if reversal { None } else { due },
            "debit": money(amount.max(Decimal::ZERO)), "credit": money((-amount).max(Decimal::ZERO)), "balance": money(balance)}));
    }
    rows.push(json!({"voucher_type": "Closing Balance", "balance": money(balance), "_bold": true}));
    let ageing = open_on(tx, ctx, co, kind, Some(&ids), to).await?;
    let mut buckets = [Decimal::ZERO; 5];
    for ((_, cur), a) in &ageing {
        if *cur == currency {
            for (b, v) in buckets.iter_mut().zip(a) {
                *b += *v;
            }
        }
    }
    let mut totals = ageing_json(&buckets);
    totals.insert("opening".into(), money(sign * opening));
    totals.insert("closing".into(), money(balance));
    totals.insert("closing_base".into(), money(sign * closing_base));
    Ok(json!({
        "columns": [col("posting_date", "Date", "date"), col("voucher_type", "Document", "data"), col("voucher_no", "Number", "data"),
            col("due_date", "Due Date", "date"), col("debit", "Debit", "currency"), col("credit", "Credit", "currency"), col("balance", "Balance", "currency")],
        "rows": rows,
        "totals": totals,
        "meta": {"from_date": from, "to_date": to, "party": name, "party_type": entity, "party_currency": currency, "truncated": truncated,
            "ageing": ["Current", "1-30", "31-60", "61-90", "Over 90"]},
    }))
}

/// Every customer with a balance on the closing day, in each of their currencies: opening,
/// debits, credits, closing, and its ageing.
async fn statement_summary(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, from: NaiveDate, to: NaiveDate) -> Result<Value> {
    #[allow(clippy::type_complexity)]
    let parties: Vec<(Uuid, String, String, Decimal, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "select c.id, c.customer_name, l.currency, coalesce(sum(l.debit_txn - l.credit_txn) filter (where l.posting_date < $3), 0), \
         coalesce(sum(l.debit_txn) filter (where l.posting_date >= $3), 0), coalesce(sum(l.credit_txn) filter (where l.posting_date >= $3), 0), \
         sum(l.debit_txn - l.credit_txn) \
         from journal_line_in_book l join e_customer c on c.tenant_id = l.tenant_id and c.id = l.customer_id \
         where l.tenant_id = $1 and l.company_id = $2 and l.posting_date <= $4 group by c.id, c.customer_name, l.currency \
         having sum(l.debit_txn - l.credit_txn) <> 0 order by c.customer_name, l.currency limit $5",
    )
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(from)
    .bind(to)
    .bind(MAX_ROWS + 1)
    .fetch_all(&mut **tx)
    .await?;
    let truncated = parties.len() as i64 > MAX_ROWS;
    let ageing = open_on(tx, ctx, co, "customer", None, to).await?;
    let rows: Vec<Value> = parties
        .into_iter()
        .take(MAX_ROWS as usize)
        .map(|(id, name, currency, opening, dr, cr, closing)| {
            let mut row = json!({"party": name, "party_id": id, "currency": currency, "opening": money(opening), "debit": money(dr), "credit": money(cr), "closing": money(closing)});
            if let (Value::Object(m), Some(a)) = (&mut row, ageing.get(&(id, currency))) {
                m.extend(ageing_json(a));
            }
            row
        })
        .collect();
    Ok(json!({
        "columns": [col("party", "Customer", "data"), col("currency", "Currency", "data"), col("opening", "Opening", "currency"), col("debit", "Debit", "currency"),
            col("credit", "Credit", "currency"), col("closing", "Closing", "currency"), col("current", "Current", "currency"), col("d1_30", "1-30", "currency"),
            col("d31_60", "31-60", "currency"), col("d61_90", "61-90", "currency"), col("d90_plus", "Over 90", "currency")],
        "rows": rows,
        "meta": {"from_date": from, "to_date": to, "truncated": truncated},
    }))
}

// ───────────────────────────── stock ─────────────────────────────

async fn stock_balance(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let (wh, item) = (p.uuid("warehouse")?, p.uuid("item")?);
    let as_of = p.date("as_of")?;
    let sql = if as_of.is_some() {
        // Historical: sum the append-only moves up to the date.
        "select i.item_code, i.item_name, w.warehouse_name, coalesce(w.warehouse_type, 'Stock'), sum(m.qty), sum(m.value) from stock_move m \
         join e_item i on i.tenant_id = m.tenant_id and i.id = m.item_id join e_warehouse w on w.tenant_id = m.tenant_id and w.id = m.warehouse_id \
         where m.tenant_id = $1 and m.company_id = $2 and ($3::uuid is null or m.warehouse_id = $3) and ($4::uuid is null or m.item_id = $4) \
         and m.posting_date <= $5::date group by i.item_code, i.item_name, w.warehouse_name, w.warehouse_type having sum(m.qty) <> 0 or sum(m.value) <> 0 \
         order by i.item_code, w.warehouse_name limit $6"
    } else {
        "select i.item_code, i.item_name, w.warehouse_name, coalesce(w.warehouse_type, 'Stock'), b.qty, b.value from stock_balance b \
         join e_item i on i.tenant_id = b.tenant_id and i.id = b.item_id join e_warehouse w on w.tenant_id = b.tenant_id and w.id = b.warehouse_id \
         where b.tenant_id = $1 and b.company_id = $2 and ($3::uuid is null or b.warehouse_id = $3) and ($4::uuid is null or b.item_id = $4) \
         and $5::date is null and (b.qty <> 0 or b.value <> 0) order by i.item_code, w.warehouse_name limit $6"
    };
    let data: Vec<(String, String, String, String, Decimal, Decimal)> =
        sqlx::query_as(sql).bind(ctx.tenant).bind(co.id).bind(wh).bind(item).bind(as_of).bind(MAX_ROWS + 1).fetch_all(&mut **tx).await?;
    let truncated = data.len() as i64 > MAX_ROWS;
    let (mut tq, mut tv) = (Decimal::ZERO, Decimal::ZERO);
    let rows: Vec<Value> = data
        .into_iter()
        .take(MAX_ROWS as usize)
        .map(|(code, name, whn, holds, qty, value)| {
            tq += qty;
            tv += value;
            let rate = if qty.is_zero() { Decimal::ZERO } else { (value / qty).round_dp(co.precision + 2) };
            json!({"item_code": code, "item_name": name, "warehouse": whn, "holds": holds, "qty": money(qty), "valuation_rate": money(rate), "value": money(value)})
        })
        .collect();
    Ok(json!({
        "columns": [col("item_code", "Item", "data"), col("item_name", "Item Name", "data"), col("warehouse", "Warehouse", "data"), col("holds", "Holds", "data"),
            col("qty", "Quantity", "decimal"), col("valuation_rate", "Valuation Rate", "currency"), col("value", "Value", "currency")],
        "rows": rows,
        "totals": {"qty": money(tq), "value": money(tv)},
        "meta": {"as_of": as_of, "truncated": truncated},
    }))
}

/// Transfers shipped and not yet all received: each line's from, to, what left, what was received or settled, what is
/// still on its way and its value at the rate it left at.
async fn goods_in_transit(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let item = p.uuid("item")?;
    let data: Vec<(Uuid, Option<String>, NaiveDate, String, String, String, String, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "select e.id, e.number, e.posting_date, i.item_code, sw.warehouse_name, tw.warehouse_name, transit.warehouse_name, l.qty, coalesce(l.received_qty, 0), \
         coalesce(l.basic_rate, 0) from e_stock_entry e join e_stock_entry__items l on l.tenant_id = e.tenant_id and l.parent_id = e.id \
         join e_item i on i.tenant_id = l.tenant_id and i.id = l.item join e_warehouse sw on sw.tenant_id = l.tenant_id and sw.id = l.source_warehouse \
         join e_warehouse tw on tw.tenant_id = l.tenant_id and tw.id = l.target_warehouse \
         join e_warehouse transit on transit.tenant_id = e.tenant_id and transit.id = e.transit_warehouse \
         where e.tenant_id = $1 and e.company = $2 and e.docstatus = 1 and e.through_transit and l.qty > coalesce(l.received_qty, 0) \
         and ($3::uuid is null or l.item = $3) order by e.posting_date, e.number limit $4",
    )
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(item)
    .bind(MAX_ROWS + 1)
    .fetch_all(&mut **tx)
    .await?;
    let truncated = data.len() as i64 > MAX_ROWS;
    let mut total = Decimal::ZERO;
    let rows: Vec<Value> = data
        .into_iter()
        .take(MAX_ROWS as usize)
        .map(|(id, number, on, code, from, to, via, qty, received, rate)| {
            let open = qty - received;
            let value = crate::util::round(open * rate, co.precision);
            total += value;
            json!({"stock_entry": id, "number": number, "posting_date": on, "item_code": code, "from": from, "to": to, "transit": via,
                   "shipped": money(qty), "received": money(received), "in_transit": money(open), "value": money(value)})
        })
        .collect();
    Ok(json!({
        "columns": [col("number", "Transfer", "data"), col("posting_date", "Shipped", "date"), col("item_code", "Item", "data"), col("from", "From", "data"),
            col("to", "To", "data"), col("transit", "Through", "data"), col("shipped", "Shipped Qty", "decimal"), col("received", "Received or Settled", "decimal"),
            col("in_transit", "In Transit", "decimal"), col("value", "Value", "currency")],
        "rows": rows,
        "totals": {"value": money(total)},
        "meta": {"truncated": truncated},
    }))
}

async fn stock_ledger(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let (from, to) = period(p, co)?;
    let (wh, item) = (p.uuid("warehouse")?, p.uuid("item")?);
    #[allow(clippy::type_complexity)]
    let data: Vec<(NaiveDate, String, String, Decimal, Decimal, Decimal, Decimal, Decimal, String, Uuid, Option<String>, Option<String>, bool)> = sqlx::query_as(
        "select m.posting_date, i.item_code, w.warehouse_name, m.qty, m.valuation_rate, m.value, m.qty_after, m.value_after, m.source_entity, m.source_id, \
         m.batch_no, m.serial_no, m.reversal_of is not null \
         from stock_move m join e_item i on i.tenant_id = m.tenant_id and i.id = m.item_id join e_warehouse w on w.tenant_id = m.tenant_id and w.id = m.warehouse_id \
         where m.tenant_id = $1 and m.company_id = $2 and m.posting_date between $3 and $4 and ($5::uuid is null or m.warehouse_id = $5) \
         and ($6::uuid is null or m.item_id = $6) order by m.posting_ts, m.seq limit $7",
    )
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(from)
    .bind(to)
    .bind(wh)
    .bind(item)
    .bind(MAX_ROWS + 1)
    .fetch_all(&mut **tx)
    .await?;
    let truncated = data.len() as i64 > MAX_ROWS;
    let rows: Vec<Value> = data
        .into_iter()
        .take(MAX_ROWS as usize)
        .map(|(day, code, whn, qty, rate, value, qa, va, entity, sid, batch, serial, reversal)| {
            json!({"posting_date": day, "item_code": code, "warehouse": whn, "qty": money(qty), "valuation_rate": money(rate.round_dp(9)), "value": money(value),
                "qty_after": money(qa), "value_after": money(va), "voucher_type": entity, "voucher_id": sid, "batch_no": batch, "serial_no": serial, "is_reversal": reversal})
        })
        .collect();
    Ok(json!({
        "columns": [col("posting_date", "Date", "date"), col("item_code", "Item", "data"), col("warehouse", "Warehouse", "data"), col("qty", "Qty", "decimal"),
            col("valuation_rate", "Rate", "currency"), col("value", "Value", "currency"), col("qty_after", "Balance Qty", "decimal"),
            col("value_after", "Balance Value", "currency"), col("voucher_type", "Voucher Type", "data"), col("batch_no", "Batch", "data"),
            col("serial_no", "Serial No", "data"), col("is_reversal", "Reversal", "check")],
        "rows": rows,
        "meta": {"from_date": from, "to_date": to, "truncated": truncated},
    }))
}

// ───────────────────────────── registers ─────────────────────────────

async fn register(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>, kind: &str) -> Result<Value> {
    let (from, to) = period(p, co)?;
    let party = p.uuid(kind)?;
    let (table, party_name, extra) =
        if kind == "customer" { ("e_sales_invoice", "customer_name", "po_no") } else { ("e_purchase_invoice", "supplier_name", "bill_no") };
    #[allow(clippy::type_complexity)]
    let data: Vec<(Uuid, Option<String>, NaiveDate, Option<String>, Option<String>, Option<Decimal>, Option<Decimal>, Option<Decimal>, Option<Decimal>, Option<Decimal>, Option<String>, Option<bool>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select i.id, i.number, i.posting_date, i.{party_name}, i.{extra}, i.net_total, i.total_taxes, i.grand_total, i.base_grand_total, i.outstanding_amount, \
             i.status, i.is_return from {table} i where i.tenant_id = $1 and i.company = $2 and i.docstatus = 1 and i.posting_date between $3 and $4 \
             and ($5::uuid is null or i.{kind} = $5) order by i.posting_date, i.number limit $6"
        )))
        .bind(ctx.tenant)
        .bind(co.id)
        .bind(from)
        .bind(to)
        .bind(party)
        .bind(MAX_ROWS + 1)
        .fetch_all(&mut **tx)
        .await?;
    let truncated = data.len() as i64 > MAX_ROWS;
    let mut total_base = Decimal::ZERO;
    let rows: Vec<Value> = data
        .into_iter()
        .take(MAX_ROWS as usize)
        .map(|(iid, number, day, name, reference, net, taxes, grand, base, outstanding, status, ret)| {
            total_base += base.unwrap_or_default();
            json!({"voucher_id": iid, "voucher_no": number, "posting_date": day, "party": name, "reference": reference,
                "net_total": money(net.unwrap_or_default()), "total_taxes": money(taxes.unwrap_or_default()), "grand_total": money(grand.unwrap_or_default()),
                "base_grand_total": money(base.unwrap_or_default()), "outstanding_amount": money(outstanding.unwrap_or_default()), "status": status,
                "is_return": ret.unwrap_or(false)})
        })
        .collect();
    let count = rows.len();
    Ok(json!({
        "columns": [col("voucher_no", "Invoice", "data"), col("posting_date", "Date", "date"), col("party", if kind == "customer" { "Customer" } else { "Supplier" }, "data"),
            col("reference", if kind == "customer" { "Customer PO" } else { "Supplier Invoice No" }, "data"), col("net_total", "Net Total", "currency"),
            col("total_taxes", "Taxes", "currency"), col("grand_total", "Grand Total", "currency"), col("base_grand_total", "Grand Total (Company Currency)", "currency"),
            col("outstanding_amount", "Outstanding", "currency"), col("status", "Status", "data")],
        "rows": rows,
        "totals": {"base_grand_total": money(total_base), "count": count},
        "meta": {"from_date": from, "to_date": to, "truncated": truncated},
    }))
}

// ───────────────────────────── promotions ─────────────────────────────

/// What promotions took off the company's submitted sales of the period (orders, invoices, and any other app's sale
/// that keeps promotions applied, a till's), by promotion, month and channel, in company currency, as each document
/// kept it when it was priced. An invoice made from an order keeps no promotions of its own (the order has them), so
/// nothing counts twice; a credit note does not give its share back here.
async fn promotions(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let (from, to) = period(p, co)?;
    let mut groups: BTreeMap<(String, String, String, Option<Uuid>), (Decimal, i64)> = BTreeMap::new();
    for ent in ctx.schema.entities.values() {
        let Some(lines) = ent.children.get("applied_promotions") else { continue };
        if ["company", "posting_date", "channel", "conversion_rate"].iter().any(|f| ent.field(f).is_none()) {
            continue;
        }
        let data: Vec<(Option<Uuid>, Option<String>, String, Option<String>, Decimal, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select l.promotion, l.title, to_char(i.posting_date, 'YYYY-MM'), nullif(i.channel, ''), sum(coalesce(l.amount, 0) * coalesce(i.conversion_rate, 1)), count(distinct i.id) \
             from {docs} i join {lines} l on l.tenant_id = i.tenant_id and l.parent_id = i.id \
             where i.tenant_id = $1 and i.company = $2 and i.docstatus = 1 and i.posting_date between $3 and $4 group by 1, 2, 3, 4",
            docs = ferrum_kernel::ddl::q(&ent.table),
            lines = ferrum_kernel::ddl::q(&lines.table),
        )))
        .bind(ctx.tenant)
        .bind(co.id)
        .bind(from)
        .bind(to)
        .fetch_all(&mut **tx)
        .await?;
        for (promotion, title, month, channel, amount, docs) in data {
            let g = groups.entry((title.unwrap_or_default(), month, channel.unwrap_or_else(|| ent.def.label.clone()), promotion)).or_default();
            g.0 += amount;
            g.1 += docs;
        }
    }
    let mut total = Decimal::ZERO;
    let rows: Vec<Value> = groups
        .into_iter()
        .map(|((title, month, channel, promotion), (amount, docs))| {
            let amount = amount.round_dp(co.precision);
            total += amount;
            json!({"promotion": title, "promotion_id": promotion, "period": month, "channel": channel, "documents": docs, "discount": money(amount)})
        })
        .collect();
    Ok(json!({
        "columns": [col("promotion", "Promotion", "data"), col("period", "Month", "data"), col("channel", "Channel", "data"),
            col("documents", "Documents", "int"), col("discount", "Discount Given", "currency")],
        "rows": rows,
        "totals": {"discount": money(total)},
        "meta": {"from_date": from, "to_date": to},
    }))
}

// ───────────────────────────── tax summary ─────────────────────────────

/// Every tax the company's submitted invoices of the period charged (output, on sales) or were
/// charged (input, on purchases), by tax account, category, rate and reverse charge: the taxable
/// base and the tax in company currency, as each invoice stored them in its tax breakdown when it
/// was calculated (nothing is worked out again). Credit notes carry negative amounts and net their
/// group; cancelled invoices are left out. Under each group, its invoices, to open.
async fn tax_summary(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let (from, to) = period(p, co)?;
    let names: HashMap<Uuid, String> = accounts(tx, ctx, co).await?.iter().map(|a| (a.id, label(a))).collect();
    type Key = (u8, String, String, Decimal, bool);
    let mut groups: BTreeMap<Key, (Decimal, Decimal, Vec<Value>)> = BTreeMap::new();
    let mut truncated = false;
    for (order, entity, direction, party) in [(0u8, "SalesInvoice", "Output", "customer_name"), (1, "PurchaseInvoice", "Input", "supplier_name")] {
        let Some(ent) = ctx.schema.entity(entity) else { continue };
        let Some(lines) = ent.children.get("tax_breakdown") else { continue };
        #[allow(clippy::type_complexity)]
        let data: Vec<(Uuid, Option<String>, NaiveDate, Option<String>, Option<Uuid>, Option<String>, Option<String>, Option<Decimal>, Option<bool>, Decimal, Decimal)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "select i.id, i.number, i.posting_date, i.{party}, l.account, l.description, l.category, l.rate, l.reverse_charge, \
                 coalesce(l.base_taxable_amount, l.taxable_amount * coalesce(i.conversion_rate, 1), 0), coalesce(l.base_tax_amount, l.tax_amount * coalesce(i.conversion_rate, 1), 0) \
                 from {invoices} i join {lines} l on l.tenant_id = i.tenant_id and l.parent_id = i.id \
                 where i.tenant_id = $1 and i.company = $2 and i.docstatus = 1 and i.posting_date between $3 and $4 order by i.posting_date, i.number, i.id limit $5",
                invoices = ferrum_kernel::ddl::q(&ent.table),
                lines = ferrum_kernel::ddl::q(&lines.table),
            )))
            .bind(ctx.tenant)
            .bind(co.id)
            .bind(from)
            .bind(to)
            .bind(MAX_ROWS + 1)
            .fetch_all(&mut **tx)
            .await?;
        truncated |= data.len() as i64 > MAX_ROWS;
        for (iid, number, day, name, account, description, category, rate, reverse, taxable, tax) in data.into_iter().take(MAX_ROWS as usize) {
            let account = account.and_then(|a| names.get(&a).cloned()).or(description).unwrap_or_default();
            let rate = rate.unwrap_or_default().normalize();
            let reverse = reverse.unwrap_or(false);
            let g = groups.entry((order, account, category.unwrap_or_default(), rate, reverse)).or_default();
            g.0 += taxable;
            g.1 += tax;
            g.2.push(json!({"direction": direction, "voucher_type": entity, "voucher_id": iid, "voucher_no": number, "posting_date": day, "party": name,
                "taxable": money(taxable), "tax": money(tax), "_indent": 1}));
        }
    }
    // Tax taken back by early-payment discounts, on the payment's day: less output tax on a sale, less input on a purchase.
    for r in crate::tax_return::discount_taxes(tx, ctx, co.id, from, to).await? {
        let (order, direction) = if r.entity == "PurchaseInvoice" { (1u8, "Input") } else { (0, "Output") };
        let account = r.account.and_then(|a| names.get(&a).cloned()).unwrap_or(r.account_name);
        let g = groups.entry((order, account, r.category, r.rate.normalize(), false)).or_default();
        g.0 -= r.taxable;
        g.1 -= r.tax;
        g.2.push(
            json!({"direction": direction, "voucher_type": "PaymentEntry", "voucher_id": r.id, "voucher_no": r.number, "posting_date": r.date, "party": r.party,
            "taxable": money(-r.taxable), "tax": money(-r.tax), "_indent": 1}),
        );
    }
    let (mut output, mut input) = (Decimal::ZERO, Decimal::ZERO);
    let mut rows = Vec::new();
    for ((order, account, category, rate, reverse), (taxable, tax, docs)) in groups {
        if order == 0 {
            output += tax
        } else {
            input += tax
        }
        rows.push(json!({"direction": if order == 0 { "Output" } else { "Input" }, "account": account, "category": category, "rate": money(rate),
            "reverse_charge": reverse, "taxable": money(taxable), "tax": money(tax), "_bold": true}));
        rows.extend(docs);
    }
    Ok(json!({
        "columns": [col("direction", "Direction", "data"), col("account", "Tax Account", "data"), col("category", "Category", "data"), col("rate", "Rate", "decimal"),
            col("reverse_charge", "Reverse Charge", "check"), col("voucher_no", "Invoice", "data"), col("posting_date", "Date", "date"), col("party", "Party", "data"),
            col("taxable", "Taxable Base", "currency"), col("tax", "Tax", "currency")],
        "rows": rows,
        "totals": {"output_tax": money(output), "input_tax": money(input), "net_tax": money(output - input)},
        "meta": {"from_date": from, "to_date": to, "truncated": truncated},
    }))
}

// ───────────────────────────── withholding ─────────────────────────────

/// What the company's submitted bills, payments and sales invoices of the period withheld or
/// collected, by category, party and document: the base each added, what was withheld on, the
/// rate, the amount and the certificate, in company currency. A country's return or certificate
/// is these rows grouped its way.
async fn withholding(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let (from, to) = period(p, co)?;
    let (Some(cats), Some(certs)) = (ctx.schema.entity("WithholdingCategory"), ctx.schema.entity("WithholdingCertificate")) else {
        return Err(Error::NotFound("withholding categories".into()));
    };
    #[allow(clippy::type_complexity)]
    let mut data: Vec<(String, Option<String>, NaiveDate, Option<String>, &str, Uuid, Option<String>, Option<String>, Decimal, Decimal, Decimal, Decimal)> =
        Vec::new();
    for (entity, _, party) in crate::withholding::KEEPERS {
        let Some(ent) = ctx.schema.entity(entity) else { continue };
        let Some(lines) = ent.children.get("withholdings") else { continue };
        let rows: Vec<(String, Option<String>, NaiveDate, Option<String>, Uuid, Option<String>, Option<String>, Decimal, Decimal, Decimal, Decimal)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "select c.category_name, i.{party}, i.posting_date, i.number, i.id, w.against_number, x.certificate_no, \
                 coalesce(w.base, 0), coalesce(w.taxable, 0), coalesce(w.rate, 0), coalesce(w.amount, 0) \
                 from {invoices} i join {lines} w on w.tenant_id = i.tenant_id and w.parent_id = i.id \
                 join {cats} c on c.tenant_id = w.tenant_id and c.id = w.category left join {certs} x on x.tenant_id = w.tenant_id and x.id = w.certificate \
                 where i.tenant_id = $1 and i.company = $2 and i.docstatus = 1 and i.posting_date between $3 and $4 limit $5",
                invoices = ferrum_kernel::ddl::q(&ent.table),
                lines = ferrum_kernel::ddl::q(&lines.table),
                cats = ferrum_kernel::ddl::q(&cats.table),
                certs = ferrum_kernel::ddl::q(&certs.table),
            )))
            .bind(ctx.tenant)
            .bind(co.id)
            .bind(from)
            .bind(to)
            .bind(MAX_ROWS + 1)
            .fetch_all(&mut **tx)
            .await?;
        data.extend(rows.into_iter().map(|(c, n, day, num, iid, against, cert, base, taxable, rate, amount)| {
            (c, n, day, num, *entity, iid, against, cert, base, taxable, rate, amount)
        }));
    }
    let truncated = data.len() as i64 > MAX_ROWS;
    data.sort_by(|a, b| (&a.0, &a.1, a.2, &a.3).cmp(&(&b.0, &b.1, b.2, &b.3)));
    let mut total = Decimal::ZERO;
    let rows: Vec<Value> = data
        .into_iter()
        .take(MAX_ROWS as usize)
        .map(|(cat, party, day, number, entity, iid, against, cert, base, taxable, rate, amount)| {
            total += amount;
            json!({"category": cat, "party": party, "posting_date": day, "voucher_type": entity, "voucher_no": number, "voucher_id": iid, "against": against,
                "certificate": cert, "base": money(base), "taxable": money(taxable), "rate": money(rate), "amount": money(amount)})
        })
        .collect();
    Ok(json!({
        "columns": [col("category", "Category", "data"), col("party", "Party", "data"), col("posting_date", "Date", "date"), col("voucher_type", "Document", "data"),
            col("voucher_no", "Number", "data"), col("against", "Against Invoice", "data"), col("certificate", "Certificate", "data"), col("base", "Base", "currency"),
            col("taxable", "Withheld On", "currency"), col("rate", "Rate", "decimal"), col("amount", "Amount", "currency")],
        "rows": rows,
        "totals": {"amount": money(total)},
        "meta": {"from_date": from, "to_date": to, "truncated": truncated},
    }))
}

// ───────────────────────────── stored value ─────────────────────────────

fn stored_value_tables(ctx: &Ctx) -> Result<(String, String)> {
    let t = |e: &str| ctx.schema.entity(e).map(|x| ferrum_kernel::ddl::q(&x.table)).ok_or_else(|| Error::NotFound(e.into()));
    Ok((t("StoredValueAccount")?, t("StoredValueKind")?))
}

/// What the company's stored value owes on a day, by kind and by how long ago each account was
/// issued: its balance (money or units) and the value the books owe, from the entries to that day.
async fn stored_value_liability(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let as_of = p.date("as_of")?.unwrap_or_else(today);
    let (accounts, kinds) = stored_value_tables(ctx)?;
    let data: Vec<(String, String, i64, Decimal, Decimal, Decimal, Decimal, Decimal, Decimal)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "with held as (select a.kind, $3::date - a.issued_on as age, sum(e.amount) as balance, sum(e.value) as value \
           from {accounts} a join stored_value_entry e on e.tenant_id = a.tenant_id and e.account_id = a.id and e.posting_date <= $3 \
           where a.tenant_id = $1 and a.company = $2 group by a.id, a.kind, a.issued_on having sum(e.amount) <> 0 or sum(e.value) <> 0) \
         select k.kind_name, coalesce(k.holds, 'Money'), count(*), sum(h.balance), sum(h.value), \
           coalesce(sum(h.value) filter (where h.age <= 30), 0), coalesce(sum(h.value) filter (where h.age between 31 and 90), 0), \
           coalesce(sum(h.value) filter (where h.age between 91 and 365), 0), coalesce(sum(h.value) filter (where h.age > 365), 0) \
         from held h join {kinds} k on k.tenant_id = $1 and k.id = h.kind group by k.kind_name, k.holds order by k.kind_name"
    )))
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(as_of)
    .fetch_all(&mut **tx)
    .await?;
    let total: Decimal = data.iter().map(|r| r.4).sum();
    let rows: Vec<Value> = data
        .into_iter()
        .map(|(kind, holds, n, bal, value, a, b, c, d)| {
            json!({"kind": kind, "holds": holds, "accounts": n, "balance": money(bal), "value": money(value),
                   "age_0_30": money(a), "age_31_90": money(b), "age_91_365": money(c), "age_over_365": money(d)})
        })
        .collect();
    Ok(json!({
        "columns": [col("kind", "Kind", "data"), col("holds", "Holds", "data"), col("accounts", "Accounts", "int"), col("balance", "Balance", "decimal"),
            col("value", "Owed", "currency"), col("age_0_30", "Issued 0-30 Days Ago", "currency"), col("age_31_90", "31-90 Days", "currency"),
            col("age_91_365", "91-365 Days", "currency"), col("age_over_365", "Over a Year", "currency")],
        "rows": rows,
        "totals": {"value": money(total)},
        "meta": {"as_of": as_of},
    }))
}

/// One account's entries in a period, after what it held before: each with its document, what it
/// changed and the balance after.
async fn stored_value_statement(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let (from, to) = period(p, co)?;
    let account = p.uuid("stored_value_account")?.ok_or_else(|| Error::field("stored_value_account", "choose the account"))?;
    let (accounts, _) = stored_value_tables(ctx)?;
    let (opening, opening_value): (Decimal, Decimal) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select coalesce(sum(e.amount), 0), coalesce(sum(e.value), 0) from stored_value_entry e join {accounts} a on a.tenant_id = e.tenant_id and a.id = e.account_id \
         where e.tenant_id = $1 and e.account_id = $2 and a.company = $3 and e.posting_date < $4"
    )))
    .bind(ctx.tenant)
    .bind(account)
    .bind(co.id)
    .bind(from)
    .fetch_one(&mut **tx)
    .await?;
    let data: Vec<(NaiveDate, String, Option<String>, Option<Uuid>, Decimal, Decimal, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select e.posting_date, e.entry_type, e.source_entity, e.source_id, e.amount, e.value, e.remarks from stored_value_entry e \
         join {accounts} a on a.tenant_id = e.tenant_id and a.id = e.account_id \
         where e.tenant_id = $1 and e.account_id = $2 and a.company = $3 and e.posting_date between $4 and $5 order by e.posting_date, e.created_at limit $6"
    )))
    .bind(ctx.tenant)
    .bind(account)
    .bind(co.id)
    .bind(from)
    .bind(to)
    .bind(MAX_ROWS + 1)
    .fetch_all(&mut **tx)
    .await?;
    let truncated = data.len() as i64 > MAX_ROWS;
    let (mut balance, mut value) = (opening, opening_value);
    let mut rows = vec![json!({"entry_type": "Opening", "balance": money(balance), "value_after": money(value)})];
    for (day, kind, entity, source, amount, v, remarks) in data.into_iter().take(MAX_ROWS as usize) {
        balance += amount;
        value += v;
        rows.push(json!({"posting_date": day, "entry_type": kind, "voucher_type": entity, "voucher_id": source, "amount": money(amount),
                         "value": money(v), "balance": money(balance), "value_after": money(value), "remarks": remarks}));
    }
    Ok(json!({
        "columns": [col("posting_date", "Date", "date"), col("entry_type", "Entry", "data"), col("voucher_type", "Document", "data"), col("amount", "Amount", "decimal"),
            col("balance", "Balance", "decimal"), col("value", "Value", "currency"), col("value_after", "Owed", "currency"), col("remarks", "Remarks", "data")],
        "rows": rows,
        "totals": {"balance": money(balance), "value": money(value)},
        "meta": {"from_date": from, "to_date": to, "truncated": truncated},
    }))
}

/// What each kind issued, had redeemed, took back, lost to expiry and had adjusted in a period, as
/// value in the company's currency; a reversal counts against what it reverses.
async fn stored_value_movement(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let (from, to) = period(p, co)?;
    let (accounts, kinds) = stored_value_tables(ctx)?;
    let data: Vec<(String, Decimal, Decimal, Decimal, Decimal, Decimal, Decimal)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select k.kind_name, \
           coalesce(sum(e.value) filter (where t.kind in ('issue', 'top_up')), 0), coalesce(-sum(e.value) filter (where t.kind = 'redeem'), 0), \
           coalesce(sum(e.value) filter (where t.kind = 'refund'), 0), coalesce(-sum(e.value) filter (where t.kind in ('expire', 'breakage')), 0), \
           coalesce(sum(e.value) filter (where t.kind in ('adjust', 'transfer')), 0), sum(e.value) \
         from stored_value_entry e join {accounts} a on a.tenant_id = e.tenant_id and a.id = e.account_id join {kinds} k on k.tenant_id = a.tenant_id and k.id = a.kind \
         left join stored_value_entry o on o.tenant_id = e.tenant_id and o.id = e.reversal_of \
         cross join lateral (select coalesce(o.entry_type, e.entry_type) as kind) t \
         where e.tenant_id = $1 and a.company = $2 and e.posting_date between $3 and $4 group by k.kind_name order by k.kind_name"
    )))
    .bind(ctx.tenant)
    .bind(co.id)
    .bind(from)
    .bind(to)
    .fetch_all(&mut **tx)
    .await?;
    let rows: Vec<Value> = data
        .into_iter()
        .map(|(kind, issued, redeemed, refunded, expired, adjusted, net)| {
            json!({"kind": kind, "issued": money(issued), "redeemed": money(redeemed), "refunded": money(refunded), "expired": money(expired),
                   "adjusted": money(adjusted), "net": money(net)})
        })
        .collect();
    Ok(json!({
        "columns": [col("kind", "Kind", "data"), col("issued", "Issued and Topped Up", "currency"), col("redeemed", "Redeemed", "currency"),
            col("refunded", "Refunded Onto", "currency"), col("expired", "Expired and Unused", "currency"), col("adjusted", "Adjusted", "currency"),
            col("net", "Change in What Is Owed", "currency")],
        "rows": rows,
        "meta": {"from_date": from, "to_date": to},
    }))
}

// ───────────────────────────── deferred revenue and expense ─────────────────────────────

/// Every deferred line of the company's submitted invoices: what it defers over which days, what
/// was recognised and through when, what still waits on its deferred account, and what
/// recognising through `as_of` would move. Once recognition has run, what still waits is what the
/// deferred accounts hold.
async fn deferred_lines(tx: &mut Tx, ctx: &Ctx, co: &ReportCompany, p: &Params<'_>) -> Result<Value> {
    let as_of = p.date("as_of")?.unwrap_or_else(today);
    let expense = p.raw.get("deferred").map(String::as_str) == Some("Expense");
    let (invoice, party, flag) =
        if expense { ("PurchaseInvoice", "supplier_name", "enable_deferred_expense") } else { ("SalesInvoice", "customer_name", "enable_deferred_revenue") };
    let ent = ctx.schema.entity(invoice).ok_or_else(|| Error::NotFound(invoice.into()))?;
    let lines = ent.children.get("items").ok_or_else(|| Error::internal("an invoice without lines"))?;
    #[allow(clippy::type_complexity)]
    let data: Vec<(Uuid, Option<String>, Option<String>, Option<String>, NaiveDate, NaiveDate, Option<Decimal>, Option<Decimal>, Option<Decimal>, Option<NaiveDate>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select i.id, i.number, i.{party}, l.item_name, l.service_start_date, l.service_end_date, l.base_net_amount, l.net_amount, l.deferred_booked,              l.deferred_booked_till from {invoices} i join {lines} l on l.tenant_id = i.tenant_id and l.parent_id = i.id              where i.tenant_id = $1 and i.company = $2 and i.docstatus = 1 and coalesce(l.{flag}, false)              and l.service_start_date is not null and l.service_end_date is not null order by l.service_start_date, i.number limit $3",
            invoices = ferrum_kernel::ddl::q(&ent.table),
            lines = ferrum_kernel::ddl::q(&lines.table),
        )))
        .bind(ctx.tenant)
        .bind(co.id)
        .bind(MAX_ROWS + 1)
        .fetch_all(&mut **tx)
        .await?;
    let truncated = data.len() as i64 > MAX_ROWS;
    let (mut waiting, mut due) = (Decimal::ZERO, Decimal::ZERO);
    let rows: Vec<Value> = data
        .into_iter()
        .take(MAX_ROWS as usize)
        .map(|(iid, number, name, item, start, end, base, net, booked, till)| {
            let amount = base.or(net).unwrap_or_default();
            let booked = booked.unwrap_or_default();
            // A credit note's line is negative, and so is what recognising it moves.
            let next = crate::deferred::earned(amount, start, end, as_of, co.precision) - booked;
            let next = if amount.is_sign_negative() { next.min(Decimal::ZERO) } else { next.max(Decimal::ZERO) };
            waiting += amount - booked;
            due += next;
            json!({"voucher_id": iid, "voucher_no": number, "party": name, "item": item, "service_start_date": start, "service_end_date": end,
                "amount": money(amount), "recognised": money(booked), "recognised_till": till, "deferred": money(amount - booked), "due": money(next)})
        })
        .collect();
    let count = rows.len();
    Ok(json!({
        "columns": [col("voucher_no", "Invoice", "data"), col("party", if expense { "Supplier" } else { "Customer" }, "data"), col("item", "Item", "data"),
            col("service_start_date", "Service From", "date"), col("service_end_date", "Service To", "date"), col("amount", "Amount", "currency"),
            col("recognised", "Recognised", "currency"), col("recognised_till", "Recognised Through", "date"), col("deferred", "Still Deferred", "currency"),
            col("due", "To Recognise Through The Day", "currency")],
        "rows": rows,
        "totals": {"deferred": money(waiting), "due": money(due), "count": count},
        "meta": {"as_of": as_of, "deferred": if expense { "Expense" } else { "Revenue" }, "truncated": truncated},
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_lists_every_report_with_params() {
        let c = ErpReports.catalog();
        assert_eq!(c.len(), DEFS.len());
        assert!(c[0]["params"].as_array().unwrap().iter().any(|p| p["name"] == "company"));
        assert!(c.iter().all(|e| e["scoped"] == json!(false) && e["entity"].is_string()), "they sum up every record of their entity");
    }
}
