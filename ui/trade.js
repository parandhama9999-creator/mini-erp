// Items, customers and suppliers, quotations, orders, shipments, invoices.
import { api, app, area, ask, btn, canRead, check, date, dec, dialog, fields, fmt, grid, h, listScreen, lotPicker, money, note, num, picker, sel, select, table, text, toast, today } from './core.js';
import { printCertificate, printInvoice, printOrder, printShipment, stateList } from './print.js';
import { paymentDialog } from './office.js';

const byId = (list, id) => list.find((x) => x.id === id);
const itemOpts = (items) => items.map((i) => [i.id, `${i.code}: ${i.name}`]);
const partyOpts = (ps) => ps.map((p) => [p.id, `${p.code}: ${p.name}`]);

// ---------- masters ----------
async function itemForm(i) {
  const sup = partyOpts(await api('list_parties', { kind: 'S' }));
  const f = { code: text(i?.code), name: text(i?.name), uom: text(i?.uom ?? 'NOS'), category: text(i?.category), hsn: text(i?.hsn), spec: text(i?.spec), cost_price: num(i?.cost_price), sale_price: num(i?.sale_price), gst_rate: num(i?.gst_rate ?? '18'), reorder_level: num(i?.reorder_level) };
  const s = select([['', 'None'], ...sup], i?.supplier_id ?? ''), qc = check(i?.needs_qc);
  dialog(i ? `Edit ${i.code}` : 'New item', fields(['Item code', f.code], ['Description', f.name], ['Unit (NOS, KG, M)', f.uom], ['Category', f.category], ['HSN code', f.hsn], ['GST %', f.gst_rate], ['Standard cost', f.cost_price], ['Sale price', f.sale_price], ['Reorder level', f.reorder_level],
    ['Preferred supplier', s], ['Drawing or standard (printed on certificates)', f.spec, true], ['Hold every new lot until it is inspected', qc, true]), 'Save', async () => {
    const v = Object.fromEntries(Object.entries(f).map(([k, e]) => [k, e.classList.contains('num') ? dec(e) : e.value]));
    await api('save_item', { item: { id: i?.id ?? 0, ...v, supplier_id: s.value ? Number(s.value) : null, needs_qc: qc.checked } }, i);
  });
}
const items = listScreen({
  title: 'Items', hint: 'Search code, description or category', filter: 'category', load: (search) => api('list_items', { search }),
  cols: [['code', 'Code'], ['name', 'Description'], ['category', 'Category'], ['uom', 'Unit'], ['hsn', 'HSN'], ['on_hand', 'In stock', 'num'], ['reorder_level', 'Reorder at', 'num'], ['cost_price', 'Cost', 'money'], ['sale_price', 'Sale price', 'money'], ['gst_rate', 'GST %', 'num'], ['', 'Inspection', (r) => (r.needs_qc ? 'Required' : '')]],
  mark: (r) => (Number(r.on_hand) < Number(r.reorder_level) ? 'low' : ''), empty: 'No items yet.',
  actions: [{ label: 'New item', free: true, primary: true, area: 'masters', run: () => itemForm(null) }, { label: 'Edit', open: true, area: 'masters', run: itemForm },
    { label: 'Delete', area: 'masters', run: (r) => ask('Delete item', `Delete ${r.code} (${r.name})?`, 'Delete', () => api('delete_item', { id: r.id }, r)) }],
});

