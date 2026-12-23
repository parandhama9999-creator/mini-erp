//! One entry point for any user interface: a command name plus JSON arguments.
//!
//! The Tauri window and the local dev server both call this, so they cannot
//! drift apart. Sign-in, permissions and the audit trail are enforced here and
//! not in the screens, so no screen can bypass them.

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

use crate::auth::{User, ROLES};
use crate::{registers, reports, rule, Db, Error, InvoiceKind, PartyKind, Result, SETTINGS};

/// A database plus whoever is signed in.
pub struct App {
    pub db: Db,
    user: Option<User>,
    /// Shown after sign-in; blank when all is well.
    notice: String,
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
        "save_user" | "save_settings" | "backup" => ("admin", true),
        _ => return None,
    })
}

impl App {
    pub fn new(db: Db) -> Self {
        App { db, user: None, notice: String::new() }
    }

    fn me(&self) -> Result<Value> {
        let areas: Vec<&str> = ["sales", "purchase", "stores", "production", "quality", "accounts", "hr", "admin", "masters"].to_vec();
        let user = self.user.as_ref().map(|u| {
            json!({ "username": u.username, "full_name": u.full_name, "role": u.role,
                    "read": areas.iter().filter(|a| u.can(a, false)).collect::<Vec<_>>(), "write": areas.iter().filter(|a| u.can(a, true)).collect::<Vec<_>>() })
        });
        Ok(json!({ "setup": !self.db.has_users()?, "user": user, "company": self.db.setting("company_name")?, "notice": self.notice }))
    }

    /// A failed backup must not stop anyone working, but it must be seen.
    fn back_up_daily(&mut self) {
        self.notice = self.db.daily_backup().err().map(|e| e.to_string()).unwrap_or_default();
        if !self.notice.is_empty() {
            let _ = self.db.audit("system", "daily backup failed", &self.notice);
        }
    }

    pub fn call(&mut self, cmd: &str, a: &Value) -> Result<Value> {
        let text = |k: &str| -> Result<String> { Ok(arg::<Option<String>>(a, k)?.unwrap_or_default()) };
        match cmd {
            "me" => return self.me(),
            // Readable before sign-in, because setting up means accepting the licence.
            "legal" => {
                return Ok(json!({ "version": env!("CARGO_PKG_VERSION"), "licence": include_str!("../../LICENSE.txt"),
                                  "notices": include_str!("../../THIRD-PARTY-NOTICES.txt") }))
            }
            "setup" => {
                if self.db.has_users()? {
                    return rule("Setup is already done.");
                }
                self.db.act_as(&text("username")?);
                self.db.save_settings(&arg(a, "settings")?)?;
                self.db.save_user(0, &text("username")?, &text("full_name")?, "Admin", true, &text("password")?)?;
                if arg::<Option<bool>>(a, "sample")?.unwrap_or(false) {
                    self.db.seed_demo()?;
                }
                self.user = Some(self.db.login(&text("username")?, &text("password")?)?);
                self.back_up_daily();
                return self.me();
            }
            "login" => {
                self.user = None;
                match self.db.login(&text("username")?, &text("password")?) {
                    Ok(u) => {
                        self.db.act_as(&u.username);
                        self.db.audit(&u.username, "login", "")?;
                        self.user = Some(u);
                        self.back_up_daily();
                    }
                    Err(e) => {
                        self.db.audit(&text("username")?, "login failed", "")?;
                        return Err(e);
                    }
                }
                return self.me();
            }
            "logout" => {
                self.user = None;
                return self.me();
            }
            _ => {}
        }
        let Some(user) = self.user.clone() else {
            return rule("Please sign in.");
        };
        if cmd == "change_password" {
            self.db.change_password(&user, &text("old")?, &text("new")?)?;
            self.db.audit(&user.username, cmd, "")?;
            return Ok(Value::Null);
        }
        let Some((area, write)) = access(cmd, a) else {
            return rule(format!("Unknown command: {cmd}"));
        };
        if !user.can(area, write) {
            return rule(format!("Your role ({}) is not allowed to do this.", user.role));
        }
        let out = run(&mut self.db, &user, cmd, a)?;
        if cmd == "save_settings" {
            self.back_up_daily(); // tries a newly chosen backup folder at once
        }
        if cmd == "save_user" && arg::<i64>(a, "id")? == user.id {
            // They changed their own name, role or right to sign in, which counts at once.
            self.user = self.db.active_user(user.id)?;
            self.db.act_as(self.user.as_ref().map_or(&user.username, |u| &u.username));
        }
        if write {
            let mut shown = a.clone();
            if let Some(o) = shown.as_object_mut() {
                o.remove("password");
            }
            let result = if out.is_null() { String::new() } else { format!(" => {out}") };
            let detail: String = format!("{shown}{result}").chars().take(600).collect();
            self.db.audit(&user.username, cmd, &detail)?;
        }
        Ok(out)
    }
}

fn run(db: &mut Db, user: &User, cmd: &str, a: &Value) -> Result<Value> {
    let text = |k: &str| -> Result<String> { Ok(arg::<Option<String>>(a, k)?.unwrap_or_default()) };
    let id = || arg::<i64>(a, "id");
    match cmd {
        // ---------- system ----------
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
            json(if cmd == "cancel_order" { db.cancel_order(id()?)? } else { db.close_order(id()?)? })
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
        "save_account" => json(db.save_account(arg::<Option<bool>>(a, "new")?.unwrap_or(false), arg(a, "code")?, &text("name")?, &text("kind")?)?),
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
        "mark_attendance" => json(db.mark_attendance(id()?, &text("day")?, &text("status")?)?),
        "payroll" => json(db.payroll(&text("month")?)?),
        "post_payroll" => json(db.post_payroll(&text("month")?)?),
        "pay_salaries" => json(db.pay_salaries(&text("month")?, arg(a, "account_id")?, &text("date")?)?),
        _ => rule(format!("Unknown command: {cmd}")),
    }
}
