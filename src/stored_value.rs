//! Stored value: gift cards, store credit and prepaid packages, built once beside the ledger so the
//! till, the web shop and Bookings use the same thing.
//!
//! A kind (`StoredValueKind`) says what its accounts hold (money, or units such as ten sessions),
//! the liability they sit in and every rule a business varies: top-up, transfer, cash-out, use in
//! part, expiry and what happens to unused value, limits, tax when sold or when redeemed, and who
//! may issue by hand. An account (`StoredValueAccount`) is one card or credit. Every change to it
//! is an entry in `stored_value_entry`, append-only, tied to the document that caused it and to
//! its journal entry; an account's `balance` (money or units) and `value` (what the books owe, in
//! the company's currency) are always the sums of its entries, which [`check`] proves along with
//! the liability account against the accounts' values.
//!
//! Codes at rest: an account keeps sha-256 of its code salted with the workspace's id, and its last
//! four characters; a PIN is kept as sha-256 of the code's hash and the PIN. A code is shown once,
//! to whoever issues it. Guessing is limited: five wrong PINs on one account in fifteen minutes, or
//! twenty unknown codes or wrong PINs by one person, and further tries are refused for that time.
//!
//! Codes and PINs in flight: the platform writes an action's parameters to the audit log and a
//! capability's result to its receipt, so no logged action takes a code or PIN and no receipt holds
//! a code. A code (and PIN) is given to [`prove`] (the kind's `prove`, read only and not logged),
//! which keeps only its hashes in `stored_value_proof` and answers a proof: random, for one operation
//! on one kind, used once, gone after [`PROOF_MINUTES`]. Issue, redeem, refund and transfer take the
//! proof; a code made for a new card is answered by `prove` and never by the operation. A code typed
//! on a sales invoice's line or a payment for a new card waits for the submission in
//! `stored_value_typed`: the record keeps a random handle and the last four characters, nothing a
//! reader could use. Another app that takes a new card's code for a line or a refund it hands ERP
//! later (a register) has it kept the same way by [`typed`] and passes the handle on.
//!
//! Concurrency: every change locks the account's row first and reads its balance under the lock, so
//! of two tills taking from one card at once the second waits, then sees what the first left; the
//! database also refuses any entry that would take an account below nothing.

use crate::ledger::{self, Entry, Line};
use crate::util::{Company, b, company, d, get, id, money, round, rows, s, sys};
use chrono::NaiveDate;
use ferrum_kernel::{Ctx, Doc, DocHook, Error, HookCtx, Kernel, Result, Tx};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const ACCOUNT: &str = "StoredValueAccount";
/// Where an operation's own journal entry says it comes from (its `op_id` is the source id).
pub const SOURCE: &str = "StoredValueEntry";
/// How long wrong guesses count, and how many are let through in that time.
const GUESS_WINDOW_MINUTES: i32 = 15;
const WRONG_PINS: i64 = 5;
const WRONG_GUESSES: i64 = 20;

/// What happens to value left when an account expires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnExpiry {
    StaysOwed,
    IncomeAtExpiry,
    IncomeOverTime,
}

/// A kind as the engine reads it.
#[derive(Debug, Clone)]
pub struct Kind {
    pub id: Uuid,
    pub name: String,
    pub company: Uuid,
    pub units: bool,
    pub unit_name: Option<String>,
    pub items: Vec<Uuid>,
    pub bearer: bool,
    pub liability: Uuid,
    pub income: Option<Uuid>,
    pub adjustment: Option<Uuid>,
    pub tax_at_redemption: bool,
    pub top_up: bool,
    pub transfer: bool,
    pub cash_out: bool,
    pub partial: bool,
    pub refund_back: bool,
    pub requires_pin: bool,
    pub issue_role: String,
    pub min_load: Option<Decimal>,
    pub max_load: Option<Decimal>,
    pub max_balance: Option<Decimal>,
    /// (from last use rather than from issue, days)
    pub expiry: Option<(bool, i64)>,
    pub warn_days: Option<i64>,
    pub on_expiry: OnExpiry,
    /// The expected unused share, 0 to 0.99.
    pub breakage: Decimal,
    pub disabled: bool,
    /// How long value held for an order stays held.
    pub hold_hours: i64,
}

fn opt(doc: &Doc, f: &str) -> Option<Decimal> {
    doc.get(f).filter(|v| !v.is_null()).map(|_| d(doc, f))
}

fn int(doc: &Doc, f: &str) -> Option<i64> {
    doc.get(f).and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
}

pub async fn kind(k: &Kernel, ctx: &Ctx, tx: &mut Tx, kind: Uuid) -> Result<Kind> {
    let doc = get(k, ctx, tx, "StoredValueKind", kind).await?;
    let days = int(&doc, "expiry_days").filter(|n| *n > 0);
    Ok(Kind {
        id: kind,
        name: s(&doc, "kind_name").unwrap_or("Stored value").to_string(),
        company: id(&doc, "company").ok_or_else(|| Error::invalid("the stored value kind has no company"))?,
        units: s(&doc, "holds") == Some("Units"),
        unit_name: s(&doc, "unit_name").map(str::to_string),
        items: rows(&doc, "items").iter().filter_map(|r| id(r, "item")).collect(),
        bearer: s(&doc, "held_by") != Some("Customer"),
        liability: id(&doc, "liability_account").ok_or_else(|| Error::invalid("the stored value kind has no liability account"))?,
        income: id(&doc, "income_account"),
        adjustment: id(&doc, "adjustment_account"),
        tax_at_redemption: s(&doc, "tax_charged") == Some("When Redeemed"),
        top_up: b(&doc, "can_top_up"),
        transfer: b(&doc, "can_transfer"),
        cash_out: b(&doc, "can_cash_out"),
        partial: b(&doc, "partial_use"),
        refund_back: b(&doc, "refund_to_account"),
        requires_pin: b(&doc, "requires_pin"),
        issue_role: s(&doc, "issue_role").filter(|r| !r.trim().is_empty()).unwrap_or("Accounts Manager").to_string(),
        min_load: opt(&doc, "min_load").filter(|v| *v > Decimal::ZERO),
        max_load: opt(&doc, "max_load").filter(|v| *v > Decimal::ZERO),
        max_balance: opt(&doc, "max_balance").filter(|v| *v > Decimal::ZERO),
        expiry: match (s(&doc, "expiry"), days) {
            (Some("From Issue"), Some(n)) => Some((false, n)),
            (Some("From Last Use"), Some(n)) => Some((true, n)),
            _ => None,
        },
        warn_days: int(&doc, "warn_days").filter(|n| *n > 0),
        on_expiry: match s(&doc, "on_expiry") {
            Some("Income at Expiry") => OnExpiry::IncomeAtExpiry,
            Some("Income Over Time") => OnExpiry::IncomeOverTime,
            _ => OnExpiry::StaysOwed,
        },
        breakage: (d(&doc, "breakage_percent") / Decimal::ONE_HUNDRED).clamp(Decimal::ZERO, Decimal::new(99, 2)),
        disabled: b(&doc, "disabled"),
        hold_hours: int(&doc, "hold_hours").filter(|n| *n > 0).unwrap_or(72),
    })
}

impl Kind {
    fn income(&self) -> Result<Uuid> {
        self.income.ok_or_else(|| Error::invalid(format!("set the Income Account of {}", self.name)))
    }
    fn adjustment(&self) -> Result<Uuid> {
        self.adjustment.ok_or_else(|| Error::invalid(format!("set the Adjustment Account of {}: value given by hand is booked against it", self.name)))
    }
    /// What a load (issue or top-up) of `amount` onto a balance of `balance` must respect.
    fn check_load(&self, balance: Decimal, amount: Decimal) -> Result<()> {
        if amount <= Decimal::ZERO {
            return Err(Error::invalid(format!("{}: what is loaded must be more than nothing", self.name)));
        }
        if let Some(min) = self.min_load.filter(|m| amount < *m) {
            return Err(Error::invalid(format!("{}: at least {} is loaded at once", self.name, min.normalize())));
        }
        if let Some(max) = self.max_load.filter(|m| amount > *m) {
            return Err(Error::invalid(format!("{}: at most {} is loaded at once", self.name, max.normalize())));
        }
        if let Some(max) = self.max_balance.filter(|m| balance + amount > *m) {
            return Err(Error::invalid(format!("{}: an account holds at most {} ({} is on it)", self.name, max.normalize(), balance.normalize())));
        }
        Ok(())
    }
    fn may_issue(&self, ctx: &Ctx) -> Result<()> {
        if ctx.is_admin || ctx.is_system || ctx.has_role(&self.issue_role) {
            Ok(())
        } else {
            Err(Error::Forbidden(format!("issuing or adjusting {} by hand is for {}", self.name, self.issue_role)))
        }
    }
}

// ───────────────────────────── codes ─────────────────────────────

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A new code: 80 random bits from the operating system's generator, as sixteen characters in four
/// groups (`7KQ2-M9XD-4TRB-H0WE`). Unguessable: a guess is right once in 2^80.
pub fn new_code() -> String {
    let (a, b) = (Uuid::new_v4().into_bytes(), Uuid::new_v4().into_bytes());
    // Bytes 0-5 of a version 4 id are random throughout; ten of them make the 80 bits.
    let mut bits: u128 = 0;
    for byte in a[..5].iter().chain(&b[..5]) {
        bits = bits << 8 | *byte as u128;
    }
    let chars: Vec<u8> = (0..16).map(|i| ALPHABET[((bits >> (5 * (15 - i))) & 31) as usize]).collect();
    chars.chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("-")
}

/// A code as typed or scanned, without spaces or dashes, in capitals.
fn normalized(code: &str) -> String {
    code.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}

/// What an account keeps of its code and PIN.
#[derive(Debug, Clone)]
pub struct Secret {
    pub hash: String,
    pub hint: String,
    pub pin_hash: Option<String>,
}

fn sha(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

/// A code's hash, salted with the workspace so the same card number elsewhere matches nothing here.
pub fn secret(tenant: Uuid, code: &str, pin: Option<&str>) -> Result<Secret> {
    let code = normalized(code);
    if code.len() < 8 {
        return Err(Error::invalid("a stored value code has at least eight letters or digits"));
    }
    let hash = sha(&format!("ferrum.stored_value:{tenant}:{code}"));
    let pin_hash = pin.map(str::trim).filter(|p| !p.is_empty()).map(|p| sha(&format!("{hash}:{p}")));
    Ok(Secret { hint: code[code.len() - 4..].to_string(), hash, pin_hash })
}

/// How a code is shown once it is kept: its last four characters.
pub fn masked(hint: &str) -> String {
    format!("••••{hint}")
}

// ───────────────────────────── accounts and entries ─────────────────────────────

/// An account as locked for a change.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Account {
    pub id: Uuid,
    pub kind: Uuid,
    pub company: Uuid,
    pub holder: Option<Uuid>,
    pub code_hint: Option<String>,
    pub code_hash: Option<String>,
    pub pin_hash: Option<String>,
    pub balance: Option<Decimal>,
    pub value: Option<Decimal>,
    pub state: Option<String>,
    pub expires_on: Option<NaiveDate>,
}

impl Account {
    pub fn balance(&self) -> Decimal {
        self.balance.unwrap_or_default()
    }
    fn value(&self) -> Decimal {
        self.value.unwrap_or_default()
    }
    fn state(&self) -> &str {
        self.state.as_deref().unwrap_or("Active")
    }
    fn label(&self, kind: &Kind) -> String {
        format!("{} {}", kind.name, masked(self.code_hint.as_deref().unwrap_or("")))
    }
    /// Refuses a use (taking value off, or loading it) unless it is active and in date.
    fn usable(&self, kind: &Kind, on: NaiveDate) -> Result<()> {
        match self.state() {
            "Blocked" => return Err(Error::invalid(format!("{} is blocked", self.label(kind)))),
            "Expired" => return Err(Error::invalid(format!("{} has expired", self.label(kind)))),
            _ => {}
        }
        if self.expires_on.is_some_and(|e| e < on) {
            return Err(Error::invalid(format!("{} expired on {}", self.label(kind), self.expires_on.unwrap_or(on))));
        }
        Ok(())
    }
    /// What someone taking more than it holds is told.
    fn short(&self, kind: &Kind, amount: Decimal) -> Error {
        Error::invalid(format!(
            "{} holds {}{}: {} cannot be taken from it",
            self.label(kind),
            self.balance().normalize(),
            kind.unit_name.as_deref().filter(|_| kind.units).map(|u| format!(" {u}")).unwrap_or_default(),
            amount.normalize()
        ))
    }
    /// The value that leaves with `amount` of the balance: all of it with the whole balance, else
    /// its share, so units are valued at what was paid for them.
    fn release(&self, amount: Decimal, precision: u32) -> Decimal {
        if amount >= self.balance() { self.value() } else { round(self.value() * amount / self.balance(), precision) }
    }
}

fn table(ctx: &Ctx, entity: &str) -> Result<String> {
    Ok(ferrum_kernel::ddl::q(&ctx.schema.entity(entity).ok_or_else(|| Error::NotFound(entity.into()))?.table))
}

const COLUMNS: &str = "id, kind, company, holder, code_hint, code_hash, pin_hash, balance, value, state, expires_on";

/// Locks an account for a change: whoever changes it next waits until this transaction ends.
pub async fn lock(ctx: &Ctx, tx: &mut Tx, account: Uuid) -> Result<Account> {
    let sql = format!("select {COLUMNS} from {} where tenant_id = $1 and id = $2 for update", table(ctx, ACCOUNT)?);
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(ctx.tenant)
        .bind(account)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Error::NotFound("stored value account".into()))
}

/// A change to one account.
#[derive(Debug, Clone, Default)]
pub(crate) struct Move {
    pub entry_type: &'static str,
    /// Balance change: money, or units.
    pub amount: Decimal,
    /// Liability change in company currency: positive is owed more.
    pub value: Decimal,
    pub on: Option<NaiveDate>,
    pub source: Option<(String, Uuid)>,
    pub line: Option<String>,
    pub against: Option<Uuid>,
    pub journal: Option<Uuid>,
    pub reversal_of: Option<Uuid>,
    pub remarks: Option<String>,
}

