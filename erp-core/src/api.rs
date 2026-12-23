//! One entry point for any user interface: a command name plus JSON arguments.
//!
//! The window on this PC and the windows on other PCs all call this, so they
//! cannot drift apart. Sign-in, permissions, the audit trail and the check that
//! nobody overwrites someone else's work are enforced here and not in the
//! screens, so no screen can bypass them.

use std::sync::{Arc, Mutex};

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

use crate::auth::{User, ROLES};
use crate::{registers, reports, rule, today, Db, Error, InvoiceKind, PartyKind, Result, SETTINGS};

/// One window and whoever is signed in there. All windows share one database.
pub struct App {
    db: Arc<Mutex<Db>>,
    user: Option<User>,
    /// Why the last daily backup failed; blank when all is well.
    notice: String,
    /// The day of the last daily backup, or of the last try.
    backed_up: String,
    /// The other PC this window is on; blank on the PC that has the data.
    pc: String,
    seen: i64,
}

fn arg<T: DeserializeOwned>(args: &Value, key: &str) -> Result<T> {
    serde_json::from_value(args.get(key).cloned().unwrap_or(Value::Null)).map_err(|e| Error::Rule(format!("Invalid value for {key}: {e}")))
}

fn json(v: impl Serialize) -> Result<Value> {
    serde_json::to_value(v).map_err(|e| Error::Rule(e.to_string()))
}

/// (area, changes data?) of a command. Unknown commands are refused.
fn access(cmd: &str, a: &Value) -> Option<(&'static str, bool)> {
    let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("");
    let order_area = |k: &str| if k == "PO" { "purchase" } else { "sales" };
    Some(match cmd {
        "dashboard" | "settings" | "search" | "registers" | "options" | "report_list" | "list_items" | "list_parties" | "list_orders" | "order_lines"
        | "order_doc" | "list_shipments" | "shipment_lines" | "certificate" | "lot_balances" | "ledger" | "stock_position" | "plan" | "bom" | "bom_parents"
        | "routing" | "list_wos" | "wo_materials" | "wo_moves" | "wo_operations" | "quality_plan" | "list_inspections" | "inspection_results" | "trace" => ("", false),
        "report" => (reports::area(s("id")), false),
        "register_rows" => (registers::find(s("table")).ok()?.area, false),
        "save_register" | "delete_register" => (registers::find(s("table")).ok()?.area, true),

        "save_item" | "delete_item" | "save_party" | "delete_party" => ("masters", true),
        "save_order" => (order_area(a.get("order")?.get("kind")?.as_str()?), true),
        "cancel_order" | "close_order" => (order_area(s("kind")), true),
        "quote_to_order" => ("sales", true),
        "fulfil_order" | "adjust_stock" | "opening_stock" | "issue_materials" | "return_material" => ("stores", true),
        "save_bom_line" | "delete_bom_line" | "save_routing_line" | "delete_routing_line" | "create_wo" | "log_job" | "report_production" | "close_wo" | "cancel_wo" => ("production", true),
        "save_plan_line" | "delete_plan_line" | "complete_inspection" | "hold_lot" => ("quality", true),

        "list_invoices" | "invoice" | "open_invoices" | "list_accounts" | "list_vouchers" | "voucher_lines" | "list_payments" => ("accounts", false),
        "create_invoice" | "create_note" | "cancel_invoice" | "save_account" | "save_journal" | "save_payment" | "allocate_payment" => ("accounts", true),
        "attendance" | "payroll" => ("hr", false),
        "mark_attendance" | "post_payroll" | "pay_salaries" => ("hr", true),
        "list_users" | "audit_log" | "db_path" | "check_books" => ("admin", false),
        "save_user" | "save_settings" | "backup" | "share" => ("admin", true),
        "share_status" => ("admin", false),
        _ => return None,
    })
}

/// Does this command change data, so that doing it twice would matter?
pub fn changes(cmd: &str, a: &Value) -> bool {
    cmd == "change_password" || access(cmd, a).is_some_and(|(_, write)| write)
}

