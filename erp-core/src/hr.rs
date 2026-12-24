//! Attendance and payroll. Employees themselves are a register (registers.rs).

use rusqlite::params;
use rust_decimal::Decimal;
use serde_json::{json, Value};

use crate::accounts::{ac, post};
use crate::{doc_date, from_db, money, optional, rows, rule, to_db, today, Db, Result};

impl Db {
    fn month_days(&self, month: &str) -> Result<i64> {
        let first = doc_date(&self.conn, &format!("{month}-01"))?;
        Ok(self.conn.query_row("SELECT CAST(strftime('%d', date(?1,'+1 month','-1 day')) AS INTEGER)", [first], |r| r.get(0))?)
    }

    /// Everyone active, with the marks made so far: {"days": 31, "rows": [{…, "marks": {"01": "P"}}]}.
    pub fn attendance(&self, month: &str) -> Result<Value> {
        let days = self.month_days(month)?;
        let mut people = rows(&self.conn, "SELECT id, code, name FROM employees WHERE active='Yes' ORDER BY code", &[])?;
        for p in &mut people {
            let id = p["id"].as_i64().unwrap_or(0);
            let mut st = self.conn.prepare("SELECT substr(day,9), status FROM attendance WHERE employee_id=?1 AND substr(day,1,7)=?2")?;
            let marks: serde_json::Map<String, Value> = st
                .query_map(params![id, month], |r| Ok((r.get::<_, String>(0)?, json!(r.get::<_, String>(1)?))))?
                .collect::<rusqlite::Result<_>>()?;
            p["marks"] = Value::Object(marks);
        }
        Ok(json!({ "days": days, "rows": people }))
    }

