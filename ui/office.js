// Payments, journals, payroll, registers, reports and administration.
import { api, app, area, ask, btn, can, check, date, day, dec, dialog, exportCsv, fields, grid, guard, h, listScreen, money, note, num, picker, sel, select, table, text, toast, today } from './core.js';
import { printPayment, printPayslip, printReport, stateList } from './print.js';

const partyOpts = (ps) => ps.map((p) => [p.id, `${p.code}: ${p.name}`]);
const banks = async () => (await api('list_accounts')).filter((a) => a.id < 1100).map((a) => [a.id, `${a.id} ${a.name}`]);

// ---------- payments ----------
// Amounts against each open invoice; "Fill" matches the oldest first.
function matching(open, limit) {
  for (const i of open) { i.a = num('0'); i.a.ariaLabel = `Amount for ${i.doc_no}`; }
  const node = open.length ? h('div', {}, h('div', { className: 'bar' }, h('b', {}, 'Match to open invoices'), btn('Fill oldest first', () => { let left = Number(limit()); for (const i of open) { const a = Math.min(left, Number(i.balance)); i.a.value = String(Math.round(a * 100) / 100); left = Math.max(0, left - a); } })),
    grid(['Number', 'Their number', 'Due', 'Balance', 'Match now'], open.map((i) => h('tr', {}, h('td', {}, i.doc_no), h('td', {}, i.party_ref), h('td', {}, day(i.due_date)), h('td', { className: 'num' }, money(i.balance)), h('td', {}, i.a))))) : note('No open invoices. The amount is kept as an advance.');
  return { node, value: () => open.filter((i) => Number(dec(i.a)) !== 0).map((i) => ({ invoice_id: i.id, amount: dec(i.a) })) };
}
export async function paymentDialog(kind, inv) {
  const cus = kind === 'C', [ps, accounts] = await Promise.all([api('list_parties', { kind }), banks()]);
  if (!ps.length) return toast(`Create a ${cus ? 'customer' : 'supplier'} first.`, true);
  const party = picker(partyOpts(ps), inv?.party_id), on = date(today()), account = select(accounts, 1010), amount = num(inv?.balance), ref = text('', { placeholder: 'UTR or cheque number' }), remarks = text(), slot = h('div');
  let match, open;
  const load = guard(async () => {
    if (!party.id_()) return slot.replaceChildren();
    open = await api('open_invoices', { id: party.id_() });
    match = matching(open, () => dec(amount));
    const mine = open.find((i) => i.id === inv?.id);
    if (mine) mine.a.value = mine.balance;
    slot.replaceChildren(match.node);
  });
  party.input.oninput = load;
  await load();
  dialog(cus ? 'Receipt from customer' : 'Payment to supplier', h('div', {}, note('This records money that has already moved. It does not send a payment.'), fields([cus ? 'Customer' : 'Supplier', party], ['Date', on], [cus ? 'Received into' : 'Paid from', account], ['Amount', amount], ['Reference', ref], ['Remarks', remarks]), slot), 'Record', async () => {
    if (!party.id_()) throw 'Choose a name from the list.';
    toast(`${await api('save_payment', { kind, party_id: party.id_(), date: on.value, account_id: Number(account.value), amount: dec(amount), ref: ref.value, remarks: remarks.value, allocations: match.value() }, open)} recorded`);
  }, true);
}
const payments = listScreen({
  title: 'Receipts & Payments', hint: 'Search number, name or reference', filter: 'type', load: async (search) => (await api('list_payments', { search })).map((p) => ({ ...p, type: p.kind === 'RC' ? 'Receipt' : 'Payment' })), empty: 'No receipts or payments yet.',
  cols: [['doc_no', 'Number'], ['doc_date', 'Date'], ['type', 'Type'], ['party_name', 'Name'], ['account', 'Account'], ['ref', 'Reference'], ['amount', 'Amount', 'money'], ['unallocated', 'Not matched', 'money'], ['remarks', 'Remarks']],
  actions: [{ label: 'New receipt', free: true, primary: true, area: 'accounts', run: () => paymentDialog('C') }, { label: 'New payment', free: true, primary: true, area: 'accounts', run: () => paymentDialog('S') },
    { label: 'Match to invoices', area: 'accounts', when: (p) => Number(p.unallocated) > 0, run: async (p) => {
      const m = matching(await api('open_invoices', { id: p.party_id }), () => p.unallocated);
      dialog(`Match ${p.doc_no}`, h('div', {}, note(`${money(p.unallocated)} is not matched yet.`), m.node), 'Match', () => api('allocate_payment', { id: p.id, allocations: m.value() }, p), true);
    } }, { label: 'Print voucher', open: true, run: printPayment }],
});

