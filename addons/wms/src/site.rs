//! Endpoints under `/api/app/wms/`, for scanners and the interface. Each call changes one thing in
//! one transaction, so a scanner can repeat itself after a lost answer.
//!
//! | Method & path | Who | What |
//! |---|---|---|
//! | `GET /overview?warehouse=` | any role here | what needs doing, and what needs a person |
//! | `GET /bins/{code}?warehouse=` | | what is in a bin |
//! | `GET /tasks?warehouse=&status=` | | open tasks, most urgent first |
//! | `POST /tasks/{id}/release` | Manager | `{robot?}`: saying it again repeats nothing |
//! | `POST /tasks/{id}/confirm` | Operator | a [`Confirm`]; `manual` is a manager's |
//! | `POST /tasks/{id}/cancel`, `/recover` | Manager | |
//! | `POST /inbound/{id}/scan`, `/unknown`, `/close` | Operator, Manager to close | |
//! | `POST /shipments/{id}/verify`, `/hand-over` | Operator | |
//! | `POST /counts/{id}/start`, `/enter`, `/finish`, `/approve` | Operator; Manager to approve | |
//! | `POST /returns/{id}/receive`, `/dispose` | Operator; Manager to decide | |
//! | `POST /positions/status`, `/positions/move` | Manager, Operator | a reason is required |
//! | `GET /reconcile?warehouse=`, `GET /trace?item=&lot=` | Manager | |
//! | `POST /billing` | Manager | `{customer, from, to}` |

use crate::tasks::{self, Confirm, Executor, Refused};
use crate::{billing, counts, inbound, position, reconcile, returns, shipping, slotting};
use async_trait::async_trait;
use ferrum_kernel::capability::Invocation;
use ferrum_kernel::{Ctx, Doc, DocHook, Error, HookCtx, Kernel, Result, Site, SiteRequest, SiteResponse, Tx};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use uuid::Uuid;

pub struct WmsSite;

fn body<T: DeserializeOwned>(req: &SiteRequest) -> Result<T> {
    serde_json::from_slice(&req.body).map_err(|e| Error::invalid(format!("the request body: {e}")))
}

fn uuid(seg: &str) -> Result<Uuid> {
    seg.parse().map_err(|_| Error::NotFound("record".into()))
}

fn param(req: &SiteRequest, k: &str) -> Result<String> {
    req.query.get(k).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string).ok_or_else(|| Error::field(k, "is required"))
}

const READ: &[&str] = &["Warehouse Viewer", "Warehouse Operator", "Warehouse Manager"];
const WORK: &[&str] = &["Warehouse Operator", "Warehouse Manager"];
const MANAGE: &[&str] = &["Warehouse Manager"];

fn may(ctx: &Ctx, roles: &[&str]) -> Result<()> {
    if ctx.is_admin || roles.iter().any(|r| ctx.has_role(r)) {
        return Ok(());
    }
    Err(Error::Forbidden(format!("this takes one of: {}", roles.join(", "))))
}

#[derive(Deserialize)]
struct Release {
    #[serde(default)]
    robot: Option<Uuid>,
}

#[derive(Deserialize)]
struct Reason {
    #[serde(default)]
    reason: String,
}

#[derive(Deserialize)]
struct Recover {
    found_bin: String,
    qty: Decimal,
    note: String,
}

#[derive(Deserialize)]
struct Bill {
    customer: Uuid,
    from: chrono::NaiveDate,
    to: chrono::NaiveDate,
}

async fn overview(tx: &mut Tx, tenant: Uuid, warehouse: Uuid) -> Result<Value> {
    let tasks: Vec<(Option<String>, i64)> = sqlx::query_as("select status, count(*) from e_warehouse_task where tenant_id = $1 and warehouse = $2 and status not in ('Done', 'Short', 'Cancelled') group by status").bind(tenant).bind(warehouse).fetch_all(&mut **tx).await?;
    let positions: Vec<(String, Decimal)> =
        sqlx::query_as("select status, sum(qty) from wms_position where tenant_id = $1 and warehouse_id = $2 and qty > 0 group by status")
            .bind(tenant)
            .bind(warehouse)
            .fetch_all(&mut **tx)
            .await?;
    let blocked: i64 = sqlx::query_scalar("select count(*) from e_storage_bin where tenant_id = $1 and warehouse = $2 and status = 'Blocked'")
        .bind(tenant)
        .bind(warehouse)
        .fetch_one(&mut **tx)
        .await?;
    let closed: i64 = sqlx::query_scalar("select count(*) from e_storage_zone where tenant_id = $1 and warehouse = $2 and not available")
        .bind(tenant)
        .bind(warehouse)
        .fetch_one(&mut **tx)
        .await?;
    Ok(json!({
        "tasks": tasks.into_iter().map(|(s, n)| (s.unwrap_or_default(), n)).collect::<std::collections::BTreeMap<_, _>>(),
        "stock": positions.into_iter().collect::<std::collections::BTreeMap<_, _>>(),
        "blocked_bins": blocked,
        "closed_zones": closed,
    }))
}

