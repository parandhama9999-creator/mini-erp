//! Inspection plans, inspections and the certificate of conformance.
//!
//! There is no separate "hold" flag: a lot is on hold exactly while it has a
//! Pending inspection, so the two can never disagree.

use std::collections::HashSet;

use rusqlite::{params, Connection};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::stock::{insert_move, lot_text, NewMove};
use crate::{friendly, from_db, next_no, not_negative, one, optional, rows, rule, to_db, today, Db, Result};

#[derive(Debug, Clone, Deserialize)]
pub struct ResultLine {
    pub name: String,
    pub value: String,
    /// For checks without limits: the inspector's own verdict.
    #[serde(default)]
    pub ok: bool,
}

/// Put a lot on hold by asking for its inspection.
pub(crate) fn hold(conn: &Connection, item_id: i64, lot: &str, qty: Decimal, stage: &str, ref_no: &str) -> Result<()> {
    let n = conn.execute(
        "UPDATE inspections SET qty=qty+?1 WHERE item_id=?2 AND lot_no=?3 AND stage=?4 AND ref_no=?5 AND status='Pending'",
        params![to_db(qty)?, item_id, lot, stage, ref_no],
    )?;
    if n == 0 {
        conn.execute(
            "INSERT INTO inspections (doc_no,item_id,lot_no,stage,ref_no,qty,created) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![next_no(conn, "QC", "inspections", "doc_no", &today(conn)?)?, item_id, lot, stage, ref_no, to_db(qty)?, today(conn)?],
        )?;
    }
    Ok(())
}