/// Appends one entry to a locked account and brings the account up to it: balance, value, last use,
/// expiry and state. Refuses to take it below nothing, telling what it holds.
pub(crate) async fn record(k: &Kernel, ctx: &Ctx, tx: &mut Tx, acc: &mut Account, kind: &Kind, op: Uuid, m: Move) -> Result<Uuid> {
    let on = m.on.unwrap_or_else(|| ctx.today());
    let balance = acc.balance() + m.amount;
    if balance < Decimal::ZERO {
        return Err(acc.short(kind, -m.amount));
    }
    if m.amount < Decimal::ZERO && matches!(m.entry_type, "redeem" | "transfer") {
        // What is held for orders is not anyone else's to take.
        let held = held_on(ctx, tx, acc.id).await?;
        if balance < held {
            return Err(Error::invalid(format!(
                "{} holds {}, of which {} is held for orders: {} cannot be taken from it",
                acc.label(kind),
                acc.balance().normalize(),
                held.normalize(),
                (-m.amount).normalize()
            )));
        }
    }
    let value = acc.value() + m.value;
    let entry = Uuid::now_v7();
    sqlx::query(
        "insert into stored_value_entry (tenant_id, id, op_id, account_id, entry_type, amount, value, posting_date, source_entity, source_id, source_line, \
         against_id, journal_entry_id, reversal_of, remarks, created_by) \
         values ($1, $2, $3, $4, $5, $6::numeric, $7::numeric, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
    )
    .bind(ctx.tenant)
    .bind(entry)
    .bind(op)
    .bind(acc.id)
    .bind(m.entry_type)
    .bind(m.amount.to_string())
    .bind(m.value.to_string())
    .bind(on)
    .bind(m.source.as_ref().map(|s| s.0.clone()))
    .bind(m.source.as_ref().map(|s| s.1))
    .bind(m.line)
    .bind(m.against)
    .bind(m.journal)
    .bind(m.reversal_of)
    .bind(m.remarks)
    .bind((!ctx.user.is_nil()).then_some(ctx.user))
    .execute(&mut **tx)
    .await?;
    let mut v = Doc::new();
    v.insert("balance".into(), money(balance));
    v.insert("value".into(), money(value));
    let used = matches!(m.entry_type, "issue" | "top_up" | "redeem" | "refund" | "transfer");
    if used {
        v.insert("last_used_on".into(), json!(on));
        // From last use, every use moves the expiry; from issue, only the first.
        if let Some((from_use, days)) = kind.expiry
            && (from_use || acc.expires_on.is_none())
        {
            let expires = on + chrono::Duration::days(days);
            if acc.expires_on != Some(expires) {
                v.insert("expires_on".into(), json!(expires));
                v.insert("warned_on".into(), Value::Null);
                acc.expires_on = Some(expires);
            }
        }
    }
    let state = match (m.entry_type, acc.state()) {
        ("expire", _) => "Expired",
        (_, "Active") if balance.is_zero() => "Used Up",
        (_, "Used Up") if balance > Decimal::ZERO => "Active",
        (_, st) => st,
    }
    .to_string();
    v.insert("state".into(), json!(state));
    k.set_values_tx(&sys(ctx), tx, ACCOUNT, acc.id, v).await?;
    acc.balance = Some(balance);
    acc.value = Some(value);
    acc.state = Some(state);
    Ok(entry)
}

/// Opens an account of a kind, with nothing on it yet. Without a secret it gets a new code, which is
/// returned (the only time anyone sees it).
pub(crate) async fn open(
    k: &Kernel,
    ctx: &Ctx,
    tx: &mut Tx,
    kind: &Kind,
    holder: Option<Uuid>,
    secret: Option<Secret>,
    made: bool,
    on: NaiveDate,
) -> Result<(Account, Option<String>)> {
    if kind.disabled {
        return Err(Error::invalid(format!("{} is disabled: nothing more is issued", kind.name)));
    }
    let (secret, code) = match secret {
        Some(s) => (s, None),
        None => {
            let code = new_code();
            (crate::stored_value::secret(ctx.tenant, &code, None)?, Some(code))
        }
    };
    if kind.requires_pin && secret.pin_hash.is_none() && code.is_none() && !made {
        return Err(Error::invalid(format!("{} is used with a PIN: give one with its code", kind.name)));
    }
    let taken: Option<Uuid> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("select id from {} where tenant_id = $1 and code_hash = $2", table(ctx, ACCOUNT)?)))
            .bind(ctx.tenant)
            .bind(&secret.hash)
            .fetch_optional(&mut **tx)
            .await?;
    if taken.is_some() {
        return Err(Error::invalid(format!("the code {} is already a stored value account's", masked(&secret.hint))));
    }
    let doc = k
        .insert_tx(
            &sys(ctx),
            tx,
            ACCOUNT,
            serde_json::from_value(json!({
                "kind": kind.id, "company": kind.company, "holder": holder,
                "code_hint": secret.hint, "code_hash": secret.hash, "pin_hash": secret.pin_hash,
                "balance": "0", "value": "0", "issued_on": on, "state": "Active",
            }))
            .map_err(Error::internal)?,
        )
        .await?;
    let acc = lock(ctx, tx, id(&doc, "id").ok_or_else(|| Error::internal("no id"))?).await?;
    Ok((acc, code))
}

/// The account a code (and PIN) name, of `kind` when given; every miss counts against the person
/// and, for a wrong PIN, against the account.
pub async fn find(k: &Kernel, ctx: &Ctx, tx: &mut Tx, kind: Option<Uuid>, code: &str, pin: Option<&str>) -> Result<Uuid> {
    found(k, ctx, tx, kind, &secret(ctx.tenant, code, pin)?).await
}

async fn found(k: &Kernel, ctx: &Ctx, tx: &mut Tx, kind: Option<Uuid>, sec: &Secret) -> Result<Uuid> {
    match lookup(k, ctx, tx, kind, sec, true).await? {
        Some(acc) => Ok(acc),
        None => {
            missed(k, ctx, None).await?;
            Err(Error::invalid("no stored value account of this kind has this code"))
        }
    }
}

/// The account a kept code names, with the guessing limits and its PIN checked; `None` when no
/// account (of `kind`) has it, which the caller counts as a miss or not.
async fn lookup(k: &Kernel, ctx: &Ctx, tx: &mut Tx, kind: Option<Uuid>, sec: &Secret, check_pin: bool) -> Result<Option<Uuid>> {
    let guesses: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "select count(*) from stored_value_attempt where tenant_id = $1 and user_id is not distinct from $2 and at > now() - interval '{GUESS_WINDOW_MINUTES} minutes'"
    )))
    .bind(ctx.tenant)
    .bind((!ctx.user.is_nil()).then_some(ctx.user))
    .fetch_one(&mut **tx)
    .await?;
    if guesses >= WRONG_GUESSES {
        return Err(Error::TooManyRequests(format!("too many codes or PINs that did not match: try again in {GUESS_WINDOW_MINUTES} minutes")));
    }
    let found: Option<(Uuid, Uuid, Option<String>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!("select id, kind, pin_hash from {} where tenant_id = $1 and code_hash = $2", table(ctx, ACCOUNT)?)))
            .bind(ctx.tenant)
            .bind(&sec.hash)
            .fetch_optional(&mut **tx)
            .await?;
    let Some((acc, _, pin_hash)) = found.filter(|(_, kd, _)| kind.is_none_or(|want| want == *kd)) else { return Ok(None) };
    if let Some(want) = pin_hash.filter(|_| check_pin) {
        let wrong: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "select count(*) from stored_value_attempt where tenant_id = $1 and account_id = $2 and at > now() - interval '{GUESS_WINDOW_MINUTES} minutes'"
        )))
        .bind(ctx.tenant)
        .bind(acc)
        .fetch_one(&mut **tx)
        .await?;
        if wrong >= WRONG_PINS {
            return Err(Error::TooManyRequests(format!("too many wrong PINs for this card: try again in {GUESS_WINDOW_MINUTES} minutes")));
        }
        if sec.pin_hash.as_deref() != Some(want.as_str()) {
            missed(k, ctx, Some(acc)).await?;
            return Err(Error::invalid(if sec.pin_hash.is_none() { "this card needs its PIN" } else { "the PIN is wrong" }));
        }
    }
    Ok(Some(acc))
}

/// A miss, kept whatever becomes of the caller's transaction (which a refusal rolls back).
async fn missed(k: &Kernel, ctx: &Ctx, account: Option<Uuid>) -> Result<()> {
    let mut tx = k.db.tenant_tx(ctx.tenant).await?;
    sqlx::query("insert into stored_value_attempt (tenant_id, account_id, user_id) values ($1, $2, $3)")
        .bind(ctx.tenant)
        .bind(account)
        .bind((!ctx.user.is_nil()).then_some(ctx.user))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Posts an operation's own journal entry, its source the operation.
async fn post(ctx: &Ctx, tx: &mut Tx, co: &Company, on: NaiveDate, op: Uuid, memo: &str, lines: Vec<Line>) -> Result<Option<Uuid>> {
    let mut e = Entry::new(co.id, on, SOURCE, op, None);
    e.memo = Some(memo.to_string());
    e.lines = lines;
    ledger::post(tx, ctx, e, co.precision).await
}

// ───────────────────────────── proofs ─────────────────────────────

/// How long a proof lasts.
pub const PROOF_MINUTES: i32 = 5;

/// What a proof may be used for: a kind's operations, `transfer_to` for a transfer's other card, and
/// an account's `new_code`.
pub const PROVEN: [&str; 7] = ["issue", "redeem", "refund", "transfer", "transfer_to", "new_code", "hold"];

/// Proves `code` (a new one is made when empty) and `pin` for one `operation` on `kind`: keeps their
/// hashes and answers (proof, the code when made). Nothing is checked against an account here; the
/// operation does that when it uses the proof. Under the same effect `key`, the same code gets the
/// same proof, so a retry repeats its receipt; a made code is not shown again.
pub async fn prove(
    ctx: &Ctx,
    tx: &mut Tx,
    kind: Uuid,
    operation: &str,
    key: Option<&str>,
    code: Option<&str>,
    pin: Option<&str>,
) -> Result<(String, Option<String>)> {
    if !PROVEN.contains(&operation) {
        return Err(Error::field("operation", format!("is one of {}", PROVEN.join(", "))));
    }
    let made = code.is_none().then(new_code);
    let sec = secret(ctx.tenant, code.or(made.as_deref()).unwrap_or_default(), pin)?;
    if let Some(key) = key {
        let kept: Option<(String, String, Option<String>, bool, bool)> = sqlx::query_as(
            "select proof, code_hash, pin_hash, made, used_at is not null from stored_value_proof \
             where tenant_id = $1 and kind_id = $2 and operation = $3 and effect_key = $4",
        )
        .bind(ctx.tenant)
        .bind(kind)
        .bind(operation)
        .bind(key)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some((proof, hash, pin_hash, was_made, used)) = kept {
            if (made.is_none() && !was_made && hash == sec.hash && pin_hash == sec.pin_hash) || (made.is_some() && was_made && used) {
                return Ok((proof, None));
            }
            sqlx::query("delete from stored_value_proof where tenant_id = $1 and kind_id = $2 and operation = $3 and effect_key = $4")
                .bind(ctx.tenant)
                .bind(kind)
                .bind(operation)
                .bind(key)
                .execute(&mut **tx)
                .await?;
        }
    }
    let proof = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "insert into stored_value_proof (tenant_id, proof, kind_id, operation, effect_key, code_hash, code_hint, pin_hash, made, expires_at) \
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, now() + interval '{PROOF_MINUTES} minutes')"
    )))
    .bind(ctx.tenant)
    .bind(&proof)
    .bind(kind)
    .bind(operation)
    .bind(key)
    .bind(&sec.hash)
    .bind(&sec.hint)
    .bind(&sec.pin_hash)
    .bind(made.is_some())
    .execute(&mut **tx)
    .await?;
    Ok((proof, made))
}

/// Uses a proof for `operation` on `kind`, once: (its code's secret, whether the code was made).
async fn take(ctx: &Ctx, tx: &mut Tx, kind: Uuid, operation: &str, field: &str, proof: &str) -> Result<(Secret, bool)> {
    let row: Option<(String, String, Option<String>, bool)> = sqlx::query_as(
        "update stored_value_proof set used_at = now() where tenant_id = $1 and proof = $2 and kind_id = $3 and operation = $4 \
         and used_at is null and expires_at > now() returning code_hash, code_hint, pin_hash, made",
    )
    .bind(ctx.tenant)
    .bind(proof)
    .bind(kind)
    .bind(operation)
    .fetch_optional(&mut **tx)
    .await?;
    let (hash, hint, pin_hash, made) =
        row.ok_or_else(|| Error::field(field, format!("this proof is unknown, used, expired or not for {operation}: prove the code again")))?;
    Ok((Secret { hash, hint, pin_hash }, made))
}

/// A proof named by parameter `name`, taken.
async fn taken(ctx: &Ctx, tx: &mut Tx, kind: Uuid, operation: &str, params: &Value, name: &str) -> Result<Option<(Secret, bool)>> {
    match param(params, name) {
        Some(p) => Ok(Some(take(ctx, tx, kind, operation, name, p).await?)),
        None => Ok(None),
    }
}

/// [`prove`] for one of the public functions, which hand back a made code themselves.
async fn proof_for(ctx: &Ctx, tx: &mut Tx, kind: Uuid, operation: &str, key: &str, code: Option<&str>, pin: Option<&str>) -> Result<(String, Option<String>)> {
    prove(ctx, tx, kind, operation, Some(key), code, pin).await
}

// ───────────────────────────── by hand ─────────────────────────────

