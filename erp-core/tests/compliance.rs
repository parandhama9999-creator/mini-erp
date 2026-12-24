//! What GST and company law expect of the records: numbering, invoices that stay
//! as issued, the edit log and daily backups.

mod common;
use common::*;
use erp_core::api::App;
use erp_core::invoices::{BillLine, InvoiceKind};
use erp_core::*;
use serde_json::{json, Value};

const LOGIN: [(&str, &str); 2] = [("username", "boss"), ("password", "unit-test-pass-1")];

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("erp-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn app(db: Db, settings: Value) -> App {
    let mut app = App::new(db);
    app.call("setup", &json!({ LOGIN[0].0: LOGIN[0].1, LOGIN[1].0: LOGIN[1].1, "settings": settings, "sample": true })).unwrap();
    app
}

fn sell(db: &mut Db, ids: &Ids, party: i64, date: &str) -> String {
    let (id, l) = order(db, OrderKind::Sales, party, ids.riv, "10", "100");
    ship(db, id, vec![line(l, "10")], "").unwrap();
    db.create_invoice(InvoiceKind::Sales, id, date, "", "", &[BillLine { order_line_id: l, qty: d("10"), rate: None }]).unwrap()
}

#[test]
fn numbers_run_by_financial_year() {
    let (mut db, ids) = setup();
    db.opening_stock(ids.riv, d("100"), d("1"), "A").unwrap();
    let got: Vec<String> = ["2026-03-31", "2026-04-01", "2026-12-31", "2027-01-01", "2027-03-31"].iter().map(|on| sell(&mut db, &ids, ids.local, on)).collect();
    assert_eq!(got, ["SI-25-26-0001", "SI-26-27-0001", "SI-26-27-0002", "SI-26-27-0003", "SI-26-27-0004"]);
    assert!(got.iter().all(|n| n.len() <= 16));

    // An invoice dated ahead is cancelled on its own date, not before it.
    sell(&mut db, &ids, ids.local, "2999-01-31");
    let (id, before) = (db.list_invoices("sales", "").unwrap()[0]["id"].as_i64().unwrap(), balance(&db, 1100));
    db.cancel_invoice(id).unwrap();
    assert_eq!(balance(&db, 1100), before);
    books_ok(&db);
}

#[test]
fn typed_codes_do_not_stop_the_numbering() {
    let (mut db, _) = setup();
    let mut save = |v: Value| db.save_register("assets", 0, v.as_object().unwrap());
    save(json!({ "name": "Header", "status": "In use" })).unwrap();
    let first = db.register_rows("assets", "").unwrap()[0]["code"].as_str().unwrap().to_string();
    let series = first.strip_suffix("0001").unwrap();
    for code in [format!("{first}-B"), format!("{series}0009"), format!("{series}SPARE")] {
        db.save_register("assets", 0, json!({ "code": code, "name": "Typed", "status": "In use" }).as_object().unwrap()).unwrap();
    }
    db.save_register("assets", 0, json!({ "name": "Lathe", "status": "In use" }).as_object().unwrap()).unwrap();
    assert_eq!(db.register_rows("assets", "Lathe").unwrap()[0]["code"], format!("{series}0010"));
}

