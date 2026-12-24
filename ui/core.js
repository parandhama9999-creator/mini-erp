// Shared helpers: API calls, DOM building, tables and dialogs.
// All business rules live in Rust; the screens only show data and send commands.
export const tauri = window.__TAURI__;

// Filled in by app.js: who is signed in, which PC has the data, and how to redraw or change screens.
export const app = { me: {}, net: {}, show() {}, go() {}, start() {}, signedOut() {}, pulse() {} };
export const sel = {};      // selected row id per screen, kept across refreshes
export const searches = {}; // search text per screen
export const filters = {};  // chosen filter per screen
const sorts = {}, openTab = {};

// Every answer comes with the number of the newest change it includes, and each record in it remembers that number.
// A command that changes a record sends it back as `seen`. If someone else has changed the record since, the command is refused.
const SEEN = Symbol('seen');
const stamp = (v, seen) => {
  if (v && typeof v === 'object') { v[SEEN] = seen; Object.values(v).forEach((x) => stamp(x, seen)); }
  return v;
};
export const seenOf = (v) => v[SEEN] ?? v[0]?.[SEEN] ?? live.latest;
// `latest`: the newest change that any answer has reported. `lost`: why there is no connection to the main PC.
export const live = { latest: 0, lost: '' };
function connection(lost) {
  if (lost && !live.lost) setTimeout(app.pulse, 5000);
  live.lost = lost;
  $('lost').textContent = lost && `${lost}${app.me.user ? ' What you have typed is still here.' : ''} Mini ERP keeps trying.`;
}

async function invoke(cmd, args) {
  if (tauri) return tauri.core.invoke('call', { cmd, args });
  const r = await fetch('/api/' + cmd, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(args) });
  const answer = await r.json();
  if (!r.ok) throw answer;
  return answer;
}
// `was`: what the user saw of the record that the command changes.
export async function api(cmd, args = {}, was) {
  try {
    const { value, seen } = await invoke(cmd, was ? { ...args, seen: was[SEEN] ?? 0 } : args);
    if (seen) { live.latest = Math.max(live.latest, seen); connection(''); }
    return stamp(value, seen);
  } catch (e) {
    if (e.lost) { connection(e.lost); throw `${e.lost} ${e.saving}`.trim(); }
    connection(''); // it did answer
    if (e.check) { dialog('Check your last change', h('p', {}, e.check), null); throw e.check; }
    if (e === 'Please sign in.') app.signedOut();
    throw e;
  }
}
export const can = (area) => app.me.user?.write.includes(area);
export const canRead = (area) => app.me.user?.read.includes(area);

// ---------- DOM ----------
export const $ = (id) => document.getElementById(id);
export function h(tag, props = {}, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) k in e && k !== 'list' ? (e[k] = v) : e.setAttribute(k, v);
  e.append(...kids.flat(Infinity).filter((k) => k != null && k !== false));
  return e;
}
export const btn = (label, onclick, cls = '') => h('button', { type: 'button', className: cls, onclick }, label);
export const num = (value = '0') => h('input', { inputMode: 'decimal', className: 'num', value: value ?? '', onfocus: (e) => e.target.select() });
export const text = (value = '', props = {}) => h('input', { value: value ?? '', ...props });
export const area = (value = '') => h('textarea', { value, rows: 2 });
export const date = (value = '') => h('input', { type: 'date', value: value ?? '' });
export const check = (on = false) => h('input', { type: 'checkbox', checked: on });
export function select(opts, value) {
  const s = h('select', {}, opts.map((o) => { const [v, t, off] = Array.isArray(o) ? o : [o, o]; return h('option', { value: v, disabled: !!off }, t); }));
  if (value != null) s.value = value;
  return s;
}
// A box you can type in to find one of many records. opts: [[id, label]]
let lists = 0;
export function picker(opts, value, placeholder = 'Type to search') {
  const id = 'list' + ++lists, data = h('datalist', { id }, opts.map(([, t]) => h('option', { value: t })));
  const input = h('input', { list: id, placeholder, autocomplete: 'off', value: opts.find(([v]) => v === value)?.[1] ?? '', onfocus: (e) => e.target.select() });
  const box = h('span', { className: 'picker' }, input, data);
  box.input = input;
  box.id_ = () => opts.find(([, t]) => t === input.value)?.[0] ?? null;
  return box;
}

