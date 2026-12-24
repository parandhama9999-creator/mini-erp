//! GST invoices, payments, quality holds, payroll, users and every report.

mod common;
use common::*;
use erp_core::api::App;
use erp_core::*;
use serde_json::{json, Value};

fn bill(line: i64, qty: &str) -> BillLine {
    BillLine { order_line_id: line, qty: d(qty), rate: None }
}

fn first_invoice(db: &Db, side: &str) -> Value {
    db.list_invoices(side, "").unwrap()[0].clone()
}

#[test]
fn gst_split_depends_on_state() {
    let (mut db, ids) = setup();
    db.opening_stock(ids.riv, d("1000"), d("1"), "A").unwrap();
    for (party, want) in [(ids.local, ("22.5", "22.5", "0")), (ids.cus, ("0", "0", "45.01"))] {
        let (id, l) = order(&mut db, OrderKind::Sales, party, ids.riv, "100", "2.5005");
        assert!(msg(db.create_invoice(InvoiceKind::Sales, id, "", "", "", &[bill(l, "1")])).contains("only 0 dispatched"));
        ship(&mut db, id, vec![line(l, "100")], "").unwrap();
        db.create_invoice(InvoiceKind::Sales, id, "", "", "", &[bill(l, "100")]).unwrap();
        assert!(db.create_invoice(InvoiceKind::Sales, id, "", "", "", &[bill(l, "1")]).is_err(), "billed twice");
        let inv = db.invoice(first_invoice(&db, "sales")["id"].as_i64().unwrap()).unwrap();
        let h = &inv["head"];
        // 250.05 taxable: 9% is 22.5045 (22.50) twice, 18% is 45.009 (45.01).
        // Both totals round to 295.
        assert_eq!((h["taxable"].as_str(), h["total"].as_str()), (Some("250.05"), Some("295")));
        assert_eq!((h["cgst"].as_str().unwrap(), h["sgst"].as_str().unwrap(), h["igst"].as_str().unwrap()), want);
    }
    books_ok(&db);
    assert_eq!(balance(&db, 1100), d("590"));
}

#[test]
fn purchase_to_payment() {
    let (mut db, ids) = setup();
    let (id, l) = receive(&mut db, &ids, ids.rm, "100", "400", "H1");
    assert_eq!(balance(&db, 2200), d("-40000"), "received, not billed");
    let mut b = bill(l, "100");
    b.rate = Some(d("410"));
    assert!(msg(db.create_invoice(InvoiceKind::Purchase, id, "", "", "", &[b.clone()])).contains("bill number"));
    db.create_invoice(InvoiceKind::Purchase, id, "", "B-1", "", &[b]).unwrap();
    assert_eq!((balance(&db, 2200), balance(&db, 5120), balance(&db, 2000)), (d("0"), d("1000"), d("-48380")));
    let (id2, l2) = receive(&mut db, &ids, ids.rm, "1", "400", "H2");
    assert!(msg(db.create_invoice(InvoiceKind::Purchase, id2, "", "b-1", "", &[bill(l2, "1")])).contains("already entered"));
    books_ok(&db);

    let inv = first_invoice(&db, "purchase")["id"].as_i64().unwrap();
    let pay = |db: &mut Db, amount: &str, alloc: &str| {
        let a: Vec<_> = if alloc.is_empty() { vec![] } else { vec![Allocation { invoice_id: inv, amount: d(alloc) }] };
        db.save_payment(PartyKind::Supplier, ids.sup, "", 1010, d(amount), "UTR1", "", &a)
    };
    assert!(msg(pay(&mut db, "50000", "50000")).contains("only 48380 outstanding"));
    assert!(msg(pay(&mut db, "100", "200")).contains("left to allocate"));
    pay(&mut db, "8380", "8380").unwrap();
    assert!(db.cancel_invoice(inv).is_err(), "has payments");
    pay(&mut db, "45000", "").unwrap(); // advance, matched afterwards
    let adv = db.list_payments("").unwrap()[0].clone();
    assert_eq!(adv["unallocated"], "45000");
    db.allocate_payment(adv["id"].as_i64().unwrap(), &[Allocation { invoice_id: inv, amount: d("40000") }]).unwrap();
    assert_eq!(db.invoice(inv).unwrap()["head"]["balance"], "0");
    assert_eq!((balance(&db, 2000), balance(&db, 1010)), (d("5000"), d("-53380")));
    books_ok(&db);
}

