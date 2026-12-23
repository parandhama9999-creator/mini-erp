// Stock, planning, bills of material, routings, work orders, quality, traceability.
import { api, app, ask, btn, can, check, chip, date, day, dec, dialog, fields, fmt, grid, guard, h, listScreen, lotName, lotPicker, note, num, optDec, perItem, picker, select, table, tabs, text, toast, today } from './core.js';
import { printJobCard } from './print.js';
import { orderForm } from './trade.js';

const itemOpts = (items) => items.map((i) => [i.id, `${i.code}: ${i.name}`]);
const MOVE = { GRN: 'Received', DISPATCH: 'Dispatched', ISSUE: 'Issued', PROD: 'Produced', OPEN: 'Opening', ADJ: 'Adjusted', REJECT: 'Rejected', SRET: 'Customer return', PRET: 'Supplier return' };
const named = (list) => list.map((m) => ({ ...m, type: MOVE[m.ref_type] ?? m.ref_type }));
const MOVES = [['move_date', 'Date'], ['type', 'Type'], ['ref_no', 'Reference'], ['qty', 'Quantity', 'signed'], ['lot_no', 'Lot', 'lot'], ['value', 'Value', 'money'], ['remarks', 'Remarks']];

// ---------- stock ----------
let traceTarget = {};
export const trace = (item, lot, direction) => { traceTarget = { item, lot, direction }; app.go('Traceability'); };

async function adjustDialog(it) {
  const items = await api('list_items'), item = picker(itemOpts(items), it?.id), dir = select([['+', 'Add stock'], ['-', 'Remove stock']]), qty = num(), slot = h('div'), reason = text('', { placeholder: 'Physical count, damage, sample' });
  let lot;
  const swap = guard(async () => {
    lot = dir.value === '+' || !item.id_() ? text('', { placeholder: 'Lot or heat number' }) : await lotPicker(item.id_());
    lot.ariaLabel = 'Lot'; slot.replaceChildren(lot);
  });
  item.input.oninput = dir.onchange = swap;
  await swap();
  dialog('Adjust stock', fields(['Item', item], ['Action', dir], ['Quantity', qty], ['Lot', slot], ['Reason', reason, true]), 'Post adjustment', async () => {
    const q = dec(qty), out = dir.value === '-';
    if (!item.id_()) throw 'Choose an item from the list.';
    if (q.startsWith('-')) throw 'Enter a positive quantity and choose Add or Remove.';
    await api('adjust_stock', { id: item.id_(), qty: out ? '-' + q : q, reason: reason.value, lot: out ? lot.lot() : lot.value });
    toast('Stock adjusted');
  });
}
async function openingDialog(it) {
  const items = await api('list_items'), item = picker(itemOpts(items), it?.id), qty = num(), rate = num(it ? items.find((i) => i.id === it.id)?.cost_price : '0'), lot = text();
  item.input.oninput = () => { const i = items.find((x) => x.id === item.id_()); if (i) rate.value = i.cost_price; };
  dialog('Opening stock', h('div', {}, note('For stock you already had when you started using this app.'), fields(['Item', item], ['Quantity', qty], ['Cost per unit', rate], ['Lot or heat number', lot])), 'Post opening stock', async () => {
    if (!item.id_()) throw 'Choose an item from the list.';
    await api('opening_stock', { id: item.id_(), qty: dec(qty), rate: dec(rate), lot: lot.value });
    toast('Opening stock posted');
  });
}
const stock = listScreen({
  title: 'Stock', hint: 'Search code, description or category', filter: 'category', load: (search) => api('stock_position', { search }),
  cols: [['code', 'Item'], ['name', 'Description'], ['category', 'Category'], ['on_hand', 'In stock', 'num'], ['uom', 'Unit'], ['on_hold', 'On hold', 'num'], ['reserved', 'For sales orders', 'num'], ['on_order', 'On order', 'num'], ['reorder_level', 'Reorder at', 'num'], ['value', 'Value', 'sum']],
  mark: (r) => (Number(r.on_hand) < Number(r.reorder_level) ? 'low' : ''),
  detail: (it) => tabs('Stock', {
    Lots: async () => table([['lot_no', 'Lot', 'lot'], ['qty', 'In stock', 'num'], ['first_date', 'Since'], ['', 'State', (l) => chip(l.on_hold ? 'On hold' : 'Released')],
      ['', '', (l) => h('span', { className: 'rowbtns' }, btn('Source', () => trace(it.id, l.lot_no, 'back')), btn('Used in', () => trace(it.id, l.lot_no, 'forward')), can('quality') && !l.on_hold ? btn('Put on hold', () => {
        const why = text();
        dialog(`Hold ${it.code}, lot ${lotName(l.lot_no)}`, fields(['Reason', why, true]), 'Put on hold', () => api('hold_lot', { id: it.id, lot: l.lot_no, reason: why.value }));
      }) : null)]], await api('lot_balances', { id: it.id }), { empty: 'No stock.' }),
    Movements: async () => table(MOVES, named(await api('ledger', { id: it.id })), { empty: 'No movements yet.' }),
  }),
  actions: [{ label: 'Adjust stock', free: true, primary: true, area: 'stores', run: adjustDialog }, { label: 'Opening stock', free: true, area: 'stores', run: openingDialog }],
});
const ledger = listScreen({ title: 'Stock Ledger', hint: 'Search item, lot, reference or remarks', filter: 'type', local: true, load: async () => named(await api('ledger')), cols: [['move_date', 'Date'], ['code', 'Item'], ['name', 'Description'], ...MOVES.slice(1)], empty: 'No movements yet.' });