/// Value issued without a sale (goodwill, a prize), by someone the kind allows: money is booked
/// against the kind's Adjustment Account; units carry no value in the books until they are used.
/// Returns the account and the entry; a card's code comes from its proof (one nobody sees without).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn issue_value(
    k: &Kernel,
    ctx: &Ctx,
    tx: &mut Tx,
    kind_id: Uuid,
    amount: Decimal,
    reason: &str,
    holder: Option<Uuid>,
    proven: Option<(Secret, bool)>,
) -> Result<Value> {
    let kind = kind(k, ctx, tx, kind_id).await?;
    kind.may_issue(ctx)?;
    if reason.trim().is_empty() {
        return Err(Error::field("reason", "say why it is issued without a sale"));
    }
    kind.check_load(Decimal::ZERO, amount)?;
    let co = company(k, ctx, tx, kind.company).await?;
    let on = ctx.today();
    let made = proven.as_ref().is_some_and(|p| p.1);
    let (mut acc, _) = open(k, ctx, tx, &kind, holder, proven.map(|p| p.0), made, on).await?;
    let value = if kind.units { Decimal::ZERO } else { round(amount, co.precision) };
    let op = Uuid::now_v7();
    let journal = if value.is_zero() {
        None
    } else {
        let lines =
            vec![Line::new(kind.adjustment()?, value, &co.currency_code).remarks(reason), Line::new(kind.liability, -value, &co.currency_code).remarks(reason)];
        post(ctx, tx, &co, on, op, &format!("{} issued by hand", acc.label(&kind)), lines).await?
    };
    let m = Move {
        entry_type: "issue",
        amount,
        value,
        on: Some(on),
        source: Some(("StoredValueKind".into(), kind.id)),
        journal,
        remarks: Some(reason.to_string()),
        ..Default::default()
    };
    record(k, ctx, tx, &mut acc, &kind, op, m).await?;
    Ok(json!({"account": acc.id, "entry": op, "balance": money(acc.balance())}))
}

/// A correction by hand, either way: money against the Adjustment Account; units change the count
/// and, taken away, the value that leaves with them.
pub async fn adjust(k: &Kernel, ctx: &Ctx, tx: &mut Tx, account: Uuid, amount: Decimal, reason: &str) -> Result<Value> {
    let mut acc = lock(ctx, tx, account).await?;
    let kind = kind(k, ctx, tx, acc.kind).await?;
    kind.may_issue(ctx)?;
    if amount.is_zero() || reason.trim().is_empty() {
        return Err(Error::invalid("an adjustment needs an amount and a reason"));
    }
    let co = company(k, ctx, tx, kind.company).await?;
    let value = match (amount > Decimal::ZERO, kind.units) {
        (true, true) => Decimal::ZERO,
        (true, false) => round(amount, co.precision),
        (false, _) => -acc.release(-amount, co.precision),
    };
    let on = ctx.today();
    let op = Uuid::now_v7();
    let lines =
        vec![Line::new(kind.adjustment()?, value, &co.currency_code).remarks(reason), Line::new(kind.liability, -value, &co.currency_code).remarks(reason)];
    let journal = if value.is_zero() { None } else { post(ctx, tx, &co, on, op, &format!("{} adjusted", acc.label(&kind)), lines).await? };
    let m = Move {
        entry_type: "adjust",
        amount,
        value,
        on: Some(on),
        source: Some((ACCOUNT.into(), acc.id)),
        journal,
        remarks: Some(reason.to_string()),
        ..Default::default()
    };
    record(k, ctx, tx, &mut acc, &kind, op, m).await?;
    Ok(json!({"account": acc.id, "entry": op, "balance": money(acc.balance())}))
}

// ───────────────────────────── selling it ─────────────────────────────

/// Prices a sales line whose item sells stored value: it goes to the kind's liability instead of
/// income, never deferred. Returns whether the line is left untaxed (tax charged when redeemed).
pub(crate) async fn price_line(
    k: &Kernel,
    ctx: &Ctx,
    tx: &mut Tx,
    item: &Doc,
    row: &mut Doc,
    kinds: &mut std::collections::HashMap<Uuid, Kind>,
) -> Result<bool> {
    let Some(kid) = id(item, "stored_value_kind") else {
        crate::util::set(row, "stored_value_kind", Value::Null);
        return Ok(false);
    };
    if let std::collections::hash_map::Entry::Vacant(e) = kinds.entry(kid) {
        e.insert(kind(k, ctx, tx, kid).await?);
    }
    let kd = &kinds[&kid];
    crate::util::set(row, "stored_value_kind", kid.to_string());
    crate::util::set(row, "income_account", kd.liability.to_string());
    crate::util::set(row, "enable_deferred_revenue", false);
    Ok(kd.tax_at_redemption)
}

/// Whether an item sells stored value whose tax is charged when it is redeemed, for a document whose
/// lines do not record the kind (an order, a quotation).
pub(crate) async fn taxed_when_redeemed(k: &Kernel, ctx: &Ctx, tx: &mut Tx, item: &Doc, kinds: &mut std::collections::HashMap<Uuid, Kind>) -> Result<bool> {
    let Some(kid) = id(item, "stored_value_kind") else { return Ok(false) };
    if let std::collections::hash_map::Entry::Vacant(e) = kinds.entry(kid) {
        e.insert(kind(k, ctx, tx, kid).await?);
    }
    Ok(kinds[&kid].tax_at_redemption)
}

/// A line's own rates when its tax is charged on redemption: nothing for each of the document's taxes.
pub(crate) fn untaxed_rates(taxes: &[Doc]) -> Vec<Doc> {
    taxes
        .iter()
        .filter_map(|t| {
            let acc = s(t, "account")?;
            serde_json::from_value(json!({"tax_account": acc, "rate": "0", "exemption_reason": "Stored value: taxed when it is redeemed"})).ok()
        })
        .collect()
}

/// A code typed on a line or a payment is replaced, before anything is stored, by its last four
/// characters; a PIN is not kept. Returns the code's secret when one was typed now, for [`keep`]
/// or a lookup; the record carries neither hash.
fn mask(ctx: &Ctx, row: &mut Doc, secret_field: &str, at: &str) -> Result<Option<Secret>> {
    let typed_pin = s(row, "stored_value_pin").map(str::to_string);
    let typed = match s(row, "stored_value_code").map(str::to_string) {
        Some(code) if !code.starts_with('•') => {
            let sec = secret(ctx.tenant, &code, typed_pin.as_deref())?;
            crate::util::set(row, "stored_value_code", masked(&sec.hint));
            crate::util::set(row, secret_field, Value::Null);
            Some(sec)
        }
        Some(_) if typed_pin.is_some() => return Err(Error::field(at, "type the card's code again with its PIN")),
        Some(_) => None,
        None => {
            crate::util::set(row, secret_field, Value::Null);
            None
        }
    };
    if row.contains_key("stored_value_pin") {
        crate::util::set(row, "stored_value_pin", Value::Null);
    }
    Ok(typed)
}

/// Keeps a typed code until its document is submitted: the code's hash and the PIN's in
/// `stored_value_typed` under a random handle; answers what the record keeps, only the handle and the
/// code's last four characters (`handle:hint`), which nobody who reads the record can use.
async fn keep(tx: &mut Tx, tenant: Uuid, sec: &Secret) -> Result<String> {
    let handle = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    sqlx::query("insert into stored_value_typed (tenant_id, handle, code_hash, code_hint, pin_hash) values ($1, $2, $3, $4, $5)")
        .bind(tenant)
        .bind(&handle)
        .bind(&sec.hash)
        .bind(&sec.hint)
        .bind(&sec.pin_hash)
        .execute(&mut **tx)
        .await?;
    Ok(format!("{handle}:{}", sec.hint))
}

/// A card's code (and PIN) typed in another app for a sales invoice line or a refund it hands ERP later (a register's
/// sale of a card, a return onto one).
#[derive(Debug, Clone)]
pub struct Typed {
    /// The account the code names: loaded without its PIN (value is given, not taken).
    pub account: Option<Uuid>,
    /// For a new card: the code as ERP keeps one typed on its own records (`handle:hint`, nothing a reader could use),
    /// for the line's or payment's `stored_value_secret`. Its submission opens the card, once.
    pub kept: Option<String>,
    /// The code as shown (its last four characters), for `stored_value_code`.
    pub shown: String,
}

/// Takes a code typed in another app the way ERP takes one typed on a sales invoice's line: the account it names, or
/// the code kept for the new card. The app keeps the answer on its own record in place of the code, and passes `kept`
/// and `shown` on with the line or payment it makes; it never sees or keeps the code's hash.
pub async fn typed(k: &Kernel, ctx: &Ctx, tx: &mut Tx, code: &str, pin: Option<&str>) -> Result<Typed> {
    let sec = secret(ctx.tenant, code, pin)?;
    let shown = masked(&sec.hint);
    if let Some(acc) = lookup(k, ctx, tx, None, &sec, false).await? {
        return Ok(Typed { account: Some(acc), kept: None, shown });
    }
    Ok(Typed { account: None, kept: Some(keep(tx, ctx.tenant, &sec).await?), shown })
}

/// A code kept by [`typed`] that will open no card (the draft that kept it is deleted, or the code typed again): its
/// hashes are gone at once instead of waiting for a submission that never comes.
pub async fn forget(ctx: &Ctx, tx: &mut Tx, kept: &str) -> Result<()> {
    let handle = kept.split_once(':').map_or(kept, |(h, _)| h);
    sqlx::query("delete from stored_value_typed where tenant_id = $1 and handle = $2").bind(ctx.tenant).bind(handle).execute(&mut **tx).await?;
    Ok(())
}

/// The code a record keeps for its submission, from `stored_value_typed` by the handle the record holds (`take`: and
/// gone from there, for the submission that opens the card).
async fn kept_secret(tx: &mut Tx, tenant: Uuid, row: &Doc, field: &str, take: bool) -> Result<Option<Secret>> {
    let Some((handle, hint)) = s(row, field).and_then(|kept| kept.split_once(':')) else { return Ok(None) };
    let sql = if take {
        "delete from stored_value_typed where tenant_id = $1 and handle = $2 returning code_hash, code_hint, pin_hash"
    } else {
        "select code_hash, code_hint, pin_hash from stored_value_typed where tenant_id = $1 and handle = $2"
    };
    let found: Option<(String, String, Option<String>)> = sqlx::query_as(sql).bind(tenant).bind(handle).fetch_optional(&mut **tx).await?;
    let (hash, hint, pin_hash) = found.ok_or_else(|| Error::invalid(format!("the code typed for {} is no longer kept: type it again", masked(hint))))?;
    Ok(Some(Secret { hash, hint, pin_hash }))
}

/// Hides the codes typed on a sales invoice's lines (before the draft is stored).
pub(crate) async fn mask_lines(hc: &mut HookCtx<'_>, doc: &mut Doc) -> Result<()> {
    let mut items = rows(doc, "items");
    if !items.iter().any(|r| r.contains_key("stored_value_code") || r.contains_key("stored_value_pin")) {
        return Ok(());
    }
    for (i, r) in items.iter_mut().enumerate() {
        if let Some(sec) = mask(hc.ctx, r, "stored_value_secret", &format!("items.{i}.stored_value_code"))? {
            crate::util::set(r, "stored_value_secret", keep(hc.tx, hc.ctx.tenant, &sec).await?);
        }
    }
    crate::util::set(doc, "items", Value::Array(items.into_iter().map(Value::Object).collect()));
    Ok(())
}

/// What one sales line loads: its booked value for money, its quantity times the item's units for units.
async fn line_load(k: &Kernel, ctx: &Ctx, tx: &mut Tx, kd: &Kind, row: &Doc, base: Decimal, i: usize) -> Result<Decimal> {
    if !kd.units {
        return Ok(base);
    }
    let per = match id(row, "item") {
        Some(item) => d(&get(k, ctx, tx, "Item", item).await?, "stored_value_units"),
        None => Decimal::ZERO,
    };
    if per <= Decimal::ZERO {
        return Err(Error::field(
            format!("items.{i}.item"),
            format!("set the item's Units Loaded: how many {} one of it loads", kd.unit_name.as_deref().unwrap_or("units")),
        ));
    }
    Ok(crate::util::stock_qty(row) * per)
}

/// A sales invoice's stored value lines are loadable: not on a return, of the invoice's company,
/// onto an account that can take it, within the kind's limits.
pub(crate) async fn check_invoice(hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
    let bk = crate::pricing::breakup(doc);
    for (i, (row, base)) in bk.lines.iter().enumerate() {
        let Some(kid) = id(row, "stored_value_kind") else { continue };
        let at = format!("items.{i}.item");
        if b(doc, "is_return") || b(doc, "is_debit_note") {
            return Err(Error::field(
                at,
                "stored value is not credited or charged on a note: take it off its account (cash out or adjust), or cancel the sale while it is unused",
            ));
        }
        let kd = kind(hc.kernel, hc.ctx, hc.tx, kid).await?;
        if Some(kd.company) != id(doc, "company") {
            return Err(Error::field(at, format!("{} is another company's", kd.name)));
        }
        let amount = line_load(hc.kernel, hc.ctx, hc.tx, &kd, row, *base, i).await?;
        match id(row, "stored_value_account") {
            Some(acc) => {
                let a = get(hc.kernel, hc.ctx, hc.tx, ACCOUNT, acc).await?;
                if id(&a, "kind") != Some(kid) {
                    return Err(Error::field(format!("items.{i}.stored_value_account"), format!("is not a {}", kd.name)));
                }
                if !kd.top_up {
                    return Err(Error::field(format!("items.{i}.stored_value_account"), format!("{} cannot be topped up: sell a new one", kd.name)));
                }
                if matches!(s(&a, "state"), Some("Blocked" | "Expired")) {
                    return Err(Error::field(format!("items.{i}.stored_value_account"), format!("is {}", s(&a, "state").unwrap_or_default().to_lowercase())));
                }
                kd.check_load(d(&a, "balance"), amount)?;
            }
            None => {
                if kd.disabled {
                    return Err(Error::field(at, format!("{} is disabled: nothing more is issued", kd.name)));
                }
                if s(row, "stored_value_code").is_some() && s(row, "stored_value_secret").is_none() {
                    return Err(Error::field(format!("items.{i}.stored_value_code"), "type the card's code again"));
                }
                if kd.requires_pin && kept_secret(hc.tx, hc.ctx.tenant, row, "stored_value_secret", false).await?.is_some_and(|x| x.pin_hash.is_none()) {
                    return Err(Error::field(format!("items.{i}.stored_value_pin"), format!("{} is used with a PIN", kd.name)));
                }
                kd.check_load(Decimal::ZERO, amount)?;
            }
        }
    }
    Ok(())
}

async fn journal_of(ctx: &Ctx, tx: &mut Tx, entity: &str, source: Uuid) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar(
        "select id from journal_entry where tenant_id = $1 and source_entity = $2 and source_id = $3 and reversal_of is null order by created_at limit 1",
    )
    .bind(ctx.tenant)
    .bind(entity)
    .bind(source)
    .fetch_optional(&mut **tx)
    .await?)
}