function partyForm(kind, one, p) {
  const f = { code: text(p?.code), name: text(p?.name), contact: text(p?.contact), phone: text(p?.phone), email: text(p?.email), gstin: text(p?.gstin), state_code: select(stateList(), p?.state_code ?? ''), address: area(p?.address) }, days = num(p?.credit_days ?? 30);
  dialog(p ? `Edit ${p.code}` : `New ${one}`, fields(['Code', f.code], ['Name', f.name], ['Contact person', f.contact], ['Phone', f.phone], ['Email', f.email], ['GSTIN (blank if unregistered)', f.gstin], ['State', f.state_code], ['Credit days', days], ['Address', f.address, true]), 'Save', () =>
    api('save_party', { party: { id: p?.id ?? 0, kind, credit_days: Number(dec(days)), ...Object.fromEntries(Object.entries(f).map(([k, e]) => [k, e.value])) } }, p));
}
const parties = (title, one, kind) => listScreen({
  title, hint: 'Search code, name or GSTIN', load: (search) => api('list_parties', { kind, search }), empty: `No ${title.toLowerCase()} yet.`,
  cols: [['code', 'Code'], ['name', 'Name'], ['contact', 'Contact'], ['phone', 'Phone'], ['email', 'Email'], ['gstin', 'GSTIN'], ['state_code', 'State'], ['credit_days', 'Credit days', 'num']],
  actions: [{ label: `New ${one}`, free: true, primary: true, area: 'masters', run: () => partyForm(kind, one, null) }, { label: 'Edit', open: true, area: 'masters', run: (p) => partyForm(kind, one, p) },
    ...(canRead('accounts') ? [{ label: 'Statement', run: (p) => { sel.Report = { id: 'party_statement', ref_id: p.id }; app.go('Reports'); } }] : []),
    { label: 'Delete', area: 'masters', run: (r) => ask(`Delete ${one}`, `Delete ${r.code} (${r.name})?`, 'Delete', () => api('delete_party', { id: r.id }, r)) }],
});

// ---------- quotations and orders ----------
const ORDER = { QT: ['quotation', 'Customer'], SO: ['sales order', 'Customer'], PO: ['purchase order', 'Supplier'] };

// `from` pre-fills the form: { id, party_id, due_date, party_ref, remarks, lines: [{ item_id, qty, rate, disc_pct, gst_rate }] }
export async function orderForm(kind, from = {}) {
  const [one, who] = ORDER[kind], buy = kind === 'PO';
  const [ps, its] = await Promise.all([api('list_parties', { kind: buy ? 'S' : 'C' }), api('list_items')]);
  if (!ps.length || !its.length) return toast(`Create an item and a ${who.toLowerCase()} first.`, true);
  const party = picker(partyOpts(ps), from.party_id), on = date(from.doc_date ?? today()), due = date(from.due_date), ref = text(from.party_ref), remarks = text(from.remarks), shipTo = area(from.ship_to);
  const body = h('tbody'), sum = h('div', { className: 'sum' }), opts = itemOpts(its), lines = [];
  const recalc = () => {
    let net = 0, tax = 0;
    for (const l of lines) {
      const a = Math.round(Number(dec(l.qty)) * Number(dec(l.rate)) * (100 - Number(dec(l.disc)))) / 100 || 0;
      l.amt.textContent = money(a); net += a; tax += (a * Number(dec(l.gst))) / 100 || 0;
    }
    sum.replaceChildren(`Before GST ${money(net)}   GST ${money(tax)}   `, h('b', {}, `Total ₹ ${money(net + tax)}`));
  };
  const add = (v) => {
    const l = { item: picker(opts, v?.item_id), qty: num(v?.qty), rate: num(v?.rate), disc: num(v?.disc_pct), gst: num(v?.gst_rate ?? '18'), uom: h('td'), amt: h('td', { className: 'num' }) };
    const fill = () => { const i = byId(its, l.item.id_()); l.uom.textContent = i?.uom ?? ''; return i; };
    l.item.input.oninput = () => { const i = fill(); if (i) { l.rate.value = buy ? i.cost_price : i.sale_price; l.gst.value = i.gst_rate; } recalc(); };
    for (const [e, label] of [[l.item.input, 'Item'], [l.qty, 'Quantity'], [l.rate, 'Rate'], [l.disc, 'Discount %'], [l.gst, 'GST %']]) e.ariaLabel = label;
    for (const e of [l.qty, l.rate, l.disc, l.gst]) e.oninput = recalc;
    const tr = h('tr', {}, h('td', {}, l.item), h('td', {}, l.qty), l.uom, h('td', {}, l.rate), h('td', {}, l.disc), h('td', {}, l.gst), l.amt, h('td', {}, btn('Remove', () => { lines.splice(lines.indexOf(l), 1); tr.remove(); recalc(); })));
    lines.push(l); body.append(tr); fill(); recalc();
  };
  (from.lines?.length ? from.lines : [null]).forEach(add);
  dialog(from.id ? `Edit ${from.doc_no}` : `New ${one}`, h('div', {}, fields([who, party], ['Date', on], [kind === 'QT' ? 'Valid until' : 'Delivery by', due], [buy ? "Supplier's quotation no." : "Customer's order no.", ref], ['Remarks', remarks, true], [`Delivery address, if not ${buy ? 'ours' : 'the customer\'s own'}`, shipTo, true]),
    buy ? null : note("GST follows the customer's state. For a customer's branch in another state, add the branch as its own customer."),
    h('div', { className: 'tbl' }, h('table', {}, h('thead', {}, h('tr', {}, ['Item', 'Quantity', 'Unit', 'Rate', 'Disc %', 'GST %', 'Amount', ''].map((x) => h('th', {}, x)))), body)),
    h('div', { className: 'bar' }, btn('Add line', () => add()), sum)), from.id ? 'Save' : `Create ${one}`, async () => {
    if (!party.id_()) throw `Choose the ${who.toLowerCase()} from the list.`;
    if (lines.some((l) => !l.item.id_())) throw 'Choose an item from the list on every line, or remove the empty line.';
    const no = await api('save_order', { order: { id: from.id ?? 0, kind, party_id: party.id_(), date: on.value, due_date: due.value, party_ref: ref.value, remarks: remarks.value, ship_to: shipTo.value,
      lines: lines.map((l) => ({ item_id: l.item.id_(), qty: dec(l.qty), rate: dec(l.rate), disc_pct: dec(l.disc), gst_rate: dec(l.gst) })) } }, from);
    toast(`${no} saved`);
  }, true);
}

