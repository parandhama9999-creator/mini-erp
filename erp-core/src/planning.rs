//! Material requirements planning and stock position.

use std::collections::HashMap;

use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::Value;

use crate::{from_db, rows, Db, Item, Result};

#[derive(Debug, Clone, Serialize)]
pub struct PlanLine {
    pub id: i64,
    pub code: String,
    pub name: String,
    pub uom: String,
    pub on_hand: Decimal,
    /// Open purchase orders plus unfinished work orders.
    pub incoming: Decimal,
    /// Sales orders, material for released work orders, and material for the
    /// work orders suggested here.
    pub demand: Decimal,
    pub reorder_level: Decimal,
    /// How much to make or buy.
    pub suggest: Decimal,
    /// "Make" for items with a BOM, otherwise "Buy".
    pub action: &'static str,
    pub supplier_id: Option<i64>,
}

impl Db {
    fn sums(&self, sql: &str) -> Result<HashMap<i64, Decimal>> {
        let mut st = self.conn.prepare(sql)?;
        let m = st.query_map([], |r| Ok((r.get(0)?, from_db(r.get(1)?))))?.collect::<rusqlite::Result<_>>()?;
        Ok(m)
    }

    /// Net requirements, exploded through every BOM level. Only shortages are returned.
    pub fn plan(&self) -> Result<Vec<PlanLine>> {
        let mut demand = self.sums(
            "SELECT item_id, SUM(q) FROM (
                SELECT l.item_id, l.qty-l.done_qty AS q FROM order_lines l JOIN orders o ON o.id=l.order_id WHERE o.kind='SO' AND o.status IN ('Open','Partial')
                UNION ALL SELECT m.item_id, MAX(m.required_qty-m.issued_qty,0) FROM wo_materials m JOIN work_orders w ON w.id=m.wo_id WHERE w.status IN ('Open','In progress')
             ) GROUP BY item_id",
        )?;
        let incoming = self.sums(
            "SELECT item_id, SUM(q) FROM (
                SELECT l.item_id, l.qty-l.done_qty AS q FROM order_lines l JOIN orders o ON o.id=l.order_id WHERE o.kind='PO' AND o.status IN ('Open','Partial')
                UNION ALL SELECT item_id, qty-produced_qty FROM work_orders WHERE status IN ('Open','In progress')
             ) GROUP BY item_id",
        )?;
        let mut st = self.conn.prepare("SELECT parent_id, component_id, qty_per FROM boms")?;
        let edges: Vec<(i64, i64, Decimal)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, from_db(r.get(2)?))))?.collect::<rusqlite::Result<_>>()?;

        // Visit parents before their components, so that a component's demand is
        // complete by the time it is netted. BOMs are never circular.
        let items: HashMap<i64, Item> = self.list_items("")?.into_iter().map(|i| (i.id, i)).collect();
        let mut waiting: HashMap<i64, usize> = items.keys().map(|id| (*id, 0)).collect();
        for (_, c, _) in &edges {
            *waiting.entry(*c).or_default() += 1;
        }
        let mut ready: Vec<i64> = waiting.iter().filter(|(_, n)| **n == 0).map(|(id, _)| *id).collect();
        let mut out = Vec::new();
        while let Some(id) = ready.pop() {
            let it = &items[&id];
            let get = |m: &HashMap<i64, Decimal>| m.get(&id).copied().unwrap_or_default();
            let (need, coming) = (get(&demand), get(&incoming));
            let mut suggest = (need + it.reorder_level - it.on_hand - coming).max(Decimal::ZERO);
            if it.uom.eq_ignore_ascii_case("NOS") {
                suggest = suggest.ceil();
            }
            let mut made = false;
            for (_, c, per) in edges.iter().filter(|(p, _, _)| *p == id) {
                made = true;
                *demand.entry(*c).or_default() += suggest * per;
                let n = waiting.get_mut(c).expect("component is an item");
                *n -= 1;
                if *n == 0 {
                    ready.push(*c);
                }
            }
            if suggest > Decimal::ZERO {
                out.push(PlanLine {
                    id, code: it.code.clone(), name: it.name.clone(), uom: it.uom.clone(), on_hand: it.on_hand, incoming: coming, demand: need,
                    reorder_level: it.reorder_level, suggest: suggest.normalize(), action: if made { "Make" } else { "Buy" }, supplier_id: it.supplier_id,
                });
            }
        }
        out.sort_by(|a, b| (b.action, &a.code).cmp(&(a.action, &b.code)));
        Ok(out)
    }

    /// One row per item: on hand, on hold, reserved, incoming and value.
    pub fn stock_position(&self, search: &str) -> Result<Vec<Value>> {
        let like = format!("%{search}%");
        rows(
            &self.conn,
            "WITH s AS (SELECT item_id, lot_no, SUM(qty) AS q, SUM(value) AS v FROM stock_moves GROUP BY item_id, lot_no)
             SELECT i.id, i.code, i.name, i.uom, i.category, i.reorder_level AS \"reorder_level#\",
                    COALESCE((SELECT SUM(q) FROM s WHERE item_id=i.id),0) AS \"on_hand#\",
                    COALESCE((SELECT SUM(q) FROM s WHERE item_id=i.id AND EXISTS(SELECT 1 FROM inspections n WHERE n.item_id=s.item_id AND n.lot_no=s.lot_no AND n.status='Pending')),0) AS \"on_hold#\",
                    COALESCE((SELECT SUM(l.qty-l.done_qty) FROM order_lines l JOIN orders o ON o.id=l.order_id WHERE l.item_id=i.id AND o.kind='SO' AND o.status IN ('Open','Partial')),0) AS \"reserved#\",
                    COALESCE((SELECT SUM(l.qty-l.done_qty) FROM order_lines l JOIN orders o ON o.id=l.order_id WHERE l.item_id=i.id AND o.kind='PO' AND o.status IN ('Open','Partial')),0) AS \"on_order#\",
                    COALESCE((SELECT SUM(v) FROM s WHERE item_id=i.id),0) AS \"value#\"
             FROM items i WHERE i.code LIKE ?1 OR i.name LIKE ?1 OR i.category LIKE ?1 ORDER BY i.code",
            &[&like],
        )
    }
}