/// A submitted sales invoice opens or loads an account per stored value line, at what the line was
/// booked at (its share of the document's discount included), tied to the invoice's posting.
pub(crate) async fn invoice_submitted(hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
    let iid = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
    let on = crate::util::date(doc, "posting_date")?;
    let bk = crate::pricing::breakup(doc);
    let mut journal = None;
    for (i, (row, base)) in bk.lines.iter().enumerate() {
        let Some(kid) = id(row, "stored_value_kind") else { continue };
        let (k, ctx) = (hc.kernel, hc.ctx);
        if journal.is_none() {
            journal = journal_of(ctx, hc.tx, "SalesInvoice", iid).await?;
        }
        let kd = kind(k, ctx, hc.tx, kid).await?;
        let amount = line_load(k, ctx, hc.tx, &kd, row, *base, i).await?;
        let (mut acc, entry_type) = match id(row, "stored_value_account") {
            Some(a) => {
                let acc = lock(ctx, hc.tx, a).await?;
                acc.usable(&kd, on)?;
                kd.check_load(acc.balance(), amount)?;
                (acc, "top_up")
            }
            None => {
                let holder = if kd.bearer { None } else { id(doc, "customer") };
                let typed = kept_secret(hc.tx, ctx.tenant, row, "stored_value_secret", true).await?;
                (open(k, ctx, hc.tx, &kd, holder, typed, false, on).await?.0, "issue")
            }
        };
        let m = Move {
            entry_type,
            amount,
            value: *base,
            on: Some(on),
            source: Some(("SalesInvoice".into(), iid)),
            line: s(row, "id").map(str::to_string),
            journal,
            remarks: s(doc, "number").map(str::to_string),
            ..Default::default()
        };
        record(k, ctx, hc.tx, &mut acc, &kd, Uuid::now_v7(), m).await?;
    }
    Ok(())
}

/// Entries a document made that are not yet reversed: (entry, account, amount, value).
async fn live_entries(ctx: &Ctx, tx: &mut Tx, entity: &str, source: Uuid) -> Result<Vec<(Uuid, Uuid, Decimal, Decimal)>> {
    Ok(sqlx::query_as(
        "select e.id, e.account_id, e.amount, e.value from stored_value_entry e where e.tenant_id = $1 \
         and (case when $2 = 'StoredValueEntry' then e.op_id = $3 else e.source_entity = $2 and e.source_id = $3 end) \
         and e.entry_type <> 'reverse' and not exists (select 1 from stored_value_entry r where r.tenant_id = e.tenant_id and r.reversal_of = e.id) order by e.created_at",
    )
    .bind(ctx.tenant)
    .bind(entity)
    .bind(source)
    .fetch_all(&mut **tx)
    .await?)
}

/// Takes back what a document did to its accounts, each entry by its own reversing entry tied to
/// `journal` (the document's reversal). What was loaded and has been spent since cannot be taken
/// back: the refusal says what is left.
/// With `entity` [`SOURCE`], `source` is an operation: its own entries are reversed.
pub(crate) async fn reverse_entries(k: &Kernel, ctx: &Ctx, tx: &mut Tx, entity: &str, source: Uuid, on: NaiveDate, what: &str) -> Result<usize> {
    let entries = live_entries(ctx, tx, entity, source).await?;
    let journal: Option<Uuid> = sqlx::query_scalar(
        "select r.id from journal_entry r join journal_entry e on e.tenant_id = r.tenant_id and e.id = r.reversal_of \
         where e.tenant_id = $1 and e.source_entity = $2 and e.source_id = $3 order by r.created_at desc limit 1",
    )
    .bind(ctx.tenant)
    .bind(entity)
    .bind(source)
    .fetch_optional(&mut **tx)
    .await?;
    for (entry, account, amount, value) in &entries {
        let mut acc = lock(ctx, tx, *account).await?;
        let kd = kind(k, ctx, tx, acc.kind).await?;
        if acc.balance() < *amount {
            return Err(Error::invalid(format!(
                "{} was loaded with {} by {what} and has been used since: it holds {}. Value already spent cannot be taken back; leave {what} standing, and cash out or adjust what is left if it must go",
                acc.label(&kd),
                amount.normalize(),
                acc.balance().normalize()
            )));
        }
        let m = Move {
            entry_type: "reverse",
            amount: -*amount,
            value: -*value,
            on: Some(on),
            source: Some((entity.to_string(), source)),
            journal,
            reversal_of: Some(*entry),
            remarks: Some(format!("Reversal: {what} cancelled")),
            ..Default::default()
        };
        record(k, ctx, tx, &mut acc, &kd, Uuid::now_v7(), m).await?;
    }
    Ok(entries.len())
}

// ───────────────────────────── paying with it ─────────────────────────────

/// Whether a payment entry takes from or gives back onto stored value.
pub(crate) fn pays(doc: &Doc) -> bool {
    id(doc, "stored_value_account").is_some() || id(doc, "stored_value_kind").is_some()
}

/// A payment's card: a code typed in this save finds its account (PIN and guessing limits checked)
/// and is hidden; the kind's liability account takes the bank account's place.
pub(crate) async fn payment_fill(hc: &mut HookCtx<'_>, doc: &mut Doc) -> Result<()> {
    if let Some(sec) = mask(hc.ctx, doc, "stored_value_secret", "stored_value_code")? {
        match lookup(hc.kernel, hc.ctx, hc.tx, None, &sec, true).await? {
            Some(acc) => {
                crate::util::set(doc, "stored_value_account", acc.to_string());
            }
            // A new card's code, for a refund into new store credit.
            None if b(doc, "is_refund") && id(doc, "stored_value_kind").is_some() => {
                crate::util::set(doc, "stored_value_secret", keep(hc.tx, hc.ctx.tenant, &sec).await?);
            }
            None => {
                missed(hc.kernel, hc.ctx, None).await?;
                return Err(Error::field("stored_value_code", "no stored value account has this code"));
            }
        }
    }
    let kid = match id(doc, "stored_value_account") {
        Some(acc) => id(&get(hc.kernel, hc.ctx, hc.tx, ACCOUNT, acc).await?, "kind"),
        None => id(doc, "stored_value_kind"),
    };
    if let Some(kid) = kid {
        let kd = kind(hc.kernel, hc.ctx, hc.tx, kid).await?;
        crate::util::set(doc, "bank_account", kd.liability.to_string());
    }
    Ok(())
}

/// The invoice a units redemption pays: its lines of the kind's items, less what was redeemed on it.
async fn covered(ctx: &Ctx, tx: &mut Tx, k: &Kernel, kd: &Kind, invoice: Uuid) -> Result<Decimal> {
    let inv = get(k, ctx, tx, "SalesInvoice", invoice).await?;
    let lines: Decimal = rows(&inv, "items").iter().filter(|r| id(r, "item").is_some_and(|i| kd.items.contains(&i))).map(crate::util::stock_qty).sum();
    let used: Decimal = sqlx::query_scalar(
        "select coalesce(-sum(e.amount), 0) from stored_value_entry e where e.tenant_id = $1 and e.against_id = $2 and e.entry_type = 'redeem' \
         and not exists (select 1 from stored_value_entry r where r.tenant_id = e.tenant_id and r.reversal_of = e.id)",
    )
    .bind(ctx.tenant)
    .bind(invoice)
    .fetch_one(&mut **tx)
    .await?;
    Ok(lines - used)
}

/// The units a credit note may still give back onto `account` (call it under the account's lock): the units of the
/// kind's items its lines return, less what was given back for it already, and never more than the units of `account`
/// that paid the sale it returns, less what every credit note of that sale gave back.
async fn units_left(ctx: &Ctx, tx: &mut Tx, k: &Kernel, kd: &Kind, account: Uuid, note: Uuid) -> Result<Decimal> {
    let cn = get(k, ctx, tx, "SalesInvoice", note).await?;
    let returned: Decimal =
        rows(&cn, "items").iter().filter(|r| id(r, "item").is_some_and(|i| kd.items.contains(&i))).map(crate::util::stock_qty).sum::<Decimal>().abs();
    let live = "not exists (select 1 from stored_value_entry r where r.tenant_id = e.tenant_id and r.reversal_of = e.id)";
    let given: Decimal = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "select coalesce(sum(e.amount), 0) from stored_value_entry e where e.tenant_id = $1 and e.account_id = $2 and e.against_id = $3 \
         and e.entry_type = 'refund' and {live}"
    )))
    .bind(ctx.tenant)
    .bind(account)
    .bind(note)
    .fetch_one(&mut **tx)
    .await?;
    let mut left = returned - given;
    if let Some(original) = id(&cn, "return_against") {
        let invoices = table(ctx, "SalesInvoice")?;
        let (redeemed, refunded): (Decimal, Decimal) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select coalesce(-sum(e.amount) filter (where e.entry_type = 'redeem' and e.against_id = $3), 0), \
                    coalesce(sum(e.amount) filter (where e.entry_type = 'refund' and e.against_id in \
                        (select id from {invoices} where tenant_id = $1 and return_against = $3)), 0) \
             from stored_value_entry e where e.tenant_id = $1 and e.account_id = $2 and {live}"
        )))
        .bind(ctx.tenant)
        .bind(account)
        .bind(original)
        .fetch_one(&mut **tx)
        .await?;
        left = left.min(redeemed - refunded);
    }
    Ok(left.max(Decimal::ZERO))
}

/// A stored value payment: a customer's receipt that pays their invoices from an account, or a
/// refund to a customer back onto one (or onto new store credit), in the company's currency.
pub(crate) async fn check_payment(hc: &mut HookCtx<'_>, doc: &Doc, co: &Company) -> Result<()> {
    if !pays(doc) {
        return Ok(());
    }
    let refund = b(doc, "is_refund");
    let redeem = s(doc, "payment_type") == Some("Receive") && !refund;
    if !(redeem || (s(doc, "payment_type") == Some("Pay") && refund)) || id(doc, "customer").is_none() {
        return Err(Error::field("stored_value_account", "stored value pays a customer's invoices, or takes back a refund to a customer"));
    }
    if id(doc, "currency") != Some(co.currency_id) {
        return Err(Error::field("currency", format!("stored value is paid in the company's currency, {}", co.currency_code)));
    }
    if !rows(doc, "deductions").is_empty() {
        return Err(Error::field("deductions", "a stored value payment has no deductions"));
    }
    if d(doc, "unallocated_amount") > Decimal::ZERO {
        return Err(Error::field("references", "stored value pays invoices: allocate all of it"));
    }
    let on = crate::util::date(doc, "posting_date")?;
    let (acc, kd) = match id(doc, "stored_value_account") {
        Some(a) => {
            let sql = format!("select {COLUMNS} from {} where tenant_id = $1 and id = $2", table(hc.ctx, ACCOUNT)?);
            let acc: Account = sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(hc.ctx.tenant).bind(a).fetch_one(&mut **hc.tx).await?;
            let kd = kind(hc.kernel, hc.ctx, hc.tx, acc.kind).await?;
            acc.usable(&kd, on)?;
            (Some(acc), kd)
        }
        None => (None, kind(hc.kernel, hc.ctx, hc.tx, id(doc, "stored_value_kind").unwrap_or_default()).await?),
    };
    if kd.company != co.id {
        return Err(Error::field("stored_value_account", format!("{} is another company's", kd.name)));
    }
    if acc.as_ref().and_then(|a| a.holder).is_some_and(|h| Some(h) != id(doc, "customer")) {
        return Err(Error::field("stored_value_account", "it is held by another customer"));
    }
    let units = d(doc, "stored_value_units");
    if kd.units && units <= Decimal::ZERO {
        return Err(Error::field("stored_value_units", format!("how many {} are taken or given back", kd.unit_name.as_deref().unwrap_or("units"))));
    }
    let amount = if kd.units { units } else { d(doc, "paid_amount") };
    if let (true, Some(acc)) = (redeem, &acc) {
        if amount > acc.balance() {
            return Err(Error::field("paid_amount", format!("{} holds {}", acc.label(&kd), acc.balance().normalize())));
        }
        if !kd.partial && amount != acc.balance() {
            return Err(Error::field("paid_amount", format!("{} is used whole: take {} from it", acc.label(&kd), acc.balance().normalize())));
        }
        if kd.units {
            let refs = rows(doc, "references");
            let [r] = refs.as_slice() else { return Err(Error::field("references", "units pay one invoice at a time")) };
            let inv = id(r, "invoice").ok_or_else(|| Error::field("references", "name the invoice"))?;
            let open = covered(hc.ctx, hc.tx, hc.kernel, &kd, inv).await?;
            if units > open {
                return Err(Error::field("stored_value_units", format!("the invoice has {} of {}'s items left to pay with units", open.normalize(), kd.name)));
            }
        }
    }
    if refund
        && acc.is_none()
        && kd.requires_pin
        && kept_secret(hc.tx, hc.ctx.tenant, doc, "stored_value_secret", false).await?.is_none_or(|x| x.pin_hash.is_none())
    {
        return Err(Error::field("stored_value_pin", format!("{} is used with a PIN: give the new card's code and PIN", kd.name)));
    }
    Ok(())
}