async fn route(k: &Kernel, ctx: &Ctx, tx: &mut Tx, req: &SiteRequest, segments: &[&str]) -> Result<Value> {
    match (req.method.as_str(), segments) {
        ("GET", ["overview"]) => {
            may(ctx, READ)?;
            overview(tx, ctx.tenant, uuid(&param(req, "warehouse")?)?).await
        }
        ("GET", ["bins", code]) => {
            may(ctx, READ)?;
            let warehouse = uuid(&param(req, "warehouse")?)?;
            let bin = slotting::bin_by_code(tx, ctx.tenant, warehouse, code).await?;
            let held = position::in_bin(tx, ctx.tenant, bin.id).await?;
            Ok(json!({"bin": bin.bin_code, "id": bin.id, "status": bin.status, "frozen": bin.frozen_by.is_some(), "positions": held}))
        }
        ("GET", ["tasks"]) => {
            may(ctx, READ)?;
            let warehouse = uuid(&param(req, "warehouse")?)?;
            let status = param(req, "status").ok();
            let rows: Vec<Value> = sqlx::query_scalar(
                "select jsonb_build_object('id', t.id, 'summary', t.summary, 'kind', t.kind, 'status', t.status, 'custody', t.custody, 'qty', t.qty, 'reason', t.reason, 'item', i.item_code, \
                   'lot', t.lot, 'from_bin', f.bin_code, 'to_bin', d.bin_code, 'robot', t.robot) \
                 from e_warehouse_task t join e_item i on i.tenant_id = t.tenant_id and i.id = t.item \
                 left join e_storage_bin f on f.tenant_id = t.tenant_id and f.id = t.from_bin left join e_storage_bin d on d.tenant_id = t.tenant_id and d.id = t.to_bin \
                 where t.tenant_id = $1 and t.warehouse = $2 and (($3::text is null and t.status not in ('Done', 'Short', 'Cancelled')) or t.status = $3) \
                 order by t.priority desc, f.pick_sequence, t.id limit 500",
            )
            .bind(ctx.tenant)
            .bind(warehouse)
            .bind(status)
            .fetch_all(&mut **tx)
            .await?;
            Ok(json!({"tasks": rows}))
        }
        // Every change is an operation of the gate, the same an agent or another program runs (`Ops` below).
        ("POST", ["tasks", id, "release"]) => op(k, ctx, req, "warehouse_task.release", Some(id)).await,
        ("POST", ["tasks", id, "confirm"]) => op(k, ctx, req, "warehouse_task.confirm", Some(id)).await,
        ("POST", ["tasks", id, "cancel"]) => op(k, ctx, req, "warehouse_task.cancel_task", Some(id)).await,
        ("POST", ["tasks", id, "recover"]) => op(k, ctx, req, "warehouse_task.recover", Some(id)).await,
        ("POST", ["inbound", id, "scan"]) => op(k, ctx, req, "inbound_shipment.scan", Some(id)).await,
        ("POST", ["inbound", id, "unknown"]) => op(k, ctx, req, "inbound_shipment.note_unknown", Some(id)).await,
        ("POST", ["inbound", id, "close"]) => op(k, ctx, req, "inbound_shipment.close_receipt", Some(id)).await,
        ("POST", ["inbound", id, "settle"]) => op(k, ctx, req, "inbound_shipment.settle", Some(id)).await,
        ("POST", ["shipments", id, "verify"]) => op(k, ctx, req, "shipment.verify", Some(id)).await,
        ("POST", ["shipments", id, "hand-over"]) => op(k, ctx, req, "shipment.hand_over", Some(id)).await,
        ("POST", ["counts", id, "start"]) => op(k, ctx, req, "cycle_count.start_count", Some(id)).await,
        ("POST", ["counts", id, "enter"]) => op(k, ctx, req, "cycle_count.enter_count", Some(id)).await,
        ("POST", ["counts", id, "finish"]) => op(k, ctx, req, "cycle_count.finish_count", Some(id)).await,
        ("POST", ["counts", id, "approve"]) => op(k, ctx, req, "cycle_count.approve_count", Some(id)).await,
        ("POST", ["returns", id, "receive"]) => op(k, ctx, req, "return_authorization.receive", Some(id)).await,
        ("POST", ["returns", id, "dispose"]) => op(k, ctx, req, "return_authorization.dispose", Some(id)).await,
        ("POST", ["positions", "status"]) => op(k, ctx, req, "storage_bin.change_stock_status", None).await,
        ("POST", ["positions", "move"]) => op(k, ctx, req, "storage_bin.move_stock", None).await,
        ("GET", ["reconcile"]) => {
            may(ctx, MANAGE)?;
            reconcile::differences(tx, ctx.tenant, uuid(&param(req, "warehouse")?)?).await
        }
        ("GET", ["trace"]) => {
            may(ctx, READ)?;
            Ok(json!({"moves": reconcile::trace(tx, ctx.tenant, uuid(&param(req, "item")?)?, &param(req, "lot")?).await?}))
        }
        ("POST", ["billing"]) => op(k, ctx, req, "storage_contract.bill", None).await,
        _ => Err(Error::NotFound("route".into())),
    }
}

