//! Standard cost (erp-11), against a real PostgreSQL (`FERRUM_ERP_STANDARD_COST_TEST_DATABASE_URL`, default
//! `postgres://ferrum:ferrum@localhost:5432/ferrum_erp_standard_cost_test`; reset first). After every step, for every
//! standard-cost item and warehouse: the balance is worth its quantity at the company's standard (I1) and the moves add
//! up to it; and the stock account holds the balances (I2). A receipt above the standard books the purchase price
//! variance, a cancel takes it back to the same account, a change of standard revalues what is on hand and waits for a
//! posting in flight (and a posting for it), and an item with stock keeps its method.

mod common;
use common::*;
use ferrum_kernel::Error;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

#[test]
fn standard_cost() {
    run(scenario());
}

fn n(s: &str) -> Decimal {
    s.parse().unwrap()
}

struct S {
    t: T,
    cid: Uuid,
}

impl S {
    async fn warehouse(&self, name: &str) -> Uuid {
        uid(&self.t.find_one("Warehouse", json!({"warehouse_name": name, "company": self.t.company})).await)
    }
    async fn item(&self, code: &str, method: &str) -> Uuid {
        let group = self.t.find_one("ItemGroup", json!({"group_name": "Products"})).await;
        let nos = self.t.find_one("Uom", json!({"uom_name": "Nos"})).await;
        let item = json!({"item_code": code, "item_name": code, "item_group": group["id"], "stock_uom": nos["id"], "valuation_method": method});
        uid(&self.t.insert("Item", item).await)
    }
    fn entry(&self, item: Uuid, purpose: &str, mut line: Value) -> Value {
        line["item"] = json!(item.to_string());
        json!({"company": self.cid.to_string(), "purpose": purpose, "items": [line]})
    }
    async fn receive(&self, item: Uuid, wh: Uuid, qty: &str, rate: &str) -> Result<Uuid, String> {
        let e = self.entry(item, "Material Receipt", json!({"qty": qty, "basic_rate": rate, "target_warehouse": wh.to_string()}));
        self.t.try_post("StockEntry", e).await.map(|d| uid(&d))
    }
    async fn issue(&self, item: Uuid, wh: Uuid, qty: &str) -> Uuid {
        uid(&self.t.post("StockEntry", self.entry(item, "Material Issue", json!({"qty": qty, "source_warehouse": wh.to_string()}))).await)
    }
    /// A Standard Cost Update of `(item, standard)`, made (not submitted).
    async fn update(&self, rates: &[(Uuid, &str)]) -> Uuid {
        let items: Vec<Value> = rates.iter().map(|(i, r)| json!({"item": i.to_string(), "standard_rate": r})).collect();
        uid(&self.t.insert("StandardCostUpdate", json!({"company": self.cid.to_string(), "items": items})).await)
    }
    async fn set(&self, rates: &[(Uuid, &str)]) -> Value {
        let u = self.update(rates).await;
        self.t.submit("StandardCostUpdate", u).await;
        Value::Object(self.t.get("StandardCostUpdate", u).await)
    }
    async fn stock(&self, item: Uuid, wh: Uuid) -> (Decimal, Decimal) {
        let q = format!("select qty, value from stock_balance where item_id = $1 and warehouse_id = '{wh}'");
        let (qty, value) = self.t.sql::<(Decimal, Decimal)>(&q, item).await.pop().unwrap_or_default();
        (qty.normalize(), value.normalize())
    }
    async fn gl(&self, account: &str) -> Decimal {
        let q = format!(
            "select coalesce(sum(l.debit - l.credit), 0) from journal_line l join e_account a on a.tenant_id = l.tenant_id and a.id = l.account_id \
             where l.company_id = $1 and a.account_name = '{account}'"
        );
        self.t.sql::<(Decimal,)>(&q, self.cid).await[0].0.normalize()
    }
    /// I1 and I2 for the company.
    async fn check(&self, step: &str) {
        let q = "select i.item_code, w.warehouse_name, b.qty, b.value, s.rate, \
                 coalesce((select sum(m.value) from stock_move m where m.tenant_id = b.tenant_id and m.item_id = b.item_id and m.warehouse_id = b.warehouse_id), 0) \
                 from stock_balance b join e_item i on i.tenant_id = b.tenant_id and i.id = b.item_id \
                 join e_warehouse w on w.tenant_id = b.tenant_id and w.id = b.warehouse_id \
                 join standard_cost s on s.tenant_id = b.tenant_id and s.company_id = b.company_id and s.item_id = b.item_id \
                 where b.company_id = $1 and i.valuation_method = 'Standard Cost' order by 1, 2";
        let rows: Vec<(String, String, Decimal, Decimal, Decimal, Decimal)> = self.t.sql(q, self.cid).await;
        for (code, wh, qty, value, rate, moved) in rows {
            assert!(
                value == (qty * rate).round_dp(2) && moved == value,
                "{step}: {code} in {wh}: {} at standard {} is worth {}, the balance says {}, the moves add up to {}",
                qty.normalize(),
                rate.normalize(),
                (qty * rate).round_dp(2),
                value.normalize(),
                moved.normalize()
            );
        }
        let held: Vec<(Decimal,)> = self.t.sql("select coalesce(sum(value), 0) from stock_balance where company_id = $1", self.cid).await;
        assert_eq!(self.gl("Stock In Hand").await, held[0].0.normalize(), "{step}: the stock account holds the balances");
    }
}