// ---------- journals and accounts ----------
async function journalDialog() {
  const [accounts, cs, ss] = await Promise.all([api('list_accounts'), api('list_parties', { kind: 'C' }), api('list_parties', { kind: 'S' })]);
  const opts = accounts.filter((a) => ![1200, 1210, 2200].includes(a.id)).map((a) => [a.id, `${a.id} ${a.name}`]), on = date(today()), why = text(), body = h('tbody'), sum = h('div', { className: 'sum' }), lines = [];
  const recalc = () => { const t = (k) => lines.reduce((a, l) => a + (Number(dec(l[k])) || 0), 0); sum.textContent = `Debit ${money(t('dr'))}   Credit ${money(t('cr'))}`; };
  const add = () => {
    const l = { acc: picker(opts), dr: num(), cr: num(), slot: h('td') };
    l.acc.input.ariaLabel = 'Account'; l.dr.ariaLabel = 'Debit'; l.cr.ariaLabel = 'Credit';
    l.acc.input.oninput = () => { const p = { 1100: cs, 2000: ss }[l.acc.id_()]; l.party = p ? picker(partyOpts(p)) : null; if (l.party) l.party.input.ariaLabel = 'Name'; l.slot.replaceChildren(l.party ?? ''); };
    l.dr.oninput = l.cr.oninput = recalc;
    const tr = h('tr', {}, h('td', {}, l.acc), l.slot, h('td', {}, l.dr), h('td', {}, l.cr), h('td', {}, btn('Remove', () => { lines.splice(lines.indexOf(l), 1); tr.remove(); recalc(); })));
    lines.push(l); body.append(tr);
  };
  add(); add(); recalc();
  dialog('New journal entry', h('div', {}, fields(['Date', on], ['Narration', why]), h('div', { className: 'tbl' }, h('table', {}, h('thead', {}, h('tr', {}, ['Account', 'Customer or supplier', 'Debit', 'Credit', ''].map((x) => h('th', {}, x)))), body)), h('div', { className: 'bar' }, btn('Add line', add), sum)), 'Post entry', async () => {
    if (lines.some((l) => !l.acc.id_())) throw 'Choose an account from the list on every line.';
    toast(`${await api('save_journal', { date: on.value, narration: why.value, lines: lines.map((l) => ({ account_id: l.acc.id_(), party_id: l.party?.id_() ?? null, debit: dec(l.dr), credit: dec(l.cr) })) })} posted`);
  }, true);
}
const journal = listScreen({
  title: 'Day Book', hint: 'Search reference or narration', filter: 'kind', load: (search) => api('list_vouchers', { search }), empty: 'No entries yet.',
  cols: [['doc_date', 'Date'], ['kind', 'Type'], ['ref_no', 'Reference'], ['narration', 'Details'], ['amount', 'Amount', 'money']],
  detail: async (v) => table([['code', 'Code'], ['name', 'Account'], ['party', 'Customer or supplier'], ['debit', 'Debit', 'sum'], ['credit', 'Credit', 'sum']], await api('voucher_lines', { id: v.id })),
  actions: [{ label: 'New journal entry', free: true, primary: true, area: 'accounts', run: journalDialog }],
});
function accountDialog(a) {
  const code = num(a?.id ?? ''), name = text(a?.name), kind = select(['Asset', 'Liability', 'Equity', 'Income', 'Expense'], a?.kind);
  code.disabled = kind.disabled = !!a;
  dialog(a ? `Rename ${a.id}` : 'New account', fields(['Code', code], ['Type', kind], ['Name', name, true]), 'Save', () => api('save_account', { new: !a, code: Number(dec(code)), name: name.value, kind: kind.value }, a));
}
const accounts = listScreen({
  title: 'Chart of Accounts', hint: 'Search code or name', filter: 'kind', local: true, load: async () => (await api('list_accounts')).map((a) => ({ ...a, side: Number(a.balance) < 0 ? 'Cr' : Number(a.balance) > 0 ? 'Dr' : '', shown: Math.abs(a.balance) })),
  cols: [['id', 'Code'], ['name', 'Account'], ['kind', 'Type'], ['shown', 'Balance', 'money'], ['side', '']],
  actions: [{ label: 'New account', free: true, primary: true, area: 'accounts', run: () => accountDialog(null) }, { label: 'Rename', area: 'accounts', run: accountDialog },
    { label: 'Open ledger', open: true, run: (a) => { sel.Report = { id: 'account_ledger', ref_id: a.id }; app.go('Reports'); } }],
});

