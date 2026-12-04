//! "Your subscriptions" on the workspace's portal (S3-4, design/S3-subscriptions.md 2.11, F11), site `finance` at
//! `/api/app/finance/portal/…`: a person sees the subscriptions of the customers their sign-in address belongs to
//! (`ferrum_app_erp::portal::customers_of`) and changes them through the subscription's own operations, run through
//! the gate with the engine's rights and `ctx.outside` kept, so the operations' customer rules apply (offered plans
//! only, no price, no back-dating, cancel at the period end, five changes a day). Anything not theirs is not found.
//! Every write needs an `Idempotency-Key` (8 to 200 characters); the receipt's key is
//! `portal:{subscription}:{action}:{Idempotency-Key}`.

use crate::common::installed;
use async_trait::async_trait;
use ferrum_domain::util::{d, elevated, get, id, rows, s, sys};
use ferrum_kernel::capability::Invocation;
use ferrum_kernel::{Ctx, Doc, Error, Filter, Kernel, Op, Result, Site, SiteRequest, SiteResponse, Tx};
use serde_json::{Value, json};
use uuid::Uuid;

/// A body of more than this is refused.
const MAX_BODY: usize = 16 * 1024;

pub struct FinancePortal;

#[async_trait]
impl Site for FinancePortal {
    async fn handle(&self, k: &Kernel, req: SiteRequest) -> Result<SiteResponse> {
        let user = req.user.clone().ok_or_else(|| Error::Unauthorized("sign in first".into()))?;
        if !installed(&user) {
            return Err(Error::NotFound("subscriptions".into()));
        }
        let segs: Vec<&str> = req.path.split('/').filter(|p| !p.is_empty()).collect();
        let sub = |raw: &str| raw.parse::<Uuid>().map_err(|_| Error::NotFound("subscription".into()));
        let out = match (req.method.as_str(), segs.as_slice()) {
            ("GET", ["portal", "subscriptions"]) => list(k, &user).await?,
            ("GET", ["portal", "subscriptions", id, "plans"]) => plans(k, &user, sub(id)?).await?,
            ("POST", ["portal", "subscriptions", id, action]) => {
                let Some(key) = idempotency_key(&req)? else {
                    return Ok(SiteResponse::json(400, &json!({"error": "send an Idempotency-Key"})));
                };
                if req.body.len() > MAX_BODY {
                    return Err(Error::invalid("the request is too large"));
                }
                let body: Value = if req.body.is_empty() {
                    json!({})
                } else {
                    serde_json::from_slice(&req.body).map_err(|e| Error::invalid(format!("the body is not JSON: {e}")))?
                };
                match *action {
                    "payment-method" => payment_method(k, &user, sub(id)?, &key).await?,
                    _ => write(k, &user, sub(id)?, action, body, &key).await?,
                }
            }
            _ => return Err(Error::NotFound(format!("finance endpoint {} {}", req.method, req.path))),
        };
        let mut r = SiteResponse::json(200, &out);
        r.headers.push(("cache-control".into(), "no-store".into()));
        Ok(r)
    }
}

/// The request's `Idempotency-Key`, none when it sends none (refused for a write), refused when not 8 to 200 characters.
fn idempotency_key(req: &SiteRequest) -> Result<Option<String>> {
    if !req.headers.iter().any(|(h, _)| h.eq_ignore_ascii_case("idempotency-key")) {
        return Ok(None);
    }
    // Sent: ERP's rule for a route's key (8 to 200 characters).
    ferrum_app_erp::offered::request_key(req).map(Some)
}

/// The person's customers.
async fn mine(k: &Kernel, user: &Ctx, tx: &mut Tx) -> Result<Vec<Uuid>> {
    ferrum_app_erp::portal::customers_of(k, &sys(user), tx, &user.email).await
}

