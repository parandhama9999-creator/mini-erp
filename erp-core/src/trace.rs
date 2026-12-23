//! Lot genealogy, built from the stock ledger.

use std::collections::HashSet;

use rusqlite::params;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::stock::lot_text;
use crate::{from_db, Db, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// Where did this lot come from?
    Back,
    /// Where did this lot go?
    Forward,
}

#[derive(Debug, Clone, Serialize)]
pub struct TraceNode {
    /// lot / wo / grn / dispatch / adj / info
    pub kind: &'static str,
    pub text: String,
    pub children: Vec<TraceNode>,
}

impl TraceNode {
    fn leaf(kind: &'static str, text: String) -> Self {
        TraceNode { kind, text, children: Vec::new() }
    }

    /// Texts of all nodes of one kind, e.g. every customer dispatch.
    pub fn find(&self, kind: &str) -> Vec<&str> {
        let mut out: Vec<&str> = if self.kind == kind { vec![&self.text] } else { vec![] };
        for c in &self.children {
            out.extend(c.find(kind));
        }
        out
    }
}

impl Db {
    pub fn trace(&self, item_id: i64, lot: &str, dir: Direction) -> Result<TraceNode> {
        self.lot_node(item_id, lot, dir, "", &mut HashSet::new())
    }

    fn lot_node(&self, item_id: i64, lot: &str, dir: Direction, prefix: &str, seen: &mut HashSet<(i64, String)>) -> Result<TraceNode> {
        let back = dir == Direction::Back;
        let item = self.get_item(item_id)?;
        let uom = &item.uom;
        let bal = from_db(self.conn.query_row(
            "SELECT COALESCE(SUM(qty),0) FROM stock_moves WHERE item_id=?1 AND lot_no=?2",
            params![item_id, lot],
            |r| r.get(0),
        )?);
        let mut node = TraceNode::leaf(
            "lot",
            format!("{prefix}{} — {} | Lot {} | {bal} {uom} in stock now", item.code, item.name, lot_text(lot)),
        );
        if !seen.insert((item_id, lot.to_string())) {
            node.text.push_str(" (details shown above)");
            return Ok(node);
        }

        // Back: movements that put stock into the lot. Forward: that took it out.
        let mut st = self.conn.prepare(
            "SELECT ref_type, ref_no, SUM(qty), MIN(move_date), GROUP_CONCAT(NULLIF(remarks,''), '; ')
             FROM stock_moves WHERE item_id=?1 AND lot_no=?2
               -- Material returned to stores is netted off its issue.
               AND (CASE WHEN ref_type='ISSUE' THEN 0 ELSE qty>0 END = ?3 OR ref_type='SRET')
             GROUP BY ref_type, ref_no HAVING SUM(qty)<>0 ORDER BY MIN(id)",
        )?;
        type Group = (String, String, i64, String, Option<String>);
        let groups: Vec<Group> = st
            .query_map(params![item_id, lot, back], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?;

        for (ref_type, ref_no, qty, day, remarks) in groups {
            let qty: Decimal = from_db(qty).abs();
            node.children.push(match ref_type.as_str() {
                "GRN" => TraceNode::leaf("grn", format!("Received {qty} {uom} on {day} from supplier {}", self.party_of(&ref_no)?)),
                "DISPATCH" => TraceNode::leaf("dispatch", format!("Dispatched {qty} {uom} on {day} to customer {}", self.party_of(&ref_no)?)),
                "PROD" | "ISSUE" => self.wo_node(&ref_no, dir, format!("{qty} {uom} on {day}"), seen)?,
                "SRET" => TraceNode::leaf("ret", format!("{qty} {uom} returned by the customer on {day} ({ref_no}): {}", remarks.unwrap_or_default())),
                "PRET" => TraceNode::leaf("ret", format!("{qty} {uom} returned to the supplier on {day} ({ref_no}): {}", remarks.unwrap_or_default())),
                "REJECT" => TraceNode::leaf("rej", format!("{qty} {uom} rejected at inspection on {day} ({ref_no}): {}", remarks.unwrap_or_default())),
                "OPEN" => TraceNode::leaf("adj", format!("Opening stock {qty} {uom} on {day}")),
                _ => TraceNode::leaf(
                    "adj",
                    format!("Stock adjustment {}{qty} {uom} on {day}: {}", if back { "+" } else { "-" }, remarks.unwrap_or_default()),
                ),
            });
        }
        if node.children.is_empty() {
            node.children.push(TraceNode::leaf("info", if back { "No receipt found" } else { "Not used or dispatched yet" }.into()));
        }
        Ok(node)
    }

    /// Cross a work order: from its output to its inputs (back), or the reverse.
    fn wo_node(&self, wo_no: &str, dir: Direction, what: String, seen: &mut HashSet<(i64, String)>) -> Result<TraceNode> {
        let (verb, other, prefix) = match dir {
            Direction::Back => ("Produced", "ISSUE", "Used"),
            Direction::Forward => ("Issued", "PROD", "Made"),
        };
        let mut node = TraceNode::leaf("wo", format!("{verb} {what} by work order {wo_no}"));
        if dir == Direction::Forward {
            node.text = format!("{verb} {what} to work order {wo_no}");
        }
        let mut st = self.conn.prepare(
            "SELECT m.item_id, m.lot_no, ABS(SUM(m.qty)), i.uom FROM stock_moves m JOIN items i ON i.id=m.item_id
             WHERE m.ref_type=?1 AND m.ref_no=?2 GROUP BY m.item_id, m.lot_no HAVING SUM(m.qty)<>0 ORDER BY MIN(m.id)",
        )?;
        let links: Vec<(i64, String, i64, String)> = st
            .query_map([other, wo_no], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (item_id, lot, qty, uom) in links {
            let prefix = format!("{prefix} {} {uom}: ", from_db(qty));
            node.children.push(self.lot_node(item_id, &lot, dir, &prefix, seen)?);
        }
        if node.children.is_empty() {
            node.children.push(TraceNode::leaf("info", "No output reported yet".into()));
        }
        Ok(node)
    }

    /// "Name (GRN-2026-0001, PO-2026-0001)" for a shipment number.
    fn party_of(&self, doc_no: &str) -> Result<String> {
        Ok(self.conn.query_row(
            "SELECT p.name || ' (' || s.doc_no || ', ' || o.doc_no || ')' FROM shipments s JOIN orders o ON o.id=s.order_id JOIN parties p ON p.id=o.party_id WHERE s.doc_no=?1",
            [doc_no],
            |r| r.get(0),
        )?)
    }
}
