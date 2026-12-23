// Printable documents. Each builds a page, previews it, and prints only that page.
import { $, api, btn, day, fmt, h, money, lotName, select } from './core.js';

export const STATES = { '01': 'Jammu and Kashmir', '02': 'Himachal Pradesh', '03': 'Punjab', '04': 'Chandigarh', '05': 'Uttarakhand', '06': 'Haryana', '07': 'Delhi', '08': 'Rajasthan', '09': 'Uttar Pradesh', 10: 'Bihar', 11: 'Sikkim',
  12: 'Arunachal Pradesh', 13: 'Nagaland', 14: 'Manipur', 15: 'Mizoram', 16: 'Tripura', 17: 'Meghalaya', 18: 'Assam', 19: 'West Bengal', 20: 'Jharkhand', 21: 'Odisha', 22: 'Chhattisgarh', 23: 'Madhya Pradesh', 24: 'Gujarat',
  26: 'Dadra and Nagar Haveli and Daman and Diu', 27: 'Maharashtra', 29: 'Karnataka', 30: 'Goa', 31: 'Lakshadweep', 32: 'Kerala', 33: 'Tamil Nadu', 34: 'Puducherry', 35: 'Andaman and Nicobar Islands', 36: 'Telangana', 37: 'Andhra Pradesh', 38: 'Ladakh', 97: 'Other Territory' };
export const stateList = () => [['', 'Not set'], ...Object.entries(STATES).sort(([a], [b]) => a.localeCompare(b)).map(([c, n]) => [c, `${c} ${n}`])];
const stateName = (c) => (c ? `${c} ${STATES[c] ?? ''}`.trim() : '');

// ---------- amount in words, Indian system ----------
const ONES = ['', 'One', 'Two', 'Three', 'Four', 'Five', 'Six', 'Seven', 'Eight', 'Nine', 'Ten', 'Eleven', 'Twelve', 'Thirteen', 'Fourteen', 'Fifteen', 'Sixteen', 'Seventeen', 'Eighteen', 'Nineteen'];
const TENS = ['', '', 'Twenty', 'Thirty', 'Forty', 'Fifty', 'Sixty', 'Seventy', 'Eighty', 'Ninety'];
function whole(n) {
  const out = [];
  for (const [size, name] of [[1e7, 'Crore'], [1e5, 'Lakh'], [1e3, 'Thousand'], [100, 'Hundred']]) {
    if (n >= size) { out.push(whole(Math.floor(n / size)), name); n %= size; }
  }
  if (n >= 20) { out.push(TENS[Math.floor(n / 10)]); n %= 10; }
  if (n) out.push(ONES[n]);
  return out.join(' ');
}
export function inWords(v) {
  const paise = Math.round(Math.abs(Number(v)) * 100), r = Math.floor(paise / 100), p = paise % 100;
  return `Rupees ${r ? whole(r) : 'Zero'}${p ? ` and ${whole(p)} Paise` : ''} Only`;
}

// ---------- page building ----------
const row = (l, v) => (v == null || v === '' ? null : h('tr', {}, h('th', {}, l), h('td', {}, day(String(v)))));
const facts = (...pairs) => h('table', { className: 'facts' }, h('tbody', {}, pairs.filter(Boolean).map(([l, v]) => row(l, v))));
const party = (label, p) => h('div', {}, h('div', { className: 'cap' }, label), h('b', {}, p.party_name), h('div', { className: 'pre' }, p.address ?? ''), p.gstin ? h('div', {}, 'GSTIN: ' + p.gstin) : null, p.state_code ? h('div', {}, 'State: ' + stateName(p.state_code)) : null,
  p.contact || p.phone ? h('div', {}, [p.contact, p.phone].filter(Boolean).join(', ')) : null);
// cols: [label, value(line), right?]
const lines = (cols, data) => h('table', { className: 'lines' }, h('thead', {}, h('tr', {}, h('th', {}, 'No.'), cols.map(([l, , r]) => h('th', { className: r ? 'num' : '' }, l)))),
  h('tbody', {}, data.map((d, i) => h('tr', {}, h('td', {}, i + 1), cols.map(([, f, r]) => h('td', { className: r ? 'num' : '' }, f(d) ?? ''))))));