/// The subscription, read as the system once it is the person's; not found otherwise.
async fn own(k: &Kernel, user: &Ctx, tx: &mut Tx, sid: Uuid) -> Result<Doc> {
    let doc = k.get_tx(&sys(user), tx, "Subscription", sid, false).await.map_err(|_| Error::NotFound("subscription".into()))?;
    let customer = id(&doc, "customer");
    let customers = mine(k, user, tx).await?;
    if customer.is_none_or(|c| !customers.contains(&c)) {
        return Err(Error::NotFound("subscription".into()));
    }
    Ok(doc)
}

/// What the person sees of a subscription: its plans (name, quantity, price), dates and notices.
async fn shown(k: &Kernel, user: &Ctx, tx: &mut Tx, doc: &Doc) -> Result<Value> {
    let mut lines = Vec::new();
    for r in rows(doc, "plans") {
        let Some(pid) = id(&r, "plan") else { continue };
        let plan = get(k, &sys(user), tx, "SubscriptionPlan", pid).await?;
        let price =
            r.get("price").filter(|p| !p.is_null() && p.as_str() != Some("")).cloned().unwrap_or_else(|| plan.get("price").cloned().unwrap_or(Value::Null));
        lines.push(json!({"plan": pid, "plan_name": s(&plan, "plan_name"), "qty": d(&r, "qty").normalize().to_string(), "price": price,
                          "billing_interval": s(&plan, "billing_interval"), "interval_count": plan.get("interval_count"),
                          "customers_may_pause": plan.get("customers_may_pause")}));
    }
    let mut out = json!({"plans": lines});
    for f in [
        "id",
        "number",
        "status",
        "currency",
        "start_date",
        "end_date",
        "current_period_start",
        "current_period_end",
        "next_invoice_date",
        "cancel_at_period_end",
        "cancellation_date",
        "paused_from",
        "resume_on",
        "pending_from",
    ] {
        out[f] = doc.get(f).cloned().unwrap_or(Value::Null);
    }
    if crate::collection::installed(user) {
        // A refused or waiting automatic payment: what the banner says, and whether a method can be set up here.
        let sid = id(doc, "id").unwrap_or_default();
        let refused: Option<(String, Option<String>, Option<chrono::NaiveDate>, rust_decimal::Decimal)> = sqlx::query_as(
            "select state, last_reason, next_attempt_on, amount from e_collection where tenant_id = $1 and subscription = $2 \
             and state in ('Failed', 'Action Required') order by due_on limit 1",
        )
        .bind(user.tenant)
        .bind(sid)
        .fetch_optional(&mut **tx)
        .await?;
        out["payment"] = refused.map_or(
            Value::Null,
            |(state, reason, next, amount)| json!({"state": state, "reason": reason, "next_try": next, "amount": ferrum_domain::util::money(amount)}),
        );
        out["can_update_method"] = json!(setup_account(k, user, tx, doc).await?.is_some());
        // Pay Now with the saved method is the customer's own person's (the e-mail Payments accepts); a contact pays the
        // invoice from its ordinary payment page.
        out["can_pay_now"] = json!(own_person(k, user, tx, doc).await?);
    }
    Ok(out)
}

/// Whether the person is the subscription's customer's own (its e-mail), not one of its contacts.
async fn own_person(k: &Kernel, user: &Ctx, tx: &mut Tx, doc: &Doc) -> Result<bool> {
    let customer = get(k, user, tx, "Customer", id(doc, "customer").unwrap_or_default()).await?;
    Ok(s(&customer, "email").is_some_and(|e| e.eq_ignore_ascii_case(user.email.trim())))
}

