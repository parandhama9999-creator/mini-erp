//! Several windows on one database: who did it, what they may do, and nobody overwrites anybody.

use erp_core::api::App;
use erp_core::Db;
use serde_json::{json, Value};

const PASS: &str = "unit-test-pass-1";

/// The main PC's own window, and one for each further user on another PC.
fn office(others: &[(&str, &str)]) -> (App, Vec<App>) {
    let mut main = App::new(Db::open_in_memory().unwrap());
    main.call("setup", &json!({ "username": "boss", "full_name": "The Boss", "password": PASS, "sample": true, "settings": { "company_name": "Test Co", "state_code": "36" } })).unwrap();
    let pcs = others.iter().map(|(name, role)| {
        main.call("save_user", &json!({ "id": 0, "username": name, "full_name": "", "role": role, "active": true, "password": PASS })).unwrap();
        let mut pc = main.on_pc(&format!("PC-OF-{name}"));
        assert_eq!(pc.call("list_items", &json!({})).unwrap_err().to_string(), "Please sign in.");
        pc.call("login", &json!({ "username": name, "password": PASS })).unwrap();
        pc
    }).collect();
    (main, pcs)
}
fn row(app: &mut App, cmd: &str, args: Value) -> Value {
    app.call(cmd, &args).unwrap()[0].clone()
}
fn with(mut v: Value, key: &str, to: Value) -> Value {
    v[key] = to;
    v
}
fn refused(r: erp_core::Result<Value>, words: &str) {
    let e = r.expect_err("should be refused").to_string();
    assert!(e.contains(words), "{e}");
}

#[test]
fn every_change_names_the_person_who_made_it() {
    let (mut main, mut pcs) = office(&[("sales", "Sales"), ("buyer", "Purchase")]);
    let party = |code: &str, kind: &str| json!({ "party": { "kind": kind, "code": code, "name": code, "credit_days": 30 } });
    // Taking turns, so that a name left over from the call before would show.
    pcs[0].call("save_party", &party("C-SALES", "C")).unwrap();
    main.call("save_party", &party("C-BOSS", "C")).unwrap();
    pcs[1].call("save_party", &party("S-BUYER", "S")).unwrap();
    pcs[0].call("save_party", &party("C-SALES2", "C")).unwrap();
    let log = main.call("report", &json!({ "id": "edit_log" })).unwrap();
    for (record, who) in [("C-SALES", "sales"), ("C-BOSS", "boss"), ("S-BUYER", "buyer"), ("C-SALES2", "sales")] {
        let r = log["rows"].as_array().unwrap().iter().find(|r| r["record"] == record).unwrap();
        assert_eq!(r["username"], who, "{record}");
    }
    let audit = main.call("audit_log", &json!({ "search": "login" })).unwrap().to_string();
    assert!(audit.contains("PC-OF-sales") && audit.contains("PC-OF-buyer"), "sign-ins name the PC");
}

