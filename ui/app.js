// The frame around the screens: sign-in, navigation, search and the dashboard.
import { $, api, app, btn, canRead, check, dialog, fields, filters, guard, h, money, note, searches, sel, table, text, toast } from './core.js';
import trade from './trade.js';
import plant, { trace } from './plant.js';
import office, { companyFields, registerScreens } from './office.js';

const MENU = {
  Sales: ['Leads', 'Customers', 'Quotations', 'Sales Orders', 'Deliveries', 'Sales Invoices'],
  Purchase: ['Suppliers', 'Purchase Orders', 'Goods Receipts', 'Purchase Bills'],
  Inventory: ['Items', 'Stock', 'Stock Ledger', 'Planning', 'Traceability'],
  Production: ['Work Orders', 'Bills of Material', 'Routings', 'Work Centres', 'Maintenance'],
  Quality: ['Inspections', 'Inspection Plans', 'Non-conformance', 'Gauges & Calibration'],
  Accounts: ['Receipts & Payments', 'Day Book', 'Chart of Accounts', 'Fixed Assets'],
  People: ['Employees', 'Attendance', 'Payroll'],
  Admin: ['Company', 'Users', 'Audit Log'],
};
// Screens whose data is private to an area.
const PRIVATE = { accounts: ['Sales Invoices', 'Purchase Bills', ...MENU.Accounts], hr: MENU.People, admin: MENU.Admin };
const allowed = (name) => Object.entries(PRIVATE).every(([a, list]) => !list.includes(name) || canRead(a));

let SCREENS = {}, current = 'Dashboard', turn = 0;

