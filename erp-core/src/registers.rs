//! Simple lists that need no special rules (leads, employees, gauges, …).
//!
//! Each is described once in `REGISTERS`; storage, validation, search and the
//! screen's form are all generated from that description. Table and column
//! names come only from here, never from the caller.

use rusqlite::ToSql;
use rust_decimal::Decimal;
use serde_json::{json, Map, Value};

use crate::{friendly, next_no, not_negative, opt_date, optional, rows, rule, to_db, Db, Error, Result};

#[derive(Clone, Copy)]
pub enum F {
    Text,
    Num,
    Int,
    Date,
    Choice(&'static [&'static str]),
    /// Id of a row in another table that has `code` and `name`.
    Ref(&'static str),
}

pub struct Col(pub &'static str, pub &'static str, pub F, pub bool);

pub struct Register {
    pub table: &'static str,
    pub title: &'static str,
    pub one: &'static str,
    pub area: &'static str,
    /// Number new entries automatically with this prefix when the code is blank.
    pub auto: Option<&'static str>,
    pub cols: &'static [Col],
}

pub const REGISTERS: &[Register] = &[
    Register { table: "leads", title: "Leads", one: "lead", area: "sales", auto: Some("LD"), cols: &[
        Col("code", "Number", F::Text, false), Col("company", "Company", F::Text, true), Col("contact", "Contact", F::Text, false),
        Col("phone", "Phone", F::Text, false), Col("email", "Email", F::Text, false), Col("source", "Source", F::Text, false),
        Col("stage", "Stage", F::Choice(&["New", "Contacted", "Quoted", "Won", "Lost"]), true), Col("value", "Expected value", F::Num, false),
        Col("next_due", "Next follow-up", F::Date, false), Col("notes", "Notes", F::Text, false)] },
    Register { table: "work_centers", title: "Work Centres", one: "work centre", area: "production", auto: None, cols: &[
        Col("code", "Code", F::Text, true), Col("name", "Name", F::Text, true), Col("hour_rate", "Cost per hour", F::Num, false),
        Col("hours_per_day", "Hours per day", F::Num, false)] },
    Register { table: "maintenance", title: "Maintenance", one: "maintenance task", area: "production", auto: None, cols: &[
        Col("work_center_id", "Machine", F::Ref("work_centers"), true), Col("task", "Task", F::Text, true), Col("interval_days", "Every (days)", F::Int, false),
        Col("last_done", "Last done", F::Date, false), Col("next_due", "Next due", F::Date, false), Col("notes", "Notes", F::Text, false)] },
    Register { table: "gauges", title: "Gauges & Calibration", one: "gauge", area: "quality", auto: None, cols: &[
        Col("code", "Gauge number", F::Text, true), Col("name", "Description", F::Text, true), Col("size_range", "Range", F::Text, false),
        Col("location", "Location", F::Text, false), Col("interval_days", "Every (days)", F::Int, false), Col("last_done", "Last calibrated", F::Date, false),
        Col("next_due", "Next due", F::Date, false), Col("certificate", "Certificate no.", F::Text, false)] },
    Register { table: "ncrs", title: "Non-conformance", one: "report", area: "quality", auto: Some("NCR"), cols: &[
        Col("code", "Number", F::Text, false), Col("raised_on", "Raised on", F::Date, false), Col("item_id", "Item", F::Ref("items"), false),
        Col("lot_no", "Lot", F::Text, false), Col("problem", "Problem", F::Text, true), Col("root_cause", "Root cause", F::Text, false),
        Col("action", "Corrective action", F::Text, false), Col("disposition", "Disposition", F::Choice(&["Pending", "Use as is", "Rework", "Scrap", "Return to supplier"]), true),
        Col("next_due", "Action due", F::Date, false), Col("status", "Status", F::Choice(&["Open", "Closed"]), true)] },
    Register { table: "assets", title: "Fixed Assets", one: "asset", area: "accounts", auto: Some("FA"), cols: &[
        Col("code", "Number", F::Text, false), Col("name", "Description", F::Text, true), Col("category", "Category", F::Text, false),
        Col("location", "Location", F::Text, false), Col("serial_no", "Serial no.", F::Text, false), Col("bought_on", "Bought on", F::Date, false),
        Col("cost", "Cost", F::Num, false), Col("status", "Status", F::Choice(&["In use", "Under repair", "Disposed"]), true)] },
    Register { table: "employees", title: "Employees", one: "employee", area: "hr", auto: Some("EMP"), cols: &[
        Col("code", "Number", F::Text, false), Col("name", "Name", F::Text, true), Col("designation", "Designation", F::Text, false),
        Col("department", "Department", F::Text, false), Col("phone", "Phone", F::Text, false), Col("join_date", "Joined on", F::Date, false),
        Col("monthly_pay", "Monthly pay", F::Num, false), Col("deductions", "Monthly deductions", F::Num, false), Col("active", "Active", F::Choice(&["Yes", "No"]), true)] },
];