#[test]
fn a_record_changed_by_someone_else_is_not_overwritten() {
    let (mut main, mut pcs) = office(&[("asha", "Admin")]);
    let other = &mut pcs[0];

    // An item: both open it, one saves, the other is told who and has to look again.
    let item = row(&mut main, "list_items", json!({ "search": "FG-RIV" }));
    let seen = main.seen();
    let theirs = row(other, "list_items", json!({ "search": "FG-RIV" }));
    other.call("save_item", &json!({ "item": with(theirs, "sale_price", json!("3")), "seen": other.seen() })).unwrap();
    refused(main.call("save_item", &json!({ "item": with(item.clone(), "cost_price", json!("9")), "seen": seen })), "asha changed this at");
    refused(main.call("delete_item", &json!({ "id": item["id"], "seen": seen })), "asha changed this at");
    refused(main.call("save_item", &json!({ "item": item })), "changed this at"); // a screen that forgot to say what it had seen
    refused(main.call("save_item", &json!({ "item": item, "seen": 1_000_000 })), "The data was replaced"); // seen before an older backup was put back
    let now = row(&mut main, "list_items", json!({ "search": "FG-RIV" }));
    assert_eq!((&now["sale_price"], &now["cost_price"]), (&json!("3"), &item["cost_price"]), "only the first change was saved");
    main.call("save_item", &json!({ "item": with(now, "cost_price", json!("9")), "seen": main.seen() })).unwrap();

    // Deleted, and its id used again by a different record.
    let new = |code: &str| json!({ "party": { "kind": "C", "code": code, "name": code, "credit_days": 30 } });
    let find = |app: &mut App, code: &str| row(app, "list_parties", json!({ "kind": "C", "search": code }));
    main.call("save_party", &new("OLD-1")).unwrap();
    let mine = find(&mut main, "OLD-1");
    let seen = main.seen();
    find(other, "OLD-1");
    other.call("delete_party", &json!({ "id": mine["id"], "seen": other.seen() })).unwrap();
    refused(main.call("save_party", &json!({ "party": mine, "seen": seen })), "asha deleted this at");
    other.call("save_party", &new("NEW-2")).unwrap();
    assert_eq!(find(other, "NEW-2")["id"], mine["id"], "the id is used again, which makes this dangerous");
    refused(main.call("save_party", &json!({ "party": with(mine, "phone", json!("1")), "seen": seen })), "asha changed this at");
    assert_eq!(find(&mut main, "NEW-2")["name"], "NEW-2");

    // Company details, users, a register, and a bill of material, which counts as one document.
    let settings = main.call("settings", &json!({})).unwrap()["values"].clone();
    let seen = main.seen();
    other.call("settings", &json!({})).unwrap();
    other.call("save_settings", &json!({ "settings": with(settings.clone(), "phone", json!("123")), "seen": other.seen() })).unwrap();
    refused(main.call("save_settings", &json!({ "settings": settings, "seen": seen })), "asha changed this at");
    let bom = |app: &mut App, parent: &Value, part: &Value, seen: i64| app.call("save_bom_line", &json!({ "parent_id": parent, "component_id": part, "qty_per": "2", "seen": seen }));
    let (fg, a) = (row(&mut main, "list_items", json!({ "search": "FG-RIV" }))["id"].clone(), row(&mut main, "list_items", json!({ "search": "RM-AL" }))["id"].clone());
    main.call("bom", &json!({ "id": fg })).unwrap();
    let seen = main.seen();
    other.call("bom", &json!({ "id": fg })).unwrap();
    bom(other, &fg, &a, other.seen()).unwrap();
    refused(bom(&mut main, &fg, &a, seen), "asha changed this at"); // both add the same component

    // A new account never renames one that is already there, whether it came with the program or from a colleague.
    let account = |app: &mut App, code: i64, name: &str| app.call("save_account", &json!({ "new": true, "code": code, "name": name, "kind": "Expense" }));
    refused(account(&mut main, 1010, "Stationery"), "Code 1010 is already used for");
    account(other, 6100, "Canteen").unwrap();
    refused(account(&mut main, 6100, "Stationery"), "Code 6100 is already used for \"Canteen\"");
}