    /// Mark one day: P present, A absent, H half day, L paid leave, blank clears. `was` is the mark the user saw.
    pub fn mark_attendance(&mut self, employee_id: i64, day: &str, status: &str, was: &str) -> Result<()> {
        if day.trim().is_empty() {
            return rule("Choose the day.");
        }
        let day = doc_date(&self.conn, day)?;
        let paid: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM payslips WHERE employee_id=?1 AND month=substr(?2,1,7))", params![employee_id, day], |r| r.get(0))?;
        if paid {
            return rule("Payroll for this month is already posted.");
        }
        let now: Option<String> = optional(self.conn.query_row("SELECT status FROM attendance WHERE employee_id=?1 AND day=?2", params![employee_id, day], |r| r.get(0)))?;
        if now.unwrap_or_default() != was {
            return rule("Someone else has just marked this day. The marks are shown again as they are now.");
        }
        if status.is_empty() {
            self.conn.execute("DELETE FROM attendance WHERE employee_id=?1 AND day=?2", params![employee_id, day])?;
        } else if ["P", "A", "H", "L"].contains(&status) {
            self.conn.execute(
                "INSERT INTO attendance (employee_id,day,status) VALUES (?1,?2,?3) ON CONFLICT(employee_id,day) DO UPDATE SET status=excluded.status",
                params![employee_id, day, status],
            )?;
        } else {
            return rule("Use P, A, H or L.");
        }
        Ok(())
    }

    /// Pay for a month: posted payslips, or a preview for everyone not posted yet.
    /// Only days marked absent (or half) and days before joining are deducted.
    pub fn payroll(&self, month: &str) -> Result<Vec<Value>> {
        let days = self.month_days(month)?;
        let mut out = rows(
            &self.conn,
            "SELECT s.id, e.code, e.name, e.designation, s.days, s.paid_days AS \"paid_days#\", s.gross AS \"gross#\", s.deductions AS \"deductions#\", s.net AS \"net#\",
                    CASE s.paid WHEN 1 THEN 'Paid' ELSE 'Posted' END AS status
             FROM payslips s JOIN employees e ON e.id=s.employee_id WHERE s.month=?1 ORDER BY e.code",
            &[&month],
        )?;
        // The joining date is blank or YYYY-MM-DD, so it can be compared as text.
        let mut st = self.conn.prepare(
            "SELECT e.id, e.code, e.name, e.designation, e.monthly_pay, e.deductions,
                    COALESCE((SELECT SUM(CASE status WHEN 'A' THEN 2 WHEN 'H' THEN 1 ELSE 0 END) FROM attendance WHERE employee_id=e.id AND substr(day,1,7)=?1 AND day>=e.join_date),0)
                    + CASE WHEN substr(e.join_date,1,7)=?1 THEN 2*(substr(e.join_date,9)-1) ELSE 0 END
             FROM employees e WHERE e.active='Yes' AND substr(e.join_date,1,7)<=?1 AND NOT EXISTS(SELECT 1 FROM payslips WHERE employee_id=e.id AND month=?1) ORDER BY e.code",
        )?;
        type Row = (i64, String, String, String, i64, i64, i64);
        let people: Vec<Row> = st
            .query_map([month], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, code, name, designation, pay, ded, half_days_off) in people {
            let paid_days = Decimal::from(days) - Decimal::from(half_days_off) / Decimal::TWO;
            let gross = money(from_db(pay) * paid_days / Decimal::from(days));
            let ded = from_db(ded).min(gross);
            out.push(json!({ "employee_id": id, "code": code, "name": name, "designation": designation, "days": days, "paid_days": paid_days.normalize(),
                             "gross": gross, "deductions": ded, "net": gross - ded, "status": "Not posted" }));
        }
        Ok(out)
    }

    pub fn post_payroll(&mut self, month: &str) -> Result<usize> {
        let days = self.month_days(month)?;
        let lines: Vec<Value> = self.payroll(month)?.into_iter().filter(|l| l["status"] == "Not posted").collect();
        let num = |l: &Value, k: &str| l[k].as_str().and_then(|s| s.parse::<Decimal>().ok()).unwrap_or_default();
        if lines.iter().all(|l| num(l, "gross").is_zero()) {
            return rule("There is no pay to post for this month.");
        }
        // A month still running is booked today, so that salaries paid early never
        // come before the cost they settle.
        let now = today(&self.conn)?;
        if *month > now[..7] {
            return rule("This month has not started yet.");
        }
        let day = format!("{month}-{days:02}").min(now);
        let tx = self.conn.transaction()?;
        let (mut gross, mut ded) = (Decimal::ZERO, Decimal::ZERO);
        for l in &lines {
            let (g, d) = (num(l, "gross"), num(l, "deductions"));
            gross += g;
            ded += d;
            tx.execute(
                "INSERT INTO payslips (employee_id,month,days,paid_days,gross,deductions,net) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![l["employee_id"].as_i64(), month, days, to_db(num(l, "paid_days"))?, to_db(g)?, to_db(d)?, to_db(g - d)?],
            )?;
        }
        post(&tx, &day, "Payroll", month, &format!("Salaries for {month}"),
             &[(ac::SALARIES, None, gross), (ac::DEDUCTIONS_DUE, None, -ded), (ac::SALARY_DUE, None, ded - gross)])?;
        tx.commit()?;
        Ok(lines.len())
    }

    /// Pay all posted, unpaid salaries of a month from a cash or bank account.
    pub fn pay_salaries(&mut self, month: &str, account_id: i64, date: &str) -> Result<Decimal> {
        if !(1000..1100).contains(&account_id) {
            return rule("Choose a cash or bank account.");
        }
        let date = doc_date(&self.conn, date)?;
        let posted: Option<String> = self.conn.query_row("SELECT MIN(doc_date) FROM vouchers WHERE kind='Payroll' AND ref_no=?1", [month], |r| r.get(0))?;
        if posted.is_some_and(|p| date < p) {
            return rule("The payment date is before the payroll was posted.");
        }
        let tx = self.conn.transaction()?;
        let due: i64 = tx.query_row("SELECT COALESCE(SUM(net),0) FROM payslips WHERE month=?1 AND paid=0", [month], |r| r.get(0))?;
        let due = from_db(due);
        if due.is_zero() {
            return rule("No unpaid salaries for this month. Post the payroll first.");
        }
        post(&tx, &date, "Payroll", month, &format!("Salaries paid for {month}"), &[(ac::SALARY_DUE, None, due), (account_id, None, -due)])?;
        tx.execute("UPDATE payslips SET paid=1 WHERE month=?1", [month])?;
        tx.commit()?;
        Ok(due)
    }
}