async function shipDialog(o, buy) {
  const lines = (await api('order_lines', { id: o.id })).filter((l) => Number(l.pending) > 0);
  await Promise.all(lines.map(async (l) => {
    l.input = num(l.pending); l.input.ariaLabel = `Quantity for ${l.code}`;
    if (!buy) l.lot = await lotPicker(l.item_id);
  }));
  const lot = text('', { placeholder: 'Blank: use the receipt number' }), ref = text(), transport = text(), remarks = text();
  dialog(`${buy ? 'Receive goods' : 'Dispatch'}: ${o.doc_no}`, h('div', {},
    grid(['Item', 'Pending', buy ? 'Receive now' : 'Dispatch now', ...(buy ? [] : ['From lot'])], lines.map((l) => h('tr', {}, h('td', {}, `${l.code}: ${l.name}`), h('td', { className: 'num' }, `${fmt(l.pending)} ${l.uom}`), h('td', {}, l.input), buy ? null : h('td', {}, l.lot)))),
    h('br'), buy ? fields(['Heat or lot number', lot], ["Supplier's challan no.", ref], ['Remarks', remarks]) : fields(['Transport, vehicle or docket', transport], ['Remarks', remarks]),
    buy ? note('One receipt has one heat number. If the delivery has several heats, enter 0 for the others and post a receipt for each.') : null), buy ? 'Post receipt' : 'Post dispatch', async () => {
    const [st, no] = await api('fulfil_order', { shipment: { id: o.id, lot: lot.value, party_ref: ref.value, transport: transport.value, remarks: remarks.value, lines: lines.map((l) => ({ line_id: l.id, qty: dec(l.input), lot: buy ? null : l.lot.lot() })) } }, lines[0]);
    toast(`${no} posted. ${o.doc_no} is now ${st.toLowerCase()}.`);
  }, true);
}

