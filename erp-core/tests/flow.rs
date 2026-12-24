//! Orders, stock, production and traceability.

mod common;
use common::*;
use erp_core::*;

#[test]
fn receipt_limits_and_status() {
    let (mut db, ids) = setup();
    let (id, l) = order(&mut db, OrderKind::Purchase, ids.sup, ids.rm, "100", "10");
    assert_eq!(ship(&mut db, id, vec![line(l, "60")], "").unwrap().0, OrderStatus::Partial);
    assert!(msg(ship(&mut db, id, vec![line(l, "41")], "")).contains("exceeds pending 40"));
    // The same line twice must not slip past the limit either.
    assert!(ship(&mut db, id, vec![line(l, "30"), line(l, "30")], "").is_err());
    assert_eq!(on_hand(&db, ids.rm), d("60"), "failed receipts must leave nothing behind");
    assert_eq!(db.list_shipments("GRN", "").unwrap().len(), 1);
    assert!(db.cancel_order(id).is_err());
    assert_eq!(ship(&mut db, id, vec![line(l, "40")], "").unwrap().0, OrderStatus::Closed);
    let lots: Vec<_> = db.lot_balances(ids.rm, false).unwrap().into_iter().map(|b| b.lot_no).collect();
    assert!(lots.len() == 2 && lots.iter().all(|l| l.starts_with("GRN-")), "{lots:?}");
    books_ok(&db);
}

#[test]
fn dispatch_is_fifo_and_never_negative() {
    let (mut db, ids) = setup();
    db.opening_stock(ids.riv, d("100"), d("1"), "A").unwrap();
    db.opening_stock(ids.riv, d("100"), d("1"), "B").unwrap();
    let (id, l) = order(&mut db, OrderKind::Sales, ids.cus, ids.riv, "500", "2");
    assert!(msg(ship(&mut db, id, vec![line(l, "201")], "")).contains("only 200 in stock"));
    ship(&mut db, id, vec![line(l, "150")], "").unwrap();
    let left = db.lot_balances(ids.riv, false).unwrap();
    assert_eq!((left.len(), left[0].lot_no.as_str(), left[0].qty), (1, "B", d("50")));
    let pick = FulfilLine { line_id: l, qty: d("1"), lot: Some("A".into()) };
    assert!(msg(ship(&mut db, id, vec![pick], "")).contains("lot A has only 0"));
    books_ok(&db);
}

#[test]
fn two_lines_of_one_item_share_stock() {
    let (mut db, ids) = setup();
    db.opening_stock(ids.riv, d("100"), d("1"), "A").unwrap();
    db.save_order(&new_order(OrderKind::Sales, ids.cus, vec![nl(ids.riv, "80", "1"), nl(ids.riv, "80", "1")])).unwrap();
    let id = db.list_orders(OrderKind::Sales, "").unwrap()[0].id;
    let todo: Vec<_> = db.order_lines(id).unwrap().iter().map(|l| line(l.id, "80")).collect();
    assert!(ship(&mut db, id, todo, "").is_err());
    assert_eq!(on_hand(&db, ids.riv), d("100"));
}

#[test]
fn quotation_becomes_order_and_orders_can_be_edited() {
    let (mut db, ids) = setup();
    let mut l = nl(ids.riv, "100", "10");
    l.disc_pct = d("10");
    db.save_order(&new_order(OrderKind::Quotation, ids.cus, vec![l])).unwrap();
    let q = db.list_orders(OrderKind::Quotation, "").unwrap()[0].clone();
    assert_eq!((q.amount, q.total), (d("900"), d("1062")));
    assert!(ship(&mut db, q.id, vec![], "").is_err());
    db.quote_to_order(q.id, "CUST-PO-9").unwrap();
    assert!(db.quote_to_order(q.id, "").is_err(), "only once");
    let so = db.list_orders(OrderKind::Sales, "CUST-PO-9").unwrap()[0].clone();
    assert_eq!(so.amount, d("900"));
    let mut edit = new_order(OrderKind::Sales, ids.cus, vec![nl(ids.riv, "50", "10")]);
    edit.id = so.id;
    db.save_order(&edit).unwrap();
    assert_eq!(db.list_orders(OrderKind::Sales, "").unwrap()[0].amount, d("500"));
    db.opening_stock(ids.riv, d("10"), d("1"), "A").unwrap();
    let l = db.order_lines(so.id).unwrap()[0].id;
    ship(&mut db, so.id, vec![line(l, "10")], "").unwrap();
    assert!(msg(db.save_order(&edit)).contains("no longer be edited"));
    db.close_order(so.id).unwrap();
}