// ---------- planning ----------
const planning = listScreen({
  title: 'Planning', hint: 'Search item', filter: 'action', local: true, load: () => api('plan'), empty: 'Nothing to make or buy. Stock, open orders and work orders cover all demand.',
  cols: [['action', 'Action'], ['code', 'Item'], ['name', 'Description'], ['demand', 'Needed', 'num'], ['reorder_level', 'Reorder level', 'num'], ['on_hand', 'In stock', 'num'], ['incoming', 'On the way', 'num'], ['suggest', 'Make or buy', 'num'], ['uom', 'Unit']],
  actions: [{ label: 'Create work order', area: 'production', when: (r) => r.action === 'Make', open: true, run: (r) => woForm(r.id, r.suggest) },
    { label: 'Create purchase order', area: 'purchase', when: (r) => r.action === 'Buy', open: true, run: async (r) => {
      const [plan, items] = await Promise.all([api('plan'), api('list_items')]);
      // Everything else to buy from the same preferred supplier goes on the same order.
      const same = plan.filter((p) => p.action === 'Buy' && (p.id === r.id || (r.supplier_id && p.supplier_id === r.supplier_id)));
      await orderForm('PO', { party_id: r.supplier_id, lines: same.map((p) => { const i = items.find((x) => x.id === p.id); return { item_id: p.id, qty: p.suggest, rate: i.cost_price, gst_rate: i.gst_rate }; }) });
    } }],
});