async fn scenario() {
    let url = url("FERRUM_ERP_STANDARD_COST_TEST_DATABASE_URL", "ferrum_erp_standard_cost_test");
    let t = T::boot_manufacturing(url).await;
    let cid: Uuid = t.company.parse().unwrap();
    let s = S { t, cid };
    let (stores, goods) = (s.warehouse("Stores").await, s.warehouse("Finished Goods").await);
    let acme = uid(&s.t.insert("Supplier", json!({"supplier_name": "Acme"})).await);

    // ── an_item_without_a_standard_cannot_be_received ──
    let a = s.item("STD-A", "Standard Cost").await;
    let e = s.receive(a, stores, "1", "10").await.unwrap_err();
    assert!(e.contains("has no standard"), "{e}");
    let first = s.set(&[(a, "10")]).await;
    assert_eq!(dec(&first["total_change"]), Decimal::ZERO, "nothing on hand to revalue");
    assert!(first["items"][0]["previous_rate"].is_null(), "no standard before: {first}");

    // ── a_receipt_above_standard_books_the_variance: 10 received at 12 against a standard of 10 ──
    let (ppv, srbnb) = (s.gl("Purchase Price Variance").await, s.gl("Stock Received But Not Billed").await);
    let line = json!({"item": a.to_string(), "qty": "10", "price_list_rate": "12", "warehouse": stores.to_string()});
    let pr = uid(&s.t.insert("PurchaseReceipt", json!({"company": cid.to_string(), "supplier": acme.to_string(), "items": [line]})).await);
    s.t.submit("PurchaseReceipt", pr).await;
    s.check("10 received at 12").await;
    assert_eq!(s.stock(a, stores).await, (n("10"), n("100")), "at standard");
    assert_eq!((s.gl("Purchase Price Variance").await - ppv, s.gl("Stock Received But Not Billed").await - srbnb), (n("20"), n("-120")));
    // The bill at 12.50 adds 5 to the variance and clears what was received but not billed.
    let bill = uid(&s.t.action("PurchaseReceipt", pr, "make_purchase_invoice", json!({})).await.expect("bill").as_object().cloned().unwrap());
    let draft = s.t.get("PurchaseInvoice", bill).await;
    let mut items = draft["items"].clone();
    items[0]["price_list_rate"] = json!("12.50");
    s.t.k.update(&s.t.ctx, "PurchaseInvoice", bill, obj(json!({"bill_no": "ACME/1", "items": items})), None).await.expect("billed at 12.50");
    s.t.submit("PurchaseInvoice", bill).await;
    assert_eq!((s.gl("Purchase Price Variance").await - ppv, s.gl("Stock Received But Not Billed").await - srbnb), (n("25"), n("0")));
    s.check("billed at 12.50").await;

    // ── issues_leave_at_standard: 4 then the last 6, no residue ──
    s.issue(a, stores, "4").await;
    assert_eq!(s.stock(a, stores).await, (n("6"), n("60")));
    s.issue(a, stores, "6").await;
    assert_eq!(s.stock(a, stores).await, (n("0"), n("0")));
    s.check("all issued").await;

    // ── cancelling_a_receipt_takes_its_variance_back: 5 at 11, then cancelled ──
    let before = s.gl("Purchase Price Variance").await;
    let line = json!({"item": a.to_string(), "qty": "5", "price_list_rate": "11", "warehouse": stores.to_string()});
    let pr2 = uid(&s.t.insert("PurchaseReceipt", json!({"company": cid.to_string(), "supplier": acme.to_string(), "items": [line]})).await);
    s.t.submit("PurchaseReceipt", pr2).await;
    assert_eq!(s.gl("Purchase Price Variance").await - before, n("5"));
    s.t.k.cancel(&s.t.ctx, "PurchaseReceipt", pr2, None).await.expect("cancelled");
    assert_eq!(s.gl("Purchase Price Variance").await, before, "the variance back to the same account");
    assert_eq!(s.stock(a, stores).await, (n("0"), n("0")));
    s.check("receipt cancelled").await;

    // ── a_change_of_standard_revalues_what_is_on_hand: 10 in stores, 5 in goods, 10 -> 11 ──
    s.receive(a, stores, "10", "10").await.expect("at standard");
    s.receive(a, goods, "5", "10").await.expect("at standard");
    let reval = s.gl("Standard Cost Revaluation").await;
    let changed = s.set(&[(a, "11")]).await;
    assert_eq!(dec(&changed["total_change"]), n("15"));
    let row = &changed["items"][0];
    assert_eq!((dec(&row["previous_rate"]), dec(&row["stock_qty"]), dec(&row["value_change"])), (n("10"), n("15"), n("15")), "{row}");
    assert_eq!(s.gl("Standard Cost Revaluation").await - reval, n("-15"));
    assert_eq!((s.stock(a, stores).await, s.stock(a, goods).await), ((n("10"), n("110")), (n("5"), n("55"))));
    s.check("standard 11").await;
    // A later receipt uses the new standard; its 1 below goes to stock adjustment (a stock entry names no variance account).
    s.receive(a, stores, "1", "10").await.expect("one more");
    assert_eq!(s.stock(a, stores).await, (n("11"), n("121")));
    s.check("one more at 10").await;

    // ── a_posting_waits_for_a_change_of_standard, and a change for a posting ──
    // Into a warehouse that holds none of it yet: the change locks no balance there, so only the standards' lock
    // (taken before any balance) makes the receipt wait for it.
    let overflow = uid(&s.t.insert("Warehouse", json!({"warehouse_name": "Overflow", "company": cid.to_string()})).await);
    let u = s.update(&[(a, "12")]).await;
    let mut held = s.t.k.db.tenant_tx(s.t.ctx.tenant).await.unwrap();
    s.t.k.submit_tx(&s.t.ctx, &mut held, "StandardCostUpdate", u, None).await.expect("submitted, held");
    let receipt = {
        let (k, ctx, e) =
            (s.t.k.clone(), s.t.ctx.clone(), s.entry(a, "Material Receipt", json!({"qty": "1", "basic_rate": "12", "target_warehouse": overflow.to_string()})));
        tokio::spawn(async move {
            let d = k.insert(&ctx, "StockEntry", obj(e)).await?;
            k.submit(&ctx, "StockEntry", uid(&d), None).await
        })
    };
    assert!(holds_up(&s.t.k, &mut held, &receipt).await, "a receipt waits for the change of standard");
    held.commit().await.unwrap();
    receipt.await.unwrap().expect("received");
    assert_eq!(s.stock(a, overflow).await, (n("1"), n("12")), "valued at the new standard");
    assert_eq!(s.stock(a, stores).await, (n("11"), n("132")), "and what was on hand revalued");
    s.check("standard 12, then one received").await;
    let u = s.update(&[(a, "13")]).await;
    let mut held = s.t.k.db.tenant_tx(s.t.ctx.tenant).await.unwrap();
    let e = s.entry(a, "Material Receipt", json!({"qty": "1", "basic_rate": "12", "target_warehouse": stores.to_string()}));
    let d = s.t.k.insert(&s.t.ctx, "StockEntry", obj(e)).await.unwrap();
    s.t.k.submit_tx(&s.t.ctx, &mut held, "StockEntry", uid(&d), None).await.expect("received, held");
    let change = {
        let (k, ctx) = (s.t.k.clone(), s.t.ctx.clone());
        tokio::spawn(async move { k.submit(&ctx, "StandardCostUpdate", u, None).await })
    };
    assert!(holds_up(&s.t.k, &mut held, &change).await, "a change of standard waits for a receipt in flight");
    held.commit().await.unwrap();
    change.await.unwrap().expect("changed");
    let done = s.t.get("StandardCostUpdate", u).await;
    assert_eq!(dec(&done["items"][0]["stock_qty"]), n("18"), "it saw the receipt: {done:?}");
    assert_eq!(s.stock(a, stores).await, (n("12"), n("156")));
    s.check("standard 13 after a receipt").await;

    // ── the_method_cannot_change_while_there_is_stock ──
    let refused = s.t.k.update(&s.t.ctx, "Item", a, obj(json!({"valuation_method": "FIFO"})), None).await;
    assert!(matches!(refused, Err(Error::Validation(ref f)) if f[0].message.contains("has stock")), "{refused:?}");
    let empty = s.item("STD-EMPTY", "Moving Average").await;
    s.t.k.update(&s.t.ctx, "Item", empty, obj(json!({"valuation_method": "Standard Cost"})), None).await.expect("no stock, so it may change");

    // ── a_stock_user_cannot_change_a_standard; an_update_cannot_be_cancelled ──
    let user = s.t.k.create_user(&s.t.ctx, "stock@std.test", "Stock", Some("Correct-Horse-9"), &["Stock User".into()], false).await.expect("user");
    let clerk = s.t.k.load_ctx(s.t.ctx.tenant, user, None, "it".into()).await.unwrap();
    let items = json!([{"item": a.to_string(), "standard_rate": "1"}]);
    let tried = s.t.k.insert(&clerk, "StandardCostUpdate", obj(json!({"company": cid.to_string(), "items": items}))).await;
    assert!(matches!(tried, Err(Error::Forbidden(_))), "{tried:?}");
    let last = s.t.find("StandardCostUpdate", json!({"docstatus": 1})).await;
    let cancelled = s.t.k.cancel(&s.t.ctx, "StandardCostUpdate", uid(&last[0]), None).await;
    assert!(cancelled.is_err_and(|e| format!("{e:?}").contains("new update")), "not cancelled");
    assert_eq!(s.stock(a, stores).await, (n("12"), n("156")));

    // ── negative_stock_is_valued_at_standard ──
    s.t.k.update(&s.t.ctx, "Company", cid, obj(json!({"allow_negative_stock": true})), None).await.expect("negative stock allowed");
    let neg = s.item("STD-NEG", "Standard Cost").await;
    s.set(&[(neg, "5")]).await;
    s.issue(neg, stores, "2").await;
    assert_eq!(s.stock(neg, stores).await, (n("-2"), n("-10")));
    s.receive(neg, stores, "3", "6").await.expect("into the shortfall");
    assert_eq!(s.stock(neg, stores).await, (n("1"), n("5")));
    s.check("negative stock").await;

    // ── production_at_standard_books_the_production_variance: materials 2 x 30.00 and overhead 15.00 into one output of standard 70.00 ──
    let group = s.t.find_one("ItemGroup", json!({"group_name": "Products"})).await;
    let nos = s.t.find_one("Uom", json!({"uom_name": "Nos"})).await;
    let raw = s.item("STD-RAW", "Moving Average").await;
    let made = uid(
        &s.t.insert(
            "Item",
            json!({"item_code": "STD-MADE", "item_name": "STD-MADE", "item_group": group["id"], "stock_uom": nos["id"], "valuation_method": "Standard Cost", "is_manufactured": true}),
        )
        .await,
    );
    s.set(&[(made, "70")]).await;
    s.receive(raw, stores, "2", "30").await.expect("the materials");
    let bom =
        s.t.post(
            "Bom",
            json!({"company": cid.to_string(), "item": made.to_string(), "quantity": "1", "operating_cost": "15",
                   "items": [{"item": raw.to_string(), "qty": "2", "source_warehouse": stores.to_string()}]}),
        )
        .await;
    let wo = s
        .t
        .post(
            "WorkOrder",
            json!({"company": cid.to_string(), "item": made.to_string(), "bom": bom["id"], "qty": "1", "source_warehouse": stores.to_string(), "target_warehouse": goods.to_string()}),
        )
        .await;
    let pv = s.gl("Production Variance").await;
    s.t.action("WorkOrder", uid(&wo), "manufacture", json!({})).await.expect("produced");
    assert_eq!(s.stock(made, goods).await, (n("1"), n("70")), "the output is worth its standard, whatever it cost");
    assert_eq!(s.stock(raw, stores).await, (n("0"), n("0")), "the materials are used up");
    assert_eq!(s.gl("Production Variance").await - pv, n("5"), "75.00 of materials and overhead into 70.00: 5.00 variance, a debit");
    s.check("production at standard").await;

    // ── a_sales_return_after_a_change_of_standard_comes_back_at_the_new_one: sold at 10.00, standard 12.00, one back ──
    let ret = s.item("STD-RET", "Standard Cost").await;
    s.set(&[(ret, "10")]).await;
    s.receive(ret, stores, "3", "10").await.expect("three at standard");
    let globex = uid(&s.t.insert("Customer", json!({"customer_name": "Globex"})).await);
    let dn = uid(
        &s.t.post(
            "DeliveryNote",
            json!({"company": cid.to_string(), "customer": globex.to_string(), "items": [{"item": ret.to_string(), "qty": "2", "warehouse": stores.to_string()}]}),
        )
        .await,
    );
    assert_eq!(s.stock(ret, stores).await, (n("1"), n("10")), "two sold at the standard of 10.00");
    s.check("sold at 10").await;
    s.set(&[(ret, "12")]).await;
    assert_eq!(s.stock(ret, stores).await, (n("1"), n("12")), "what is on hand is worth the new standard");
    let back = s.t.action("DeliveryNote", dn, "make_sales_return", json!({})).await.expect("a return").as_object().cloned().unwrap();
    let back = uid(&back);
    let line = s.t.get("DeliveryNote", back).await["items"][0]["id"].clone();
    s.t.k.update(&s.t.ctx, "DeliveryNote", back, obj(json!({"items": [{"id": line, "qty": "1"}]})), None).await.expect("one of the two");
    let (stock0, cogs0, adj0) = (s.gl("Stock In Hand").await, s.gl("Cost of Goods Sold").await, s.gl("Stock Adjustment").await);
    s.t.submit("DeliveryNote", back).await;
    assert_eq!(s.stock(ret, stores).await, (n("2"), n("24")), "one unit back at the new standard");
    assert_eq!(s.gl("Stock In Hand").await - stock0, n("12"), "stock up by 12.00, not the 10.00 it left at");
    // The return takes back the cost the sale booked (10.00); the 2.00 the standard adds is the variance, by the
    // engine's one rule (packets/erp-11/BRIEF.md section 2: returns at an old cost fall under it).
    assert_eq!(s.gl("Cost of Goods Sold").await - cogs0, n("-10"), "cost of sales down by what the sale took");
    // A delivery note names no variance account of its own: the difference goes to the company's Stock Adjustment.
    assert_eq!(s.gl("Stock Adjustment").await - adj0, n("-2"), "the 2.00 the new standard adds is a variance (a credit)");
    s.check("returned at 12").await;

    // ── Moving average is untouched: no standard row, no difference ──
    let avg = s.item("AVG-1", "Moving Average").await;
    s.receive(avg, stores, "2", "7").await.expect("moving average");
    assert_eq!(s.stock(avg, stores).await, (n("2"), n("14")));
}