#[test]
fn returns_and_notes() {
    let (mut db, ids) = setup();
    db.opening_stock(ids.riv, d("1000"), d("1"), "A").unwrap();
    let (id, l) = order(&mut db, OrderKind::Sales, ids.local, ids.riv, "1000", "10");
    ship(&mut db, id, vec![line(l, "1000")], "").unwrap();
    db.create_invoice(InvoiceKind::Sales, id, "", "", "", &[bill(l, "1000")]).unwrap();
    let inv = first_invoice(&db, "sales")["id"].as_i64().unwrap();
    let il = db.invoice(inv).unwrap()["lines"][0]["id"].as_i64().unwrap();
    let back = |q: &str| ReturnLine { line_id: il, qty: d(q), lot: None };
    assert!(db.create_note(inv, "", "damaged", true, &[back("600"), back("600")]).is_err());
    db.create_note(inv, "", "damaged", true, &[back("200")]).unwrap();
    assert!(msg(db.create_note(inv, "", "x", false, &[back("801")])).contains("only 800"));
    assert_eq!(db.invoice(inv).unwrap()["head"]["balance"], "9440");
    assert!(db.lot_balances(ids.riv, false).unwrap()[0].on_hold, "returned goods wait for inspection");
    for way in [Direction::Back, Direction::Forward] {
        assert!(db.trace(ids.riv, "A", way).unwrap().find("ret")[0].contains("damaged"));
    }
    books_ok(&db);

    // Purchase return: stock leaves at cost, the supplier owes the billed price.
    let (po, pl) = receive(&mut db, &ids, ids.rm, "10", "400", "H1");
    db.create_invoice(InvoiceKind::Purchase, po, "", "B9", "", &[bill(pl, "10")]).unwrap();
    let pinv = first_invoice(&db, "purchase")["id"].as_i64().unwrap();
    let pil = db.invoice(pinv).unwrap()["lines"][0]["id"].as_i64().unwrap();
    db.create_note(pinv, "", "wrong alloy", true, &[ReturnLine { line_id: pil, qty: d("4"), lot: None }]).unwrap();
    assert_eq!((on_hand(&db, ids.rm), balance(&db, 2200), balance(&db, 5120)), (d("6"), d("0"), d("0")));
    books_ok(&db);

    // Cancelling an invoice frees the quantity for a new one.
    let (po, pl) = receive(&mut db, &ids, ids.rm, "5", "400", "H2");
    db.create_invoice(InvoiceKind::Purchase, po, "", "B10", "", &[bill(pl, "5")]).unwrap();
    let x = first_invoice(&db, "purchase")["id"].as_i64().unwrap();
    db.cancel_invoice(x).unwrap();
    books_ok(&db);
    db.create_invoice(InvoiceKind::Purchase, po, "", "B10", "", &[bill(pl, "5")]).unwrap();
    books_ok(&db);
}

/// One order line, shipped and billed in full. Returns (invoice id, invoice line id).
fn sold(db: &mut Db, party: i64, item: i64, qty: &str, rate: &str) -> (i64, i64) {
    let (id, l) = order(db, OrderKind::Sales, party, item, qty, rate);
    ship(db, id, vec![line(l, qty)], "").unwrap();
    db.create_invoice(InvoiceKind::Sales, id, "", "", "", &[bill(l, qty)]).unwrap();
    let inv = first_invoice(db, "sales")["id"].as_i64().unwrap();
    (inv, db.invoice(inv).unwrap()["lines"][0]["id"].as_i64().unwrap())
}