const totals = (...list) => h('table', { className: 'totals' }, h('tbody', {}, list.filter(Boolean).map(([l, v, strong]) => h('tr', { className: strong ? 'strong' : '' }, h('th', {}, l), h('td', { className: 'num' }, money(v))))));
const block = (label, t) => (t ? h('div', { className: 'block' }, h('div', { className: 'cap' }, label), h('div', { className: 'pre' }, t)) : null);
// The three copies GST rules ask for when goods are sold or sent.
const INVOICE_COPIES = ['ORIGINAL FOR RECIPIENT', 'DUPLICATE FOR TRANSPORTER', 'TRIPLICATE FOR SUPPLIER'];
const CHALLAN_COPIES = ['ORIGINAL FOR CONSIGNEE', 'DUPLICATE FOR TRANSPORTER', 'TRIPLICATE FOR CONSIGNER'];
const signatory = (c) => h('span', {}, 'Authorised signatory', h('br'), `For ${c.company_name || 'us'}`);
const signs = (...names) => h('div', { className: 'signs' }, names.map((n) => h('div', {}, n)));
const pct = (v) => `${fmt(v)}%`;

// `what`: a title, or { title, copies, missing, company }.
async function page(what, name, ...body) {
  const { title, copies, missing = [], company } = typeof what === 'string' ? { title: what } : what;
  const c = company ?? (await api('settings')).values, mark = h('div', { className: 'copy' }, copies?.[0] ?? '');
  const sheet = h('article', { className: 'sheet' },
    h('header', {}, h('div', {}, h('h1', {}, c.company_name || 'Your company'), h('div', { className: 'pre' }, c.address), h('div', {}, [c.gstin && 'GSTIN: ' + c.gstin, c.state_code && 'State: ' + stateName(c.state_code)].filter(Boolean).join('  |  ')), h('div', {}, [c.phone, c.email].filter(Boolean).join('  |  '))), h('div', {}, h('h2', {}, title), mark)),
    typeof body[0] === 'function' ? body[0](c) : body);
  const which = copies && select([['', 'All 3 copies'], ...copies.map((x) => [x, x])], '');
  if (which) which.ariaLabel = 'Copies to print';
  const d = h('dialog', { className: 'preview' }, h('div', { className: 'foot' }, h('b', {}, name), which, btn('Close', () => d.close()), btn('Print or save as PDF', () => {
    const was = document.title;
    document.title = name.replace(/[^\w-]+/g, '_'); // becomes the suggested PDF file name
    $('print').replaceChildren(...(copies ? (which.value ? [which.value] : copies) : ['']).map((x) => { mark.textContent = x; return sheet.cloneNode(true); }));
    mark.textContent = copies?.[0] ?? '';
    window.print();
    document.title = was;
  }, 'primary')), missing.length ? h('p', { className: 'notice', role: 'alert' }, h('b', {}, 'GST rules ask for more on this document: '), missing.join('; '), '. Add these under Company, Customers or Items, then open it again.') : null, sheet);
  d.onclose = () => d.remove();
  document.body.append(d);
  d.showModal();
}

// ---------- documents ----------
export async function printOrder(o) {
  const [head, ls] = await Promise.all([api('order_doc', { id: o.id }), api('order_lines', { id: o.id })]);
  const po = head.kind === 'PO', title = { QT: 'Quotation', SO: 'Sales Order', PO: 'Purchase Order' }[head.kind];
  await page(title, head.doc_no, (c) => [
    h('div', { className: 'two' }, party(po ? 'Supplier' : 'Customer', head), facts([`${title} no.`, head.doc_no], ['Date', head.doc_date], [head.kind === 'QT' ? 'Valid until' : 'Delivery by', head.due_date], [po ? 'Your reference' : 'Customer reference', head.party_ref])), block('Deliver to', head.ship_to),
    lines([['Item', (l) => h('span', {}, h('b', {}, l.code), h('br'), l.name)], ['HSN', (l) => l.hsn], ['Quantity', (l) => `${fmt(l.qty)} ${l.uom}`, 1], ['Rate', (l) => fmt(l.rate), 1], ['Disc.', (l) => (Number(l.disc_pct) ? pct(l.disc_pct) : ''), 1], ['GST', (l) => pct(l.gst_rate), 1], ['Amount', (l) => money(l.amount), 1]], ls),
    totals(['Amount before GST', o.amount], ['GST', o.total - o.amount], ['Total', o.total, true]),
    block('Amount in words', inWords(o.total)), block('Remarks', head.remarks), signs(po ? 'Supplier acceptance' : 'Customer acceptance', signatory(c))]);
}

