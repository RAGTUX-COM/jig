// jig web UI. Plain JavaScript, no dependencies, no external requests.
// Talks to the JSON API under /api with the bearer token handed over in
// the URL fragment (#token=...), which is moved to sessionStorage at once.
'use strict';

(() => {
  // ---------------------------------------------------------------- helpers

  const PROPS = new Set(['value', 'checked', 'indeterminate', 'selected', 'disabled', 'hidden', 'open', 'type']);

  /** Create an element. `props`: class, text, on<event>, PROPS, other attributes. */
  function h(tag, props, ...kids) {
    const el = document.createElement(tag);
    for (const [k, v] of Object.entries(props || {})) {
      if (v == null) continue;
      if (k === 'class') el.className = v;
      else if (k === 'text') el.textContent = v;
      else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
      else if (PROPS.has(k)) el[k] = v;
      else if (v !== false) el.setAttribute(k, v === true ? '' : String(v));
    }
    for (const kid of kids.flat(Infinity)) {
      if (kid == null || kid === false) continue;
      el.append(kid instanceof Node ? kid : String(kid));
    }
    return el;
  }

  const $ = (id) => document.getElementById(id);
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const keyOf = (path) => path.join('/');

  function fmtDuration(ms) {
    if (ms < 1000) return `${Math.round(ms)} ms`;
    if (ms < 60000) return `${(ms / 1000).toFixed(ms < 10000 ? 2 : 1)} s`;
    const m = Math.floor(ms / 60000);
    const s = Math.floor((ms % 60000) / 1000);
    return `${m}m ${String(s).padStart(2, '0')}s`;
  }

  function fmtAgo(t) {
    const s = (Date.now() - t) / 1000;
    if (s < 45) return 'just now';
    if (s < 3600) return `${Math.round(s / 60)} min ago`;
    const d = new Date(t);
    return d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  }

  async function copyText(text, button) {
    let ok = false;
    try {
      await navigator.clipboard.writeText(text);
      ok = true;
    } catch {
      const ta = h('textarea', { class: 'visually-hidden' });
      ta.value = text;
      document.body.append(ta);
      ta.select();
      try { ok = document.execCommand('copy'); } catch { ok = false; }
      ta.remove();
    }
    if (button) {
      const old = button.dataset.label || button.textContent;
      button.dataset.label = old;
      button.textContent = ok ? 'Copied' : 'Copy failed';
      setTimeout(() => { button.textContent = old; }, 1400);
    }
  }

  // ------------------------------------------------------------------ state

  const S = {
    token: null,
    schema: null,
    recipes: new Map(), // key -> recipe
    current: null, // key of the selected recipe
    rendered: null, // JSON of the recipe the form was built from
    values: new Map(), // key -> Map(param -> value) for supplied values only
    shown: new Map(), // key -> Set(param) whose errors are shown
    serverErrors: {},
    choices: new Map(), // "key|param" -> { state, values, error }
    collapsed: new Set(), // module keys collapsed in the tree
    runs: [], // history from the server
    views: new Map(), // run id -> RunView
    lastRunFor: new Map(), // recipe key -> run id shown under its form
    viewing: null, // run id whose output is visible
    schemaRetry: null,
  };

  // ------------------------------------------------------------------ token

  function takeToken() {
    const m = /^#token=([0-9A-Za-z]+)(?:&(.*))?$/.exec(location.hash);
    let stored = null;
    if (m) {
      try { sessionStorage.setItem('jig-token', m[1]); } catch { /* memory only */ }
      stored = m[1];
      history.replaceState(null, '', location.pathname + location.search + (m[2] ? `#${m[2]}` : ''));
    }
    try { stored = stored || sessionStorage.getItem('jig-token'); } catch { /* ignore */ }
    S.token = stored;
  }

  function setToken(t) {
    S.token = t;
    try { sessionStorage.setItem('jig-token', t); } catch { /* ignore */ }
  }

  // -------------------------------------------------------------------- api

  class ApiError extends Error {
    constructor(status, message, data) {
      super(message);
      this.status = status;
      this.data = data;
    }
  }

  function authHeaders(extra) {
    return Object.assign({ Authorization: `Bearer ${S.token || ''}` }, extra || {});
  }

  async function api(path, opts = {}) {
    const init = { method: opts.method || 'GET', cache: 'no-store', credentials: 'omit', headers: authHeaders() };
    if (opts.body !== undefined) {
      init.headers['Content-Type'] = 'application/json';
      init.body = JSON.stringify(opts.body);
    }
    const res = await fetch(`/api/${path}`, init);
    let data = null;
    try { data = await res.json(); } catch { /* not JSON */ }
    if (res.status === 401) showGate(true);
    if (!res.ok) throw new ApiError(res.status, (data && data.error) || `${res.status} ${res.statusText}`, data);
    return data;
  }

  /** Read a server-sent-event stream with fetch (so we can send the token). */
  async function readEvents(path, onEvent, signal) {
    const res = await fetch(`/api/${path}`, { headers: authHeaders(), cache: 'no-store', credentials: 'omit', signal });
    if (res.status === 401) showGate(true);
    if (!res.ok) {
      let msg = `${res.status} ${res.statusText}`;
      try { msg = (await res.json()).error || msg; } catch { /* ignore */ }
      throw new ApiError(res.status, msg);
    }
    const reader = res.body.pipeThrough(new TextDecoderStream()).getReader();
    let buf = '';
    for (;;) {
      const { value, done } = await reader.read();
      if (done) return;
      buf += value;
      let cut;
      while ((cut = buf.indexOf('\n\n')) >= 0) {
        const block = buf.slice(0, cut);
        buf = buf.slice(cut + 2);
        let id = null;
        const data = [];
        for (const line of block.split('\n')) {
          if (line.startsWith('id:')) id = Number(line.slice(3).trim());
          else if (line.startsWith('data:')) data.push(line.slice(5).replace(/^ /, ''));
        }
        if (data.length) {
          let ev = null;
          try { ev = JSON.parse(data.join('\n')); } catch { continue; }
          onEvent(id, ev);
        }
      }
    }
  }

  // ----------------------------------------------------------------- banner

  function banner(title, text, warn) {
    const b = $('banner');
    if (!title) { b.hidden = true; return; }
    $('banner-title').textContent = title;
    $('banner-text').textContent = text || '';
    b.classList.toggle('warn', !!warn);
    b.hidden = false;
  }

  let connected = true;
  let schemaBroken = false;
  function refreshBanner(errorText) {
    if (!connected) banner('Lost connection to jig. Retrying…', 'Is `jig --ui` still running?', true);
    else if (schemaBroken) banner('The jigfile has errors; showing the last good version.', errorText);
    else banner(null);
  }

  // ----------------------------------------------------------------- schema

  async function loadSchema() {
    clearTimeout(S.schemaRetry);
    let schema;
    try {
      schema = await api('schema');
    } catch (e) {
      if (e.status === 401) return;
      schemaBroken = true;
      refreshBanner(e.message);
      if (!S.schema) renderView();
      S.schemaRetry = setTimeout(loadSchema, 3000);
      return;
    }
    schemaBroken = false;
    refreshBanner();
    S.schema = schema;
    S.recipes = new Map();
    S.choices.clear();
    const walk = (m) => {
      for (const r of m.recipes) S.recipes.set(keyOf(r.path), r);
      for (const c of m.modules) walk(c);
    };
    walk(schema.root);
    const p = schema.jigfile || '';
    const parts = p.split(/[\\/]/).filter(Boolean);
    const dir = parts.length > 1 ? parts[parts.length - 2] : '';
    $('project').textContent = dir ? `${dir}/${parts[parts.length - 1]}` : p;
    $('project').title = p;
    document.title = dir ? `jig · ${dir}` : 'jig';
    renderTree();
    route();
  }

  // ------------------------------------------------------------------- tree

  function renderTree() {
    const tree = $('tree');
    const body = renderModule(S.schema.root);
    tree.replaceChildren(body.childElementCount ? body : h('p', { class: 'tree-empty', text: 'No recipes.' }));
    markCurrent();
    applySearch();
  }

  function groupItems(m) {
    const items = [
      ...m.recipes.filter((r) => !r.private).map((r) => ({ group: r.group, recipe: r })),
      ...m.modules.filter((c) => !c.private).map((c) => ({ group: c.group, module: c })),
    ];
    const groups = new Map([[null, []]]);
    for (const it of items) {
      const g = it.group || null;
      if (!groups.has(g)) groups.set(g, []);
      groups.get(g).push(it);
    }
    return groups;
  }

  function renderModule(m) {
    const wrap = h('div', {});
    for (const [group, items] of groupItems(m)) {
      if (!items.length) continue;
      const list = h('ul', {}, items.map((it) => h('li', {}, it.recipe ? recipeLink(it.recipe, m) : moduleNode(it.module))));
      wrap.append(h('section', { class: 'tree-group' }, group && h('h3', { class: 'group-heading', text: group }), list));
    }
    return wrap;
  }

  function recipeLink(r, m) {
    const key = keyOf(r.path);
    const summary = (r.doc || '').split('\n')[0].trim();
    const search = [r.path.join(' '), ...r.aliases, summary].join(' ').toLowerCase();
    return h('a', { class: 'recipe-link', href: `#/${key}`, 'data-key': key, 'data-search': search },
      h('span', { class: 'recipe-name', text: r.name }),
      summary && h('span', { class: 'recipe-desc', text: summary }),
      m.default_recipe === r.name && h('span', { class: 'tag', text: 'default' }));
  }

  function moduleNode(m) {
    const key = keyOf(m.path);
    const summary = (m.doc || '').split('\n')[0].trim();
    const d = h('details', { class: 'module', open: !S.collapsed.has(key), 'data-key': key },
      h('summary', {}, h('span', { class: 'module-name', text: m.name }),
        summary && h('span', { class: 'recipe-desc', text: summary })),
      h('div', { class: 'module-body' }, renderModule(m)));
    d.addEventListener('toggle', () => {
      if ($('search').value.trim()) return; // opened by the search, not the user
      if (d.open) S.collapsed.delete(key); else S.collapsed.add(key);
    });
    return d;
  }

  function markCurrent() {
    for (const a of document.querySelectorAll('.recipe-link')) {
      if (a.dataset.key === S.current) a.setAttribute('aria-current', 'page');
      else a.removeAttribute('aria-current');
    }
  }

  function applySearch() {
    const terms = $('search').value.toLowerCase().split(/\s+/).filter(Boolean);
    const tree = $('tree');
    for (const a of tree.querySelectorAll('.recipe-link')) {
      a.parentElement.hidden = !terms.every((t) => a.dataset.search.includes(t));
    }
    // Hide empty groups and modules, innermost first; open modules while searching.
    const sections = [...tree.querySelectorAll('.tree-group, details.module')].reverse();
    for (const el of sections) {
      const visible = el.querySelector('li:not([hidden]) > .recipe-link') !== null;
      const target = el.tagName === 'DETAILS' ? el.parentElement : el;
      target.hidden = !visible;
      if (el.tagName === 'DETAILS') el.open = terms.length ? true : !S.collapsed.has(el.dataset.key);
    }
  }

  function navItems() {
    return [...$('tree').querySelectorAll('.recipe-link, details.module > summary')].filter((el) => el.offsetParent !== null);
  }

  function onTreeKey(e) {
    const items = navItems();
    const i = items.indexOf(document.activeElement);
    if (i < 0) return;
    const el = items[i];
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (items[i + 1]) items[i + 1].focus();
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (i > 0) items[i - 1].focus(); else $('search').focus();
    } else if (e.key === 'Home') {
      e.preventDefault();
      items[0].focus();
    } else if (e.key === 'End') {
      e.preventDefault();
      items[items.length - 1].focus();
    } else if (el.tagName === 'SUMMARY' && (e.key === 'ArrowRight' || e.key === 'ArrowLeft')) {
      e.preventDefault();
      el.parentElement.open = e.key === 'ArrowRight';
    }
  }

  function onSearchKey(e) {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      const first = navItems()[0];
      if (first) first.focus();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const first = navItems().find((el) => el.classList.contains('recipe-link'));
      if (first) location.hash = first.getAttribute('href');
    } else if (e.key === 'Escape') {
      $('search').value = '';
      applySearch();
      $('search').blur();
    }
  }

  // ------------------------------------------------------------ routing

  function route() {
    const m = /^#\/(.+)$/.exec(location.hash);
    let key = null;
    try { key = m ? decodeURIComponent(m[1]).replace(/\/+$/, '') : null; } catch { key = null; }
    if (key !== S.current) {
      S.current = key;
      S.rendered = null;
      S.serverErrors = {};
      S.viewing = key ? S.lastRunFor.get(key) || null : null;
    }
    markCurrent();
    markHistory();
    renderView();
  }

  // --------------------------------------------------------------- types

  function knownDefault(p) {
    if (p.default && p.default.value !== null && p.default.value !== undefined) return p.default.value;
    if (p.kind === 'option' && p.type.kind === 'bool' && !p.default) return false;
    return undefined;
  }

  function defaultText(p) {
    const d = knownDefault(p);
    if (d !== undefined) return Array.isArray(d) ? d.map(String).join(' ') : String(d);
    return p.default ? p.default.source : '';
  }

  function intText(raw) {
    const s = String(raw).trim().replace(/^\+/, '');
    return /^-?\d+$/.test(s) ? BigInt(s).toString() : null;
  }

  function floatValue(raw) {
    const s = String(raw).trim();
    if (!/^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$/.test(s)) return null;
    const x = Number(s);
    return Number.isFinite(x) ? x : null;
  }

  function rangeError(n, min, max) {
    const big = typeof n === 'bigint';
    const lo = min == null ? null : big ? BigInt(min) : min;
    const hi = max == null ? null : big ? BigInt(max) : max;
    if ((lo === null || n >= lo) && (hi === null || n <= hi)) return null;
    if (lo !== null && hi !== null) return `${n} is not between ${min} and ${max}`;
    if (lo !== null) return `${n} is less than the minimum ${min}`;
    return `${n} is greater than the maximum ${max}`;
  }

  /** Same rules (and messages) as `Type::parse` in jig-model. */
  function checkScalar(t, raw) {
    switch (t.kind) {
      case 'int': {
        const s = intText(raw);
        if (s === null) return `expected an integer, got \`${raw}\``;
        return rangeError(BigInt(s), t.min, t.max);
      }
      case 'float': {
        const x = floatValue(raw);
        if (x === null) return `expected a number, got \`${raw}\``;
        return rangeError(x, t.min, t.max);
      }
      case 'enum':
        return t.values.includes(raw) ? null : `expected one of ${t.values.join(', ')}, got \`${raw}\``;
      default:
        return null;
    }
  }

  function validateParam(p, v) {
    if (v === undefined) {
      if (!p.required) return null;
      return p.type.kind === 'list' ? 'at least one value is required' : 'a value is required';
    }
    if (p.type.kind === 'list') {
      for (const item of v) {
        const e = checkScalar(p.type.item, item);
        if (e) return e;
      }
      return null;
    }
    return checkScalar(p.type, v);
  }

  /** The JSON value sent for a form value. */
  function jsonScalar(t, raw) {
    switch (t.kind) {
      case 'bool': return raw === true || raw === 'true';
      case 'int': {
        const s = intText(raw);
        if (s === null) return String(raw);
        const n = Number(s);
        return Number.isSafeInteger(n) ? n : s;
      }
      case 'float': {
        const x = floatValue(raw);
        return x === null ? String(raw) : x;
      }
      default: return String(raw);
    }
  }

  function jsonValue(p, v) {
    return p.type.kind === 'list' ? v.map((i) => jsonScalar(p.type.item, i)) : jsonScalar(p.type, v);
  }

  /** Text form of a scalar as the CLI would print it. */
  function textScalar(t, raw) {
    if (t.kind === 'int') return intText(raw) ?? String(raw);
    if (t.kind === 'float') { const x = floatValue(raw); return x === null ? String(raw) : String(x); }
    return String(raw);
  }

  function sameAsDefault(p, v) {
    const d = knownDefault(p);
    if (d === undefined) return false;
    if (p.type.kind === 'list') {
      return Array.isArray(d) && d.length === v.length && d.every((x, i) => String(x) === textScalar(p.type.item, v[i]));
    }
    if (p.type.kind === 'bool') return d === v;
    return String(d) === textScalar(p.type, v);
  }

  /** Untouched, emptied or equal-to-default values are "not supplied". */
  function normalise(p, v) {
    if (v === undefined || v === null) return undefined;
    if (p.type.kind !== 'bool' && p.type.kind !== 'list' && String(v) === '') return undefined;
    if (Array.isArray(v) && v.length === 0) return undefined;
    if (sameAsDefault(p, v)) return undefined;
    return v;
  }

  // ------------------------------------------------- equivalent command

  /** Shell quoting as in DESIGN.md 1.7 (same as command.rs). */
  function quote(w) {
    return w !== '' && /^[A-Za-z0-9_@%+=:,./-]+$/.test(w) ? w : `'${w.replace(/'/g, "'\\''")}'`;
  }

  const REDACTED = '••••';

  function words(t, v) {
    const item = t.kind === 'list' ? t.item : t;
    const one = (x) => (item.kind === 'secret' ? REDACTED : quote(textScalar(item, x)));
    return Array.isArray(v) ? v.map(one) : [one(v)];
  }

  function commandLine(r, values) {
    const head = ['jig', ...r.path.map(quote)];
    const pos = r.params.filter((p) => p.kind === 'positional');
    let last = -1;
    pos.forEach((p, i) => { if (values.has(p.name)) last = i; });
    const posWords = [];
    for (const p of pos.slice(0, last + 1)) {
      let v = values.get(p.name);
      if (v === undefined) v = knownDefault(p);
      if (v === undefined) posWords.push(`<${p.name}>`);
      else posWords.push(...words(p.type, v));
    }
    const optWords = [];
    for (const p of r.params.filter((q) => q.kind === 'option')) {
      if (!values.has(p.name)) continue;
      const v = values.get(p.name);
      if (p.type.kind === 'bool') {
        if (v === true) optWords.push(`--${p.name}`);
        else if (p.negatable) optWords.push(`--no-${p.name}`);
        continue;
      }
      for (const w of words(p.type, v)) optWords.push(`--${p.name}`, w);
    }
    if (posWords.some((w) => w.startsWith('-'))) return [...head, ...optWords, '--', ...posWords].join(' ');
    return [...head, ...posWords, ...optWords].join(' ');
  }

  // ------------------------------------------------------------ the view

  function currentRecipe() {
    return S.current ? S.recipes.get(S.current) || null : null;
  }

  function values() {
    if (!S.values.has(S.current)) S.values.set(S.current, new Map());
    return S.values.get(S.current);
  }

  function shown() {
    if (!S.shown.has(S.current)) S.shown.set(S.current, new Set());
    return S.shown.get(S.current);
  }

  function renderView() {
    const view = $('view');
    if (!S.token) return;
    if (!S.schema) {
      view.replaceChildren(h('div', { class: 'empty' }, h('p', { text: schemaBroken ? 'The jigfile could not be loaded.' : 'Loading…' })));
      return;
    }
    const r = currentRecipe();
    if (!S.current) {
      S.rendered = null;
      view.replaceChildren(welcome(), runSlot());
      return;
    }
    if (!r) {
      S.rendered = null;
      view.replaceChildren(h('div', { class: 'empty' },
        h('h1', {}, 'No recipe ', h('code', { text: S.current.split('/').join(' ') })),
        h('p', { text: 'It may have been renamed or removed from the jigfile.' })), runSlot());
      placeRun();
      return;
    }
    const json = JSON.stringify(r);
    if (S.rendered === json && view.querySelector('form')) {
      placeRun();
      return;
    }
    // Rebuild, keeping focus and caret where possible.
    const active = document.activeElement;
    const focusId = active && view.contains(active) ? active.id : null;
    const caret = focusId && typeof active.selectionStart === 'number' ? [active.selectionStart, active.selectionEnd] : null;
    S.rendered = json;
    // Drop values of parameters that no longer exist.
    const vals = values();
    for (const name of [...vals.keys()]) if (!r.params.some((p) => p.name === name)) vals.delete(name);
    view.replaceChildren(recipeView(r));
    updateCommand();
    for (const p of r.params) updateField(p);
    placeRun();
    if (focusId) {
      const el = $(focusId);
      if (el) {
        el.focus();
        if (caret) try { el.setSelectionRange(caret[0], caret[1]); } catch { /* not a text input */ }
      }
    }
  }

  function welcome() {
    const root = S.schema.root;
    const def = root.default_recipe;
    return h('div', { class: 'empty' },
      h('h1', { text: 'Pick a recipe' }),
      h('p', { text: 'Choose a recipe on the left to see its parameters, fill in the form and run it. The equivalent command line is shown as you go, so you can copy it into a terminal.' }),
      def && h('p', {}, 'The default recipe is ', h('a', { href: `#/${def}` }, h('code', { text: def })), '.'),
      h('div', { class: 'keys' },
        h('kbd', { text: '/' }), h('span', { text: 'Search recipes' }),
        h('kbd', { text: '↑ ↓' }), h('span', { text: 'Move through the list' }),
        h('kbd', { text: 'Enter' }), h('span', { text: 'Open the recipe' }),
        h('kbd', { text: 'Ctrl Enter' }), h('span', { text: 'Run the open recipe' })));
  }

  function recipeView(r) {
    const doc = (r.doc || '').trim();
    const [summary, ...rest] = doc.split('\n');
    const more = rest.join('\n').trim();
    const modPath = r.path.slice(0, -1);
    const form = h('form', {
      class: 'form', id: 'form', novalidate: true,
      onsubmit: (e) => { e.preventDefault(); runCurrent(); },
      // Plain Enter in a field must not start a command; Ctrl/Cmd+Enter does.
      onkeydown: (e) => { if (e.key === 'Enter' && !e.ctrlKey && !e.metaKey && e.target.tagName === 'INPUT') e.preventDefault(); },
    });
    if (r.params.length) for (const p of r.params) form.append(renderField(r, p));
    else form.append(h('p', { class: 'form-empty', text: 'This recipe takes no parameters.' }));
    const file = (r.source.file || '').split('/').pop();
    return h('article', { class: 'recipe', 'aria-labelledby': 'recipe-title' },
      h('div', { class: 'title-row' },
        h('h1', { class: 'title', id: 'recipe-title' },
          modPath.length ? h('span', { class: 'mod', text: `${modPath.join(' ')} ` }) : null, r.name),
        r.aliases.length ? h('span', { class: 'tag', text: `alias ${r.aliases.join(', ')}` }) : null,
        r.group ? h('span', { class: 'tag', text: `group: ${r.group}` }) : null,
        r.confirm ? h('span', { class: 'tag accent', text: 'asks to confirm' }) : null),
      summary ? h('p', { class: 'summary', text: summary }) : null,
      more ? h('p', { class: 'doc', text: more }) : null,
      h('div', { class: 'meta' },
        r.dependencies.length ? h('span', {}, 'Runs first: ', r.dependencies.map((d, i) => [i ? ', ' : '', h('code', { text: d })])) : null,
        h('span', { title: r.source.file }, 'Defined in ', h('code', { text: `${file}:${r.source.line}` }))),
      form,
      h('div', { class: 'command-bar' },
        h('span', { class: 'prompt', 'aria-hidden': 'true', text: '$' }),
        h('code', { class: 'command', id: 'command', 'aria-label': 'Equivalent command', 'aria-live': 'off' }),
        h('button', { type: 'button', class: 'btn small', id: 'copy-command', onclick: (e) => copyText($('command').textContent, e.currentTarget) }, 'Copy')),
      h('div', { class: 'actions' },
        h('button', { type: 'submit', form: 'form', class: 'btn primary', id: 'run-button' }, 'Run', h('kbd', { text: navigator.platform.startsWith('Mac') ? '⌘↵' : 'Ctrl+↵' })),
        h('span', { class: 'form-status', id: 'form-status', role: 'status' })),
      r.examples.length ? h('section', { class: 'examples' }, h('h2', { text: 'Examples' }),
        h('ul', {}, r.examples.map((ex) => h('li', {}, h('code', { text: ex.command }), ex.description ? h('span', { class: 'ex-desc', text: ex.description }) : null)))) : null,
      runSlot());
  }

  function runSlot() {
    return h('div', { id: 'run-slot' });
  }

  // ---------------------------------------------------------------- fields

  function fieldId(p) { return `p-${p.name}`; }

  function setValue(p, v, rerender) {
    const vals = values();
    const n = normalise(p, v);
    if (n === undefined) vals.delete(p.name); else vals.set(p.name, n);
    shown().add(p.name);
    delete S.serverErrors[p.name];
    if (rerender) rerenderField(p);
    updateField(p);
    updateCommand();
  }

  function rerenderField(p) {
    const r = currentRecipe();
    const old = document.querySelector(`.field[data-param="${CSS.escape(p.name)}"]`);
    if (!r || !old) return;
    const fresh = renderField(r, p);
    old.replaceWith(fresh);
    updateField(p);
  }

  function updateField(p) {
    const el = document.querySelector(`.field[data-param="${CSS.escape(p.name)}"]`);
    if (!el) return;
    const v = values().get(p.name);
    el.classList.toggle('touched', v !== undefined);
    const err = S.serverErrors[p.name] || (shown().has(p.name) ? validateParam(p, v) : null);
    const out = el.querySelector('.error');
    out.textContent = err || '';
    out.hidden = !err;
    el.classList.toggle('invalid', !!err);
    const ctl = el.querySelector('[data-main]');
    if (ctl) ctl.setAttribute('aria-invalid', err ? 'true' : 'false');
  }

  function updateCommand() {
    const r = currentRecipe();
    const el = $('command');
    if (r && el) el.textContent = commandLine(r, values());
  }

  function renderField(r, p) {
    const id = fieldId(p);
    const t = p.type;
    const item = t.kind === 'list' ? t.item : t;
    const helpId = `${id}-help`;
    const errId = `${id}-error`;
    const isOption = p.kind === 'option';
    const grouped = (t.kind === 'enum' && t.values.length <= 4) || (t.kind === 'list' && (item.kind === 'enum' || item.kind === 'choices'));
    const labelId = `${id}-label`;
    const nameText = isOption ? `--${p.name}` : p.name;
    const label = grouped
      ? h('span', { class: 'field-name', id: labelId }, nameText, p.short ? h('span', { class: 'short', text: `, -${p.short}` }) : null)
      : h('label', { class: 'field-name', id: labelId, for: id }, nameText, p.short ? h('span', { class: 'short', text: `, -${p.short}` }) : null);
    const typeText = isOption ? typeLabel(p) : `${typeLabel(p)} · positional`;
    const def = defaultText(p);
    const ctx = { r, p, id, describedBy: `${helpId} ${errId}`, labelId };
    const body = h('div', { class: 'field-body' },
      h('div', { class: 'control' }, control(ctx), h('button', { type: 'button', class: 'reset', onclick: () => setValue(p, undefined, true), 'aria-label': `Reset ${nameText} to its default` }, 'reset')),
      h('p', { class: 'help', id: helpId },
        p.doc || null,
        p.default && t.kind !== 'bool' ? h('span', { class: 'default-note' }, p.doc ? ' · ' : '', 'default ', h('code', { text: p.default.value != null && def !== '' ? def : p.default.source })) : null,
        p.default && t.kind === 'bool' && knownDefault(p) === undefined ? h('span', { class: 'default-note' }, p.doc ? ' · ' : '', 'default ', h('code', { text: p.default.source })) : null,
        p.default && p.default.env ? h('span', { class: 'default-note' }, ' · from ', h('code', { text: `$${p.default.env}` })) : null),
      h('p', { class: 'error', id: errId, hidden: true }));
    return h('div', { class: 'field', 'data-param': p.name, role: grouped ? 'group' : null, 'aria-labelledby': grouped ? labelId : null },
      h('div', { class: 'field-label' }, label,
        h('div', { class: 'field-tags' },
          p.required ? h('span', { class: 'tag req', text: 'required' }) : null,
          h('span', { class: 'field-type', text: typeText }))),
      body);
  }

  function typeLabel(p) {
    const t = p.type;
    const one = (x) => {
      switch (x.kind) {
        case 'int': case 'float':
          return x.min == null && x.max == null ? x.kind : `${x.kind}(${x.min ?? ''}..${x.max ?? ''})`;
        case 'path': return x.must && x.must !== 'any' ? `path(${x.must})` : 'path';
        case 'enum': return x.values.map((v) => `"${v}"`).join(' | ');
        case 'choices': return `choices(${x.source})`;
        default: return x.kind;
      }
    };
    return t.kind === 'list' ? `[${one(t.item)}]` : one(t);
  }

  function control(ctx) {
    const { p } = ctx;
    const t = p.type;
    switch (t.kind) {
      case 'bool': return boolControl(ctx);
      case 'enum': return t.values.length <= 4 ? segmented(ctx, t.values) : selectControl(ctx, t.values);
      case 'choices': return choicesControl(ctx);
      case 'int': case 'float': return numberControl(ctx);
      case 'list':
        if (t.item.kind === 'enum') return toggleChips(ctx, t.item.values);
        if (t.item.kind === 'choices') return choicesChips(ctx);
        return chipsEditor(ctx);
      default: return textControl(ctx);
    }
  }

  function current(p) {
    return values().get(p.name);
  }

  function boolControl({ p, id, describedBy }) {
    const v = current(p);
    const d = knownDefault(p);
    const on = v !== undefined ? v : d === true;
    const input = h('input', {
      type: 'checkbox', role: 'switch', class: 'switch', id, 'data-main': true, 'aria-describedby': describedBy,
      checked: on, indeterminate: v === undefined && d === undefined,
    });
    const state = h('span', { class: 'switch-label', text: on ? 'true' : 'false' });
    input.addEventListener('change', () => {
      state.textContent = input.checked ? 'true' : 'false';
      setValue(p, input.checked);
    });
    return [input, state];
  }

  function segmented({ p, id, describedBy }, options) {
    const v = current(p);
    const d = knownDefault(p);
    const sel = v !== undefined ? v : d;
    return h('div', { class: 'segmented', role: 'radiogroup', 'aria-labelledby': `${id}-label`, 'aria-describedby': describedBy, 'data-main': true },
      options.map((o, i) => {
        const input = h('input', { type: 'radio', name: id, value: o, id: i === 0 ? id : `${id}-${i}`, checked: sel === o });
        input.addEventListener('change', () => { if (input.checked) setValue(p, o); });
        return h('label', {}, input, h('span', { text: o }));
      }));
  }

  function selectControl({ p, id, describedBy }, options) {
    const v = current(p);
    const def = defaultText(p);
    const select = h('select', { class: `select${def ? ' has-default' : ''}`, id, 'data-main': true, 'aria-describedby': describedBy },
      h('option', { value: '', text: def ? `default (${def})` : 'choose…' }),
      options.map((o) => h('option', { value: o, text: o, selected: v === o })));
    select.addEventListener('change', () => setValue(p, select.value || undefined));
    return select;
  }

  function choicesKey(r, p) { return `${keyOf(r.path)}|${p.name}`; }

  async function loadChoices(r, p, force) {
    const k = choicesKey(r, p);
    const c = S.choices.get(k);
    if (c && !force && (c.state === 'loading' || c.state === 'ok')) return;
    const entry = { state: 'loading' };
    S.choices.set(k, entry);
    refreshChoices(r, p);
    try {
      const d = await api(`choices?recipe=${encodeURIComponent(keyOf(r.path))}&param=${encodeURIComponent(p.name)}`);
      entry.state = 'ok';
      entry.values = d.values;
    } catch (e) {
      entry.state = 'error';
      entry.error = e.message;
    }
    if (S.choices.get(k) === entry) refreshChoices(r, p);
  }

  function choicesStatus(r, p) {
    const c = S.choices.get(choicesKey(r, p));
    if (!c) return h('span', { class: 'choices-status' });
    if (c.state === 'loading') return h('span', { class: 'choices-status', role: 'status', text: 'loading values…' });
    if (c.state === 'error') {
      return h('span', { class: 'choices-status err', role: 'alert' }, `could not list values: ${c.error}`,
        h('button', { type: 'button', class: 'btn small', onclick: () => loadChoices(r, p, true) }, 'Retry'));
    }
    return h('span', { class: 'choices-status', text: `${c.values.length} value${c.values.length === 1 ? '' : 's'}` });
  }

  function refreshChoices(r, p) {
    if (currentRecipe() !== r) return;
    const field = document.querySelector(`.field[data-param="${CSS.escape(p.name)}"]`);
    if (!field) return;
    const status = field.querySelector('.choices-status');
    if (status) status.replaceWith(choicesStatus(r, p));
    const c = S.choices.get(choicesKey(r, p));
    if (!c || c.state !== 'ok') return;
    const select = field.querySelector('select');
    if (select) {
      const v = current(p);
      const keep = select.value;
      const opts = [...c.values];
      if (v !== undefined && !opts.includes(v)) opts.unshift(v);
      select.replaceChildren(select.options[0], ...opts.map((o) => h('option', { value: o, text: o, selected: (keep || v) === o })));
    }
    const chips = field.querySelector('.chips.toggles');
    if (chips) chips.replaceWith(toggleChipsEl(p, c.values, `${fieldId(p)}-label`));
  }

  function choicesControl(ctx) {
    const { r, p } = ctx;
    const v = current(p);
    const c = S.choices.get(choicesKey(r, p));
    const opts = c && c.state === 'ok' ? [...c.values] : [];
    if (v !== undefined && !opts.includes(v)) opts.unshift(v);
    const select = selectControl(ctx, opts);
    const load = () => loadChoices(r, p, false);
    select.addEventListener('focus', load);
    select.addEventListener('pointerdown', load);
    return [select, choicesStatus(r, p)];
  }

  function numberControl({ p, id, describedBy }) {
    const t = p.type;
    const v = current(p);
    const def = defaultText(p);
    const isInt = t.kind === 'int';
    const input = h('input', {
      type: 'number', class: 'num', id, 'data-main': true, 'aria-describedby': describedBy,
      inputmode: isInt ? 'numeric' : 'decimal', step: isInt ? '1' : 'any',
      min: t.min ?? null, max: t.max ?? null, placeholder: def || null, value: v ?? '',
    });
    const parts = [input];
    const span = t.min != null && t.max != null ? t.max - t.min : Infinity;
    if (span > 0 && (isInt ? span <= 200 : span <= 1000)) {
      const d = knownDefault(p);
      const slider = h('input', {
        type: 'range', class: 'range', min: t.min, max: t.max, step: isInt ? '1' : String(span / 100),
        'aria-label': `${p.name} slider`, tabindex: '-1',
        value: v ?? (d !== undefined ? d : t.min),
      });
      slider.addEventListener('input', () => {
        input.value = slider.value;
        setValue(p, slider.value);
      });
      input.addEventListener('input', () => {
        const x = Number(input.value);
        if (input.value !== '' && Number.isFinite(x)) slider.value = String(x);
      });
      parts.push(slider);
    }
    input.addEventListener('input', () => {
      if (input.validity.badInput) {
        values().set(p.name, input.value || 'not a number');
        shown().add(p.name);
        updateField(p);
        return;
      }
      setValue(p, input.value);
    });
    return parts;
  }

  function textControl({ p, id, describedBy }) {
    const t = p.type;
    const v = current(p);
    const kind = t.kind;
    const input = h('input', {
      type: kind === 'secret' ? 'password' : 'text',
      class: `text${kind === 'path' || kind === 'secret' ? ' mono' : ''}`,
      id, 'data-main': true, 'aria-describedby': describedBy, value: v ?? '',
      placeholder: kind === 'secret' ? (p.default ? 'default' : '') : defaultText(p) || null,
      autocomplete: kind === 'secret' ? 'new-password' : 'off', spellcheck: 'false',
    });
    input.addEventListener('input', () => setValue(p, input.value));
    return input;
  }

  function chipsEditor({ p, id, describedBy }) {
    const item = p.type.item;
    const list = [...(current(p) || [])];
    const box = h('div', { class: 'chips', 'data-main': true });
    const input = h('input', {
      class: 'chip-input', id, 'aria-describedby': describedBy, autocomplete: 'off', spellcheck: 'false',
      type: item.kind === 'secret' ? 'password' : 'text',
      placeholder: list.length ? '' : `${defaultText(p) ? `default: ${defaultText(p)} · ` : ''}type and press Enter`,
    });
    const commit = () => {
      const text = input.value;
      if (text === '') return true;
      const err = checkScalar(item, text);
      if (err) {
        S.serverErrors[p.name] = err;
        updateField(p);
        return false;
      }
      list.push(item.kind === 'int' ? intText(text) : text);
      input.value = '';
      setValue(p, [...list]);
      draw();
      return true;
    };
    const draw = () => {
      box.replaceChildren(...list.map((x, i) => h('span', { class: 'chip' },
        item.kind === 'secret' ? REDACTED : x,
        h('button', {
          type: 'button', 'aria-label': `Remove ${item.kind === 'secret' ? 'value' : x}`, text: '×',
          onclick: () => { list.splice(i, 1); setValue(p, [...list]); draw(); input.focus(); },
        }))), input);
    };
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') {
        e.preventDefault();
        if (!(e.ctrlKey || e.metaKey)) commit();
      } else if (e.key === 'Backspace' && input.value === '' && list.length) {
        list.pop();
        setValue(p, [...list]);
        draw();
        input.focus();
      }
    });
    input.addEventListener('blur', () => { commit(); });
    box.addEventListener('click', (e) => { if (e.target === box) input.focus(); });
    draw();
    return box;
  }

  function toggleChipsEl(p, options, labelId) {
    const sel = new Set((current(p) || knownDefault(p) || []).map(String));
    const touched = current(p) !== undefined;
    return h('div', { class: 'chips toggles', role: 'group', 'aria-labelledby': labelId, 'data-main': true },
      options.length ? options.map((o, i) => h('button', {
        type: 'button', class: 'chip-toggle', id: i === 0 ? fieldId(p) : null,
        'aria-pressed': sel.has(o) ? 'true' : 'false', title: touched ? null : (sel.has(o) ? 'default' : null),
        onclick: (e) => {
          const b = e.currentTarget;
          const on = b.getAttribute('aria-pressed') !== 'true';
          b.setAttribute('aria-pressed', String(on));
          const chosen = [...b.parentElement.querySelectorAll('.chip-toggle[aria-pressed="true"]')].map((x) => x.textContent);
          setValue(p, chosen);
        },
      }, o)) : h('span', { class: 'help', text: 'no values loaded' }));
  }

  function toggleChips({ p, labelId }, options) {
    return toggleChipsEl(p, options, labelId);
  }

  function choicesChips({ r, p, labelId }) {
    const c = S.choices.get(choicesKey(r, p));
    const opts = c && c.state === 'ok' ? [...c.values] : [];
    for (const v of current(p) || []) if (!opts.includes(v)) opts.push(v);
    const chips = toggleChipsEl(p, opts, labelId);
    if (!c) setTimeout(() => loadChoices(r, p, false), 0);
    return [chips, choicesStatus(r, p)];
  }

  // ------------------------------------------------------------- running

  function confirmDialog(r, cmd) {
    const dlg = $('confirm');
    $('confirm-title').textContent = `Run ${r.path.join(' ')}?`;
    $('confirm-text').textContent = 'This recipe asks for confirmation before it runs. jig will show its own prompt text in the output.';
    $('confirm-command').textContent = cmd;
    return new Promise((resolve) => {
      const done = (answer) => {
        $('confirm-yes').onclick = null;
        $('confirm-no').onclick = null;
        dlg.oncancel = null;
        if (dlg.open) dlg.close();
        resolve(answer);
      };
      $('confirm-yes').onclick = () => done(true);
      $('confirm-no').onclick = () => done(false);
      dlg.oncancel = (e) => { e.preventDefault(); done(false); };
      dlg.showModal();
      $('confirm-no').focus();
    });
  }

  async function runCurrent() {
    const r = currentRecipe();
    if (!r || $('confirm').open) return;
    const vals = values();
    const status = $('form-status');
    let first = null;
    for (const p of r.params) {
      shown().add(p.name);
      updateField(p);
      if (!first && validateParam(p, vals.get(p.name))) first = p;
    }
    if (first) {
      status.textContent = 'Fix the highlighted fields first.';
      const el = $(fieldId(first));
      if (el) el.focus();
      return;
    }
    status.textContent = '';
    const cmd = commandLine(r, vals);
    const args = {};
    for (const p of r.params) if (vals.has(p.name)) args[p.name] = jsonValue(p, vals.get(p.name));
    let confirmed = false;
    if (r.confirm) {
      confirmed = await confirmDialog(r, cmd);
      if (!confirmed) return;
    }
    let id;
    try {
      ({ id } = await api('runs', { method: 'POST', body: { recipe: r.path, args, confirmed } }));
    } catch (e) {
      if (e.data && e.data.fields) {
        S.serverErrors = Object.assign({}, e.data.fields);
        for (const p of r.params) updateField(p);
        const unknown = Object.keys(e.data.fields).filter((n) => !r.params.some((p) => p.name === n));
        status.textContent = unknown.length ? `${e.message}: ${unknown.map((n) => `${n}: ${e.data.fields[n]}`).join('; ')}` : 'Fix the highlighted fields first.';
      } else {
        status.textContent = `Could not start: ${e.message}`;
      }
      return;
    }
    const view = new RunView(id, r.path, cmd);
    S.views.set(id, view);
    S.lastRunFor.set(keyOf(r.path), id);
    S.viewing = id;
    placeRun();
    view.el.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
    view.follow();
    refreshHistory();
  }

  function placeRun() {
    const slot = $('run-slot');
    if (!slot) return;
    const id = S.viewing;
    if (!id) { slot.replaceChildren(); return; }
    let view = S.views.get(id);
    if (!view) {
      const info = S.runs.find((x) => x.id === id);
      view = new RunView(id, info ? info.recipe : null, info ? info.command : null);
      S.views.set(id, view);
      view.follow();
    }
    if (slot.firstChild !== view.el) slot.replaceChildren(view.el);
    view.scroll();
    markHistory();
    pruneViews();
  }

  function pruneViews() {
    // Keep the views of the last few runs; others are re-fetched on demand.
    const keep = new Set([S.viewing, ...S.lastRunFor.values()]);
    const ids = [...S.views.keys()];
    for (const id of ids.slice(0, Math.max(0, ids.length - 12))) {
      const v = S.views.get(id);
      if (!keep.has(id) && v.finished) { v.close(); S.views.delete(id); }
    }
  }

  // ---------------------------------------------------------------- ANSI

  const CUBE = [0, 95, 135, 175, 215, 255];
  function color256(n) {
    if (n < 16) return n;
    if (n >= 232) { const g = 8 + 10 * (n - 232); return `rgb(${g},${g},${g})`; }
    const i = n - 16;
    return `rgb(${CUBE[Math.floor(i / 36)]},${CUBE[Math.floor(i / 6) % 6]},${CUBE[i % 6]})`;
  }

  const MAX_LINES = 20000;
  // CSI, OSC (BEL or ST terminated), two-byte escapes, newlines, other controls.
  const TOKENS = /\x1b\[([0-?]*)[ -/]*([@-~])|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]|\r\n|\r|\n|[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/g;
  const COMPLETE = /^(?:\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_])/;

  /** Renders terminal output (SGR styles, \r overwrites) into a container. */
  class Ansi {
    constructor(el) {
      this.el = el;
      this.pending = '';
      this.line = null;
      this.cr = false;
      this.lines = 0;
      this.clipped = false;
      this.reset();
    }

    reset() {
      this.st = { fg: null, bg: null, b: false, d: false, i: false, u: false, s: false, inv: false };
    }

    write(text) {
      text = this.pending + text;
      this.pending = '';
      const esc = text.lastIndexOf('\x1b');
      if (esc >= 0 && !COMPLETE.test(text.slice(esc)) && text.length - esc < 4096) {
        // An escape sequence split across chunks: keep it for next time.
        this.pending = text.slice(esc);
        text = text.slice(0, esc);
      }
      let last = 0;
      TOKENS.lastIndex = 0;
      let m;
      while ((m = TOKENS.exec(text))) {
        if (m.index > last) this.text(text.slice(last, m.index));
        last = TOKENS.lastIndex;
        const tok = m[0];
        if (tok === '\n' || tok === '\r\n') this.newline();
        else if (tok === '\r') this.cr = true;
        else if (m[2] === 'm') this.sgr(m[1]);
      }
      if (last < text.length) this.text(text.slice(last));
    }

    sgr(params) {
      const ps = params === '' ? [0] : params.split(/[;:]/).map((x) => (x === '' ? 0 : Number(x)));
      const st = this.st;
      for (let i = 0; i < ps.length; i++) {
        const n = ps[i];
        if (n === 0) this.reset();
        else if (n === 1) st.b = true;
        else if (n === 2) st.d = true;
        else if (n === 3) st.i = true;
        else if (n === 4) st.u = true;
        else if (n === 7) st.inv = true;
        else if (n === 9) st.s = true;
        else if (n === 22) { st.b = false; st.d = false; }
        else if (n === 23) st.i = false;
        else if (n === 24) st.u = false;
        else if (n === 27) st.inv = false;
        else if (n === 29) st.s = false;
        else if (n >= 30 && n <= 37) st.fg = n - 30;
        else if (n === 39) st.fg = null;
        else if (n >= 40 && n <= 47) st.bg = n - 40;
        else if (n === 49) st.bg = null;
        else if (n >= 90 && n <= 97) st.fg = n - 90 + 8;
        else if (n >= 100 && n <= 107) st.bg = n - 100 + 8;
        else if (n === 38 || n === 48) {
          let c = null;
          if (ps[i + 1] === 5) { c = color256(ps[i + 2] & 255); i += 2; }
          else if (ps[i + 1] === 2) { c = `rgb(${ps[i + 2] & 255},${ps[i + 3] & 255},${ps[i + 4] & 255})`; i += 4; }
          if (n === 38) st.fg = c; else st.bg = c;
        }
      }
    }

    ensureLine() {
      if (!this.line) {
        this.line = h('span', { class: 'ln' });
        this.el.append(this.line);
        this.lines++;
        this.clip();
      }
      if (this.cr) {
        this.cr = false;
        this.line.replaceChildren();
      }
      return this.line;
    }

    text(s) {
      if (!s) return;
      const line = this.ensureLine();
      const st = this.st;
      let fg = st.fg;
      let bg = st.bg;
      if (st.inv) { [fg, bg] = [bg ?? 'bg', fg ?? 'fg']; }
      const cls = [];
      const style = {};
      const addColor = (c, fgOrBg) => {
        if (c === null) return;
        if (c === 'bg') cls.push('fbg');
        else if (c === 'fg') cls.push('gfg');
        else if (typeof c === 'number') cls.push(`${fgOrBg === 'color' ? 'f' : 'g'}${c}`);
        else style[fgOrBg] = c;
      };
      addColor(fg, 'color');
      addColor(bg, 'backgroundColor');
      for (const k of ['b', 'd', 'i', 'u', 's']) if (st[k]) cls.push(k);
      const key = cls.join(' ') + JSON.stringify(style);
      const prev = line.lastChild;
      if (prev && prev.nodeType === 1 && prev.dataset.k === key) {
        prev.firstChild.appendData(s);
        return;
      }
      if (!cls.length && !style.color && !style.backgroundColor) {
        if (prev && prev.nodeType === 3) prev.appendData(s); else line.append(s);
        return;
      }
      const span = h('span', { class: cls.join(' ') || null });
      span.dataset.k = key;
      Object.assign(span.style, style);
      span.append(s);
      line.append(span);
    }

    newline() {
      this.cr = false;
      this.ensureLine().append('\n');
      this.line = null;
    }

    /** End the current line and append a block element (step header, note). */
    block(el) {
      if (this.line && this.line.textContent !== '') this.newline();
      this.line = null;
      this.cr = false;
      this.reset();
      this.el.append(el);
      this.lines++;
      this.clip();
    }

    clip() {
      if (this.lines <= MAX_LINES) return;
      let first = this.el.firstChild;
      if (first && first.classList && first.classList.contains('clip-note')) first = first.nextSibling;
      while (this.lines > MAX_LINES && first) {
        const next = first.nextSibling;
        if (first === this.line) break;
        first.remove();
        this.lines--;
        first = next;
      }
      if (!this.clipped) {
        this.clipped = true;
        this.el.prepend(h('span', { class: 'note warn clip-note', text: `Only the last ${MAX_LINES} lines are shown.` }));
      }
    }
  }

  // ------------------------------------------------------------- run view

  function statusText(st, ms) {
    const t = ms != null ? ` after ${fmtDuration(ms)}` : '';
    switch (st.kind) {
      case 'success': return [`Succeeded in ${fmtDuration(ms || 0)}`, 'success'];
      case 'failed': return [`Failed with exit code ${st.code}${t}`, 'failed'];
      case 'signaled': return [`Killed by signal ${st.signal}${t}`, 'failed'];
      case 'cancelled': return [`Cancelled${t}`, 'cancelled'];
      case 'error': return [`Error: ${st.message}`, 'failed'];
      default: return [st.kind, ''];
    }
  }

  class RunView {
    constructor(id, recipe, command) {
      this.id = id;
      this.recipe = recipe;
      this.next = 0;
      this.finished = false;
      this.closed = false;
      this.started = Date.now();
      this.abort = new AbortController();
      this.stick = true;
      this.steps = new Map();
      this.cancelBtn = h('button', { type: 'button', class: 'btn small', onclick: () => this.cancel() }, 'Cancel');
      this.dot = h('span', { class: 'dot running', 'aria-hidden': 'true' });
      this.statusEl = h('span', { class: 'run-status', role: 'status', text: 'starting…' });
      this.out = h('div', { class: 'output', role: 'log', tabindex: '0', 'aria-label': 'Run output' });
      this.jump = h('button', { type: 'button', class: 'btn small jump', hidden: true, onclick: () => { this.stick = true; this.scroll(); } }, 'Jump to latest');
      this.el = h('section', { class: 'run', 'aria-label': `Run ${id}` },
        h('header', { class: 'run-head' }, this.dot,
          h('span', { class: 'run-title', text: recipe ? recipe.join(' ') : `Run ${id}` }),
          this.statusEl, h('span', { class: 'spacer' }), this.cancelBtn,
          h('button', { type: 'button', class: 'btn small', onclick: (e) => copyText(this.plainText(), e.currentTarget) }, 'Copy output')),
        command ? h('div', { class: 'run-cmd' }, h('code', { text: command })) : null,
        this.out, this.jump);
      this.ansi = new Ansi(this.out);
      this.out.addEventListener('scroll', () => {
        const o = this.out;
        this.stick = o.scrollTop + o.clientHeight >= o.scrollHeight - 8;
        this.jump.hidden = this.stick;
      });
    }

    /** The output as plain text: lines, step headers and notes, no scripts. */
    plainText() {
      let text = '';
      for (const n of this.out.childNodes) {
        if (n.nodeType !== 1 || n.classList.contains('script') || n.classList.contains('clip-note')) continue;
        text += n.classList.contains('ln') ? n.textContent : `${n.textContent}\n`;
      }
      return text;
    }

    scroll() {
      if (this.stick && !this.raf) {
        this.raf = requestAnimationFrame(() => {
          this.raf = 0;
          if (this.stick) this.out.scrollTop = this.out.scrollHeight;
        });
      }
    }

    tick() {
      if (!this.finished) this.statusEl.textContent = `running · ${fmtDuration(Date.now() - this.started)}`;
    }

    handle(ev) {
      switch (ev.type) {
        case 'step_started': {
          const info = h('span', { class: 'step-info' });
          this.steps.set(ev.step, info);
          this.ansi.block(h('div', { class: 'step' }, h('span', { class: 'step-mark', 'aria-hidden': 'true', text: '▸' }), ' ', h('span', { text: ev.recipe.join(' ') }), ' ', info));
          if (ev.script && ev.script.trim()) {
            // Interpolated values reach the script through its environment; list them under it.
            const values = (ev.values || []).map((v) => `${v.name}=${v.value}`).join('\n');
            const parts = [h('summary', { text: 'script' }), h('pre', { text: ev.script })];
            if (values) parts.push(h('div', { class: 'script-with', text: 'with' }), h('pre', { text: values }));
            this.ansi.block(h('details', { class: 'script' }, ...parts));
          }
          break;
        }
        case 'output':
          this.ansi.write(ev.data);
          break;
        case 'step_finished': {
          const info = this.steps.get(ev.step);
          if (info) {
            const ok = ev.status.kind === 'success';
            info.textContent = ok ? fmtDuration(ev.duration_ms) : statusText(ev.status, ev.duration_ms)[0].toLowerCase();
            info.classList.toggle('failed', !ok);
          }
          break;
        }
        case 'confirm':
          this.ansi.block(h('span', { class: 'note', text: `${ev.answer ? 'Confirmed' : 'Not confirmed'}: ${ev.message}` }));
          break;
        case 'output_truncated':
          this.ansi.block(h('span', { class: 'note warn', text: `Earlier output was dropped (${Math.round(ev.dropped_bytes / 1024)} KiB) to stay within the server's limit.` }));
          break;
        case 'run_finished': {
          this.finished = true;
          const [text, cls] = statusText(ev.status, ev.duration_ms);
          this.ansi.block(h('span', { class: `final ${cls}`, text }));
          this.statusEl.textContent = text;
          this.statusEl.className = `run-status ${cls}`;
          this.dot.className = `dot ${cls}`;
          this.cancelBtn.hidden = true;
          refreshHistory();
          break;
        }
        default:
          break;
      }
      this.scroll();
    }

    async follow() {
      let failures = 0;
      while (!this.finished && !this.closed) {
        try {
          await readEvents(`runs/${encodeURIComponent(this.id)}/events?from=${this.next}`, (id, ev) => {
            if (id !== null) {
              if (id < this.next) return; // already seen
              this.next = id + 1;
            }
            this.handle(ev);
          }, this.abort.signal);
          failures = 0;
        } catch (e) {
          if (this.closed) return;
          if (e.status === 404 || e.status === 401) {
            this.fail(e.status === 404 ? 'This run is no longer available.' : 'Not authorised.');
            return;
          }
          failures++;
        }
        if (!this.finished && !this.closed) {
          if (failures > 20) { this.fail('Lost the connection to jig.'); return; }
          await sleep(Math.min(5000, 250 * 2 ** failures));
        }
      }
    }

    fail(msg) {
      this.finished = true;
      this.statusEl.textContent = msg;
      this.dot.className = 'dot';
      this.cancelBtn.hidden = true;
      this.ansi.block(h('span', { class: 'note warn', text: msg }));
    }

    async cancel() {
      this.cancelBtn.disabled = true;
      this.statusEl.textContent = 'cancelling…';
      try { await api(`runs/${encodeURIComponent(this.id)}/cancel`, { method: 'POST', body: {} }); } catch (e) {
        this.statusEl.textContent = `could not cancel: ${e.message}`;
        this.cancelBtn.disabled = false;
      }
    }

    close() {
      this.closed = true;
      this.abort.abort();
    }
  }

  // -------------------------------------------------------------- history

  let historyTimer = null;
  async function refreshHistory() {
    clearTimeout(historyTimer);
    try {
      const d = await api('runs');
      S.runs = d.runs;
      renderHistory();
    } catch { /* keep the old list */ }
    const busy = S.runs.some((r) => r.running);
    historyTimer = setTimeout(refreshHistory, busy ? 3000 : 15000);
  }

  function runStatusClass(run) {
    if (run.running) return 'running';
    return statusText(run.status || { kind: '' }, run.duration_ms)[1];
  }

  function renderHistory() {
    const list = $('history');
    if (!S.runs.length) {
      list.replaceChildren(h('li', { class: 'history-empty', text: 'Nothing has run yet.' }));
      return;
    }
    list.replaceChildren(...S.runs.map((run) => h('li', {},
      h('button', {
        type: 'button', class: 'history-item', 'data-id': run.id, title: run.command,
        onclick: () => openRun(run),
      },
      h('span', { class: `dot ${runStatusClass(run)}`, 'aria-hidden': 'true' }),
      h('span', { class: 'history-cmd', text: run.command.replace(/^jig /, '') }),
      h('span', { class: 'history-meta', text: run.running ? 'running' : `${fmtDuration(run.duration_ms)} · ${fmtAgo(run.started_at)}` }),
      h('span', { class: 'visually-hidden', text: run.running ? ', running' : `, ${statusText(run.status || { kind: '' }, run.duration_ms)[0]}` })))));
    markHistory();
  }

  function markHistory() {
    for (const b of document.querySelectorAll('.history-item')) {
      if (b.dataset.id === S.viewing) b.setAttribute('aria-current', 'true'); else b.removeAttribute('aria-current');
    }
  }

  function openRun(run) {
    const key = keyOf(run.recipe);
    S.lastRunFor.set(key, run.id);
    S.viewing = run.id;
    if (S.current === key) placeRun();
    else location.hash = `#/${key}`;
  }

  // ----------------------------------------------------------------- gate

  function showGate(unauthorised) {
    S.token = unauthorised ? null : S.token;
    $('project').textContent = 'not connected';
    const input = h('input', { class: 'text mono', id: 'gate-token', placeholder: 'http://127.0.0.1:…/#token=…', autocomplete: 'off', spellcheck: 'false' });
    const form = h('form', {
      class: 'gate-form', onsubmit: (e) => {
        e.preventDefault();
        const m = /token=([0-9A-Za-z]+)/.exec(input.value) || /^\s*([0-9A-Za-z]{16,})\s*$/.exec(input.value);
        if (!m) { input.setAttribute('aria-invalid', 'true'); return; }
        setToken(m[1]);
        start();
      },
    }, h('label', { class: 'visually-hidden', for: 'gate-token', text: 'URL or access token' }), input, h('button', { class: 'btn primary', type: 'submit' }, 'Connect'));
    $('view').replaceChildren(h('div', { class: 'empty' },
      h('h1', { text: unauthorised ? 'Access token rejected' : 'Access token needed' }),
      h('p', {}, 'This page only works with the link printed by ', h('code', { text: 'jig --ui' }), ' in your terminal: it carries a one-time access token after ', h('code', { text: '#token=' }), '. Open that link, or paste it here.'),
      form));
  }

  // ---------------------------------------------------------------- watch

  let watching = false;
  async function watch() {
    if (watching) return;
    watching = true;
    let delay = 500;
    while (S.token) {
      try {
        await readEvents('events', (_, ev) => {
          if (ev.type === 'connected') {
            delay = 500;
            if (!connected) { connected = true; refreshBanner(); }
            loadSchema();
            refreshHistory();
          } else if (ev.type === 'schema_changed') {
            loadSchema();
          }
        });
      } catch (e) {
        if (e.status === 401) break;
      }
      if (!S.token) break;
      connected = false;
      refreshBanner();
      await sleep(delay);
      delay = Math.min(delay * 2, 5000);
    }
    watching = false;
  }

  // ----------------------------------------------------------------- init

  function onGlobalKey(e) {
    const t = e.target;
    const typing = t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName));
    if (e.key === '/' && !typing && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      $('search').focus();
      $('search').select();
    } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      if (currentRecipe() && !$('confirm').open) {
        e.preventDefault();
        // Commit a half-typed chip first.
        if (t && t.classList && t.classList.contains('chip-input')) t.blur();
        runCurrent();
      }
    }
  }

  function start() {
    if (!S.token) { showGate(false); return; }
    renderView();
    watch();
  }

  function init() {
    takeToken();
    $('search').addEventListener('input', applySearch);
    $('search').addEventListener('keydown', onSearchKey);
    $('tree').addEventListener('keydown', onTreeKey);
    document.addEventListener('keydown', onGlobalKey);
    window.addEventListener('hashchange', () => {
      if (/^#token=/.test(location.hash)) { takeToken(); start(); return; }
      if (S.schema) route();
    });
    setInterval(() => { for (const v of S.views.values()) v.tick(); }, 500);
    start();
  }

  init();
})();
