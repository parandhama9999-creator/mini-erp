//! Stock ledger: valued movements, lot balances and FIFO allocation.

use rusqlite::{params, Connection};
use rust_decimal::Decimal;
use serde::Serialize;

use crate::accounts::{ac, post};
use crate::{from_db, money, positive, rule, to_db, today, Db, Result};

#[derive(Debug, Clone, Serialize)]
pub struct LotBalance {
    pub lot_no: String,
    pub qty: Decimal,
    pub first_date: String,
    /// Waiting for inspection, so it cannot be used or dispatched.
    pub on_hold: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Move {
    pub id: i64,
    pub move_date: String,
    pub item_id: i64,
    pub code: String,
    pub name: String,
    pub qty: Decimal,
    pub value: Decimal,
    pub ref_type: String,
    pub ref_no: String,
    pub lot_no: String,
    pub remarks: String,
}

pub(crate) fn lot_text(lot: &str) -> &str {
    if lot.is_empty() { "(no lot)" } else { lot }
}

/// One signed ledger entry to be written.
pub(crate) struct NewMove<'a> {
    pub item_id: i64,
    pub qty: Decimal,
    /// Total value of an inflow. None = the item's current average cost.
    pub value: Option<Decimal>,
    pub ref_type: &'a str,
    pub ref_no: &'a str,
    pub lot: &'a str,
    pub remarks: &'a str,
}

