//! Dashboard, reports and the integrity check.

use rusqlite::ToSql;
use rust_decimal::Decimal;
use serde_json::{json, Value};

use crate::accounts::ac;
use crate::{doc_date, from_db, one, rows, rule, today, Db, Result};

/// What a report asks for: nothing, a period, or a period plus one account or party.
#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Nothing,
    AsAt,
    Period,
    Account,
    Party,
}

struct Report {
    id: &'static str,
    title: &'static str,
    area: &'static str,
    ask: Ask,
    /// (key, label, type): text, lot, num, money, or sum (money with a total line).
    cols: &'static [(&'static str, &'static str, &'static str)],
    /// ?1 = from date, ?2 = to date, ?3 = account or party id.
    sql: &'static str,
}

/// The other party as printed on the invoice `i`, even if their record `p` changed later.
/// A blank is filled from the record, as it is on the invoice.
macro_rules! issued {
    ($printed:literal, $now:literal) => {
        concat!("COALESCE(NULLIF(json_extract(i.details,'$.party.", $printed, "'),''),p.", $now, ")")
    };
}

const REPORTS: &[Report] = &[
    // ---------- sales ----------
    Report { id: "sales_register", title: "Sales register", area: "sales", ask: Ask::Period,
        cols: &[("doc_date","Date","text"),("doc_no","Number","text"),("party","Customer","text"),("gstin","GSTIN","text"),("taxable","Taxable","sum"),("cgst","CGST","sum"),("sgst","SGST","sum"),("igst","IGST","sum"),("total","Total","sum")],
        sql: concat!("SELECT i.doc_date, i.doc_no, ", issued!("party_name", "name"), " AS party, ", issued!("gstin", "gstin"), " AS gstin, s*i.taxable AS \"taxable#\", s*i.cgst AS \"cgst#\", s*i.sgst AS \"sgst#\", s*i.igst AS \"igst#\", s*i.total AS \"total#\"
              FROM (SELECT *, CASE kind WHEN 'CN' THEN -1 ELSE 1 END AS s FROM invoices) i JOIN parties p ON p.id=i.party_id
              WHERE i.kind IN ('SI','CN') AND i.status='Posted' AND i.doc_date BETWEEN ?1 AND ?2 ORDER BY i.doc_date, i.id") },
    Report { id: "sales_by_customer", title: "Sales by customer", area: "sales", ask: Ask::Period,
        cols: &[("party","Customer","text"),("invoices","Invoices","num"),("taxable","Net sales","sum")],
        sql: "SELECT p.name AS party, SUM(i.kind='SI') AS invoices, SUM(CASE i.kind WHEN 'CN' THEN -i.taxable ELSE i.taxable END) AS \"taxable#\"
              FROM invoices i JOIN parties p ON p.id=i.party_id WHERE i.kind IN ('SI','CN') AND i.status='Posted' AND i.doc_date BETWEEN ?1 AND ?2 GROUP BY p.id ORDER BY 3 DESC" },
    Report { id: "sales_by_item", title: "Sales by item", area: "sales", ask: Ask::Period,
        cols: &[("code","Item","text"),("name","Description","text"),("qty","Net quantity","num"),("uom","Unit","text"),("taxable","Net sales","sum")],
        sql: "SELECT t.code, t.name, SUM(CASE i.kind WHEN 'CN' THEN -l.qty ELSE l.qty END) AS \"qty#\", t.uom, SUM(CASE i.kind WHEN 'CN' THEN -l.taxable ELSE l.taxable END) AS \"taxable#\"
              FROM invoice_lines l JOIN invoices i ON i.id=l.invoice_id JOIN items t ON t.id=l.item_id WHERE i.kind IN ('SI','CN') AND i.status='Posted' AND i.doc_date BETWEEN ?1 AND ?2 GROUP BY t.id ORDER BY 5 DESC" },
    Report { id: "pending_so", title: "Pending sales orders", area: "sales", ask: Ask::Nothing,
        cols: &[("doc_no","Order","text"),("due_date","Due","text"),("party","Customer","text"),("code","Item","text"),("qty","Ordered","num"),("done","Dispatched","num"),("pending","Pending","num"),("value","Pending value","sum")],
        sql: "SELECT o.doc_no, o.due_date, p.name AS party, i.code, l.qty AS \"qty#\", l.done_qty AS \"done#\", l.qty-l.done_qty AS \"pending#\", (l.qty-l.done_qty)/1e6*l.rate*(1-l.disc_pct/1e8) AS \"value#\"
              FROM order_lines l JOIN orders o ON o.id=l.order_id JOIN parties p ON p.id=o.party_id JOIN items i ON i.id=l.item_id WHERE o.kind='SO' AND o.status IN ('Open','Partial') AND l.qty>l.done_qty ORDER BY o.due_date='', o.due_date, o.id" },
    Report { id: "to_invoice", title: "Dispatched, not invoiced", area: "sales", ask: Ask::Nothing,
        cols: &[("doc_no","Order","text"),("party","Customer","text"),("code","Item","text"),("qty","Quantity","num"),("value","Value","sum")],
        sql: "SELECT o.doc_no, p.name AS party, i.code, l.done_qty-l.billed_qty AS \"qty#\", (l.done_qty-l.billed_qty)/1e6*l.rate*(1-l.disc_pct/1e8) AS \"value#\"
              FROM order_lines l JOIN orders o ON o.id=l.order_id JOIN parties p ON p.id=o.party_id JOIN items i ON i.id=l.item_id WHERE o.kind='SO' AND l.done_qty>l.billed_qty ORDER BY o.id" },
    // ---------- purchase ----------
    Report { id: "purchase_register", title: "Purchase register", area: "purchase", ask: Ask::Period,
        cols: &[("doc_date","Date","text"),("doc_no","Number","text"),("party","Supplier","text"),("party_ref","Supplier's number","text"),("gstin","GSTIN","text"),("taxable","Taxable","sum"),("tax","GST","sum"),("total","Total","sum")],
        sql: concat!("SELECT i.doc_date, i.doc_no, ", issued!("party_name", "name"), " AS party, i.party_ref, ", issued!("gstin", "gstin"), " AS gstin, s*i.taxable AS \"taxable#\", s*(i.cgst+i.sgst+i.igst) AS \"tax#\", s*i.total AS \"total#\"
              FROM (SELECT *, CASE kind WHEN 'DN' THEN -1 ELSE 1 END AS s FROM invoices) i JOIN parties p ON p.id=i.party_id
              WHERE i.kind IN ('PI','DN') AND i.status='Posted' AND i.doc_date BETWEEN ?1 AND ?2 ORDER BY i.doc_date, i.id") },
    Report { id: "pending_po", title: "Pending purchase orders", area: "purchase", ask: Ask::Nothing,
        cols: &[("doc_no","Order","text"),("due_date","Due","text"),("party","Supplier","text"),("code","Item","text"),("qty","Ordered","num"),("done","Received","num"),("pending","Pending","num"),("value","Pending value","sum")],
        sql: "SELECT o.doc_no, o.due_date, p.name AS party, i.code, l.qty AS \"qty#\", l.done_qty AS \"done#\", l.qty-l.done_qty AS \"pending#\", (l.qty-l.done_qty)/1e6*l.rate*(1-l.disc_pct/1e8) AS \"value#\"
              FROM order_lines l JOIN orders o ON o.id=l.order_id JOIN parties p ON p.id=o.party_id JOIN items i ON i.id=l.item_id WHERE o.kind='PO' AND o.status IN ('Open','Partial') AND l.qty>l.done_qty ORDER BY o.due_date='', o.due_date, o.id" },
    Report { id: "to_bill", title: "Received, not billed", area: "purchase", ask: Ask::Nothing,
        cols: &[("doc_no","Order","text"),("party","Supplier","text"),("code","Item","text"),("qty","Quantity","num"),("value","Value","sum")],
        sql: "SELECT o.doc_no, p.name AS party, i.code, l.done_qty-l.billed_qty AS \"qty#\", (l.done_qty-l.billed_qty)/1e6*l.rate*(1-l.disc_pct/1e8) AS \"value#\"
              FROM order_lines l JOIN orders o ON o.id=l.order_id JOIN parties p ON p.id=o.party_id JOIN items i ON i.id=l.item_id WHERE o.kind='PO' AND l.done_qty>l.billed_qty ORDER BY o.id" },
    Report { id: "supplier_quality", title: "Supplier quality", area: "purchase", ask: Ask::Period,
        cols: &[("party","Supplier","text"),("lots","Lots inspected","num"),("bad","Lots with rejections","num"),("pct","Lots accepted %","num")],
        sql: "SELECT p.name AS party, COUNT(*) AS lots, SUM(q.rejected_qty>0) AS bad, ROUND(100.0*SUM(q.rejected_qty=0)/COUNT(*),1) AS pct
              FROM inspections q JOIN shipments s ON s.doc_no=q.ref_no JOIN orders o ON o.id=s.order_id JOIN parties p ON p.id=o.party_id
              WHERE q.stage='Incoming' AND q.status<>'Pending' AND q.done_date BETWEEN ?1 AND ?2 GROUP BY p.id ORDER BY 4" },
    // ---------- stores ----------
    Report { id: "stock_value", title: "Stock valuation", area: "stores", ask: Ask::AsAt,
        cols: &[("code","Item","text"),("name","Description","text"),("category","Category","text"),("qty","Quantity","num"),("uom","Unit","text"),("avg","Average cost","num"),("value","Value","sum")],
        sql: "SELECT i.code, i.name, i.category, SUM(m.qty) AS \"qty#\", i.uom, ROUND(1.0*SUM(m.value)/SUM(m.qty),4) AS avg, SUM(m.value) AS \"value#\"
              FROM stock_moves m JOIN items i ON i.id=m.item_id WHERE m.move_date<=?2 GROUP BY i.id HAVING SUM(m.qty)<>0 ORDER BY i.code" },
    Report { id: "stock_movement", title: "Stock movement summary", area: "stores", ask: Ask::Period,
        cols: &[("code","Item","text"),("name","Description","text"),("uom","Unit","text"),("open","Opening","num"),("came","In","num"),("went","Out","num"),("close","Closing","num")],
        sql: "SELECT i.code, i.name, i.uom, SUM(CASE WHEN m.move_date<?1 THEN m.qty ELSE 0 END) AS \"open#\", SUM(CASE WHEN m.move_date>=?1 AND m.qty>0 THEN m.qty ELSE 0 END) AS \"came#\",
                     SUM(CASE WHEN m.move_date>=?1 AND m.qty<0 THEN -m.qty ELSE 0 END) AS \"went#\", SUM(m.qty) AS \"close#\"
              FROM stock_moves m JOIN items i ON i.id=m.item_id WHERE m.move_date<=?2 GROUP BY i.id ORDER BY i.code" },
    Report { id: "lots", title: "Lots in stock with age", area: "stores", ask: Ask::Nothing,
        cols: &[("code","Item","text"),("lot","Lot","lot"),("qty","Quantity","num"),("uom","Unit","text"),("since","Since","text"),("age","Age (days)","num"),("state","State","text")],
        sql: "SELECT i.code, m.lot_no AS lot, SUM(m.qty) AS \"qty#\", i.uom, MIN(m.move_date) AS since, CAST(julianday(date(now_local()))-julianday(MIN(m.move_date)) AS INTEGER) AS age,
                     CASE WHEN EXISTS(SELECT 1 FROM inspections q WHERE q.item_id=m.item_id AND q.lot_no=m.lot_no AND q.status='Pending') THEN 'On hold' ELSE 'Released' END AS state
              FROM stock_moves m JOIN items i ON i.id=m.item_id GROUP BY m.item_id, m.lot_no HAVING SUM(m.qty)>0 ORDER BY age DESC, i.code" },
    // ---------- production and quality ----------
    Report { id: "wo_cost", title: "Work order cost", area: "production", ask: Ask::Period,
        cols: &[("wo_no","Work order","text"),("code","Item","text"),("status","Status","text"),("good","Good","num"),("scrap","Scrap","num"),("material","Material","sum"),("labour","Operations","sum"),("cost","Total","sum"),("each","Cost per good piece","num")],
        sql: "SELECT wo_no, code, status, good AS \"good#\", scrap AS \"scrap#\", material AS \"material#\", labour AS \"labour#\", material+labour AS \"cost#\", CASE WHEN good>0 THEN ROUND(1.0*(material+labour)/good,4) END AS each FROM (
                SELECT w.id, w.wo_no, i.code, w.status, w.produced_qty AS good, w.scrap_qty + COALESCE((SELECT SUM(scrap_qty) FROM wo_operations WHERE wo_id=w.id),0) AS scrap,
                       COALESCE((SELECT -SUM(value) FROM stock_moves WHERE ref_type='ISSUE' AND ref_no=w.wo_no),0) AS material,
                       COALESCE((SELECT SUM(j.minutes/60e6*c.hour_rate) FROM job_logs j JOIN wo_operations o ON o.id=j.op_id JOIN work_centers c ON c.id=o.work_center_id WHERE o.wo_id=w.id),0) AS labour
                FROM work_orders w JOIN items i ON i.id=w.item_id WHERE w.wo_date BETWEEN ?1 AND ?2 AND w.status<>'Cancelled') ORDER BY id" },
    Report { id: "load", title: "Work centre load", area: "production", ask: Ask::Nothing,
        cols: &[("code","Work centre","text"),("name","Name","text"),("jobs","Open operations","num"),("hours","Hours to do","num"),("days","Days to do","num")],
        sql: "SELECT code, name, jobs, ROUND(mins/60,1) AS hours, CASE WHEN hpd>0 THEN ROUND(mins/60/hpd,1) END AS days FROM (
                SELECT c.code, c.name, c.hours_per_day/1e6 AS hpd, COUNT(w.id) AS jobs,
                       COALESCE(SUM(CASE WHEN w.id IS NULL THEN 0 ELSE CASE WHEN o.good_qty+o.scrap_qty=0 THEN o.setup_min/1e6 ELSE 0 END + MAX(w.qty-o.good_qty,0)/1e6*o.run_min/1e6 END),0) AS mins
                FROM work_centers c LEFT JOIN wo_operations o ON o.work_center_id=c.id LEFT JOIN work_orders w ON w.id=o.wo_id AND w.status IN ('Open','In progress') AND o.good_qty<w.qty
                GROUP BY c.id) ORDER BY mins DESC" },
    Report { id: "job_log", title: "Job card log", area: "production", ask: Ask::Period,
        cols: &[("log_date","Date","text"),("wo_no","Work order","text"),("operation","Operation","text"),("center","Work centre","text"),("operator","Operator","text"),("good","Good","num"),("scrap","Scrap","num"),("minutes","Minutes","num"),("remarks","Remarks","text")],
        sql: "SELECT j.log_date, w.wo_no, o.seq || ' ' || o.operation AS operation, c.code AS center, j.operator, j.good AS \"good#\", j.scrap AS \"scrap#\", j.minutes AS \"minutes#\", j.remarks
              FROM job_logs j JOIN wo_operations o ON o.id=j.op_id JOIN work_orders w ON w.id=o.wo_id JOIN work_centers c ON c.id=o.work_center_id WHERE j.log_date BETWEEN ?1 AND ?2 ORDER BY j.id" },
    Report { id: "rejections", title: "Rejections", area: "quality", ask: Ask::Period,
        cols: &[("done_date","Date","text"),("doc_no","Inspection","text"),("stage","Stage","text"),("code","Item","text"),("lot_no","Lot","lot"),("qty","Inspected","num"),("bad","Rejected","num"),("value","Loss","sum"),("remarks","Reason","text")],
        sql: "SELECT q.done_date, q.doc_no, q.stage, i.code, q.lot_no, q.qty AS \"qty#\", q.rejected_qty AS \"bad#\", COALESCE((SELECT -SUM(value) FROM stock_moves WHERE ref_type='REJECT' AND ref_no=q.doc_no),0) AS \"value#\", q.remarks
              FROM inspections q JOIN items i ON i.id=q.item_id WHERE q.rejected_qty>0 AND q.done_date BETWEEN ?1 AND ?2 ORDER BY q.id" },
    // ---------- accounts ----------
    Report { id: "receivables", title: "Receivables by age", area: "accounts", ask: Ask::Nothing, cols: AGE_COLS, sql: AGE_SI },
    Report { id: "payables", title: "Payables by age", area: "accounts", ask: Ask::Nothing, cols: AGE_COLS, sql: AGE_PI },
    Report { id: "gst_summary", title: "GST summary", area: "accounts", ask: Ask::Period,
        cols: &[("what","","text"),("taxable","Taxable","money"),("cgst","CGST","money"),("sgst","SGST","money"),("igst","IGST","money"),("tax","Total GST","money")],
        sql: "WITH t AS (SELECT kind, SUM(taxable) tx, SUM(cgst) c, SUM(sgst) s, SUM(igst) i FROM invoices WHERE status='Posted' AND doc_date BETWEEN ?1 AND ?2 GROUP BY kind),
                   k(o,kind,what,sg) AS (VALUES (1,'SI','Output tax on sales',1),(2,'CN','Less: credit notes',-1),(4,'PI','Input tax on purchases',1),(5,'DN','Less: debit notes',-1)),
                   r AS (SELECT o, what, COALESCE(sg*tx,0) tx, COALESCE(sg*c,0) c, COALESCE(sg*s,0) s, COALESCE(sg*i,0) i FROM k LEFT JOIN t USING(kind))
              SELECT what, tx AS \"taxable#\", c AS \"cgst#\", s AS \"sgst#\", i AS \"igst#\", c+s+i AS \"tax#\", bold FROM (
                SELECT o, what, tx, c, s, i, 0 AS bold FROM r
                UNION ALL SELECT 3, 'Net output tax', SUM(tx), SUM(c), SUM(s), SUM(i), 1 FROM r WHERE o<3
                UNION ALL SELECT 6, 'Net input tax credit', SUM(tx), SUM(c), SUM(s), SUM(i), 1 FROM r WHERE o>3
                UNION ALL SELECT 7, 'Output less input', NULL, SUM(CASE WHEN o<3 THEN c ELSE -c END), SUM(CASE WHEN o<3 THEN s ELSE -s END), SUM(CASE WHEN o<3 THEN i ELSE -i END), 1 FROM r) ORDER BY o" },
    Report { id: "gst_rates", title: "GST on sales by rate and place", area: "accounts", ask: Ask::Period,
        cols: &[("type","Type","text"),("pos","Place of supply","text"),("rate","Rate %","num"),("taxable","Taxable","sum"),("cgst","CGST","sum"),("sgst","SGST","sum"),("igst","IGST","sum")],
        sql: concat!("SELECT CASE WHEN ", issued!("gstin", "gstin"), "<>'' THEN 'Registered (B2B)' ELSE 'Unregistered (B2C)' END AS type, i.pos, l.gst_rate AS \"rate#\", SUM(s*l.taxable) AS \"taxable#\", SUM(s*l.cgst) AS \"cgst#\", SUM(s*l.sgst) AS \"sgst#\", SUM(s*l.igst) AS \"igst#\"
              FROM invoice_lines l JOIN (SELECT *, CASE kind WHEN 'CN' THEN -1 ELSE 1 END AS s FROM invoices) i ON i.id=l.invoice_id JOIN parties p ON p.id=i.party_id
              WHERE i.kind IN ('SI','CN') AND i.status='Posted' AND i.doc_date BETWEEN ?1 AND ?2 GROUP BY 1,2,3 ORDER BY 1,2,3") },
    Report { id: "hsn", title: "HSN summary of sales", area: "accounts", ask: Ask::Period,
        cols: &[("hsn","HSN","text"),("uom","Unit","text"),("qty","Quantity","num"),("rate","Rate %","num"),("taxable","Taxable","sum"),("tax","GST","sum")],
        sql: "SELECT COALESCE(NULLIF(l.hsn,''),NULLIF(t.hsn,''),'(not set)') AS hsn, l.uom, SUM(s*l.qty) AS \"qty#\", l.gst_rate AS \"rate#\", SUM(s*l.taxable) AS \"taxable#\", SUM(s*(l.cgst+l.sgst+l.igst)) AS \"tax#\"
              FROM invoice_lines l JOIN (SELECT *, CASE kind WHEN 'CN' THEN -1 ELSE 1 END AS s FROM invoices) i ON i.id=l.invoice_id JOIN items t ON t.id=l.item_id
              WHERE i.kind IN ('SI','CN') AND i.status='Posted' AND i.doc_date BETWEEN ?1 AND ?2 GROUP BY 1,2,l.gst_rate ORDER BY 1" },
    Report { id: "trial_balance", title: "Trial balance", area: "accounts", ask: Ask::AsAt,
        cols: &[("code","Code","text"),("name","Account","text"),("kind","Type","text"),("debit","Debit","sum"),("credit","Credit","sum")],
        sql: "SELECT a.id AS code, a.name, a.kind, MAX(SUM(p.amount),0) AS \"debit#\", MAX(-SUM(p.amount),0) AS \"credit#\" FROM posted p JOIN accounts a ON a.id=p.account_id WHERE p.doc_date<=?2 GROUP BY a.id HAVING SUM(p.amount)<>0 ORDER BY a.id" },
    Report { id: "profit_loss", title: "Profit and loss", area: "accounts", ask: Ask::Period,
        cols: &[("name","","text"),("amount","Amount","money")],
        sql: "WITH t AS (SELECT a.id, a.name, a.kind, SUM(p.amount) AS amt FROM posted p JOIN accounts a ON a.id=p.account_id WHERE p.doc_date BETWEEN ?1 AND ?2 GROUP BY a.id)
              SELECT name, amt AS \"amount#\", bold FROM (
                SELECT 1 AS o, id, name, -amt AS amt, 0 AS bold FROM t WHERE kind='Income'
                UNION ALL SELECT 2, 0, 'Total income', COALESCE((SELECT -SUM(amt) FROM t WHERE kind='Income'),0), 1
                UNION ALL SELECT 3, id, name, amt, 0 FROM t WHERE kind='Expense'
                UNION ALL SELECT 4, 0, 'Total expenses', COALESCE((SELECT SUM(amt) FROM t WHERE kind='Expense'),0), 1
                UNION ALL SELECT 5, 0, 'Net profit', COALESCE((SELECT -SUM(amt) FROM t WHERE kind IN ('Income','Expense')),0), 1) ORDER BY o, id" },
    Report { id: "balance_sheet", title: "Balance sheet", area: "accounts", ask: Ask::AsAt,
        cols: &[("name","","text"),("amount","Amount","money")],
        sql: "WITH t AS (SELECT a.id, a.name, a.kind, SUM(p.amount) AS amt FROM posted p JOIN accounts a ON a.id=p.account_id WHERE p.doc_date<=?2 GROUP BY a.id HAVING SUM(p.amount)<>0)
              SELECT name, amt AS \"amount#\", bold FROM (
                SELECT 1 AS o, id, name, amt, 0 AS bold FROM t WHERE kind='Asset'
                UNION ALL SELECT 2, 0, 'Total assets', COALESCE((SELECT SUM(amt) FROM t WHERE kind='Asset'),0), 1
                UNION ALL SELECT 3, id, name, -amt, 0 FROM t WHERE kind='Liability'
                UNION ALL SELECT 4, id, name, -amt, 0 FROM t WHERE kind='Equity'
                UNION ALL SELECT 5, 0, 'Profit to date', COALESCE((SELECT -SUM(amt) FROM t WHERE kind IN ('Income','Expense')),0), 0
                UNION ALL SELECT 6, 0, 'Total liabilities and equity', COALESCE((SELECT -SUM(amt) FROM t WHERE kind<>'Asset'),0), 1) ORDER BY o, id" },
    Report { id: "account_ledger", title: "Account ledger", area: "accounts", ask: Ask::Account, cols: LEDGER_COLS,
        sql: "WITH t AS (SELECT * FROM posted WHERE account_id=?3 AND doc_date<=?2)
              SELECT doc_date, kind, ref_no, narration, debit AS \"debit#\", credit AS \"credit#\", balance AS \"balance#\", bold FROM (
                SELECT 0 AS id, ?1 AS doc_date, '' AS kind, '' AS ref_no, 'Opening balance' AS narration, NULL AS debit, NULL AS credit, COALESCE((SELECT SUM(amount) FROM t WHERE doc_date<?1),0) AS balance, 1 AS bold
                UNION ALL SELECT * FROM (SELECT id, doc_date, kind, ref_no, narration, MAX(amount,0), MAX(-amount,0), SUM(amount) OVER (ORDER BY doc_date, id), 0 FROM t) WHERE doc_date>=?1) ORDER BY bold DESC, doc_date, id" },
    Report { id: "party_statement", title: "Customer or supplier statement", area: "accounts", ask: Ask::Party, cols: LEDGER_COLS,
        sql: "WITH t AS (SELECT * FROM posted WHERE party_id=?3 AND doc_date<=?2)
              SELECT doc_date, kind, ref_no, narration, debit AS \"debit#\", credit AS \"credit#\", balance AS \"balance#\", bold FROM (
                SELECT 0 AS id, ?1 AS doc_date, '' AS kind, '' AS ref_no, 'Opening balance' AS narration, NULL AS debit, NULL AS credit, COALESCE((SELECT SUM(amount) FROM t WHERE doc_date<?1),0) AS balance, 1 AS bold
                UNION ALL SELECT * FROM (SELECT id, doc_date, kind, ref_no, narration, MAX(amount,0), MAX(-amount,0), SUM(amount) OVER (ORDER BY doc_date, id), 0 FROM t) WHERE doc_date>=?1) ORDER BY bold DESC, doc_date, id" },
    // ---------- people ----------
    Report { id: "payroll", title: "Payroll register", area: "hr", ask: Ask::Period,
        cols: &[("month","Month","text"),("code","Number","text"),("name","Name","text"),("days","Paid days","num"),("gross","Gross","sum"),("deductions","Deductions","sum"),("net","Net pay","sum"),("state","State","text")],
        sql: "SELECT s.month, e.code, e.name, s.paid_days AS \"days#\", s.gross AS \"gross#\", s.deductions AS \"deductions#\", s.net AS \"net#\", CASE s.paid WHEN 1 THEN 'Paid' ELSE 'Not paid' END AS state
              FROM payslips s JOIN employees e ON e.id=s.employee_id WHERE s.month BETWEEN substr(?1,1,7) AND substr(?2,1,7) ORDER BY s.month, e.code" },
    // ---------- admin ----------
    Report { id: "edit_log", title: "Edit log", area: "admin", ask: Ask::Period,
        cols: &[("at","When","text"),("username","User","text"),("action","Action","text"),("tbl","Table","text"),("record","Record","text"),("change","Details","text")],
        sql: "SELECT at, username, action, tbl, row_id, before, after FROM edit_log WHERE at>=?1 AND at<date(?2,'+1 day') ORDER BY id" },
];

type Cols = &'static [(&'static str, &'static str, &'static str)];
const LEDGER_COLS: Cols = &[("doc_date","Date","text"),("kind","Type","text"),("ref_no","Reference","text"),("narration","Details","text"),("debit","Debit","money"),("credit","Credit","money"),("balance","Balance","money")];
const AGE_COLS: Cols = &[("party","Name","text"),("current","Not due","sum"),("d30","1 to 30 days","sum"),("d60","31 to 60 days","sum"),("d90","61 to 90 days","sum"),("older","Over 90 days","sum"),("account","On account","sum"),("total","Total","sum")];

/// "On account" is what belongs to no invoice: advances, and journal entries such as an opening
/// balance. Without it the total would not be what the party really owes.
macro_rules! ageing {
    ($inv:literal, $pay:literal, $journal:literal) => {
        concat!("SELECT name AS party, c AS \"current#\", d30 AS \"d30#\", d60 AS \"d60#\", d90 AS \"d90#\", older AS \"older#\", acc AS \"account#\", c+d30+d60+d90+older+acc AS \"total#\" FROM (
            SELECT p.name, COALESCE(SUM(CASE WHEN late<=0 THEN balance END),0) AS c, COALESCE(SUM(CASE WHEN late BETWEEN 1 AND 30 THEN balance END),0) AS d30,
                   COALESCE(SUM(CASE WHEN late BETWEEN 31 AND 60 THEN balance END),0) AS d60, COALESCE(SUM(CASE WHEN late BETWEEN 61 AND 90 THEN balance END),0) AS d90,
                   COALESCE(SUM(CASE WHEN late>90 THEN balance END),0) AS older,
                   COALESCE((SELECT SUM(", $journal, ") FROM posted WHERE party_id=p.id AND kind='Journal'),0)
                   - COALESCE((SELECT SUM(y.amount - COALESCE((SELECT SUM(amount) FROM allocations WHERE payment_id=y.id),0)) FROM payments y WHERE y.party_id=p.id AND y.kind='", $pay, "'),0) AS acc
            FROM parties p LEFT JOIN (SELECT party_id, balance, julianday(date(now_local()))-julianday(due_date) AS late FROM invoice_balance WHERE kind='", $inv, "' AND balance<>0) i ON i.party_id=p.id
            GROUP BY p.id) WHERE c<>0 OR d30<>0 OR d60<>0 OR d90<>0 OR older<>0 OR acc<>0 ORDER BY 8 DESC")
    };
}
const AGE_SI: &str = ageing!("SI", "RC", "CASE account_id WHEN 1100 THEN amount END");
const AGE_PI: &str = ageing!("PI", "PY", "CASE account_id WHEN 2000 THEN -amount END");

/// Area a report belongs to, for the permission check.
pub(crate) fn area(id: &str) -> &'static str {
    REPORTS.iter().find(|r| r.id == id).map_or("", |r| r.area)
}

impl Db {
    pub fn report_list(&self) -> Value {
        json!(REPORTS.iter().map(|r| json!({ "id": r.id, "title": r.title, "area": r.area,
            "ask": match r.ask { Ask::Nothing => "nothing", Ask::AsAt => "asat", Ask::Period => "period", Ask::Account => "account", Ask::Party => "party" } })).collect::<Vec<_>>())
    }

    pub fn report(&self, id: &str, from: &str, to: &str, ref_id: Option<i64>) -> Result<Value> {
        let Some(r) = REPORTS.iter().find(|r| r.id == id) else {
            return rule("Unknown report.");
        };
        let to = doc_date(&self.conn, to)?;
        // Blank "from" = start of the financial year (April) containing "to".
        let from = if from.trim().is_empty() && r.id == "edit_log" {
            format!("{}-01", &to[..7]) // a year of edits is too long to open by default
        } else if from.trim().is_empty() {
            let (y, m) = (to[..4].parse::<i32>().unwrap_or(2000), &to[5..7]);
            format!("{}-04-01", if m < "04" { y - 1 } else { y })
        } else {
            doc_date(&self.conn, from)?
        };
        if from > to {
            return rule("The start date is after the end date.");
        }
        if matches!(r.ask, Ask::Account | Ask::Party) && ref_id.is_none() {
            return rule("Choose what the report is for.");
        }
        let args: [&dyn ToSql; 3] = [&from, &to, &ref_id];
        let mut data = rows(&self.conn, r.sql, &args)?;
        if r.id == "edit_log" {
            data.iter_mut().for_each(crate::edit_log::describe);
        }
        let subtitle = match r.ask {
            Ask::Nothing => format!("As of {}", today(&self.conn)?),
            Ask::AsAt => format!("As at {to}"),
            _ => format!("{from} to {to}"),
        };
        let cols: Vec<Value> = r.cols.iter().map(|c| json!({ "key": c.0, "label": c.1, "type": c.2 })).collect();
        Ok(json!({ "id": r.id, "title": r.title, "subtitle": subtitle, "from": from, "to": to, "cols": cols, "rows": data }))
    }

    /// `finance` adds money figures, which only some roles may see.
    pub fn dashboard(&self, finance: bool) -> Result<Value> {
        let mut d = one(
            &self.conn,
            "SELECT (SELECT COUNT(*) FROM orders WHERE kind='SO' AND status IN ('Open','Partial')) AS open_so,
                    (SELECT COUNT(*) FROM orders WHERE kind='SO' AND status IN ('Open','Partial') AND due_date<>'' AND due_date<t.d) AS late_so,
                    (SELECT COUNT(*) FROM orders WHERE kind='PO' AND status IN ('Open','Partial')) AS open_po,
                    (SELECT COUNT(*) FROM orders WHERE kind='PO' AND status IN ('Open','Partial') AND due_date<>'' AND due_date<t.d) AS late_po,
                    (SELECT COUNT(*) FROM work_orders WHERE status IN ('Open','In progress')) AS open_wo,
                    (SELECT COUNT(*) FROM work_orders WHERE status IN ('Open','In progress') AND due_date<>'' AND due_date<t.d) AS late_wo,
                    (SELECT COUNT(*) FROM inspections WHERE status='Pending') AS pending_qc,
                    (SELECT COUNT(DISTINCT order_id) FROM order_lines l JOIN orders o ON o.id=l.order_id WHERE o.kind='SO' AND l.done_qty>l.billed_qty) AS to_invoice
             FROM (SELECT date(now_local()) AS d) t",
            &[],
            "Dashboard",
        )?;
        if finance {
            d["money"] = one(
                &self.conn,
                "SELECT COALESCE((SELECT SUM(balance) FROM invoice_balance WHERE kind='SI'),0) AS \"receivable#\",
                        COALESCE((SELECT SUM(balance) FROM invoice_balance WHERE kind='SI' AND due_date<date(now_local())),0) AS \"overdue#\",
                        COALESCE((SELECT SUM(balance) FROM invoice_balance WHERE kind='PI'),0) AS \"payable#\",
                        COALESCE((SELECT SUM(amount) FROM voucher_lines WHERE account_id>=1000 AND account_id<1100),0) AS \"cash#\",
                        COALESCE((SELECT SUM(value) FROM stock_moves),0) AS \"stock#\"",
                &[],
                "Dashboard",
            )?;
            d["sales"] = json!(rows(
                &self.conn,
                "WITH RECURSIVE m(n, d) AS (SELECT 11, date(date(now_local()),'start of month','-11 months') UNION ALL SELECT n-1, date(d,'+1 month') FROM m WHERE n>0)
                 SELECT substr(d,1,7) AS month, COALESCE((SELECT SUM(CASE kind WHEN 'CN' THEN -taxable ELSE taxable END) FROM invoices
                        WHERE kind IN ('SI','CN') AND status='Posted' AND substr(doc_date,1,7)=substr(m.d,1,7)),0) AS \"amount#\" FROM m ORDER BY d",
                &[],
            )?);
        }
        d["shortages"] = json!(self.plan()?.into_iter().take(12).collect::<Vec<_>>());
        d["reminders"] = json!(self.reminders()?);
        Ok(d)
    }

    /// Cross-check the ledgers against each other. An empty list means all is well.
    pub fn check_books(&self) -> Result<Vec<String>> {
        let num = |sql: &str| -> Result<Decimal> { Ok(from_db(self.conn.query_row(&format!("SELECT COALESCE(({sql}),0)"), [], |r| r.get(0))?)) };
        let account = |id: i64| num(&format!("SELECT SUM(amount) FROM voucher_lines WHERE account_id={id}"));
        let mut bad = Vec::new();
        let mut same = |what: &str, a: Decimal, b: Decimal| {
            if a != b {
                bad.push(format!("{what}: accounts show {a}, documents show {b}."));
            }
        };
        same("Unbalanced entries", Decimal::ZERO, num("SELECT SUM(ABS(s)) FROM (SELECT SUM(amount) AS s FROM voucher_lines GROUP BY voucher_id)")?);
        same("Inventory", account(ac::INVENTORY)?, num("SELECT SUM(value) FROM stock_moves")?);
        same("Work in progress", account(ac::WIP)?,
             num("SELECT -SUM(value) FROM stock_moves WHERE ref_type IN ('ISSUE','PROD') AND ref_no IN (SELECT wo_no FROM work_orders WHERE status IN ('Open','In progress'))")?);
        let unallocated = |k: &str| num(&format!("SELECT SUM(amount) - COALESCE((SELECT SUM(a.amount) FROM allocations a JOIN payments q ON q.id=a.payment_id WHERE q.kind='{k}'),0) FROM payments WHERE kind='{k}'"));
        let journals = |id: i64| num(&format!("SELECT SUM(amount) FROM posted WHERE account_id={id} AND kind='Journal'"));
        same("Receivables", account(ac::RECEIVABLE)?, num("SELECT SUM(balance) FROM invoice_balance WHERE kind='SI'")? - unallocated("RC")? + journals(ac::RECEIVABLE)?);
        same("Payables", -account(ac::PAYABLE)?, num("SELECT SUM(balance) FROM invoice_balance WHERE kind='PI'")? - unallocated("PY")? - journals(ac::PAYABLE)?);
        same("Lots below zero", Decimal::ZERO, num("SELECT COUNT(*)*1000000 FROM (SELECT 1 FROM stock_moves GROUP BY item_id, lot_no HAVING SUM(qty)<0)")?);
        Ok(bad)
    }
}