export async function printShipment(s) {
  const [head, ls] = await Promise.all([api('order_doc', { id: s.order_id }), api('shipment_lines', { id: s.id })]);
  const inward = s.doc_no.startsWith('GRN'), taxable = ls.reduce((t, l) => t + Number(l.value), 0), tax = ls.reduce((t, l) => t + (Number(l.value) * Number(l.gst_rate)) / 100, 0);
  await page(inward ? 'Goods Receipt Note' : { title: 'Delivery Challan', copies: CHALLAN_COPIES }, s.doc_no, (c) => [
    h('div', { className: 'two' }, party(inward ? 'Received from' : 'Deliver to', head), facts([inward ? 'GRN no.' : 'Challan no.', s.doc_no], ['Date', s.doc_date], [inward ? 'Our order' : 'Sales order', s.order_no], [inward ? 'Supplier challan' : 'Customer reference', inward ? s.party_ref : head.party_ref], ['Transport', s.transport], ['Place of supply', inward ? '' : stateName(head.state_code || c.state_code)])), inward ? null : block('Delivery address', head.ship_to),
    lines([['Item', (l) => h('span', {}, h('b', {}, l.code), h('br'), l.name)], ['HSN', (l) => l.hsn], ['Heat / lot', (l) => lotName(l.lot_no)], ['Quantity', (l) => `${fmt(l.qty)} ${l.uom}`, 1], ...(inward ? [] : [['Taxable value', (l) => money(l.value), 1], ['GST', (l) => pct(l.gst_rate), 1]])], ls),
    inward ? null : totals(['Taxable value', taxable], ...(head.state_code && head.state_code !== c.state_code ? [['IGST', tax]] : [['CGST', tax / 2], ['SGST', tax / 2]]), ['Value of goods with GST', taxable + tax, true]),
    block('Remarks', s.remarks), inward ? signs('Received by', 'Checked by') : signs('Received in good condition', signatory(c))]);
}

export async function printInvoice(id) {
  const { head: i, lines: ls, company, missing } = await api('invoice', { id });
  const title = { SI: 'Tax Invoice', PI: 'Purchase Bill', CN: 'Credit Note', DN: 'Debit Note' }[i.kind], inter = Number(i.igst) > 0, sale = i.kind === 'SI';
  await page({ title: i.status === 'Cancelled' ? `${title} (CANCELLED)` : title, copies: sale ? INVOICE_COPIES : undefined, missing, company }, i.doc_no, (c) => [
    h('div', { className: 'two' }, party(['SI', 'CN'].includes(i.kind) ? 'Bill to' : 'Supplier', i), facts([`${title} no.`, i.doc_no], ['Date', i.doc_date], sale || i.kind === 'PI' ? ['Due date', i.due_date] : null, [{ PI: "Supplier's bill no.", CN: 'Against invoice', DN: 'Against bill' }[i.kind] ?? '', i.party_ref], ['Dated', i.against_date],
      ['Order', i.order_no], ['Customer reference', sale ? i.order_ref : ''], ['Place of supply', stateName(i.pos)], ['Tax payable on reverse charge', sale ? 'No' : ''])), sale ? block('Delivery address', i.ship_to) : null,
    lines([['Item', (l) => h('span', {}, h('b', {}, l.code), h('br'), l.name)], ['HSN', (l) => l.hsn], ['Quantity', (l) => `${fmt(l.qty)} ${l.uom}`, 1], ['Rate', (l) => fmt(l.rate), 1], ['Disc.', (l) => (Number(l.disc_pct) ? pct(l.disc_pct) : ''), 1], ['Taxable', (l) => money(l.taxable), 1],
      ...(inter ? [['IGST', (l) => h('span', {}, money(l.igst), h('br'), pct(l.gst_rate)), 1]] : [['CGST', (l) => h('span', {}, money(l.cgst), h('br'), pct(l.gst_rate / 2)), 1], ['SGST', (l) => h('span', {}, money(l.sgst), h('br'), pct(l.gst_rate / 2)), 1]])], ls),
    totals(['Taxable value', i.taxable], ...(inter ? [['IGST', i.igst]] : [['CGST', i.cgst], ['SGST', i.sgst]]), Number(i.round_off) ? ['Round off', i.round_off] : null, ['Total', i.total, true]),
    block('Amount in words', inWords(i.total)), block(sale || i.kind === 'PI' ? 'Remarks' : 'Reason', i.remarks), sale ? block('Bank details', c.bank_details) : null, sale ? block('Terms', c.invoice_terms) : null, signs(signatory(c))]);
}

