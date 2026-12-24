//! Mini ERP core: business rules and SQLite storage. No UI code lives here.
//!
//! Number storage: quantities and money are `Decimal` in Rust and stored in
//! SQLite as INTEGER millionths (1.5 -> 1_500_000), so SQL `SUM()` stays exact.
//!
//! Stock is a ledger of signed, valued, lot-tagged movements. Every movement
//! also posts a balanced accounting entry in the same transaction, so the
//! Inventory account always equals the value of the stock ledger.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, ToSql, TransactionBehavior};
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::Serialize;
use serde_json::{json, Map, Value};

pub mod accounts;
pub mod api;
pub mod auth;
mod clock;
mod demo;
mod edit_log;
pub mod hr;
pub mod invoices;
pub mod masters;
pub mod orders;
pub mod planning;
pub mod production;
pub mod quality;
pub mod registers;
pub mod reports;
mod schema;
pub mod stock;
pub mod trace;

pub use accounts::{Allocation, JournalLine};
pub use invoices::{BillLine, InvoiceKind, ReturnLine};
pub use masters::{Item, Party, PartyKind};
pub use orders::{Fulfil, FulfilLine, NewLine, NewOrder, Order, OrderKind, OrderLine, OrderStatus};
pub use production::{BomLine, IssueLine, NewWo, WoMaterial, WoStatus, WorkOrder};
pub use quality::ResultLine;
pub use rust_decimal::Decimal as Dec;
pub use stock::{LotBalance, Move};
pub use trace::{Direction, TraceNode};

/// PCs that share data must have the same version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Errors: `Rule` is a business-rule message meant for the user.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Rule(String),
    #[error("Database error: {0}")]
    Db(#[from] rusqlite::Error),
}

/// Errors cross into the UI as plain text.
impl Serialize for Error {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn rule<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Rule(msg.into()))
}

const SCALE: i64 = 1_000_000;

pub(crate) fn to_db(d: Decimal) -> Result<i64> {
    d.checked_mul(Decimal::from(SCALE))
        .and_then(|v| v.round().to_i64())
        .ok_or_else(|| Error::Rule(format!("Number too large: {d}")))
}

pub(crate) fn from_db(v: i64) -> Decimal {
    Decimal::new(v, 6).normalize()
}

/// Round to paise, half away from zero (the usual invoice rule).
pub(crate) fn money(d: Decimal) -> Decimal {
    d.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

/// Validate a quantity: at most 6 decimals, in range, and greater than zero.
pub(crate) fn positive(d: Decimal, label: &str) -> Result<Decimal> {
    let v = from_db(to_db(d)?);
    if v <= Decimal::ZERO {
        return rule(format!("{label} must be greater than zero."));
    }
    Ok(v)
}

/// Validate that a number is in range and not negative.
pub(crate) fn not_negative(d: Decimal, label: &str) -> Result<Decimal> {
    let v = from_db(to_db(d)?);
    if v < Decimal::ZERO {
        return rule(format!("{label} cannot be negative."));
    }
    Ok(v)
}

/// Blank -> today; otherwise must be a real YYYY-MM-DD date.
pub(crate) fn doc_date(conn: &Connection, s: &str) -> Result<String> {
    if s.trim().is_empty() { today(conn) } else { opt_date(conn, s) }
}

/// Blank stays blank; otherwise must be a real YYYY-MM-DD date.
pub(crate) fn opt_date(conn: &Connection, s: &str) -> Result<String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    // SQLite turns 2026-02-30 into 2026-03-02 (or NULL), so compare the result.
    let parsed: Option<String> = conn.query_row("SELECT date(?1)", [s], |r| r.get(0))?;
    if parsed.as_deref() != Some(s) {
        return rule(format!("Invalid date: {s}"));
    }
    Ok(s.to_string())
}

pub(crate) fn today(conn: &Connection) -> Result<String> {
    Ok(conn.query_row("SELECT date(now_local())", [], |r| r.get(0))?)
}

/// Turn a UNIQUE-constraint failure into a friendly message.
pub(crate) fn friendly(e: rusqlite::Error, what: &str) -> Error {
    match &e {
        rusqlite::Error::SqliteFailure(f, Some(m))
            if f.code == rusqlite::ErrorCode::ConstraintViolation && m.contains("UNIQUE") =>
        {
            Error::Rule(format!("{what} already exists."))
        }
        _ => Error::Db(e),
    }
}

