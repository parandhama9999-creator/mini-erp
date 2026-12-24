//! Double-entry accounts: posting, journals, receipts and payments.

use rusqlite::{params, Connection};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Value;

use crate::{doc_date, friendly, from_db, money, next_no, optional, positive, rows, rule, to_db, Db, PartyKind, Result};

/// Account codes used by automatic postings.
pub mod ac {
    pub const RECEIVABLE: i64 = 1100;
    pub const INVENTORY: i64 = 1200;
    pub const WIP: i64 = 1210;
    /// CGST, SGST, IGST
    pub const INPUT: [i64; 3] = [1300, 1310, 1320];
    pub const PAYABLE: i64 = 2000;
    pub const OUTPUT: [i64; 3] = [2100, 2110, 2120];
    /// Goods received not billed
    pub const GRNI: i64 = 2200;
    pub const SALARY_DUE: i64 = 2300;
    pub const DEDUCTIONS_DUE: i64 = 2310;
    pub const OPENING: i64 = 3100;
    pub const SALES: i64 = 4000;
    pub const COGS: i64 = 5000;
    pub const STOCK_ADJ: i64 = 5100;
    pub const LOSS: i64 = 5110;
    pub const VARIANCE: i64 = 5120;
    pub const SALARIES: i64 = 5200;
    pub const ROUND_OFF: i64 = 5900;
}

/// (account, party, amount): debit is positive, credit is negative.
pub(crate) type Entry = (i64, Option<i64>, Decimal);

/// The only place that writes accounting entries. Refuses unbalanced ones.
/// Returns the voucher id.
pub(crate) fn post(conn: &Connection, date: &str, kind: &str, ref_no: &str, narration: &str, entries: &[Entry]) -> Result<i64> {
    let sum: Decimal = entries.iter().map(|e| e.2).sum();
    if !sum.is_zero() {
        return rule(format!("Debits and credits differ by {}.", sum.abs()));
    }
    conn.execute("INSERT INTO vouchers (doc_date,kind,ref_no,narration) VALUES (?1,?2,?3,?4)", params![date, kind, ref_no, narration])?;
    let id = conn.last_insert_rowid();
    for (account, party, amount) in entries.iter().filter(|e| !e.2.is_zero()) {
        conn.execute(
            "INSERT INTO voucher_lines (voucher_id,account_id,party_id,amount) VALUES (?1,?2,?3,?4)",
            params![id, account, party, to_db(*amount)?],
        )?;
    }
    Ok(id)
}

/// Cancel a voucher by posting its mirror image; the original stays visible.
/// Dated today, but never before the original, or the books would be wrong in between.
pub(crate) fn reverse(conn: &Connection, voucher_id: i64, ref_no: &str, why: &str) -> Result<()> {
    let mut st = conn.prepare("SELECT account_id, party_id, -amount FROM voucher_lines WHERE voucher_id=?1")?;
    let entries: Vec<Entry> = st
        .query_map([voucher_id], |r| Ok((r.get(0)?, r.get(1)?, from_db(r.get(2)?))))?
        .collect::<rusqlite::Result<_>>()?;
    let day: String = conn.query_row("SELECT MAX(doc_date, date(now_local())) FROM vouchers WHERE id=?1", [voucher_id], |r| r.get(0))?;
    post(conn, &day, "Reversal", ref_no, why, &entries)?;
    Ok(())
}