// ---------- people ----------
let month = today().slice(0, 7);
const monthBox = (load) => h('input', { type: 'month', value: month, ariaLabel: 'Month', onchange: (e) => { if (e.target.value) { month = e.target.value; load(); } } });
async function attendance(root) {
  const box = h('div'), write = can('hr'), NEXT = { '': 'P', P: 'A', A: 'H', H: 'L', L: '' };
  const load = guard(async () => {
    const { days, rows } = await api('attendance', { month }), nos = Array.from({ length: days }, (_, i) => String(i + 1).padStart(2, '0'));
    if (!rows.length) return box.replaceChildren(note('No active employees. Add them under Employees.'));
    const cells = {};
    const mark = async (r, d, v) => {
      const b = cells[r.id + d], was = r.marks[d] ?? '';
      if (b.busy) return; // clicked again before the answer came
      b.busy = true;
      try { await api('mark_attendance', { id: r.id, day: `${month}-${d}`, was, status: v }); } catch (e) { await load(); throw e; } finally { b.busy = false; }
      r.marks[d] = v; b.textContent = v; b.className = v;
    };
    box.replaceChildren(h('div', { className: 'tbl tall att' }, h('table', {}, h('thead', {}, h('tr', {}, h('th', {}, 'Employee'), nos.map((d) => h('th', {}, h('button', { type: 'button', disabled: !write, title: 'Mark everyone still blank as present', onclick: guard(async () => { for (const r of rows) if (!r.marks[d]) await mark(r, d, 'P'); }) }, Number(d)))))),
      h('tbody', {}, rows.map((r) => h('tr', {}, h('td', {}, `${r.code} ${r.name}`), nos.map((d) => { const v = r.marks[d] ?? ''; const b = h('button', { type: 'button', disabled: !write, className: v, ariaLabel: `${r.name}, day ${Number(d)}`, onclick: guard(() => mark(r, d, NEXT[r.marks[d] ?? ''])) }, v); cells[r.id + d] = b; return h('td', {}, b); })))))));
  });
  root.append(h('div', { className: 'bar' }, monthBox(load), h('span', { className: 'muted' }, 'P present, A absent, H half day, L paid leave. Click a box to change it, or a date to mark everyone present.')), box);
  await load();
}
async function payroll(root) {
  const box = h('div');
  const load = guard(async () => {
    const rows = await api('payroll', { month }), some = (s) => rows.some((r) => r.status === s);
    box.replaceChildren(h('div', { className: 'bar acts' }, can('hr') ? [Object.assign(btn('Post payroll', () => ask('Post payroll', `Post salaries for ${month}? Attendance for the month can no longer be changed.`, 'Post payroll', () => api('post_payroll', { month }, rows)), 'primary'), { disabled: !some('Not posted') }),
      Object.assign(btn('Record salaries paid', guard(async () => {
        const acc = select([[1000, '1000 Cash'], [1010, '1010 Bank']], 1010), on = date(today());
        dialog(`Salaries paid for ${month}`, h('div', {}, note('This records money that has already moved. It does not send a payment.'), fields(['Paid from', acc], ['Date', on])), 'Record', async () => { toast(`Recorded ${money(await api('pay_salaries', { month, account_id: Number(acc.value), date: on.value }))}`); });
      })), { disabled: !some('Posted') })] : null),
      table([['code', 'Number'], ['name', 'Name'], ['designation', 'Designation'], ['paid_days', 'Paid days', 'num'], ['gross', 'Gross', 'sum'], ['deductions', 'Deductions', 'sum'], ['net', 'Net pay', 'sum'], ['status', 'Status', 'status'], ['', '', (r) => (r.status === 'Not posted' ? '' : h('span', { className: 'rowbtns' }, btn('Payslip', guard(() => printPayslip(r, month)))))]], rows, { empty: 'No active employees.', cls: 'tall' }));
  });
  root.append(h('div', { className: 'bar' }, monthBox(load), h('span', { className: 'muted' }, 'Days marked absent and days before joining are deducted. Unmarked days are paid.')), box);
  await load();
}

