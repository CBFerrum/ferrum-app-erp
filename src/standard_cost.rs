//! Standard cost (erp-11, docs/standard-cost.md): a Standard Cost Update sets items' standards for a company and
//! revalues what is on hand in the same step ([`stock::set_standards`]); an item's valuation method changes only while
//! it has no stock.

use crate::stock;
use crate::util::{company, d, date, id, money, posting_ts, rows, s, sys};
use async_trait::async_trait;
use ferrum_kernel::{Doc, DocHook, Error, FieldError, HookCtx, Result};
use rust_decimal::Decimal;
use std::collections::HashSet;
use uuid::Uuid;

/// The Standard Cost Update document.
pub struct StandardCostHook;

#[async_trait]
impl DocHook for StandardCostHook {
    async fn validate(&self, _hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        let mut seen = HashSet::new();
        let mut errors = Vec::new();
        for (i, r) in rows(doc, "items").iter().enumerate() {
            if let Some(item) = id(r, "item")
                && !seen.insert(item)
            {
                errors.push(FieldError::new("item", "is on an earlier line: one line an item").in_row("items", i));
            }
            if d(r, "standard_rate") < Decimal::ZERO {
                errors.push(FieldError::new("standard_rate", "cannot be below zero").in_row("items", i));
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(Error::Validation(errors)) }
    }

    async fn on_submit(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        let doc_id = id(doc, "id").ok_or_else(|| Error::internal("a standard cost update without its id"))?;
        let cid = id(doc, "company").ok_or_else(|| Error::field("company", "is required"))?;
        let co = company(hc.kernel, &sys(hc.ctx), hc.tx, cid).await?;
        let lines = rows(doc, "items");
        let rates: Vec<(Uuid, Decimal)> = lines.iter().filter_map(|r| Some((id(r, "item")?, d(r, "standard_rate")))).collect();
        let on = date(doc, "posting_date")?;
        let number = s(doc, "number").map(str::to_string);
        let changed = stock::set_standards(hc.tx, hc.ctx, &co, (doc_id, number), (on, posting_ts(doc)?), &rates).await?;
        let mut total = Decimal::ZERO;
        for r in &lines {
            let (Some(line), Some(item)) = (id(r, "id"), id(r, "item")) else { continue };
            let c = changed.get(&item).cloned().unwrap_or_default();
            total += c.change;
            let mut v = Doc::new();
            v.insert("previous_rate".into(), c.previous.map_or(serde_json::Value::Null, |p| money(p.normalize())));
            v.insert("stock_qty".into(), money(c.qty.normalize()));
            v.insert("value_change".into(), money(c.change));
            hc.kernel.set_child_values_tx(&sys(hc.ctx), hc.tx, "StandardCostUpdate", "items", line, v).await?;
        }
        let mut v = Doc::new();
        v.insert("total_change".into(), money(total));
        hc.kernel.set_values_tx(&sys(hc.ctx), hc.tx, "StandardCostUpdate", doc_id, v).await
    }

    async fn before_cancel(&self, _hc: &mut HookCtx<'_>, _doc: &Doc) -> Result<()> {
        Err(Error::invalid("a standard cost update is not cancelled: set the earlier standard with a new update"))
    }
}

/// An item's valuation method changes only while no warehouse of any company holds a quantity or a value of it.
pub struct ItemValuationHook;

#[async_trait]
impl DocHook for ItemValuationHook {
    async fn validate_change(&self, hc: &mut HookCtx<'_>, old: Option<&Doc>, doc: &Doc) -> Result<()> {
        let Some(old) = old else { return Ok(()) };
        let method = |x: &Doc| s(x, "valuation_method").unwrap_or("Moving Average").to_string();
        if method(old) == method(doc) {
            return Ok(());
        }
        let Some(item) = id(doc, "id") else { return Ok(()) };
        let held: bool = sqlx::query_scalar("select exists (select 1 from stock_balance where tenant_id = $1 and item_id = $2 and (qty <> 0 or value <> 0))")
            .bind(hc.ctx.tenant)
            .bind(item)
            .fetch_one(&mut **hc.tx)
            .await?;
        if held {
            let code = s(doc, "item_code").unwrap_or("this item");
            return Err(Error::field("valuation_method", format!("{code} has stock: its valuation method can change once none is left")));
        }
        Ok(())
    }
}