/// The licence and the notices. They need no data and no sign-in, because setting up means accepting the licence.
pub fn legal() -> Value {
    json!({ "version": crate::VERSION, "licence": include_str!("../../LICENSE.txt"), "notices": include_str!("../../THIRD-PARTY-NOTICES.txt") })
}

/// The records that a command replaces, or that the user decided from: (table, column, value).
/// If someone else has changed one since it was shown, the command is refused. A blank column means the whole table.
/// Commands that only add something of their own, such as logging work, are not listed.
fn based_on(cmd: &str, a: &Value) -> Vec<(&'static str, &'static str, i64)> {
    let of = |v: &Value| v.as_i64().unwrap_or(0);
    let id = of(&a["id"]);
    let order = |id| vec![("orders", "id", id), ("order_lines", "order_id", id)];
    let found = match cmd {
        "save_item" => vec![("items", "id", of(&a["item"]["id"]))],
        "delete_item" => vec![("items", "id", id)],
        "save_party" => vec![("parties", "id", of(&a["party"]["id"]))],
        "delete_party" => vec![("parties", "id", id)],
        "save_register" | "delete_register" => a["table"].as_str().and_then(|t| registers::find(t).ok()).map(|r| (r.table, "id", id)).into_iter().collect(),
        "save_order" => order(of(&a["order"]["id"])),
        "cancel_order" | "close_order" | "quote_to_order" => order(id),
        "fulfil_order" => order(of(&a["shipment"]["id"])),
        "create_invoice" => order(of(&a["order_id"])),
        "create_note" | "cancel_invoice" => vec![("invoices", "id", id), ("invoices", "against_id", id)],
        "save_payment" => vec![("payments", "party_id", of(&a["party_id"]))],
        "allocate_payment" => vec![("allocations", "payment_id", id)],
        "save_account" if a["new"] != true => vec![("accounts", "id", of(&a["code"]))],
        "save_bom_line" => vec![("boms", "parent_id", of(&a["parent_id"]))],
        "delete_bom_line" => vec![("boms", "id", id)],
        "save_routing_line" => vec![("routings", "item_id", of(&a["item_id"]))],
        "delete_routing_line" => vec![("routings", "id", id)],
        "save_plan_line" => vec![("quality_plans", "item_id", of(&a["item_id"]))],
        "delete_plan_line" => vec![("quality_plans", "id", id)],
        // Stores and production work on the same order at the same time, each on their own part of it.
        "issue_materials" | "return_material" => vec![("wo_materials", "wo_id", id)],
        "report_production" => vec![("work_orders", "id", id)],
        "close_wo" | "cancel_wo" => vec![("work_orders", "id", id), ("wo_materials", "wo_id", id)],
        "complete_inspection" => vec![("inspections", "id", id)],
        "post_payroll" => return vec![("employees", "", 0), ("attendance", "", 0)],
        "save_user" => vec![("users", "id", id)],
        "save_settings" => return vec![("settings", "", 0)],
        _ => vec![],
    };
    found.into_iter().filter(|r| r.2 != 0).collect() // 0 is a new record
}

impl App {
    pub fn new(db: Db) -> Self {
        App { db: Arc::new(Mutex::new(db)), user: None, notice: String::new(), backed_up: String::new(), pc: String::new(), seen: 0 }
    }

    /// A window on another PC, for the same data. Nobody is signed in there yet.
    pub fn on_pc(&self, pc: &str) -> Self {
        App { db: Arc::clone(&self.db), user: None, notice: String::new(), backed_up: String::new(), pc: pc.to_string(), seen: 0 }
    }

    /// Who is signed in; blank if nobody is.
    pub fn username(&self) -> &str {
        self.user.as_ref().map_or("", |u| &u.username)
    }

    /// The number of the last change in the edit log that the answer to the last call includes.
    /// A later call that changes what was shown sends it back as `seen`.
    pub fn seen(&self) -> i64 {
        self.seen
    }