// ---------- registers: forms come from the description in registers.rs ----------
export async function registerScreens() {
  const out = {};
  for (const r of await api('registers')) {
    const type = (c) => (c.kind === 'num' ? 'money' : c.kind === 'int' ? 'num' : ['stage', 'status'].includes(c.key) ? 'status' : undefined);
    const form = async (row) => {
      const inputs = await Promise.all(r.cols.map(async (c) => {
        const v = row?.[c.key];
        if (c.kind === 'choice') return select(c.options, v ?? c.options[0]);
        if (c.kind === 'ref') return picker((await api('options', { table: c.options })).map((o) => [o.id, o.label]), v);
        if (c.kind === 'date') return date(v ?? (c.key === 'raised_on' ? today() : ''));
        return c.kind === 'text' ? text(v, c.key === 'code' && r.auto ? { placeholder: 'Blank: number it automatically' } : {}) : num(v ?? '');
      }));
      dialog(row ? `Edit ${r.one}` : `New ${r.one}`, fields(...r.cols.map((c, i) => [c.label + (c.required ? ' *' : ''), inputs[i], ['notes', 'problem', 'root_cause', 'action', 'task'].includes(c.key)])), 'Save', () => {
        const value = (c, e) => { if (c.kind !== 'ref') return c.kind === 'num' || c.kind === 'int' ? e.value.replace(/,/g, '') : e.value; if (e.input.value && !e.id_()) throw `Choose the ${c.label.toLowerCase()} from the list.`; return e.id_() ?? ''; };
        return api('save_register', { table: r.table, id: row?.id ?? 0, row: Object.fromEntries(r.cols.map((c, i) => [c.key, value(c, inputs[i])])) }, row);
      });
    };
    out[r.title] = listScreen({
      title: r.title, filter: r.cols.find((c) => c.kind === 'choice')?.key, load: (search) => api('register_rows', { table: r.table, search }), empty: `No ${r.title.toLowerCase()} yet.`,
      cols: r.cols.map((c) => [c.kind === 'ref' ? c.key + '_text' : c.key, c.label, type(c)]), mark: (x) => (x.next_due && x.next_due <= today() && !['Won', 'Lost', 'Closed'].includes(x.stage ?? x.status) ? 'low' : ''),
      actions: [{ label: `New ${r.one}`, free: true, primary: true, area: r.area, run: () => form(null) }, { label: 'Edit', open: true, area: r.area, run: form },
        { label: 'Delete', area: r.area, run: (x) => ask(`Delete ${r.one}`, `Delete ${x.code ?? x.task}?`, 'Delete', () => api('delete_register', { table: r.table, id: x.id }, x)) }],
    });
  }
  return out;
}

