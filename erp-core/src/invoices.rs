//! GST invoices: sales invoice (SI), purchase bill (PI), credit note (CN)
//! and debit note (DN).
//!
//! A bill can cover only what was received or dispatched, so the three-way
//! match between order, shipment and invoice holds by construction.

use rusqlite::{params, Connection};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::accounts::{ac, post, reverse, unmatch_excess, Entry};
use crate::orders::net;
use crate::stock::{insert_move, lot_text, lots, NewMove};
use crate::{doc_date, from_db, money, next_no, not_negative, one, positive, quality, rows, rule, to_db, Db, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InvoiceKind {
    #[serde(rename = "SI")]
    Sales,
    #[serde(rename = "PI")]
    Purchase,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BillLine {
    pub order_line_id: i64,
    pub qty: Decimal,
    /// Purchase bills only: the supplier's rate, if it differs from the order.
    #[serde(default)]
    pub rate: Option<Decimal>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReturnLine {
    /// Line of the original invoice.
    pub line_id: i64,
    pub qty: Decimal,
    /// None = oldest first.
    #[serde(default)]
    pub lot: Option<String>,
}

struct Calc {
    order_line_id: i64,
    against_line: Option<i64>,
    item_id: i64,
    hsn: String,
    qty: Decimal,
    rate: Decimal,
    disc_pct: Decimal,
    gst_rate: Decimal,
    taxable: Decimal,
    /// CGST, SGST, IGST
    tax: [Decimal; 3],
}

impl Calc {
    /// Same state: CGST + SGST, half the rate each. Different state: IGST.
    fn compute(mut self, inter_state: bool) -> Self {
        self.taxable = money(self.qty * net(self.rate, self.disc_pct));
        self.tax = if inter_state {
            [Decimal::ZERO, Decimal::ZERO, money(self.taxable * self.gst_rate / Decimal::ONE_HUNDRED)]
        } else {
            let half = money(self.taxable * self.gst_rate / Decimal::from(200));
            [half, half, Decimal::ZERO]
        };
        self
    }
}

struct Head<'a> {
    kind: &'a str,
    party_id: i64,
    order_id: i64,
    against_id: Option<i64>,
    date: &'a str,
    due: &'a str,
    party_ref: &'a str,
    pos: &'a str,
    remarks: &'a str,
    /// None = what the lines come to, rounded to a rupee.
    total: Option<Decimal>,
}

/// Insert the document and its accounting entry. `cost_side` gives the entries
/// (excluding party, tax and rounding) for a given taxable amount; `sign` is +1
/// for documents that debit the party (SI, DN) and -1 for those that credit it.
fn write(conn: &Connection, h: Head, lines: &[Calc], sign: Decimal, tax_accounts: [i64; 3], control: i64, cost_side: Vec<Entry>) -> Result<String> {
    let taxable: Decimal = lines.iter().map(|l| l.taxable).sum();
    let tax: Vec<Decimal> = (0..3).map(|i| lines.iter().map(|l| l.tax[i]).sum()).collect();
    let raw = taxable + tax.iter().sum::<Decimal>();
    let total = h.total.unwrap_or_else(|| raw.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero));
    if total.is_zero() {
        return rule("The invoice total is zero.");
    }
    let doc_no = next_no(conn, h.kind, "invoices", "doc_no", h.date)?;
    let mut entries = cost_side;
    entries.push((control, Some(h.party_id), total * sign));
    entries.push((ac::ROUND_OFF, None, (raw - total) * sign));
    for i in 0..3 {
        entries.push((tax_accounts[i], None, -tax[i] * sign));
    }
    let label = match h.kind {
        "SI" => "Sales",
        "PI" => "Purchase",
        "CN" => "Credit note",
        _ => "Debit note",
    };
    let voucher = post(conn, h.date, label, &doc_no, h.remarks, &entries)?;
    conn.execute(
        "INSERT INTO invoices (kind,doc_no,party_id,order_id,against_id,doc_date,due_date,party_ref,pos,taxable,cgst,sgst,igst,round_off,total,voucher_id,remarks,details)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,(SELECT details FROM invoice_details WHERE party_id=?3))",
        params![h.kind, doc_no, h.party_id, h.order_id, h.against_id, h.date, h.due, h.party_ref, h.pos,
                to_db(taxable)?, to_db(tax[0])?, to_db(tax[1])?, to_db(tax[2])?, to_db(total - raw)?, to_db(total)?, voucher, h.remarks],
    )?;
    let id = conn.last_insert_rowid();
    for l in lines {
        conn.execute(
            "INSERT INTO invoice_lines (invoice_id,order_line_id,against_line,item_id,hsn,qty,rate,disc_pct,gst_rate,taxable,cgst,sgst,igst,item_code,item_name,uom)
             SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,code,name,uom FROM items WHERE id=?4",
            params![id, l.order_line_id, l.against_line, l.item_id, l.hsn, to_db(l.qty)?, to_db(l.rate)?, to_db(l.disc_pct)?, to_db(l.gst_rate)?,
                    to_db(l.taxable)?, to_db(l.tax[0])?, to_db(l.tax[1])?, to_db(l.tax[2])?],
        )?;
    }
    Ok(doc_no)
}

/// Lots of one item that can still come back on an order: (lot, quantity, cost). After a sale
/// the customer has them; after a purchase they are what this supplier sent.
/// `note` is the note being written, which is not saved yet.
fn lots_moved(conn: &Connection, order_id: i64, item_id: i64, sale: bool, note: &str) -> Result<Vec<(String, Decimal, Decimal)>> {
    let mut st = conn.prepare(
        "SELECT lot_no, ?4*SUM(qty), MAX(?4*SUM(value),0) FROM stock_moves WHERE item_id=?2 AND (
            (ref_type IN ('DISPATCH','GRN') AND ref_no IN (SELECT doc_no FROM shipments WHERE order_id=?1)) OR
            (ref_type IN ('SRET','PRET') AND (ref_no=?3 OR ref_no IN (SELECT doc_no FROM invoices WHERE order_id=?1))))
         GROUP BY lot_no HAVING ?4*SUM(qty)>0 ORDER BY MIN(id)",
    )?;
    let sign = if sale { -1 } else { 1 };
    let v = st.query_map(params![order_id, item_id, note, sign], |r| Ok((r.get(0)?, from_db(r.get(1)?), from_db(r.get(2)?))))?.collect::<rusqlite::Result<_>>()?;
    Ok(v)
}