/// `None` instead of an error when a query finds no row.
pub(crate) fn optional<T>(r: rusqlite::Result<T>) -> Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Next number like `SI-26-27-0007` from `table.col`. Numbers run in one series
/// per financial year (April to March) of the document's own date, and stay
/// within the 16 characters GST allows on an invoice.
pub(crate) fn next_no(conn: &Connection, kind: &str, table: &str, col: &str, date: &str) -> Result<String> {
    let (year, month) = (date[..4].parse::<i32>().unwrap_or(2000), &date[5..7]);
    let start = if month < "04" { year - 1 } else { year };
    let prefix = format!("{kind}-{:02}-{:02}-", start % 100, (start + 1) % 100);
    let last: Option<i64> = conn.query_row(
        // Codes may also be typed by hand. One like LD-26-27-0001-B is not part of the series.
        &format!("SELECT MAX(CAST(SUBSTR({col},?2) AS INTEGER)) FROM {table} WHERE {col} LIKE ?1 AND LENGTH({col})<?2+9 AND SUBSTR({col},?2) NOT GLOB '*[^0-9]*'"),
        rusqlite::params![format!("{prefix}%"), prefix.len() as i64 + 1],
        |r| r.get(0),
    )?;
    Ok(format!("{prefix}{:04}", last.unwrap_or(0) + 1))
}

/// Run a query and return its rows as JSON objects.
///
/// A column alias ending in `#` marks a number stored in millionths, e.g.
/// `SUM(qty) AS "qty#"` becomes `"qty": "1.5"`. Only as many of `args` are
/// bound as the statement uses, so callers may pass a shared argument list.
pub(crate) fn rows(conn: &Connection, sql: &str, args: &[&dyn ToSql]) -> Result<Vec<Value>> {
    let mut st = conn.prepare(sql)?;
    let names: Vec<(String, bool)> = st
        .column_names()
        .iter()
        .map(|n| match n.strip_suffix('#') {
            Some(s) => (s.to_string(), true),
            None => (n.to_string(), false),
        })
        .collect();
    let used = st.parameter_count().min(args.len());
    let mut q = st.query(&args[..used])?;
    let mut out = Vec::new();
    while let Some(r) = q.next()? {
        let mut m = Map::new();
        for (i, (name, scaled)) in names.iter().enumerate() {
            let v = match r.get_ref(i)? {
                ValueRef::Integer(v) if *scaled => json!(from_db(v)),
                ValueRef::Integer(v) => json!(v),
                ValueRef::Real(v) if *scaled => json!(Decimal::from_f64(v / SCALE as f64).unwrap_or_default().round_dp(2)),
                ValueRef::Real(v) => json!(v),
                ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                ValueRef::Null | ValueRef::Blob(_) => Value::Null,
            };
            m.insert(name.clone(), v);
        }
        out.push(Value::Object(m));
    }
    Ok(out)
}

/// First row of a query, or a "not found" message.
pub(crate) fn one(conn: &Connection, sql: &str, args: &[&dyn ToSql], what: &str) -> Result<Value> {
    match rows(conn, sql, args)?.into_iter().next() {
        Some(v) => Ok(v),
        None => rule(format!("{what} not found.")),
    }
}

/// Delete all but the newest `count` files named `{prefix}YYYY-MM-DD.db`. Other files are left alone.
fn keep_newest(dir: &Path, prefix: &str, count: usize) {
    let dated = |n: &str| n.strip_prefix(prefix).and_then(|n| n.strip_suffix(".db")).is_some_and(|d| d.len() == 10 && d.starts_with("20"));
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().filter_map(|f| f.ok().map(|f| f.path())).collect();
    files.retain(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(dated));
    files.sort();
    for old in files.iter().rev().skip(count) {
        let _ = std::fs::remove_file(old);
    }
}

pub struct Db {
    pub(crate) conn: Connection,
    /// Who the edit log names for changes made from now on.
    user: Arc<Mutex<String>>,
}

/// Company settings: (key, label).
pub const SETTINGS: &[(&str, &str)] = &[
    ("company_name", "Company name"),
    ("address", "Address"),
    ("state_code", "GST state code"),
    ("gstin", "GSTIN"),
    ("phone", "Phone"),
    ("email", "Email"),
    ("bank_details", "Bank details for invoices"),
    ("invoice_terms", "Invoice terms"),
    ("quality_system", "Quality system (printed on the CoC)"),
    ("backup_folder", "Second folder for daily backups, such as another drive (optional)"),
];