// ---------- reports ----------
const AREA = { sales: 'Sales', purchase: 'Purchase', stores: 'Inventory', production: 'Production', quality: 'Quality', accounts: 'Accounts', hr: 'People', admin: 'Administration' };
async function reports(root) {
  const list = await api('report_list'), out = h('div'), menu = h('nav', { className: 'menu', ariaLabel: 'Reports' });
  const open = guard(async (r, want) => {
    sel.Report = { id: r.id, ...want };
    for (const a of menu.querySelectorAll('a')) a.textContent === r.title ? a.setAttribute('aria-current', 'page') : a.removeAttribute('aria-current');
    let who = null;
    if (r.ask === 'account') who = picker((await api('list_accounts')).map((a) => [a.id, `${a.id} ${a.name}`]), want?.ref_id);
    if (r.ask === 'party') who = picker(partyOpts([...(await api('list_parties', { kind: 'C' })), ...(await api('list_parties', { kind: 'S' }))]), want?.ref_id);
    const from = date(want?.from), to = date(want?.to ?? today()), body = h('div');
    let last;
    const run = guard(async () => {
      if (who && !who.id_()) return body.replaceChildren(note('Choose what the report is for.'));
      last = await api('report', { id: r.id, from: from.value, to: to.value, ref_id: who?.id_() ?? null });
      if (r.ask !== 'nothing' && r.ask !== 'asat') from.value = last.from;
      sel.Report = { id: r.id, from: from.value, to: to.value, ref_id: who?.id_() };
      body.replaceChildren(show());
    });
    const cols = () => last.cols.map((c) => [c.key, c.label, c.type === 'text' ? (c.key === 'status' || c.key === 'state' ? 'status' : undefined) : c.type]);
    const show = () => table(cols(), last.rows, { id: 'report ' + r.id, empty: 'Nothing to show for this choice.', cls: r.id === 'edit_log' ? 'tall wrap' : 'tall' });
    for (const e of [from, to]) e.onchange = run;
    if (who) { who.input.oninput = () => who.id_() && run(); who.input.ariaLabel = 'Report for'; }
    from.ariaLabel = 'From'; to.ariaLabel = 'To';
    out.replaceChildren(h('h3', {}, r.title), h('div', { className: 'bar' }, who, r.ask === 'nothing' ? null : [r.ask === 'asat' ? 'As at' : ['From', from, 'to'], to],
      h('span', { className: 'count' }), btn('Export', () => last && exportCsv(r.title, cols(), last.rows)), btn('Print', guard(() => last && printReport(last, who?.input.value, show())))), body);
    await run();
  });
  for (const [a, label] of Object.entries(AREA)) {
    const mine = list.filter((r) => r.area === a);
    if (mine.length) menu.append(h('h3', {}, label), ...mine.map((r) => h('a', { tabIndex: 0, onclick: () => open(r), onkeydown: (e) => { if (e.key === 'Enter') open(r); } }, r.title)));
  }
  root.append(h('div', { className: 'reports' }, menu, out));
  const want = sel.Report;
  await open(list.find((r) => r.id === want?.id) ?? list[0], want);
}