    fn me(&self, db: &Db) -> Result<Value> {
        let areas: Vec<&str> = ["sales", "purchase", "stores", "production", "quality", "accounts", "hr", "admin", "masters"].to_vec();
        let user = self.user.as_ref().map(|u| {
            json!({ "username": u.username, "full_name": u.full_name, "role": u.role,
                    "read": areas.iter().filter(|a| u.can(a, false)).collect::<Vec<_>>(), "write": areas.iter().filter(|a| u.can(a, true)).collect::<Vec<_>>() })
        });
        Ok(json!({ "setup": !db.has_users()?, "user": user, "company": db.setting("company_name")?, "notice": self.notice }))
    }

    /// A failed backup must not stop anyone working, but it must be seen.
    fn back_up_daily(&mut self, db: &Db) -> Result<()> {
        self.backed_up = today(&db.conn)?;
        self.notice = db.daily_backup().err().map(|e| e.to_string()).unwrap_or_default();
        if !self.notice.is_empty() {
            db.audit("system", "daily backup failed", &self.notice)?;
        }
        Ok(())
    }

    /// Run one command. The windows take turns, so each call sees the finished work of all calls before it.
    pub fn call(&mut self, cmd: &str, a: &Value) -> Result<Value> {
        let shared = Arc::clone(&self.db);
        // A poisoned lock only means an earlier call panicked; its transaction was
        // rolled back when dropped, so the connection is still good to use.
        let mut db = shared.lock().unwrap_or_else(|e| e.into_inner());
        self.seen = db.last_change()?;
        self.answer(&mut db, cmd, a)
    }

    fn answer(&mut self, db: &mut Db, cmd: &str, a: &Value) -> Result<Value> {
        let text = |k: &str| -> Result<String> { Ok(arg::<Option<String>>(a, k)?.unwrap_or_default()) };
        if !self.pc.is_empty() && ["setup", "share", "share_status"].contains(&cmd) {
            return rule("This can only be done on the main PC itself.");
        }
        // Looked up every time, so that a new role, a new password or a disabled user counts at once on every PC.
        self.user = match &self.user {
            Some(u) => db.still_valid(u)?,
            None => None,
        };
        match cmd {
            "me" => return self.me(db),
            "setup" => {
                if db.has_users()? {
                    return rule("Setup is already done.");
                }
                db.act_as(&text("username")?);
                db.save_settings(&arg(a, "settings")?)?;
                db.save_user(0, &text("username")?, &text("full_name")?, "Admin", true, &text("password")?)?;
                if arg::<Option<bool>>(a, "sample")?.unwrap_or(false) {
                    db.seed_demo()?;
                }
                self.user = Some(db.login(&text("username")?, &text("password")?)?);
                self.back_up_daily(db)?;
                return self.me(db);
            }
            "login" => {
                self.user = None;
                match db.login(&text("username")?, &text("password")?) {
                    Ok(u) => {
                        db.audit(&u.username, "login", &self.pc)?;
                        self.user = Some(u);
                        self.back_up_daily(db)?;
                    }
                    Err(e) => {
                        // Cut short, so that nobody can fill the log without a password.
                        let name: String = text("username")?.chars().take(40).collect();
                        db.audit(&name, "login failed", &self.pc)?;
                        return Err(e);
                    }
                }
                return self.me(db);
            }
            "logout" => {
                self.user = None;
                return self.me(db);
            }
            _ => {}
        }
        let Some(user) = self.user.clone() else {
            return rule("Please sign in.");
        };
        db.act_as(&user.username); // the last call may have come from another PC
        if self.backed_up != today(&db.conn)? {
            self.back_up_daily(db)?; // Mini ERP may stay open for weeks without a new sign-in
        }
        if cmd == "pulse" {
            return json(&self.notice);
        }
        if cmd == "change_password" {
            // Signs this person out on every other PC, but not here.
            self.user = Some(db.change_password(&user, &text("old")?, &text("new")?)?);
            db.audit(&user.username, cmd, "")?;
            return Ok(Value::Null);
        }
        let Some((area, write)) = access(cmd, a) else {
            return rule(format!("Unknown command: {cmd}"));
        };
        if !user.can(area, write) {
            return rule(format!("Your role ({}) is not allowed to do this.", user.role));
        }
        db.unchanged(&based_on(cmd, a), a["seen"].as_i64().unwrap_or(0))?;
        let out = run(db, &user, cmd, a)?;
        if cmd == "save_settings" {
            self.back_up_daily(db)?; // tries a newly chosen backup folder at once
        }
        if write {
            let mut shown = a.clone();
            if let Some(o) = shown.as_object_mut() {
                o.remove("password");
                o.remove("seen");
            }
            let result = if out.is_null() { String::new() } else { format!(" => {out}") };
            let detail: String = format!("{shown}{result}").chars().take(600).collect();
            db.audit(&user.username, cmd, &detail)?;
        }
        Ok(out)
    }
}