#[test]
fn bills_in_parts_clear_all_that_was_received() {
    let (mut db, ids) = setup();
    // 301.01 received, but 3 x 100.34 billed: the paisa is a variance, not something still unbilled.
    let (po, l) = receive(&mut db, &ids, ids.rm, "3", "100.335", "H1");
    for no in ["B1", "B2", "B3"] {
        db.create_invoice(InvoiceKind::Purchase, po, "", no, "", &[bill(l, "1")]).unwrap();
    }
    assert_eq!((balance(&db, 2200), balance(&db, 5120)), (d("0"), d("0.01")));
    books_ok(&db);
}

#[test]
fn customer_returns_undo_the_dispatch() {
    let (mut db, ids) = setup();
    db.opening_stock(ids.riv, d("100"), d("1"), "A").unwrap();
    db.opening_stock(ids.riv, d("60"), d("2"), "B").unwrap();
    db.save_order(&new_order(OrderKind::Sales, ids.local, vec![nl(ids.riv, "80", "10"), nl(ids.riv, "80", "11")])).unwrap();
    let id = db.list_orders(OrderKind::Sales, "").unwrap()[0].id;
    let ls: Vec<i64> = db.order_lines(id).unwrap().iter().map(|l| l.id).collect();
    ship(&mut db, id, vec![line(ls[0], "80"), line(ls[1], "80")], "").unwrap();
    db.create_invoice(InvoiceKind::Sales, id, "", "", "", &[bill(ls[0], "80"), bill(ls[1], "80")]).unwrap();
    let inv = first_invoice(&db, "sales")["id"].as_i64().unwrap();
    let back: Vec<_> = db.invoice(inv).unwrap()["lines"].as_array().unwrap().iter().map(|l| ReturnLine { line_id: l["id"].as_i64().unwrap(), qty: d("80"), lot: None }).collect();
    db.create_note(inv, "", "wrong size", true, &back).unwrap();
    // At the cost it left with, although no stock was left to take an average from,
    // and never more of a lot than went out, although two lines share the lots.
    assert_eq!((db.stock_position("FG-RIV").unwrap()[0]["value"].clone(), balance(&db, 5000)), (json!("220"), d("0")));
    let lots: Vec<_> = db.lot_balances(ids.riv, false).unwrap().into_iter().map(|b| (b.lot_no, b.qty)).collect();
    assert_eq!(lots, [("A".to_string(), d("100")), ("B".to_string(), d("60"))]);
    books_ok(&db);
}

#[test]
fn a_supplier_gets_back_only_what_it_sent() {
    let (mut db, ids) = setup();
    receive(&mut db, &ids, ids.rm, "10", "400", "OTHER");
    let (po, l) = receive(&mut db, &ids, ids.rm, "10", "400", "BAD");
    db.create_invoice(InvoiceKind::Purchase, po, "", "B1", "", &[bill(l, "10")]).unwrap();
    let inv = first_invoice(&db, "purchase")["id"].as_i64().unwrap();
    let il = db.invoice(inv).unwrap()["lines"][0]["id"].as_i64().unwrap();
    let send = |db: &mut Db, q: &str, lot: Option<&str>, stock: bool| db.create_note(inv, "", "cracks", stock, &[ReturnLine { line_id: il, qty: d(q), lot: lot.map(Into::into) }]);
    assert!(msg(send(&mut db, "1", Some("OTHER"), true)).contains("only 0 of what came on this order"));
    send(&mut db, "4", None, true).unwrap(); // not from OTHER, although that is older
    db.hold_lot(ids.rm, "BAD", "recheck").unwrap();
    assert!(msg(send(&mut db, "1", None, true)).contains("on hold"));
    let lots: Vec<_> = db.lot_balances(ids.rm, false).unwrap().into_iter().map(|b| (b.lot_no, b.qty)).collect();
    assert_eq!(lots, [("OTHER".to_string(), d("10")), ("BAD".to_string(), d("6"))]);
    send(&mut db, "6", None, false).unwrap(); // a claim for goods that are not sent back
    books_ok(&db);
}