function orders(title, kind) {
  const [one, who] = ORDER[kind], buy = kind === 'PO', quote = kind === 'QT', mine = buy ? 'purchase' : 'sales', live = (o) => ['Open', 'Partial'].includes(o.status);
  const cols = [['code', 'Item'], ['name', 'Description'], ['qty', 'Quantity', 'num'], ['uom', 'Unit'], ['rate', 'Rate', 'num'], ['disc_pct', 'Disc %', 'num'], ['gst_rate', 'GST %', 'num'], ['amount', 'Amount', 'sum'], ...(quote ? [] : [['done_qty', buy ? 'Received' : 'Dispatched', 'num'], ['pending', 'Pending', 'num'], ['to_bill', buy ? 'To bill' : 'To invoice', 'num']])];
  return listScreen({
    title, hint: 'Search number, name or reference', filter: 'status', load: (search) => api('list_orders', { kind, search }), empty: `No ${one}s yet.`,
    cols: [['doc_no', 'Number'], ['doc_date', 'Date'], ['party_name', who], ['party_ref', 'Reference'], ['due_date', quote ? 'Valid until' : 'Delivery by'], ['amount', 'Before GST', 'money'], ['total', 'Total', 'money'], ['status', 'Status', 'status'], ['remarks', 'Remarks']],
    mark: (o) => (!quote && live(o) && o.due_date && o.due_date < today() ? 'low' : ''),
    detail: async (o) => [h('h3', {}, `Lines of ${o.doc_no}`), table(cols, await api('order_lines', { id: o.id }))],
    actions: [{ label: `New ${one}`, free: true, primary: true, area: mine, run: () => orderForm(kind) },
      { label: 'Edit', open: true, area: mine, when: (o) => o.status === 'Open', run: async (o) => orderForm(kind, { ...o, lines: await api('order_lines', { id: o.id }) }) },
      { label: 'Copy', area: mine, run: async (o) => orderForm(kind, { party_id: o.party_id, remarks: o.remarks, ship_to: o.ship_to, lines: await api('order_lines', { id: o.id }) }) },
      quote ? { label: 'Convert to sales order', area: mine, when: (o) => o.status === 'Open', run: (o) => {
        const ref = text();
        dialog(`Convert ${o.doc_no}`, fields(["Customer's order no.", ref, true]), 'Create sales order', async () => { const no = await api('quote_to_order', { id: o.id, party_ref: ref.value }, o); toast(`${no} created`); return () => app.go('Sales Orders', null, no); });
      } } : { label: buy ? 'Receive goods' : 'Dispatch', area: 'stores', when: live, run: (o) => shipDialog(o, buy) },
      ...(quote ? [] : [{ label: buy ? 'Enter bill' : 'Create invoice', area: 'accounts', when: (o) => o.status !== 'Open' && o.status !== 'Cancelled', run: (o) => invoiceDialog(o, buy) }]),
      { label: 'Print', run: printOrder },
      ...(quote ? [] : [{ label: 'Close early', area: mine, when: (o) => o.status === 'Partial', run: (o) => ask('Close order', `Close ${o.doc_no}? The pending quantity will no longer be expected.`, 'Close order', () => api('close_order', { id: o.id, kind }, o)) }]),
      { label: 'Cancel', area: mine, when: (o) => o.status === 'Open', run: (o) => ask(`Cancel ${one}`, `Cancel ${o.doc_no}?`, `Cancel ${one}`, () => api('cancel_order', { id: o.id, kind }, o)) }],
  });
}

const shipments = (title, kind) => listScreen({
  title, hint: 'Search number, order, name or reference', load: (search) => api('list_shipments', { kind, search }), empty: kind === 'GRN' ? 'Nothing received yet. Receive goods from a purchase order.' : 'Nothing dispatched yet. Dispatch from a sales order.',
  cols: [['doc_no', 'Number'], ['doc_date', 'Date'], ['order_no', 'Order'], ['party_name', kind === 'GRN' ? 'Supplier' : 'Customer'], ...(kind === 'GRN' ? [['party_ref', "Supplier's challan"]] : [['transport', 'Transport']]), ['remarks', 'Remarks']],
  detail: async (s) => [h('h3', {}, `Contents of ${s.doc_no}`), table([['code', 'Item'], ['name', 'Description'], ['lot_no', 'Lot', 'lot'], ['qty', 'Quantity', 'num'], ['uom', 'Unit']], await api('shipment_lines', { id: s.id }))],
  actions: [{ label: kind === 'GRN' ? 'Print receipt note' : 'Print challan', open: true, run: printShipment }, ...(kind === 'DC' ? [{ label: 'Certificate of conformance', run: printCertificate }] : [])],
});