/// What a tax invoice or credit note must show (CGST Rules 46 and 53) but this one does not.
fn missing_details(company: &Value, head: &Value, lines: &[Value]) -> Vec<String> {
    let blank = |v: &Value| v.as_str().is_none_or(|s| s.trim().is_empty());
    let mut out: Vec<String> = [("company_name", "your company name"), ("address", "your address"), ("gstin", "your GSTIN")]
        .iter()
        .filter(|(k, _)| blank(&company[*k]))
        .map(|(_, what)| what.to_string())
        .collect();
    // Small invoices to unregistered buyers may leave out the address.
    let large = head["total"].as_str().and_then(|t| t.parse::<Decimal>().ok()).is_some_and(|t| t >= Decimal::from(50_000));
    if blank(&head["address"]) && (large || !blank(&head["gstin"])) {
        out.push("the other party's address".into());
    }
    if blank(&head["state_code"]) {
        out.push("the other party's state".into());
    }
    for l in lines.iter().filter(|l| l["hsn"].as_str().unwrap_or("").trim().len() < 4) {
        out.push(format!("an HSN code of 4 or more digits for {}", l["code"].as_str().unwrap_or("an item")));
    }
    if lines.iter().all(|l| l["gst_rate"].as_str().and_then(|g| g.parse::<Decimal>().ok()).is_none_or(|g| g.is_zero())) {
        out.push("GST on at least one line (goods without GST need a bill of supply, which this version does not print)".into());
    }
    out
}

