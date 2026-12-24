//! Bills of material, routings, work orders and job cards.

use std::collections::HashMap;

use rusqlite::{params, Connection, Row};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::accounts::{ac, post};
use crate::stock::{allocate, insert_move, moves, Move, NewMove};
use crate::{friendly, from_db, next_no, not_negative, opt_date, positive, quality, rows, rule, to_db, today, Db, Result};

#[derive(Debug, Clone, Serialize)]
pub struct BomLine {
    pub id: i64,
    pub component_id: i64,
    pub code: String,
    pub name: String,
    pub uom: String,
    /// Quantity of the component for ONE unit of the parent.
    pub qty_per: Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum WoStatus {
    Open,
    #[serde(rename = "In progress")]
    InProgress,
    Completed,
    Cancelled,
}

impl WoStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            WoStatus::Open => "Open",
            WoStatus::InProgress => "In progress",
            WoStatus::Completed => "Completed",
            WoStatus::Cancelled => "Cancelled",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "In progress" => WoStatus::InProgress,
            "Completed" => WoStatus::Completed,
            "Cancelled" => WoStatus::Cancelled,
            _ => WoStatus::Open,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkOrder {
    pub id: i64,
    pub wo_no: String,
    pub item_id: i64,
    pub code: String,
    pub name: String,
    pub uom: String,
    pub qty: Decimal,
    pub produced_qty: Decimal,
    /// Scrap reported with the output, not on a job card.
    pub scrap_qty: Decimal,
    /// The above plus scrap from job cards.
    pub total_scrap: Decimal,
    pub status: WoStatus,
    pub wo_date: String,
    pub due_date: String,
    pub so_no: Option<String>,
    /// Lot number given to everything this work order produces.
    pub out_lot: String,
    pub remarks: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct WoMaterial {
    pub id: i64,
    pub item_id: i64,
    pub code: String,
    pub name: String,
    pub uom: String,
    pub qty_per: Decimal,
    pub required_qty: Decimal,
    pub issued_qty: Decimal,
    pub pending: Decimal,
    pub on_hand: Decimal,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IssueLine {
    pub material_id: i64,
    pub qty: Decimal,
    /// None = FIFO.
    #[serde(default)]
    pub lot: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct NewWo {
    pub item_id: i64,
    pub qty: Decimal,
    #[serde(default)]
    pub so_id: Option<i64>,
    /// Blank = the work order number.
    #[serde(default)]
    pub out_lot: String,
    #[serde(default)]
    pub due_date: String,
    #[serde(default)]
    pub remarks: String,
}

/// Cost of material issued to a work order and not yet turned into output.
fn wip_value(conn: &Connection, wo_no: &str) -> Result<Decimal> {
    let v: i64 = conn.query_row(
        "SELECT COALESCE(-SUM(value),0) FROM stock_moves WHERE ref_type IN ('ISSUE','PROD') AND ref_no=?1",
        [wo_no],
        |r| r.get(0),
    )?;
    Ok(from_db(v))
}

/// Cost of the last `qty` of a material issued to a work order and not returned, from one lot
/// only if given. What was issued first is used first, so this is what the unused part cost.
fn last_issued(conn: &Connection, wo_no: &str, item_id: i64, lot: Option<&str>, qty: Decimal) -> Result<Decimal> {
    let mut st = conn.prepare(
        "SELECT lot_no, -qty, -value FROM stock_moves WHERE ref_type='ISSUE' AND ref_no=?1 AND item_id=?2 AND (?3 IS NULL OR lot_no=?3) ORDER BY id DESC",
    )?;
    let moves: Vec<(String, i64, i64)> = st.query_map(params![wo_no, item_id, lot], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    let (mut returned, mut left, mut cost) = (HashMap::<String, Decimal>::new(), qty.max(Decimal::ZERO), Decimal::ZERO);
    for (lot, qty, value) in moves {
        let (qty, back) = (from_db(qty), returned.entry(lot).or_default());
        if qty < Decimal::ZERO {
            *back -= qty; // a return undoes the issue of that lot before it
            continue;
        }
        let undone = qty.min(*back);
        *back -= undone;
        let take = left.min(qty - undone);
        left -= take;
        cost += from_db(value) * take / qty;
    }
    Ok(cost)
}

const WO_SQL: &str = "SELECT w.*, i.code, i.name, i.uom, o.doc_no AS so_no,
    w.scrap_qty + COALESCE((SELECT SUM(scrap_qty) FROM wo_operations WHERE wo_id=w.id),0) AS total_scrap FROM work_orders w
    JOIN items i ON i.id=w.item_id LEFT JOIN orders o ON o.id=w.so_id";

fn wo_from_row(r: &Row) -> rusqlite::Result<WorkOrder> {
    Ok(WorkOrder {
        id: r.get("id")?,
        wo_no: r.get("wo_no")?,
        item_id: r.get("item_id")?,
        code: r.get("code")?,
        name: r.get("name")?,
        uom: r.get("uom")?,
        qty: from_db(r.get("qty")?),
        produced_qty: from_db(r.get("produced_qty")?),
        scrap_qty: from_db(r.get("scrap_qty")?),
        total_scrap: from_db(r.get("total_scrap")?),
        status: WoStatus::parse(&r.get::<_, String>("status")?),
        wo_date: r.get("wo_date")?,
        due_date: r.get("due_date")?,
        so_no: r.get("so_no")?,
        out_lot: r.get("out_lot")?,
        remarks: r.get("remarks")?,
    })
}

impl Db {
    // ---------- BOM ----------
    pub fn bom(&self, parent_id: i64) -> Result<Vec<BomLine>> {
        let mut st = self.conn.prepare(
            "SELECT b.id, b.component_id, i.code, i.name, i.uom, b.qty_per FROM boms b
             JOIN items i ON i.id=b.component_id WHERE b.parent_id=?1 ORDER BY i.code",
        )?;
        let rows = st
            .query_map([parent_id], |r| {
                Ok(BomLine {
                    id: r.get(0)?,
                    component_id: r.get(1)?,
                    code: r.get(2)?,
                    name: r.get(3)?,
                    uom: r.get(4)?,
                    qty_per: from_db(r.get(5)?),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Ids of items that have a BOM.
    pub fn bom_parents(&self) -> Result<Vec<i64>> {
        let mut st = self.conn.prepare("SELECT DISTINCT parent_id FROM boms")?;
        let rows = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Add a component, or change its quantity if already present.
    pub fn save_bom_line(&mut self, parent_id: i64, component_id: i64, qty_per: Decimal) -> Result<()> {
        let qty_per = positive(qty_per, "Quantity per unit")?;
        // Walk down from the component; meeting the parent means a cycle.
        // UNION (not UNION ALL) drops repeats, so the walk always ends.
        let circular: bool = self.conn.query_row(
            "WITH RECURSIVE below(id) AS (
                 SELECT ?1 UNION SELECT b.component_id FROM boms b JOIN below ON b.parent_id=below.id)
             SELECT EXISTS(SELECT 1 FROM below WHERE id=?2)",
            [component_id, parent_id],
            |r| r.get(0),
        )?;
        if circular {
            return rule("That would make the BOM circular (an item cannot contain itself).");
        }
        self.conn.execute(
            "INSERT INTO boms (parent_id,component_id,qty_per) VALUES (?1,?2,?3)
             ON CONFLICT(parent_id,component_id) DO UPDATE SET qty_per=excluded.qty_per",
            params![parent_id, component_id, to_db(qty_per)?],
        )?;
        Ok(())
    }

    pub fn delete_bom_line(&mut self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM boms WHERE id=?1", [id])?;
        Ok(())
    }

    // ---------- routing and job cards ----------
    pub fn routing(&self, item_id: i64) -> Result<Vec<Value>> {
        rows(
            &self.conn,
            "SELECT r.id, r.seq, r.operation, r.work_center_id, w.code AS work_center, r.setup_min AS \"setup_min#\", r.run_min AS \"run_min#\"
             FROM routings r JOIN work_centers w ON w.id=r.work_center_id WHERE r.item_id=?1 ORDER BY r.seq",
            &[&item_id],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_routing_line(&mut self, id: i64, item_id: i64, seq: i64, operation: &str, work_center_id: i64, setup_min: Decimal, run_min: Decimal) -> Result<()> {
        if operation.trim().is_empty() || !(1..=999).contains(&seq) {
            return rule("Enter a sequence number from 1 to 999 and the operation name.");
        }
        let (setup, run) = (to_db(not_negative(setup_min, "Setup time")?)?, to_db(not_negative(run_min, "Run time")?)?);
        let r = if id == 0 {
            self.conn.execute(
                "INSERT INTO routings (item_id,seq,operation,work_center_id,setup_min,run_min) VALUES (?1,?2,?3,?4,?5,?6)",
                params![item_id, seq, operation.trim(), work_center_id, setup, run],
            )
        } else {
            self.conn.execute(
                "UPDATE routings SET seq=?1,operation=?2,work_center_id=?3,setup_min=?4,run_min=?5 WHERE id=?6",
                params![seq, operation.trim(), work_center_id, setup, run, id],
            )
        };
        r.map_err(|e| friendly(e, &format!("Operation number {seq}")))?;
        Ok(())
    }

    pub fn delete_routing_line(&mut self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM routings WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn wo_operations(&self, wo_id: i64) -> Result<Vec<Value>> {
        rows(
            &self.conn,
            "SELECT o.id, o.seq, o.operation, w.code AS work_center, o.setup_min AS \"setup_min#\", o.run_min AS \"run_min#\", o.good_qty AS \"good#\", o.scrap_qty AS \"scrap#\",
                    COALESCE((SELECT SUM(minutes) FROM job_logs WHERE op_id=o.id),0) AS \"minutes#\"
             FROM wo_operations o JOIN work_centers w ON w.id=o.work_center_id WHERE o.wo_id=?1 ORDER BY o.seq",
            &[&wo_id],
        )
    }

    /// Log work on one operation. Pieces cannot overtake the previous operation.
    pub fn log_job(&mut self, op_id: i64, good: Decimal, scrap: Decimal, minutes: Decimal, operator: &str, remarks: &str) -> Result<()> {
        let (good, scrap, minutes) = (not_negative(good, "Good quantity")?, not_negative(scrap, "Scrap quantity")?, not_negative(minutes, "Minutes")?);
        if (good + scrap + minutes).is_zero() {
            return rule("Enter a quantity or the time worked.");
        }
        let (wo_id, seq, done): (i64, i64, i64) =
            self.conn.query_row("SELECT wo_id, seq, good_qty+scrap_qty FROM wo_operations WHERE id=?1", [op_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        self.active_wo(wo_id)?;
        let total = from_db(done) + good + scrap;
        let before: Option<i64> = self.conn.query_row(
            "SELECT (SELECT good_qty FROM wo_operations WHERE wo_id=?1 AND seq<?2 ORDER BY seq DESC LIMIT 1)", [wo_id, seq], |r| r.get(0))?;
        match before {
            Some(b) if total > from_db(b) => {
                return rule(format!("The previous operation has passed only {} pieces; this would make {total}.", from_db(b)));
            }
            None => self.check_material(wo_id, total)?,
            _ => {}
        }
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO job_logs (op_id,log_date,operator,good,scrap,minutes,remarks) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![op_id, today(&tx)?, operator.trim(), to_db(good)?, to_db(scrap)?, to_db(minutes)?, remarks.trim()],
        )?;
        tx.execute("UPDATE wo_operations SET good_qty=good_qty+?1, scrap_qty=scrap_qty+?2 WHERE id=?3", params![to_db(good)?, to_db(scrap)?, op_id])?;
        tx.commit()?;
        Ok(())
    }

    // ---------- work orders ----------
    pub fn list_wos(&self, search: &str) -> Result<Vec<WorkOrder>> {
        let mut st = self.conn.prepare(&format!(
            "{WO_SQL} WHERE w.wo_no LIKE ?1 OR i.code LIKE ?1 OR i.name LIKE ?1 OR w.status LIKE ?1
             OR w.out_lot LIKE ?1 OR o.doc_no LIKE ?1 ORDER BY w.id DESC"
        ))?;
        let rows = st.query_map([format!("%{search}%")], wo_from_row)?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn wo_materials(&self, wo_id: i64) -> Result<Vec<WoMaterial>> {
        let mut st = self.conn.prepare(
            "SELECT m.*, i.code, i.name, i.uom,
                    (SELECT COALESCE(SUM(qty),0) FROM stock_moves s WHERE s.item_id=m.item_id) AS on_hand
             FROM wo_materials m JOIN items i ON i.id=m.item_id WHERE m.wo_id=?1 ORDER BY i.code",
        )?;
        let rows = st
            .query_map([wo_id], |r| {
                let (required, issued) = (from_db(r.get("required_qty")?), from_db(r.get("issued_qty")?));
                Ok(WoMaterial {
                    id: r.get("id")?,
                    item_id: r.get("item_id")?,
                    code: r.get("code")?,
                    name: r.get("name")?,
                    uom: r.get("uom")?,
                    qty_per: from_db(r.get("qty_per")?),
                    required_qty: required,
                    issued_qty: issued,
                    pending: (required - issued).max(Decimal::ZERO),
                    on_hand: from_db(r.get("on_hand")?),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Issues and production posted against a work order.
    pub fn wo_moves(&self, wo_no: &str) -> Result<Vec<Move>> {
        moves(&self.conn, "WHERE m.ref_type IN ('ISSUE','PROD') AND m.ref_no=?1 ORDER BY m.id", [wo_no])
    }

    /// The BOM is copied into the work order, so later BOM edits do not
    /// change work already released. Returns the new number.
    pub fn create_wo(&mut self, n: &NewWo) -> Result<String> {
        let (item_id, qty) = (n.item_id, positive(n.qty, "Quantity")?);
        let due = opt_date(&self.conn, &n.due_date)?;
        let bom = self.bom(item_id)?;
        if bom.is_empty() {
            return rule("This item has no BOM. Define its BOM first.");
        }
        let tx = self.conn.transaction()?;
        let wo_no = next_no(&tx, "WO", "work_orders", "wo_no", &crate::today(&tx)?)?;
        let out_lot = if n.out_lot.trim().is_empty() { wo_no.as_str() } else { n.out_lot.trim() };
        // A shared lot number would mix two batches' histories in the trace.
        let taken: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM work_orders WHERE item_id=?1 AND out_lot=?2 AND status<>'Cancelled')
                 OR EXISTS(SELECT 1 FROM stock_moves WHERE item_id=?1 AND lot_no=?2)",
            params![item_id, out_lot],
            |r| r.get(0),
        )?;
        if taken {
            return rule(format!("Lot {out_lot} is already used for this item."));
        }
        tx.execute(
            "INSERT INTO work_orders (wo_no,item_id,qty,wo_date,so_id,out_lot,remarks,due_date) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![wo_no, item_id, to_db(qty)?, today(&tx)?, n.so_id, out_lot, n.remarks.trim(), due],
        )?;
        let wo_id = tx.last_insert_rowid();
        for b in &bom {
            // Round up, so the issued material always covers the full quantity.
            let need = (b.qty_per * qty).round_dp_with_strategy(6, RoundingStrategy::AwayFromZero);
            tx.execute(
                "INSERT INTO wo_materials (wo_id,item_id,qty_per,required_qty) VALUES (?1,?2,?3,?4)",
                params![wo_id, b.component_id, to_db(b.qty_per)?, to_db(need)?],
            )?;
        }
        tx.execute(
            "INSERT INTO wo_operations (wo_id,seq,operation,work_center_id,setup_min,run_min)
             SELECT ?1,seq,operation,work_center_id,setup_min,run_min FROM routings WHERE item_id=?2 ORDER BY seq",
            [wo_id, item_id],
        )?;
        tx.commit()?;
        Ok(wo_no)
    }

    fn active_wo(&self, id: i64) -> Result<WorkOrder> {
        let w = self.conn.query_row(&format!("{WO_SQL} WHERE w.id=?1"), [id], wo_from_row)?;
        match w.status {
            WoStatus::Open | WoStatus::InProgress => Ok(w),
            WoStatus::Completed | WoStatus::Cancelled => {
                rule(format!("Work order is {}.", w.status.as_str().to_lowercase()))
            }
        }
    }

    /// Issue material to a work order. `allow_extra` permits more than the BOM
    /// quantity, which is needed to replace scrap.
    pub fn issue_materials(&mut self, wo_id: i64, todo: &[IssueLine], allow_extra: bool, remarks: &str) -> Result<()> {
        let w = self.active_wo(wo_id)?;
        let mats = self.wo_materials(wo_id)?;
        let tx = self.conn.transaction()?;
        let mut any = false;
        for t in todo.iter().filter(|t| !t.qty.is_zero()) {
            any = true;
            let qty = positive(t.qty, "Quantity")?;
            let Some(m) = mats.iter().find(|m| m.id == t.material_id) else {
                return rule("Material does not belong to this work order.");
            };
            let updated = tx.execute(
                "UPDATE wo_materials SET issued_qty=issued_qty+?1
                 WHERE id=?2 AND (?3 OR issued_qty+?1<=required_qty)",
                params![to_db(qty)?, m.id, allow_extra],
            )?;
            if updated == 0 {
                return rule(format!("{}: {qty} exceeds pending {}. Tick 'Allow extra' to replace scrap.", m.code, m.pending));
            }
            for (lot, q) in allocate(&tx, m.item_id, qty, t.lot.as_deref())? {
                insert_move(&tx, NewMove { item_id: m.item_id, qty: -q, value: None, ref_type: "ISSUE", ref_no: &w.wo_no, lot: &lot, remarks })?;
            }
        }
        if !any {
            return rule("Enter a quantity for at least one material.");
        }
        tx.execute("UPDATE work_orders SET status='In progress' WHERE id=?1", [wo_id])?;
        tx.commit()?;
        Ok(())
    }

    /// Return unused material to stores. Material already consumed by reported
    /// output cannot come back.
    pub fn return_material(&mut self, wo_id: i64, material_id: i64, qty: Decimal, lot: &str) -> Result<()> {
        let w = self.active_wo(wo_id)?;
        let qty = positive(qty, "Quantity")?;
        let mats = self.wo_materials(wo_id)?;
        let Some(m) = mats.iter().find(|m| m.id == material_id) else {
            return rule("Material does not belong to this work order.");
        };
        let free = m.issued_qty - self.units_used(&w)? * m.qty_per;
        if qty > free {
            return rule(format!("{}: only {} {} is unused.", m.code, free.normalize(), m.uom));
        }
        let tx = self.conn.transaction()?;
        let (out, value): (i64, i64) = tx.query_row(
            "SELECT COALESCE(-SUM(qty),0), COALESCE(-SUM(value),0) FROM stock_moves WHERE ref_type='ISSUE' AND ref_no=?1 AND item_id=?2 AND lot_no=?3",
            params![w.wo_no, m.item_id, lot],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (out, value) = (from_db(out), from_db(value));
        if qty > out {
            return rule(format!("{}: only {out} of that lot was issued here.", m.code));
        }
        let value = if qty == out { value } else { last_issued(&tx, &w.wo_no, m.item_id, Some(lot), qty)? };
        // The output may already have taken part of this cost, if an older lot comes back.
        let value = value.min(wip_value(&tx, &w.wo_no)?).max(Decimal::ZERO);
        insert_move(&tx, NewMove { item_id: m.item_id, qty, value: Some(value), ref_type: "ISSUE", ref_no: &w.wo_no, lot, remarks: "Returned to stores" })?;
        tx.execute("UPDATE wo_materials SET issued_qty=issued_qty-?1 WHERE id=?2", params![to_db(qty)?, m.id])?;
        tx.commit()?;
        Ok(())
    }

    /// Units that have consumed material: good output plus all scrap.
    fn units_used(&self, w: &WorkOrder) -> Result<Decimal> {
        // Pieces past the first operation have used their material even if the
        // work order's output has not been reported yet.
        let (first_good, op_scrap): (i64, i64) = self.conn.query_row(
            "SELECT COALESCE((SELECT good_qty+scrap_qty FROM wo_operations WHERE wo_id=?1 ORDER BY seq LIMIT 1),0),
                    COALESCE((SELECT SUM(scrap_qty) FROM wo_operations WHERE wo_id=?1),0)",
            [w.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((w.produced_qty + w.scrap_qty + from_db(op_scrap)).max(from_db(first_good)))
    }

    /// Refuse output that the issued material cannot support, so every finished
    /// lot has a recorded source.
    fn check_material(&self, wo_id: i64, units: Decimal) -> Result<()> {
        for m in self.wo_materials(wo_id)? {
            let need = units * m.qty_per;
            if need > m.issued_qty {
                return rule(format!(
                    "Not enough {} issued: {units} units (good + scrap) need {} {}, only {} issued.",
                    m.code, need.normalize(), m.uom, m.issued_qty
                ));
            }
        }
        Ok(())
    }

    /// Report good and scrap output. Good pieces enter stock in the output lot
    /// at the cost of the material used.
    pub fn report_production(&mut self, wo_id: i64, good: Decimal, scrap: Decimal, remarks: &str) -> Result<WoStatus> {
        let (good, scrap) = (not_negative(good, "Good quantity")?, not_negative(scrap, "Scrap quantity")?);
        if (good + scrap).is_zero() {
            return rule("Enter a good or scrap quantity.");
        }
        let w = self.active_wo(wo_id)?;
        let produced = w.produced_qty + good;
        if produced > w.qty {
            return rule(format!("Only {} left to produce on this work order.", w.qty - w.produced_qty));
        }
        let (ops, last_good, op_scrap): (i64, i64, i64) = self.conn.query_row(
            "SELECT COUNT(*), COALESCE((SELECT good_qty FROM wo_operations WHERE wo_id=?1 ORDER BY seq DESC LIMIT 1),0), COALESCE(SUM(scrap_qty),0) FROM wo_operations WHERE wo_id=?1",
            [wo_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let finished = produced + w.scrap_qty + scrap;
        if ops > 0 && finished > from_db(last_good) {
            return rule(format!("The last operation has passed only {} pieces. Log its job card first.", from_db(last_good)));
        }
        self.check_material(wo_id, finished + from_db(op_scrap))?;
        let mats = self.wo_materials(wo_id)?;
        let status = if produced == w.qty { WoStatus::Completed } else { WoStatus::InProgress };
        let tx = self.conn.transaction()?;
        if good > Decimal::ZERO {
            // Each good piece takes an equal share of the cost still in process,
            // so scrap is absorbed and nothing is left when the order completes.
            let wip = wip_value(&tx, &w.wo_no)?;
            let value = if produced == w.qty {
                wip
            } else {
                // Material beyond what the order still needs has no part in this. And a piece
                // costs at least its own material: the rest may not have been issued yet.
                let (to_make, used) = (w.qty - w.produced_qty, w.produced_qty + w.scrap_qty + from_db(op_scrap));
                let (mut own, mut surplus) = (Decimal::ZERO, Decimal::ZERO);
                for m in &mats {
                    let unused = m.issued_qty - used * m.qty_per;
                    let last = |qty: Decimal| last_issued(&tx, &w.wo_no, m.item_id, None, qty);
                    own += last(unused)? - last(unused - good * m.qty_per)?;
                    surplus += last(unused - to_make * m.qty_per)?;
                }
                ((wip - surplus) * good / to_make).max(own).min(wip)
            };
            insert_move(&tx, NewMove { item_id: w.item_id, qty: good, value: Some(value), ref_type: "PROD", ref_no: &w.wo_no, lot: &w.out_lot, remarks })?;
            let needs_qc: bool = tx.query_row("SELECT needs_qc FROM items WHERE id=?1", [w.item_id], |r| r.get(0))?;
            if needs_qc {
                quality::hold(&tx, w.item_id, &w.out_lot, good, "Final", &w.wo_no)?;
            }
        }
        tx.execute(
            "UPDATE work_orders SET produced_qty=?1, scrap_qty=scrap_qty+?2, status=?3 WHERE id=?4",
            params![to_db(produced)?, to_db(scrap)?, status.as_str(), wo_id],
        )?;
        tx.commit()?;
        Ok(status)
    }

    /// Finish early with less than the planned quantity. Cost still in process
    /// becomes a production loss, so return unused material first.
    pub fn close_wo(&mut self, id: i64) -> Result<()> {
        let w = self.active_wo(id)?;
        if w.status == WoStatus::Open {
            return rule("Nothing has been issued yet. Cancel the work order instead.");
        }
        let tx = self.conn.transaction()?;
        let left = wip_value(&tx, &w.wo_no)?;
        if !left.is_zero() {
            post(&tx, &today(&tx)?, "Stock", &w.wo_no, "Work order closed early", &[(ac::LOSS, None, left), (ac::WIP, None, -left)])?;
        }
        tx.execute("UPDATE work_orders SET status='Completed' WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn cancel_wo(&mut self, id: i64) -> Result<()> {
        if self.active_wo(id)?.status != WoStatus::Open {
            return rule("Material has already been issued; close the work order instead.");
        }
        self.conn.execute("UPDATE work_orders SET status='Cancelled' WHERE id=?1", [id])?;
        Ok(())
    }
}