// ---------- what an item is made of, how, and what is checked ----------
const bom = perItem({
  title: 'Bills of Material', area: 'production', one: 'component', load: (id) => api('bom', { id }), flag: () => api('bom_parents'), empty: 'No components. Add one to make this item producible.',
  cols: (it) => [['code', 'Component'], ['name', 'Description'], ['qty_per', `Per 1 ${it.uom}`, 'num'], ['uom', 'Unit']], del: (l) => api('delete_bom_line', { id: l.id }, l),
  edit: async (it, l, lines) => {
    const items = (await api('list_items')).filter((i) => i.id !== it.id), comp = picker(itemOpts(items), l?.component_id), qty = num(l?.qty_per);
    comp.input.disabled = !!l;
    dialog(l ? `Change ${l.code}` : `Add component to ${it.code}`, fields(['Component', comp, true], [`Quantity per 1 ${it.uom}`, qty]), 'Save', () => {
      if (!comp.id_()) throw 'Choose a component from the list.';
      return api('save_bom_line', { parent_id: it.id, component_id: comp.id_(), qty_per: dec(qty) }, lines);
    });
  },
});
const routing = perItem({
  title: 'Routings', area: 'production', one: 'operation', load: (id) => api('routing', { id }), empty: 'No operations. Work orders for this item then have no job cards.',
  cols: () => [['seq', 'No.', 'num'], ['operation', 'Operation'], ['work_center', 'Work centre'], ['setup_min', 'Setup (min)', 'num'], ['run_min', 'Per piece (min)', 'num']], del: (l) => api('delete_routing_line', { id: l.id }, l),
  edit: async (it, l, lines) => {
    const wc = await api('options', { table: 'work_centers' });
    if (!wc.length) return toast('Create a work centre first.', true);
    const next = l ? l.seq : Math.max(0, ...lines.map((x) => x.seq)) + 10;
    const seq = num(next), op = text(l?.operation), c = select(wc.map((w) => [w.id, w.label]), l?.work_center_id), setup = num(l?.setup_min), run = num(l?.run_min);
    dialog(l ? 'Change operation' : `Add operation to ${it.code}`, fields(['Number', seq], ['Operation', op], ['Work centre', c], ['Setup time (minutes)', setup], ['Time per piece (minutes)', run]), 'Save', () =>
      api('save_routing_line', { id: l?.id ?? 0, item_id: it.id, seq: Number(dec(seq)), operation: op.value, work_center_id: Number(c.value), setup_min: dec(setup), run_min: dec(run) }, lines));
  },
});
const plans = perItem({
  title: 'Inspection Plans', area: 'quality', one: 'check', load: (id) => api('quality_plan', { id }), empty: 'No checks defined. Inspections of this item then only need quantities.',
  cols: () => [['name', 'Characteristic'], ['spec', 'Requirement'], ['lower', 'Min', 'num'], ['upper', 'Max', 'num'], ['method', 'Method']], del: (l) => api('delete_plan_line', { id: l.id }, l),
  edit: (it, l, lines) => {
    const name = text(l?.name), spec = text(l?.spec), lo = num(l?.lower ?? ''), hi = num(l?.upper ?? ''), method = text(l?.method);
    dialog(l ? 'Change check' : `Add check to ${it.code}`, h('div', {}, fields(['Characteristic', name], ['Requirement', spec], ['Lower limit', lo], ['Upper limit', hi], ['Method or gauge', method]), note('With a limit, the measured number decides pass or fail. Without limits, the inspector decides.')), 'Save', () =>
      api('save_plan_line', { id: l?.id ?? 0, item_id: it.id, name: name.value, spec: spec.value, lower: optDec(lo), upper: optDec(hi), method: method.value }, lines));
  },
});