pub(crate) fn find(table: &str) -> Result<&'static Register> {
    REGISTERS.iter().find(|r| r.table == table).ok_or_else(|| Error::Rule(format!("Unknown register: {table}")))
}

/// Descriptions for the user interface.
pub fn describe() -> Value {
    let col = |c: &Col| {
        let (kind, extra) = match c.2 {
            F::Text => ("text", Value::Null),
            F::Num => ("num", Value::Null),
            F::Int => ("int", Value::Null),
            F::Date => ("date", Value::Null),
            F::Choice(o) => ("choice", json!(o)),
            F::Ref(t) => ("ref", json!(t)),
        };
        json!({ "key": c.0, "label": c.1, "kind": kind, "options": extra, "required": c.3 })
    };
    json!(REGISTERS.iter().map(|r| json!({ "table": r.table, "title": r.title, "one": r.one, "area": r.area, "auto": r.auto.is_some(),
                                          "cols": r.cols.iter().map(col).collect::<Vec<_>>() })).collect::<Vec<_>>())
}

impl Db {
    pub fn register_rows(&self, table: &str, search: &str) -> Result<Vec<Value>> {
        let reg = find(table)?;
        let mut select = vec!["t.id".to_string()];
        let mut hits = Vec::new();
        for c in reg.cols {
            match c.2 {
                F::Num => select.push(format!("t.{0} AS \"{0}#\"", c.0)),
                F::Ref(other) => {
                    let text = format!("(SELECT code || ' ' || name FROM {other} WHERE id=t.{})", c.0);
                    select.push(format!("t.{0}, {text} AS {0}_text", c.0));
                    hits.push(format!("{text} LIKE ?1"));
                }
                _ => {
                    select.push(format!("t.{}", c.0));
                    hits.push(format!("t.{} LIKE ?1", c.0));
                }
            }
        }
        let like = format!("%{search}%");
        rows(&self.conn, &format!("SELECT {} FROM {} t WHERE {} ORDER BY t.id DESC LIMIT 500", select.join(","), reg.table, hits.join(" OR ")), &[&like])
    }