#[test]
fn delivery_address_and_challan_values_follow_the_order() {
    let (mut db, ids) = setup();
    db.opening_stock(ids.riv, d("100"), d("1"), "A").unwrap();
    let l = NewLine { disc_pct: d("10"), gst_rate: Some(d("18")), ..nl(ids.riv, "10", "100") };
    db.save_order(&NewOrder { ship_to: " Gate 3, Hosur ".into(), ..new_order(OrderKind::Quotation, ids.cus, vec![l]) }).unwrap();
    let quote = db.list_orders(OrderKind::Quotation, "").unwrap()[0].id;
    db.quote_to_order(quote, "").unwrap();
    let so = db.list_orders(OrderKind::Sales, "").unwrap().remove(0);
    assert_eq!(so.ship_to, "Gate 3, Hosur");
    let l = db.order_lines(so.id).unwrap()[0].id;
    ship(&mut db, so.id, vec![line(l, "4")], "").unwrap();
    let challan = db.list_shipments("DC", "").unwrap()[0]["id"].as_i64().unwrap();
    let on_challan = db.shipment_lines(challan).unwrap().remove(0);
    assert_eq!((&on_challan["value"], &on_challan["gst_rate"]), (&json!("360"), &json!("18")));
    db.create_invoice(InvoiceKind::Sales, so.id, "", "", "", &[BillLine { order_line_id: l, qty: d("4"), rate: None }]).unwrap();
    let id = db.list_invoices("sales", "").unwrap()[0]["id"].as_i64().unwrap();
    let head = &db.invoice(id).unwrap()["head"];
    assert_eq!((&head["ship_to"], &head["taxable"], &head["igst"]), (&json!("Gate 3, Hosur"), &json!("360"), &json!("64.8")));
    books_ok(&db);
}

#[test]
fn an_issued_invoice_never_changes() {
    let (mut db, ids) = setup();
    db.opening_stock(ids.riv, d("100"), d("1"), "A").unwrap();
    let mut p = db.list_parties(PartyKind::Customer, "").unwrap().into_iter().find(|p| p.id == ids.local).unwrap();
    p.address = "12 Old Road".into();
    p.gstin = "36AAAAA0000A1Z5".into();
    db.save_party(&p).unwrap();
    sell(&mut db, &ids, ids.local, "");
    let id = db.list_invoices("sales", "").unwrap()[0]["id"].as_i64().unwrap();
    p.address = "99 New Road".into();
    p.name = "Renamed Ltd".into();
    p.gstin = "".into();
    db.save_party(&p).unwrap();
    let mut item = db.get_item(ids.riv).unwrap();
    let was = item.name.clone();
    item.name = "Something else".into();
    item.uom = "KG".into();
    db.save_item(&item).unwrap();
    db.save_settings(json!({ "company_name": "New Owner Ltd", "state_code": "36", "address": "Plot 7" }).as_object().unwrap()).unwrap();
    let inv = db.invoice(id).unwrap();
    assert_eq!((&inv["head"]["address"], &inv["head"]["party_name"]), (&json!("12 Old Road"), &json!("Sample Local Engineering")));
    assert_eq!((&inv["lines"][0]["name"], &inv["company"]["company_name"]), (&json!(was), &json!("Test Co")));
    // It had no company address when issued, so that blank is completed, and only the GSTIN is still missing.
    assert_eq!(inv["company"]["address"], "Plot 7");
    assert_eq!(inv["missing"], json!(["your GSTIN"]));
    // The registers that a GST return is made from must say what the invoice says.
    let row = |report: &str| db.report(report, "", "", None).unwrap()["rows"][0].clone();
    assert_eq!((&row("sales_register")["party"], &row("sales_register")["gstin"]), (&json!("Sample Local Engineering"), &json!("36AAAAA0000A1Z5")));
    assert_eq!((&row("gst_rates")["type"], &row("hsn")["uom"]), (&json!("Registered (B2B)"), &inv["lines"][0]["uom"]));
}

