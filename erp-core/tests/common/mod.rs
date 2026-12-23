#![allow(dead_code)]
use erp_core::*;

pub fn d(s: &str) -> Dec {
    s.parse().unwrap()
}

/// `cus` is in another state (IGST); `local` is in ours (CGST + SGST).
pub struct Ids { pub rm: i64, pub ti: i64, pub riv: i64, pub slv: i64, pub pin: i64, pub sup: i64, pub cus: i64, pub local: i64 }

pub fn setup() -> (Db, Ids) {
    let mut db = Db::open_in_memory().unwrap();
    db.seed_demo().unwrap();
    let s = serde_json::json!({ "company_name": "Test Co", "state_code": "36" });
    db.save_settings(s.as_object().unwrap()).unwrap();
    let find = |c: &str| db.list_items(c).unwrap()[0].id;
    let cust = db.list_parties(PartyKind::Customer, "").unwrap();
    let ids = Ids {
        rm: find("RM-AL2117"), ti: find("RM-TI64"), riv: find("FG-RIV-0408"), slv: find("FG-SLV-0610"), pin: find("FG-PIN-0306"),
        sup: db.list_parties(PartyKind::Supplier, "").unwrap()[0].id, cus: cust[0].id, local: cust[1].id,
    };
    (db, ids)
}

pub fn nl(item_id: i64, qty: &str, rate: &str) -> NewLine {
    NewLine { item_id, qty: d(qty), rate: d(rate), ..Default::default() }
}

pub fn new_order(kind: OrderKind, party_id: i64, lines: Vec<NewLine>) -> NewOrder {
    NewOrder { id: 0, kind, party_id, date: "".into(), due_date: "".into(), party_ref: "".into(), remarks: "".into(), ship_to: "".into(), lines }
}

/// One-line order. Returns (order id, line id).
pub fn order(db: &mut Db, kind: OrderKind, party: i64, item: i64, qty: &str, rate: &str) -> (i64, i64) {
    db.save_order(&new_order(kind, party, vec![nl(item, qty, rate)])).unwrap();
    let id = db.list_orders(kind, "").unwrap()[0].id;
    (id, db.order_lines(id).unwrap()[0].id)
}

pub fn line(line_id: i64, qty: &str) -> FulfilLine {
    FulfilLine { line_id, qty: d(qty), lot: None }
}

pub fn ship(db: &mut Db, id: i64, lines: Vec<FulfilLine>, lot: &str) -> Result<(OrderStatus, String)> {
    db.fulfil_order(&Fulfil { id, lines, lot: lot.into(), ..Default::default() })
}

/// Order and receive in one go. Returns (order id, line id).
pub fn receive(db: &mut Db, ids: &Ids, item: i64, qty: &str, rate: &str, lot: &str) -> (i64, i64) {
    let (id, l) = order(db, OrderKind::Purchase, ids.sup, item, qty, rate);
    ship(db, id, vec![line(l, qty)], lot).unwrap();
    (id, l)
}

pub fn on_hand(db: &Db, item: i64) -> Dec {
    db.get_item(item).unwrap().on_hand
}

pub fn msg<T: std::fmt::Debug>(r: Result<T>) -> String {
    r.unwrap_err().to_string()
}

pub fn wo(db: &mut Db, item_id: i64, qty: &str, lot: &str) -> i64 {
    db.create_wo(&NewWo { item_id, qty: d(qty), out_lot: lot.into(), ..Default::default() }).unwrap();
    db.list_wos("").unwrap()[0].id
}

pub fn issue_all(db: &mut Db, wo: i64) {
    let todo: Vec<_> = db.wo_materials(wo).unwrap().iter().map(|m| IssueLine { material_id: m.id, qty: m.pending, lot: None }).collect();
    db.issue_materials(wo, &todo, false, "").unwrap();
}

/// Balance of one account from the trial balance; credit is negative.
pub fn balance(db: &Db, code: i64) -> Dec {
    let r = db.report("trial_balance", "", "", None).unwrap();
    let n = |v: &serde_json::Value| v.as_str().unwrap().parse::<Dec>().unwrap();
    r["rows"].as_array().unwrap().iter().find(|r| r["code"] == code).map_or(Dec::ZERO, |r| n(&r["debit"]) - n(&r["credit"]))
}

/// Every ledger must agree with every other, whatever just happened.
pub fn books_ok(db: &Db) {
    assert_eq!(db.check_books().unwrap(), Vec::<String>::new());
}