#[test]
fn notes_settle_the_invoice() {
    let (mut db, ids) = setup();
    db.opening_stock(ids.riv, d("1000"), d("1"), "A").unwrap();
    let back = |line_id, q: &str| [ReturnLine { line_id, qty: d(q), lot: None }];
    // 33.41 each makes 100 in all, but three notes of 33 would leave 1 open for ever.
    let (inv, l) = sold(&mut db, ids.local, ids.riv, "3", "28.31");
    for _ in 0..3 {
        db.create_note(inv, "", "damaged", false, &back(l, "1")).unwrap();
    }
    assert_eq!((&db.invoice(inv).unwrap()["head"]["balance"], balance(&db, 1100)), (&json!("0"), d("0")));

    // What a customer has already paid for returned goods can settle the next invoice.
    let (inv, l) = sold(&mut db, ids.local, ids.riv, "100", "10");
    for part in ["180", "1000"] {
        db.save_payment(PartyKind::Customer, ids.local, "", 1010, d(part), "", "", &[Allocation { invoice_id: inv, amount: d(part) }]).unwrap();
    }
    db.create_note(inv, "", "damaged", false, &back(l, "50")).unwrap();
    let paid: Vec<_> = db.list_payments("").unwrap().iter().map(|p| (p["amount"].clone(), p["unallocated"].clone())).collect();
    assert_eq!(paid, [(json!("1000"), json!("590")), (json!("180"), json!("0"))]);
    assert_eq!(db.invoice(inv).unwrap()["head"]["balance"], "0");
    books_ok(&db);
}

#[test]
fn inspection_holds_and_releases() {
    let (mut db, ids) = setup();
    receive(&mut db, &ids, ids.ti, "10", "6000", "T1");
    let w = wo(&mut db, ids.pin, "1000", "");
    let m = db.wo_materials(w).unwrap()[0].id;
    let take = [IssueLine { material_id: m, qty: d("2"), lot: Some("T1".into()) }];
    assert!(msg(db.issue_materials(w, &take, false, "")).contains("on hold"));
    let q = db.list_inspections("").unwrap()[0]["id"].as_i64().unwrap();
    let res = |dia: &str| vec![ResultLine { name: "Wire diameter (mm)".into(), value: dia.into(), ok: true }, ResultLine { name: "Mill certificate".into(), value: "OK".into(), ok: true }];
    let done = |db: &mut Db, a: &str, r: &str, dia: &str, why: &str| db.complete_inspection(q, d(a), d(r), &res(dia), "QA", why);
    assert!(msg(done(&mut db, "9", "0", "4.80", "")).contains("must equal 10"));
    assert!(msg(done(&mut db, "10", "0", "", "")).contains("Enter the result"));
    // Out of limits fails even though the inspector ticked OK.
    assert!(msg(done(&mut db, "10", "0", "4.90", "")).contains("concession"));
    assert_eq!(done(&mut db, "8", "2", "4.80", "2 kg kinked").unwrap(), "Partial");
    assert!(done(&mut db, "10", "0", "4.80", "").is_err(), "only once");
    assert_eq!((on_hand(&db, ids.ti), balance(&db, 5110)), (d("8"), d("12000")));
    db.issue_materials(w, &take, false, "").unwrap();
    db.hold_lot(ids.ti, "T1", "supplier recall").unwrap();
    assert!(db.lot_balances(ids.ti, false).unwrap()[0].on_hold);
    books_ok(&db);
}