#[test]
fn edit_log_keeps_before_and_after() {
    let mut app = app(Db::open_in_memory().unwrap(), json!({ "company_name": "Test Co", "state_code": "36" }));
    let mut item = app.call("list_items", &json!({ "search": "FG-RIV" })).unwrap()[0].clone();
    item["sale_price"] = json!("2.75");
    app.call("save_item", &json!({ "item": item, "seen": app.seen() })).unwrap();
    app.call("list_items", &json!({})).unwrap();
    app.call("save_item", &json!({ "item": item, "seen": app.seen() })).unwrap(); // nothing changed, nothing logged
    app.call("save_party", &json!({ "party": { "kind": "C", "code": "X1", "name": "Short Lived", "credit_days": 30 } })).unwrap();
    let id = app.call("list_parties", &json!({ "kind": "C", "search": "X1" })).unwrap()[0]["id"].clone();
    app.call("delete_party", &json!({ "id": id, "seen": app.seen() })).unwrap();
    let log = app.call("report", &json!({ "id": "edit_log" })).unwrap();
    let seen: Vec<_> = log["rows"].as_array().unwrap().iter().filter(|r| r["record"] == "FG-RIV-0408" || r["record"] == "X1").collect();
    let brief: Vec<_> = seen.iter().map(|r| (r["action"].as_str().unwrap(), r["username"].as_str().unwrap())).collect();
    assert_eq!(brief, [("Added", "boss"), ("Changed", "boss"), ("Added", "boss"), ("Deleted", "boss")]);
    assert_eq!(seen[1]["change"], "sale_price: 2.5 → 2.75");
    assert!(seen[3]["change"].as_str().unwrap().contains("name: Short Lived"));
    let all = log.to_string();
    assert!(!all.contains("hash") && !all.contains("salt") && !all.contains(LOGIN[1].1), "no password data in the log");
}