// ---------- work orders ----------
async function woForm(itemId, qtyValue) {
  const [items, parents, sos] = await Promise.all([api('list_items'), api('bom_parents'), api('list_orders', { kind: 'SO' })]);
  const makes = items.filter((i) => parents.includes(i.id));
  if (!makes.length) return toast('Define a bill of material first.', true);
  const item = picker(itemOpts(makes), itemId), qty = num(qtyValue), due = date(), lot = text('', { placeholder: 'Blank: use the work order number' }), remarks = text();
  const so = select([['', 'None'], ...sos.filter((o) => ['Open', 'Partial'].includes(o.status)).map((o) => [o.id, `${o.doc_no}: ${o.party_name}`])]);
  dialog('New work order', fields(['Item to make', item], ['Quantity', qty], ['Due date', due], ['For sales order', so], ['Output lot number', lot], ['Remarks', remarks]), 'Create work order', async () => {
    if (!item.id_()) throw 'Choose an item that has a bill of material.';
    const no = await api('create_wo', { wo: { item_id: item.id_(), qty: dec(qty), so_id: so.value ? Number(so.value) : null, due_date: due.value, out_lot: lot.value, remarks: remarks.value } });
    toast(`${no} created`);
    return () => app.go('Work Orders', null, no);
  });
}
async function issueDialog(w) {
  const mats = await api('wo_materials', { id: w.id });
  await Promise.all(mats.map(async (m) => { m.input = num(m.pending); m.input.ariaLabel = `Quantity for ${m.code}`; m.lot = await lotPicker(m.item_id); }));
  const extra = check(), remarks = text();
  dialog(`Issue material: ${w.wo_no}`, h('div', {}, grid(['Material', 'Still needed', 'In stock', 'Issue now', 'From lot'], mats.map((m) => h('tr', {}, h('td', {}, `${m.code} (${m.uom})`), h('td', { className: 'num' }, fmt(m.pending)), h('td', { className: 'num' }, fmt(m.on_hand)), h('td', {}, m.input), h('td', {}, m.lot)))),
    h('br'), fields(['Allow more than the bill of material (to replace scrap)', extra, true], ['Remarks', remarks, true])), 'Issue material', async () => {
    await api('issue_materials', { id: w.id, allow_extra: extra.checked, remarks: remarks.value, lines: mats.map((m) => ({ material_id: m.id, qty: dec(m.input), lot: m.lot.lot() })) }, mats[0]);
    toast('Material issued');
  }, true);
}
async function returnDialog(w) {
  const [mats, mv] = await Promise.all([api('wo_materials', { id: w.id }), api('wo_moves', { wo_no: w.wo_no })]);
  const out = {};
  for (const m of mv.filter((x) => x.ref_type === 'ISSUE')) { const k = JSON.stringify([m.item_id, m.lot_no]); out[k] = (out[k] ?? 0) - Number(m.qty); }
  const lots = Object.entries(out).filter(([, q]) => q > 1e-9).map(([k, q]) => { const [item, lot] = JSON.parse(k); return { mat: mats.find((m) => m.item_id === item), lot, q }; });
  if (!lots.length) return toast('No material is out on this work order.', true);
  const s = select(lots.map((l, i) => [i, `${l.mat.code}, lot ${lotName(l.lot)}: ${fmt(l.q)} ${l.mat.uom} issued`])), qty = num();
  dialog(`Return material: ${w.wo_no}`, fields(['Material and lot', s, true], ['Quantity back to stores', qty]), 'Return to stores', () => api('return_material', { id: w.id, material_id: lots[s.value].mat.id, lot: lots[s.value].lot, qty: dec(qty) }, mats[0]));
}
function jobDialog(w, o) {
  const good = num(), scrap = num(), min = num(), who = text('', { placeholder: 'Blank: you' }), remarks = text();
  dialog(`${w.wo_no}: ${o.seq} ${o.operation}`, h('div', {}, note(`Good so far ${fmt(o.good)}, scrap ${fmt(o.scrap)}.`), fields(['Good pieces', good], ['Scrap pieces', scrap], ['Minutes worked', min], ['Operator', who], ['Remarks', remarks])), 'Log work', () =>
    api('log_job', { op_id: o.id, good: dec(good), scrap: dec(scrap), minutes: dec(min), operator: who.value, remarks: remarks.value }));
}
const running = (w) => ['Open', 'In progress'].includes(w.status);
const workOrders = listScreen({
  title: 'Work Orders', hint: 'Search number, item, lot or status', filter: 'status', load: (search) => api('list_wos', { search }), empty: 'No work orders yet.',
  cols: [['wo_no', 'Number'], ['wo_date', 'Date'], ['due_date', 'Due'], ['code', 'Item'], ['name', 'Description'], ['qty', 'Planned', 'num'], ['produced_qty', 'Good', 'num'], ['total_scrap', 'Scrap', 'num'], ['status', 'Status', 'status'], ['out_lot', 'Output lot'], ['so_no', 'Sales order']],
  detail: (w) => tabs('Work Orders', {
    Materials: async () => table([['code', 'Material'], ['name', 'Description'], ['required_qty', 'Required', 'num'], ['issued_qty', 'Issued', 'num'], ['pending', 'Still needed', 'num'], ['on_hand', 'In stock', 'num'], ['uom', 'Unit']], await api('wo_materials', { id: w.id })),
    Operations: async () => table([['seq', 'No.', 'num'], ['operation', 'Operation'], ['work_center', 'Work centre'], ['setup_min', 'Setup (min)', 'num'], ['run_min', 'Per piece (min)', 'num'], ['good', 'Good', 'num'], ['scrap', 'Scrap', 'num'], ['minutes', 'Minutes used', 'num'],
      ...(can('production') && running(w) ? [['', '', (o) => h('span', { className: 'rowbtns' }, btn('Log work', () => jobDialog(w, o)))]] : [])], await api('wo_operations', { id: w.id }), { empty: 'This item has no routing, so there are no job cards.' }),
    'Issues and output': async () => table([['code', 'Item'], ...MOVES], named(await api('wo_moves', { wo_no: w.wo_no })), { empty: 'Nothing issued yet.' }),
  }),
  mark: (w) => (running(w) && w.due_date && w.due_date < today() ? 'low' : ''),
  actions: [{ label: 'New work order', free: true, primary: true, area: 'production', run: () => woForm() }, { label: 'Issue material', area: 'stores', when: running, run: issueDialog }, { label: 'Return material', area: 'stores', when: (w) => w.status === 'In progress', run: returnDialog },
    { label: 'Report output', area: 'production', when: running, run: (w) => {
      const good = num(), scrap = num(), remarks = text();
      dialog(`Report output: ${w.wo_no}`, h('div', {}, note(`Planned ${fmt(w.qty)}, good so far ${fmt(w.produced_qty)}, scrap ${fmt(w.total_scrap)}. Good pieces go into lot ${w.out_lot}.`), fields(['Good quantity', good], ['Scrap not already logged on job cards', scrap], ['Remarks', remarks, true])), 'Post output', async () => {
        toast(`${w.wo_no}: ${await api('report_production', { id: w.id, good: dec(good), scrap: dec(scrap), remarks: remarks.value }, w)}`);
      });
    } }, { label: 'Print job card', open: true, run: printJobCard },
    { label: 'Close early', area: 'production', when: (w) => w.status === 'In progress', run: (w) => ask('Close work order', `Close ${w.wo_no} with ${fmt(w.produced_qty)} of ${fmt(w.qty)} made? Return unused material first: whatever is still on the shop floor is written off as a loss.`, 'Close work order', () => api('close_wo', { id: w.id }, w)) },
    { label: 'Cancel', area: 'production', when: (w) => w.status === 'Open', run: (w) => ask('Cancel work order', `Cancel ${w.wo_no}?`, 'Cancel work order', () => api('cancel_wo', { id: w.id }, w)) }],
});