/// A submitted stored value payment, under the account's lock. A receipt takes from the account the
/// value its amount carries (units at what they were bought for); the payment posted the money to
/// the liability, so the difference goes to the kind's Income Account, and so does the expected
/// unused share a kind recognising it over time sets aside. A refund loads the account, or a new
/// one held by the customer.
pub(crate) async fn payment_submitted(hc: &mut HookCtx<'_>, doc: &Doc, co: &Company) -> Result<()> {
    if !pays(doc) {
        return Ok(());
    }
    let (k, ctx) = (hc.kernel, hc.ctx);
    let pid = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
    let on = crate::util::date(doc, "posting_date")?;
    let paid = d(doc, "base_paid_amount");
    let journal = journal_of(ctx, hc.tx, "PaymentEntry", pid).await?;
    let against = rows(doc, "references").first().and_then(|r| id(r, "invoice"));
    let source = Some(("PaymentEntry".to_string(), pid));
    let op = Uuid::now_v7();
    if !b(doc, "is_refund") {
        let mut acc = lock(ctx, hc.tx, id(doc, "stored_value_account").unwrap_or_default()).await?;
        let kd = kind(k, ctx, hc.tx, acc.kind).await?;
        acc.usable(&kd, on)?;
        let amount = if kd.units { d(doc, "stored_value_units") } else { paid };
        if amount > acc.balance() {
            return Err(acc.short(&kd, amount));
        }
        if !kd.partial && amount != acc.balance() {
            return Err(Error::invalid(format!("{} is used whole: take {} from it", acc.label(&kd), acc.balance().normalize())));
        }
        if kd.units && amount > covered(ctx, hc.tx, k, &kd, against.unwrap_or_default()).await? {
            return Err(Error::invalid(format!("the invoice has no more of {}'s items to pay with units", kd.name)));
        }
        let released = acc.release(amount, co.precision);
        let breakage = if kd.on_expiry == OnExpiry::IncomeOverTime && amount < acc.balance() {
            round(released * kd.breakage / (Decimal::ONE - kd.breakage), co.precision).min(acc.value() - released).max(Decimal::ZERO)
        } else {
            Decimal::ZERO
        };
        // The payment debited the liability with the money; it owes `released` (and `breakage`) less.
        let difference = paid - released - breakage;
        if !difference.is_zero() {
            let mut e = Entry::new(co.id, on, "PaymentEntry", pid, s(doc, "number").map(str::to_string));
            e.memo = Some(format!("{} at what it was bought for", acc.label(&kd)));
            e.lines = vec![
                Line::new(kd.liability, -difference, &co.currency_code).remarks("Stored value at what it was bought for"),
                Line::new(kd.income()?, difference, &co.currency_code).remarks("Stored value at what it was bought for"),
            ];
            ledger::post(hc.tx, ctx, e, co.precision).await?;
        }
        let m = Move { entry_type: "redeem", amount: -amount, value: -released, on: Some(on), source: source.clone(), against, journal, ..Default::default() };
        record(k, ctx, hc.tx, &mut acc, &kd, op, m).await?;
        if breakage > Decimal::ZERO {
            let m = Move {
                entry_type: "breakage",
                value: -breakage,
                on: Some(on),
                source,
                against,
                journal,
                remarks: Some("Expected unused share".into()),
                ..Default::default()
            };
            record(k, ctx, hc.tx, &mut acc, &kd, op, m).await?;
        }
        return Ok(());
    }
    let (mut acc, kd) = match id(doc, "stored_value_account") {
        Some(a) => {
            let acc = lock(ctx, hc.tx, a).await?;
            let kd = kind(k, ctx, hc.tx, acc.kind).await?;
            acc.usable(&kd, on)?;
            (acc, kd)
        }
        None => {
            let kd = kind(k, ctx, hc.tx, id(doc, "stored_value_kind").unwrap_or_default()).await?;
            // Without a code typed, the one made here is shown to no one: the account's New Code gives one.
            let typed = kept_secret(hc.tx, ctx.tenant, doc, "stored_value_secret", true).await?;
            (open(k, ctx, hc.tx, &kd, id(doc, "customer"), typed, false, on).await?.0, kd)
        }
    };
    let amount = if kd.units { d(doc, "stored_value_units") } else { paid };
    if kd.units
        && id(doc, "stored_value_account").is_some()
        && let Some(note) = against
    {
        let left = units_left(ctx, hc.tx, k, &kd, acc.id, note).await?;
        if amount > left {
            return Err(Error::field("stored_value_units", format!("the credit note gives back at most {} more", left.normalize())));
        }
    }
    let m = Move { entry_type: "refund", amount, value: paid, on: Some(on), source, against, journal, ..Default::default() };
    record(k, ctx, hc.tx, &mut acc, &kd, op, m).await?;
    Ok(())
}

/// Where a refund of `invoice` goes back by default: the account that paid it, when its kind says
/// refunds go back onto it.
pub(crate) async fn refund_onto(k: &Kernel, ctx: &Ctx, tx: &mut Tx, invoice: Uuid) -> Result<Option<Uuid>> {
    let paid_by: Option<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select e.account_id, a.kind from stored_value_entry e join {} a on a.tenant_id = e.tenant_id and a.id = e.account_id \
         where e.tenant_id = $1 and e.against_id = $2 and e.entry_type = 'redeem' \
         and not exists (select 1 from stored_value_entry r where r.tenant_id = e.tenant_id and r.reversal_of = e.id) order by e.created_at desc limit 1",
        table(ctx, ACCOUNT)?
    )))
    .bind(ctx.tenant)
    .bind(invoice)
    .fetch_optional(&mut **tx)
    .await?;
    match paid_by {
        Some((acc, kid)) if kind(k, ctx, tx, kid).await?.refund_back => Ok(Some(acc)),
        _ => Ok(None),
    }
}

// ───────────────────────────── expiry ─────────────────────────────

/// The app's upkeep for one workspace on `today`: once per account, the warning event its kind's
/// Days of Warning before expiry (`accounting.stored_value_expiring`, for an automation to tell the
/// holder; nothing is sent from here), and the expiry after its last day, posting what the kind says
/// of unused value. Each account is locked and its state read under the lock, so a second run, or
/// another replica's, does neither twice; one whose expiry is refused waits for a later round
/// without holding back the others. Returns (warned, expired).
pub async fn upkeep(k: &Kernel, ctx: &Ctx, today: NaiveDate) -> Result<(usize, usize)> {
    let (accounts, kinds) = (table(ctx, ACCOUNT)?, table(ctx, "StoredValueKind")?);
    let mut tx = k.db.tenant_tx(ctx.tenant).await?;
    sqlx::query("delete from stored_value_attempt where tenant_id = $1 and at < now() - interval '1 day'").bind(ctx.tenant).execute(&mut *tx).await?;
    sqlx::query("delete from stored_value_proof where tenant_id = $1 and expires_at < now() - interval '1 day'").bind(ctx.tenant).execute(&mut *tx).await?;
    let due: Vec<(Uuid, Uuid, Option<Uuid>, Option<String>, Option<Decimal>, NaiveDate)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "select a.id, a.kind, a.holder, a.code_hint, a.balance, a.expires_on from {accounts} a join {kinds} k on k.tenant_id = a.tenant_id and k.id = a.kind \
         where a.tenant_id = $1 and a.state = 'Active' and a.warned_on is null and k.warn_days is not null \
         and a.expires_on >= $2 and a.expires_on - k.warn_days::int <= $2 for update of a skip locked"
    )))
    .bind(ctx.tenant)
    .bind(today)
    .fetch_all(&mut *tx)
    .await?;
    for (acc, kind, holder, hint, balance, expires) in &due {
        let mut v = Doc::new();
        v.insert("warned_on".into(), json!(today));
        k.set_values_tx(&sys(ctx), &mut tx, ACCOUNT, *acc, v).await?;
        let payload =
            json!({"account": acc, "kind": kind, "holder": holder, "code_hint": hint, "balance": money(balance.unwrap_or_default()), "expires_on": expires});
        ferrum_kernel::outbox::enqueue(&mut tx, ctx.tenant, "accounting.stored_value_expiring", Some(ACCOUNT), Some(*acc), payload).await?;
    }
    let expired: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "select id from {accounts} where tenant_id = $1 and state in ('Active', 'Used Up') and expires_on < $2 for update skip locked"
    )))
    .bind(ctx.tenant)
    .bind(today)
    .fetch_all(&mut *tx)
    .await?;
    // Holds whose hours have passed: their value is free again.
    let lapsed: Vec<Uuid> =
        sqlx::query_scalar("select id from stored_value_hold where tenant_id = $1 and state = 'held' and expires_at < now() for update skip locked")
            .bind(ctx.tenant)
            .fetch_all(&mut *tx)
            .await?;
    for h in lapsed {
        end_holds(k, ctx, &mut tx, "h.id = $2", h, "expired", None).await?;
    }
    let mut expired_now = 0;
    for id in &expired {
        // Each on its own: one whose posting is refused (its kind's account frozen, the day's period
        // closed) is left for a later round, and the others expire.
        sqlx::query("savepoint stored_value_expiry").execute(&mut *tx).await?;
        let done = async {
            let mut acc = lock(ctx, &mut tx, *id).await?;
            let kd = kind(k, ctx, &mut tx, acc.kind).await?;
            let co = company(k, ctx, &mut tx, kd.company).await?;
            let op = Uuid::now_v7();
            // What stays owed keeps its balance and value; otherwise what is left becomes income.
            let (amount, value) = if kd.on_expiry == OnExpiry::StaysOwed { (Decimal::ZERO, Decimal::ZERO) } else { (acc.balance(), acc.value()) };
            let journal = if value.is_zero() {
                None
            } else {
                let lines = vec![
                    Line::new(kd.liability, value, &co.currency_code).remarks("Expired stored value"),
                    Line::new(kd.income()?, -value, &co.currency_code).remarks("Expired stored value"),
                ];
                post(ctx, &mut tx, &co, today, op, &format!("{} expired", acc.label(&kd)), lines).await?
            };
            let m = Move {
                entry_type: "expire",
                amount: -amount,
                value: -value,
                on: Some(today),
                source: Some((ACCOUNT.into(), *id)),
                journal,
                ..Default::default()
            };
            record(k, ctx, &mut tx, &mut acc, &kd, op, m).await
        }
        .await;
        match done {
            Ok(_) => {
                sqlx::query("release savepoint stored_value_expiry").execute(&mut *tx).await?;
                expired_now += 1;
            }
            Err(e) => {
                sqlx::query("rollback to savepoint stored_value_expiry").execute(&mut *tx).await?;
                tracing::warn!(tenant = %ctx.tenant, account = %id, "stored value not expired: {e}");
            }
        }
    }
    tx.commit().await?;
    Ok((due.len(), expired_now))
}

// ───────────────────────────── holds ─────────────────────────────
//
// A hold sets part of an account's balance aside for a sales order before it is invoiced (a web
// shop's order paid by gift card). Nothing is booked; the account's `held` shows it and no redemption
// or transfer may take it. A hold ends once, by one update from 'held' (so two ends racing leave
// one): released, by hand or when its order is cancelled; expired, by the upkeep after the kind's
// hours; or redeemed, when an invoice of its order is submitted, as a payment from the account
// against that invoice (up to what the invoice leaves to pay; the rest is free again).

/// What is held for orders on an account.
pub(crate) async fn held_on(ctx: &Ctx, tx: &mut Tx, account: Uuid) -> Result<Decimal> {
    Ok(sqlx::query_scalar("select coalesce(sum(amount), 0) from stored_value_hold where tenant_id = $1 and account_id = $2 and state = 'held'")
        .bind(ctx.tenant)
        .bind(account)
        .fetch_one(&mut **tx)
        .await?)
}

/// Brings an account's `held` up to its open holds.
async fn show_held(k: &Kernel, ctx: &Ctx, tx: &mut Tx, account: Uuid) -> Result<Decimal> {
    let held = held_on(ctx, tx, account).await?;
    let mut v = Doc::new();
    v.insert("held".into(), money(held));
    k.set_values_tx(&sys(ctx), tx, ACCOUNT, account, v).await?;
    Ok(held)
}

async fn hold_value(k: &Kernel, ctx: &Ctx, tx: &mut Tx, kind_id: Uuid, sec: &Secret, order: Uuid, amount: Decimal) -> Result<Value> {
    let kd = kind(k, ctx, tx, kind_id).await?;
    if kd.units {
        return Err(Error::invalid(format!("{} holds units: they pay an invoice's lines, so nothing is held before it", kd.name)));
    }
    if amount <= Decimal::ZERO {
        return Err(Error::field("amount", "is more than nothing"));
    }
    let so = k.get_tx(ctx, tx, "SalesOrder", order, false).await?;
    if d(&so, "docstatus") != Decimal::ONE || matches!(s(&so, "status"), Some("Closed" | "Completed" | "Cancelled")) {
        return Err(Error::field("order", "value is held for a submitted order still open"));
    }
    if id(&so, "company") != Some(kd.company) {
        return Err(Error::field("order", format!("the order is another company's than {}'s", kd.name)));
    }
    let found = found(k, ctx, tx, Some(kind_id), sec).await?;
    let acc = lock(ctx, tx, found).await?;
    acc.usable(&kd, ctx.today())?;
    if acc.holder.is_some_and(|h| Some(h) != id(&so, "customer")) {
        return Err(Error::invalid("it is held by another customer"));
    }
    let held = held_on(ctx, tx, acc.id).await?;
    if amount > acc.balance() - held {
        return Err(Error::invalid(format!(
            "{} holds {}, of which {} is held for orders: {} cannot be held",
            acc.label(&kd),
            acc.balance().normalize(),
            held.normalize(),
            amount.normalize()
        )));
    }
    if !kd.partial && amount != acc.balance() {
        return Err(Error::invalid(format!("{} is used whole: hold {} of it", acc.label(&kd), acc.balance().normalize())));
    }
    let hid = Uuid::now_v7();
    let expires: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "insert into stored_value_hold (tenant_id, id, account_id, order_entity, order_id, amount, expires_at, created_by) \
         values ($1, $2, $3, 'SalesOrder', $4, $5::numeric, now() + make_interval(hours => $6::int), $7) returning expires_at",
    )
    .bind(ctx.tenant)
    .bind(hid)
    .bind(acc.id)
    .bind(order)
    .bind(amount.to_string())
    .bind(kd.hold_hours as i32)
    .bind((!ctx.user.is_nil()).then_some(ctx.user))
    .fetch_one(&mut **tx)
    .await?;
    let held = show_held(k, ctx, tx, acc.id).await?;
    Ok(json!({"hold": hid, "account": acc.id, "amount": money(amount), "held": money(held), "available": money(acc.balance() - held), "expires_at": expires}))
}

/// Ends open holds matched by `filter` (on `h`, binding $1 tenant and $2), as `state`, under their
/// accounts' locks: (hold, account, amount) of each ended here.
async fn end_holds(k: &Kernel, ctx: &Ctx, tx: &mut Tx, filter: &str, key: Uuid, state: &str, invoice: Option<Uuid>) -> Result<Vec<(Uuid, Uuid, Decimal)>> {
    let accounts: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "select distinct account_id from stored_value_hold h where h.tenant_id = $1 and {filter} and h.state = 'held'"
    )))
    .bind(ctx.tenant)
    .bind(key)
    .fetch_all(&mut **tx)
    .await?;
    for a in &accounts {
        lock(ctx, tx, *a).await?;
    }
    let ended: Vec<(Uuid, Uuid, Decimal)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "update stored_value_hold h set state = $3, closed_at = now(), invoice_id = $4 where h.tenant_id = $1 and {filter} and h.state = 'held' \
         returning h.id, h.account_id, h.amount"
    )))
    .bind(ctx.tenant)
    .bind(key)
    .bind(state)
    .bind(invoice)
    .fetch_all(&mut **tx)
    .await?;
    for a in &accounts {
        show_held(k, ctx, tx, *a).await?;
    }
    Ok(ended)
}