#[async_trait]
impl Site for WmsSite {
    async fn handle(&self, k: &Kernel, req: SiteRequest) -> Result<SiteResponse> {
        let Some(ctx) = req.user.clone() else { return Err(Error::Unauthorized("sign in required".into())) };
        let path = req.path.trim_matches('/').to_string();
        let segments: Vec<&str> = path.split('/').collect();
        let mut tx = k.db.tenant_tx(ctx.tenant).await?;
        let answer = route(k, &ctx, &mut tx, &req, &segments).await?;
        tx.commit().await?;
        Ok(SiteResponse::json(200, &answer))
    }
}

/// Runs `wms.{capability}` through the gate as the caller, the request's body its parameters (and the record `id`, when
/// the path names one), under the request's `Idempotency-Key`, or a key made for the request when it sends none. A refusal the operation recorded
/// (`refused`: a wrong scan, kept on the task) is given as one, after it committed.
async fn op(k: &Kernel, ctx: &Ctx, req: &SiteRequest, capability: &str, id: Option<&str>) -> Result<Value> {
    // An empty body or `null` is no parameters (the gate takes an object).
    let params: Value = match if req.body.iter().all(u8::is_ascii_whitespace) { Value::Null } else { body(req)? } {
        Value::Null => json!({}),
        p => p,
    };
    let mut input = json!({"params": params});
    if let Some(id) = id {
        input["id"] = json!(uuid(id)?);
    }
    let inv = Invocation::new(format!("wms.{capability}"), input).key(ferrum_app_erp::offered::request_key(req)?);
    let result = k.invoke(ctx, inv).await?.result;
    match result.get("refused").and_then(Value::as_str) {
        Some(no) => Err(Error::invalid(no)),
        None => Ok(result),
    }
}

/// An operation's parameters as `T`; a parameter the gate gives as null (declared, not sent) counts as not given.
fn given<T: DeserializeOwned>(params: &Value) -> Result<T> {
    let mut p = if params.is_null() { json!({}) } else { params.clone() };
    if let Some(m) = p.as_object_mut() {
        m.retain(|_, v| !v.is_null());
    }
    serde_json::from_value(p).map_err(|e| Error::invalid(format!("the parameters: {e}")))
}

/// The warehouse's operations (each a contracted action of its entity; `wms.<entity>.<action>`), with the roles each
/// route asked for. A refusal that must stay recorded (a wrong scan) is answered in `refused`, not as an error, so the
/// gate commits what it recorded.
pub struct Ops;