// ---------- invoices and notes ----------
async function invoiceDialog(o, buy) {
  const lines = (await api('order_lines', { id: o.id })).filter((l) => Number(l.to_bill) > 0);
  if (!lines.length) return toast(`Nothing on ${o.doc_no} is waiting to be ${buy ? 'billed' : 'invoiced'}.`, true);
  for (const l of lines) { l.q = num(l.to_bill); l.r = num(l.rate); l.q.ariaLabel = `Quantity for ${l.code}`; l.r.ariaLabel = `Rate for ${l.code}`; }
  const on = date(today()), ref = text(), remarks = text();
  dialog(`${buy ? 'Bill from' : 'Invoice to'} ${o.party_name}`, h('div', {}, fields([buy ? 'Bill date' : 'Invoice date', on], buy ? ["Supplier's bill number", ref] : null, ['Remarks', remarks]),
    grid(['Item', buy ? 'Received, not billed' : 'Dispatched, not invoiced', 'Quantity now', 'Rate', 'Disc %', 'GST %'], lines.map((l) => h('tr', {}, h('td', {}, `${l.code}: ${l.name}`), h('td', { className: 'num' }, `${fmt(l.to_bill)} ${l.uom}`), h('td', {}, l.q), buy ? h('td', {}, l.r) : h('td', { className: 'num' }, fmt(l.rate)), h('td', { className: 'num' }, fmt(l.disc_pct)), h('td', { className: 'num' }, fmt(l.gst_rate)))))), buy ? 'Post bill' : 'Post invoice', async () => {
    const no = await api('create_invoice', { kind: buy ? 'PI' : 'SI', order_id: o.id, date: on.value, party_ref: ref.value, remarks: remarks.value, lines: lines.map((l) => ({ order_line_id: l.id, qty: dec(l.q), rate: buy ? dec(l.r) : null })) }, lines[0]);
    toast(`${no} posted`);
    if (!buy) return async () => { const i = (await api('list_invoices', { side: 'sales', search: no }))[0]; if (i) printInvoice(i.id); };
  }, true);
}

// The orders a report names, e.g. those waiting for a bill. A list of orders holds the newest 500 only, so an older one is looked up.
export async function ordersIn(report, kind) {
  const nos = new Set((await api('report', { id: report })).rows.map((r) => r.doc_no)), list = (await api('list_orders', { kind })).filter((o) => nos.has(o.doc_no));
  for (const o of list) nos.delete(o.doc_no);
  for (const no of nos) list.push(...(await api('list_orders', { kind, search: no })).filter((o) => o.doc_no === no));
  return list;
}
async function chooseOrder(buy) {
  const list = await ordersIn(buy ? 'to_bill' : 'to_invoice', buy ? 'PO' : 'SO');
  if (!list.length) return toast(buy ? 'No received goods are waiting for a bill.' : 'No dispatched goods are waiting for an invoice.', true);
  const s = select(list.map((o) => [o.id, `${o.doc_no}: ${o.party_name}${o.party_ref ? ` (${o.party_ref})` : ''}`]));
  dialog(buy ? 'New purchase bill' : 'New sales invoice', fields(['Order', s, true]), 'Next', async () => () => invoiceDialog(byId(list, Number(s.value)), buy));
}