async fn release_hold(k: &Kernel, ctx: &Ctx, tx: &mut Tx, kind_id: Uuid, hold: Uuid) -> Result<Value> {
    let row: Option<(Uuid, String)> = sqlx::query_as("select h.account_id, h.state from stored_value_hold h where h.tenant_id = $1 and h.id = $2")
        .bind(ctx.tenant)
        .bind(hold)
        .fetch_optional(&mut **tx)
        .await?;
    let (account, _) = row.ok_or_else(|| Error::field("hold", "there is no such hold"))?;
    if current(ctx, tx, account).await?.kind != kind_id {
        return Err(Error::field("hold", "is on an account of another kind"));
    }
    end_holds(k, ctx, tx, "h.id = $2", hold, "released", None).await?;
    let state: String =
        sqlx::query_scalar("select state from stored_value_hold where tenant_id = $1 and id = $2").bind(ctx.tenant).bind(hold).fetch_one(&mut **tx).await?;
    let acc = current(ctx, tx, account).await?;
    let held = held_on(ctx, tx, account).await?;
    Ok(json!({"hold": hold, "state": state, "available": money(acc.balance() - held)}))
}

/// A cancelled sales order's holds are released.
pub(crate) async fn order_cancelled(hc: &mut HookCtx<'_>, order: Uuid) -> Result<()> {
    if hc.ctx.schema.entity(ACCOUNT).is_none() {
        return Ok(());
    }
    end_holds(hc.kernel, hc.ctx, hc.tx, "h.order_id = $2", order, "released", None).await?;
    Ok(())
}

/// A submitted sales invoice redeems the holds on the orders it bills, each once: a payment from the
/// account against the invoice, for the hold's amount or what the invoice leaves to pay if less.
pub(crate) async fn invoice_holds(hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
    if b(doc, "is_return") || hc.ctx.schema.entity(ACCOUNT).is_none() {
        return Ok(());
    }
    let iid = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
    let mut orders: Vec<Uuid> = rows(doc, "items").iter().filter_map(|r| id(r, "sales_order")).collect();
    orders.sort();
    orders.dedup();
    let (k, ctx) = (hc.kernel, hc.ctx);
    for order in orders {
        for (hold, account, amount) in end_holds(k, ctx, hc.tx, "h.order_id = $2", order, "redeemed", Some(iid)).await? {
            let left = d(&k.get_tx(&sys(ctx), hc.tx, "SalesInvoice", iid, false).await?, "outstanding_amount");
            let paid = amount.min(left);
            if paid <= Decimal::ZERO {
                continue;
            }
            let kid = current(ctx, hc.tx, account).await?.kind;
            let kd = kind(k, ctx, hc.tx, kid).await?;
            let pid = payment(
                k,
                &sys(ctx),
                hc.tx,
                json!({"company": kd.company, "posting_date": s(doc, "posting_date"), "payment_type": "Receive", "customer": doc.get("customer"),
                       "paid_amount": paid.to_string(), "references": [{"invoice": iid, "allocated_amount": paid.to_string()}],
                       "stored_value_account": account, "remarks": format!("Held for order, hold {hold}")}),
            )
            .await?;
            sqlx::query("update stored_value_hold set payment_id = $3 where tenant_id = $1 and id = $2")
                .bind(ctx.tenant)
                .bind(hold)
                .bind(pid)
                .execute(&mut **hc.tx)
                .await?;
        }
    }
    Ok(())
}

// ───────────────────────────── for other apps ─────────────────────────────
//
// The contracted capabilities `accounting.stored_value_kind.<balance|issue|redeem|refund|transfer|reverse>`
// are the kind's actions below, run through the platform's gate: once per effect key, the receipt
// committed with the change, the same key with other input refused. The public functions here are the
// same operations for apps in this workspace, through the same gate in the caller's transaction.

fn op_input(kind: Uuid, params: Value) -> Value {
    let params: serde_json::Map<String, Value> =
        params.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())).collect();
    json!({"id": kind, "params": params})
}

/// Runs one of a kind's capabilities as the caller, in their transaction: `key` makes a change happen
/// once (a balance needs none). The result has `repeated` when the key had been used before.
pub async fn call(k: &Kernel, ctx: &Ctx, tx: &mut Tx, kind: Uuid, op: &str, params: Value, key: Option<&str>) -> Result<Value> {
    let mut inv = ferrum_kernel::capability::Invocation::new(format!("accounting.stored_value_kind.{op}"), op_input(kind, params));
    if let Some(key) = key {
        inv = inv.key(key);
    }
    let receipt = k.invoke_tx(ctx, tx, &inv).await?;
    let mut out = receipt.result;
    if let Value::Object(m) = &mut out {
        m.insert("repeated".into(), json!(receipt.repeated));
    }
    Ok(out)
}

/// An account's balance by its code (and PIN): `{account, balance, holds, state, expires_on}`.
pub async fn balance(k: &Kernel, ctx: &Ctx, tx: &mut Tx, kind: Uuid, code: &str, pin: Option<&str>) -> Result<Value> {
    call(k, ctx, tx, kind, "balance", json!({"code": code, "pin": pin}), None).await
}

/// Value issued by hand: `{account, entry, code (when one was made), balance}`.
#[allow(clippy::too_many_arguments)]
pub async fn issue(
    k: &Kernel,
    ctx: &Ctx,
    tx: &mut Tx,
    kind: Uuid,
    amount: Decimal,
    reason: &str,
    holder: Option<Uuid>,
    code: Option<&str>,
    pin: Option<&str>,
    key: &str,
) -> Result<Value> {
    let (proof, made) = proof_for(ctx, tx, kind, "issue", key, code, pin).await?;
    let params = json!({"amount": amount.normalize().to_string(), "reason": reason, "holder": holder, "proof": proof});
    with_code(call(k, ctx, tx, kind, "issue", params, Some(key)).await?, made)
}

/// What an operation answered, with the code made for it (shown here once, never kept).
fn with_code(mut out: Value, made: Option<String>) -> Result<Value> {
    if let Value::Object(m) = &mut out {
        m.insert("code".into(), json!(made));
    }
    Ok(out)
}

/// A sales invoice paid from the account a code names: `{payment, entry, amount, balance}`.
#[allow(clippy::too_many_arguments)]
pub async fn redeem(
    k: &Kernel,
    ctx: &Ctx,
    tx: &mut Tx,
    kind: Uuid,
    code: &str,
    pin: Option<&str>,
    invoice: Uuid,
    amount: Option<Decimal>,
    units: Option<Decimal>,
    key: &str,
) -> Result<Value> {
    let (proof, _) = proof_for(ctx, tx, kind, "redeem", key, Some(code), pin).await?;
    let params =
        json!({"proof": proof, "invoice": invoice, "amount": amount.map(|a| a.normalize().to_string()), "units": units.map(|u| u.normalize().to_string())});
    call(k, ctx, tx, kind, "redeem", params, Some(key)).await
}

/// A credit note's credit put onto an account, or onto new store credit: `{payment, account, entry, code, balance}`.
#[allow(clippy::too_many_arguments)]
pub async fn refund(
    k: &Kernel,
    ctx: &Ctx,
    tx: &mut Tx,
    kind: Uuid,
    credit_note: Uuid,
    code: Option<&str>,
    pin: Option<&str>,
    amount: Option<Decimal>,
    key: &str,
) -> Result<Value> {
    let (proof, made) = proof_for(ctx, tx, kind, "refund", key, code, pin).await?;
    let params = json!({"credit_note": credit_note, "proof": proof, "amount": amount.map(|a| a.normalize().to_string())});
    with_code(call(k, ctx, tx, kind, "refund", params, Some(key)).await?, made)
}

/// Value moved to another account of the kind, or to a new one: `{account, to_account, entry, code, balance}`.
#[allow(clippy::too_many_arguments)]
pub async fn transfer(
    k: &Kernel,
    ctx: &Ctx,
    tx: &mut Tx,
    kind: Uuid,
    code: &str,
    pin: Option<&str>,
    to_code: Option<&str>,
    holder: Option<Uuid>,
    amount: Option<Decimal>,
    key: &str,
) -> Result<Value> {
    let (proof, _) = proof_for(ctx, tx, kind, "transfer", key, Some(code), pin).await?;
    let (to_proof, made) = proof_for(ctx, tx, kind, "transfer_to", key, to_code, None).await?;
    let params = json!({"proof": proof, "to_proof": to_proof, "holder": holder, "amount": amount.map(|a| a.normalize().to_string())});
    with_code(call(k, ctx, tx, kind, "transfer", params, Some(key)).await?, made)
}

/// Undoes what an `entry` from issue, redeem, refund or transfer did: `{reversed}`.
pub async fn reverse(k: &Kernel, ctx: &Ctx, tx: &mut Tx, kind: Uuid, entry: Uuid, key: &str) -> Result<Value> {
    call(k, ctx, tx, kind, "reverse", json!({"entry": entry}), Some(key)).await
}

/// Value held on the account a code names for a sales order not yet invoiced:
/// `{hold, account, amount, held, available, expires_at}`.
#[allow(clippy::too_many_arguments)]
pub async fn hold(k: &Kernel, ctx: &Ctx, tx: &mut Tx, kind: Uuid, code: &str, pin: Option<&str>, order: Uuid, amount: Decimal, key: &str) -> Result<Value> {
    let (proof, _) = proof_for(ctx, tx, kind, "hold", key, Some(code), pin).await?;
    call(k, ctx, tx, kind, "hold", json!({"proof": proof, "order": order, "amount": amount.normalize().to_string()}), Some(key)).await
}

/// A hold released: `{hold, state, available}`.
pub async fn release(k: &Kernel, ctx: &Ctx, tx: &mut Tx, kind: Uuid, hold: Uuid, key: &str) -> Result<Value> {
    call(k, ctx, tx, kind, "release", json!({"hold": hold}), Some(key)).await
}

async fn current(ctx: &Ctx, tx: &mut Tx, account: Uuid) -> Result<Account> {
    let sql = format!("select {COLUMNS} from {} where tenant_id = $1 and id = $2", table(ctx, ACCOUNT)?);
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(ctx.tenant)
        .bind(account)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Error::NotFound("stored value account".into()))
}

/// The operation a document's stored value entry of `entry_type` belongs to.
async fn op_of(ctx: &Ctx, tx: &mut Tx, source: Uuid, entry_type: &str) -> Result<(Uuid, Uuid)> {
    sqlx::query_as(
        "select op_id, account_id from stored_value_entry where tenant_id = $1 and source_id = $2 and entry_type = $3 order by created_at desc limit 1",
    )
    .bind(ctx.tenant)
    .bind(source)
    .bind(entry_type)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| Error::internal("the payment made no stored value entry"))
}

/// A payment entry made and submitted as the caller, so their rights apply.
async fn payment(k: &Kernel, ctx: &Ctx, tx: &mut Tx, values: Value) -> Result<Uuid> {
    let doc = k.insert_tx(ctx, tx, "PaymentEntry", serde_json::from_value(values).map_err(Error::internal)?).await?;
    let pid = id(&doc, "id").ok_or_else(|| Error::internal("no id"))?;
    k.submit_tx(ctx, tx, "PaymentEntry", pid, None).await?;
    Ok(pid)
}

#[allow(clippy::too_many_arguments)]
async fn redeem_value(
    k: &Kernel,
    ctx: &Ctx,
    tx: &mut Tx,
    kind_id: Uuid,
    sec: &Secret,
    invoice: Uuid,
    amount: Option<Decimal>,
    units: Option<Decimal>,
) -> Result<Value> {
    let found = found(k, ctx, tx, Some(kind_id), sec).await?;
    let acc = current(ctx, tx, found).await?;
    let kd = kind(k, ctx, tx, kind_id).await?;
    redeem_account(k, ctx, tx, &kd, &acc, invoice, amount, units).await
}

/// The body of a redemption once the account is known (by its code, or held by the invoice's customer): a submitted
/// receiving payment entry from the account pays the invoice; the payment's own submit locks the account and re-checks
/// what it holds.
#[allow(clippy::too_many_arguments)]
async fn redeem_account(
    k: &Kernel,
    ctx: &Ctx,
    tx: &mut Tx,
    kd: &Kind,
    acc: &Account,
    invoice: Uuid,
    amount: Option<Decimal>,
    units: Option<Decimal>,
) -> Result<Value> {
    let inv = k.get_tx(ctx, tx, "SalesInvoice", invoice, false).await?;
    let outstanding = d(&inv, "outstanding_amount");
    let (paid, units) = if kd.units {
        let units = match units {
            Some(u) => u,
            None => acc.balance().min(covered(ctx, tx, k, kd, invoice).await?),
        };
        // What the units pay: the price, with its share of tax, of that many of the covered lines.
        let lines: Vec<Doc> = rows(&inv, "items").into_iter().filter(|r| id(r, "item").is_some_and(|i| kd.items.contains(&i))).collect();
        let qty: Decimal = lines.iter().map(crate::util::stock_qty).sum();
        let net: Decimal = lines.iter().map(|r| d(r, "net_amount")).sum();
        let gross = if d(&inv, "net_total").is_zero() { Decimal::ONE } else { d(&inv, "rounded_total") / d(&inv, "net_total") };
        let priced = if qty.is_zero() { Decimal::ZERO } else { round(net / qty * units * gross, 2) };
        (amount.unwrap_or(priced).min(outstanding), Some(units))
    } else {
        (amount.unwrap_or(outstanding.min(acc.balance())), None)
    };
    if paid <= Decimal::ZERO {
        return Err(Error::invalid("nothing on the invoice is left to pay"));
    }
    let pid = payment(
        k,
        ctx,
        tx,
        json!({"company": kd.company, "payment_type": "Receive", "customer": inv.get("customer"), "paid_amount": paid.to_string(),
               "references": [{"invoice": invoice, "allocated_amount": paid.to_string()}], "stored_value_account": acc.id,
               "stored_value_units": units.map(|u| u.to_string())}),
    )
    .await?;
    let (op, _) = op_of(ctx, tx, pid, "redeem").await?;
    let after = current(ctx, tx, acc.id).await?;
    Ok(json!({"payment": pid, "entry": op, "amount": money(paid), "units": units.map(money), "balance": money(after.balance())}))
}