// ---------- administration ----------
export function companyFields(defs, values = {}) {
  const f = {};
  for (const [k] of defs) f[k] = k === 'state_code' ? select(stateList(), values[k] ?? '') : ['address', 'bank_details', 'invoice_terms'].includes(k) ? area(values[k] ?? '') : text(values[k]);
  return { node: fields(...defs.map(([k, l]) => [l, f[k], f[k].tagName === 'TEXTAREA'])), value: () => Object.fromEntries(defs.map(([k]) => [k, f[k].value])) };
}
async function company(root) {
  const [s, path] = await Promise.all([api('settings'), api('db_path')]), form = companyFields(s.fields, s.values);
  root.append(h('div', { className: 'panel' }, form.node, btn('Save company details', guard(async () => { await api('save_settings', { settings: form.value() }, s); toast('Saved'); await app.start(); }), 'primary')),
    h('div', { className: 'panel' }, h('h3', {}, 'Data'), h('p', {}, `Database${app.net.there ? ` on ${app.net.name}` : ''}: ${path}`), note(`A backup is made automatically on each day that somebody uses Mini ERP, in a "backups" folder beside the database. The last 30 are kept. Set a second folder above, on another drive${app.net.there ? ` of ${app.net.name}` : ''}, so a disk failure cannot take both.`), h('div', { className: 'bar' }, btn('Back up now', guard(async () => toast(`Backup saved${app.net.there ? ` on ${app.net.name}` : ''}: ${await api('backup')}`))),
      btn('Check the books', guard(async () => { const bad = await api('check_books'); dialog('Check the books', bad.length ? h('ul', { className: 'err' }, bad.map((b) => h('li', {}, b))) : h('p', {}, 'Stock, production, receivables, payables and the general ledger all agree.'), null); })))));
}
function userDialog(u, roles) {
  const f = { username: text(u?.username), full_name: text(u?.full_name), role: select(roles, u?.role ?? 'Viewer'), password: h('input', { type: 'password', autocomplete: 'new-password' }) }, active = check(u ? u.status === 'Active' : true);
  dialog(u ? `Edit ${u.username}` : 'New user', fields(['User name', f.username], ['Full name', f.full_name], ['Role', f.role], [u ? 'New password (blank: keep)' : 'Password (8 or more characters)', f.password], ['May sign in', active, true]), 'Save', async () => {
    await api('save_user', { id: u?.id ?? 0, active: active.checked, ...Object.fromEntries(Object.entries(f).map(([k, e]) => [k, e.value])) }, u);
    if (u?.username === app.me.user.username) return () => app.start(); // the name on top and the menu are theirs
  });
}
const clock = () => new Date().toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
async function sharing(root) {
  if (app.net.there) return root.append(h('div', { className: 'panel' }, h('p', {}, 'This PC works with the data on ', h('b', {}, app.net.name), '. Sharing is turned on and off there.'), note('To use another main PC, or the data on this PC, sign out and choose "Change" on the sign-in page.')));
  const s = await api('share_status'), set = (args) => async () => { await api('share', args); };
  const stop = btn('Stop sharing', () => ask('Stop sharing', 'Other PCs can then no longer work with the data. The code stays the same for the next time.', 'Stop sharing', set({ on: false })));
  if (!s.on) {
    return root.append(h('div', { className: 'panel' }, h('p', {}, 'Several PCs in your office can work with the same data at the same time. This PC keeps the data and becomes the main PC. It must be switched on, with Mini ERP open, whenever others want to work. While it shares, it does not go to sleep by itself.'),
      note('Other PCs need a code that you get here, and everyone signs in with their own user name. What the PCs send each other is encrypted.'), btn('Share with other PCs', guard(async () => { await api('share', { on: true }); await app.show(); }), 'primary')));
  }
  root.failed = !!s.trouble; // then app.js draws this screen again until sharing works
  if (s.trouble) return root.append(h('div', { className: 'panel' }, h('p', { className: 'err' }, s.trouble), h('div', { className: 'bar' }, btn('Try again', guard(async () => { await api('share', { on: true }); await app.show(); }), 'primary'), stop)));
  const [first, ...rest] = s.addresses, pcs = h('div'), at = h('span', { className: 'muted' });
  const list = (l) => { pcs.replaceChildren(table([['pc', 'PC'], ['', 'Signed in', (p) => p.user || 'Nobody yet']], l, { empty: 'No other PC is connected now.' })); at.textContent = `at ${clock()}`; };
  list(s.pcs);
  root.append(h('div', { className: 'panel' }, h('h3', {}, 'Connect another PC'), h('ol', {}, h('li', {}, `Install Mini ERP ${s.version} there. All PCs need the same version.`), h('li', {}, 'On its first page, choose "Connect to it". If it already has data of its own, choose "Work with the data on another PC" when you sign in.'), h('li', {}, 'Enter this address and code, then sign in with your own user name:')),
    h('table', { className: 'facts big' }, h('tr', {}, h('th', {}, 'Address'), h('td', {}, first)), h('tr', {}, h('th', {}, 'Code'), h('td', {}, s.code))),
    h('div', { className: 'bar' }, btn('Copy both', guard(async () => { await navigator.clipboard.writeText(`Mini ERP, connect to the main PC\r\nAddress: ${first}\r\nCode: ${s.code}\r\n`); toast('Copied. Paste it into either box on the other PC.'); }), 'primary'),
      btn('New code', () => ask('New code', 'All other PCs are disconnected and need the new code. Do this when somebody who knows the code should no longer connect.', 'Make a new code', set({ on: true, new_code: true }))), stop),
    rest.length ? note(`If this address does not work, try ${rest.join(' or ')}.`) : null, note('Give the code only to people who work here.')),
  h('div', { className: 'panel' }, h('h3', {}, 'Connected now ', at), pcs),
  h('div', { className: 'panel' }, h('h3', {}, 'If another PC cannot connect'), h('ul', {}, h('li', {}, 'Windows asks once whether Mini ERP may use the network. Allow it for private networks. To do that later on this PC, open Windows Security, "Firewall & network protection", "Allow an app through firewall", and tick "Private" for Mini ERP.'),
    h('li', {}, 'Windows must treat the office network as private on this PC: Settings, "Network & internet", then the properties of the Wi-Fi or Ethernet connection. Choose "Private" only for a network that you trust, never for one in a café or hotel.'), h('li', {}, 'Both PCs must be on the same network. Guest Wi-Fi is usually a separate one.'))));
  const watch = async () => {
    if (!root.isConnected) return; // another screen is open
    try { const now = await api('share_status'); if (now.code !== s.code) return app.show(); list(now.pcs); } catch { return; }
    setTimeout(watch, 5000);
  };
  setTimeout(watch, 5000);
}
let roles = [];
const users = listScreen({
  title: 'Users', local: true, load: async () => { const r = await api('list_users'); roles = r.roles; return r.rows; }, cols: [['username', 'User name'], ['full_name', 'Full name'], ['role', 'Role'], ['status', 'Status', 'status']],
  actions: [{ label: 'New user', free: true, primary: true, area: 'admin', run: () => userDialog(null, roles) }, { label: 'Edit', open: true, area: 'admin', run: (u) => userDialog(u, roles) }],
});
const audit = listScreen({ title: 'Audit Log', hint: 'Search user, action or detail', filter: 'username', load: (search) => api('audit_log', { search }), cols: [['at', 'When'], ['username', 'User'], ['action', 'Action'], ['detail', 'Details']],
  actions: [{ label: 'Every change, before and after', free: true, run: () => { sel.Report = { id: 'edit_log' }; app.go('Reports'); } }],
  detail: (r) => h('div', { className: 'panel' }, h('b', {}, `${r.action}, ${r.username}, ${r.at}`), h('p', {}, r.detail)) });

async function about(root) {
  const l = await api('legal'), out = h('pre', { className: 'legal' }, l.licence);
  const show = (t) => () => { out.textContent = t; out.scrollTop = 0; };
  root.append(h('div', { className: 'panel' }, h('p', {}, h('b', {}, `Mini ERP ${l.version}`)), h('p', {}, l.licence.match(/Copyright.*/)[0]),
    h('div', { className: 'bar' }, btn('Licence', show(l.licence)), btn('Parts made by others', show(l.notices)))), out);
}

export default { About: about, 'Receipts & Payments': payments, 'Day Book': journal, 'Chart of Accounts': accounts, Attendance: attendance, Payroll: payroll, Reports: reports, Company: company, Users: users, Sharing: sharing, 'Audit Log': audit };