impl Db {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        use rusqlite::{ffi, DatabaseName, Error::SqliteFailure};
        let conn = Connection::open(path)?;
        // SQLite opens a read-only file without complaint, then fails at the first change, which is the sign-in.
        if conn.is_readonly(DatabaseName::Main)? {
            return Err(SqliteFailure(ffi::Error::new(ffi::SQLITE_READONLY), None).into());
        }
        Self::init(conn)
    }

    /// For the desktop app: open the data file, or say in plain words what is wrong
    /// and what to do. The window has nothing else to show at that point.
    pub fn open_or_explain(path: &Path) -> Result<Self> {
        use rusqlite::ErrorCode::*;
        let dir = path.parent().unwrap_or(path);
        // If the folder cannot be made, opening the file fails as well and is explained below.
        let _ = std::fs::create_dir_all(dir);
        Self::open(path).map_err(|e| {
            let Error::Db(cause) = &e else { return e };
            let advice = match cause.sqlite_error_code() {
                Some(NotADatabase | DatabaseCorrupt) => {
                    "The data file is damaged. Do not delete it. To go back to the last backup:\n\
                     1. Close Mini ERP and open the folder shown below.\n\
                     2. Move erp.db, erp.db-wal and erp.db-shm to another folder and keep them.\n\
                     3. Copy the newest file from \"backups\" into the folder and rename the copy to erp.db.\n\
                     4. Start Mini ERP, sign in and use \"Check the books\" under Admin, Company."
                }
                Some(ReadOnly | PermissionDenied | CannotOpen) => {
                    "Windows does not let Mini ERP change its data file. Open the folder shown below, right-click erp.db, \
                     choose Properties and untick \"Read-only\". If it is not ticked, your Windows account needs full access to the folder."
                }
                Some(DatabaseBusy | DatabaseLocked) => {
                    "Another program is using the data file. Close other Mini ERP windows, and wait for any backup or sync program to finish."
                }
                Some(DiskFull) => "The disk is full. Free some space first.",
                _ => "Restart the PC and try again. If that does not help, send the reason below to whoever supports your Mini ERP.",
            };
            Error::Rule(format!("{advice}\nFolder: {}\nReason: {cause}", dir.display()))
        })
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // If Mini ERP is open twice on this PC, one waits for the other's change instead of failing in the middle of its own.
        conn.set_transaction_behavior(TransactionBehavior::Immediate);
        let user = Arc::new(Mutex::new("system".to_string()));
        clock::register(&conn, user.clone())?;
        // Before anything that writes: this refuses data from a newer version.
        let upgraded = schema::migrate(&conn)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        edit_log::protect(&conn, upgraded)?;
        Ok(Self { conn, user })
    }

    pub fn path(&self) -> String {
        self.conn.path().filter(|p| !p.is_empty()).unwrap_or("(in memory, lost when closed)").to_string()
    }

    pub(crate) fn act_as(&self, username: &str) {
        *self.user.lock().unwrap_or_else(|e| e.into_inner()) = username.to_string();
    }

    /// `backups/` next to the database; None for an in-memory database.
    fn backup_dir(&self) -> Result<Option<PathBuf>> {
        let Some(path) = self.conn.path().filter(|p| !p.is_empty()) else {
            return Ok(None);
        };
        let dir = Path::new(path).with_file_name("backups");
        std::fs::create_dir_all(&dir).map_err(|e| Error::Rule(format!("Cannot create {}: {e}", dir.display())))?;
        Ok(Some(dir))
    }

    /// Make today's copy, in `backups` and in the second folder if one is set.
    /// Runs at sign-in; does nothing if today's copies are there.
    pub fn daily_backup(&self) -> Result<()> {
        let Some(dir) = self.backup_dir()? else {
            return Ok(());
        };
        let failed = |to: &Path, e: std::io::Error| Error::Rule(format!("Daily backup to {} failed: {e}", to.display()));
        let day = today(&self.conn)?;
        let file = dir.join(format!("daily-{day}.db"));
        if !file.exists() {
            // Written under another name first, so a half-written copy never looks finished.
            let part = file.with_extension("part");
            let _ = std::fs::remove_file(&part);
            self.conn.execute("VACUUM INTO ?1", [part.display().to_string()])?;
            std::fs::rename(&part, &file).map_err(|e| failed(&file, e))?;
            keep_newest(&dir, "daily-", 30);
        }
        let second = self.setting("backup_folder")?;
        if second.is_empty() {
            return Ok(());
        }
        let second = Path::new(&second);
        if !second.is_absolute() {
            return rule("The second backup folder must be a full path, such as D:\\Backups.");
        }
        // Named after the company, so that two companies can share one folder.
        let company: String = self.setting("company_name")?.chars().filter(|c| c.is_alphanumeric()).collect();
        let prefix = format!("{company}-daily-");
        let to = second.join(format!("{prefix}{day}.db"));
        if !to.exists() {
            let part = to.with_extension("part");
            std::fs::copy(&file, &part).and_then(|_| std::fs::rename(&part, &to)).map_err(|e| failed(&to, e))?;
            keep_newest(second, &prefix, 30);
        }
        Ok(())
    }

    /// Write a consistent copy now. Returns its path.
    pub fn backup(&self) -> Result<String> {
        let Some(dir) = self.backup_dir()? else {
            return rule("This is a temporary in-memory database, so there is nothing to back up.");
        };
        let stamp: String = self.conn.query_row("SELECT strftime('%Y%m%d-%H%M%S', now_local())", [], |r| r.get(0))?;
        let file = dir.join(format!("erp-{stamp}.db")).display().to_string();
        self.conn.execute("VACUUM INTO ?1", [&file])?;
        Ok(file)
    }

    pub fn settings(&self) -> Result<Value> {
        let mut m = Map::new();
        for (k, _) in SETTINGS {
            m.insert(k.to_string(), json!(self.setting(k)?));
        }
        Ok(Value::Object(m))
    }

    pub(crate) fn setting(&self, key: &str) -> Result<String> {
        Ok(optional(self.conn.query_row("SELECT value FROM settings WHERE key=?1", [key], |r| r.get(0)))?.unwrap_or_default())
    }

    pub fn save_settings(&mut self, values: &Map<String, Value>) -> Result<()> {
        let get = |k: &str| values.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
        let (gstin, state) = masters::check_gst(&get("gstin"), &get("state_code"))?;
        let tx = self.conn.transaction()?;
        for (k, _) in SETTINGS {
            let v = match *k {
                "gstin" => gstin.clone(),
                "state_code" => state.clone(),
                k => get(k),
            };
            tx.execute("INSERT INTO settings (key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [*k, &v])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Find documents, items and parties by any part of their number or name.
    pub fn search(&self, q: &str) -> Result<Vec<Value>> {
        if q.trim().len() < 2 {
            return Ok(Vec::new());
        }
        let like = format!("%{}%", q.trim());
        rows(
            &self.conn,
            "SELECT * FROM (
             SELECT 'Items' AS screen, id, code AS label, name AS detail FROM items WHERE code LIKE ?1 OR name LIKE ?1 OR spec LIKE ?1
             UNION ALL SELECT CASE kind WHEN 'C' THEN 'Customers' ELSE 'Suppliers' END, id, code, name FROM parties WHERE code LIKE ?1 OR name LIKE ?1 OR gstin LIKE ?1
             UNION ALL SELECT CASE o.kind WHEN 'QT' THEN 'Quotations' WHEN 'SO' THEN 'Sales Orders' ELSE 'Purchase Orders' END, o.id, o.doc_no, p.name || ', ' || o.status
                       FROM orders o JOIN parties p ON p.id=o.party_id WHERE o.doc_no LIKE ?1 OR o.party_ref LIKE ?1
             UNION ALL SELECT CASE kind WHEN 'GRN' THEN 'Goods Receipts' ELSE 'Deliveries' END, id, doc_no, doc_date FROM shipments WHERE doc_no LIKE ?1 OR party_ref LIKE ?1
             UNION ALL SELECT CASE WHEN i.kind IN ('SI','CN') THEN 'Sales Invoices' ELSE 'Purchase Bills' END, i.id, i.doc_no, p.name
                       FROM invoices i JOIN parties p ON p.id=i.party_id WHERE i.doc_no LIKE ?1 OR i.party_ref LIKE ?1
             UNION ALL SELECT 'Work Orders', w.id, w.wo_no, i.code || ', lot ' || w.out_lot FROM work_orders w JOIN items i ON i.id=w.item_id WHERE w.wo_no LIKE ?1 OR w.out_lot LIKE ?1
             UNION ALL SELECT DISTINCT 'Traceability', i.id, m.lot_no, 'lot of ' || i.code FROM stock_moves m JOIN items i ON i.id=m.item_id WHERE m.lot_no LIKE ?1
             UNION ALL SELECT 'Inspections', q.id, q.doc_no, i.code || ', lot ' || q.lot_no FROM inspections q JOIN items i ON i.id=q.item_id WHERE q.doc_no LIKE ?1 OR q.lot_no LIKE ?1
             ) LIMIT 30",
            &[&like],
        )
    }
}