/// A customer-held account, locked for the change, that `ctx` may use for `customer`'s document: never a bearer card
/// (its code is its proof), only for its holder's documents, and for an outside person only one their sign-in
/// address holds (another's is not found).
async fn held_for(k: &Kernel, ctx: &Ctx, tx: &mut Tx, account: Uuid, customer: Option<Uuid>, field: &str) -> Result<(Account, Kind)> {
    let acc = lock(ctx, tx, account).await?;
    let Some(holder) = acc.holder else { return Err(Error::invalid("a card held by the bearer is used with its code")) };
    if ctx.outside && !crate::portal::customers_of(k, &sys(ctx), tx, &ctx.email.clone()).await?.contains(&holder) {
        return Err(Error::NotFound("stored value account".into()));
    }
    if customer != Some(holder) {
        return Err(Error::field(field, "it is held by another customer"));
    }
    let kd = kind(k, ctx, tx, acc.kind).await?;
    acc.usable(&kd, ctx.today())?;
    Ok((acc, kd))
}

/// For an outside person, an account they do not hold is not found, before anything of the document is said.
async fn outside_holds(k: &Kernel, ctx: &Ctx, tx: &mut Tx, account: Uuid) -> Result<()> {
    if !ctx.outside {
        return Ok(());
    }
    let holder = current(ctx, tx, account).await?.holder;
    let mine = crate::portal::customers_of(k, &sys(ctx), tx, &ctx.email.clone()).await?;
    if holder.is_none_or(|h| !mine.contains(&h)) {
        return Err(Error::NotFound("stored value account".into()));
    }
    Ok(())
}

/// `redeem_held {invoice, amount?, units?}`: the account's holder's invoice paid from it without a code, under the
/// account's row lock (taken first, so two redemptions of its last unit make one).
async fn redeem_held(k: &Kernel, ctx: &Ctx, tx: &mut Tx, account: Uuid, params: &Value) -> Result<Value> {
    outside_holds(k, ctx, tx, account).await?;
    let invoice = uuid_param(params, "invoice")?.ok_or_else(|| Error::field("invoice", "is required"))?;
    let inv = get(k, ctx, tx, "SalesInvoice", invoice).await?;
    if inv.get("docstatus").and_then(Value::as_i64) != Some(1) || b(&inv, "is_return") || d(&inv, "outstanding_amount") <= Decimal::ZERO {
        return Err(Error::field("invoice", "is not a submitted invoice with something left to pay"));
    }
    let (acc, kd) = held_for(k, ctx, tx, account, id(&inv, "customer"), "invoice").await?;
    if id(&inv, "company") != Some(kd.company) {
        return Err(Error::field("invoice", format!("{} is another company's", kd.name)));
    }
    let units = amount_param(params, "units")?;
    if kd.units {
        // Units pay only the invoice's lines of the kind's items.
        let left = covered(ctx, tx, k, &kd, invoice).await?;
        if left <= Decimal::ZERO || units.is_some_and(|u| u > left) {
            return Err(Error::field("units", format!("the invoice's lines of {} need {} more", kd.name, left.max(Decimal::ZERO).normalize())));
        }
    }
    redeem_account(k, ctx, tx, &kd, &acc, invoice, amount_param(params, "amount")?, units).await
}

/// `refund_held {credit_note, amount?, units?}`: the holder's credit note given back onto the account.
async fn refund_held(k: &Kernel, ctx: &Ctx, tx: &mut Tx, account: Uuid, params: &Value) -> Result<Value> {
    outside_holds(k, ctx, tx, account).await?;
    let note = uuid_param(params, "credit_note")?.ok_or_else(|| Error::field("credit_note", "is required"))?;
    let cn = get(k, ctx, tx, "SalesInvoice", note).await?;
    if cn.get("docstatus").and_then(Value::as_i64) != Some(1) || !b(&cn, "is_return") || d(&cn, "outstanding_amount") >= Decimal::ZERO {
        return Err(Error::field("credit_note", "nothing is left to give back on this note"));
    }
    let (acc, kd) = held_for(k, ctx, tx, account, id(&cn, "customer"), "credit_note").await?;
    let units = amount_param(params, "units")?;
    if kd.units {
        let Some(u) = units else { return Err(Error::field("units", "how many units come back")) };
        let left = units_left(ctx, tx, k, &kd, acc.id, note).await?;
        if u > left {
            return Err(Error::field("units", format!("the credit note gives back at most {} more", left.normalize())));
        }
    }
    let credit = -d(&cn, "outstanding_amount");
    let paid = amount_param(params, "amount")?.unwrap_or(credit);
    let values = json!({"company": kd.company, "payment_type": "Pay", "is_refund": true, "customer": cn.get("customer"), "paid_amount": paid.to_string(),
        "references": [{"invoice": note, "allocated_amount": paid.to_string()}], "stored_value_units": units.map(|u| u.to_string()),
        "stored_value_account": acc.id});
    let pid = payment(k, ctx, tx, values).await?;
    let (op, _) = op_of(ctx, tx, pid, "refund").await?;
    let after = current(ctx, tx, acc.id).await?;
    Ok(json!({"payment": pid, "entry": op, "balance": money(after.balance())}))
}

/// The units a refund back onto stored value takes: those given, else, onto an account of units, the units the credit
/// note returns and may still give back (`units_left`; the refund's submit checks it again under the account's lock).
pub(crate) async fn refund_units(
    k: &Kernel,
    ctx: &Ctx,
    tx: &mut Tx,
    account: Option<Uuid>,
    note: Option<Uuid>,
    given: Option<Decimal>,
) -> Result<Option<Decimal>> {
    if given.is_some() {
        return Ok(given);
    }
    let (Some(account), Some(note)) = (account, note) else { return Ok(None) };
    let acc = current(ctx, tx, account).await?;
    let kd = kind(k, ctx, tx, acc.kind).await?;
    if !kd.units {
        return Ok(None);
    }
    let left = units_left(ctx, tx, k, &kd, account, note).await?;
    Ok((left > Decimal::ZERO).then_some(left))
}

/// `selling.sales_invoice.stored_value_options`: the accounts the invoice's customer holds that can pay it now,
/// earliest expiring first, each with what it can pay. An outside person asks only about their own customer's invoice.
async fn options(k: &Kernel, ctx: &Ctx, tx: &mut Tx, inv: &Doc) -> Result<Value> {
    let invoice = id(inv, "id").ok_or_else(|| Error::internal("no id"))?;
    let customer = id(inv, "customer").ok_or_else(|| Error::internal("an invoice without its customer"))?;
    if ctx.outside && !crate::portal::customers_of(k, &sys(ctx), tx, &ctx.email.clone()).await?.contains(&customer) {
        return Err(Error::NotFound("SalesInvoice".into()));
    }
    let owed = d(inv, "outstanding_amount");
    let sql = format!(
        "select {COLUMNS} from {} a where tenant_id = $1 and holder = $2 and company = $3 and coalesce(state, 'Active') = 'Active' \
         and (expires_on is null or expires_on >= $4) and coalesce(balance, 0) > 0 order by expires_on nulls last, issued_on, id",
        table(ctx, ACCOUNT)?
    );
    let accounts: Vec<Account> =
        sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(ctx.tenant).bind(customer).bind(id(inv, "company")).bind(ctx.today()).fetch_all(&mut **tx).await?;
    let mut out = Vec::new();
    for a in accounts {
        let kd = kind(k, ctx, tx, a.kind).await?;
        if kd.bearer || kd.disabled {
            continue;
        }
        let free = a.balance() - held_on(ctx, tx, a.id).await?;
        let can = if kd.units { free.min(covered(ctx, tx, k, &kd, invoice).await?) } else { free.min(owed) };
        if can <= Decimal::ZERO {
            continue;
        }
        out.push(json!({"account": a.id, "kind": kd.id, "kind_name": kd.name, "shown": a.label(&kd), "holds": if kd.units { "Units" } else { "Money" },
                        "unit_name": kd.unit_name.clone().filter(|_| kd.units), "available": money(free), "can_pay": money(can), "expires_on": a.expires_on}));
    }
    Ok(json!({"accounts": out}))
}

/// A sales invoice's stored value question (`stored_value_options`), registered in the selling scope.
pub struct InvoiceHook;

#[async_trait::async_trait]
impl DocHook for InvoiceHook {
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, _: &Value) -> Result<Option<Value>> {
        if name != "stored_value_options" {
            return Ok(None);
        }
        options(hc.kernel, hc.ctx, hc.tx, doc).await.map(Some)
    }
}

#[allow(clippy::too_many_arguments)]
async fn refund_value(
    k: &Kernel,
    ctx: &Ctx,
    tx: &mut Tx,
    kind_id: Uuid,
    note: Uuid,
    proven: Option<(Secret, bool)>,
    amount: Option<Decimal>,
    units: Option<Decimal>,
) -> Result<Value> {
    let kd = kind(k, ctx, tx, kind_id).await?;
    let cn = k.get_tx(ctx, tx, "SalesInvoice", note, false).await?;
    let credit = -d(&cn, "outstanding_amount");
    if !b(&cn, "is_return") || credit <= Decimal::ZERO {
        return Err(Error::field("credit_note", "nothing is left to give back on this note"));
    }
    let paid = amount.unwrap_or(credit);
    let mut values = json!({"company": kd.company, "payment_type": "Pay", "is_refund": true, "customer": cn.get("customer"), "paid_amount": paid.to_string(),
        "references": [{"invoice": note, "allocated_amount": paid.to_string()}], "stored_value_units": units.map(|u| u.to_string())});
    // A known card is loaded without its PIN (value is given, not taken); any other code is a new card's,
    // opened here; without a proof the payment opens one whose code nobody sees (New Code gives one).
    match proven {
        Some((sec, made)) => {
            let acc = match lookup(k, ctx, tx, Some(kind_id), &sec, false).await? {
                Some(acc) => acc,
                None if kd.requires_pin && sec.pin_hash.is_none() => {
                    return Err(Error::field("proof", format!("{} is used with a PIN: give the new card's code and PIN", kd.name)));
                }
                None => {
                    let on = ctx.today();
                    open(k, ctx, tx, &kd, cn.get("customer").and_then(Value::as_str).and_then(|c| c.parse().ok()), Some(sec), made, on).await?.0.id
                }
            };
            values["stored_value_account"] = json!(acc);
        }
        None => values["stored_value_kind"] = json!(kind_id),
    }
    let pid = payment(k, ctx, tx, values).await?;
    let (op, account) = op_of(ctx, tx, pid, "refund").await?;
    let after = current(ctx, tx, account).await?;
    Ok(json!({"payment": pid, "account": account, "entry": op, "balance": money(after.balance())}))
}

#[allow(clippy::too_many_arguments)]
async fn transfer_value(
    k: &Kernel,
    ctx: &Ctx,
    tx: &mut Tx,
    kind_id: Uuid,
    sec: &Secret,
    to: Option<(Secret, bool)>,
    holder: Option<Uuid>,
    amount: Option<Decimal>,
) -> Result<Value> {
    let kd = kind(k, ctx, tx, kind_id).await?;
    if !kd.transfer {
        return Err(Error::invalid(format!("{} cannot be transferred", kd.name)));
    }
    let from = found(k, ctx, tx, Some(kind_id), sec).await?;
    let on = ctx.today();
    // The other card: one of the kind's by its code, or a new one (with the code made for it, if any).
    let to = match to {
        Some((sec, false)) => match lookup(k, ctx, tx, Some(kind_id), &sec, false).await? {
            Some(a) => a,
            None => {
                missed(k, ctx, None).await?;
                return Err(Error::field("to_proof", "no account of this kind has this code"));
            }
        },
        Some((sec, true)) => open(k, ctx, tx, &kd, holder, Some(sec), true, on).await?.0.id,
        None => open(k, ctx, tx, &kd, holder, None, false, on).await?.0.id,
    };
    if to == from {
        return Err(Error::field("to_proof", "it is the same account"));
    }
    // Both locked, always in the same order, so two transfers between them cannot wait on each other.
    let (first, second) = if from < to { (from, to) } else { (to, from) };
    let (a, b2) = (lock(ctx, tx, first).await?, lock(ctx, tx, second).await?);
    let (mut src, mut dst) = if first == from { (a, b2) } else { (b2, a) };
    src.usable(&kd, on)?;
    dst.usable(&kd, on)?;
    let amount = amount.unwrap_or(src.balance());
    if amount <= Decimal::ZERO || amount > src.balance() {
        return Err(src.short(&kd, amount));
    }
    if !kd.partial && amount != src.balance() {
        return Err(Error::invalid(format!("{} is used whole: transfer all {} of it", src.label(&kd), src.balance().normalize())));
    }
    if let Some(max) = kd.max_balance.filter(|m| dst.balance() + amount > *m) {
        return Err(Error::invalid(format!("{}: an account holds at most {}", kd.name, max.normalize())));
    }
    let co = company(k, ctx, tx, kd.company).await?;
    let value = src.release(amount, co.precision);
    let op = Uuid::now_v7();
    // One liability account on both sides: nothing to post.
    let out = Move {
        entry_type: "transfer",
        amount: -amount,
        value: -value,
        on: Some(on),
        source: Some(("StoredValueKind".into(), kind_id)),
        against: Some(dst.id),
        ..Default::default()
    };
    record(k, ctx, tx, &mut src, &kd, op, out).await?;
    let inn = Move {
        entry_type: "transfer",
        amount,
        value,
        on: Some(on),
        source: Some(("StoredValueKind".into(), kind_id)),
        against: Some(src.id),
        ..Default::default()
    };
    record(k, ctx, tx, &mut dst, &kd, op, inn).await?;
    Ok(json!({"account": src.id, "to_account": dst.id, "entry": op, "balance": money(src.balance())}))
}