// ---------- dashboard ----------
function svg(tag, props, ...kids) {
  const e = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [k, v] of Object.entries(props)) e.setAttribute(k, v);
  e.append(...kids);
  return e;
}
const short = (v) => Number(v).toLocaleString('en-IN', { notation: 'compact', maximumFractionDigits: 2 });
const rupees = (v) => Number(v).toLocaleString('en-IN', { style: 'currency', currency: 'INR', notation: 'compact', maximumFractionDigits: 2 });
function salesChart(rows) {
  const W = 760, H = 220, L = 52, B = 26, T = 12, vals = rows.map((r) => Number(r.amount)), name = (m) => new Date(m + '-15').toLocaleDateString('en-IN', { month: 'short', year: '2-digit' });
  // Round the top of the scale to 1, 2 or 5 times a power of ten per step.
  const raw = Math.max(...vals, 1) / 4, p = 10 ** Math.floor(Math.log10(raw)), step = [1, 2, 5, 10].find((n) => n * p >= raw) * p;
  const lo = Math.min(0, Math.floor(Math.min(...vals) / step)) * step, hi = Math.max(step, Math.ceil(Math.max(...vals) / step) * step), y = (v) => T + ((hi - v) / (hi - lo)) * (H - T - B);
  const band = (W - L) / rows.length, bw = Math.min(24, band * 0.6), tip = h('div', { className: 'tip', hidden: true }), g = svg('svg', { viewBox: `0 0 ${W} ${H}`, role: 'img', 'aria-label': 'Net sales by month, last 12 months' });
  for (let v = lo; v <= hi + step / 2; v += step) g.append(svg('line', { x1: L, x2: W, y1: y(v), y2: y(v), class: Math.abs(v) < step / 2 ? 'base' : 'gridline' }), svg('text', { x: L - 8, y: y(v) + 4, 'text-anchor': 'end' }, short(v)));
  rows.forEach((r, i) => {
    const x = L + band * i + (band - bw) / 2, v = vals[i], len = Math.abs(y(v) - y(0)), c = Math.min(4, len), up = v >= 0 ? -1 : 1;
    const bar = `M${x},${y(0)} v${up * (len - c)} q0,${up * c} ${c},${up * c} h${bw - 2 * c} q${c},0 ${c},${-up * c} v${-up * (len - c)} z`;
    const on = () => { const box = g.getBoundingClientRect(), k = Math.min(box.width / W, box.height / H); tip.textContent = `${name(r.month)}: ₹ ${money(v)}`; tip.style.left = `${(box.width - W * k) / 2 + (x + bw / 2) * k}px`; tip.hidden = false; tip.style.left = `${Math.max(tip.offsetWidth / 2, Math.min(parseFloat(tip.style.left), box.width - tip.offsetWidth / 2))}px`; tip.style.top = `${(box.height - H * k) / 2 + Math.min(y(v), y(0)) * k - 6}px`; };
    const m = svg('g', { tabindex: 0, 'aria-label': `${name(r.month)}: ${money(v)}` }, svg('rect', { x: L + band * i, y: T, width: band, height: H - T - B, fill: 'transparent' }), ...(len ? [svg('path', { d: bar, class: 'mark' })] : []));
    m.onmouseenter = m.onfocus = on; m.onmouseleave = m.onblur = () => (tip.hidden = true);
    g.append(m, svg('text', { x: x + bw / 2, y: H - 8, 'text-anchor': 'middle' }, name(r.month)));
  });
  return h('div', { className: 'panel' }, h('h3', {}, 'Net sales by month, before GST (₹)'), h('div', { className: 'chart' }, g, tip), h('details', {}, h('summary', {}, 'Show as a table'), table([['label', 'Month'], ['amount', 'Net sales', 'money']], rows.map((r) => ({ ...r, label: name(r.month) })))));
}
async function dashboard(root) {
  const d = await api('dashboard'), late = (n, word = 'overdue') => (n ? h('small', { className: 'late' }, `${n} ${word}`) : h('small', {}, 'None overdue'));
  const card = (label, value, to, sub) => h('button', { type: 'button', className: 'card', onclick: () => app.go(to) }, h('span', {}, label), h('b', {}, value), sub ?? '');
  if (d.money) root.append(h('div', { className: 'cards' }, card('Customers owe', rupees(d.money.receivable), 'Sales Invoices', h('small', { className: Number(d.money.overdue) ? 'late' : '' }, Number(d.money.overdue) ? `${rupees(d.money.overdue)} overdue` : 'None overdue')), card('We owe suppliers', rupees(d.money.payable), 'Purchase Bills'),
    card('Cash and bank', rupees(d.money.cash), 'Chart of Accounts'), card('Stock value', rupees(d.money.stock), 'Stock')));
  root.append(h('div', { className: 'cards' }, card('Open sales orders', d.open_so, 'Sales Orders', late(d.late_so)), card('Open work orders', d.open_wo, 'Work Orders', late(d.late_wo)), card('Open purchase orders', d.open_po, 'Purchase Orders', late(d.late_po)),
    card('Waiting for inspection', d.pending_qc, 'Inspections'), ...(d.money ? [card('Dispatched, not invoiced', d.to_invoice, 'Sales Invoices')] : [])));
  if (d.sales?.some((r) => Number(r.amount))) root.append(salesChart(d.sales));
  root.append(h('div', { className: 'split' },
    h('div', {}, h('h3', {}, 'Due now or within 7 days'), table([['what', 'What'], ['next_due', 'Due']], d.reminders, { empty: 'No follow-ups, maintenance, calibration or actions due.', onSelect: (r) => app.go(r.screen, r.id, r.find) })),
    h('div', {}, h('h3', {}, 'To make or buy'), table([['action', 'Action'], ['code', 'Item'], ['name', 'Description'], ['suggest', 'Quantity', 'num'], ['uom', 'Unit']], d.shortages, { empty: 'Stock and open orders cover all demand.', onSelect: () => app.go('Planning') }))));
}