impl Db {
    /// Bill an order. Returns the new number.
    pub fn create_invoice(&mut self, kind: InvoiceKind, order_id: i64, date: &str, party_ref: &str, remarks: &str, bill: &[BillLine]) -> Result<String> {
        let sale = kind == InvoiceKind::Sales;
        let (okind, party_id, state, credit_days): (String, i64, String, i64) = self.conn.query_row(
            "SELECT o.kind, p.id, p.state_code, p.credit_days FROM orders o JOIN parties p ON p.id=o.party_id WHERE o.id=?1",
            [order_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        if okind != if sale { "SO" } else { "PO" } {
            return rule("This order cannot be billed here.");
        }
        let home = self.setting("state_code")?;
        if home.is_empty() {
            return rule("Set your company's GST state code under Company settings first.");
        }
        // Without a state on the party, treat the supply as local.
        let state = if state.is_empty() { home.clone() } else { state };
        let party_ref = party_ref.trim();
        if !sale {
            if party_ref.is_empty() {
                return rule("Enter the supplier's bill number.");
            }
            let dup: bool = self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM invoices WHERE kind='PI' AND party_id=?1 AND party_ref=?2 COLLATE NOCASE AND status='Posted')",
                params![party_id, party_ref],
                |r| r.get(0),
            )?;
            if dup {
                return rule(format!("Bill {party_ref} from this supplier is already entered."));
            }
        }
        let date = doc_date(&self.conn, date)?;
        let due: String = self.conn.query_row("SELECT date(?1, '+' || ?2 || ' days')", params![date, credit_days], |r| r.get(0))?;
        let order = self.order_lines(order_id)?;
        let tx = self.conn.transaction()?;
        let (mut lines, mut at_order_rate) = (Vec::new(), Decimal::ZERO);
        for b in bill.iter().filter(|b| !b.qty.is_zero()) {
            let qty = positive(b.qty, "Quantity")?;
            let Some(l) = order.iter().find(|l| l.id == b.order_line_id) else {
                return rule("Line does not belong to this order.");
            };
            let updated = tx.execute(
                "UPDATE order_lines SET billed_qty=billed_qty+?1 WHERE id=?2 AND billed_qty+?1<=done_qty",
                params![to_db(qty)?, l.id],
            )?;
            if updated == 0 {
                let what = if sale { "dispatched" } else { "received" };
                return rule(format!("{}: only {} {what} and not yet billed.", l.code, l.to_bill));
            }
            let rate = match b.rate {
                Some(r) if !sale => not_negative(r, "Rate")?,
                _ => l.rate,
            };
            at_order_rate += money(qty * l.net_rate());
            lines.push(
                Calc {
                    order_line_id: l.id, against_line: None, item_id: l.item_id, hsn: l.hsn.clone(), qty, rate,
                    disc_pct: l.disc_pct, gst_rate: l.gst_rate, taxable: Decimal::ZERO, tax: [Decimal::ZERO; 3],
                }
                .compute(state != home),
            );
        }
        if lines.is_empty() {
            return rule("Enter a quantity for at least one line.");
        }
        let taxable: Decimal = lines.iter().map(|l| l.taxable).sum();
        let head = Head { kind: if sale { "SI" } else { "PI" }, party_id, order_id, against_id: None, date: &date, due: &due, party_ref,
                          pos: if sale { &state } else { &home }, remarks: remarks.trim(), total: None };
        let no = if sale {
            write(&tx, head, &lines, Decimal::ONE, ac::OUTPUT, ac::RECEIVABLE, vec![(ac::SALES, None, -taxable)])?
        } else {
            // Clears what the goods receipt booked; any price difference is a variance.
            let more: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM order_lines WHERE order_id=?1 AND billed_qty<>done_qty)", [order_id], |r| r.get(0))?;
            let booked = if more {
                at_order_rate
            } else {
                // Everything received is now billed: clear all that is left, or paise from rounding stay for ever.
                from_db(tx.query_row(
                    "SELECT COALESCE(-SUM(amount),0) FROM posted WHERE account_id=?1 AND ref_no IN
                        (SELECT doc_no FROM shipments WHERE order_id=?2 UNION SELECT doc_no FROM invoices WHERE order_id=?2)",
                    [ac::GRNI, order_id],
                    |r| r.get(0),
                )?)
            };
            let cost = vec![(ac::GRNI, None, booked), (ac::VARIANCE, None, taxable - booked)];
            write(&tx, head, &lines, Decimal::NEGATIVE_ONE, ac::INPUT, ac::PAYABLE, cost)?
        };
        tx.commit()?;
        Ok(no)
    }

    /// Credit note against a sales invoice, or debit note against a purchase
    /// bill. With `move_stock` the goods physically come back or go back.
    pub fn create_note(&mut self, invoice_id: i64, date: &str, reason: &str, move_stock: bool, back: &[ReturnLine]) -> Result<String> {
        let reason = reason.trim();
        if reason.is_empty() {
            return rule("Enter the reason.");
        }
        let (kind, doc, party_id, order_id, pos, igst, status): (String, String, i64, i64, String, i64, String) = self.conn.query_row(
            "SELECT kind, doc_no, party_id, order_id, pos, igst, status FROM invoices WHERE id=?1",
            [invoice_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
        )?;
        if !["SI", "PI"].contains(&kind.as_str()) || status != "Posted" {
            return rule("Notes can only be raised against a posted invoice or bill.");
        }
        let sale = kind == "SI";
        let date = doc_date(&self.conn, date)?;
        let tx = self.conn.transaction()?;
        let note_kind = if sale { "CN" } else { "DN" };
        let doc_no = next_no(&tx, note_kind, "invoices", "doc_no", &date)?;
        let (mut lines, mut stock_value) = (Vec::new(), Decimal::ZERO);
        for b in back.iter().filter(|b| !b.qty.is_zero()) {
            let qty = positive(b.qty, "Quantity")?;
            let (l, code, left): (Calc, String, Decimal) = tx.query_row(
                "SELECT l.*, i.code, l.qty - COALESCE((SELECT SUM(n.qty) FROM invoice_lines n WHERE n.against_line=l.id),0) AS left_qty
                 FROM invoice_lines l JOIN items i ON i.id=l.item_id WHERE l.id=?1 AND l.invoice_id=?2",
                [b.line_id, invoice_id],
                |r| {
                    let n = |c: &str| -> rusqlite::Result<Decimal> { Ok(from_db(r.get(c)?)) };
                    Ok((
                        Calc {
                            order_line_id: r.get("order_line_id")?, against_line: Some(b.line_id), item_id: r.get("item_id")?, hsn: r.get("hsn")?, qty,
                            rate: n("rate")?, disc_pct: n("disc_pct")?, gst_rate: n("gst_rate")?, taxable: Decimal::ZERO, tax: [Decimal::ZERO; 3],
                        },
                        r.get("code")?,
                        n("left_qty")?,
                    ))
                },
            )?;
            // Same line twice in one request must not slip past the limit.
            let asked: Decimal = back.iter().filter(|o| o.line_id == b.line_id).map(|o| o.qty).sum();
            if asked > left {
                return rule(format!("{code}: only {left} on {doc} can still be returned."));
            }
            if move_stock {
                let mv = |lot: &str, qty: Decimal, value: Option<Decimal>, ref_type: &str| {
                    insert_move(&tx, NewMove { item_id: l.item_id, qty, value, ref_type, ref_no: &doc_no, lot, remarks: reason })
                };
                let here = lots(&tx, l.item_id, false)?;
                let (mut need, mut held) = (qty, false);
                for (lot, moved, cost) in lots_moved(&tx, order_id, l.item_id, sale, &doc_no)? {
                    if b.lot.as_deref().is_some_and(|w| w != lot) {
                        continue;
                    }
                    let stock = here.iter().find(|h| h.lot_no == lot);
                    held |= stock.is_some_and(|h| h.on_hold);
                    // Only what came on this order goes back to its supplier, and only if it is still here.
                    let free = if sale { moved } else { stock.filter(|h| !h.on_hold).map_or(Decimal::ZERO, |h| h.qty.min(moved)) };
                    let take = need.min(free);
                    if take.is_zero() {
                        continue;
                    }
                    need -= take;
                    if sale {
                        // Back at the cost it left with, so the sale and its return cancel out.
                        mv(&lot, take, Some(cost * take / moved), "SRET")?;
                        // Returned goods must be checked before they can be sold again.
                        quality::hold(&tx, l.item_id, &lot, take, "Return", &doc_no)?;
                    } else {
                        stock_value -= mv(&lot, -take, None, "PRET")?;
                    }
                }
                if need > Decimal::ZERO {
                    let (found, lot) = (qty - need, b.lot.as_deref().map_or(String::new(), |w| format!(" in lot {}", lot_text(w))));
                    return rule(match (sale, held) {
                        (true, _) => format!("{code}: only {found} of that lot went out on this order."),
                        (_, true) => format!("{code}: only {found} can go back now. A lot from this order is on hold until its inspection is done."),
                        _ => format!("{code}: only {found} of what came on this order is in stock{lot}. For goods that are not, untick 'Send the goods back from stock'."),
                    });
                }
            }
            lines.push(l.compute(igst != 0));
        }
        if lines.is_empty() {
            return rule("Enter a quantity for at least one line.");
        }
        // The note that returns the last of an invoice also takes the rounding of the notes before
        // it, or the invoice would stay open by a rupee that nobody can settle.
        let (qty_left, owed): (i64, i64) = tx.query_row(
            "SELECT (SELECT SUM(qty) FROM invoice_lines WHERE invoice_id=i.id)
                    - COALESCE((SELECT SUM(l.qty) FROM invoice_lines l JOIN invoices n ON n.id=l.invoice_id WHERE n.against_id=i.id),0),
                    i.total - COALESCE((SELECT SUM(total) FROM invoices WHERE against_id=i.id),0)
             FROM invoices i WHERE i.id=?1",
            [invoice_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let last = owed > 0 && from_db(qty_left) == lines.iter().map(|l| l.qty).sum::<Decimal>();
        let taxable: Decimal = lines.iter().map(|l| l.taxable).sum();
        let head = Head { kind: note_kind, party_id, order_id, against_id: Some(invoice_id), date: &date, due: &date, party_ref: &doc, pos: &pos, remarks: reason,
                          total: last.then(|| from_db(owed)) };
        let no = if sale {
            write(&tx, head, &lines, Decimal::NEGATIVE_ONE, ac::OUTPUT, ac::RECEIVABLE, vec![(ac::SALES, None, taxable)])?
        } else {
            let cost = vec![(ac::GRNI, None, -stock_value), (ac::VARIANCE, None, stock_value - taxable)];
            write(&tx, head, &lines, Decimal::ONE, ac::INPUT, ac::PAYABLE, cost)?
        };
        unmatch_excess(&tx, party_id)?;
        tx.commit()?;
        Ok(no)
    }

    /// Undo an unpaid invoice. The number stays used and the entry is reversed.
    pub fn cancel_invoice(&mut self, id: i64) -> Result<()> {
        let (kind, doc, voucher, status, used): (String, String, i64, String, i64) = self.conn.query_row(
            "SELECT kind, doc_no, voucher_id, status, (SELECT COUNT(*) FROM allocations WHERE invoice_id=i.id) + (SELECT COUNT(*) FROM invoices WHERE against_id=i.id)
             FROM invoices i WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;
        if status != "Posted" || !["SI", "PI"].contains(&kind.as_str()) {
            return rule("Only a posted invoice or bill can be cancelled.");
        }
        if used > 0 {
            return rule(format!("{doc} has payments or notes against it. Raise a credit or debit note instead."));
        }
        let tx = self.conn.transaction()?;
        reverse(&tx, voucher, &doc, "Cancelled")?;
        tx.execute(
            "UPDATE order_lines SET billed_qty = billed_qty - (SELECT SUM(qty) FROM invoice_lines WHERE invoice_id=?1 AND order_line_id=order_lines.id)
             WHERE id IN (SELECT order_line_id FROM invoice_lines WHERE invoice_id=?1)",
            [id],
        )?;
        tx.execute("UPDATE invoices SET status='Cancelled' WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// `side` is "sales" (SI, CN) or "purchase" (PI, DN).
    pub fn list_invoices(&self, side: &str, search: &str) -> Result<Vec<Value>> {
        let like = format!("%{search}%");
        let kinds = if side == "sales" { "'SI','CN'" } else { "'PI','DN'" };
        rows(
            &self.conn,
            &format!(
                "SELECT i.id, i.kind, i.doc_no, i.doc_date, i.due_date, i.party_id, p.name AS party_name, i.party_ref, o.doc_no AS order_no, i.taxable AS \"taxable#\",
                        i.cgst+i.sgst+i.igst AS \"tax#\", i.total AS \"total#\", i.balance AS \"balance#\",
                        CASE WHEN i.status='Cancelled' THEN 'Cancelled' WHEN i.kind IN ('CN','DN') THEN 'Posted' WHEN i.balance<=0 THEN 'Paid'
                             WHEN i.due_date < date(now_local()) THEN 'Overdue' WHEN i.balance<i.total THEN 'Partial' ELSE 'Unpaid' END AS status
                 FROM invoice_balance i JOIN parties p ON p.id=i.party_id JOIN orders o ON o.id=i.order_id
                 WHERE i.kind IN ({kinds}) AND (i.doc_no LIKE ?1 OR p.name LIKE ?1 OR i.party_ref LIKE ?1 OR o.doc_no LIKE ?1) ORDER BY i.id DESC LIMIT 500"
            ),
            &[&like],
        )
    }

    /// Everything needed to show or print one invoice.
    /// An invoice as it was issued, plus `missing`: what GST rules ask for that it lacks.
    pub fn invoice(&self, id: i64) -> Result<Value> {
        let mut head = one(
            &self.conn,
            "SELECT i.id, i.kind, i.doc_no, i.doc_date, i.due_date, i.party_ref, i.pos, i.status, i.remarks, i.order_id, o.doc_no AS order_no, o.party_ref AS order_ref, o.ship_to,
                    i.details, a.doc_date AS against_date,
                    i.taxable AS \"taxable#\", i.cgst AS \"cgst#\", i.sgst AS \"sgst#\", i.igst AS \"igst#\", i.round_off AS \"round_off#\", i.total AS \"total#\", i.balance AS \"balance#\",
                    p.name AS party_name, p.address, p.gstin, p.state_code, p.contact, p.phone
             FROM invoice_balance i JOIN parties p ON p.id=i.party_id JOIN orders o ON o.id=i.order_id LEFT JOIN invoices a ON a.id=i.against_id WHERE i.id=?1",
            &[&id],
            "Invoice",
        )?;
        let lines = rows(
            &self.conn,
            "SELECT l.id, l.item_id, l.item_code AS code, l.item_name AS name, l.uom, COALESCE(NULLIF(l.hsn,''), i.hsn) AS hsn, l.qty AS \"qty#\", l.rate AS \"rate#\", l.disc_pct AS \"disc_pct#\", l.gst_rate AS \"gst_rate#\",
                    l.taxable AS \"taxable#\", l.cgst AS \"cgst#\", l.sgst AS \"sgst#\", l.igst AS \"igst#\",
                    l.qty - COALESCE((SELECT SUM(n.qty) FROM invoice_lines n WHERE n.against_line=l.id),0) AS \"returnable#\"
             FROM invoice_lines l JOIN items i ON i.id=l.item_id WHERE l.invoice_id=?1 ORDER BY l.id",
            &[&id],
        )?;
        // Blanks are filled from the current records, so a missing detail can still be completed.
        let issued: Value = serde_json::from_str(head["details"].as_str().unwrap_or("{}")).unwrap_or_default();
        let mut company = self.settings()?;
        for (k, v) in issued["company"].as_object().into_iter().flatten().filter(|(_, v)| *v != "") {
            company[k.as_str()] = v.clone();
        }
        for (k, v) in issued["party"].as_object().into_iter().flatten().filter(|(_, v)| *v != "") {
            head[k.as_str()] = v.clone();
        }
        if let Some(o) = head.as_object_mut() {
            o.remove("details");
        }
        let missing = if head["kind"] == "SI" || head["kind"] == "CN" { missing_details(&company, &head, &lines) } else { Vec::new() };
        Ok(json!({ "head": head, "lines": lines, "company": company, "missing": missing }))
    }

    /// Unpaid invoices of one party, oldest due first.
    pub fn open_invoices(&self, party_id: i64) -> Result<Vec<Value>> {
        rows(
            &self.conn,
            "SELECT id, doc_no, party_ref, doc_date, due_date, total AS \"total#\", balance AS \"balance#\" FROM invoice_balance
             WHERE party_id=?1 AND kind IN ('SI','PI') AND balance>0 ORDER BY due_date, id",
            &[&party_id],
        )
    }
}