#[derive(Debug, Clone, Deserialize)]
pub struct JournalLine {
    pub account_id: i64,
    #[serde(default)]
    pub party_id: Option<i64>,
    #[serde(default)]
    pub debit: Decimal,
    #[serde(default)]
    pub credit: Decimal,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Allocation {
    pub invoice_id: i64,
    pub amount: Decimal,
}

fn allocate_to(conn: &Connection, payment_id: i64, allocations: &[Allocation]) -> Result<()> {
    let (kind, party, free): (String, i64, i64) = conn.query_row(
        "SELECT kind, party_id, amount - COALESCE((SELECT SUM(amount) FROM allocations WHERE payment_id=p.id),0) FROM payments p WHERE id=?1",
        [payment_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut free = from_db(free);
    let want = if kind == "RC" { "SI" } else { "PI" };
    for a in allocations.iter().filter(|a| !a.amount.is_zero()) {
        let amount = positive(money(a.amount), "Allocated amount")?;
        let (doc, ikind, iparty, balance): (String, String, i64, i64) = conn.query_row(
            "SELECT doc_no, kind, party_id, balance FROM invoice_balance WHERE id=?1",
            [a.invoice_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        if ikind != want || iparty != party {
            return rule(format!("{doc} does not belong to this party."));
        }
        if amount > from_db(balance) {
            return rule(format!("{doc} has only {} outstanding.", from_db(balance)));
        }
        if amount > free {
            return rule(format!("Only {free} of this payment is left to allocate."));
        }
        free -= amount;
        conn.execute("INSERT INTO allocations (payment_id,invoice_id,amount) VALUES (?1,?2,?3)", params![payment_id, a.invoice_id, to_db(amount)?])?;
    }
    Ok(())
}

/// A note against a paid invoice leaves too much matched to it. That part goes back on
/// account, latest payment first, so that it can be matched to another invoice.
pub(crate) fn unmatch_excess(conn: &Connection, party_id: i64) -> Result<()> {
    let mut st = conn.prepare(
        "SELECT a.id, a.amount, a.invoice_id, -i.balance FROM allocations a JOIN invoice_balance i ON i.id=a.invoice_id
         WHERE i.party_id=?1 AND i.balance<0 ORDER BY a.invoice_id, a.id DESC",
    )?;
    let matched: Vec<[i64; 4]> = st.query_map([party_id], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?]))?.collect::<rusqlite::Result<_>>()?;
    let (mut invoice, mut excess) = (0, 0);
    for [id, amount, invoice_id, over] in matched {
        if invoice != invoice_id {
            (invoice, excess) = (invoice_id, over);
        }
        if excess >= amount {
            conn.execute("DELETE FROM allocations WHERE id=?1", [id])?;
        } else if excess > 0 {
            conn.execute("UPDATE allocations SET amount=amount-?1 WHERE id=?2", [excess, id])?;
        }
        excess -= amount;
    }
    Ok(())
}

impl Db {
    pub fn list_accounts(&self) -> Result<Vec<Value>> {
        rows(
            &self.conn,
            "SELECT a.id, a.name, a.kind, a.system, COALESCE((SELECT SUM(amount) FROM voucher_lines WHERE account_id=a.id),0) AS \"balance#\" FROM accounts a ORDER BY a.id",
            &[],
        )
    }

    /// Add an account (`new`), or rename the one with this code.
    pub fn save_account(&mut self, code: i64, name: &str, kind: &str, new: bool) -> Result<()> {
        let name = name.trim();
        if !(1000..=99999).contains(&code) || name.is_empty() {
            return rule("Enter an account code from 1000 to 99999 and a name.");
        }
        if !["Asset", "Liability", "Equity", "Income", "Expense"].contains(&kind) {
            return rule("Choose the account type.");
        }
        let there: Option<String> = optional(self.conn.query_row("SELECT name FROM accounts WHERE id=?1", [code], |r| r.get(0)))?;
        if let (true, Some(there)) = (new, there) {
            return rule(format!("Code {code} is already used for \"{there}\"."));
        }
        self.conn
            .execute(
                "INSERT INTO accounts (id,name,kind) VALUES (?1,?2,?3) ON CONFLICT(id) DO UPDATE SET name=excluded.name",
                params![code, name, kind],
            )
            .map_err(|e| friendly(e, "An account with this name"))?;
        Ok(())
    }

    /// Manual journal. Stock-controlled accounts are refused, because only
    /// stock movements may change them.
    pub fn save_journal(&mut self, date: &str, narration: &str, lines: &[JournalLine]) -> Result<String> {
        if narration.trim().is_empty() {
            return rule("Enter a narration that explains the entry.");
        }
        let mut entries: Vec<Entry> = Vec::new();
        for l in lines {
            let (dr, cr) = (money(crate::not_negative(l.debit, "Debit")?), money(crate::not_negative(l.credit, "Credit")?));
            if dr.is_zero() == cr.is_zero() {
                return rule("Each line needs either a debit or a credit.");
            }
            if [ac::INVENTORY, ac::WIP, ac::GRNI].contains(&l.account_id) {
                return rule("Inventory, Work in progress and Goods received not billed are updated only by stock movements.");
            }
            let control = [ac::RECEIVABLE, ac::PAYABLE].contains(&l.account_id);
            if control != l.party_id.is_some() {
                return rule("Choose a customer or supplier for receivables and payables, and only for those.");
            }
            entries.push((l.account_id, l.party_id, dr - cr));
        }
        if entries.len() < 2 {
            return rule("A journal needs at least two lines.");
        }
        let date = doc_date(&self.conn, date)?;
        let tx = self.conn.transaction()?;
        let no = next_no(&tx, "JV", "vouchers", "ref_no", &date)?;
        post(&tx, &date, "Journal", &no, narration.trim(), &entries)?;
        tx.commit()?;
        Ok(no)
    }

    pub fn list_vouchers(&self, search: &str, kind: &str) -> Result<Vec<Value>> {
        let like = format!("%{search}%");
        rows(
            &self.conn,
            "SELECT v.id, v.doc_date, v.kind, v.ref_no, v.narration,
                    (SELECT SUM(amount) FROM voucher_lines WHERE voucher_id=v.id AND amount>0) AS \"amount#\"
             FROM vouchers v WHERE (v.ref_no LIKE ?1 OR v.narration LIKE ?1) AND (?2='' OR v.kind=?2)
             ORDER BY v.id DESC LIMIT 500",
            &[&like, &kind],
        )
    }

    pub fn voucher_lines(&self, id: i64) -> Result<Vec<Value>> {
        rows(
            &self.conn,
            "SELECT l.id, a.id AS code, a.name, COALESCE(p.name,'') AS party, MAX(l.amount,0) AS \"debit#\", MAX(-l.amount,0) AS \"credit#\"
             FROM voucher_lines l JOIN accounts a ON a.id=l.account_id LEFT JOIN parties p ON p.id=l.party_id WHERE l.voucher_id=?1 ORDER BY l.id",
            &[&id],
        )
    }

    /// Receipt from a customer or payment to a supplier. Anything not matched
    /// to an invoice stays on account as an advance.
    #[allow(clippy::too_many_arguments)]
    pub fn save_payment(&mut self, party: PartyKind, party_id: i64, date: &str, account_id: i64, amount: Decimal, reference: &str, remarks: &str, allocations: &[Allocation]) -> Result<String> {
        let amount = positive(money(amount), "Amount")?;
        let ok: bool = self.conn.query_row("SELECT EXISTS(SELECT 1 FROM parties WHERE id=?1 AND kind=?2)", params![party_id, party.code()], |r| r.get(0))?;
        if !ok {
            return rule(format!("Select a {}.", party.label().to_lowercase()));
        }
        // Cash and bank accounts are the 10xx assets.
        if !(1000..1100).contains(&account_id) {
            return rule("Choose a cash or bank account.");
        }
        let date = doc_date(&self.conn, date)?;
        let (kind, control, sign, label) = match party {
            PartyKind::Customer => ("RC", ac::RECEIVABLE, Decimal::ONE, "Receipt"),
            PartyKind::Supplier => ("PY", ac::PAYABLE, Decimal::NEGATIVE_ONE, "Payment"),
        };
        let tx = self.conn.transaction()?;
        let no = next_no(&tx, kind, "payments", "doc_no", &date)?;
        tx.execute(
            "INSERT INTO payments (kind,doc_no,party_id,doc_date,account_id,amount,ref,remarks) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![kind, no, party_id, date, account_id, to_db(amount)?, reference.trim(), remarks.trim()],
        )?;
        let id = tx.last_insert_rowid();
        post(&tx, &date, label, &no, reference.trim(), &[(account_id, None, amount * sign), (control, Some(party_id), -amount * sign)])?;
        allocate_to(&tx, id, allocations)?;
        unmatch_excess(&tx, party_id)?; // older versions left it on the invoice
        tx.commit()?;
        Ok(no)
    }

    /// Match an advance to invoices that arrived later.
    pub fn allocate_payment(&mut self, payment_id: i64, allocations: &[Allocation]) -> Result<()> {
        let tx = self.conn.transaction()?;
        allocate_to(&tx, payment_id, allocations)?;
        tx.commit()?;
        Ok(())
    }

    pub fn list_payments(&self, search: &str) -> Result<Vec<Value>> {
        let like = format!("%{search}%");
        rows(
            &self.conn,
            "SELECT y.id, y.kind, y.doc_no, y.doc_date, y.party_id, p.name AS party_name, p.kind AS party_kind, a.name AS account, y.ref, y.remarks, y.amount AS \"amount#\",
                    y.amount - COALESCE((SELECT SUM(amount) FROM allocations WHERE payment_id=y.id),0) AS \"unallocated#\"
             FROM payments y JOIN parties p ON p.id=y.party_id JOIN accounts a ON a.id=y.account_id
             WHERE y.doc_no LIKE ?1 OR p.name LIKE ?1 OR y.ref LIKE ?1 ORDER BY y.id DESC LIMIT 500",
            &[&like],
        )
    }
}