#[test]
fn quantities_are_exact() {
    let (mut db, ids) = setup();
    for _ in 0..10 {
        db.adjust_stock(ids.rm, d("0.1"), "drops", Some("X")).unwrap();
    }
    assert_eq!(on_hand(&db, ids.rm), d("1"));
    let w = wo(&mut db, ids.riv, "50000", "");
    assert_eq!(db.wo_materials(w).unwrap()[0].required_qty, d("30"));
    books_ok(&db);
}

#[test]
fn bom_cannot_be_circular() {
    let (mut db, ids) = setup();
    assert!(db.save_bom_line(ids.riv, ids.riv, d("1")).is_err());
    assert!(msg(db.save_bom_line(ids.rm, ids.riv, d("1"))).contains("circular"));
    db.save_bom_line(ids.slv, ids.riv, d("1")).unwrap();
    assert!(db.save_bom_line(ids.riv, ids.slv, d("1")).is_err());
}

#[test]
fn work_order_with_scrap_can_finish_and_absorbs_cost() {
    let (mut db, ids) = setup();
    receive(&mut db, &ids, ids.rm, "100", "400", "HEAT-1");
    let w = wo(&mut db, ids.riv, "10000", "");
    let mat = db.wo_materials(w).unwrap()[0].id;
    let issue = |q: &str| [IssueLine { material_id: mat, qty: d(q), lot: None }];
    assert!(msg(db.report_production(w, d("1"), d("0"), "")).contains("Not enough"));
    assert!(db.issue_materials(w, &issue("7"), false, "").is_err());
    db.issue_materials(w, &issue("6"), false, "").unwrap();
    assert!(db.cancel_wo(w).is_err());
    assert_eq!(db.report_production(w, d("9500"), d("500"), "").unwrap(), WoStatus::InProgress);
    books_ok(&db);
    assert!(msg(db.report_production(w, d("500"), d("0"), "")).contains("Not enough"));
    db.issue_materials(w, &issue("0.5"), true, "replace scrap").unwrap();
    // 0.5 issued, 500 pieces need 0.3; the unused 0.2 can go back, but no more.
    assert!(db.return_material(w, mat, d("0.6"), "HEAT-1").is_err());
    db.return_material(w, mat, d("0.2"), "HEAT-1").unwrap();
    books_ok(&db);
    assert_eq!(db.report_production(w, d("500"), d("0"), "").unwrap(), WoStatus::Completed);
    assert_eq!((on_hand(&db, ids.riv), on_hand(&db, ids.rm)), (d("10000"), d("93.7")));
    // 6.3 kg at 400 ends up entirely in the good rivets; nothing stays in process.
    assert_eq!((balance(&db, 1210), balance(&db, 1200)), (d("0"), d("40000")));
    let pos = db.stock_position("FG-RIV").unwrap();
    assert_eq!(pos[0]["value"], "2520");
    assert!(db.report_production(w, d("1"), d("0"), "").is_err());
    books_ok(&db);
}