/// Write a movement and its accounting entry. Returns the signed value.
///
/// Stock is valued at moving average: an outflow takes its share of the item's
/// total value, and the last piece takes whatever is left, so an item with no
/// stock always has exactly zero value.
pub(crate) fn insert_move(conn: &Connection, m: NewMove) -> Result<Decimal> {
    let (q, v): (i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(qty),0), COALESCE(SUM(value),0) FROM stock_moves WHERE item_id=?1",
        [m.item_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (q, v) = (from_db(q), from_db(v));
    let value = match m.value {
        Some(v) => money(v),
        None if -m.qty == q => -v,
        None if q > Decimal::ZERO => money(v / q * m.qty),
        None => {
            let std: i64 = conn.query_row("SELECT cost_price FROM items WHERE id=?1", [m.item_id], |r| r.get(0))?;
            money(from_db(std) * m.qty)
        }
    };
    let day = today(conn)?;
    conn.execute(
        "INSERT INTO stock_moves (move_date,item_id,qty,value,ref_type,ref_no,lot_no,remarks) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![day, m.item_id, to_db(m.qty)?, to_db(value)?, m.ref_type, m.ref_no, m.lot, m.remarks],
    )?;
    let (contra, what) = match m.ref_type {
        "GRN" => (ac::GRNI, "Goods received"),
        "PRET" => (ac::GRNI, "Returned to supplier"),
        "DISPATCH" => (ac::COGS, "Dispatched"),
        "SRET" => (ac::COGS, "Returned by customer"),
        "ISSUE" => (ac::WIP, "Material issued"),
        "PROD" => (ac::WIP, "Produced"),
        "OPEN" => (ac::OPENING, "Opening stock"),
        "REJECT" => (ac::LOSS, "Rejected at inspection"),
        _ => (ac::STOCK_ADJ, "Stock adjustment"),
    };
    if !value.is_zero() {
        let code: String = conn.query_row("SELECT code FROM items WHERE id=?1", [m.item_id], |r| r.get(0))?;
        post(conn, &day, "Stock", m.ref_no, &format!("{what}: {code} x {}", m.qty.abs()), &[(ac::INVENTORY, None, value), (contra, None, -value)])?;
    }
    Ok(value)
}

const LOT_SQL: &str = "SELECT lot_no, SUM(qty), MIN(move_date),
        EXISTS(SELECT 1 FROM inspections q WHERE q.item_id=m.item_id AND q.lot_no=m.lot_no AND q.status='Pending')
     FROM stock_moves m WHERE item_id=?1 GROUP BY lot_no HAVING ?2 OR SUM(qty) > 0 ORDER BY MIN(id)";

/// Lots of an item, oldest first (by first movement).
pub(crate) fn lots(conn: &Connection, item_id: i64, include_empty: bool) -> Result<Vec<LotBalance>> {
    let mut st = conn.prepare(LOT_SQL)?;
    let rows = st
        .query_map(params![item_id, include_empty], |r| {
            Ok(LotBalance { lot_no: r.get(0)?, qty: from_db(r.get(1)?), first_date: r.get(2)?, on_hold: r.get(3)? })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Split `qty` over released lots. `lot` = None means FIFO, otherwise that lot only.
///
/// Call it inside the same transaction that writes the moves, so that a second
/// line for the same item sees what the first line already took.
pub(crate) fn allocate(conn: &Connection, item_id: i64, qty: Decimal, lot: Option<&str>) -> Result<Vec<(String, Decimal)>> {
    let code: String = conn.query_row("SELECT code FROM items WHERE id=?1", [item_id], |r| r.get(0))?;
    let all = lots(conn, item_id, false)?;
    if let Some(lot) = lot {
        let found = all.iter().find(|b| b.lot_no == lot);
        if found.is_some_and(|b| b.on_hold) {
            return rule(format!("{code}: lot {} is on hold until its inspection is done.", lot_text(lot)));
        }
        let bal = found.map_or(Decimal::ZERO, |b| b.qty);
        if qty > bal {
            return rule(format!("{code}: lot {} has only {bal}, need {qty}.", lot_text(lot)));
        }
        return Ok(vec![(lot.to_string(), qty)]);
    }
    let held: Decimal = all.iter().filter(|b| b.on_hold).map(|b| b.qty).sum();
    let (mut out, mut left) = (Vec::new(), qty);
    for b in all.into_iter().filter(|b| !b.on_hold) {
        if left <= Decimal::ZERO {
            break;
        }
        let take = left.min(b.qty);
        left -= take;
        out.push((b.lot_no, take));
    }
    if left > Decimal::ZERO {
        let hint = if held > Decimal::ZERO { format!(" Another {held} is on hold for inspection.") } else { String::new() };
        return rule(format!("{code}: only {} in stock, need {qty}.{hint}", qty - left));
    }
    Ok(out)
}

pub(crate) fn moves(conn: &Connection, filter: &str, args: impl rusqlite::Params) -> Result<Vec<Move>> {
    let mut st = conn.prepare(&format!("SELECT m.*, i.code, i.name FROM stock_moves m JOIN items i ON i.id=m.item_id {filter}"))?;
    let rows = st
        .query_map(args, |r| {
            Ok(Move {
                id: r.get("id")?,
                move_date: r.get("move_date")?,
                item_id: r.get("item_id")?,
                code: r.get("code")?,
                name: r.get("name")?,
                qty: from_db(r.get("qty")?),
                value: from_db(r.get("value")?),
                ref_type: r.get("ref_type")?,
                ref_no: r.get("ref_no")?,
                lot_no: r.get("lot_no")?,
                remarks: r.get("remarks")?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

impl Db {
    pub fn lot_balances(&self, item_id: i64, include_empty: bool) -> Result<Vec<LotBalance>> {
        lots(&self.conn, item_id, include_empty)
    }

    /// Newest first; all items (latest 500) when `item_id` is None.
    pub fn ledger(&self, item_id: Option<i64>) -> Result<Vec<Move>> {
        match item_id {
            Some(id) => moves(&self.conn, "WHERE m.item_id=?1 ORDER BY m.id DESC LIMIT 500", [id]),
            None => moves(&self.conn, "ORDER BY m.id DESC LIMIT 500", []),
        }
    }

    /// Stock you already owned when starting to use the ERP, at `rate` each.
    pub fn opening_stock(&mut self, item_id: i64, qty: Decimal, rate: Decimal, lot: &str) -> Result<()> {
        let qty = positive(qty, "Quantity")?;
        let rate = crate::not_negative(rate, "Rate")?;
        let tx = self.conn.transaction()?;
        insert_move(&tx, NewMove { item_id, qty, value: Some(qty * rate), ref_type: "OPEN", ref_no: "", lot: lot.trim(), remarks: "Opening stock" })?;
        tx.commit()?;
        Ok(())
    }

    /// +qty goes into `lot`. -qty comes out of `lot`, or FIFO when None.
    pub fn adjust_stock(&mut self, item_id: i64, qty: Decimal, reason: &str, lot: Option<&str>) -> Result<()> {
        let reason = reason.trim();
        if reason.is_empty() {
            return rule("A reason is required for stock adjustments.");
        }
        let qty = from_db(to_db(qty)?);
        if qty.is_zero() {
            return rule("Adjustment quantity cannot be zero.");
        }
        let tx = self.conn.transaction()?;
        let parts = if qty > Decimal::ZERO {
            vec![(lot.unwrap_or("").trim().to_string(), qty)]
        } else {
            allocate(&tx, item_id, -qty, lot)?.into_iter().map(|(l, q)| (l, -q)).collect()
        };
        for (lot, q) in &parts {
            insert_move(&tx, NewMove { item_id, qty: *q, value: None, ref_type: "ADJ", ref_no: "", lot, remarks: reason })?;
        }
        tx.commit()?;
        Ok(())
    }
}