#[async_trait]
impl DocHook for Ops {
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        let (k, ctx) = (hc.kernel, hc.ctx);
        let id = ferrum_domain::util::id(doc, "id").ok_or_else(|| Error::internal("a record without its id"))?;
        let tx = &mut *hc.tx;
        let out = match (hc.entity.def.name.as_str(), name) {
            ("WarehouseTask", "release") => {
                may(ctx, MANAGE)?;
                let r: Release = given(params)?;
                let done = tasks::release(k, ctx, tx, id, r.robot.map_or(Executor::Person, Executor::Robot)).await?;
                json!({"released": true, "command": done.command, "repeated": done.repeated})
            }
            ("WarehouseTask", "confirm") => {
                may(ctx, WORK)?;
                let c: Confirm = given(params)?;
                match tasks::confirm(k, ctx, tx, id, &c).await? {
                    Some(Refused(no)) => json!({"done": false, "refused": no}),
                    None => json!({"done": true}),
                }
            }
            ("WarehouseTask", "cancel_task") => {
                may(ctx, MANAGE)?;
                let Reason { reason } = given(params)?;
                json!({"status": tasks::cancel(k, ctx, tx, id, &reason).await?})
            }
            ("WarehouseTask", "recover") => {
                may(ctx, MANAGE)?;
                let r: Recover = given(params)?;
                tasks::recover(k, ctx, tx, id, &r.found_bin, r.qty, &r.note).await?;
                json!({"recovered": true})
            }
            ("InboundShipment", "scan") => {
                may(ctx, WORK)?;
                inbound::scan(k, ctx, tx, id, &given(params)?).await?
            }
            ("InboundShipment", "note_unknown") => {
                may(ctx, WORK)?;
                inbound::unknown(k, ctx, tx, id, &given(params)?).await?;
                json!({"noted": true})
            }
            ("InboundShipment", "close_receipt") => {
                may(ctx, MANAGE)?;
                inbound::close(k, ctx, tx, id).await?
            }
            ("InboundShipment", "settle") => {
                may(ctx, MANAGE)?;
                inbound::settle(k, ctx, tx, id, params["note"].as_str().unwrap_or_default()).await?;
                json!({"settled": true})
            }
            ("Shipment", "verify") => {
                may(ctx, WORK)?;
                match shipping::verify(k, ctx, tx, id, &given(params)?).await? {
                    Ok(said) => said,
                    Err(Refused(no)) => json!({"refused": no}),
                }
            }
            ("Shipment", "hand_over") => {
                may(ctx, WORK)?;
                shipping::hand_over(k, ctx, tx, id, &given(params)?).await?
            }
            ("CycleCount", "start_count") => {
                may(ctx, WORK)?;
                counts::start(k, ctx, tx, id).await?
            }
            ("CycleCount", "enter_count") => {
                may(ctx, WORK)?;
                counts::enter(k, ctx, tx, id, &given(params)?).await?
            }
            ("CycleCount", "finish_count") => {
                may(ctx, WORK)?;
                counts::finish(k, ctx, tx, id).await?
            }
            ("CycleCount", "approve_count") => {
                may(ctx, MANAGE)?;
                counts::approve(k, ctx, tx, id).await?
            }
            ("ReturnAuthorization", "receive") => {
                may(ctx, WORK)?;
                returns::receive(k, ctx, tx, id).await?
            }
            ("ReturnAuthorization", "dispose") => {
                may(ctx, MANAGE)?;
                returns::dispose(k, ctx, tx, id, &given(params)?).await?
            }
            _ => return Ok(None),
        };
        Ok(Some(out))
    }

    async fn collection(&self, hc: &mut HookCtx<'_>, name: &str, params: &Value) -> Result<Option<Value>> {
        let (k, ctx) = (hc.kernel, hc.ctx);
        let tx = &mut *hc.tx;
        let out = match (hc.entity.def.name.as_str(), name) {
            ("StorageBin", "change_stock_status") => {
                may(ctx, MANAGE)?;
                returns::change_status(tx, ctx, &given(params)?).await?;
                json!({"changed": true})
            }
            ("StorageBin", "move_stock") => {
                may(ctx, WORK)?;
                returns::manual_move(tx, ctx, &given(params)?).await?;
                json!({"moved": true})
            }
            ("StorageContract", "bill") => {
                may(ctx, MANAGE)?;
                let b: Bill = given(params)?;
                billing::bill(k, ctx, tx, b.customer, b.from, b.to).await?
            }
            _ => return Ok(None),
        };
        Ok(Some(out))
    }
}