/// Undoes an operation: a payment it made is cancelled (which takes its entries back); one done by
/// hand or a transfer is reversed entry by entry, with its own posting. A sale's loads go with the
/// sale, and an expiry is not undone.
async fn reverse_op(k: &Kernel, ctx: &Ctx, tx: &mut Tx, op: Uuid) -> Result<Value> {
    let found: Vec<(Option<String>, Option<Uuid>, String, Uuid)> = sqlx::query_as(
        "select source_entity, source_id, entry_type, account_id from stored_value_entry where tenant_id = $1 and op_id = $2 order by created_at",
    )
    .bind(ctx.tenant)
    .bind(op)
    .fetch_all(&mut **tx)
    .await?;
    let Some((entity, source, entry_type, account)) = found.first().cloned() else { return Err(Error::NotFound("stored value entry".into())) };
    match (entity.as_deref(), entry_type.as_str()) {
        (_, "reverse") => return Err(Error::invalid("this entry is itself a reversal")),
        (_, "expire") => return Err(Error::invalid("an expiry is not undone: adjust the account instead")),
        (Some("SalesInvoice"), _) => return Err(Error::invalid("value loaded by a sale goes back when the sale is cancelled")),
        (Some("PaymentEntry"), _) => {
            k.cancel_tx(ctx, tx, "PaymentEntry", source.unwrap_or_default(), None).await?;
        }
        _ => {
            let acc = current(ctx, tx, account).await?;
            let co = company(k, ctx, tx, acc.company).await?;
            let on = ctx.today();
            ledger::reverse(tx, ctx, SOURCE, op, on, co.precision).await?;
            if reverse_entries(k, ctx, tx, SOURCE, op, on, "this operation").await? == 0 {
                return Err(Error::invalid("it was already reversed"));
            }
        }
    }
    Ok(json!({"reversed": op}))
}

/// What is left paid out in money from a bank or cash account, where the kind allows it.
pub(crate) async fn cash_out(k: &Kernel, ctx: &Ctx, tx: &mut Tx, account: Uuid, amount: Option<Decimal>, paid_from: Uuid) -> Result<Value> {
    let mut acc = lock(ctx, tx, account).await?;
    let kd = kind(k, ctx, tx, acc.kind).await?;
    if !kd.cash_out || kd.units {
        return Err(Error::invalid(format!("{} is not cashed out", kd.name)));
    }
    let on = ctx.today();
    acc.usable(&kd, on)?;
    let amount = amount.unwrap_or(acc.balance());
    if amount <= Decimal::ZERO || amount > acc.balance() {
        return Err(acc.short(&kd, amount));
    }
    let bank = get(k, ctx, tx, "Account", paid_from).await?;
    if id(&bank, "company") != Some(kd.company) || !matches!(s(&bank, "account_type"), Some("Bank" | "Cash")) {
        return Err(Error::field("paid_from", "choose a Bank or Cash account of the kind's company"));
    }
    let co = company(k, ctx, tx, kd.company).await?;
    let released = acc.release(amount, co.precision);
    let op = Uuid::now_v7();
    let mut lines = vec![
        Line::new(kd.liability, released, &co.currency_code).remarks("Cashed out"),
        Line::new(paid_from, -amount, &co.currency_code).remarks("Cashed out"),
    ];
    if amount != released {
        // Value already recognised as expected unused comes back out of income.
        lines.push(Line::new(kd.income()?, amount - released, &co.currency_code).remarks("Cashed out"));
    }
    let journal = post(ctx, tx, &co, on, op, &format!("{} cashed out", acc.label(&kd)), lines).await?;
    let m = Move {
        entry_type: "redeem",
        amount: -amount,
        value: -released,
        on: Some(on),
        source: Some((ACCOUNT.into(), acc.id)),
        journal,
        remarks: Some("Cashed out".into()),
        ..Default::default()
    };
    record(k, ctx, tx, &mut acc, &kd, op, m).await?;
    Ok(json!({"account": acc.id, "entry": op, "balance": money(acc.balance())}))
}

// ───────────────────────────── the check ─────────────────────────────

/// Every way the books and the accounts disagree: an account whose balance or value is not the sum
/// of its entries, or a liability account whose balance in the common books is not the sum of the
/// values of the accounts of the kinds that use it. Empty when they agree.
pub async fn check(ctx: &Ctx, tx: &mut Tx) -> Result<Vec<String>> {
    let (accounts, kinds) = (table(ctx, ACCOUNT)?, table(ctx, "StoredValueKind")?);
    let mut out: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "select format('account %s (%s): balance %s, value %s, entries %s and %s', a.id, a.code_hint, coalesce(a.balance, 0), coalesce(a.value, 0), \
         coalesce(e.amount, 0), coalesce(e.value, 0)) from {accounts} a \
         left join (select account_id, sum(amount) as amount, sum(value) as value from stored_value_entry where tenant_id = $1 group by 1) e on e.account_id = a.id \
         where a.tenant_id = $1 and (coalesce(a.balance, 0) <> coalesce(e.amount, 0) or coalesce(a.value, 0) <> coalesce(e.value, 0))"
    )))
    .bind(ctx.tenant)
    .fetch_all(&mut **tx)
    .await?;
    let ledger: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "with owed as (select k.company, k.liability_account, sum(coalesce(a.value, 0)) as value from {kinds} k \
           left join {accounts} a on a.tenant_id = k.tenant_id and a.kind = k.id where k.tenant_id = $1 group by 1, 2), \
         books as (select l.company_id, l.account_id, sum(l.credit - l.debit) as value from journal_line l \
           where l.tenant_id = $1 and l.finance_book_id is null and (l.company_id, l.account_id) in (select company, liability_account from owed) group by 1, 2) \
         select format('liability account %s: %s in the books, %s on the accounts', o.liability_account, coalesce(b.value, 0), o.value) \
         from owed o left join books b on b.company_id = o.company and b.account_id = o.liability_account where coalesce(b.value, 0) <> o.value"
    )))
    .bind(ctx.tenant)
    .fetch_all(&mut **tx)
    .await?;
    out.extend(ledger);
    Ok(out)
}

// ───────────────────────────── hooks ─────────────────────────────

fn param<'a>(params: &'a Value, name: &str) -> Option<&'a str> {
    params.get(name).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty())
}

fn amount_param(params: &Value, name: &str) -> Result<Option<Decimal>> {
    match params.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.to_string().parse().map(Some).map_err(|_| Error::field(name, "is not a number")),
        Some(Value::String(t)) if t.trim().is_empty() => Ok(None),
        Some(Value::String(t)) => t.trim().parse().map(Some).map_err(|_| Error::field(name, "is not a number")),
        _ => Err(Error::field(name, "is not a number")),
    }
}

pub(crate) fn uuid_param(params: &Value, name: &str) -> Result<Option<Uuid>> {
    param(params, name).map(|v| v.parse().map_err(|_| Error::field(name, "is not a record id"))).transpose()
}

/// A kind's capabilities (its contracted actions).
pub struct KindHook;

#[async_trait::async_trait]
impl DocHook for KindHook {
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        let kind_id = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
        let (k, ctx) = (hc.kernel, hc.ctx);
        let p = |n: &str| param(params, n);
        // The audit log keeps these actions' parameters: a code or PIN is refused before anything runs.
        if ["issue", "redeem", "refund", "transfer", "hold"].contains(&name)
            && let Some(f) = ["code", "pin", "to_code"].into_iter().find(|f| params.get(*f).is_some_and(|v| !v.is_null()))
        {
            return Err(Error::field(f, "a code or PIN is never passed to an operation that is logged: give it to prove and pass the proof"));
        }
        let out = match name {
            "prove" => {
                let operation = p("operation").ok_or_else(|| Error::field("operation", "is required"))?;
                let (code, pin, key) = (p("code"), p("pin"), p("key"));
                // Read only when called on its own (nothing about it is logged): the proof is kept in a transaction of its own.
                let read_only: String = sqlx::query_scalar("select current_setting('transaction_read_only')").fetch_one(&mut **hc.tx).await?;
                let (proof, made) = if read_only == "on" {
                    let mut own = k.db.tenant_tx(ctx.tenant).await?;
                    let out = prove(ctx, &mut own, kind_id, operation, key, code, pin).await?;
                    own.commit().await?;
                    out
                } else {
                    prove(ctx, hc.tx, kind_id, operation, key, code, pin).await?
                };
                json!({"proof": proof, "code": made, "expires_in_minutes": PROOF_MINUTES})
            }
            "balance" => {
                let acc = find(k, ctx, hc.tx, Some(kind_id), p("code").ok_or_else(|| Error::field("code", "is required"))?, p("pin")).await?;
                let sql = format!("select {COLUMNS} from {} where tenant_id = $1 and id = $2", table(ctx, ACCOUNT)?);
                let a: Account = sqlx::query_as(sqlx::AssertSqlSafe(sql)).bind(ctx.tenant).bind(acc).fetch_one(&mut **hc.tx).await?;
                let held = held_on(ctx, hc.tx, a.id).await?;
                json!({"account": a.id, "balance": money(a.balance()), "held": money(held), "available": money(a.balance() - held),
                       "holds": if s(doc, "holds") == Some("Units") { "Units" } else { "Money" }, "state": a.state(), "expires_on": a.expires_on})
            }
            "issue" => {
                let amount = amount_param(params, "amount")?.ok_or_else(|| Error::field("amount", "is required"))?;
                let proven = taken(ctx, hc.tx, kind_id, "issue", params, "proof").await?;
                issue_value(k, ctx, hc.tx, kind_id, amount, p("reason").unwrap_or_default(), uuid_param(params, "holder")?, proven).await?
            }
            "redeem" => {
                let invoice = uuid_param(params, "invoice")?.ok_or_else(|| Error::field("invoice", "is required"))?;
                let (sec, _) = taken(ctx, hc.tx, kind_id, "redeem", params, "proof").await?.ok_or_else(|| Error::field("proof", "is required"))?;
                redeem_value(k, ctx, hc.tx, kind_id, &sec, invoice, amount_param(params, "amount")?, amount_param(params, "units")?).await?
            }
            "refund" => {
                let note = uuid_param(params, "credit_note")?.ok_or_else(|| Error::field("credit_note", "is required"))?;
                let proven = taken(ctx, hc.tx, kind_id, "refund", params, "proof").await?;
                refund_value(k, ctx, hc.tx, kind_id, note, proven, amount_param(params, "amount")?, amount_param(params, "units")?).await?
            }
            "transfer" => {
                let (sec, _) = taken(ctx, hc.tx, kind_id, "transfer", params, "proof").await?.ok_or_else(|| Error::field("proof", "is required"))?;
                let to = taken(ctx, hc.tx, kind_id, "transfer_to", params, "to_proof").await?;
                transfer_value(k, ctx, hc.tx, kind_id, &sec, to, uuid_param(params, "holder")?, amount_param(params, "amount")?).await?
            }
            "hold" => {
                let order = uuid_param(params, "order")?.ok_or_else(|| Error::field("order", "is required"))?;
                let amount = amount_param(params, "amount")?.ok_or_else(|| Error::field("amount", "is required"))?;
                let (sec, _) = taken(ctx, hc.tx, kind_id, "hold", params, "proof").await?.ok_or_else(|| Error::field("proof", "is required"))?;
                hold_value(k, ctx, hc.tx, kind_id, &sec, order, amount).await?
            }
            "release" => {
                let hold = uuid_param(params, "hold")?.ok_or_else(|| Error::field("hold", "is required"))?;
                release_hold(k, ctx, hc.tx, kind_id, hold).await?
            }
            "reverse" => reverse_op(k, ctx, hc.tx, uuid_param(params, "entry")?.ok_or_else(|| Error::field("entry", "is required"))?).await?,
            _ => return Ok(None),
        };
        Ok(Some(out))
    }
}

/// An account's own actions.
pub struct AccountHook;

#[async_trait::async_trait]
impl DocHook for AccountHook {
    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        let account = id(doc, "id").ok_or_else(|| Error::internal("no id"))?;
        let (k, ctx) = (hc.kernel, hc.ctx);
        let out = match name {
            "block" | "unblock" => {
                let acc = lock(ctx, hc.tx, account).await?;
                let (from, to) = if name == "block" { ("Active", "Blocked") } else { ("Blocked", "Active") };
                if acc.state() != from {
                    return Err(Error::invalid(format!("it is {}, not {from}", acc.state())));
                }
                let mut v = Doc::new();
                v.insert("state".into(), json!(if to == "Active" && acc.balance().is_zero() { "Used Up" } else { to }));
                k.set_values_tx(&sys(ctx), hc.tx, ACCOUNT, account, v).await?;
                json!({"account": account, "state": to})
            }
            "new_code" => {
                let acc = lock(ctx, hc.tx, account).await?;
                let kind = kind(k, ctx, hc.tx, acc.kind).await?;
                // Its parameters are logged: a code and PIN of the holder's choosing come as a proof; without
                // one, both are made here and shown once.
                if params.get("pin").is_some_and(|v| !v.is_null()) {
                    return Err(Error::field("pin", "a PIN is never passed to an action that is logged: give it to prove (new_code) and pass the proof"));
                }
                let (sec, code, pin) = match taken(ctx, hc.tx, acc.kind, "new_code", params, "proof").await? {
                    Some((sec, _)) if kind.requires_pin && sec.pin_hash.is_none() => {
                        return Err(Error::field("proof", format!("{} is used with a PIN: prove the new code with one", kind.name)));
                    }
                    Some((sec, _)) => (sec, None, None),
                    None => {
                        let code = new_code();
                        let pin = kind.requires_pin.then(|| format!("{:06}", Uuid::new_v4().as_u128() % 1_000_000));
                        (secret(ctx.tenant, &code, pin.as_deref())?, Some(code), pin)
                    }
                };
                let mut v = Doc::new();
                v.insert("code_hint".into(), json!(sec.hint));
                v.insert("code_hash".into(), json!(sec.hash));
                v.insert("pin_hash".into(), json!(sec.pin_hash));
                k.set_values_tx(&sys(ctx), hc.tx, ACCOUNT, account, v).await?;
                json!({"account": account, "code": code, "pin": pin})
            }
            "redeem_held" => redeem_held(k, ctx, hc.tx, account, params).await?,
            "refund_held" => refund_held(k, ctx, hc.tx, account, params).await?,
            "cash_out" => {
                let from = uuid_param(params, "paid_from")?.ok_or_else(|| Error::field("paid_from", "is required"))?;
                cash_out(k, ctx, hc.tx, account, amount_param(params, "amount")?, from).await?
            }
            "adjust" => {
                let amount = amount_param(params, "amount")?.ok_or_else(|| Error::field("amount", "is required"))?;
                adjust(k, ctx, hc.tx, account, amount, param(params, "reason").unwrap_or_default()).await?
            }
            _ => return Ok(None),
        };
        Ok(Some(out))
    }
}