#[test]
fn output_costs_what_it_used() {
    let (mut db, ids) = setup();
    receive(&mut db, &ids, ids.rm, "100", "400", "HEAT-1");
    let value = |db: &Db| db.stock_position("FG-RIV").unwrap()[0]["value"].clone();
    let issue = |material_id, q: &str| [IssueLine { material_id, qty: d(q), lot: None }];

    // Half the material issued and all of it used: nothing is lost by closing here.
    let w = wo(&mut db, ids.riv, "10000", "");
    let mat = db.wo_materials(w).unwrap()[0].id;
    db.issue_materials(w, &issue(mat, "3"), false, "").unwrap();
    db.report_production(w, d("5000"), d("0"), "").unwrap();
    assert_eq!(value(&db), "1200");
    db.close_wo(w).unwrap();
    assert_eq!((balance(&db, 1210), balance(&db, 5110)), (d("0"), d("0")));

    // Too much issued: the surplus goes back at its own cost, not into the first pieces.
    let w = wo(&mut db, ids.riv, "10000", "");
    let mat = db.wo_materials(w).unwrap()[0].id;
    db.issue_materials(w, &issue(mat, "10"), true, "").unwrap();
    db.report_production(w, d("5000"), d("0"), "").unwrap();
    assert_eq!(value(&db), "2400");
    db.return_material(w, mat, d("4"), "HEAT-1").unwrap();
    assert_eq!(balance(&db, 1210), d("1200"));
    db.report_production(w, d("5000"), d("0"), "").unwrap();
    assert_eq!((value(&db), balance(&db, 1210), balance(&db, 1200)), ("3600".into(), d("0"), d("40000")));
    books_ok(&db);
}

#[test]
fn job_cards_follow_the_routing() {
    let (mut db, ids) = setup();
    db.opening_stock(ids.ti, d("10"), d("6000"), "T1").unwrap();
    let w = wo(&mut db, ids.pin, "100", "PIN-A");
    let ops: Vec<i64> = db.wo_operations(w).unwrap().iter().map(|o| o["id"].as_i64().unwrap()).collect();
    assert_eq!(ops.len(), 3);
    let log = |db: &mut Db, op: usize, good: &str, scrap: &str| db.log_job(ops[op], d(good), d(scrap), d("30"), "Ravi", "");
    assert!(msg(log(&mut db, 0, "50", "0")).contains("Not enough"), "no material issued yet");
    issue_all(&mut db, w);
    log(&mut db, 0, "95", "5").unwrap();
    assert!(msg(log(&mut db, 1, "96", "0")).contains("passed only 95"));
    log(&mut db, 1, "95", "0").unwrap();
    assert!(msg(db.report_production(w, d("90"), d("0"), "")).contains("last operation"));
    log(&mut db, 2, "94", "1").unwrap();
    assert_eq!(db.report_production(w, d("94"), d("0"), "").unwrap(), WoStatus::InProgress);
    // All 100 blanks were cut, so there is no unused material to return.
    let m = db.wo_materials(w).unwrap()[0].id;
    assert!(db.return_material(w, m, d("0.001"), "T1").is_err());
    db.close_wo(w).unwrap();
    assert_eq!(balance(&db, 1210), d("0"), "leftover cost becomes a loss");
    assert_eq!(db.list_wos("").unwrap()[0].total_scrap, d("6"), "scrap from job cards counts");
    let cost = &db.report("wo_cost", "", "", None).unwrap()["rows"][0];
    // Material 0.2 kg x 6000; half an hour each at 900 + 1200 + 700 per hour.
    assert_eq!((cost["material"].as_str(), cost["labour"].as_str(), cost["scrap"].as_str()), (Some("1200"), Some("1400"), Some("6")));
    books_ok(&db);
}