#[test]
fn journals_are_checked() {
    let (mut db, ids) = setup();
    let l = |account_id, dr: &str, cr: &str, party_id| JournalLine { account_id, party_id, debit: d(dr), credit: d(cr) };
    db.save_journal("", "Capital", &[l(1010, "500000", "0", None), l(3000, "0", "500000", None)]).unwrap();
    assert!(msg(db.save_journal("", "x", &[l(5300, "100", "0", None), l(1010, "0", "99", None)])).contains("differ by 1"));
    assert!(db.save_journal("", "x", &[l(1200, "100", "0", None), l(1010, "0", "100", None)]).is_err(), "inventory is stock-controlled");
    assert!(db.save_journal("", "x", &[l(1100, "100", "0", None), l(1010, "0", "100", None)]).is_err(), "receivable needs a party");
    db.save_journal("", "Old balance", &[l(1100, "100", "0", Some(ids.cus)), l(3100, "0", "100", None)]).unwrap();
    books_ok(&db);

    // Opening balances are journals too, so the lists by age must count them.
    db.save_journal("", "Old balance", &[l(3100, "70", "0", None), l(2000, "0", "70", Some(ids.sup))]).unwrap();
    db.save_payment(PartyKind::Customer, ids.cus, "", 1010, d("40"), "", "", &[]).unwrap();
    for (report, want) in [("receivables", json!("60")), ("payables", json!("70"))] {
        let r = db.report(report, "", "", None).unwrap()["rows"][0].clone();
        assert_eq!((&r["account"], &r["total"]), (&want, &want));
    }
    assert!(msg(db.save_payment(PartyKind::Customer, ids.cus, "", 1010, d("0.004"), "", "", &[])).contains("greater than zero"));
}

#[test]
fn a_new_account_needs_a_new_code() {
    let (mut db, _) = setup();
    assert!(msg(db.save_account(4000, "Scrap sales", "Income", true)).contains("4000 is already used for \"Sales\""));
    db.save_account(4010, "Scrap sales", "Income", true).unwrap();
    db.save_account(4010, "Sale of scrap", "Income", false).unwrap();
    assert!(db.list_accounts().unwrap().iter().any(|a| a["id"] == 4010 && a["name"] == "Sale of scrap"));
}

#[test]
fn payroll_uses_attendance() {
    let (mut db, _) = setup();
    let e = json!({ "name": "Ravi", "monthly_pay": "30000", "deductions": "1800", "active": "Yes" });
    db.save_register("employees", 0, e.as_object().unwrap()).unwrap();
    let id = db.register_rows("employees", "").unwrap()[0]["id"].as_i64().unwrap();
    assert!(db.mark_attendance(id, "2026-11-31", "A", "").is_err());
    db.mark_attendance(id, "2026-11-03", "A", "").unwrap();
    db.mark_attendance(id, "2026-11-04", "H", "").unwrap();
    db.mark_attendance(id, "2026-11-05", "L", "").unwrap();
    let p = &db.payroll("2026-11").unwrap()[0];
    assert_eq!((p["paid_days"].as_str(), p["gross"].as_str(), p["net"].as_str()), (Some("28.5"), Some("28500.00"), Some("26700.00")));
    db.post_payroll("2026-11").unwrap();
    assert!(db.post_payroll("2026-11").is_err(), "only once");
    assert!(db.mark_attendance(id, "2026-11-06", "A", "").is_err(), "month is closed");
    assert!(msg(db.pay_salaries("2026-11", 1010, "2026-11-20")).contains("before the payroll"));
    assert!(msg(db.post_payroll("2999-01")).contains("not started"));
    db.pay_salaries("2026-11", 1010, "").unwrap();
    assert_eq!((balance(&db, 2300), balance(&db, 2310), balance(&db, 5200)), (d("0"), d("-1800"), d("28500")));
    books_ok(&db);
}

#[test]
fn pay_starts_on_the_joining_date() {
    let (mut db, _) = setup();
    let e = json!({ "name": "Meena", "monthly_pay": "30000", "join_date": "2026-11-16", "active": "Yes" });
    db.save_register("employees", 0, e.as_object().unwrap()).unwrap();
    let id = db.register_rows("employees", "").unwrap()[0]["id"].as_i64().unwrap();
    assert!(db.payroll("2026-10").unwrap().is_empty());
    assert_eq!(db.payroll("2026-11").unwrap()[0]["gross"], "15000");
    db.mark_attendance(id, "2026-11-10", "A", "").unwrap(); // not here yet, so not counted twice
    db.mark_attendance(id, "2026-11-20", "A", "").unwrap();
    let paid_days = |month: &str| db.payroll(month).unwrap()[0]["paid_days"].clone();
    assert_eq!((paid_days("2026-11"), paid_days("2026-12")), (json!("14"), json!("31")));
}

