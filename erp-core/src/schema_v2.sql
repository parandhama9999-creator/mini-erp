-- Delivery address, invoices that keep the details they were issued with, and the edit log.
ALTER TABLE orders ADD COLUMN ship_to TEXT NOT NULL DEFAULT '';
ALTER TABLE invoices ADD COLUMN details TEXT NOT NULL DEFAULT '{}';
ALTER TABLE invoice_lines ADD COLUMN item_code TEXT NOT NULL DEFAULT '';
ALTER TABLE invoice_lines ADD COLUMN item_name TEXT NOT NULL DEFAULT '';
ALTER TABLE invoice_lines ADD COLUMN uom TEXT NOT NULL DEFAULT '';

-- Both sides of an invoice as they are now; copied into invoices.details when it is issued.
CREATE VIEW invoice_details AS
    SELECT p.id AS party_id, json_object(
        'company', json((SELECT json_group_object(key, value) FROM settings WHERE key IN ('company_name','address','state_code','gstin','phone','email'))),
        'party', json_object('party_name', p.name, 'address', p.address, 'gstin', p.gstin, 'state_code', p.state_code, 'contact', p.contact, 'phone', p.phone)) AS details
    FROM parties p;

UPDATE invoices SET details = (SELECT d.details FROM invoice_details d WHERE d.party_id=invoices.party_id);
UPDATE invoice_lines SET item_code = (SELECT code FROM items WHERE id=item_id), item_name = (SELECT name FROM items WHERE id=item_id), uom = (SELECT uom FROM items WHERE id=item_id);

-- Filled by the triggers in edit_log.rs.
CREATE TABLE edit_log (
    id       INTEGER PRIMARY KEY,
    at       TEXT NOT NULL,
    username TEXT NOT NULL,
    tbl      TEXT NOT NULL,
    row_id   INTEGER NOT NULL,
    action   TEXT NOT NULL,                          -- INSERT / UPDATE / DELETE / RESTORED
    before   TEXT,
    after    TEXT
);
CREATE INDEX ix_edit_log_at ON edit_log(at);
CREATE TRIGGER edit_log_no_update BEFORE UPDATE ON edit_log BEGIN SELECT RAISE(ABORT, 'Edit log cannot be changed'); END;
CREATE TRIGGER edit_log_no_delete BEFORE DELETE ON edit_log BEGIN SELECT RAISE(ABORT, 'Edit log cannot be deleted'); END;
