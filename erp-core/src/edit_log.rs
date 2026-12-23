//! The edit log: every row added, changed or deleted, with its values before and after.
//!
//! Database triggers write it inside the same transaction as the change, so no
//! part of the app can skip it, and there is no setting that turns it off.

use rusqlite::{params, Connection};
use serde_json::{Map, Value};

use crate::{from_db, optional, rule, Db, Result};

/// INTEGER columns that hold plain numbers. All others hold millionths.
const PLAIN: &[&str] = &["id", "active", "needs_qc", "credit_days", "seq", "ok", "system", "against_line", "days", "paid", "interval_days"];

/// Tables whose rows may never be rewritten: (trigger name, table, words for the message).
const APPEND_ONLY: &[(&str, &str, &str)] =
    &[("moves", "stock_moves", "Stock ledger rows"), ("vl", "voucher_lines", "Posted entries"), ("audit", "audit_log", "Audit log"), ("edit_log", "edit_log", "Edit log")];

/// Create any missing protection. `upgraded` is true when the tables were just
/// created or changed; otherwise a missing trigger means someone removed it with
/// another tool, and that is recorded too.
pub(crate) fn protect(conn: &Connection, upgraded: bool) -> Result<()> {
    let names = |sql: &str| -> Result<Vec<String>> { Ok(conn.prepare(sql)?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?) };
    let tables = names("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name NOT IN ('audit_log','edit_log')")?;
    let existing = names("SELECT name FROM sqlite_master WHERE type='trigger'")?;
    let tx = conn.unchecked_transaction()?;
    let restored = |table: &str| tx.execute("INSERT INTO edit_log (at,username,tbl,row_id,action) VALUES (now_local(),'system',?1,0,'RESTORED')", [table]);
    for t in tables {
        // Password salts and hashes are the only BLOBs, and must not be copied into a log.
        let cols: Vec<String> = tx.prepare("SELECT name FROM pragma_table_info(?1) WHERE type<>'BLOB'")?.query_map([&t], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let row = |r: &str| format!("json_object({})", cols.iter().map(|c| format!("'{c}',{r}.\"{c}\"")).collect::<Vec<_>>().join(","));
        let (old, new) = (row("OLD"), row("NEW"));
        for (op, src, when, before, after) in [
            ("INSERT", "NEW", String::new(), "NULL", new.as_str()),
            ("UPDATE", "NEW", format!("WHEN {old} IS NOT {new}"), old.as_str(), new.as_str()),
            ("DELETE", "OLD", String::new(), old.as_str(), "NULL"),
        ] {
            let name = format!("log_{t}_{}", op.to_lowercase());
            let missing = !existing.contains(&name);
            if !missing && !upgraded {
                continue;
            }
            tx.execute_batch(&format!(
                "DROP TRIGGER IF EXISTS {name};
                 CREATE TRIGGER {name} AFTER {op} ON {t} {when} BEGIN
                     INSERT INTO edit_log (at,username,tbl,row_id,action,before,after) VALUES (now_local(),app_user(),'{t}',{src}.rowid,'{op}',{before},{after});
                 END;"
            ))?;
            if missing && !upgraded {
                restored(&t)?;
            }
        }
    }
    for (name, table, what) in APPEND_ONLY {
        for (op, done) in [("update", "changed"), ("delete", "deleted")] {
            let trigger = format!("{name}_no_{op}");
            if !existing.contains(&trigger) {
                tx.execute_batch(&format!("CREATE TRIGGER {trigger} BEFORE {op} ON {table} BEGIN SELECT RAISE(ABORT, '{what} cannot be {done}'); END;"))?;
                restored(table)?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

impl Db {
    /// The number of the newest change.
    pub(crate) fn last_change(&self) -> Result<i64> {
        Ok(self.conn.query_row("SELECT COALESCE(MAX(id),0) FROM edit_log", [], |r| r.get(0))?)
    }

    /// Refuse to go on if one of `records` (table, column, value) was changed after change number `seen`,
    /// which is what the user was looking at. This also catches a deleted record whose id was used again.
    pub(crate) fn unchanged(&self, records: &[(&str, &str, i64)], seen: i64) -> Result<()> {
        if !records.is_empty() && seen > self.last_change()? {
            return rule("The data was replaced after you opened this, for example by a backup. Nothing was saved. Close this and open it again to see the current data.");
        }
        for (table, column, value) in records {
            let last = optional(self.conn.query_row(
                "SELECT COALESCE(NULLIF(u.full_name,''),l.username), substr(l.at,12,5), l.action='DELETE' FROM edit_log l LEFT JOIN users u ON u.username=l.username
                 WHERE l.id>?1 AND l.tbl=?2 AND (?3='' OR CASE ?3 WHEN 'id' THEN l.row_id ELSE json_extract(COALESCE(l.after,l.before),'$.'||?3) END=?4) ORDER BY l.id DESC LIMIT 1",
                params![seen, table, column, value],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?)),
            ))?;
            if let Some((who, at, deleted)) = last {
                let did = if deleted && *column == "id" { "deleted" } else { "changed" };
                return rule(format!("{who} {did} this at {at}, after you opened it. Nothing was saved. Close this and open it again to see the current data."));
            }
        }
        Ok(())
    }
}

fn shown(key: &str, v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Number(n) if !PLAIN.contains(&key) && !key.ends_with("_id") => n.as_i64().map_or_else(|| n.to_string(), |n| from_db(n).to_string()),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Turn a raw log row into the words shown in the report.
pub(crate) fn describe(row: &mut Value) {
    let parse = |v: &Value| -> Map<String, Value> { v.as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default() };
    let (before, after) = (parse(&row["before"]), parse(&row["after"]));
    let now = if after.is_empty() { &before } else { &after };
    let name = ["doc_no", "ref_no", "wo_no", "code", "username", "key", "name"].iter().find_map(|k| now.get(*k).and_then(Value::as_str).filter(|s| !s.is_empty()));
    let record = name.map_or_else(|| format!("#{}", row["row_id"]), str::to_string);
    let change: Vec<String> = if !before.is_empty() && !after.is_empty() {
        after.iter().filter(|(k, v)| before.get(*k) != Some(v)).map(|(k, v)| format!("{k}: {} → {}", shown(k, before.get(k).unwrap_or(&Value::Null)), shown(k, v))).collect()
    } else {
        now.iter().filter(|(k, _)| *k != "id").map(|(k, v)| (k, shown(k, v))).filter(|(_, v)| !v.is_empty()).map(|(k, v)| format!("{k}: {v}")).collect()
    };
    let (action, change) = match row["action"].as_str() {
        Some("INSERT") => ("Added", change.join("; ")),
        Some("UPDATE") => ("Changed", change.join("; ")),
        Some("DELETE") => ("Deleted", change.join("; ")),
        _ => ("Restored", "Protection of this table had been removed outside the app. It was put back when the app started.".into()),
    };
    let table = row["tbl"].as_str().unwrap_or("").replace('_', " ");
    if let Some(o) = row.as_object_mut() {
        o.remove("before");
        o.remove("after");
        o.insert("tbl".into(), table.into());
        o.insert("record".into(), record.into());
        o.insert("action".into(), action.into());
        o.insert("change".into(), change.into());
    }
}
