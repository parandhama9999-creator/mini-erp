//! Master data: items and parties (customers / suppliers).

use rusqlite::{params, Row};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::{friendly, from_db, rule, to_db, Db, Result};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Item {
    #[serde(default)]
    pub id: i64,
    pub code: String,
    pub name: String,
    pub uom: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub hsn: String,
    /// Drawing or standard, printed on the certificate of conformance.
    #[serde(default)]
    pub spec: String,
    /// Received and produced lots stay on hold until inspected.
    #[serde(default)]
    pub needs_qc: bool,
    /// Preferred supplier.
    #[serde(default)]
    pub supplier_id: Option<i64>,
    #[serde(default)]
    pub reorder_level: Decimal,
    #[serde(default)]
    pub cost_price: Decimal,
    #[serde(default)]
    pub sale_price: Decimal,
    #[serde(default)]
    pub gst_rate: Decimal,
    /// Computed from the stock ledger; ignored on save.
    #[serde(default)]
    pub on_hand: Decimal,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartyKind {
    #[default]
    #[serde(rename = "C")]
    Customer,
    #[serde(rename = "S")]
    Supplier,
}

impl PartyKind {
    pub fn code(self) -> &'static str {
        match self {
            PartyKind::Customer => "C",
            PartyKind::Supplier => "S",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            PartyKind::Customer => "Customer",
            PartyKind::Supplier => "Supplier",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Party {
    #[serde(default)]
    pub id: i64,
    pub kind: PartyKind,
    pub code: String,
    pub name: String,
    #[serde(default)]
    pub contact: String,
    #[serde(default)]
    pub gstin: String,
    /// GST state code, the first two digits of a GSTIN.
    #[serde(default)]
    pub state_code: String,
    #[serde(default)]
    pub credit_days: i64,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub address: String,
}

/// Normalise a GSTIN and state code. The state follows from the GSTIN if given.
pub(crate) fn check_gst(gstin: &str, state: &str) -> Result<(String, String)> {
    let (gstin, state) = (gstin.trim().to_uppercase(), state.trim().to_string());
    let two_digits = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit());
    if !gstin.is_empty() {
        if gstin.len() != 15 || !gstin.bytes().all(|b| b.is_ascii_alphanumeric()) || !two_digits(&gstin[..2]) {
            return rule("GSTIN must be 15 letters and digits, starting with the 2-digit state code.");
        }
        let state = gstin[..2].to_string();
        return Ok((gstin, state));
    }
    if !state.is_empty() && !two_digits(&state) {
        return rule("State code must be 2 digits, for example 36 for Telangana.");
    }
    Ok((gstin, state))
}

pub(crate) fn item_from_row(r: &Row) -> rusqlite::Result<Item> {
    Ok(Item {
        id: r.get("id")?,
        code: r.get("code")?,
        name: r.get("name")?,
        uom: r.get("uom")?,
        category: r.get("category")?,
        hsn: r.get("hsn")?,
        spec: r.get("spec")?,
        needs_qc: r.get("needs_qc")?,
        supplier_id: r.get("supplier_id")?,
        reorder_level: from_db(r.get("reorder_level")?),
        cost_price: from_db(r.get("cost_price")?),
        sale_price: from_db(r.get("sale_price")?),
        gst_rate: from_db(r.get("gst_rate")?),
        on_hand: from_db(r.get("on_hand")?),
    })
}

fn party_from_row(r: &Row) -> rusqlite::Result<Party> {
    let kind: String = r.get("kind")?;
    Ok(Party {
        id: r.get("id")?,
        kind: if kind == "S" { PartyKind::Supplier } else { PartyKind::Customer },
        code: r.get("code")?,
        name: r.get("name")?,
        contact: r.get("contact")?,
        gstin: r.get("gstin")?,
        state_code: r.get("state_code")?,
        credit_days: r.get("credit_days")?,
        phone: r.get("phone")?,
        email: r.get("email")?,
        address: r.get("address")?,
    })
}

impl Db {
    pub fn list_items(&self, search: &str) -> Result<Vec<Item>> {
        let like = format!("%{search}%");
        let mut st = self.conn.prepare(
            "SELECT i.*, COALESCE(SUM(m.qty),0) AS on_hand
             FROM items i LEFT JOIN stock_moves m ON m.item_id = i.id
             WHERE i.code LIKE ?1 OR i.name LIKE ?1 OR i.category LIKE ?1 OR i.spec LIKE ?1
             GROUP BY i.id ORDER BY i.code",
        )?;
        let rows = st.query_map([like], item_from_row)?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn get_item(&self, id: i64) -> Result<Item> {
        Ok(self.conn.query_row(
            "SELECT i.*, (SELECT COALESCE(SUM(qty),0) FROM stock_moves WHERE item_id=i.id) AS on_hand
             FROM items i WHERE i.id=?1",
            [id],
            item_from_row,
        )?)
    }

    /// Insert (id == 0) or update. Returns the item id.
    pub fn save_item(&mut self, it: &Item) -> Result<i64> {
        let (code, name) = (it.code.trim(), it.name.trim());
        if code.is_empty() || name.is_empty() {
            return rule("Item code and name are required.");
        }
        for (label, v) in [("Reorder level", it.reorder_level), ("Cost price", it.cost_price),
                           ("Sale price", it.sale_price), ("GST %", it.gst_rate)] {
            crate::not_negative(v, label)?;
        }
        let uom = if it.uom.trim().is_empty() { "NOS" } else { it.uom.trim() };
        let vals = params![code, name, uom, it.category.trim(), to_db(it.reorder_level)?,
                           to_db(it.cost_price)?, to_db(it.sale_price)?, to_db(it.gst_rate)?,
                           it.hsn.trim(), it.spec.trim(), it.needs_qc, it.supplier_id];
        if it.id == 0 {
            self.conn
                .execute(
                    "INSERT INTO items (code,name,uom,category,reorder_level,cost_price,sale_price,gst_rate,hsn,spec,needs_qc,supplier_id)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                    vals,
                )
                .map_err(|e| friendly(e, &format!("Item code {code}")))?;
            Ok(self.conn.last_insert_rowid())
        } else {
            let mut p: Vec<&dyn rusqlite::ToSql> = vals.to_vec();
            p.push(&it.id);
            self.conn
                .execute(
                    "UPDATE items SET code=?1,name=?2,uom=?3,category=?4,reorder_level=?5,
                     cost_price=?6,sale_price=?7,gst_rate=?8,hsn=?9,spec=?10,needs_qc=?11,supplier_id=?12 WHERE id=?13",
                    p.as_slice(),
                )
                .map_err(|e| friendly(e, &format!("Item code {code}")))?;
            Ok(it.id)
        }
    }

    pub fn delete_item(&mut self, id: i64) -> Result<()> {
        let used: i64 = self.conn.query_row(
            "SELECT (SELECT COUNT(*) FROM order_lines WHERE item_id=?1)
                  + (SELECT COUNT(*) FROM stock_moves WHERE item_id=?1)
                  + (SELECT COUNT(*) FROM boms WHERE parent_id=?1 OR component_id=?1)
                  + (SELECT COUNT(*) FROM work_orders WHERE item_id=?1)
                  + (SELECT COUNT(*) FROM wo_materials WHERE item_id=?1)
                  + (SELECT COUNT(*) FROM routings WHERE item_id=?1)
                  + (SELECT COUNT(*) FROM quality_plans WHERE item_id=?1)
                  + (SELECT COUNT(*) FROM ncrs WHERE item_id=?1)",
            [id],
            |r| r.get(0),
        )?;
        if used > 0 {
            return rule("Item is used in orders, stock, BOMs, work orders, routings or quality records and cannot be deleted.");
        }
        self.conn.execute("DELETE FROM items WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn list_parties(&self, kind: PartyKind, search: &str) -> Result<Vec<Party>> {
        let like = format!("%{search}%");
        let mut st = self.conn.prepare(
            "SELECT * FROM parties WHERE kind=?1 AND (code LIKE ?2 OR name LIKE ?2 OR gstin LIKE ?2)
             ORDER BY code",
        )?;
        let rows = st.query_map(params![kind.code(), like], party_from_row)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn save_party(&mut self, p: &Party) -> Result<i64> {
        let (code, name) = (p.code.trim(), p.name.trim());
        if code.is_empty() || name.is_empty() {
            return rule("Code and name are required.");
        }
        let (gstin, state) = check_gst(&p.gstin, &p.state_code)?;
        if !(0..=365).contains(&p.credit_days) {
            return rule("Credit days must be between 0 and 365.");
        }
        let what = format!("{} code {code}", p.kind.label());
        if p.id == 0 {
            self.conn
                .execute(
                    "INSERT INTO parties (kind,code,name,gstin,phone,email,address,contact,state_code,credit_days) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                    params![p.kind.code(), code, name, gstin, p.phone.trim(), p.email.trim(), p.address.trim(), p.contact.trim(), state, p.credit_days],
                )
                .map_err(|e| friendly(e, &what))?;
            Ok(self.conn.last_insert_rowid())
        } else {
            self.conn
                .execute(
                    "UPDATE parties SET code=?1,name=?2,gstin=?3,phone=?4,email=?5,address=?6,contact=?7,state_code=?8,credit_days=?9 WHERE id=?10",
                    params![code, name, gstin, p.phone.trim(), p.email.trim(), p.address.trim(), p.contact.trim(), state, p.credit_days, p.id],
                )
                .map_err(|e| friendly(e, &what))?;
            Ok(p.id)
        }
    }

    pub fn delete_party(&mut self, id: i64) -> Result<()> {
        let n: i64 = self.conn.query_row("SELECT (SELECT COUNT(*) FROM orders WHERE party_id=?1) + (SELECT COUNT(*) FROM voucher_lines WHERE party_id=?1) + (SELECT COUNT(*) FROM items WHERE supplier_id=?1)", [id], |r| r.get(0))?;
        if n > 0 {
            return rule("This party is used in orders, accounts or items and cannot be deleted.");
        }
        self.conn.execute("DELETE FROM parties WHERE id=?1", [id])?;
        Ok(())
    }
}