#[test]
fn work_is_based_on_the_order_as_it_was_shown() {
    let (mut main, mut pcs) = office(&[("store", "Stores"), ("clerk", "Accounts"), ("clerk2", "Accounts"), ("sales", "Sales")]);
    let id = |v: Value| v["id"].clone();
    let (cus, sup) = (id(row(&mut main, "list_parties", json!({ "kind": "C" }))), id(row(&mut main, "list_parties", json!({ "kind": "S" }))));
    let (rivet, metal) = (id(row(&mut main, "list_items", json!({ "search": "FG-RIV" }))), id(row(&mut main, "list_items", json!({ "search": "RM-AL" }))));
    main.call("opening_stock", &json!({ "id": rivet, "qty": "1000", "rate": "1", "lot": "A" })).unwrap();
    main.call("opening_stock", &json!({ "id": metal, "qty": "1000", "rate": "1", "lot": "B" })).unwrap();
    let order = |id: Value, item: &Value, qty: &str| json!({ "id": id, "kind": "SO", "party_id": cus, "lines": [{ "item_id": item, "qty": qty, "rate": "10" }] });

    // Stores opens "Dispatch" for rivets. Meanwhile sales replaces the line with metal, which gets the same line id.
    main.call("save_order", &json!({ "order": order(json!(0), &rivet, "100") })).unwrap();
    let so = id(row(&mut main, "list_orders", json!({ "kind": "SO" })));
    let line = row(&mut pcs[0], "order_lines", json!({ "id": so }));
    let ship = |pc: &mut App, line: &Value, qty: &str, seen: i64| pc.call("fulfil_order", &json!({ "shipment": { "id": so, "lines": [{ "line_id": line["id"], "qty": qty }] }, "seen": seen }));
    let seen = pcs[0].seen();
    row(&mut pcs[3], "list_orders", json!({ "kind": "SO" }));
    let sales_seen = pcs[3].seen();
    pcs[3].call("save_order", &json!({ "order": order(so.clone(), &metal, "500"), "seen": sales_seen })).unwrap();
    let after = row(&mut pcs[3], "order_lines", json!({ "id": so }));
    assert_eq!(after["id"], line["id"], "the line id is used again, which makes this dangerous");
    refused(ship(&mut pcs[0], &line, "100", seen), "sales changed this at");
    let line = row(&mut pcs[0], "order_lines", json!({ "id": so }));
    let seen = pcs[0].seen();
    ship(&mut pcs[0], &line, "200", seen).unwrap();
    refused(ship(&mut pcs[0], &line, "200", seen), "changed this at"); // the same delivery entered twice

    // Two clerks open the same dispatch to invoice it, then the same receipt from the customer.
    let bill = |pc: &mut App, seen: i64| pc.call("create_invoice", &json!({ "kind": "SI", "order_id": so, "lines": [{ "order_line_id": line["id"], "qty": "50" }], "seen": seen }));
    row(&mut pcs[1], "order_lines", json!({ "id": so }));
    row(&mut pcs[2], "order_lines", json!({ "id": so }));
    let (first, second) = (pcs[1].seen(), pcs[2].seen());
    bill(&mut pcs[1], first).unwrap();
    refused(bill(&mut pcs[2], second), "clerk changed this at");
    let pay = |pc: &mut App, party: &Value, seen: i64| pc.call("save_payment", &json!({ "kind": "C", "party_id": party, "account_id": 1010, "amount": "100", "allocations": [], "seen": seen }));
    pcs[1].call("open_invoices", &json!({ "id": cus })).unwrap();
    pcs[2].call("open_invoices", &json!({ "id": cus })).unwrap();
    let (first, second) = (pcs[1].seen(), pcs[2].seen());
    pay(&mut pcs[1], &cus, first).unwrap();
    refused(pay(&mut pcs[2], &cus, second), "clerk changed this at");

    // Different orders do not disturb each other, however old the view is.
    let buy = |n: &str| json!({ "order": { "id": 0, "kind": "PO", "party_id": sup, "lines": [{ "item_id": metal, "qty": n, "rate": "10" }] } });
    main.call("save_order", &buy("5")).unwrap();
    let one = row(&mut main, "list_orders", json!({ "kind": "PO" }));
    let l = row(&mut main, "order_lines", json!({ "id": one["id"] }));
    let seen = main.seen();
    main.call("save_order", &buy("7")).unwrap();
    main.call("fulfil_order", &json!({ "shipment": { "id": one["id"], "lines": [{ "line_id": l["id"], "qty": "5" }] }, "seen": seen })).unwrap();
    assert_eq!(main.call("check_books", &json!({})).unwrap(), json!([]));
}

#[test]
fn stores_and_production_do_not_block_each_other() {
    let (mut main, mut pcs) = office(&[("store", "Stores"), ("store2", "Stores"), ("shop", "Production")]);
    let metal = row(&mut main, "list_items", json!({ "search": "RM-AL" }))["id"].clone();
    let rivet = row(&mut main, "list_items", json!({ "search": "FG-RIV" }))["id"].clone();
    main.call("opening_stock", &json!({ "id": metal, "qty": "1000", "rate": "1", "lot": "H1" })).unwrap();
    main.call("bom", &json!({ "id": rivet })).unwrap();
    main.call("save_bom_line", &json!({ "parent_id": rivet, "component_id": metal, "qty_per": "0.5", "seen": main.seen() })).unwrap();
    main.call("create_wo", &json!({ "wo": { "item_id": rivet, "qty": "100" } })).unwrap();
    let wo = row(&mut main, "list_wos", json!({}))["id"].clone();
    // The bill of material that comes with the sample data may have more parts. This test needs only the metal.
    let mats = |pc: &mut App| pc.call("wo_materials", &json!({ "id": wo })).unwrap().as_array().unwrap().iter().find(|m| m["item_id"] == metal).unwrap()["id"].clone();
    let issue = |pc: &mut App, mat: &Value, qty: &str, seen: i64| pc.call("issue_materials", &json!({ "id": wo, "lines": [{ "material_id": mat, "qty": qty }], "seen": seen }));
    let (mat, first) = (mats(&mut pcs[0]), pcs[0].seen());
    issue(&mut pcs[0], &mat, "20", first).unwrap();

    // Both storekeepers have the list open. The second must not issue the same material again.
    let (_, one, _, two) = (mats(&mut pcs[0]), pcs[0].seen(), mats(&mut pcs[1]), pcs[1].seen());
    pcs[2].call("list_wos", &json!({})).unwrap();
    let shop = pcs[2].seen();
    issue(&mut pcs[0], &mat, "10", one).unwrap();
    refused(issue(&mut pcs[1], &mat, "10", two), "store changed this at");
    // Production had its list open all that time and may still report. Twice from the same view is refused.
    let report = |pc: &mut App, seen: i64| pc.call("report_production", &json!({ "id": wo, "good": "5", "scrap": "0", "seen": seen }));
    report(&mut pcs[2], shop).unwrap();
    refused(report(&mut pcs[2], shop), "shop changed this at");
    refused(main.call("close_wo", &json!({ "id": wo, "seen": shop })), "changed this at");
}

