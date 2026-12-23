-- ---------- system ----------
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE users (
    id        INTEGER PRIMARY KEY,
    username  TEXT NOT NULL UNIQUE COLLATE NOCASE,
    full_name TEXT NOT NULL DEFAULT '',
    role      TEXT NOT NULL,
    salt      BLOB NOT NULL,
    hash      BLOB NOT NULL,
    active    INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE audit_log (
    id INTEGER PRIMARY KEY, at TEXT NOT NULL, username TEXT NOT NULL, action TEXT NOT NULL, detail TEXT NOT NULL
);

-- ---------- masters ----------
CREATE TABLE parties (
    id          INTEGER PRIMARY KEY,
    kind        TEXT NOT NULL CHECK (kind IN ('C','S')),
    code        TEXT NOT NULL,
    name        TEXT NOT NULL,
    contact     TEXT NOT NULL DEFAULT '',
    gstin       TEXT NOT NULL DEFAULT '',
    state_code  TEXT NOT NULL DEFAULT '',
    phone       TEXT NOT NULL DEFAULT '',
    email       TEXT NOT NULL DEFAULT '',
    address     TEXT NOT NULL DEFAULT '',
    credit_days INTEGER NOT NULL DEFAULT 30,
    UNIQUE (kind, code)
);
CREATE TABLE items (
    id            INTEGER PRIMARY KEY,
    code          TEXT NOT NULL UNIQUE,
    name          TEXT NOT NULL,
    uom           TEXT NOT NULL DEFAULT 'NOS',
    category      TEXT NOT NULL DEFAULT '',
    hsn           TEXT NOT NULL DEFAULT '',
    spec          TEXT NOT NULL DEFAULT '',          -- drawing / standard, printed on the CoC
    reorder_level INTEGER NOT NULL DEFAULT 0,
    cost_price    INTEGER NOT NULL DEFAULT 0,        -- standard cost
    sale_price    INTEGER NOT NULL DEFAULT 0,
    gst_rate      INTEGER NOT NULL DEFAULT 18000000,
    needs_qc      INTEGER NOT NULL DEFAULT 0,
    supplier_id   INTEGER REFERENCES parties(id)     -- preferred supplier
);

-- ---------- orders and shipments ----------
CREATE TABLE orders (
    id        INTEGER PRIMARY KEY,
    kind      TEXT NOT NULL CHECK (kind IN ('QT','SO','PO')),
    doc_no    TEXT NOT NULL UNIQUE,
    party_id  INTEGER NOT NULL REFERENCES parties(id),
    doc_date  TEXT NOT NULL,
    due_date  TEXT NOT NULL DEFAULT '',
    party_ref TEXT NOT NULL DEFAULT '',
    status    TEXT NOT NULL DEFAULT 'Open',
    remarks   TEXT NOT NULL DEFAULT ''
);
CREATE TABLE order_lines (
    id         INTEGER PRIMARY KEY,
    order_id   INTEGER NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    item_id    INTEGER NOT NULL REFERENCES items(id),
    qty        INTEGER NOT NULL CHECK (qty > 0),
    rate       INTEGER NOT NULL DEFAULT 0,
    disc_pct   INTEGER NOT NULL DEFAULT 0,
    gst_rate   INTEGER NOT NULL DEFAULT 0,
    done_qty   INTEGER NOT NULL DEFAULT 0,           -- received or dispatched
    billed_qty INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX ix_lines_order ON order_lines(order_id);
CREATE TABLE shipments (
    id        INTEGER PRIMARY KEY,
    kind      TEXT NOT NULL CHECK (kind IN ('GRN','DC')),
    doc_no    TEXT NOT NULL UNIQUE,
    order_id  INTEGER NOT NULL REFERENCES orders(id),
    doc_date  TEXT NOT NULL,
    party_ref TEXT NOT NULL DEFAULT '',              -- supplier challan
    transport TEXT NOT NULL DEFAULT '',
    remarks   TEXT NOT NULL DEFAULT ''
);

-- ---------- stock ledger ----------
CREATE TABLE stock_moves (
    id        INTEGER PRIMARY KEY,
    move_date TEXT NOT NULL,
    item_id   INTEGER NOT NULL REFERENCES items(id),
    qty       INTEGER NOT NULL,                      -- +in / -out
    value     INTEGER NOT NULL DEFAULT 0,            -- same sign as qty
    ref_type  TEXT NOT NULL,   -- GRN DISPATCH ISSUE PROD OPEN ADJ REJECT SRET PRET
    ref_no    TEXT NOT NULL DEFAULT '',
    lot_no    TEXT NOT NULL DEFAULT '',
    remarks   TEXT NOT NULL DEFAULT ''
);
CREATE INDEX ix_moves_lot ON stock_moves(item_id, lot_no);
CREATE INDEX ix_moves_ref ON stock_moves(ref_type, ref_no);

-- ---------- production ----------
CREATE TABLE boms (
    id           INTEGER PRIMARY KEY,
    parent_id    INTEGER NOT NULL REFERENCES items(id),
    component_id INTEGER NOT NULL REFERENCES items(id),
    qty_per      INTEGER NOT NULL CHECK (qty_per > 0),
    UNIQUE (parent_id, component_id)
);
CREATE TABLE work_centers (
    id INTEGER PRIMARY KEY, code TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
    hour_rate INTEGER NOT NULL DEFAULT 0, hours_per_day INTEGER NOT NULL DEFAULT 8000000
);
CREATE TABLE routings (
    id             INTEGER PRIMARY KEY,
    item_id        INTEGER NOT NULL REFERENCES items(id),
    seq            INTEGER NOT NULL,
    operation      TEXT NOT NULL,
    work_center_id INTEGER NOT NULL REFERENCES work_centers(id),
    setup_min      INTEGER NOT NULL DEFAULT 0,
    run_min        INTEGER NOT NULL DEFAULT 0,       -- per unit
    UNIQUE (item_id, seq)
);
CREATE TABLE work_orders (
    id           INTEGER PRIMARY KEY,
    wo_no        TEXT NOT NULL UNIQUE,
    item_id      INTEGER NOT NULL REFERENCES items(id),
    qty          INTEGER NOT NULL CHECK (qty > 0),
    produced_qty INTEGER NOT NULL DEFAULT 0,
    scrap_qty    INTEGER NOT NULL DEFAULT 0,
    status       TEXT NOT NULL DEFAULT 'Open',
    wo_date      TEXT NOT NULL,
    due_date     TEXT NOT NULL DEFAULT '',
    so_id        INTEGER REFERENCES orders(id),
    out_lot      TEXT NOT NULL,
    remarks      TEXT NOT NULL DEFAULT ''
);
CREATE TABLE wo_materials (
    id           INTEGER PRIMARY KEY,
    wo_id        INTEGER NOT NULL REFERENCES work_orders(id) ON DELETE CASCADE,
    item_id      INTEGER NOT NULL REFERENCES items(id),
    qty_per      INTEGER NOT NULL,
    required_qty INTEGER NOT NULL,
    issued_qty   INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE wo_operations (
    id             INTEGER PRIMARY KEY,
    wo_id          INTEGER NOT NULL REFERENCES work_orders(id) ON DELETE CASCADE,
    seq            INTEGER NOT NULL,
    operation      TEXT NOT NULL,
    work_center_id INTEGER NOT NULL REFERENCES work_centers(id),
    setup_min      INTEGER NOT NULL,
    run_min        INTEGER NOT NULL,
    good_qty       INTEGER NOT NULL DEFAULT 0,
    scrap_qty      INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE job_logs (
    id       INTEGER PRIMARY KEY,
    op_id    INTEGER NOT NULL REFERENCES wo_operations(id),
    log_date TEXT NOT NULL,
    operator TEXT NOT NULL DEFAULT '',
    good     INTEGER NOT NULL,
    scrap    INTEGER NOT NULL,
    minutes  INTEGER NOT NULL,
    remarks  TEXT NOT NULL DEFAULT ''
);

-- ---------- quality ----------
CREATE TABLE quality_plans (
    id      INTEGER PRIMARY KEY,
    item_id INTEGER NOT NULL REFERENCES items(id),
    name    TEXT NOT NULL,                           -- characteristic
    spec    TEXT NOT NULL DEFAULT '',
    lower   INTEGER,
    upper   INTEGER,
    method  TEXT NOT NULL DEFAULT '',
    UNIQUE (item_id, name)
);
-- A lot is on hold exactly while it has a Pending inspection.
CREATE TABLE inspections (
    id           INTEGER PRIMARY KEY,
    doc_no       TEXT NOT NULL UNIQUE,
    item_id      INTEGER NOT NULL REFERENCES items(id),
    lot_no       TEXT NOT NULL,
    stage        TEXT NOT NULL,                      -- Incoming Final Return Recheck
    ref_no       TEXT NOT NULL DEFAULT '',
    qty          INTEGER NOT NULL,
    status       TEXT NOT NULL DEFAULT 'Pending',    -- Pending Accepted Rejected Partial
    accepted_qty INTEGER NOT NULL DEFAULT 0,
    rejected_qty INTEGER NOT NULL DEFAULT 0,
    created      TEXT NOT NULL,
    done_date    TEXT NOT NULL DEFAULT '',
    inspector    TEXT NOT NULL DEFAULT '',
    remarks      TEXT NOT NULL DEFAULT ''
);
CREATE INDEX ix_insp_lot ON inspections(item_id, lot_no, status);
CREATE TABLE inspection_results (
    id            INTEGER PRIMARY KEY,
    inspection_id INTEGER NOT NULL REFERENCES inspections(id),
    name TEXT NOT NULL, spec TEXT NOT NULL, value TEXT NOT NULL, ok INTEGER NOT NULL
);

-- ---------- accounts ----------
CREATE TABLE accounts (
    id     INTEGER PRIMARY KEY,                      -- the account code itself
    name   TEXT NOT NULL UNIQUE,
    kind   TEXT NOT NULL CHECK (kind IN ('Asset','Liability','Equity','Income','Expense')),
    system INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE vouchers (
    id        INTEGER PRIMARY KEY,
    doc_date  TEXT NOT NULL,
    kind      TEXT NOT NULL,
    ref_no    TEXT NOT NULL,
    narration TEXT NOT NULL DEFAULT ''
);
CREATE INDEX ix_vouchers_date ON vouchers(doc_date);
CREATE TABLE voucher_lines (
    id         INTEGER PRIMARY KEY,
    voucher_id INTEGER NOT NULL REFERENCES vouchers(id),
    account_id INTEGER NOT NULL REFERENCES accounts(id),
    party_id   INTEGER REFERENCES parties(id),
    amount     INTEGER NOT NULL                      -- + debit / - credit
);
CREATE INDEX ix_vl_account ON voucher_lines(account_id);
CREATE INDEX ix_vl_voucher ON voucher_lines(voucher_id);
CREATE VIEW posted AS
    SELECT l.id, v.id AS voucher_id, v.doc_date, v.kind, v.ref_no, v.narration, l.account_id, l.party_id, l.amount
    FROM voucher_lines l JOIN vouchers v ON v.id=l.voucher_id;

CREATE TABLE invoices (
    id         INTEGER PRIMARY KEY,
    kind       TEXT NOT NULL CHECK (kind IN ('SI','PI','CN','DN')),
    doc_no     TEXT NOT NULL UNIQUE,
    party_id   INTEGER NOT NULL REFERENCES parties(id),
    order_id   INTEGER NOT NULL REFERENCES orders(id),
    against_id INTEGER REFERENCES invoices(id),      -- CN / DN: the original invoice
    doc_date   TEXT NOT NULL,
    due_date   TEXT NOT NULL,
    party_ref  TEXT NOT NULL DEFAULT '',             -- supplier's bill number
    pos        TEXT NOT NULL,                        -- place of supply (state code)
    taxable    INTEGER NOT NULL,
    cgst       INTEGER NOT NULL,
    sgst       INTEGER NOT NULL,
    igst       INTEGER NOT NULL,
    round_off  INTEGER NOT NULL,
    total      INTEGER NOT NULL,
    status     TEXT NOT NULL DEFAULT 'Posted',       -- Posted / Cancelled
    voucher_id INTEGER NOT NULL REFERENCES vouchers(id),
    remarks    TEXT NOT NULL DEFAULT ''
);
CREATE TABLE invoice_lines (
    id            INTEGER PRIMARY KEY,
    invoice_id    INTEGER NOT NULL REFERENCES invoices(id),
    order_line_id INTEGER NOT NULL REFERENCES order_lines(id),
    against_line  INTEGER REFERENCES invoice_lines(id),
    item_id       INTEGER NOT NULL REFERENCES items(id),
    hsn           TEXT NOT NULL,
    qty           INTEGER NOT NULL,
    rate          INTEGER NOT NULL,
    disc_pct      INTEGER NOT NULL,
    gst_rate      INTEGER NOT NULL,
    taxable       INTEGER NOT NULL,
    cgst          INTEGER NOT NULL,
    sgst          INTEGER NOT NULL,
    igst          INTEGER NOT NULL
);
CREATE INDEX ix_il_invoice ON invoice_lines(invoice_id);
CREATE TABLE payments (
    id         INTEGER PRIMARY KEY,
    kind       TEXT NOT NULL CHECK (kind IN ('RC','PY')),  -- receipt from customer / payment to supplier
    doc_no     TEXT NOT NULL UNIQUE,
    party_id   INTEGER NOT NULL REFERENCES parties(id),
    doc_date   TEXT NOT NULL,
    account_id INTEGER NOT NULL REFERENCES accounts(id),
    amount     INTEGER NOT NULL CHECK (amount > 0),
    ref        TEXT NOT NULL DEFAULT '',
    remarks    TEXT NOT NULL DEFAULT ''
);
CREATE TABLE allocations (
    id         INTEGER PRIMARY KEY,
    payment_id INTEGER NOT NULL REFERENCES payments(id),
    invoice_id INTEGER NOT NULL REFERENCES invoices(id),
    amount     INTEGER NOT NULL CHECK (amount > 0)
);
CREATE INDEX ix_alloc_inv ON allocations(invoice_id);
CREATE VIEW invoice_balance AS
    SELECT i.*, CASE WHEN i.status='Cancelled' OR i.kind IN ('CN','DN') THEN 0 ELSE i.total
             - COALESCE((SELECT SUM(a.amount) FROM allocations a WHERE a.invoice_id=i.id),0)
             - COALESCE((SELECT SUM(n.total) FROM invoices n WHERE n.against_id=i.id AND n.status='Posted'),0)
           END AS balance
    FROM invoices i;

-- ---------- people ----------
CREATE TABLE employees (
    id INTEGER PRIMARY KEY, code TEXT NOT NULL UNIQUE, name TEXT NOT NULL, designation TEXT NOT NULL DEFAULT '',
    department TEXT NOT NULL DEFAULT '', phone TEXT NOT NULL DEFAULT '', join_date TEXT NOT NULL DEFAULT '',
    monthly_pay INTEGER NOT NULL DEFAULT 0, deductions INTEGER NOT NULL DEFAULT 0, active TEXT NOT NULL DEFAULT 'Yes'
);
CREATE TABLE attendance (
    employee_id INTEGER NOT NULL REFERENCES employees(id), day TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('P','A','H','L')),   -- present, absent, half day, paid leave
    PRIMARY KEY (employee_id, day)
);
CREATE TABLE payslips (
    id INTEGER PRIMARY KEY, employee_id INTEGER NOT NULL REFERENCES employees(id), month TEXT NOT NULL,
    days INTEGER NOT NULL, paid_days INTEGER NOT NULL, gross INTEGER NOT NULL, deductions INTEGER NOT NULL,
    net INTEGER NOT NULL, paid INTEGER NOT NULL DEFAULT 0, UNIQUE (employee_id, month)
);

-- ---------- simple registers (see registers.rs) ----------
CREATE TABLE leads (
    id INTEGER PRIMARY KEY, code TEXT NOT NULL UNIQUE, company TEXT NOT NULL, contact TEXT NOT NULL DEFAULT '',
    phone TEXT NOT NULL DEFAULT '', email TEXT NOT NULL DEFAULT '', source TEXT NOT NULL DEFAULT '',
    stage TEXT NOT NULL DEFAULT 'New', value INTEGER NOT NULL DEFAULT 0, next_due TEXT NOT NULL DEFAULT '', notes TEXT NOT NULL DEFAULT ''
);
CREATE TABLE maintenance (
    id INTEGER PRIMARY KEY, work_center_id INTEGER NOT NULL REFERENCES work_centers(id), task TEXT NOT NULL,
    interval_days INTEGER NOT NULL DEFAULT 0, last_done TEXT NOT NULL DEFAULT '', next_due TEXT NOT NULL DEFAULT '', notes TEXT NOT NULL DEFAULT ''
);
CREATE TABLE gauges (
    id INTEGER PRIMARY KEY, code TEXT NOT NULL UNIQUE, name TEXT NOT NULL, size_range TEXT NOT NULL DEFAULT '', location TEXT NOT NULL DEFAULT '',
    interval_days INTEGER NOT NULL DEFAULT 0, last_done TEXT NOT NULL DEFAULT '', next_due TEXT NOT NULL DEFAULT '', certificate TEXT NOT NULL DEFAULT ''
);
CREATE TABLE ncrs (
    id INTEGER PRIMARY KEY, code TEXT NOT NULL UNIQUE, raised_on TEXT NOT NULL DEFAULT '', item_id INTEGER REFERENCES items(id), lot_no TEXT NOT NULL DEFAULT '',
    problem TEXT NOT NULL, root_cause TEXT NOT NULL DEFAULT '', action TEXT NOT NULL DEFAULT '',
    disposition TEXT NOT NULL DEFAULT 'Pending', next_due TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'Open'
);
CREATE TABLE assets (
    id INTEGER PRIMARY KEY, code TEXT NOT NULL UNIQUE, name TEXT NOT NULL, category TEXT NOT NULL DEFAULT '', location TEXT NOT NULL DEFAULT '',
    bought_on TEXT NOT NULL DEFAULT '', cost INTEGER NOT NULL DEFAULT 0, serial_no TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'In use'
);

-- ---------- ledgers are append-only ----------
CREATE TRIGGER moves_no_update BEFORE UPDATE ON stock_moves BEGIN SELECT RAISE(ABORT, 'Stock ledger rows cannot be changed'); END;
CREATE TRIGGER moves_no_delete BEFORE DELETE ON stock_moves BEGIN SELECT RAISE(ABORT, 'Stock ledger rows cannot be deleted'); END;
CREATE TRIGGER vl_no_update BEFORE UPDATE ON voucher_lines BEGIN SELECT RAISE(ABORT, 'Posted entries cannot be changed'); END;
CREATE TRIGGER vl_no_delete BEFORE DELETE ON voucher_lines BEGIN SELECT RAISE(ABORT, 'Posted entries cannot be deleted'); END;
CREATE TRIGGER audit_no_update BEFORE UPDATE ON audit_log BEGIN SELECT RAISE(ABORT, 'Audit log cannot be changed'); END;
CREATE TRIGGER audit_no_delete BEFORE DELETE ON audit_log BEGIN SELECT RAISE(ABORT, 'Audit log cannot be deleted'); END;

INSERT INTO accounts (id, name, kind, system) VALUES
    (1000,'Cash','Asset',1), (1010,'Bank','Asset',1), (1100,'Trade receivables','Asset',1), (1200,'Inventory','Asset',1),
    (1210,'Work in progress','Asset',1), (1300,'Input CGST','Asset',1), (1310,'Input SGST','Asset',1), (1320,'Input IGST','Asset',1),
    (1500,'Plant and machinery','Asset',0), (1510,'Furniture and equipment','Asset',0),
    (2000,'Trade payables','Liability',1), (2100,'Output CGST','Liability',1), (2110,'Output SGST','Liability',1), (2120,'Output IGST','Liability',1),
    (2200,'Goods received not billed','Liability',1), (2300,'Salaries payable','Liability',1), (2310,'Payroll deductions payable','Liability',1),
    (2400,'Loans','Liability',0),
    (3000,'Capital','Equity',0), (3100,'Opening balance equity','Equity',1),
    (4000,'Sales','Income',1), (4100,'Other income','Income',0),
    (5000,'Cost of goods sold','Expense',1), (5100,'Stock adjustments','Expense',1), (5110,'Rejection and production loss','Expense',1),
    (5120,'Purchase variance and claims','Expense',1), (5200,'Salaries and wages','Expense',1), (5300,'Rent','Expense',0),
    (5310,'Power and fuel','Expense',0), (5320,'Freight','Expense',0), (5330,'Repairs and maintenance','Expense',0),
    (5340,'Office and administration','Expense',0), (5350,'Bank charges and interest','Expense',0), (5360,'Depreciation','Expense',0),
    (5900,'Round off','Expense',1);