// ---------- inspections ----------
async function inspectDialog(q) {
  const plan = await api('quality_plan', { id: q.item_id }), ok = num(q.qty), bad = num('0'), remarks = text();
  for (const p of plan) {
    p.limits = p.lower != null || p.upper != null;
    p.v = p.limits ? num('') : text(); p.v.ariaLabel = p.name;
    p.pass = p.limits ? h('span') : select([['1', 'Pass'], ['0', 'Fail']]);
    if (p.limits) p.v.oninput = () => { const n = Number(dec(p.v)); p.pass.replaceChildren(p.v.value.trim() ? chip(Number.isFinite(n) && (p.lower == null || n >= Number(p.lower)) && (p.upper == null || n <= Number(p.upper)) ? 'Pass' : 'Fail') : ''); };
    else p.pass.ariaLabel = `Verdict for ${p.name}`;
  }
  bad.oninput = () => { const n = Number(q.qty) - Number(dec(bad)); if (n >= 0) ok.value = String(Math.round(n * 1e6) / 1e6); };
  dialog(`${q.doc_no}: ${q.code}, lot ${lotName(q.lot_no)}`, h('div', {}, plan.length ? grid(['Characteristic', 'Requirement', 'Min', 'Max', 'Method', 'Result', ''], plan.map((p) => h('tr', {}, h('td', {}, p.name), h('td', {}, p.spec), h('td', { className: 'num' }, p.lower == null ? '' : fmt(p.lower)), h('td', { className: 'num' }, p.upper == null ? '' : fmt(p.upper)), h('td', {}, p.method), h('td', {}, p.v), h('td', {}, p.pass)))) : note('No inspection plan for this item, so only quantities are recorded.'),
    h('br'), fields([`Accepted (${q.uom})`, ok], [`Rejected (${q.uom})`, bad], ['Remarks, or the reason for a rejection or concession', remarks, true])), 'Complete inspection', async () => {
    const st = await api('complete_inspection', { id: q.id, accepted: dec(ok), rejected: dec(bad), remarks: remarks.value, results: plan.map((p) => ({ name: p.name, value: p.v.value, ok: p.limits || p.pass.value === '1' })) }, q);
    toast(`${q.doc_no}: ${st}`);
  }, true);
}
const inspections = listScreen({
  title: 'Inspections', hint: 'Search number, item, lot or reference', filter: 'status', load: (search) => api('list_inspections', { search }), empty: 'No inspections yet. They are created for items marked "hold until inspected".',
  cols: [['doc_no', 'Number'], ['created', 'Date'], ['stage', 'Stage'], ['code', 'Item'], ['name', 'Description'], ['lot_no', 'Lot', 'lot'], ['qty', 'Quantity', 'num'], ['ref_no', 'Reference'], ['status', 'Status', 'status'], ['accepted', 'Accepted', 'num'], ['rejected', 'Rejected', 'num'], ['inspector', 'Inspector'], ['remarks', 'Remarks']],
  detail: async (q) => (q.status === 'Pending' ? note('This lot is on hold until the inspection is completed.') : table([['name', 'Characteristic'], ['spec', 'Requirement'], ['value', 'Result'], ['result', 'Verdict', 'status']], await api('inspection_results', { id: q.id }), { empty: 'No measurements were recorded.' })),
  actions: [{ label: 'Inspect', primary: true, open: true, area: 'quality', when: (q) => q.status === 'Pending', run: inspectDialog }],
});