#[test]
fn trace_both_ways_through_two_levels() {
    let (mut db, ids) = setup();
    receive(&mut db, &ids, ids.rm, "2", "400", "HEAT-1");
    receive(&mut db, &ids, ids.rm, "50", "400", "HEAT-2");
    // wire -> rivet -> sleeve assembly that contains the rivet
    db.save_bom_line(ids.slv, ids.riv, d("1")).unwrap();
    for (item, qty, lot) in [(ids.riv, "5000", "RIV-LOT"), (ids.slv, "1000", "SLV-LOT")] {
        let w = wo(&mut db, item, qty, lot);
        issue_all(&mut db, w);
        db.report_production(w, d(qty), d("0"), "").unwrap();
    }
    assert!(msg(db.create_wo(&NewWo { item_id: ids.riv, qty: d("1"), out_lot: "RIV-LOT".into(), ..Default::default() })).contains("already used"));
    let (id, l) = order(&mut db, OrderKind::Sales, ids.cus, ids.slv, "400", "5");
    let (_, dc) = ship(&mut db, id, vec![line(l, "400")], "").unwrap();

    let back = db.trace(ids.slv, "SLV-LOT", Direction::Back).unwrap();
    let lots = back.find("lot").join("\n");
    assert!(lots.contains("HEAT-1") && lots.contains("HEAT-2") && lots.contains("RIV-LOT"), "{lots}");
    assert!(back.find("grn").iter().all(|t| t.contains("Sample Metals")));

    // HEAT-1 only went into rivets, yet must still reach the customer.
    let fwd = db.trace(ids.rm, "HEAT-1", Direction::Forward).unwrap();
    let out = fwd.find("dispatch");
    assert!(out.len() == 1 && out[0].contains("400") && out[0].contains("Sample Aero") && out[0].contains(&dc), "{out:?}");

    // The certificate lists the same heats.
    let ship_id = db.list_shipments("DC", "").unwrap()[0]["id"].as_i64().unwrap();
    let heats = db.certificate(ship_id).unwrap()["lots"][0]["heats"].to_string();
    assert!(heats.contains("HEAT-1") && heats.contains("HEAT-2") && !heats.contains("RIV-LOT"), "{heats}");
    books_ok(&db);
}

#[test]
fn planning_explodes_every_level() {
    let (mut db, ids) = setup();
    db.save_bom_line(ids.slv, ids.riv, d("2")).unwrap();
    order(&mut db, OrderKind::Sales, ids.cus, ids.slv, "10000", "5");
    let plan = db.plan().unwrap();
    let get = |id: i64| plan.iter().find(|p| p.id == id).unwrap();
    // 10000 ordered + 2000 reorder level
    assert_eq!((get(ids.slv).suggest, get(ids.slv).action), (d("12000"), "Make"));
    // 2 rivets per sleeve + 5000 reorder level
    assert_eq!(get(ids.riv).suggest, d("29000"));
    // 12000 x 0.0015 + 29000 x 0.0006 + 50 reorder level
    assert_eq!((get(ids.rm).suggest, get(ids.rm).action), (d("85.4"), "Buy"));
    // What is already on order is not suggested again.
    order(&mut db, OrderKind::Purchase, ids.sup, ids.rm, "85.4", "400");
    assert!(db.plan().unwrap().iter().all(|p| p.id != ids.rm));
}

#[test]
fn bad_input_is_an_error_not_a_crash() {
    let (mut db, ids) = setup();
    let huge = d("9999999999999999999999999999");
    assert!(msg(db.adjust_stock(ids.rm, huge, "x", None)).contains("too large"));
    assert!(db.adjust_stock(ids.rm, d("0.0000001"), "x", None).is_err());
    let mut bad = new_order(OrderKind::Purchase, ids.sup, vec![nl(ids.rm, "1", "1")]);
    bad.date = "2026-02-30".into();
    assert!(msg(db.save_order(&bad)).contains("Invalid date"));
    assert!(db.save_order(&new_order(OrderKind::Purchase, ids.cus, vec![nl(ids.rm, "1", "1")])).is_err(), "customer on a PO");
    assert!(db.delete_item(ids.rm).is_err());
    let gone = db.save_item(&Item { code: "OLD-PART".into(), name: "Dropped from the BOM later".into(), ..Default::default() }).unwrap();
    db.save_bom_line(ids.riv, gone, d("1")).unwrap();
    wo(&mut db, ids.riv, "10", "");
    let line = db.bom(ids.riv).unwrap().into_iter().find(|b| b.component_id == gone).unwrap().id;
    db.delete_bom_line(line).unwrap();
    assert!(msg(db.delete_item(gone)).contains("work orders"));
    let dup = Item { code: "RM-AL2117".into(), name: "x".into(), ..Default::default() };
    assert!(msg(db.save_item(&dup)).contains("already exists"));
    let p = Party { code: "Z".into(), name: "Z".into(), gstin: "SHORT".into(), ..Default::default() };
    assert!(msg(db.save_party(&p)).contains("GSTIN"));
}