#[test]
fn registers_validate_and_schedule() {
    let (mut db, _) = setup();
    let mut save = |t: &str, v: Value| db.save_register(t, 0, v.as_object().unwrap());
    assert!(msg(save("gauges", json!({ "code": "M1" }))).contains("Description is required"));
    save("gauges", json!({ "code": "M1", "name": "Micrometer", "last_done": "2026-01-01", "interval_days": "365" })).unwrap();
    assert!(msg(save("gauges", json!({ "code": "M1", "name": "Again" }))).contains("already exists"));
    save("leads", json!({ "company": "Acme", "stage": "New" })).unwrap();
    assert!(save("leads", json!({ "company": "Acme", "stage": "Maybe" })).is_err());
    assert!(save("users; DROP TABLE items", json!({})).is_err());
    assert_eq!(db.register_rows("gauges", "").unwrap()[0]["next_due"], "2027-01-01");
    assert!(db.register_rows("leads", "acme").unwrap()[0]["code"].as_str().unwrap().starts_with("LD-"));

    // The form sends every field back as shown, so recording a calibration still holds the old next date.
    let mut edit = |field: &str, v: &str| {
        let mut row = db.register_rows("gauges", "").unwrap()[0].as_object().unwrap().clone();
        row.insert(field.into(), json!(v));
        db.save_register("gauges", row["id"].as_i64().unwrap(), &row).unwrap();
        db.register_rows("gauges", "").unwrap()[0]["next_due"].clone()
    };
    assert_eq!(edit("last_done", "2026-12-20"), "2027-12-20");
    assert_eq!(edit("next_due", "2027-06-30"), "2027-06-30", "a date the user chose stays");
    assert_eq!(edit("name", "Micrometer 0-25"), "2027-06-30");
}

#[test]
fn a_reminder_finds_its_row() {
    let (mut db, _) = setup();
    let mut save = |t: &str, v: Value| db.save_register(t, 0, v.as_object().unwrap()).unwrap();
    save("work_centers", json!({ "code": "CH1", "name": "Header" }));
    save("leads", json!({ "company": "Acme", "stage": "New", "next_due": "2020-01-01" }));
    save("maintenance", json!({ "work_center_id": "1", "task": "Grease", "next_due": "2020-01-01" }));
    save("gauges", json!({ "code": "M1", "name": "Micrometer", "next_due": "2020-01-01" }));
    save("ncrs", json!({ "problem": "Cracks", "disposition": "Pending", "status": "Open", "next_due": "2020-01-01" }));
    // The lists hold the newest 500 rows, so the screen opens with this text in its search box.
    let due = db.reminders().unwrap();
    assert_eq!(due.len(), 4);
    for r in due {
        let reg = registers::REGISTERS.iter().find(|x| r["screen"] == x.title).unwrap();
        let hits = db.register_rows(reg.table, r["find"].as_str().unwrap()).unwrap();
        assert!(hits.iter().any(|x| x["id"] == r["id"]), "{r}");
    }
}

#[test]
fn every_report_and_list_runs() {
    let (mut db, ids) = setup();
    receive(&mut db, &ids, ids.rm, "100", "400", "H1");
    for r in db.report_list().as_array().unwrap() {
        let id = r["id"].as_str().unwrap();
        let ref_id = match r["ask"].as_str().unwrap() { "account" => Some(1200), "party" => Some(ids.sup), _ => None };
        let out = db.report(id, "", "", ref_id).unwrap_or_else(|e| panic!("{id}: {e}"));
        for row in out["rows"].as_array().unwrap() {
            for c in out["cols"].as_array().unwrap() {
                assert!(row.get(c["key"].as_str().unwrap()).is_some(), "{id} has no column {c}");
            }
        }
    }
    let bs = db.report("balance_sheet", "", "", None).unwrap();
    let total = |n: &str| bs["rows"].as_array().unwrap().iter().find(|r| r["name"] == n).unwrap()["amount"].clone();
    assert_eq!(total("Total assets"), total("Total liabilities and equity"));
    for r in registers::describe().as_array().unwrap() {
        db.register_rows(r["table"].as_str().unwrap(), "x").unwrap();
    }
    assert!(!db.search("RM-").unwrap().is_empty());
    let lot = db.search("H1").unwrap();
    assert!(lot.len() == 1 && lot[0]["screen"] == "Traceability" && lot[0]["id"] == ids.rm, "a lot is found without an inspection");
    db.dashboard(true).unwrap();
}