export async function printPayment(p) {
  const inward = p.kind === 'RC';
  await page(inward ? 'Receipt Voucher' : 'Payment Voucher', p.doc_no, facts(['Number', p.doc_no], ['Date', p.doc_date], [inward ? 'Received from' : 'Paid to', p.party_name], ['Through', p.account], ['Reference', p.ref], ['Remarks', p.remarks]),
    totals(['Amount', p.amount, true]), block('Amount in words', inWords(p.amount)), signs(inward ? 'Received by' : 'Receiver', 'Authorised by'));
}

export async function printJobCard(w) {
  const [mats, ops, mv] = await Promise.all([api('wo_materials', { id: w.id }), api('wo_operations', { id: w.id }), api('wo_moves', { wo_no: w.wo_no })]);
  const lots = (m) => [...new Set(mv.filter((x) => x.ref_type === 'ISSUE' && x.item_id === m.item_id).map((x) => lotName(x.lot_no)))].join(', ');
  await page('Job Card', w.wo_no, h('div', { className: 'two' }, facts(['Item', `${w.code}: ${w.name}`], ['Quantity', `${fmt(w.qty)} ${w.uom}`], ['Output lot', w.out_lot]), facts(['Work order', w.wo_no], ['Date', w.wo_date], ['Due', w.due_date], ['Sales order', w.so_no], ['Remarks', w.remarks])),
    h('h3', {}, 'Material'), lines([['Material', (m) => `${m.code}: ${m.name}`], ['Required', (m) => `${fmt(m.required_qty)} ${m.uom}`, 1], ['Issued', (m) => fmt(m.issued_qty), 1], ['Heat / lot', lots]], mats),
    ops.length ? [h('h3', {}, 'Operations'), h('div', { className: 'write' }, lines([['Operation', (o) => `${o.seq} ${o.operation}`], ['Work centre', (o) => o.work_center], ['Setup min', (o) => fmt(o.setup_min), 1], ['Min per piece', (o) => fmt(o.run_min), 1], ['Good', () => ''], ['Scrap', () => ''], ['Operator and date', () => '']], ops))] : null, signs('Issued by', 'Supervisor'));
}

export async function printCertificate(s) {
  const { head: hd, lots } = await api('certificate', { id: s.id });
  const missing = lots.filter((l) => l.needs_qc && !l.inspected);
  await page('Certificate of Conformance', 'CoC-' + hd.doc_no, (c) => [
    h('div', { className: 'two' }, party('Customer', hd), facts(['Delivery challan', hd.doc_no], ['Date', hd.doc_date], ['Sales order', hd.order_no], ['Customer reference', hd.order_ref])),
    lots.map((l) => h('section', { className: 'lot' }, h('h3', {}, `${l.code}: ${l.name}`), facts(['Lot', l.lot], ['Quantity', `${fmt(l.qty)} ${l.uom}`], ['Drawing / standard', l.spec], ['Material', l.heats.length ? '' : 'No material receipt recorded']),
      l.heats.length ? h('ul', {}, l.heats.map((x) => h('li', {}, x))) : null,
      l.checks.length ? lines([['Characteristic', (x) => x.name], ['Requirement', (x) => x.spec], ['Result', (x) => x.value], ['Status', (x) => x.result], ['Inspection', (x) => x.doc_no]], l.checks) : h('p', {}, 'No inspection results recorded for this lot.'))),
    missing.length ? h('p', { className: 'err' }, `Not complete: no accepted inspection for ${missing.map((l) => l.lot).join(', ')}. Do not send this certificate yet.`)
      : h('p', {}, 'We certify that the items listed above were made and inspected as recorded here and conform to the stated drawing, standard and order requirements.'),
    block('Quality system', c.quality_system), signs('Prepared by', 'Quality manager')]);
}

export async function printPayslip(p, month) {
  await page('Payslip', `Payslip-${month}-${p.code}`, h('div', { className: 'two' }, facts(['Employee', `${p.code}: ${p.name}`], ['Designation', p.designation]), facts(['Month', month], ['Days in month', p.days], ['Paid days', fmt(p.paid_days)])),
    totals(['Gross pay', p.gross], ['Less: deductions', p.deductions], ['Net pay', p.net, true]), block('Net pay in words', inWords(p.net)), signs('Employee', 'Authorised by'));
}

export async function printReport(r, what, tableNode) {
  await page(r.title, r.title, what ? h('p', {}, h('b', {}, what)) : '', h('p', {}, r.subtitle.split(' ').map(day).join(' ')), h('div', { className: 'report' }, tableNode));
}