async function noteDialog(i, buy) {
  const { head, lines: all } = await api('invoice', { id: i.id }), lines = all.filter((l) => Number(l.returnable) > 0);
  if (!lines.length) return toast(`Everything on ${i.doc_no} has already been returned.`, true);
  // Only what came on this order can go back to its supplier.
  const came = buy ? (await Promise.all((await api('list_shipments', { kind: 'GRN', search: head.order_no })).filter((s) => s.order_no === head.order_no).map((s) => api('shipment_lines', { id: s.id })))).flat() : [];
  await Promise.all(lines.map(async (l) => { l.q = num('0'); l.q.ariaLabel = `Quantity for ${l.code}`; if (buy) l.lot = await lotPicker(l.item_id, 'Oldest from this order', came); }));
  const on = date(today()), reason = text(), stock = check(true);
  dialog(`${buy ? 'Debit note' : 'Credit note'} against ${i.doc_no}`, h('div', {}, fields(['Date', on], ['Reason', reason], [buy ? 'Send the goods back from stock' : 'Goods came back to stock (held until inspected)', stock, true]),
    Number(i.balance) < Number(i.total) ? note('Anything already paid for these goods goes back on account. Match it to another invoice under Receipts & Payments.') : null,
    grid(['Item', 'Can be returned', 'Quantity', ...(buy ? ['From lot'] : [])], lines.map((l) => h('tr', {}, h('td', {}, `${l.code}: ${l.name}`), h('td', { className: 'num' }, `${fmt(l.returnable)} ${l.uom}`), h('td', {}, l.q), buy ? h('td', {}, l.lot) : null)))), 'Post note', async () => {
    toast(`${await api('create_note', { id: i.id, date: on.value, reason: reason.value, move_stock: stock.checked, lines: lines.map((l) => ({ line_id: l.id, qty: dec(l.q), lot: l.lot?.lot() ?? null })) }, lines[0])} posted`);
  }, true);
}

function invoices(title, side) {
  const buy = side === 'purchase', main = buy ? 'PI' : 'SI', own = (i) => i.kind === main && i.status !== 'Cancelled';
  return listScreen({
    title, hint: 'Search number, name, reference or order', filter: 'status', load: (search) => api('list_invoices', { side, search }), empty: buy ? 'No bills yet.' : 'No invoices yet.',
    cols: [['doc_no', 'Number'], ['doc_date', 'Date'], ['party_name', buy ? 'Supplier' : 'Customer'], ['party_ref', buy ? 'Their number' : 'Against'], ['order_no', 'Order'], ['due_date', 'Due'], ['taxable', 'Taxable', 'money'], ['tax', 'GST', 'money'], ['total', 'Total', 'money'], ['balance', 'Balance', 'money'], ['status', 'Status', 'status']],
    detail: async (i) => [h('h3', {}, `Lines of ${i.doc_no}`), table([['code', 'Item'], ['name', 'Description'], ['hsn', 'HSN'], ['qty', 'Quantity', 'num'], ['rate', 'Rate', 'num'], ['disc_pct', 'Disc %', 'num'], ['taxable', 'Taxable', 'sum'], ['cgst', 'CGST', 'sum'], ['sgst', 'SGST', 'sum'], ['igst', 'IGST', 'sum']], (await api('invoice', { id: i.id })).lines)],
    actions: [{ label: buy ? 'New bill' : 'New invoice', free: true, primary: true, area: 'accounts', run: () => chooseOrder(buy) }, { label: 'Print', open: true, run: (i) => printInvoice(i.id) },
      { label: buy ? 'Pay' : 'Receive payment', area: 'accounts', when: (i) => own(i) && Number(i.balance) > 0, run: (i) => paymentDialog(buy ? 'S' : 'C', i) },
      { label: buy ? 'Debit note' : 'Credit note', area: 'accounts', when: own, run: (i) => noteDialog(i, buy) },
      { label: 'Cancel', area: 'accounts', when: own, run: (i) => ask('Cancel', `Cancel ${i.doc_no}? The number stays used and the entry is reversed.`, `Cancel ${i.doc_no}`, () => api('cancel_invoice', { id: i.id }, i)) }],
  });
}

export default {
  Items: items, Customers: parties('Customers', 'customer', 'C'), Suppliers: parties('Suppliers', 'supplier', 'S'),
  Quotations: orders('Quotations', 'QT'), 'Sales Orders': orders('Sales Orders', 'SO'), 'Purchase Orders': orders('Purchase Orders', 'PO'),
  'Goods Receipts': shipments('Goods Receipts', 'GRN'), Deliveries: shipments('Deliveries', 'DC'),
  'Sales Invoices': invoices('Sales Invoices', 'sales'), 'Purchase Bills': invoices('Purchase Bills', 'purchase'),
};