#[test]
fn sign_in_permissions_and_audit() {
    let mut app = App::new(Db::open_in_memory().unwrap());
    assert!(msg(app.call("list_items", &json!({}))).contains("sign in"));
    let company = json!({ "company_name": "Test Co", "state_code": "36" });
    let mut start = json!({ "username": "boss", "password": "short", "settings": company, "sample": true });
    assert!(msg(app.call("setup", &start)).contains("8 characters"));
    start["password"] = json!("unit-test-pass-1");
    app.call("setup", &start).unwrap();
    assert!(app.call("setup", &start).is_err(), "setup only once");
    app.call("save_user", &json!({ "id": 0, "username": "store", "role": "Stores", "active": true, "password": "unit-test-pass-2" })).unwrap();
    assert!(msg(app.call("save_user", &json!({ "id": 1, "username": "boss", "role": "Viewer", "active": true, "seen": app.seen() }))).contains("administrator"));
    app.call("logout", &json!({})).unwrap();
    assert!(app.call("login", &json!({ "username": "store", "password": "unit-test-pass-1" })).is_err());
    app.call("login", &json!({ "username": "STORE", "password": "unit-test-pass-2" })).unwrap();
    app.call("list_items", &json!({})).unwrap();
    for (cmd, a) in [("list_payments", json!({})), ("payroll", json!({ "month": "2026-11" })), ("report", json!({ "id": "profit_loss" })), ("list_users", json!({})),
                     ("save_item", json!({ "item": {} })), ("register_rows", json!({ "table": "employees" })), ("backup", json!({}))] {
        assert!(msg(app.call(cmd, &a)).contains("not allowed"), "{cmd}");
    }
    assert!(app.call("dashboard", &json!({})).unwrap().get("money").is_none());
    app.call("change_password", &json!({ "old": "unit-test-pass-2", "new": "unit-test-pass-3" })).unwrap();
    app.call("login", &json!({ "username": "boss", "password": "unit-test-pass-1" })).unwrap();
    let log = app.call("audit_log", &json!({})).unwrap().to_string();
    assert!(log.contains("save_user") && log.contains("login failed") && !log.contains("unit-test-pass"), "{log}");

    // A change to one's own user counts at once, and a new password does not undo it.
    app.call("save_user", &json!({ "id": 0, "username": "other", "role": "Admin", "active": true, "password": "unit-test-pass-4" })).unwrap();
    app.call("save_user", &json!({ "id": 1, "username": "chief", "role": "Viewer", "active": true, "seen": app.seen() })).unwrap();
    assert!(msg(app.call("list_users", &json!({}))).contains("not allowed"));
    app.call("change_password", &json!({ "old": "unit-test-pass-1", "new": "unit-test-pass-5" })).unwrap();
    let me = app.call("login", &json!({ "username": "chief", "password": "unit-test-pass-5" })).unwrap();
    assert_eq!(me["user"]["role"], "Viewer");
    app.call("login", &json!({ "username": "other", "password": "unit-test-pass-4" })).unwrap();
    app.call("save_user", &json!({ "id": 3, "username": "other", "role": "Viewer", "active": false, "seen": app.seen() })).unwrap_err();
    app.call("save_user", &json!({ "id": 1, "username": "chief", "role": "Admin", "active": true, "seen": app.seen() })).unwrap();
    app.call("save_user", &json!({ "id": 3, "username": "other", "role": "Admin", "active": false, "seen": app.seen() })).unwrap();
    assert!(msg(app.call("list_items", &json!({}))).contains("sign in"), "switched off, so signed out");
}