// ---------- frame ----------
app.show = async () => {
  const mine = ++turn, name = current, root = h('div', {}, h('h2', {}, name));
  for (const a of document.querySelectorAll('.side a')) {
    const on = a.textContent === name;
    on ? a.setAttribute('aria-current', 'page') : a.removeAttribute('aria-current');
    if (on && a.parentElement.tagName === 'DETAILS') a.parentElement.open = true;
  }
  try { await SCREENS[name](root); } catch (e) { root.append(h('p', { className: 'err' }, String(e))); }
  if (mine === turn && $('main')) $('main').replaceChildren(root); // ignore a slow screen the user already left
};
// Open a screen, at one row or search if given. What was searched or filtered there before must not hide it.
app.go = (name, id, search) => {
  if (id != null || search != null) { searches[name] = search ?? ''; sel[name] = id; delete filters[name]; }
  const hash = '#' + encodeURIComponent(name);
  if (location.hash === hash) return route();
  location.hash = hash; // so the Back button works
};
function route() {
  const name = decodeURIComponent(location.hash.slice(1));
  current = SCREENS[name] && allowed(name) ? name : 'Dashboard';
  if (app.me.user) return app.show();
}
window.addEventListener('hashchange', route);

function globalSearch() {
  const hits = h('div', { className: 'hits' }), box = h('input', { type: 'search', placeholder: 'Find any item, order, lot or name (Ctrl+K)', ariaLabel: 'Find anything' });
  let timer;
  const close = () => { hits.replaceChildren(); };
  box.oninput = () => { clearTimeout(timer); timer = setTimeout(guard(async () => {
    const q = box.value, found = q.trim().length < 2 ? null : await api('search', { q });
    if (q !== box.value) return;
    hits.replaceChildren(...(!found ? [] : found.length ? found.map((f) => btn(h('span', {}, h('b', {}, f.label), ' ', f.detail, ' ', h('small', {}, f.screen)), () => {
      box.value = ''; close();
      if (f.screen === 'Traceability') return trace(f.id, f.label, 'back');
      app.go(f.screen, f.id, f.label);
    })) : [note('Nothing found.')]));
  }), 200); };
  const wrap = h('div', { className: 'find' }, box, hits);
  wrap.onkeydown = (e) => {
    const list = [box, ...hits.querySelectorAll('button')], i = list.indexOf(document.activeElement);
    if (e.key === 'Escape') { box.value = ''; close(); box.focus(); }
    if (e.key === 'ArrowDown') { e.preventDefault(); list[Math.min(i + 1, list.length - 1)].focus(); }
    if (e.key === 'ArrowUp') { e.preventDefault(); list[Math.max(i - 1, 0)].focus(); }
    if (e.key === 'Enter' && i === 0) hits.querySelector('button')?.click();
  };
  wrap.onfocusout = (e) => { if (!wrap.contains(e.relatedTarget)) close(); };
  return wrap;
}
document.addEventListener('keydown', (e) => {
  if (e.ctrlKey && e.key.toLowerCase() === 'k') { e.preventDefault(); document.querySelector('.find input')?.focus(); }
  if (e.altKey && e.key.toLowerCase() === 'n' && !document.querySelector('dialog[open]')) { e.preventDefault(); document.querySelector('.acts .primary')?.click(); }
});

function passwordDialog() {
  const box = () => h('input', { type: 'password' }), old = box(), next = box(), again = box();
  dialog('Change password', fields(['Current password', old, true], ['New password (8 or more characters)', next, true], ['New password again', again, true]), 'Change password', async () => {
    if (next.value !== again.value) throw 'The two new passwords are different.';
    await api('change_password', { old: old.value, new: next.value });
    toast('Password changed');
  });
}
function frame() {
  const { user, company } = app.me, link = (n) => h('a', { href: '#' + encodeURIComponent(n) }, n);
  $('app').replaceChildren(h('div', { className: 'frame' },
    h('nav', { className: 'side', ariaLabel: 'Modules' }, h('h1', {}, 'Mini ERP'), link('Dashboard'),
      Object.entries(MENU).map(([g, list]) => { const show = list.filter(allowed); return show.length ? h('details', { name: 'modules' }, h('summary', {}, g), show.map(link)) : null; }), link('Reports'), link('About')),
    h('div', { className: 'top' }, globalSearch(), h('span', { className: 'co' }, company), h('span', { className: 'muted' }, `${user.full_name || user.username} (${user.role})`), btn('Password', passwordDialog), btn('Sign out', guard(async () => { await api('logout'); location.hash = ''; await app.start(); }))),
    h('main', { id: 'main' })));
}

