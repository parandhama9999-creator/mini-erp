//! Quotations, purchase and sales orders, goods receipts and deliveries.

use rusqlite::params;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::stock::{allocate, insert_move, NewMove};
use crate::{doc_date, from_db, money, next_no, not_negative, one, opt_date, positive, quality, rows, rule, to_db, Db, PartyKind, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderKind {
    #[serde(rename = "QT")]
    Quotation,
    #[serde(rename = "SO")]
    Sales,
    #[serde(rename = "PO")]
    Purchase,
}

impl OrderKind {
    pub fn code(self) -> &'static str {
        match self {
            OrderKind::Quotation => "QT",
            OrderKind::Sales => "SO",
            OrderKind::Purchase => "PO",
        }
    }
    pub fn party(self) -> PartyKind {
        match self {
            OrderKind::Purchase => PartyKind::Supplier,
            OrderKind::Quotation | OrderKind::Sales => PartyKind::Customer,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum OrderStatus {
    Open,
    Partial,
    Closed,
    Cancelled,
}

impl OrderStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            OrderStatus::Open => "Open",
            OrderStatus::Partial => "Partial",
            OrderStatus::Closed => "Closed",
            OrderStatus::Cancelled => "Cancelled",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "Partial" => OrderStatus::Partial,
            "Closed" => OrderStatus::Closed,
            "Cancelled" => OrderStatus::Cancelled,
            _ => OrderStatus::Open,
        }
    }
    fn active(self) -> bool {
        matches!(self, OrderStatus::Open | OrderStatus::Partial)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Order {
    pub id: i64,
    pub doc_no: String,
    pub party_id: i64,
    pub party_name: String,
    pub doc_date: String,
    pub due_date: String,
    pub party_ref: String,
    pub status: OrderStatus,
    pub remarks: String,
    pub ship_to: String,
    /// Before GST.
    pub amount: Decimal,
    /// Including GST.
    pub total: Decimal,
}

#[derive(Debug, Clone, Serialize)]
pub struct OrderLine {
    pub id: i64,
    pub item_id: i64,
    pub code: String,
    pub name: String,
    pub hsn: String,
    pub uom: String,
    pub qty: Decimal,
    pub rate: Decimal,
    pub disc_pct: Decimal,
    pub gst_rate: Decimal,
    pub done_qty: Decimal,
    pub billed_qty: Decimal,
    pub pending: Decimal,
    /// Received or dispatched, but not billed yet.
    pub to_bill: Decimal,
    pub amount: Decimal,
}

impl OrderLine {
    pub(crate) fn net_rate(&self) -> Decimal {
        net(self.rate, self.disc_pct)
    }
}

pub(crate) fn net(rate: Decimal, disc_pct: Decimal) -> Decimal {
    rate * (Decimal::ONE_HUNDRED - disc_pct) / Decimal::ONE_HUNDRED
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct NewLine {
    pub item_id: i64,
    pub qty: Decimal,
    pub rate: Decimal,
    #[serde(default)]
    pub disc_pct: Decimal,
    /// None = the item's own rate.
    #[serde(default)]
    pub gst_rate: Option<Decimal>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NewOrder {
    /// 0 = new; otherwise replaces an order nothing has been shipped against.
    #[serde(default)]
    pub id: i64,
    pub kind: OrderKind,
    pub party_id: i64,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub due_date: String,
    #[serde(default)]
    pub party_ref: String,
    #[serde(default)]
    pub remarks: String,
    /// Delivery address, if it is not the party's own.
    #[serde(default)]
    pub ship_to: String,
    pub lines: Vec<NewLine>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FulfilLine {
    pub line_id: i64,
    pub qty: Decimal,
    /// Dispatch only: lot to take from; None = FIFO.
    #[serde(default)]
    pub lot: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Fulfil {
    pub id: i64,
    pub lines: Vec<FulfilLine>,
    /// Receipts: heat or lot number. Blank = the receipt's own number, so
    /// nothing arrives untraceable.
    #[serde(default)]
    pub lot: String,
    #[serde(default)]
    pub party_ref: String,
    #[serde(default)]
    pub transport: String,
    #[serde(default)]
    pub remarks: String,
}

impl Db {
    pub fn list_orders(&self, kind: OrderKind, search: &str) -> Result<Vec<Order>> {
        let mut st = self.conn.prepare(
            "SELECT o.*, p.name AS party_name FROM orders o JOIN parties p ON p.id=o.party_id
             WHERE o.kind=?1 AND (o.doc_no LIKE ?2 OR p.name LIKE ?2 OR o.status LIKE ?2 OR o.party_ref LIKE ?2)
             ORDER BY o.id DESC LIMIT 500",
        )?;
        let mut rows = st
            .query_map(params![kind.code(), format!("%{search}%")], |r| {
                Ok(Order {
                    id: r.get("id")?,
                    doc_no: r.get("doc_no")?,
                    party_id: r.get("party_id")?,
                    party_name: r.get("party_name")?,
                    doc_date: r.get("doc_date")?,
                    due_date: r.get("due_date")?,
                    party_ref: r.get("party_ref")?,
                    status: OrderStatus::parse(&r.get::<_, String>("status")?),
                    remarks: r.get("remarks")?,
                    ship_to: r.get("ship_to")?,
                    amount: Decimal::ZERO,
                    total: Decimal::ZERO,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // Totalled here, not in SQL: millionths * millionths would overflow 64 bits.
        for o in &mut rows {
            for l in self.order_lines(o.id)? {
                o.amount += l.amount;
                o.total += l.amount + money(l.amount * l.gst_rate / Decimal::ONE_HUNDRED);
            }
        }
        Ok(rows)
    }

    pub fn order_lines(&self, order_id: i64) -> Result<Vec<OrderLine>> {
        let mut st = self.conn.prepare(
            "SELECT l.*, i.code, i.name, i.uom, i.hsn FROM order_lines l JOIN items i ON i.id=l.item_id
             WHERE l.order_id=?1 ORDER BY l.id",
        )?;
        let rows = st
            .query_map([order_id], |r| {
                let n = |c: &str| -> rusqlite::Result<Decimal> { Ok(from_db(r.get(c)?)) };
                let (qty, rate, disc, done, billed) = (n("qty")?, n("rate")?, n("disc_pct")?, n("done_qty")?, n("billed_qty")?);
                Ok(OrderLine {
                    id: r.get("id")?,
                    item_id: r.get("item_id")?,
                    code: r.get("code")?,
                    name: r.get("name")?,
                    hsn: r.get("hsn")?,
                    uom: r.get("uom")?,
                    qty,
                    rate,
                    disc_pct: disc,
                    gst_rate: n("gst_rate")?,
                    done_qty: done,
                    billed_qty: billed,
                    pending: qty - done,
                    to_bill: done - billed,
                    amount: money(qty * net(rate, disc)),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Create an order, or replace an untouched one. Returns its number.
    pub fn save_order(&mut self, o: &NewOrder) -> Result<String> {
        let kind = o.kind;
        let ok: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM parties WHERE id=?1 AND kind=?2)",
            params![o.party_id, kind.party().code()],
            |r| r.get(0),
        )?;
        if !ok {
            return rule(format!("Select a {}.", kind.party().label().to_lowercase()));
        }
        if o.lines.is_empty() {
            return rule("Add at least one line.");
        }
        let date = doc_date(&self.conn, &o.date)?;
        let due = opt_date(&self.conn, &o.due_date)?;
        if !due.is_empty() && due < date {
            return rule("The due date is before the order date.");
        }
        let tx = self.conn.transaction()?;
        let (id, doc_no) = if o.id == 0 {
            let no = next_no(&tx, kind.code(), "orders", "doc_no", &date)?;
            tx.execute(
                "INSERT INTO orders (kind,doc_no,party_id,doc_date,due_date,party_ref,remarks,ship_to) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![kind.code(), no, o.party_id, date, due, o.party_ref.trim(), o.remarks.trim(), o.ship_to.trim()],
            )?;
            (tx.last_insert_rowid(), no)
        } else {
            let (no, status): (String, String) =
                tx.query_row("SELECT doc_no, status FROM orders WHERE id=?1 AND kind=?2", params![o.id, kind.code()], |r| Ok((r.get(0)?, r.get(1)?)))?;
            if status != "Open" {
                return rule(format!("{no} is {} and can no longer be edited.", status.to_lowercase()));
            }
            tx.execute(
                "UPDATE orders SET party_id=?1,doc_date=?2,due_date=?3,party_ref=?4,remarks=?5,ship_to=?6 WHERE id=?7",
                params![o.party_id, date, due, o.party_ref.trim(), o.remarks.trim(), o.ship_to.trim(), o.id],
            )?;
            tx.execute("DELETE FROM order_lines WHERE order_id=?1", [o.id])?;
            (o.id, no)
        };
        for l in &o.lines {
            let disc = not_negative(l.disc_pct, "Discount")?;
            if disc > Decimal::ONE_HUNDRED {
                return rule("Discount cannot be more than 100%.");
            }
            let gst = match l.gst_rate {
                Some(g) => to_db(not_negative(g, "GST %")?)?,
                None => tx.query_row("SELECT gst_rate FROM items WHERE id=?1", [l.item_id], |r| r.get(0))?,
            };
            tx.execute(
                "INSERT INTO order_lines (order_id,item_id,qty,rate,disc_pct,gst_rate) VALUES (?1,?2,?3,?4,?5,?6)",
                params![id, l.item_id, to_db(positive(l.qty, "Line quantity")?)?, to_db(not_negative(l.rate, "Rate")?)?, to_db(disc)?, gst],
            )?;
        }
        tx.commit()?;
        Ok(doc_no)
    }

    fn order_head(&self, id: i64) -> Result<(String, String, OrderStatus)> {
        Ok(self.conn.query_row("SELECT kind, doc_no, status FROM orders WHERE id=?1", [id], |r| {
            Ok((r.get(0)?, r.get(1)?, OrderStatus::parse(&r.get::<_, String>(2)?)))
        })?)
    }

    pub fn cancel_order(&mut self, id: i64) -> Result<()> {
        if self.order_head(id)?.2 != OrderStatus::Open {
            return rule("Only open orders with nothing received or dispatched can be cancelled.");
        }
        self.conn.execute("UPDATE orders SET status='Cancelled' WHERE id=?1", [id])?;
        Ok(())
    }

    /// Finish an order that will not be completed in full.
    pub fn close_order(&mut self, id: i64) -> Result<()> {
        if self.order_head(id)?.2 != OrderStatus::Partial {
            return rule("Only partly completed orders can be closed early.");
        }
        self.conn.execute("UPDATE orders SET status='Closed' WHERE id=?1", [id])?;
        Ok(())
    }

    /// Won quotation -> sales order. Returns the sales order number.
    pub fn quote_to_order(&mut self, id: i64, party_ref: &str) -> Result<String> {
        let (kind, no, status) = self.order_head(id)?;
        if kind != "QT" || status != OrderStatus::Open {
            return rule("Only an open quotation can become a sales order.");
        }
        let tx = self.conn.transaction()?;
        let so = next_no(&tx, "SO", "orders", "doc_no", &crate::today(&tx)?)?;
        tx.execute(
            "INSERT INTO orders (kind,doc_no,party_id,doc_date,party_ref,remarks,ship_to) SELECT 'SO',?1,party_id,?2,?3,?4,ship_to FROM orders WHERE id=?5",
            params![so, crate::today(&tx)?, party_ref.trim(), format!("From quotation {no}"), id],
        )?;
        let so_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO order_lines (order_id,item_id,qty,rate,disc_pct,gst_rate) SELECT ?1,item_id,qty,rate,disc_pct,gst_rate FROM order_lines WHERE order_id=?2 ORDER BY id",
            [so_id, id],
        )?;
        tx.execute("UPDATE orders SET status='Closed' WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(so)
    }

    /// Goods receipt (PO) or delivery (SO). Everything is one transaction.
    /// Returns the order's new status and the GRN / DC number.
    pub fn fulfil_order(&mut self, f: &Fulfil) -> Result<(OrderStatus, String)> {
        let (kind, _, status) = self.order_head(f.id)?;
        if kind == "QT" {
            return rule("Convert the quotation to a sales order first.");
        }
        if !status.active() {
            return rule(format!("Order is {}.", status.as_str().to_lowercase()));
        }
        let receipt = kind == "PO";
        let ship_kind = if receipt { "GRN" } else { "DC" };
        let lines = self.order_lines(f.id)?;
        let tx = self.conn.transaction()?;
        let doc_no = next_no(&tx, ship_kind, "shipments", "doc_no", &crate::today(&tx)?)?;
        tx.execute(
            "INSERT INTO shipments (kind,doc_no,order_id,doc_date,party_ref,transport,remarks) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![ship_kind, doc_no, f.id, crate::today(&tx)?, f.party_ref.trim(), f.transport.trim(), f.remarks.trim()],
        )?;
        let grn_lot = if f.lot.trim().is_empty() { doc_no.clone() } else { f.lot.trim().to_string() };
        let mut any = false;
        for t in f.lines.iter().filter(|t| !t.qty.is_zero()) {
            any = true;
            let qty = positive(t.qty, "Quantity")?;
            let Some(line) = lines.iter().find(|l| l.id == t.line_id) else {
                return rule("Line does not belong to this order.");
            };
            // The WHERE clause re-checks the limit, so a repeated line cannot exceed it.
            let updated = tx.execute(
                "UPDATE order_lines SET done_qty=done_qty+?1 WHERE id=?2 AND done_qty+?1<=qty",
                params![to_db(qty)?, line.id],
            )?;
            if updated == 0 {
                return rule(format!("{}: {qty} exceeds pending {}.", line.code, line.pending));
            }
            let mv = |lot: &str, qty: Decimal, value: Option<Decimal>, ref_type: &str| {
                insert_move(&tx, NewMove { item_id: line.item_id, qty, value, ref_type, ref_no: &doc_no, lot, remarks: f.remarks.trim() })
            };
            if receipt {
                mv(&grn_lot, qty, Some(qty * line.net_rate()), "GRN")?;
                let needs_qc: bool = tx.query_row("SELECT needs_qc FROM items WHERE id=?1", [line.item_id], |r| r.get(0))?;
                if needs_qc {
                    quality::hold(&tx, line.item_id, &grn_lot, qty, "Incoming", &doc_no)?;
                }
            } else {
                for (lot, q) in allocate(&tx, line.item_id, qty, t.lot.as_deref())? {
                    mv(&lot, -q, None, "DISPATCH")?;
                }
            }
        }
        if !any {
            return rule("Enter a quantity for at least one line.");
        }
        let pending: i64 = tx.query_row("SELECT SUM(qty-done_qty) FROM order_lines WHERE order_id=?1", [f.id], |r| r.get(0))?;
        let status = if pending == 0 { OrderStatus::Closed } else { OrderStatus::Partial };
        tx.execute("UPDATE orders SET status=?1 WHERE id=?2", params![status.as_str(), f.id])?;
        tx.commit()?;
        Ok((status, doc_no))
    }

    pub fn list_shipments(&self, kind: &str, search: &str) -> Result<Vec<Value>> {
        let like = format!("%{search}%");
        rows(
            &self.conn,
            "SELECT s.id, s.doc_no, s.doc_date, s.order_id, o.doc_no AS order_no, p.name AS party_name, s.party_ref, s.transport, s.remarks
             FROM shipments s JOIN orders o ON o.id=s.order_id JOIN parties p ON p.id=o.party_id
             WHERE s.kind=?1 AND (s.doc_no LIKE ?2 OR o.doc_no LIKE ?2 OR p.name LIKE ?2 OR s.party_ref LIKE ?2) ORDER BY s.id DESC LIMIT 500",
            &[&kind, &like],
        )
    }

    pub fn shipment_lines(&self, id: i64) -> Result<Vec<Value>> {
        rows(
            &self.conn,
            "SELECT MIN(m.id) AS id, m.item_id, i.code, i.name, i.hsn, i.uom, m.lot_no, ABS(SUM(m.qty)) AS \"qty#\", r.gst_rate AS \"gst_rate#\",
                    ABS(SUM(m.qty))/1e6*r.rate AS \"value#\"
             FROM stock_moves m JOIN items i ON i.id=m.item_id JOIN shipments s ON s.doc_no=m.ref_no
             JOIN (SELECT order_id, item_id, SUM(qty/1e6*rate*(1-disc_pct/1e8))/SUM(qty/1e6) AS rate, MAX(gst_rate) AS gst_rate FROM order_lines GROUP BY order_id, item_id) r
                  ON r.order_id=s.order_id AND r.item_id=m.item_id
             WHERE s.id=?1 AND m.ref_type IN ('GRN','DISPATCH') GROUP BY m.item_id, m.lot_no ORDER BY MIN(m.id)",
            &[&id],
        )
    }

    /// Header and party of an order, for printing.
    pub fn order_doc(&self, id: i64) -> Result<Value> {
        one(
            &self.conn,
            "SELECT o.kind, o.doc_no, o.doc_date, o.due_date, o.party_ref, o.remarks, o.ship_to, p.name AS party_name, p.address, p.gstin, p.state_code, p.contact, p.phone
             FROM orders o JOIN parties p ON p.id=o.party_id WHERE o.id=?1",
            &[&id],
            "Order",
        )
    }
}