impl Db {
    pub fn quality_plan(&self, item_id: i64) -> Result<Vec<Value>> {
        rows(
            &self.conn,
            "SELECT id, name, spec, lower AS \"lower#\", upper AS \"upper#\", method FROM quality_plans WHERE item_id=?1 ORDER BY id",
            &[&item_id],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_plan_line(&mut self, id: i64, item_id: i64, name: &str, spec: &str, lower: Option<Decimal>, upper: Option<Decimal>, method: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return rule("Enter the characteristic to check.");
        }
        if let (Some(l), Some(u)) = (lower, upper) {
            if l > u {
                return rule("The lower limit is above the upper limit.");
            }
        }
        let (l, u) = (lower.map(to_db).transpose()?, upper.map(to_db).transpose()?);
        let r = if id == 0 {
            self.conn.execute(
                "INSERT INTO quality_plans (item_id,name,spec,lower,upper,method) VALUES (?1,?2,?3,?4,?5,?6)",
                params![item_id, name, spec.trim(), l, u, method.trim()],
            )
        } else {
            self.conn.execute(
                "UPDATE quality_plans SET name=?1,spec=?2,lower=?3,upper=?4,method=?5 WHERE id=?6",
                params![name, spec.trim(), l, u, method.trim(), id],
            )
        };
        r.map_err(|e| friendly(e, &format!("Check \"{name}\"")))?;
        Ok(())
    }

    pub fn delete_plan_line(&mut self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM quality_plans WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn list_inspections(&self, search: &str) -> Result<Vec<Value>> {
        let like = format!("%{search}%");
        rows(
            &self.conn,
            "SELECT q.id, q.doc_no, q.created, q.item_id, i.code, i.name, i.uom, q.lot_no, q.stage, q.ref_no, q.qty AS \"qty#\", q.status,
                    q.accepted_qty AS \"accepted#\", q.rejected_qty AS \"rejected#\", q.done_date, q.inspector, q.remarks
             FROM inspections q JOIN items i ON i.id=q.item_id
             WHERE q.doc_no LIKE ?1 OR i.code LIKE ?1 OR q.lot_no LIKE ?1 OR q.status LIKE ?1 OR q.stage LIKE ?1 OR q.ref_no LIKE ?1
             ORDER BY q.status='Pending' DESC, q.id DESC LIMIT 500",
            &[&like],
        )
    }

    pub fn inspection_results(&self, id: i64) -> Result<Vec<Value>> {
        rows(&self.conn, "SELECT id, name, spec, value, CASE ok WHEN 1 THEN 'Pass' ELSE 'Fail' END AS result FROM inspection_results WHERE inspection_id=?1 ORDER BY id", &[&id])
    }

    /// Hold a lot that is already in stock, for example after a complaint.
    pub fn hold_lot(&mut self, item_id: i64, lot: &str, reason: &str) -> Result<()> {
        let reason = reason.trim();
        if reason.is_empty() {
            return rule("Enter why the lot is put on hold.");
        }
        let tx = self.conn.transaction()?;
        let Some(b) = crate::stock::lots(&tx, item_id, false)?.into_iter().find(|b| b.lot_no == lot) else {
            return rule("This lot has no stock.");
        };
        if b.on_hold {
            return rule("This lot is already on hold.");
        }
        hold(&tx, item_id, lot, b.qty, "Recheck", reason)?;
        tx.commit()?;
        Ok(())
    }

    /// Record an inspection. Accepted + rejected must cover the whole quantity;
    /// rejected stock is written off. Returns the resulting status.
    pub fn complete_inspection(&mut self, id: i64, accepted: Decimal, rejected: Decimal, results: &[ResultLine], inspector: &str, remarks: &str) -> Result<String> {
        let (accepted, rejected, remarks) = (not_negative(accepted, "Accepted quantity")?, not_negative(rejected, "Rejected quantity")?, remarks.trim());
        let (doc, item_id, lot, qty, status): (String, i64, String, i64, String) =
            self.conn.query_row("SELECT doc_no, item_id, lot_no, qty, status FROM inspections WHERE id=?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
        if status != "Pending" {
            return rule(format!("{doc} is already completed."));
        }
        if accepted + rejected != from_db(qty) {
            return rule(format!("Accepted plus rejected must equal {}.", from_db(qty)));
        }
        let tx = self.conn.transaction()?;
        let mut failed = Vec::new();
        {
            let mut st = tx.prepare("SELECT name, spec, lower, upper FROM quality_plans WHERE item_id=?1 ORDER BY id")?;
            type Check = (String, String, Option<i64>, Option<i64>);
            let plan: Vec<Check> = st.query_map([item_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
            for (name, spec, lower, upper) in plan {
                let Some(res) = results.iter().find(|r| r.name == name).filter(|r| !r.value.trim().is_empty()) else {
                    return rule(format!("Enter the result for {name}."));
                };
                let value = res.value.trim();
                // With limits the numbers decide; the inspector cannot override them.
                let ok = if lower.is_some() || upper.is_some() {
                    let Ok(v) = value.parse::<Decimal>() else {
                        return rule(format!("{name} needs a number."));
                    };
                    lower.is_none_or(|l| v >= from_db(l)) && upper.is_none_or(|u| v <= from_db(u))
                } else {
                    res.ok
                };
                if !ok {
                    failed.push(name.clone());
                }
                let limits = match (lower.map(from_db), upper.map(from_db)) {
                    (Some(l), Some(u)) => format!("{l} to {u}"),
                    (Some(l), None) => format!("min {l}"),
                    (None, Some(u)) => format!("max {u}"),
                    (None, None) => String::new(),
                };
                let spec = [spec.as_str(), limits.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(", ");
                tx.execute("INSERT INTO inspection_results (inspection_id,name,spec,value,ok) VALUES (?1,?2,?3,?4,?5)", params![id, name, spec, value, ok])?;
            }
        }
        if !failed.is_empty() && accepted > Decimal::ZERO && remarks.is_empty() {
            return rule(format!("{} failed. To accept anyway, record the concession in the remarks.", failed.join(", ")));
        }
        if rejected > Decimal::ZERO {
            if remarks.is_empty() {
                return rule("Enter the reason for the rejection in the remarks.");
            }
            insert_move(&tx, NewMove { item_id, qty: -rejected, value: None, ref_type: "REJECT", ref_no: &doc, lot: &lot, remarks })?;
        }
        let status = match (accepted.is_zero(), rejected.is_zero()) {
            (_, true) => "Accepted",
            (true, _) => "Rejected",
            _ => "Partial",
        };
        tx.execute(
            "UPDATE inspections SET status=?1, accepted_qty=?2, rejected_qty=?3, done_date=?4, inspector=?5, remarks=?6 WHERE id=?7",
            params![status, to_db(accepted)?, to_db(rejected)?, today(&tx)?, inspector, remarks, id],
        )?;
        tx.commit()?;
        Ok(status.to_string())
    }

    /// Purchased lots that ended up in this lot, through any number of levels.
    fn source_heats(&self, item_id: i64, lot: &str, seen: &mut HashSet<(i64, String)>, out: &mut Vec<String>) -> Result<()> {
        if !seen.insert((item_id, lot.to_string())) {
            return Ok(());
        }
        let bought = optional(self.conn.query_row(
            "SELECT i.code || ' ' || i.name || ', heat/lot ' || m.lot_no || ', ' || p.name FROM stock_moves m JOIN items i ON i.id=m.item_id
             JOIN shipments s ON s.doc_no=m.ref_no JOIN orders o ON o.id=s.order_id JOIN parties p ON p.id=o.party_id
             WHERE m.item_id=?1 AND m.lot_no=?2 AND m.ref_type='GRN' LIMIT 1",
            params![item_id, lot],
            |r| r.get::<_, String>(0),
        ))?;
        out.extend(bought);
        let mut st = self.conn.prepare(
            "SELECT item_id, lot_no FROM stock_moves WHERE ref_type='ISSUE' AND ref_no IN
                (SELECT ref_no FROM stock_moves WHERE ref_type='PROD' AND item_id=?1 AND lot_no=?2)
             GROUP BY item_id, lot_no HAVING SUM(qty)<0 ORDER BY MIN(id)",
        )?;
        let inputs: Vec<(i64, String)> = st.query_map(params![item_id, lot], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        for (i, l) in inputs {
            self.source_heats(i, &l, seen, out)?;
        }
        Ok(())
    }

    /// Certificate of conformance for one delivery: each lot with its material
    /// heats and inspection results.
    pub fn certificate(&self, shipment_id: i64) -> Result<Value> {
        let head = one(
            &self.conn,
            "SELECT s.kind, s.doc_no, s.doc_date, o.doc_no AS order_no, o.party_ref AS order_ref, p.name AS party_name, p.address
             FROM shipments s JOIN orders o ON o.id=s.order_id JOIN parties p ON p.id=o.party_id WHERE s.id=?1 AND s.kind='DC'",
            &[&shipment_id],
            "Delivery",
        )?;
        let mut st = self.conn.prepare(
            "SELECT m.item_id, i.code, i.name, i.spec, i.uom, i.needs_qc, m.lot_no, -SUM(m.qty) FROM stock_moves m JOIN items i ON i.id=m.item_id
             WHERE m.ref_type='DISPATCH' AND m.ref_no=(SELECT doc_no FROM shipments WHERE id=?1) GROUP BY m.item_id, m.lot_no ORDER BY MIN(m.id)",
        )?;
        type Row = (i64, String, String, String, String, bool, String, i64);
        let lots: Vec<Row> = st
            .query_map([shipment_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut out = Vec::new();
        for (item_id, code, name, spec, uom, needs_qc, lot, qty) in lots {
            let mut heats = Vec::new();
            self.source_heats(item_id, &lot, &mut HashSet::new(), &mut heats)?;
            let checks = rows(
                &self.conn,
                "SELECT r.name, r.spec, r.value, CASE r.ok WHEN 1 THEN 'Pass' ELSE 'Accepted on concession' END AS result, q.doc_no
                 FROM inspection_results r JOIN inspections q ON q.id=r.inspection_id
                 WHERE q.item_id=?1 AND q.lot_no=?2 AND q.accepted_qty>0 ORDER BY r.id",
                &[&item_id, &lot],
            )?;
            let inspected: bool = self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM inspections WHERE item_id=?1 AND lot_no=?2 AND accepted_qty>0)", params![item_id, lot], |r| r.get(0))?;
            out.push(json!({ "code": code, "name": name, "spec": spec, "uom": uom, "lot": lot_text(&lot), "qty": from_db(qty),
                             "heats": heats, "checks": checks, "inspected": inspected, "needs_qc": needs_qc }));
        }
        Ok(json!({ "head": head, "lots": out }))
    }
}