/// The payment account whose methods the portal sets up for this subscription's company: the company's Saved Methods
/// Of, where Payments says it sets methods up (Y7).
async fn setup_account(k: &Kernel, user: &Ctx, tx: &mut Tx, doc: &Doc) -> Result<Option<String>> {
    let company = get(k, user, tx, "Company", id(doc, "company").unwrap_or_default()).await?;
    let Some(account) = s(&company, "fpay_payment_account").map(str::to_string) else { return Ok(None) };
    let facts = match crate::collection::call(k, &sys(user), tx, crate::collection::ACCOUNT, json!({"id": account}), None).await {
        Ok(f) => f,
        Err(Error::NotFound(_)) | Err(Error::Unavailable(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(facts.get("sets_up").and_then(Value::as_bool).unwrap_or(false).then_some(account))
}

/// `POST portal/subscriptions/{id}/payment-method`: a setup of a new default method at Payments (Y9),
/// key `method:{customer}:{Idempotency-Key}`; one already open (Payments' conflict) is reused. Answers where to send
/// the browser.
async fn payment_method(k: &Kernel, user: &Ctx, sid: Uuid, key: &str) -> Result<Value> {
    let mut tx = k.db.tenant_tx(user.tenant).await?;
    let doc = own(k, user, &mut tx, sid).await?;
    let account = setup_account(k, user, &mut tx, &doc).await?.ok_or_else(|| Error::NotFound("payment method setup".into()))?;
    let customer = s(&doc, "customer").unwrap_or_default().to_string();
    // Back to the portal's own page, never an address the request names.
    let back = k.person_link(user.tenant, ferrum_kernel::notify::Audience::Outside, "/portal/subscriptions/").await;
    let values = json!({"values": {"account": account, "customer": customer, "return_url": back, "make_default": true}});
    let ctx = sys(user);
    let url = match crate::collection::call(k, &ctx, &mut tx, crate::collection::SET_UP, values, Some(format!("method:{customer}:{key}"))).await {
        // The create's answer may be the record as the gate shows it: the setup link is read back when it is not there.
        Ok(m) => match m.get("setup_url").filter(|u| !u.is_null()) {
            Some(u) => u.clone(),
            None => {
                let filters = json!([["id", "=", m.get("id")]]);
                let found = crate::collection::call(k, &ctx, &mut tx, crate::collection::LIST, json!({"filters": filters, "limit": 1}), None).await?;
                crate::collection::listed(&found).first().and_then(|x| x.get("setup_url").cloned()).unwrap_or(Value::Null)
            }
        },
        Err(Error::Conflict(_)) => {
            let filters = json!([["account", "=", account], ["customer", "=", customer], ["status", "=", "Pending"]]);
            let open = crate::collection::call(k, &ctx, &mut tx, crate::collection::LIST, json!({"filters": filters, "limit": 1}), None).await?;
            crate::collection::listed(&open).first().and_then(|m| m.get("setup_url").cloned()).unwrap_or(Value::Null)
        }
        Err(e) => return Err(e),
    };
    tx.commit().await?;
    Ok(json!({"setup_url": url}))
}

/// `GET portal/subscriptions`: the person's subscriptions, newest first.
async fn list(k: &Kernel, user: &Ctx) -> Result<Value> {
    let mut tx = k.db.tenant_tx(user.tenant).await?;
    let customers = mine(k, user, &mut tx).await?;
    let mut out = Vec::new();
    if !customers.is_empty() {
        let found = k
            .find_tx(
                &sys(user),
                &mut tx,
                "Subscription",
                &[Filter { field: "customer".into(), op: Op::In, value: json!(customers.iter().map(Uuid::to_string).collect::<Vec<_>>()) }],
                Some("created_at desc"),
                200,
            )
            .await?;
        for doc in found {
            // A found row carries no lines: the whole record, plans and all.
            let whole = get(k, user, &mut tx, "Subscription", id(&doc, "id").unwrap_or_default()).await?;
            out.push(shown(k, user, &mut tx, &whole).await?);
        }
    }
    tx.rollback().await?;
    Ok(json!({"subscriptions": out}))
}

/// `GET portal/subscriptions/{id}/plans`: the plans the person may choose for it: offered to customers, enabled, on its
/// interval and in its currency.
async fn plans(k: &Kernel, user: &Ctx, sid: Uuid) -> Result<Value> {
    let mut tx = k.db.tenant_tx(user.tenant).await?;
    let doc = own(k, user, &mut tx, sid).await?;
    let first = rows(&doc, "plans").first().and_then(|r| id(r, "plan"));
    let mut out = Vec::new();
    if let Some(first) = first {
        let p = get(k, user, &mut tx, "SubscriptionPlan", first).await?;
        let filters = vec![
            Filter::eq("offered_to_customers", true),
            Filter::eq("disabled", false),
            Filter::eq("billing_interval", s(&p, "billing_interval").unwrap_or_default()),
            Filter::eq("currency", s(&p, "currency").unwrap_or_default()),
        ];
        for plan in k.find_tx(&sys(user), &mut tx, "SubscriptionPlan", &filters, Some("plan_name asc"), 200).await? {
            if plan.get("interval_count") != p.get("interval_count") {
                continue;
            }
            out.push(json!({"plan": plan.get("id"), "plan_name": plan.get("plan_name"), "price": plan.get("price"), "max_qty": plan.get("max_qty")}));
        }
    }
    tx.rollback().await?;
    Ok(json!({"plans": out}))
}

/// The operation a portal action runs.
fn operation(action: &str) -> Result<&'static str> {
    Ok(match action {
        "change" | "preview" => "change_plans",
        "cancel" => "cancel_subscription",
        "keep" => "keep_subscription",
        "pause" => "pause",
        "resume" => "resume",
        "pay" => "pay_now",
        _ => return Err(Error::NotFound(format!("subscription action {action}"))),
    })
}

/// `POST portal/subscriptions/{id}/{change|preview|cancel|keep|pause|resume}`: the subscription's operation through the
/// gate, as the person with the engine's rights (`ctx.outside` kept: the customer rules apply). `preview` runs the
/// change in a savepoint, answers the invoices it would make, and keeps nothing.
async fn write(k: &Kernel, user: &Ctx, sid: Uuid, action: &str, body: Value, key: &str) -> Result<Value> {
    let op = operation(action)?;
    let params = match body {
        Value::Object(_) => body,
        _ => return Err(Error::invalid("the body is a JSON object")),
    };
    let mut tx = k.db.tenant_tx(user.tenant).await?;
    let doc = own(k, user, &mut tx, sid).await?;
    if op == "pay_now" && !own_person(k, user, &mut tx, &doc).await? {
        return Err(Error::Forbidden("the saved payment method is used by the customer's own sign-in: pay the invoice from its payment page".into()));
    }
    let mut ctx = elevated(user);
    ctx.outside = user.outside;
    let package = if op == "pay_now" { crate::collection::PACKAGE } else { "finance" };
    let inv =
        Invocation::new(format!("{package}.subscription.{op}"), json!({"id": sid.to_string(), "params": params})).key(format!("portal:{sid}:{action}:{key}"));
    if action == "preview" {
        sqlx::query("savepoint fin_portal_preview").execute(&mut *tx).await?;
        let done = k.invoke_tx(&ctx, &mut tx, &inv).await;
        let answer = match done {
            Ok(r) => {
                let mut made = Vec::new();
                for i in r.result.get("invoices").and_then(Value::as_array).cloned().unwrap_or_default() {
                    let Some(iid) = i.as_str().and_then(|v| v.parse::<Uuid>().ok()) else { continue };
                    let inv = k.get_tx(&sys(user), &mut tx, "SalesInvoice", iid, false).await?;
                    made.push(json!({"credit": inv.get("is_return"), "total": inv.get("grand_total"), "from": inv.get("fin_subscription_period_start"),
                                     "to": inv.get("fin_subscription_period_end")}));
                }
                Ok(json!({"invoices": made, "pending_from": r.result.get("pending_from")}))
            }
            Err(e) => Err(e),
        };
        sqlx::query("rollback to savepoint fin_portal_preview").execute(&mut *tx).await?;
        tx.rollback().await?;
        return answer;
    }
    let done = k.invoke_tx(&ctx, &mut tx, &inv).await?;
    let doc = k.get_tx(&sys(user), &mut tx, "Subscription", sid, false).await?;
    let out = json!({"result": done.result, "subscription": shown(k, user, &mut tx, &doc).await?});
    tx.commit().await?;
    Ok(out)
}