#[test]
fn attendance_marked_by_someone_else_is_kept() {
    let (mut main, mut pcs) = office(&[("hr", "HR")]);
    main.call("save_register", &json!({ "table": "employees", "id": 0, "row": { "code": "E1", "name": "Worker", "monthly_pay": "30000", "active": "Yes" } })).unwrap();
    let id = row(&mut main, "register_rows", json!({ "table": "employees" }))["id"].clone();
    let mark = |pc: &mut App, was: &str, to: &str| pc.call("mark_attendance", &json!({ "id": id, "day": "2026-11-03", "was": was, "status": to }));
    mark(&mut pcs[0], "", "A").unwrap();
    refused(mark(&mut main, "", "P"), "Someone else has just marked this day"); // "everyone still blank is present"
    mark(&mut main, "A", "H").unwrap();
    // Payroll is posted from what was on the screen, so a mark made since then stops it.
    main.call("payroll", &json!({ "month": "2026-11" })).unwrap();
    let seen = main.seen();
    mark(&mut pcs[0], "H", "A").unwrap();
    refused(main.call("post_payroll", &json!({ "month": "2026-11", "seen": seen })), "hr changed this at");
}

#[test]
fn a_change_of_rights_counts_at_once_everywhere() {
    let (mut main, mut pcs) = office(&[("ravi", "Sales")]);
    let mut second = main.on_pc("LAPTOP");
    second.call("login", &json!({ "username": "ravi", "password": PASS })).unwrap();
    let user = main.call("list_users", &json!({})).unwrap()["rows"].as_array().unwrap().iter().find(|u| u["username"] == "ravi").unwrap()["id"].clone();
    let save = |main: &mut App, role: &str, active: bool| {
        main.call("list_users", &json!({})).unwrap();
        main.call("save_user", &json!({ "id": user, "username": "ravi", "full_name": "Ravi", "role": role, "active": active, "password": "", "seen": main.seen() })).unwrap();
    };
    let customer = |n: &str| json!({ "party": { "kind": "C", "code": n, "name": n, "credit_days": 1 } });
    let ravi = &mut pcs[0];
    ravi.call("save_party", &customer("A1")).unwrap();
    save(&mut main, "Viewer", true);
    refused(ravi.call("save_party", &customer("A2")), "Your role (Viewer) is not allowed");
    assert_eq!(ravi.call("me", &json!({})).unwrap()["user"]["role"], "Viewer");
    // A new password ends the sign-in on the other PC, not on the one where it was changed.
    ravi.call("change_password", &json!({ "old": PASS, "new": "unit-test-pass-2" })).unwrap();
    ravi.call("list_items", &json!({})).unwrap();
    refused(second.call("list_items", &json!({})), "Please sign in.");
    assert_eq!(second.call("me", &json!({})).unwrap()["user"], Value::Null);
    save(&mut main, "Viewer", false);
    refused(ravi.call("list_items", &json!({})), "Please sign in.");
    // Even an administrator cannot set up or share the main PC from elsewhere.
    let mut far = main.on_pc("LAPTOP");
    refused(far.call("setup", &json!({ "username": "x", "password": PASS })), "on the main PC itself");
    far.call("login", &json!({ "username": "boss", "password": PASS })).unwrap();
    refused(far.call("share", &json!({ "on": false })), "on the main PC itself");
    refused(far.call("share_status", &json!({})), "on the main PC itself");
}

#[test]
fn a_failed_sign_in_cannot_fill_the_log() {
    let (mut main, _) = office(&[]);
    let mut stranger = main.on_pc("PC-X");
    refused(stranger.call("login", &json!({ "username": "Ω".repeat(1_000_000), "password": "x" })), "Wrong user name or password.");
    refused(stranger.call("login", &json!({ "username": "nobody", "password": "x" })), "Wrong user name or password.");
    let log = main.call("audit_log", &json!({ "search": "login failed" })).unwrap();
    assert_eq!((log.as_array().unwrap().len(), &log[0]["username"], &log[0]["detail"]), (2, &json!("nobody"), &json!("PC-X")));
    assert!(log.to_string().len() < 1000, "{} bytes", log.to_string().len());
}