// ---------- traceability ----------
async function traceScreen(root) {
  const items = await api('list_items');
  if (!items.length) return root.append(note('Create an item first.'));
  const t = traceTarget, item = picker(itemOpts(items), t.item ?? items[0].id), lot = h('select', { ariaLabel: 'Lot' }), dir = select([['back', 'Where did it come from?'], ['forward', 'Where did it go?']], t.direction), out = h('div', { className: 'tree panel' });
  let lots = [];
  const TAG = { lot: 'Lot', wo: 'Work order', grn: 'Received', dispatch: 'Dispatched', adj: 'Adjusted', ret: 'Returned', rej: 'Rejected', info: 'Note' };
  const node = (n) => h('li', {}, h('span', { className: 'tag ' + n.kind }, TAG[n.kind] ?? n.kind), n.text.replace(/\b\d{4}-\d\d-\d\d\b/g, day), n.children.length ? h('ul', {}, n.children.map(node)) : null);
  const run = guard(async () => {
    if (!lots.length) return out.replaceChildren(note('This item has no lots yet.'));
    traceTarget = { item: item.id_(), lot: lots[lot.value].lot_no, direction: dir.value };
    out.replaceChildren(h('ul', {}, node(await api('trace', { id: traceTarget.item, lot: traceTarget.lot, direction: dir.value }))));
  });
  const loadLots = guard(async (want) => {
    if (!item.id_()) return;
    lots = await api('lot_balances', { id: item.id_(), all: true });
    lot.replaceChildren(...lots.map((l, i) => h('option', { value: i }, lotName(l.lot_no))));
    const i = lots.findIndex((l) => l.lot_no === want);
    if (i >= 0) lot.value = i;
    await run();
  });
  item.input.oninput = () => loadLots(); lot.onchange = dir.onchange = run;
  item.input.ariaLabel = 'Item'; dir.ariaLabel = 'Direction';
  root.append(h('div', { className: 'bar trace' }, item, lot, dir), out);
  await loadLots(t.lot);
}

export default { Stock: stock, 'Stock Ledger': ledger, Planning: planning, Traceability: traceScreen, 'Bills of Material': bom, Routings: routing, 'Work Orders': workOrders, Inspections: inspections, 'Inspection Plans': plans };