// ---------- formatting ----------
export const fmt = (v) => Number(v).toLocaleString('en-IN', { maximumFractionDigits: 6 });
export const money = (v) => Number(v).toLocaleString('en-IN', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
export const day = (v) => (/^\d{4}-\d\d-\d\d$/.test(v) ? v.split('-').reverse().join('-') : v);
// Decimals travel as text so nothing is lost to JavaScript floating point.
export const dec = (input) => input.value.replace(/,/g, '').trim() || '0';
export const optDec = (input) => input.value.replace(/,/g, '').trim() || null;
export const lotName = (l) => l || '(no lot)';
export const today = () => { const d = new Date(); return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`; };
const GOOD = ['Closed', 'Completed', 'Paid', 'Accepted', 'Active', 'Won', 'Released', 'Pass', 'In use'], WARN = ['Partial', 'In progress', 'Unpaid', 'Pending', 'Quoted', 'Under repair', 'Not posted'];
const BAD = ['Overdue', 'Rejected', 'On hold', 'Fail', 'Lost'], DULL = ['Cancelled', 'Disabled', 'Disposed'];
export const chip = (s) => h('span', { className: 'chip ' + (GOOD.includes(s) ? 'good' : WARN.includes(s) ? 'warn' : BAD.includes(s) ? 'bad' : DULL.includes(s) ? 'dull' : '') }, s);

let toastTimer;
let toasts = 0;
export function toast(msg, bad = false) {
  toasts++;
  $('toast').textContent = msg;
  $('toast').className = 'on' + (bad ? ' bad' : '');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => ($('toast').className = ''), bad ? 6000 : 3000);
}
export const guard = (fn) => async (...a) => { try { return await fn(...a); } catch (e) { toast(String(e), true); } };

// ---------- tables ----------
const NUMERIC = ['num', 'money', 'sum', 'signed'];
function cell([key, , type], r) {
  const v = r[key];
  if (typeof type === 'function') return h('td', {}, type(r));
  if (type === 'lot' && v != null) return h('td', {}, lotName(v)); // a blank lot has a name too
  if (v == null || v === '') return h('td');
  if (type === 'status') return h('td', {}, chip(v));
  if (type === 'signed') return h('td', { className: 'num ' + (Number(v) < 0 ? 'neg' : 'pos') }, (Number(v) > 0 ? '+' : '') + fmt(v));
  if (type === 'num') return h('td', { className: 'num' }, fmt(v));
  if (type === 'money' || type === 'sum') return h('td', { className: 'num' }, money(v));
  return h('td', {}, day(String(v)));
}
export function sorted(id, cols, rows) {
  const s = sorts[id], col = s && cols.find((c) => c[0] === s.key);
  if (!col) return rows;
  const by = NUMERIC.includes(col[2]) ? (a, b) => Number(a[s.key] ?? 0) - Number(b[s.key] ?? 0) : (a, b) => String(a[s.key] ?? '').localeCompare(String(b[s.key] ?? ''), undefined, { numeric: true });
  return [...rows].sort((a, b) => by(a, b) * s.dir);
}
// cols: [key, label, type]; type is num | money | sum | status | signed | lot, or a render function.
// With `id`, a click on a heading sorts, and the choice is remembered. "sum" columns get a total line.
export function table(cols, rows, { id, onSelect, onOpen, selected, mark, empty = 'Nothing here yet.', cls = '' } = {}) {
  if (!rows.length) return h('div', { className: 'tbl empty' }, empty);
  const box = h('div', { className: 'tbl ' + cls });
  const draw = () => {
    const body = h('tbody', {}, (id ? sorted(id, cols, rows) : rows).map((r) => {
      const tr = h('tr', { className: `${mark?.(r) ?? ''} ${r.bold ? 'bold' : ''} ${selected != null && r.id === selected ? 'sel' : ''}` }, cols.map((c) => cell(c, r)));
      if (onSelect) {
        const pick = () => { selected = r.id; body.querySelector('.sel')?.classList.remove('sel'); tr.classList.add('sel'); onSelect(r); };
        tr.tabIndex = 0;
        tr.onclick = pick;
        tr.onkeydown = (e) => { if (e.target === tr && e.key === 'Enter') { pick(); onOpen?.(r); } };
        if (onOpen) tr.ondblclick = () => onOpen(r);
      }
      return tr;
    }));
    const head = h('tr', {}, cols.map(([key, label, type]) => {
      const right = NUMERIC.includes(type) ? 'num' : '', s = sorts[id];
      if (!id || !key || !label) return h('th', { className: right }, label);
      const on = s?.key === key;
      return h('th', { className: right, ariaSort: on ? (s.dir > 0 ? 'ascending' : 'descending') : 'none' },
        btn(label + (on ? (s.dir > 0 ? ' ▲' : ' ▼') : ''), () => { sorts[id] = { key, dir: on ? -s.dir : 1 }; draw(); }));
    }));
    const sums = cols.some((c) => c[2] === 'sum');
    const foot = sums ? h('tfoot', {}, h('tr', {}, cols.map(([key, , type], i) =>
      h('td', { className: type === 'sum' ? 'num' : '' }, type === 'sum' ? money(rows.reduce((a, r) => a + Number(r[key] ?? 0), 0)) : i ? '' : 'Total')))) : null;
    box.replaceChildren(h('table', {}, h('thead', {}, head), body, foot ?? ''));
  };
  draw();
  return box;
}
export const grid = (heads, rows) => h('div', { className: 'tbl' }, h('table', {}, h('thead', {}, h('tr', {}, heads.map((x) => h('th', {}, x)))), h('tbody', {}, rows)));

// Save rows as a CSV file that Excel opens directly.
export const exportCsv = guard(async (name, cols, rows) => {
  const use = cols.filter(([k]) => k && rows.some((r) => r[k] != null));
  const q = (v) => {
    let s = String(v ?? '');
    if (/^[=+\-@\t]/.test(s) && Number.isNaN(Number(s))) s = "'" + s; // never let Excel run it as a formula
    return /[",\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
  };
  const csv = '\ufeff' + [use.map((c) => q(c[1])), ...rows.map((r) => use.map((c) => q(r[c[0]])))].map((l) => l.join(',')).join('\r\n');
  const file = `${name} ${today()}`;
  if (tauri) return toast('Saved ' + (await tauri.core.invoke('save_export', { name: file, text: csv })));
  const a = h('a', { href: URL.createObjectURL(new Blob([csv], { type: 'text/csv' })), download: file + '.csv' });
  a.click();
  URL.revokeObjectURL(a.href);
});

// ---------- dialogs ----------
// `save` runs on submit; the dialog stays open and shows the message if it fails.
export function dialog(title, body, okLabel, save, wide = false) {
  const err = h('div', { className: 'err', role: 'alert' });
  const ok = okLabel ? h('button', { className: 'primary' }, okLabel) : null;
  const d = h('dialog', { className: wide ? 'wide' : '' });
  const form = h('form', { noValidate: true }, h('h2', {}, title), h('div', { className: 'body' }, body), err, h('div', { className: 'foot' }, btn(ok ? 'Cancel' : 'Close', () => d.close()), ok));
  form.onsubmit = async (e) => {
    e.preventDefault();
    if (!ok || ok.disabled) return;
    ok.disabled = true;
    err.textContent = '';
    const before = toasts;
    try {
      const after = await save();
      if (toasts === before && typeof after !== 'function') toast('Done');
      d.onclose = null; d.close(); d.remove();
      await app.show();
      if (typeof after === 'function') after();
    } catch (x) { err.textContent = String(x); } finally { ok.disabled = false; }
  };
  d.append(form);
  d.onclose = () => { d.remove(); app.pulse(); }; // shows what others changed while it was open
  document.body.append(d);
  d.showModal();
  return d;
}
// Labelled inputs in columns. Each entry: [label, input, wide?]
export const fields = (...list) => h('div', { className: 'fields' }, list.filter(Boolean).map(([l, w, wide]) =>
  h('label', { className: (wide ? 'full ' : '') + (w.type === 'checkbox' ? 'tick' : '') }, h('span', {}, l), w)));
export const ask = (title, message, okLabel, fn) => dialog(title, h('p', {}, message), okLabel, fn);
export const note = (t) => h('p', { className: 'muted' }, t);

// `among`: offer only these lots, e.g. the lines of a goods receipt.
export async function lotPicker(itemId, auto = 'Oldest first (FIFO)', among = null) {
  const lots = (await api('lot_balances', { id: itemId })).filter((l) => !among || among.some((m) => m.item_id === itemId && m.lot_no === l.lot_no));
  // Option values are indexes, because a lot number may legitimately be blank.
  const s = select([['auto', auto], ...lots.map((l, i) => [i, `${lotName(l.lot_no)}: ${fmt(l.qty)}${l.on_hold ? ' (on hold)' : ''}`, l.on_hold])]);
  s.lot = () => (s.value === 'auto' ? null : lots[s.value].lot_no);
  s.setAttribute('aria-label', 'Lot');
  return s;
}

// ---------- screen templates ----------
export function tabs(key, pages) {
  const names = Object.keys(pages), box = h('div', { className: 'tabbody' });
  const bar = h('div', { className: 'tabs', role: 'tablist' }, names.map((n) => h('button', { type: 'button', role: 'tab', onclick: () => open(n) }, n)));
  const open = guard(async (n) => {
    openTab[key] = n;
    for (const b of bar.children) b.ariaSelected = String(b.textContent === n);
    const page = await (typeof pages[n] === 'function' ? pages[n]() : pages[n]);
    if (openTab[key] === n) box.replaceChildren(...[page].flat().filter(Boolean));
  });
  const ready = open(names.includes(openTab[key]) ? openTab[key] : names[0]);
  return Object.assign(h('div', {}, bar, box), { ready });
}

// Replace what a box shows, but leave its tables where the user has scrolled them.
function renew(box, ...kids) {
  const at = [...box.querySelectorAll('.tbl')].map((t) => t.scrollTop);
  box.replaceChildren(...kids);
  box.querySelectorAll('.tbl').forEach((t, i) => (t.scrollTop = at[i] ?? 0));
}
// A screen may set `root.refresh`, which shows what others have changed without disturbing the user,
// and `root.drawn`, the newest change that it shows. app.js calls it when there is something newer.

// Search, filter, sort, export, select a row, act on it.
// o: { title, hint, load(search), cols, filter (column), local (filter in the browser), actions, detail(row), mark(row), empty }
// action: { label, run(row), area, free (needs no row), when(row), primary, open (runs on double-click) }
export function listScreen(o) {
  return async (root) => {
    const t = o.title, list = h('div'), detail = h('div', { className: 'detail' }), count = h('span', { className: 'muted count' });
    let rows = [], shown = [], row = null, timer;
    const acts = (o.actions ?? []).filter((a) => !a.area || can(a.area)).map((a) => Object.assign(btn(a.label, guard(() => a.run(row)), a.primary ? 'primary' : ''), { a }));
    const sync = () => acts.forEach((b) => (b.disabled = !b.a.free && !(row && (b.a.when?.(row) ?? true))));
    const pick = guard(async (r, quiet) => {
      row = r; sel[t] = r.id; sync();
      const d = await o.detail?.(r);
      await d?.ready;
      if (row === r && d) (quiet ? renew : (box, ...kids) => box.replaceChildren(...kids))(detail, ...[d].flat().filter(Boolean));
    });
    const which = h('select', { ariaLabel: 'Filter', onchange: () => { filters[t] = which.value; draw(); } });
    const draw = (quiet) => {
      const text = (searches[t] ?? '').toLowerCase();
      shown = rows.filter((r) => (!o.filter || !filters[t] || r[o.filter] === filters[t]) && (!o.local || Object.values(r).some((v) => String(v ?? '').toLowerCase().includes(text))));
      const tbl = table(o.cols, shown, { id: t, selected: sel[t], mark: o.mark, empty: o.empty ?? 'Nothing found.', cls: o.detail ? '' : 'tall',
        onSelect: (r) => pick(r), onOpen: () => acts.find((b) => b.a.open && !b.disabled)?.click() });
      quiet ? renew(list, tbl) : list.replaceChildren(tbl);
      count.textContent = `${shown.length}${rows.length >= 500 ? '+' : ''} ${shown.length === 1 ? 'entry' : 'entries'}`;
    };
    const load = async (quiet) => {
      rows = await o.load(searches[t] ?? '');
      root.drawn = seenOf(rows);
      const inList = list.contains(document.activeElement);
      if (o.filter) {
        const all = [...new Set(rows.map((r) => r[o.filter]).filter(Boolean))];
        if (filters[t] && !all.includes(filters[t])) all.push(filters[t]);
        which.replaceChildren(h('option', { value: '' }, 'Show all'), ...all.map((v) => h('option', { value: v }, v)));
        which.value = filters[t] ?? '';
      }
      draw(quiet);
      if (inList) list.querySelector('.sel')?.focus({ preventScroll: true });
      const keep = rows.find((r) => r.id === sel[t]);
      if (keep) return pick(keep, quiet);
      row = null; detail.replaceChildren(); sync();
    };
    root.refresh = () => load(true);
    const box = h('input', { type: 'search', placeholder: o.hint ?? 'Search', ariaLabel: 'Search this list', value: searches[t] ?? '',
      oninput: () => { searches[t] = box.value; clearTimeout(timer); timer = setTimeout(guard(() => load()), 150); } });
    root.append(h('div', { className: 'bar' }, box, o.filter ? which : null, count, btn('Export', () => exportCsv(t, o.cols, sorted(t, o.cols, shown)))),
      acts.length ? h('div', { className: 'bar acts' }, acts) : '', list, detail);
    await load();
  };
}

// Items on the left, the lines that belong to the selected item on the right.
// o: { title, area, cols(item), load(id), edit(item, line, all lines), del(line), one, flag(items) -> Set of ids, empty }
export function perItem(o) {
  return async (root) => {
    const left = h('div'), right = h('div');
    let items = [], has = null;
    const open = guard(async (it, quiet) => {
      sel[o.title] = it.id;
      const lines = await o.load(it.id), write = can(o.area);
      if (sel[o.title] !== it.id) return; // another item was chosen meanwhile
      (quiet ? renew : (box, ...kids) => box.replaceChildren(...kids))(right, h('div', { className: 'bar' }, h('b', {}, `${it.code}: ${it.name}`), write ? btn(`Add ${o.one}`, guard(() => o.edit(it, null, lines)), 'primary') : null),
        table([...o.cols(it), ...(write ? [['', '', (l) => h('span', { className: 'rowbtns' }, btn('Edit', guard(() => o.edit(it, l, lines))), btn('Remove', () => ask(`Remove ${o.one}`, `Remove ${l.code ?? l.operation ?? l.name} from ${it.code}?`, 'Remove', () => o.del(l))))]] : [])],
          lines, { empty: o.empty, cls: 'tall' }));
    });
    const draw = () => {
      const q = (searches[o.title] ?? '').toLowerCase();
      renew(left, table([['code', 'Item'], ['name', 'Description'], ...(has ? [['', 'Set up', (r) => (has.has(r.id) ? 'Yes' : '')]] : [])],
        items.filter((i) => (i.code + ' ' + i.name).toLowerCase().includes(q)), { id: o.title, onSelect: (it) => open(it), selected: sel[o.title], cls: 'tall' }));
    };
    const load = async (quiet) => {
      items = await api('list_items');
      root.drawn = seenOf(items);
      if (o.flag) has = new Set(await o.flag());
      draw();
      const keep = items.find((i) => i.id === sel[o.title]);
      if (keep) await open(keep, quiet); else right.replaceChildren(note('Select an item on the left.'));
    };
    root.refresh = () => load(true);
    root.append(h('div', { className: 'split' }, h('div', {}, h('div', { className: 'bar' }, h('input', { type: 'search', placeholder: 'Find an item', ariaLabel: 'Find an item', value: searches[o.title] ?? '',
      oninput: (e) => { searches[o.title] = e.target.value; draw(); } })), left), right));
    await load();
  };
}