#[test]
fn every_table_is_logged_and_removal_is_noticed() {
    let dir = temp("log");
    let file = dir.join("erp.db");
    drop(app(Db::open(&file).unwrap(), json!({ "company_name": "Test Co", "state_code": "36" })));
    let raw = rusqlite::Connection::open(&file).unwrap();
    let count = |sql: &str| raw.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    let tables = count("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name NOT IN ('audit_log','edit_log')");
    assert_eq!(count("SELECT COUNT(*) FROM sqlite_master WHERE type='trigger' AND name LIKE 'log\\_%' ESCAPE '\\'"), tables * 3);
    // Another program can neither change a logged table unseen nor rewrite the log.
    assert!(raw.execute("UPDATE parties SET name='x'", []).is_err());
    assert!(raw.execute("DELETE FROM edit_log", []).unwrap_err().to_string().contains("cannot be"));
    raw.execute_batch("DROP TRIGGER log_parties_update; DROP TRIGGER vl_no_delete;").unwrap();
    raw.execute("UPDATE parties SET name='x'", []).unwrap();
    drop(raw);
    let db = Db::open(&file).unwrap();
    let log = db.report("edit_log", "", "", None).unwrap();
    let restored: Vec<_> = log["rows"].as_array().unwrap().iter().filter(|r| r["action"] == "Restored").map(|r| r["tbl"].as_str().unwrap()).collect();
    assert_eq!(restored, ["parties", "voucher lines"]);
    drop(db);
    let back = "SELECT COUNT(*) FROM sqlite_master WHERE type='trigger' AND name IN ('log_parties_update','vl_no_delete')";
    assert_eq!(rusqlite::Connection::open(&file).unwrap().query_row(back, [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn daily_backup_runs_at_sign_in_and_failure_is_shown() {
    let dir = temp("daily");
    let second = dir.join("other drive");
    std::fs::create_dir_all(&second).unwrap();
    std::fs::create_dir_all(dir.join("backups")).unwrap();
    for n in 1..=31 {
        std::fs::write(dir.join(format!("backups/daily-2020-01-{n:02}.db")), "old").unwrap();
    }
    std::fs::write(dir.join("backups/erp-20200101-000000.db"), "made by hand").unwrap();
    // Another company's copy for today, and a file that only looks similar.
    let today = Db::open_in_memory().unwrap().report("trial_balance", "", "", None).unwrap()["to"].as_str().unwrap().to_string();
    std::fs::write(second.join(format!("OtherCo-daily-{today}.db")), "theirs").unwrap();
    std::fs::write(second.join("TestCo-daily-notes.db"), "keep").unwrap();
    let mut a = app(Db::open(dir.join("erp.db")).unwrap(), json!({ "company_name": "Test Co", "state_code": "36", "backup_folder": second }));
    assert_eq!(a.call("me", &json!({})).unwrap()["notice"], "");
    let daily = |p: &std::path::Path| std::fs::read_dir(p).unwrap().filter(|f| f.as_ref().unwrap().file_name().to_str().unwrap().contains("daily-20")).count();
    assert_eq!((daily(&dir.join("backups")), daily(&second)), (30, 2));
    assert!(second.join("TestCo-daily-notes.db").exists());
    assert!(dir.join("backups/erp-20200101-000000.db").exists(), "manual backups are never removed");
    assert_eq!(Db::open(second.join(format!("TestCo-daily-{today}.db"))).unwrap().check_books().unwrap(), Vec::<String>::new());
    let use_folder = |a: &mut App, p: &std::path::Path| {
        a.call("settings", &json!({})).unwrap();
        a.call("save_settings", &json!({ "seen": a.seen(), "settings": { "company_name": "Test Co", "state_code": "36", "backup_folder": p } })).unwrap();
        a.call("me", &json!({})).unwrap()["notice"].as_str().unwrap().to_string()
    };
    // A new folder is tried as soon as it is saved.
    let third = dir.join("third");
    std::fs::create_dir_all(&third).unwrap();
    assert_eq!((use_folder(&mut a, &third).as_str(), daily(&third)), ("", 1));
    assert!(use_folder(&mut a, std::path::Path::new("Backups")).contains("full path"));
    assert!(use_folder(&mut a, &dir.join("missing")).contains("failed"));
    let me = a.call("login", &json!({ LOGIN[0].0: LOGIN[0].1, LOGIN[1].0: LOGIN[1].1 })).unwrap();
    assert!(me["notice"].as_str().unwrap().contains("failed") && me["user"]["username"] == "boss");
    drop(a);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn licence_can_be_read_before_setup() {
    let l = erp_core::api::legal();
    assert!(l["licence"].as_str().unwrap().starts_with("MINI ERP SOFTWARE LICENCE"));
    assert!(l["notices"].as_str().unwrap().contains("Mozilla Public License Version 2.0"));
}

#[test]
fn a_version_1_database_is_upgraded_with_its_data() {
    let dir = temp("v1");
    let file = dir.join("erp.db");
    let raw = rusqlite::Connection::open(&file).unwrap();
    raw.execute_batch(include_str!("../src/schema_v1.sql")).unwrap();
    raw.execute_batch(
        "PRAGMA user_version=1;
         INSERT INTO settings VALUES ('company_name','Old Co'),('gstin','G1');
         INSERT INTO parties (id,kind,code,name,address,state_code) VALUES (1,'C','C1','Buyer','Street 1','36');
         INSERT INTO items (id,code,name,uom,hsn) VALUES (1,'I1','Rivet','NOS','7616');
         INSERT INTO orders (id,kind,doc_no,party_id,doc_date) VALUES (1,'SO','SO-2026-0001',1,'2026-12-01');
         INSERT INTO order_lines (id,order_id,item_id,qty) VALUES (1,1,1,1000000);
         INSERT INTO vouchers (id,doc_date,kind,ref_no) VALUES (1,'2026-12-01','Sales','SI-2026-0001');
         INSERT INTO invoices VALUES (1,'SI','SI-2026-0001',1,1,NULL,'2026-12-01','2026-12-31','','36',1000000,0,0,0,0,1000000,'Posted',1,'');
         INSERT INTO invoice_lines VALUES (1,1,1,NULL,1,'7616',1000000,1000000,0,0,1000000,0,0,0);",
    )
    .unwrap();
    drop(raw);
    let db = Db::open(&file).unwrap();
    let inv = db.invoice(1).unwrap();
    assert_eq!((&inv["head"]["party_name"], &inv["company"]["company_name"], &inv["lines"][0]["name"]), (&json!("Buyer"), &json!("Old Co"), &json!("Rivet")));
    let missing = inv["missing"].as_array().unwrap();
    assert_eq!((missing.len(), &missing[0]), (2, &json!("your address")));
    assert!(missing[1].as_str().unwrap().contains("bill of supply"), "its only line has no GST");
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}