    pub fn save_register(&mut self, table: &str, id: i64, row: &Map<String, Value>) -> Result<()> {
        let reg = find(table)?;
        let text = |k: &str| match row.get(k) {
            Some(Value::String(s)) => s.trim().to_string(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        let mut vals: Vec<Box<dyn ToSql>> = Vec::new();
        for c in reg.cols {
            let mut v = text(c.0);
            if v.is_empty() && c.0 == "code" {
                if let Some(prefix) = reg.auto {
                    v = if id == 0 { next_no(&self.conn, prefix, reg.table, "code", &crate::today(&self.conn)?)? } else { return rule("The number cannot be blank.") };
                }
            }
            // A schedule fills in its own next date: when it is blank, and when the last date or
            // the interval changes but the form still holds the old next date.
            if c.0 == "next_due" && reg.cols.iter().any(|c| c.0 == "interval_days") {
                let (last, every) = (opt_date(&self.conn, &text("last_done"))?, text("interval_days").parse::<i64>().unwrap_or(0));
                let old: bool = self.conn.query_row(
                    &format!("SELECT EXISTS(SELECT 1 FROM {} WHERE id=?1 AND next_due=?2 AND (last_done<>?3 OR interval_days<>?4))", reg.table),
                    rusqlite::params![id, v, last, every],
                    |r| r.get(0),
                )?;
                if (v.is_empty() || old) && !last.is_empty() && every > 0 {
                    v = self.conn.query_row("SELECT date(?1, '+' || ?2 || ' days')", (&last, every), |r| r.get(0))?;
                }
            }
            if v.is_empty() && c.3 {
                return rule(format!("{} is required.", c.1));
            }
            vals.push(match c.2 {
                F::Text => Box::new(v),
                F::Date => Box::new(opt_date(&self.conn, &v)?),
                F::Num => {
                    let d = if v.is_empty() { Decimal::ZERO } else { v.parse().map_err(|_| Error::Rule(format!("{} needs a number.", c.1)))? };
                    Box::new(to_db(not_negative(d, c.1)?)?)
                }
                F::Int => match if v.is_empty() { Ok(0) } else { v.parse::<i64>() } {
                    Ok(n) if (0..=100_000).contains(&n) => Box::new(n),
                    _ => return rule(format!("{} needs a whole number.", c.1)),
                },
                F::Choice(o) if o.contains(&v.as_str()) => Box::new(v),
                F::Choice(_) => return rule(format!("Choose a valid {}.", c.1.to_lowercase())),
                F::Ref(_) if v.is_empty() => Box::new(None::<i64>),
                F::Ref(_) => Box::new(v.parse::<i64>().map_err(|_| Error::Rule(format!("Choose the {}.", c.1.to_lowercase())))?),
            });
        }
        let names: Vec<&str> = reg.cols.iter().map(|c| c.0).collect();
        let sql = if id == 0 {
            let marks: Vec<String> = (1..=names.len()).map(|i| format!("?{i}")).collect();
            format!("INSERT INTO {} ({}) VALUES ({})", reg.table, names.join(","), marks.join(","))
        } else {
            vals.push(Box::new(id));
            let sets: Vec<String> = names.iter().enumerate().map(|(i, n)| format!("{n}=?{}", i + 1)).collect();
            format!("UPDATE {} SET {} WHERE id=?{}", reg.table, sets.join(","), vals.len())
        };
        let refs: Vec<&dyn ToSql> = vals.iter().map(|v| v.as_ref()).collect();
        self.conn.execute(&sql, refs.as_slice()).map_err(|e| friendly(e, "This number or code"))?;
        Ok(())
    }

    pub fn delete_register(&mut self, table: &str, id: i64) -> Result<()> {
        let reg = find(table)?;
        self.conn.execute(&format!("DELETE FROM {} WHERE id=?1", reg.table), [id]).map_err(|e| match &e {
            rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation => {
                Error::Rule(format!("This {} is used elsewhere and cannot be deleted.", reg.one))
            }
            _ => Error::Db(e),
        })?;
        Ok(())
    }

    /// Options for a reference field: [{id, label}].
    pub fn options(&self, table: &str) -> Result<Vec<Value>> {
        if !["items", "work_centers"].contains(&table) {
            return rule("Unknown list.");
        }
        rows(&self.conn, &format!("SELECT id, code || ': ' || name AS label FROM {table} ORDER BY code"), &[])
    }

    /// Dates that have passed or fall in the next 7 days, across registers.
    pub fn reminders(&self) -> Result<Vec<Value>> {
        let limit: Option<String> = optional(self.conn.query_row("SELECT date(date(now_local()),'+7 days')", [], |r| r.get(0)))?;
        rows(
            &self.conn,
            "SELECT 'Leads' AS screen, id, 'Follow up ' || company AS what, next_due, company AS find FROM leads WHERE next_due<>'' AND next_due<=?1 AND stage NOT IN ('Won','Lost')
             UNION ALL SELECT 'Maintenance', m.id, w.code || ': ' || m.task, m.next_due, m.task FROM maintenance m JOIN work_centers w ON w.id=m.work_center_id WHERE m.next_due<>'' AND m.next_due<=?1
             UNION ALL SELECT 'Gauges & Calibration', id, 'Calibrate ' || code || ' ' || name, next_due, code FROM gauges WHERE next_due<>'' AND next_due<=?1
             UNION ALL SELECT 'Non-conformance', id, code || ': ' || problem, next_due, code FROM ncrs WHERE next_due<>'' AND next_due<=?1 AND status='Open'
             ORDER BY next_due LIMIT 20",
            &[&limit],
        )
    }
}