function welcome(title, intro, inputs, okLabel, submit, small) {
  const err = h('div', { className: 'err', role: 'alert' }), ok = h('button', { className: 'primary' }, okLabel);
  const form = h('form', { className: small ? 'small' : '' }, h('h2', {}, title), note(intro), inputs, err, ok);
  form.onsubmit = async (e) => {
    e.preventDefault();
    ok.disabled = true;
    try { app.me = await submit(); await enter(); } catch (x) { err.textContent = String(x); } finally { ok.disabled = false; }
  };
  $('app').replaceChildren(h('div', { className: 'welcome' }, form));
  form.querySelector('input')?.focus();
}
const secret = (kind) => h('input', { type: 'password', autocomplete: kind });
function setup() {
  const co = companyFields([['company_name', 'Company name'], ['state_code', 'State (decides the GST split)'], ['gstin', 'GSTIN'], ['address', 'Address']]);
  const user = text('', { autocomplete: 'username' }), full = text(), pass = secret('new-password'), again = secret('new-password'), sample = check(true);
  welcome('Set up your ERP', 'Enter your company and create the administrator. You can change the company details later.', h('div', {}, co.node, h('h3', {}, 'Administrator'), fields(['User name', user], ['Full name', full], ['Password (8 or more characters)', pass], ['Password again', again], ['Add sample items, customers and a supplier to try things out', sample, true]), h('p', { className: 'muted' }, 'By continuing you accept the ', btn('licence', guard(async () => dialog('Licence', h('pre', { className: 'legal' }, (await api('legal')).licence), null, null, true)), 'link'), '.')), 'Create', async () => {
    if (pass.value !== again.value) throw 'The two passwords are different.';
    return api('setup', { settings: co.value(), username: user.value, full_name: full.value, password: pass.value, sample: sample.checked });
  });
}
function login() {
  const user = text('', { autocomplete: 'username' }), pass = secret('current-password');
  welcome(app.me.company || 'Mini ERP', 'Sign in to continue.', fields(['User name', user, true], ['Password', pass, true]), 'Sign in', () => api('login', { username: user.value, password: pass.value }), true);
}
async function enter() {
  SCREENS = { Dashboard: dashboard, ...trade, ...plant, ...office, ...(await registerScreens()) };
  frame();
  await route();
  if (app.me.notice) dialog('Backup problem', h('div', {}, h('p', { className: 'err' }, app.me.notice), note("Your work is saved, but today's extra copy was not made. An administrator can check the folder under Admin, Company.")), null);
}
/** The data file did not open. `erp-core` says why and what to do, one line per step. */
function blocked(why) {
  const again = (e) => { e.preventDefault(); app.start(); };
  $('app').replaceChildren(h('div', { className: 'welcome' }, h('form', { onsubmit: again }, h('h2', {}, 'Mini ERP cannot open its data'),
    h('div', { role: 'alert' }, String(why).split('\n').map((line) => h('p', {}, line))), h('button', { className: 'primary' }, 'Try again'))));
}
app.start = async () => {
  try { app.me = await api('me'); } catch (e) { return blocked(e); }
  document.querySelectorAll('dialog').forEach((d) => d.remove());
  return app.me.setup ? setup() : app.me.user ? enter() : login();
};
app.start();