fn run(db: &mut Db, user: &User, cmd: &str, a: &Value) -> Result<Value> {
    let text = |k: &str| -> Result<String> { Ok(arg::<Option<String>>(a, k)?.unwrap_or_default()) };
    let id = || arg::<i64>(a, "id");
    match cmd {
        // ---------- system ----------
        // Here they only pass the checks above. The answer itself comes from `erp-net`.
        "share" | "share_status" => Ok(Value::Null),
        "dashboard" => json(db.dashboard(user.can("accounts", false))?),
        "db_path" => json(db.path()),
        "settings" => Ok(json!({ "values": db.settings()?, "fields": SETTINGS })),
        "save_settings" => json(db.save_settings(&arg(a, "settings")?)?),
        "backup" => json(db.backup()?),
        "check_books" => json(db.check_books()?),
        "search" => {
            let mut hits = db.search(&text("q")?)?;
            hits.retain(|h| user.can("accounts", false) || !["Sales Invoices", "Purchase Bills"].contains(&h["screen"].as_str().unwrap_or("")));
            json(hits)
        }
        "list_users" => Ok(json!({ "rows": db.list_users()?, "roles": ROLES.iter().map(|r| r.0).collect::<Vec<_>>() })),
        "save_user" => json(db.save_user(id()?, &text("username")?, &text("full_name")?, &text("role")?, arg(a, "active")?, &text("password")?)?),
        "audit_log" => json(db.audit_log(&text("search")?)?),
        "report_list" => {
            let mut list = db.report_list();
            if let Some(l) = list.as_array_mut() {
                l.retain(|r| user.can(r["area"].as_str().unwrap_or(""), false));
            }
            Ok(list)
        }
        "report" => json(db.report(&text("id")?, &text("from")?, &text("to")?, arg(a, "ref_id")?)?),

        // ---------- registers ----------
        "registers" => Ok(registers::describe()),
        "register_rows" => json(db.register_rows(&text("table")?, &text("search")?)?),
        "save_register" => json(db.save_register(&text("table")?, id()?, &arg(a, "row")?)?),
        "delete_register" => json(db.delete_register(&text("table")?, id()?)?),
        "options" => json(db.options(&text("table")?)?),

        // ---------- masters ----------
        "list_items" => json(db.list_items(&text("search")?)?),
        "save_item" => json(db.save_item(&arg(a, "item")?)?),
        "delete_item" => json(db.delete_item(id()?)?),
        "list_parties" => json(db.list_parties(arg(a, "kind")?, &text("search")?)?),
        "save_party" => json(db.save_party(&arg(a, "party")?)?),
        "delete_party" => json(db.delete_party(id()?)?),

        // ---------- orders and shipments ----------
        "list_orders" => json(db.list_orders(arg(a, "kind")?, &text("search")?)?),
        "order_lines" => json(db.order_lines(id()?)?),
        "order_doc" => json(db.order_doc(id()?)?),
        "save_order" => json(db.save_order(&arg(a, "order")?)?),
        "cancel_order" | "close_order" => {
            // The caller names the kind for the permission check; make sure it is true.
            if db.order_doc(id()?)?["kind"] != a["kind"] {
                return rule("Order not found.");
            }
            let done = if cmd == "cancel_order" { db.cancel_order(id()?) } else { db.close_order(id()?) };
            json(done?)
        }
        "quote_to_order" => json(db.quote_to_order(id()?, &text("party_ref")?)?),
        "fulfil_order" => json(db.fulfil_order(&arg(a, "shipment")?)?),
        "list_shipments" => json(db.list_shipments(&text("kind")?, &text("search")?)?),
        "shipment_lines" => json(db.shipment_lines(id()?)?),
        "certificate" => json(db.certificate(id()?)?),

        // ---------- stock ----------
        "stock_position" => json(db.stock_position(&text("search")?)?),
        "plan" => json(db.plan()?),
        "lot_balances" => json(db.lot_balances(id()?, arg::<Option<bool>>(a, "all")?.unwrap_or(false))?),
        "ledger" => json(db.ledger(arg(a, "id")?)?),
        "opening_stock" => json(db.opening_stock(id()?, arg(a, "qty")?, arg(a, "rate")?, &text("lot")?)?),
        "adjust_stock" => {
            let lot: Option<String> = arg(a, "lot")?;
            json(db.adjust_stock(id()?, arg(a, "qty")?, &text("reason")?, lot.as_deref())?)
        }
        "trace" => json(db.trace(id()?, &text("lot")?, arg(a, "direction")?)?),

        // ---------- production ----------
        "bom" => json(db.bom(id()?)?),
        "bom_parents" => json(db.bom_parents()?),
        "save_bom_line" => json(db.save_bom_line(arg(a, "parent_id")?, arg(a, "component_id")?, arg(a, "qty_per")?)?),
        "delete_bom_line" => json(db.delete_bom_line(id()?)?),
        "routing" => json(db.routing(id()?)?),
        "save_routing_line" => json(db.save_routing_line(id()?, arg(a, "item_id")?, arg(a, "seq")?, &text("operation")?, arg(a, "work_center_id")?, arg(a, "setup_min")?, arg(a, "run_min")?)?),
        "delete_routing_line" => json(db.delete_routing_line(id()?)?),
        "list_wos" => json(db.list_wos(&text("search")?)?),
        "wo_materials" => json(db.wo_materials(id()?)?),
        "wo_operations" => json(db.wo_operations(id()?)?),
        "wo_moves" => json(db.wo_moves(&text("wo_no")?)?),
        "create_wo" => json(db.create_wo(&arg(a, "wo")?)?),
        "issue_materials" => {
            let lines: Vec<crate::IssueLine> = arg(a, "lines")?;
            json(db.issue_materials(id()?, &lines, arg::<Option<bool>>(a, "allow_extra")?.unwrap_or(false), &text("remarks")?)?)
        }
        "return_material" => json(db.return_material(id()?, arg(a, "material_id")?, arg(a, "qty")?, &text("lot")?)?),
        "log_job" => {
            let who = text("operator")?;
            json(db.log_job(arg(a, "op_id")?, arg(a, "good")?, arg(a, "scrap")?, arg(a, "minutes")?, if who.trim().is_empty() { &user.username } else { &who }, &text("remarks")?)?)
        }
        "report_production" => json(db.report_production(id()?, arg(a, "good")?, arg(a, "scrap")?, &text("remarks")?)?),
        "close_wo" => json(db.close_wo(id()?)?),
        "cancel_wo" => json(db.cancel_wo(id()?)?),

        // ---------- quality ----------
        "quality_plan" => json(db.quality_plan(id()?)?),
        "save_plan_line" => json(db.save_plan_line(id()?, arg(a, "item_id")?, &text("name")?, &text("spec")?, arg(a, "lower")?, arg(a, "upper")?, &text("method")?)?),
        "delete_plan_line" => json(db.delete_plan_line(id()?)?),
        "list_inspections" => json(db.list_inspections(&text("search")?)?),
        "inspection_results" => json(db.inspection_results(id()?)?),
        "complete_inspection" => {
            let results: Vec<crate::ResultLine> = arg(a, "results")?;
            let who = if user.full_name.is_empty() { &user.username } else { &user.full_name };
            json(db.complete_inspection(id()?, arg(a, "accepted")?, arg(a, "rejected")?, &results, who, &text("remarks")?)?)
        }
        "hold_lot" => json(db.hold_lot(id()?, &text("lot")?, &text("reason")?)?),

        // ---------- accounts ----------
        "list_invoices" => json(db.list_invoices(&text("side")?, &text("search")?)?),
        "invoice" => json(db.invoice(id()?)?),
        "open_invoices" => json(db.open_invoices(id()?)?),
        "create_invoice" => {
            let lines: Vec<crate::BillLine> = arg(a, "lines")?;
            json(db.create_invoice(arg::<InvoiceKind>(a, "kind")?, arg(a, "order_id")?, &text("date")?, &text("party_ref")?, &text("remarks")?, &lines)?)
        }
        "create_note" => {
            let lines: Vec<crate::ReturnLine> = arg(a, "lines")?;
            json(db.create_note(id()?, &text("date")?, &text("reason")?, arg(a, "move_stock")?, &lines)?)
        }
        "cancel_invoice" => json(db.cancel_invoice(id()?)?),
        "list_accounts" => json(db.list_accounts()?),
        "save_account" => json(db.save_account(arg(a, "code")?, &text("name")?, &text("kind")?, a["new"] == true)?),
        "list_vouchers" => json(db.list_vouchers(&text("search")?, &text("kind")?)?),
        "voucher_lines" => json(db.voucher_lines(id()?)?),
        "save_journal" => {
            let lines: Vec<crate::JournalLine> = arg(a, "lines")?;
            json(db.save_journal(&text("date")?, &text("narration")?, &lines)?)
        }
        "list_payments" => json(db.list_payments(&text("search")?)?),
        "save_payment" => {
            let allocations: Vec<crate::Allocation> = arg(a, "allocations")?;
            json(db.save_payment(arg::<PartyKind>(a, "kind")?, arg(a, "party_id")?, &text("date")?, arg(a, "account_id")?, arg(a, "amount")?, &text("ref")?, &text("remarks")?, &allocations)?)
        }
        "allocate_payment" => {
            let allocations: Vec<crate::Allocation> = arg(a, "allocations")?;
            json(db.allocate_payment(id()?, &allocations)?)
        }

        // ---------- people ----------
        "attendance" => json(db.attendance(&text("month")?)?),
        "mark_attendance" => json(db.mark_attendance(id()?, &text("day")?, &text("status")?, &text("was")?)?),
        "payroll" => json(db.payroll(&text("month")?)?),
        "post_payroll" => json(db.post_payroll(&text("month")?)?),
        "pay_salaries" => json(db.pay_salaries(&text("month")?, arg(a, "account_id")?, &text("date")?)?),
        _ => rule(format!("Unknown command: {cmd}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_that_stays_open_makes_a_backup_every_day() {
        let dir = std::env::temp_dir().join(format!("mini-erp-days-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = App::new(Db::open(dir.join("erp.db")).unwrap());
        let call = |app: &mut App, cmd: &str, a: Value| app.call(cmd, &a).unwrap();
        call(&mut app, "setup", json!({ "username": "boss", "password": "unit-test-pass-1", "settings": { "company_name": "Test Co", "state_code": "36" } }));
        let copy = dir.join(format!("backups/daily-{}.db", app.backed_up));
        assert!(copy.exists());
        // While it is the same day, a copy that somebody removed is not made again and again.
        std::fs::remove_file(&copy).unwrap();
        assert_eq!(call(&mut app, "pulse", json!({})), "");
        assert!(!copy.exists());
        // The next day, without a new sign-in.
        app.backed_up = "2020-01-01".into();
        assert_eq!(call(&mut app, "pulse", json!({})), "");
        assert!(copy.exists());
        // It fails: work goes on, and the window is told.
        std::fs::remove_file(&copy).unwrap();
        std::fs::remove_dir_all(dir.join("backups")).unwrap();
        std::fs::write(dir.join("backups"), "a file is in the way").unwrap();
        app.backed_up = "2020-01-01".into();
        assert!(call(&mut app, "list_items", json!({})).is_array());
        assert_ne!(call(&mut app, "pulse", json!({})), "");
        drop(app);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
