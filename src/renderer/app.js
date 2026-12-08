'use strict';
/* Volt renderer: main window + per-download progress window (same bundle, ?view=). */
(async () => {
  const { h, icon, typeTile, menu, modal, toast, btn, field, toggle, checkbox } = UI;
  const api = window.volt;
  const params = new URLSearchParams(location.search);
  const view = params.get('view') || 'main';
  const platform = params.get('platform') || 'win32';
  const SEP = platform === 'win32' ? '\\' : '/';
  const isMac = platform === 'darwin';
  const MOD = isMac ? '⌘' : 'Ctrl+';
  document.body.classList.add(isMac ? 'is-mac' : 'has-overlay');

  let settings = await api.settings();

  // ------------------------------------------------------------------ theme
  const mq = matchMedia('(prefers-color-scheme: dark)');
  function applyTheme() {
    const t = settings.theme;
    const dark = t === 'dark' || (t === 'system' && mq.matches);
    document.documentElement.dataset.theme = dark ? 'dark' : 'light';
    document.documentElement.dataset.density = settings.density;
  }
  mq.addEventListener('change', applyTheme);
  applyTheme();
  api.on('settings', (s) => { settings = s; applyTheme(); });

  const store = {
    get(k, d) { try { const v = localStorage.getItem('volt.' + k); return v ? JSON.parse(v) : d; } catch { return d; } },
    set(k, v) { try { localStorage.setItem('volt.' + k, JSON.stringify(v)); } catch { /* private mode */ } },
  };

  const safe = (fn) => async (...a) => { try { return await fn(...a); } catch (e) { toast(e.message, { kind: 'error' }); } };

  // Swap an expired link for a fresh one (both windows). A download that failed on the old link
  // starts again straight away.
  function refreshDialog(i) {
    const input = h('input', { class: 'input mono', placeholder: 'Paste the new link', autofocus: true, spellcheck: 'false' });
    const go = async () => {
      try {
        await api.refreshAddress(i.id, input.value.trim());
        m.close();
        if (i.status === 'error') await api.start([i.id]);
        toast('Address updated — progress kept', { kind: 'success' });
      } catch (e) { toast(e.message, { kind: 'error' }); }
    };
    const m = modal({
      title: 'Refresh download address', icon: 'i-redo', width: 540,
      body: [h('p', null, 'If the link has expired, open the download page again in your browser, copy the fresh link and paste it here. Volt keeps what it has already downloaded.'),
        field('Current address', h('div', { class: 'code', style: { overflowWrap: 'anywhere' } }, i.url)), field('New address', input)],
      footer: [h('span', { class: 'sp' }), btn('Cancel', { onclick: () => m.close() }), btn('Update address', { kind: 'primary', onclick: go })],
    });
  }

  if (view === 'progress') return ProgressView(params.get('id'));
  return MainView();

  // ====================================================================================
  //  MAIN WINDOW
  // ====================================================================================
  async function MainView() {
    const items = new Map((await api.list()).map((i) => [i.id, i]));
    let queue = await api.queueState();
    const info = await api.info();
    const state = {
      filter: store.get('filter', { group: 'all', cat: null }),
      expanded: store.get('expanded', { all: true, unfinished: false, finished: false, queues: true }),
      sort: store.get('sort', { key: null, dir: 1 }),
      widths: store.get('widths', {}),
      sidebar: store.get('sidebar', true),
      colFilter: { status: null, type: null }, // Sets of allowed values, null = no filter
      sel: new Set(),
      anchor: null,
      search: '',
    };

    const COLS = [
      { key: 'name', label: 'File Name', w: 300, get: (i) => i.filename.toLowerCase(), filter: 'type' },
      { key: 'q', label: 'Q', w: 28, get: (i) => (i.queued ? 0 : 1), noFunnel: true, title: 'In queue' },
      { key: 'size', label: 'Size', w: 84, num: true, get: (i) => i.size },
      { key: 'status', label: 'Status', w: 200, get: (i) => statusRank(i), filter: 'status' },
      { key: 'eta', label: 'Time left', w: 96, get: (i) => (i.eta < 0 ? Infinity : i.eta) },
      { key: 'speed', label: 'Transfer rate', w: 104, get: (i) => i.speed },
      { key: 'lastTry', label: 'Last Try Date', w: 140, get: (i) => i.lastTry || 0 },
      { key: 'description', label: 'Description', w: 0, get: (i) => (i.description || '').toLowerCase() },
    ];
    const RANK = { downloading: 0, connecting: 1, finishing: 2, queued: 3, paused: 4, error: 5, completed: 6 };
    const statusRank = (i) => RANK[i.status] * 1000 + (100 - (Fmt.pct(i) ?? 0));
    const STATUS_FILTERS = [['active', 'Downloading'], ['queued', 'Queued'], ['paused', 'Stopped'], ['error', 'Failed'], ['completed', 'Complete']];
    const statusKey = (i) => (isActive(i) ? 'active' : i.status);

    // ---------------------------------------------------------------- skeleton
    const root = document.getElementById('root');
    const searchInput = h('input', { type: 'search', placeholder: 'Search downloads', 'aria-label': 'Search downloads', oninput: (e) => { state.search = e.target.value.trim().toLowerCase(); renderList(); } });
    const titlebar = h('header', { class: 'titlebar' },
      h('img', { class: 'app-icon', src: '../../assets/logo-mark.svg', alt: '' }),
      h('span', { class: 'app-title' }, `Volt Download Manager ${info.version}`),
      h('div', { class: 'drag' }),
      h('label', { class: 'search' }, icon('i-search'), searchInput, h('kbd', null, MOD + 'F')),
    );
    const MENUS = ['Tasks', 'File', 'Downloads', 'View', 'Help'];
    const menuButtons = {};
    const menubar = h('nav', { class: 'menubar', 'aria-label': 'Main menu' },
      ...MENUS.map((m) => (menuButtons[m] = h('button', {
        'aria-haspopup': 'menu',
        onclick: (e) => openMenuBar(m, e.currentTarget),
        onmouseenter: (e) => { if (document.querySelector('.menubar button.open') && !e.currentTarget.classList.contains('open')) openMenuBar(m, e.currentTarget); },
      }, h('u', null, m[0]), m.slice(1)))));

    const tb = {};
    const tbBtn = (key, label, ic, onclick, cls) => (tb[key] = h('button', { class: 'tb ' + cls, title: label, onclick }, icon(ic), h('span', null, label)));
    const speedLabel = h('small');
    const toolbar = h('div', { class: 'toolbar', role: 'toolbar', 'aria-label': 'Download actions' },
      tbBtn('add', 'Add URL', 'i-add', () => addUrlDialog(), 'tb-add'),
      h('div', { class: 'tb-sep' }),
      tbBtn('resume', 'Resume', 'i-resume', () => act('start'), 'tb-resume'),
      tbBtn('stop', 'Stop', 'i-stop', () => act('pause'), 'tb-stop'),
      tbBtn('stopAll', 'Stop All', 'i-stopall', safe(() => api.pauseAll()), 'tb-stopall'),
      h('div', { class: 'tb-sep' }),
      tbBtn('del', 'Delete', 'i-trash', () => deleteDialog([...state.sel]), 'tb-del'),
      tbBtn('delDone', 'Delete Completed', 'i-trash-check', () => deleteCompleted(), 'tb-clean'),
      h('div', { class: 'tb-sep' }),
      tbBtn('options', 'Options', 'i-gear', () => optionsDialog(), 'tb-opt'),
      tbBtn('sched', 'Scheduler', 'i-alarm', () => schedulerDialog(), 'tb-sched'),
      tbBtn('qStart', 'Start Queue', 'i-q-start', safe(() => api.startQueue()), 'tb-qstart'),
      tbBtn('qStop', 'Stop Queue', 'i-q-stop', safe(() => api.stopQueue()), 'tb-qstop'),
      h('div', { class: 'spacer' }),
      (tb.speed = h('button', { class: 'tb tb-speed', title: 'Speed limiter — click to toggle, right-click for presets', onclick: () => api.setSettings({ speedLimitEnabled: !settings.speedLimitEnabled }), oncontextmenu: (e) => { e.preventDefault(); speedMenu(e.currentTarget); } },
        icon('i-gauge'), h('span', null, 'Speed Limiter'), speedLabel)),
    );

    const tree = h('div', { class: 'tree', role: 'tree' });
    const sidebar = h('aside', { class: 'sidebar panel', 'aria-label': 'Categories' },
      h('div', { class: 'panel-head' }, h('span', null, 'Categories'), h('button', { title: 'Hide categories', onclick: () => toggleSidebar(false) }, icon('i-x'))),
      tree);
    const thead = h('thead');
    const tbody = h('tbody');
    const colgroup = h('colgroup');
    const table = h('table', { class: 'list', role: 'grid', 'aria-multiselectable': 'true' }, colgroup, thead, tbody);
    const scroller = h('div', { class: 'list-scroll', tabindex: '0' }, table);
    const empty = h('div', { class: 'empty' });
    const listWrap = h('main', { class: 'list-wrap panel' }, scroller, empty, h('div', { class: 'drop-hint' }, 'Drop links to download'));
    const statusbar = h('footer', { class: 'statusbar' });

    root.append(titlebar, menubar, toolbar, h('div', { class: 'body' }, sidebar, listWrap), statusbar);

    // ---------------------------------------------------------------- helpers
    const all = () => [...items.values()];
    const selItems = () => [...state.sel].map((id) => items.get(id)).filter(Boolean);
    const isActive = (i) => i.status === 'downloading' || i.status === 'connecting' || i.status === 'finishing';
    const unfinished = (i) => i.status !== 'completed';
    function inFilter(i, f = state.filter) {
      if (f.group === 'unfinished' && !unfinished(i)) return false;
      if (f.group === 'finished' && unfinished(i)) return false;
      if ((f.group === 'queue' || f.group === 'queue-root') && !i.queued) return false;
      if (f.cat && i.category !== f.cat) return false;
      return true;
    }
    function visible() {
      let list = all().filter((i) => inFilter(i));
      if (state.colFilter.status) list = list.filter((i) => state.colFilter.status.has(statusKey(i)));
      if (state.colFilter.type) list = list.filter((i) => state.colFilter.type.has(i.category));
      if (state.search) list = list.filter((i) => (i.filename + ' ' + i.url + ' ' + (i.description || '')).toLowerCase().includes(state.search));
      const { key, dir } = state.sort;
      const col = COLS.find((c) => c.key === key);
      if (col) list.sort((a, b) => { const x = col.get(a), y = col.get(b); return (x < y ? -1 : x > y ? 1 : b.added - a.added) * dir; });
      else list.sort((a, b) => b.added - a.added);
      return list;
    }
    function folderFor(cat) {
      if (settings.categoryDirs?.[cat]) return settings.categoryDirs[cat];
      const rootDir = settings.downloadRoot;
      if (!settings.useCategoryFolders || cat === 'general') return rootDir;
      return rootDir.replace(/[\\/]+$/, '') + SEP + Fmt.catName(cat);
    }
    function toggleSidebar(v) { state.sidebar = v; store.set('sidebar', v); renderSidebar(); }

    // ---------------------------------------------------------------- categories tree
    function renderSidebar() {
      sidebar.classList.toggle('hidden', !state.sidebar);
      const list = all();
      const count = (f) => list.filter((i) => inFilter(i, f)).length;
      const nodes = [];
      const node = (f, label, { depth = 0, expandable, folder = true, cat, last, live } = {}) => {
        const active = state.filter.group === f.group && (state.filter.cat || null) === (f.cat || null);
        const exp = expandable && state.expanded[expandable];
        const n = count(f);
        nodes.push(h('button', {
          class: 'node' + (active ? ' active' : '') + (depth ? ' child' : '') + (last ? ' last' : '') + (exp ? ' expanded' : ''),
          style: { '--depth': depth }, role: 'treeitem', 'aria-selected': String(active), 'aria-expanded': expandable ? String(!!exp) : null,
          onclick: () => { state.filter = { group: f.group, cat: f.cat || null }; store.set('filter', state.filter); state.sel.clear(); renderSidebar(); renderList(); },
          ondblclick: () => { if (expandable) { state.expanded[expandable] = !exp; store.set('expanded', state.expanded); renderSidebar(); } },
        },
        h('span', { class: 'twisty' + (expandable ? '' : ' none'), onclick: (e) => { if (!expandable) return; e.stopPropagation(); state.expanded[expandable] = !exp; store.set('expanded', state.expanded); renderSidebar(); } }, icon('i-chev')),
        cat ? h('span', { class: `type-ic t-${cat}` }, icon('t-' + cat, 'ico fi')) : icon(folder === 'queue' ? 'i-q-start' : 'i-folder', 'ico fi folder t-compressed'),
        h('span', { class: 'label' }, label),
        live ? h('span', { class: 'live-dot', title: 'Queue running' }) : '',
        n ? h('span', { class: 'count' }, String(n)) : ''));
      };
      const group = (g, label) => {
        node({ group: g }, label, { expandable: g });
        if (!state.expanded[g]) return;
        const cats = Fmt.CATS.filter((c) => c.id !== 'general' || count({ group: g, cat: 'general' }));
        cats.forEach((c, k) => node({ group: g, cat: c.id }, c.name, { depth: 1, cat: c.id, last: k === cats.length - 1 }));
      };
      group('all', 'All Downloads');
      group('unfinished', 'Unfinished');
      group('finished', 'Finished');
      node({ group: 'queue-root' }, 'Queues', { expandable: 'queues', folder: 'queue' });
      nodes.at(-1).onclick = () => { state.expanded.queues = !state.expanded.queues; store.set('expanded', state.expanded); renderSidebar(); };
      if (state.expanded.queues) node({ group: 'queue' }, 'Main queue', { depth: 1, folder: 'queue', last: true, live: queue.running });
      tree.replaceChildren(...nodes);
    }

    // ---------------------------------------------------------------- list
    function renderHead() {
      table.style.minWidth = COLS.reduce((a, c) => a + (state.widths[c.key] || c.w || 60), 0) + 'px';
      colgroup.replaceChildren(...COLS.map((c) => h('col', { style: { width: (state.widths[c.key] || c.w) ? (state.widths[c.key] || c.w) + 'px' : 'auto' } })));
      thead.replaceChildren(h('tr', null, ...COLS.map((c) => {
        const sorted = state.sort.key === c.key;
        const filtered = c.filter && state.colFilter[c.filter];
        return h('th', {
          class: (c.num ? 'num ' : '') + (c.noFunnel ? 'no-funnel ' : ''), scope: 'col', title: c.title || null,
          'aria-sort': sorted ? (state.sort.dir > 0 ? 'ascending' : 'descending') : null,
          onclick: (e) => {
            if (e.target.closest('.grip, .funnel')) return;
            // click: ascending -> descending -> back to newest-first
            if (state.sort.key !== c.key) state.sort = { key: c.key, dir: 1 };
            else if (state.sort.dir === 1) state.sort.dir = -1;
            else state.sort = { key: null, dir: 1 };
            store.set('sort', state.sort);
            renderHead(); renderList();
          },
        }, c.label, sorted ? h('span', { class: 'sort' }, state.sort.dir > 0 ? '▲' : '▼') : '',
        c.noFunnel ? '' : h('span', { class: 'funnel' + (filtered ? ' on' : ''), title: 'Filter / sort', onclick: (e) => { e.stopPropagation(); columnMenu(c, e.currentTarget); } }, icon('i-funnel')),
        h('span', { class: 'grip', onmousedown: (e) => startResize(e, c) }));
      })));
    }
    function startResize(e, col) {
      e.preventDefault(); e.stopPropagation();
      const startX = e.clientX, startW = state.widths[col.key] || col.w || e.target.parentElement.offsetWidth;
      const move = (ev) => {
        state.widths[col.key] = Math.max(28, startW + ev.clientX - startX);
        colgroup.children[COLS.indexOf(col)].style.width = state.widths[col.key] + 'px';
        table.style.minWidth = COLS.reduce((a, c) => a + (state.widths[c.key] || c.w || 60), 0) + 'px';
      };
      const up = () => { document.removeEventListener('mousemove', move); document.removeEventListener('mouseup', up); store.set('widths', state.widths); };
      document.addEventListener('mousemove', move); document.addEventListener('mouseup', up);
    }
    function columnMenu(c, anchor) {
      const sortItems = [
        { label: 'Sort ascending', checked: state.sort.key === c.key && state.sort.dir === 1, action: () => { state.sort = { key: c.key, dir: 1 }; store.set('sort', state.sort); renderHead(); renderList(); } },
        { label: 'Sort descending', checked: state.sort.key === c.key && state.sort.dir === -1, action: () => { state.sort = { key: c.key, dir: -1 }; store.set('sort', state.sort); renderHead(); renderList(); } },
      ];
      const toggleVal = (fk, v, allVals) => {
        const cur = state.colFilter[fk] || new Set(allVals);
        cur.has(v) ? cur.delete(v) : cur.add(v);
        state.colFilter[fk] = cur.size === allVals.length ? null : cur;
        renderHead(); renderList();
        columnMenu(c, anchor); // keep it open, like a filter drop-down
      };
      const opts = c.filter === 'status' ? STATUS_FILTERS : c.filter === 'type' ? Fmt.CATS.map((k) => [k.id, k.name]) : null;
      const vals = opts ? opts.map((o) => o[0]) : [];
      menu([
        ...sortItems,
        ...(opts ? ['sep', { heading: c.filter === 'status' ? 'Show status' : 'Show file types' },
          ...opts.map(([v, l]) => ({ label: l, checked: !state.colFilter[c.filter] || state.colFilter[c.filter].has(v), keep: true, action: () => toggleVal(c.filter, v, vals) }))] : []),
        'sep',
        { label: 'Clear all filters', disabled: !state.colFilter.status && !state.colFilter.type, action: clearFilters },
      ], { anchor: anchor.closest('th'), align: 'left' });
    }
    function clearFilters() { state.colFilter = { status: null, type: null }; renderHead(); renderList(); }

    const rows = new Map();
    function makeRow(id) {
      const tr = h('tr', { 'data-id': id, role: 'row' });
      const cells = COLS.map((c) => h('td', { class: (c.num ? 'num ' : '') + c.key, role: 'gridcell' }));
      tr.append(...cells);
      tr.addEventListener('mousedown', (e) => { if (e.button === 0 || !state.sel.has(id)) onRowClick(e, id); });
      tr.addEventListener('dblclick', () => openItem(items.get(id)));
      tr.addEventListener('contextmenu', (e) => { e.preventDefault(); rowMenu(e); });
      const r = { tr, cells, sig: {} };
      rows.set(id, r);
      return r;
    }
    function setCell(r, k, sig, build) {
      if (r.sig[k] === sig) return;
      r.sig[k] = sig;
      const td = r.cells[COLS.findIndex((c) => c.key === k)];
      const v = build();
      if (typeof v === 'string') td.textContent = v; else td.replaceChildren(v);
    }
    const stop = (e) => e.stopPropagation();
    function updateRow(r, i) {
      const pct = Fmt.pct(i);
      setCell(r, 'name', i.filename + i.category + i.status, () => h('div', { class: 'name-cell' },
        typeTile(i.category), h('span', { class: 'fname', title: i.filename }, i.filename),
        h('span', { class: 'row-actions' },
          i.status === 'completed'
            ? h('button', { title: 'Open file', onmousedown: stop, onclick: (e) => { e.stopPropagation(); safe(api.openFile)(i.id); } }, icon('i-open'))
            : isActive(i)
              ? h('button', { title: 'Stop', onmousedown: stop, onclick: (e) => { e.stopPropagation(); safe(api.pause)([i.id]); } }, icon('i-pause'))
              : h('button', { title: 'Resume', onmousedown: stop, onclick: (e) => { e.stopPropagation(); safe(api.start)([i.id]); } }, icon('i-play')),
          h('button', { title: 'Show in folder', onmousedown: stop, onclick: (e) => { e.stopPropagation(); safe(api.openFolder)(i.id); } }, icon('i-folder')))));
      setCell(r, 'q', String(i.queued), () => (i.queued ? h('span', { title: 'In main queue' }, icon('i-q-start')) : ''));
      setCell(r, 'size', String(i.size), () => Fmt.size(i.size));
      const pctR = pct == null ? 'x' : pct.toFixed(2);
      setCell(r, 'status', i.status + pctR + (i.error || ''), () => statusCell(i, pct));
      setCell(r, 'eta', Math.round(i.eta) + i.status, () => (isActive(i) ? Fmt.duration(i.eta) : ''));
      setCell(r, 'speed', Math.round(i.speed / 1024) + i.status, () => (isActive(i) ? Fmt.speed(i.speed) : ''));
      setCell(r, 'lastTry', String(i.lastTry), () => Fmt.date(i.lastTry));
      setCell(r, 'description', i.description || '', () => i.description || '');
      r.tr.classList.toggle('sel', state.sel.has(i.id));
      r.tr.setAttribute('aria-selected', String(state.sel.has(i.id)));
    }
    function statusCell(i, pct) {
      const cls = 'status-cell st-' + i.status;
      if (i.status === 'completed') return h('div', { class: cls }, h('span', { class: 'lbl pill' }, icon('i-check'), 'Complete'));
      if (i.status === 'error') return h('div', { class: cls, title: i.error }, h('span', { class: 'lbl pill' }, icon('i-alert'), 'Error'), h('span', { class: 'err' }, i.error || ''));
      const label = isActive(i) && pct != null ? pct.toFixed(2) + '%' : Fmt.STATUS[i.status] + (i.status === 'paused' && pct != null ? ' ' + pct.toFixed(1) + '%' : '');
      const bar = h('div', { class: 'bar' + (pct == null && isActive(i) ? ' indeterminate' : '') }, h('i', { style: { width: (pct ?? 0) + '%' } }));
      return h('div', { class: cls }, h('span', { class: 'lbl' }, label), bar);
    }

    let order = [];
    function renderList() {
      const list = visible();
      const ids = list.map((i) => i.id);
      for (const [id, r] of rows) if (!items.has(id)) { r.tr.remove(); rows.delete(id); }
      for (const i of list) updateRow(rows.get(i.id) || makeRow(i.id), i);
      if (ids.join() !== order.join() || tbody.children.length !== ids.length) {
        tbody.replaceChildren(...ids.map((id) => rows.get(id).tr));
        order = ids;
      }
      for (const id of state.sel) if (!ids.includes(id)) state.sel.delete(id);
      renderEmpty(list.length);
      renderToolbar();
      renderStatus();
    }
    function patchRows(changed) {
      // cheap path for progress ticks: only touch changed rows unless sort/filter depends on live values
      if (state.search || state.colFilter.status || ['status', 'eta', 'speed', 'size', 'lastTry'].includes(state.sort.key)) return renderList();
      for (const i of changed) { const r = rows.get(i.id); if (r && inFilter(i)) updateRow(r, i); else return renderList(); }
      renderToolbar(); renderStatus();
    }

    function renderEmpty(n) {
      if (n) { empty.hidden = true; return; }
      empty.hidden = false;
      const filtered = state.search || state.filter.group !== 'all' || state.filter.cat || state.colFilter.status || state.colFilter.type;
      empty.replaceChildren(h('div', null,
        icon(filtered ? 'i-funnel' : 'i-resume', 'ico art'),
        h('h3', null, filtered ? 'Nothing matches' : 'No downloads yet'),
        h('p', null, filtered ? 'No downloads in this view.' : 'The downloads you add, paste or drop on this window show here.'),
        filtered ? h('button', { class: 'linkbtn', onclick: () => { state.search = ''; searchInput.value = ''; state.filter = { group: 'all', cat: null }; clearFilters(); renderSidebar(); } }, 'Show all downloads')
          : h('button', { class: 'linkbtn', onclick: () => addUrlDialog() }, 'Add new download')));
    }

    function renderToolbar() {
      const sel = selItems();
      tb.resume.disabled = !sel.some((i) => !isActive(i) && i.status !== 'completed');
      tb.stop.disabled = !sel.some((i) => isActive(i) || i.status === 'queued');
      tb.stopAll.disabled = !all().some(isActive);
      tb.del.disabled = !sel.length;
      tb.delDone.disabled = !all().some((i) => i.status === 'completed');
      tb.qStart.disabled = queue.running || !queue.remaining;
      tb.qStop.disabled = !queue.running;
      tb.speed.classList.toggle('on', settings.speedLimitEnabled);
      speedLabel.textContent = settings.speedLimitEnabled ? Fmt.size(settings.speedLimit * 1024) + '/s' : 'Off';
    }

    function renderStatus() {
      const list = all();
      const active = list.filter(isActive);
      const speed = active.reduce((a, i) => a + i.speed, 0);
      const sel = selItems();
      statusbar.replaceChildren(
        h('span', null, `${list.length} download${list.length === 1 ? '' : 's'}`),
        sel.length > 1 ? h('span', null, `${sel.length} selected · ${Fmt.size(sel.reduce((a, i) => a + Math.max(0, i.size), 0))}`) : '',
        active.length ? h('span', null, icon('i-down'), `${Fmt.speed(speed) || '0 B/s'} · ${active.length} active`) : '',
        h('span', { class: 'sp' }),
        h('button', { class: 'link' + (queue.running ? ' on' : ''), onclick: () => (queue.running ? api.stopQueue() : api.startQueue()), title: 'Start or stop the main queue' },
          icon('i-q-start'), queue.running ? `Queue running · ${queue.remaining} left` : `Queue: ${queue.remaining} waiting`),
        settings.scheduler.enabled ? h('button', { class: 'link', onclick: () => schedulerDialog() }, icon('i-alarm'), 'Starts ' + settings.scheduler.start) : '',
        h('button', { class: 'link' + (settings.speedLimitEnabled ? ' on' : ''), onclick: () => api.setSettings({ speedLimitEnabled: !settings.speedLimitEnabled }) }, icon('i-gauge'), settings.speedLimitEnabled ? 'Limit ' + Fmt.size(settings.speedLimit * 1024) + '/s' : 'No limit'),
      );
    }

    // ---------------------------------------------------------------- selection & keyboard
    function onRowClick(e, id) {
      const ids = order;
      if (e.shiftKey && state.anchor && ids.includes(state.anchor)) {
        const [a, b] = [ids.indexOf(state.anchor), ids.indexOf(id)].sort((x, y) => x - y);
        if (!(e.ctrlKey || e.metaKey)) state.sel.clear();
        for (let k = a; k <= b; k++) state.sel.add(ids[k]);
      } else if (e.ctrlKey || e.metaKey) {
        state.sel.has(id) ? state.sel.delete(id) : state.sel.add(id);
        state.anchor = id;
      } else {
        state.sel = new Set([id]);
        state.anchor = id;
      }
      refreshSelection();
    }
    function refreshSelection() {
      for (const [id, r] of rows) { r.tr.classList.toggle('sel', state.sel.has(id)); r.tr.setAttribute('aria-selected', String(state.sel.has(id))); }
      renderToolbar(); renderStatus();
    }
    function moveSel(delta, extend) {
      if (!order.length) return;
      const cur = state.anchor && order.includes(state.anchor) ? order.indexOf(state.anchor) : delta > 0 ? -1 : order.length;
      const next = Math.max(0, Math.min(order.length - 1, cur + delta));
      const id = order[next];
      if (extend) state.sel.add(id); else state.sel = new Set([id]);
      state.anchor = id;
      refreshSelection();
      rows.get(id)?.tr.scrollIntoView({ block: 'nearest' });
    }
    scroller.addEventListener('mousedown', (e) => { if (e.target === scroller || e.target === table) { state.sel.clear(); refreshSelection(); } });
    scroller.addEventListener('contextmenu', (e) => { if (!e.target.closest('tbody tr')) { e.preventDefault(); blankMenu(e); } });

    document.addEventListener('keydown', (e) => {
      if (UI.anyModal()) return;
      const inField = /INPUT|TEXTAREA|SELECT/.test(document.activeElement?.tagName);
      const mod = e.ctrlKey || e.metaKey;
      if (e.altKey && !mod) {
        const m = { t: 'Tasks', f: 'File', d: 'Downloads', v: 'View', h: 'Help' }[e.key.toLowerCase()];
        if (m) { e.preventDefault(); openMenuBar(m, menuButtons[m]); return; }
      }
      if (mod && e.key.toLowerCase() === 'n') { e.preventDefault(); addUrlDialog(); }
      else if (mod && e.key.toLowerCase() === 'o' && canTorrent) { e.preventDefault(); openTorrentFile(); }
      else if (mod && e.key.toLowerCase() === 'f') { e.preventDefault(); searchInput.focus(); searchInput.select(); }
      else if (mod && e.key.toLowerCase() === 'b') { e.preventDefault(); batchDialog(); }
      else if (mod && e.key === ',') { e.preventDefault(); optionsDialog(); }
      else if (inField) { if (e.key === 'Escape') { searchInput.value = ''; state.search = ''; renderList(); scroller.focus(); } }
      else if (mod && e.key.toLowerCase() === 'a') { e.preventDefault(); state.sel = new Set(order); refreshSelection(); }
      else if (mod && e.key.toLowerCase() === 'v') { e.preventDefault(); pasteLinks(); }
      else if (e.key === 'ArrowDown') { e.preventDefault(); moveSel(1, e.shiftKey); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); moveSel(-1, e.shiftKey); }
      else if (e.key === 'Delete') { e.preventDefault(); if (state.sel.size) deleteDialog([...state.sel], { force: e.shiftKey }); }
      else if (e.key === 'Enter' && e.altKey) { e.preventDefault(); if (state.sel.size === 1) propertiesDialog([...state.sel][0]); }
      else if (e.key === 'Enter') { e.preventDefault(); const i = selItems()[0]; if (i) openItem(i); }
      else if (e.key === 'F2') { e.preventDefault(); if (state.sel.size === 1) renameDialog([...state.sel][0]); }
      else if (e.key === ' ') { e.preventDefault(); const sel = selItems(); if (sel.some(isActive)) act('pause'); else act('start'); }
      else if (e.key === 'Escape') { state.sel.clear(); refreshSelection(); }
    });

    // drag & drop links onto the list
    listWrap.addEventListener('dragover', (e) => { if ([...e.dataTransfer.types].some((t) => /uri-list|text\/plain/.test(t))) { e.preventDefault(); listWrap.classList.add('dragging'); } });
    listWrap.addEventListener('dragleave', (e) => { if (!listWrap.contains(e.relatedTarget)) listWrap.classList.remove('dragging'); });
    listWrap.addEventListener('drop', (e) => {
      e.preventDefault(); listWrap.classList.remove('dragging');
      const text = e.dataTransfer.getData('text/uri-list') || e.dataTransfer.getData('text/plain');
      handleLinks(text);
    });

    function extractLinks(text) { return [...new Set((String(text).match(/https?:\/\/[^\s"'<>]+/gi) || []).map((u) => u.replace(/[),.;]+$/, '')))]; }
    function extractMagnets(text) { return [...new Set(String(text).match(/magnet:\?[^\s"'<>]+/gi) || [])]; }
    function handleLinks(text) {
      const magnets = extractMagnets(text);
      if (magnets.length) return torrentDialog({ magnet: magnets[0] });
      const links = extractLinks(text);
      if (links.length === 1) openLink(links[0]);
      else if (links.length > 1) batchDialog(links);
    }
    /** One web address: a video page, a .torrent, or a file. */
    function openLink(url, extra = {}) {
      if (isVideoPage(url)) videoDialog({ url });
      else if (canTorrent && isTorrentUrl(url)) torrentDialog({ url });
      else fileInfoDialog({ url, ...extra });
    }
    async function pasteLinks() {
      const text = await api.clipboard();
      if (!extractLinks(text).length && !extractMagnets(text).length) return addUrlDialog();
      handleLinks(text);
    }

    // ---------------------------------------------------------------- actions
    async function act(kind) {
      const sel = selItems();
      if (kind === 'start') await safe(api.start)(sel.filter((i) => !isActive(i) && i.status !== 'completed').map((i) => i.id));
      if (kind === 'pause') await safe(api.pause)(sel.filter((i) => isActive(i) || i.status === 'queued').map((i) => i.id));
    }
    function openItem(i) {
      if (!i) return;
      if (i.status === 'completed') safe(api.openFile)(i.id);
      else api.showProgress(i.id);
    }
    async function deleteCompleted() {
      const n = all().filter((i) => i.status === 'completed').length;
      if (!n) return;
      await safe(api.removeCompleted)();
      toast(`Removed ${n} completed ${n === 1 ? 'download' : 'downloads'} from the list`, { kind: 'success' });
    }

    function speedMenu(anchor) {
      const presets = [256, 512, 1024, 2048, 5120, 10240];
      menu([
        { label: 'Limiter on', checked: settings.speedLimitEnabled, action: () => api.setSettings({ speedLimitEnabled: !settings.speedLimitEnabled }) },
        'sep',
        { heading: 'Limit all downloads to' },
        ...presets.map((kb) => ({ label: Fmt.size(kb * 1024) + '/s', checked: settings.speedLimitEnabled && settings.speedLimit === kb, action: () => api.setSettings({ speedLimit: kb, speedLimitEnabled: true }) })),
        'sep',
        { label: 'Custom…', icon: 'i-gear', action: () => optionsDialog('speed') },
      ], { anchor, align: 'right' });
    }

    function rowMenu(e) {
      const sel = selItems();
      if (!sel.length) return;
      const one = sel.length === 1 ? sel[0] : null;
      const canStart = sel.some((i) => !isActive(i) && i.status !== 'completed');
      const canStop = sel.some((i) => isActive(i) || i.status === 'queued');
      menu([
        one && one.status === 'completed' ? { label: 'Open', icon: 'i-open', kbd: 'Enter', action: () => safe(api.openFile)(one.id) } : null,
        one && one.status !== 'completed' ? { label: 'Show progress', icon: 'i-info', kbd: 'Enter', action: () => api.showProgress(one.id) } : null,
        one ? { label: 'Open folder', icon: 'i-folder', action: () => safe(api.openFolder)(one.id) } : null,
        one ? 'sep' : null,
        canStart ? { label: 'Resume download', icon: 'i-play', action: () => act('start') } : null,
        canStop ? { label: 'Stop download', icon: 'i-pause', action: () => act('pause') } : null,
        one && one.status === 'completed' ? { label: 'Redownload', icon: 'i-redo', action: safe(() => api.redownload(one.id)) } : null,
        one && one.status !== 'completed' && !one.kind?.match(/^(video|torrent)$/) ? { label: 'Refresh download address…', icon: 'i-redo', action: () => refreshDialog(one) } : null,
        sel.some((i) => i.status !== 'completed') ? (sel.every((i) => i.queued)
          ? { label: 'Remove from queue', icon: 'i-q-stop', action: () => api.setQueued(sel.map((i) => i.id), false) }
          : { label: 'Add to queue', icon: 'i-q-start', action: () => api.setQueued(sel.map((i) => i.id), true) }) : null,
        'sep',
        one ? { label: 'Rename…', kbd: 'F2', action: () => renameDialog(one.id) } : null,
        { label: sel.length > 1 ? `Copy ${sel.length} addresses` : 'Copy address', icon: 'i-copy', action: () => { api.copy(sel.map((i) => i.url).join('\n')); toast('Copied to clipboard'); } },
        one ? { label: 'Properties', kbd: 'Alt+Enter', action: () => propertiesDialog(one.id) } : null,
        'sep',
        { label: sel.length > 1 ? `Delete ${sel.length} downloads…` : 'Delete…', icon: 'i-trash', kbd: 'Del', danger: true, action: () => deleteDialog(sel.map((i) => i.id)) },
      ].filter(Boolean).filter((x, k, arr) => !(x === 'sep' && (k === 0 || arr[k - 1] === 'sep' || k === arr.length - 1))), { x: e.clientX, y: e.clientY });
    }
    function blankMenu(e) {
      menu([
        { label: 'Add URL…', icon: 'i-add', kbd: MOD + 'N', action: () => addUrlDialog() },
        { label: 'Add batch from clipboard…', icon: 'i-list', kbd: MOD + 'B', action: () => batchDialog() },
        { label: 'Download video from a page…', icon: 't-video', action: () => addUrlDialog('', { video: true }) },
        canTorrent ? { label: 'Open torrent file…', icon: 'i-open', kbd: MOD + 'O', action: () => openTorrentFile() } : null,
        'sep',
        { label: 'Select all', kbd: MOD + 'A', action: () => { state.sel = new Set(order); refreshSelection(); } },
        { label: 'Delete completed', icon: 'i-trash-check', disabled: !all().some((i) => i.status === 'completed'), action: deleteCompleted },
      ], { x: e.clientX, y: e.clientY });
    }

    function openMenuBar(name, anchor) {
      const sel = selItems();
      const one = sel.length === 1 ? sel[0] : null;
      const defs = {
        Tasks: [
          { label: 'Add new download…', icon: 'i-add', kbd: MOD + 'N', action: () => addUrlDialog() },
          { label: 'Add batch download from clipboard…', icon: 'i-list', kbd: MOD + 'B', action: () => batchDialog() },
          { label: 'Download video from a page…', icon: 't-video', action: () => addUrlDialog('', { video: true }) },
          canTorrent ? { label: 'Open torrent file…', icon: 'i-open', kbd: MOD + 'O', action: () => openTorrentFile() } : null,
          'sep',
          { label: 'Exit', action: () => api.win('quit') },
        ],
        File: [
          { label: 'Open', icon: 'i-open', kbd: 'Enter', disabled: !one, action: () => openItem(one) },
          { label: 'Open folder', icon: 'i-folder', disabled: !one, action: () => api.openFolder(one.id) },
          { label: 'Rename…', kbd: 'F2', disabled: !one, action: () => renameDialog(one.id) },
          { label: 'Properties', kbd: 'Alt+Enter', disabled: !one, action: () => propertiesDialog(one.id) },
          'sep',
          { label: 'Delete…', icon: 'i-trash', kbd: 'Del', disabled: !sel.length, action: () => deleteDialog(sel.map((i) => i.id)) },
          { label: 'Delete completed', icon: 'i-trash-check', action: deleteCompleted },
        ],
        Downloads: [
          { label: 'Resume', icon: 'i-play', disabled: tb.resume.disabled, action: () => act('start') },
          { label: 'Stop', icon: 'i-pause', disabled: tb.stop.disabled, action: () => act('pause') },
          { label: 'Stop all', icon: 'i-stop-all', action: () => api.pauseAll() },
          'sep',
          { label: 'Start queue', icon: 'i-q-start', disabled: queue.running, action: () => api.startQueue() },
          { label: 'Stop queue', icon: 'i-q-stop', disabled: !queue.running, action: () => api.stopQueue() },
          { label: 'Scheduler…', icon: 'i-alarm', action: () => schedulerDialog() },
          'sep',
          { label: 'Speed limiter', checked: settings.speedLimitEnabled, action: () => api.setSettings({ speedLimitEnabled: !settings.speedLimitEnabled }) },
          { label: 'Options…', icon: 'i-gear', kbd: MOD + ',', action: () => optionsDialog() },
        ],
        View: [
          { label: 'Show categories', checked: state.sidebar, action: () => toggleSidebar(!state.sidebar) },
          'sep',
          { heading: 'Theme' },
          ...[['system', 'Match system'], ['light', 'Light'], ['dark', 'Dark']].map(([v, l]) => ({ label: l, checked: settings.theme === v, action: () => api.setSettings({ theme: v }) })),
          'sep',
          { heading: 'Row density' },
          ...[['comfortable', 'Comfortable'], ['compact', 'Compact (classic)']].map(([v, l]) => ({ label: l, checked: settings.density === v, action: () => api.setSettings({ density: v }) })),
          'sep',
          { label: 'Reset column widths', action: () => { state.widths = {}; store.set('widths', {}); renderHead(); } },
        ],
        Help: [
          { label: 'Browser integration…', icon: 'i-plug', action: () => browserDialog() },
          { label: 'Keyboard shortcuts', action: () => shortcutsDialog() },
          'sep',
          update.state === 'ready'
            ? { label: `Restart to update to ${update.version}`, icon: 'i-down', action: () => api.installUpdate().catch((e) => toast(e.message, { kind: 'error' })) }
            : { label: 'Check for updates…', icon: 'i-down', action: () => updateDialog() },
          { label: 'About Volt Download Manager', icon: 'i-info', action: () => aboutDialog() },
        ],
      };
      menu(defs[name], { anchor });
    }

    // ====================================================================== dialogs
    function addUrlDialog(prefill = '', { video = false } = {}) {
      const input = h('input', { class: 'input mono', placeholder: 'https://example.com/file.zip', value: prefill, autofocus: true, spellcheck: 'false' });
      const err = h('div', { class: 'err-note', hidden: true });
      const refInput = h('input', { class: 'input mono', placeholder: 'Optional — some servers require it' });
      let showAdv = false;
      const adv = h('div', { hidden: true, style: { display: 'flex', flexDirection: 'column', gap: '12px' } }, field('Referrer page', refInput));
      const submit = (asVideo = video) => {
        const url = input.value.trim();
        if (canTorrent && !video && isMagnet(url)) { m.close(); torrentDialog({ magnet: url }); return; }
        if (!/^https?:\/\/\S+/i.test(url)) { input.classList.add('invalid'); err.hidden = false; err.replaceChildren(icon('i-alert'), canTorrent && !video ? 'Enter an address that starts with http:// or https://, or a magnet: link' : 'Enter an address that starts with http:// or https://'); input.focus(); return; }
        m.close();
        if (asVideo === true) videoDialog({ url });
        else openLink(url, { referrer: refInput.value.trim() });
      };
      input.addEventListener('keydown', (e) => { if (e.key === 'Enter') submit(); });
      input.addEventListener('input', () => { input.classList.remove('invalid'); err.hidden = true; });
      const m = modal({
        title: video ? 'Download Video' : 'Add URL', icon: video ? 't-video' : 'i-add', width: 540,
        body: [field(video ? 'Page with the video' : 'Address', input, video
          ? 'A YouTube, Vimeo, TikTok or other video page. Volt lists the qualities it offers.'
          : 'Tip: you can paste a link anywhere in the main window, or drop it on the list. Links to YouTube and other video sites open the video downloader' + (canTorrent ? ', and magnet links the torrent downloader.' : '.')), err, video ? '' : adv],
        footer: [
          video ? '' : btn('Advanced', { kind: 'ghost sm', icon: 'i-chev-down', onclick: (e) => { showAdv = !showAdv; adv.hidden = !showAdv; } }),
          video || !canTorrent ? '' : btn('Open .torrent…', { kind: 'ghost sm', icon: 'i-open', title: 'Pick a .torrent file on this PC', onclick: () => { m.close(); openTorrentFile(); } }),
          h('span', { class: 'sp' }), btn('Cancel', { onclick: () => m.close() }),
          video ? '' : btn('Get video', { icon: 't-video', title: 'Read the page with yt-dlp and pick a video quality', onclick: () => submit(true) }),
          btn('Continue', { kind: 'primary', onclick: () => submit() }),
        ],
      });
      if (!prefill) api.clipboard().then((t) => { t = (t || '').trim(); if (!input.value && (/^https?:\/\/\S+$/i.test(t) || (canTorrent && !video && isMagnet(t)))) { input.value = t; input.select(); } });
    }

    // ---------------------------------------------------------------- Download File Info
    const joinPath = (d, f) => (d ? d.replace(/[\\/]+$/, '') + SEP : '') + f;
    function splitPath(p) {
      const i = Math.max(p.lastIndexOf('\\'), p.lastIndexOf('/'));
      return i < 0 ? { dir: '', file: p } : { dir: p.slice(0, i) || p.slice(0, i + 1), file: p.slice(i + 1) };
    }
    const samePath = (a, b) => a.replace(/[\\/]+$/, '').toLowerCase() === b.replace(/[\\/]+$/, '').toLowerCase();

    /** "part 3" for split archives (x.part3.rar, x.7z.003, x.r02, x.z01), else null. */
    function archivePart(name) {
      let m;
      if ((m = /\.part0*(\d+)\.rar$/i.exec(name))) return +m[1];
      if ((m = /\.(?:7z|zip|rar|tar|gz)\.0*(\d+)$/i.exec(name))) return +m[1];
      if ((m = /\.r(\d\d)$/i.exec(name))) return +m[1] + 2; // .rar is part 1, .r00 part 2
      if ((m = /\.z(\d\d)$/i.exec(name))) return +m[1];
      return null;
    }

    /** Average speed of recent finished downloads, in bytes/s, or 0 if there is too little to go on. */
    function usualSpeed() {
      const done = [...items.values()]
        .filter((d) => d.status === 'completed' && d.size > 1048576 && d.elapsed > 2000)
        .sort((a, b) => (b.completedAt || 0) - (a.completedAt || 0)).slice(0, 10);
      if (!done.length) return { bps: 0, n: 0 };
      const bytes = done.reduce((t, d) => t + d.size, 0), ms = done.reduce((t, d) => t + d.elapsed, 0);
      return { bps: (bytes / ms) * 1000, n: done.length };
    }

    function fileInfoDialog(opts) {
      const body = h('div', { class: 'fi' });
      const startBtn = btn('Start Download', { kind: 'primary', icon: 'i-down', disabled: true });
      const laterBtn = btn('Download Later', { disabled: true });
      const m = modal({
        title: 'Download File Info', icon: 'i-down', width: 640, body,
        footer: [laterBtn, h('span', { class: 'sp' }), btn('Cancel', { onclick: () => m.close() }), startBtn],
      });
      body.append(h('div', { class: 'loading-line' }, h('span', { class: 'spinner' }), 'Contacting server…'), h('div', { class: 'code', style: { overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' } }, opts.url));

      api.inspect(opts).then((info) => build(info, null), (e) => {
        let filename = opts.filename || opts.url.split('?')[0].split('/').pop() || 'download';
        try { filename = decodeURIComponent(filename); } catch {}
        const category = guessCat(filename);
        build({ url: opts.url, filename, size: -1, resumable: null, category, dir: folderFor(category) }, e.message);
      });

      function build(info, error) {
        const srcUrl = info.finalUrl || info.url || opts.url;
        let host = '';
        try { host = new URL(srcUrl).host; } catch {}
        let catId = info.category;

        // --- form
        const urlIn = h('input', { class: 'input mono', value: opts.url, readOnly: true, title: srcUrl, spellcheck: 'false' });
        const copyBtn = h('button', { class: 'btn ghost sm fi-icon', type: 'button', title: 'Copy address', onclick: () => { api.copy(opts.url); toast('Address copied'); } }, icon('i-copy'));
        const cat = h('select', { class: 'input' }, ...Fmt.CATS.map((c) => h('option', { value: c.id, selected: c.id === catId }, c.name)));
        const pathIn = h('input', { class: 'input mono', value: joinPath(info.dir, info.filename), spellcheck: 'false' });
        const showEnd = () => { pathIn.scrollLeft = pathIn.scrollWidth; };
        let remember = false;
        const rememberLabel = h('span');
        const rememberChk = checkbox(false, (v) => (remember = v), '');
        rememberChk.lastChild.replaceWith(rememberLabel);
        const desc = h('input', { class: 'input', placeholder: 'Optional note shown in the list' });

        // --- side panel
        const tile = h('span', { class: 'fi-tile' }, typeTile(catId, 'lg'));
        const nameEl = h('div', { class: 'fi-name' });
        const typeEl = h('dd');
        const etaRow = h('div', { class: 'fi-kv-row' });
        const ext = (n) => {
          if (/\.r\d\d$/i.test(n)) return 'RAR';
          if (/\.z\d\d$/i.test(n)) return 'ZIP';
          const m = /\.([a-z0-9]{1,8})(?:\.\d{3})?$/i.exec(n); // x.7z.003 -> 7Z
          return (m?.[1] || '').toUpperCase();
        };
        const resume = info.resumable === true ? h('dd', { class: 'ok' }, 'Yes')
          : info.resumable === false ? h('dd', { class: 'warn', title: 'The server does not accept ranges: one connection, and no resume after a stop' }, 'No · 1 connection')
          : h('dd', null, 'Unknown');
        const usual = usualSpeed();
        if (info.size > 0 && usual.bps > 0 && info.resumable !== false) { // single-connection files run slower than the average
          etaRow.append(h('dt', null, 'Est. time'), h('dd', { title: `At ${Fmt.speed(usual.bps)}, your average over the last ${usual.n} download${usual.n > 1 ? 's' : ''}` }, '≈ ' + Fmt.duration(info.size / usual.bps)));
        }

        // --- disk
        const diskLabel = h('span', { class: 'fi-disk-label' }, 'Checking free space…');
        const diskAfter = h('span', { class: 'fi-disk-after' });
        const barUsed = h('span', { class: 'fi-bar-used' }), barThis = h('span', { class: 'fi-bar-this' });
        const bar = h('div', { class: 'fi-bar' }, barUsed, barThis);
        const diskWarn = h('div', { class: 'err-note', hidden: true });
        let diskSeq = 0, diskTimer = null;
        async function refreshDisk() {
          const seq = ++diskSeq;
          const d = await api.diskInfo(splitPath(pathIn.value.trim()).dir || folderFor(catId)).catch(() => null);
          if (seq !== diskSeq) return;
          if (!d || !(d.total > 0)) { diskLabel.textContent = 'Free space unknown'; diskAfter.textContent = ''; bar.hidden = true; diskWarn.hidden = true; return; }
          bar.hidden = false;
          const drive = /^[a-z]:\\?$/i.test(d.root) ? 'Drive ' + d.root.slice(0, 2) : d.root === '/' ? 'Disk' : d.root.replace(/[\\/]+$/, '');
          diskLabel.textContent = `${drive}  ${Fmt.size(d.free)} free of ${Fmt.size(d.total)}`;
          const size = info.size > 0 ? info.size : 0, short = size > d.free;
          barUsed.style.width = ((d.total - d.free) / d.total) * 100 + '%';
          barThis.style.width = (Math.min(size, d.free) / d.total) * 100 + '%';
          bar.classList.toggle('short', short);
          diskAfter.textContent = size ? (short ? '' : Fmt.size(d.free - size) + ' left after') : '';
          diskWarn.hidden = !short;
          if (short) diskWarn.replaceChildren(icon('i-alert'), h('span', null, `Not enough space. This file needs ${Fmt.size(size)} and ${drive.replace(/^Drive/, 'drive')} has ${Fmt.size(d.free)} free. Pick another folder, or free up ${Fmt.size(size - d.free)}.`));
        }
        const queueDisk = () => { clearTimeout(diskTimer); diskTimer = setTimeout(refreshDisk, 250); };

        // --- keep everything in step with the path and category
        function sync() {
          const { dir, file } = splitPath(pathIn.value.trim());
          nameEl.textContent = file || '—';
          nameEl.title = file;
          pathIn.title = pathIn.value;
          typeEl.textContent = [ext(file), Fmt.catName(catId)].filter(Boolean).join(' · ');
          const differs = !!dir && !samePath(dir, folderFor(catId));
          rememberChk.classList.toggle('disabled', !differs);
          rememberChk.querySelector('input').disabled = !differs;
          rememberLabel.textContent = `Remember this folder for ${Fmt.catName(catId)}`;
          const part = archivePart(file);
          partNote.hidden = part == null;
          if (part != null) partNote.lastChild.textContent = `Part ${part} of a multi-part archive. You'll need every part in the same folder to extract it.`;
        }
        const partNote = h('div', { class: 'hint-note fi-part', hidden: true }, icon('i-info'), h('span'));

        cat.addEventListener('change', () => {
          const prev = catId; catId = cat.value;
          tile.replaceChildren(typeTile(catId, 'lg'));
          const { dir, file } = splitPath(pathIn.value.trim());
          if (!dir || samePath(dir, folderFor(prev))) { pathIn.value = joinPath(folderFor(catId), file); showEnd(); queueDisk(); }
          sync();
        });
        pathIn.addEventListener('input', () => { pathIn.classList.remove('invalid'); sync(); queueDisk(); });
        pathIn.addEventListener('blur', showEnd);
        const browse = btn('Browse…', { icon: 'i-folder', onclick: async () => {
          const { dir, file } = splitPath(pathIn.value.trim());
          const p = await api.chooseFolder(dir || folderFor(catId));
          if (p) { pathIn.value = joinPath(p, file || info.filename); showEnd(); sync(); queueDisk(); }
        } });

        const row = (label, ...control) => [h('span', { class: 'fi-label' }, label), h('div', { class: 'fi-ctl' }, ...control)];
        body.replaceChildren(
          error ? h('div', { class: 'err-note' }, icon('i-alert'), h('span', null, `Couldn't read file details: ${error}. You can still try to download it.`)) : '',
          h('div', { class: 'fi-grid' },
            h('div', { class: 'fi-form' },
              ...row('URL', h('div', { class: 'input-row' }, urlIn, copyBtn)),
              ...row('Category', cat),
              ...row('Save as', h('div', { class: 'input-row' }, pathIn, browse), rememberChk),
              ...row('Description', desc)),
            h('div', { class: 'fi-side' },
              h('div', { class: 'fi-head' }, tile, info.size > 0 ? h('div', { class: 'fi-size' }, Fmt.size(info.size)) : h('div', { class: 'fi-size unknown' }, 'Size unknown')),
              nameEl,
              h('dl', { class: 'fi-kv' },
                h('div', { class: 'fi-kv-row' }, h('dt', null, 'Type'), typeEl),
                h('div', { class: 'fi-kv-row' }, h('dt', null, 'Resume'), resume),
                h('div', { class: 'fi-kv-row' }, h('dt', null, 'Server'), h('dd', { title: srcUrl }, host || '—')),
                etaRow))),
          h('div', { class: 'fi-disk' }, h('div', { class: 'fi-disk-line' }, diskLabel, diskAfter), bar),
          diskWarn,
          partNote,
        );
        if (info.type) typeEl.title = info.type.split(';')[0];
        sync();
        refreshDisk();
        requestAnimationFrame(showEnd);

        const go = async (queueIt) => {
          const { dir, file } = splitPath(pathIn.value.trim());
          if (!file.trim()) { pathIn.classList.add('invalid'); pathIn.focus(); return; }
          const folder = dir || folderFor(catId);
          startBtn.disabled = laterBtn.disabled = true;
          try {
            if (remember && !samePath(folder, folderFor(catId))) await api.setSettings({ categoryDirs: { [catId]: folder } });
            await api.add({ ...opts, url: info.url || opts.url, filename: file.trim(), dir: folder, category: catId, description: desc.value.trim(), size: info.size, resumable: info.resumable, start: !queueIt, queue: queueIt });
            m.close();
            if (queueIt) toast(`Added to the main queue`, { kind: 'success', action: queue.running ? null : { label: 'Start queue', run: () => api.startQueue() } });
          } catch (e) { toast(e.message, { kind: 'error' }); startBtn.disabled = laterBtn.disabled = false; }
        };
        startBtn.disabled = laterBtn.disabled = false;
        startBtn.onclick = () => go(false);
        laterBtn.onclick = () => go(true);
        for (const el of [pathIn, desc]) el.addEventListener('keydown', (e) => { if (e.key === 'Enter') go(false); });
        setTimeout(() => startBtn.focus(), 20);
      }
    }

    // ---------------------------------------------------------------- torrents (magnet links and .torrent files)
    const canTorrent = typeof api.torrentInfo === 'function'; // the Tauri build
    const isMagnet = (s) => /^magnet:\?\S+$/i.test(String(s || '').trim());
    function isTorrentUrl(u) { try { return /\.torrent$/i.test(new URL(u).pathname); } catch { return false; } }

    async function openTorrentFile() {
      if (!canTorrent) return;
      const path = await api.chooseTorrentFile().catch((e) => { toast(e.message, { kind: 'error' }); return null; });
      if (path) torrentDialog({ path });
    }

    /** src: { magnet } | { url } (a .torrent on the web) | { path } (a .torrent on this PC). */
    function torrentDialog(src) {
      if (!canTorrent) { toast('This build of Volt can’t download torrents.', { kind: 'error' }); return; }
      src = { magnet: src.magnet || null, url: src.url || null, path: src.path || null };
      const body = h('div', { class: 'fi' });
      const startBtn = btn('Start Download', { kind: 'primary', icon: 'i-down', disabled: true });
      const laterBtn = btn('Download Later', { disabled: true });
      const m = modal({
        title: 'Download Torrent', icon: 'i-down', width: 640, body,
        footer: [laterBtn, h('span', { class: 'sp' }), btn('Cancel', { onclick: () => m.close() }), startBtn],
      });
      const what = src.magnet || src.url || src.path;
      function load() {
        body.replaceChildren(
          h('div', { class: 'loading-line' }, h('span', { class: 'spinner' }), src.magnet ? 'Finding people who share this torrent… This can take up to a minute.' : 'Reading the torrent…'),
          h('div', { class: 'code', style: { overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }, title: what }, what));
        api.torrentInfo(src).then(build, (e) => {
          body.replaceChildren(
            h('div', { class: 'err-note' }, icon('i-alert'), h('span', null, e.message)),
            h('div', { class: 'code', style: { overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }, title: what }, what),
            h('div', { style: { display: 'flex', justifyContent: 'flex-end' } }, btn('Try again', { icon: 'i-redo', onclick: load })));
        });
      }
      load();

      function build(info) {
        const files = info.files || [];
        const picked = new Set(files.map((f) => f.index));
        let catId = info.category;
        const tile = h('span', { class: 'fi-tile' }, typeTile(catId, 'lg'));
        const sizeEl = h('div', { class: 'fi-size' });
        const countEl = h('dd');
        const dirIn = h('input', { class: 'input mono', value: info.dir, spellcheck: 'false' });
        const desc = h('input', { class: 'input', placeholder: 'Optional note shown in the list' });
        const diskLine = h('div', { class: 'fi-disk-line' }, h('span', { class: 'fi-disk-label' }, 'Checking free space…'));
        const diskWarn = h('div', { class: 'err-note', hidden: true });
        const chosenSize = () => files.filter((f) => picked.has(f.index)).reduce((t, f) => t + f.size, 0);
        let diskSeq = 0;
        async function refreshDisk() {
          const seq = ++diskSeq;
          const d = await api.diskInfo(dirIn.value.trim() || info.dir).catch(() => null);
          if (seq !== diskSeq) return;
          const size = chosenSize();
          if (!d || !(d.total > 0)) { diskLine.firstChild.textContent = 'Free space unknown'; diskWarn.hidden = true; return; }
          const drive = /^[a-z]:\\?$/i.test(d.root) ? 'Drive ' + d.root.slice(0, 2) : d.root.replace(/[\\/]+$/, '') || 'Disk';
          diskLine.firstChild.textContent = `${drive}  ${Fmt.size(d.free)} free of ${Fmt.size(d.total)}`;
          diskWarn.hidden = size <= d.free;
          if (size > d.free) diskWarn.replaceChildren(icon('i-alert'), h('span', null, `Not enough space: the chosen files need ${Fmt.size(size)}. Pick another folder or fewer files.`));
        }
        function sync() {
          const n = picked.size;
          sizeEl.textContent = Fmt.size(chosenSize());
          countEl.textContent = files.length > 1 ? `${n} of ${files.length} chosen` : '1';
          startBtn.disabled = laterBtn.disabled = !n;
          if (allChk) allChk.querySelector('input').checked = n === files.length;
          refreshDisk();
        }
        let allChk = null;
        let list = '';
        if (files.length > 1) {
          const boxes = [];
          allChk = checkbox(true, (v) => { for (const f of files) v ? picked.add(f.index) : picked.delete(f.index); for (const b of boxes) b.checked = v; sync(); }, 'All files');
          list = h('div', { class: 'tor-files' }, allChk, h('div', { class: 'batch-list tor-list' }, ...files.map((f) => {
            const c = checkbox(true, (v) => { v ? picked.add(f.index) : picked.delete(f.index); sync(); }, '');
            boxes.push(c.querySelector('input'));
            return h('label', { title: f.name }, c, typeTile(guessCat(f.name)), h('span', { class: 'u' }, f.name), h('span', { class: 'sz' }, Fmt.size(f.size)));
          })));
        }
        const browse = btn('Browse…', { icon: 'i-folder', onclick: async () => {
          const p = await api.chooseFolder(dirIn.value.trim() || info.dir);
          if (p) { dirIn.value = p; refreshDisk(); }
        } });
        dirIn.addEventListener('input', () => { dirIn.classList.remove('invalid'); refreshDisk(); });
        const row = (label, ...control) => [h('span', { class: 'fi-label' }, label), h('div', { class: 'fi-ctl' }, ...control)];
        body.replaceChildren(
          info.private ? h('div', { class: 'hint-note' }, icon('i-info'), h('span', null, 'A private torrent: Volt only uses its trackers to find peers.')) : '',
          h('div', { class: 'fi-grid' },
            h('div', { class: 'fi-form' },
              ...row('Source', h('input', { class: 'input mono', value: what, readOnly: true, title: what, spellcheck: 'false' })),
              ...row('Save in', h('div', { class: 'input-row' }, dirIn, browse)),
              ...row('Description', desc)),
            h('div', { class: 'fi-side' },
              h('div', { class: 'fi-head' }, tile, sizeEl),
              h('div', { class: 'fi-name', title: info.name }, info.name),
              h('dl', { class: 'fi-kv' },
                h('div', { class: 'fi-kv-row' }, h('dt', null, 'Type'), h('dd', null, 'Torrent · ' + Fmt.catName(catId))),
                h('div', { class: 'fi-kv-row' }, h('dt', null, 'Files'), countEl),
                h('div', { class: 'fi-kv-row' }, h('dt', null, 'Info hash'), h('dd', { class: 'mono', title: info.infoHash }, info.infoHash.slice(0, 12) + '…'))))),
          list,
          h('div', { class: 'fi-disk' }, diskLine),
          diskWarn,
        );
        sync();

        const go = async (queueIt) => {
          const dir = dirIn.value.trim();
          if (!dir) { dirIn.classList.add('invalid'); dirIn.focus(); return; }
          startBtn.disabled = laterBtn.disabled = true;
          try {
            await api.addTorrent({
              token: info.token, dir, description: desc.value.trim(), start: !queueIt, queue: queueIt,
              files: picked.size === files.length ? null : [...picked],
            });
            m.close();
            if (queueIt) toast('Added to the main queue', { kind: 'success', action: queue.running ? null : { label: 'Start queue', run: () => api.startQueue() } });
          } catch (e) { toast(e.message, { kind: 'error' }); startBtn.disabled = laterBtn.disabled = !picked.size; }
        };
        startBtn.onclick = () => go(false);
        laterBtn.onclick = () => go(true);
        setTimeout(() => startBtn.focus(), 20);
      }
    }

    // ---------------------------------------------------------------- video pages (yt-dlp + ffmpeg)
    // Sites where a link is almost always a page with a video on it, not a file.
    const VIDEO_HOSTS = /(^|\.)(youtube\.com|youtu\.be|vimeo\.com|dailymotion\.com|twitch\.tv|tiktok\.com|x\.com|twitter\.com|instagram\.com|facebook\.com|fb\.watch|reddit\.com|v\.redd\.it|soundcloud\.com|bilibili\.com|bandcamp\.com|rumble\.com|streamable\.com|ted\.com|bitchute\.com|odysee\.com|nicovideo\.jp|mixcloud\.com|kick\.com)$/i;
    function isVideoPage(url) {
      try {
        const u = new URL(url);
        if (/\.[a-z0-9]{2,5}$/i.test(u.pathname) && !/\.(html?|php|aspx?)$/i.test(u.pathname)) return false; // a direct file
        return VIDEO_HOSTS.test(u.hostname);
      } catch { return false; }
    }
    const safeName = (s) => String(s || 'video').replace(/[\u0000-\u001f<>:"/\\|?*]+/g, '_').replace(/\s+/g, ' ').replace(/[. ]+$/, '').trim().slice(0, 150) || 'video';

    /** Make sure yt-dlp (and on Windows ffmpeg) are in place; resolves the tool status, or null if the user backs out. */
    async function ensureVideoTools() {
      const st = await api.videoTools();
      const need = [];
      // Deno (the Tauri build): the JavaScript runtime yt-dlp needs for YouTube
      const noRuntime = !!st.ytdlp.runtime && !st.ytdlp.runtime.installed;
      if (!st.ytdlp.installed) need.push('ytdlp');
      else if (noRuntime) need.push('deno');
      if (!st.ffmpeg.installed && st.ffmpeg.canInstall) need.push('ffmpeg');
      if (!need.length && !st.installing) return st;
      return videoSetupDialog(need, st.installing, noRuntime);
    }

    const TOOL_MB = { ytdlp: 23, deno: 41, ffmpeg: 80 };
    const TOOL_NAME = { ytdlp: 'yt-dlp', deno: 'Deno', ffmpeg: 'ffmpeg' };
    function toolProgressText(p) {
      if (!p) return '';
      const pct = p.total ? ` ${Math.floor((p.received / p.total) * 100)}%` : '';
      const of = p.of > 1 ? ` (${p.step} of ${p.of})` : '';
      if (p.phase === 'verify') return p.name === 'yt-dlp' ? `Checking yt-dlp's signature${of}…` : `Checking ${p.name || 'ffmpeg'}'s checksum${of}…`;
      if (p.phase === 'extract') return `Unpacking ${p.name || 'ffmpeg'}${of}…`;
      return `Downloading ${p.name || 'helpers'}${of}…${pct}`;
    }

    function videoSetupDialog(need, running, noRuntime = false) {
      return new Promise((resolve) => {
        let result = null;
        const item = (ic, name, text) => h('div', { class: 'vs-item' }, h('span', { class: 'vs-ic' }, icon(ic)), h('div', null, h('b', null, name), h('span', null, text)));
        const withDeno = need.includes('deno') || (noRuntime && need.includes('ytdlp'));
        const mb = need.reduce((a, n) => a + TOOL_MB[n], 0) + (noRuntime && need.includes('ytdlp') && !need.includes('deno') ? TOOL_MB.deno : 0);
        const bar = h('div', { class: 'pbar vs-bar', hidden: true }, h('i'), h('span'));
        const line = h('div', { class: 'vs-line', hidden: true });
        const err = h('div', { class: 'err-note', hidden: true });
        const getBtn = btn(need.length ? `Get ${need.length > 1 || withDeno && need[0] !== 'deno' ? 'them' : TOOL_NAME[need[0]]}` : 'Continue', { kind: 'primary', icon: 'i-down' });
        const showProgress = (p) => {
          bar.hidden = line.hidden = false;
          bar.firstChild.style.width = (p?.total ? (p.received / p.total) * 100 : 0) + '%';
          line.textContent = toolProgressText(p);
        };
        const off = api.on('video-tools', (p) => { if (p) showProgress(p); });
        const install = async () => {
          getBtn.disabled = true; err.hidden = true;
          showProgress({ phase: 'download', step: 1, of: need.length, name: TOOL_NAME[need[0]] });
          try {
            const st = running ? await waitForInstall() : await api.videoInstall(need);
            result = st;
            m.close();
          } catch (e) {
            bar.hidden = line.hidden = true;
            err.hidden = false;
            err.replaceChildren(icon('i-alert'), h('span', null, e.message));
            getBtn.disabled = false; getBtn.querySelector('span').textContent = 'Try again';
            running = null;
          }
        };
        // an install already started elsewhere (another dialog, Options): follow it to the end
        const waitForInstall = () => new Promise((res, rej) => {
          const stop = api.on('video-tools', async (p) => { if (!p) { stop(); const st = await api.videoTools(true); st.ytdlp.installed ? res(st) : rej(new Error('The install did not finish. Try again.')); } });
        });
        getBtn.onclick = install;
        const m = modal({
          title: 'Get ready for video downloads', icon: 't-video', width: 520, className: 'vs-dialog',
          body: [
            h('div', { class: 'vs-lead' }, h('b', null, 'Download videos from YouTube and 1,000+ sites'),
              h('span', null, `${withDeno ? 'Free helpers make' : 'Two free helpers make'} it work. Volt gets them once, and saving a video is then one click away.`)),
            h('div', { class: 'vs-items' },
              item('i-play', 'yt-dlp: finds the video', 'Reads a page and lists every quality the site offers, up to 4K, from YouTube, Vimeo and over a thousand other sites.'),
              withDeno ? item('i-gear', 'Deno: reads YouTube’s player', 'yt-dlp needs a JavaScript runtime to work out YouTube’s video links. Deno runs only that code, in its sandbox.') : '',
              item('i-merge', 'ffmpeg: joins picture and sound', 'Sites send their best quality as separate video and audio. ffmpeg puts them together into one file that plays anywhere.'),
              item('i-shield', 'Free, official and checked', `All are open source. Volt downloads them from their official releases and checks each file before it runs: yt-dlp against its developers' signing key, the others against their release checksums.${mb ? ` About ${mb} MB, once.` : ''}`)),
            bar, line, err,
          ],
          footer: [h('span', { class: 'sp' }), btn('Not now', { onclick: () => m.close() }), getBtn],
          onClose: () => { off(); resolve(result); },
        });
        if (running) install();
      });
    }

    function videoDialog(opts) {
      ensureVideoTools().then((st) => { if (st) openVideoDialog(opts); }, (e) => toast(e.message, { kind: 'error' }));
    }

    function openVideoDialog(opts) {
      const body = h('div', { class: 'vd' });
      const startBtn = btn('Start Download', { kind: 'primary', icon: 'i-down', disabled: true });
      const laterBtn = btn('Download Later', { disabled: true });
      const m = modal({
        title: 'Download Video', icon: 't-video', width: 640, body,
        footer: [laterBtn, h('span', { class: 'sp' }), btn('Cancel', { onclick: () => m.close() }), startBtn],
      });
      body.append(h('div', { class: 'loading-line' }, h('span', { class: 'spinner' }), 'Reading the page… this can take a few seconds.'),
        h('div', { class: 'code', style: { overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' } }, opts.url));

      api.videoInfo(opts.url, opts.cookieToken).then(build, (e) => {
        body.replaceChildren(h('div', { class: 'err-note' }, icon('i-alert'), h('span', null, e.message)),
          h('div', { class: 'code', style: { overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' } }, opts.url));
        startBtn.querySelector('span').textContent = 'Download as a file';
        startBtn.disabled = false;
        startBtn.onclick = () => { m.close(); fileInfoDialog({ url: opts.media || opts.url }); };
      });

      const signInNote = (info) => (info.signedIn
        ? h('div', { class: 'hint-note' }, icon('i-shield'), h('span', null, `This needs a sign-in, so Volt uses your browser's sign-in${typeof info.signedIn === 'string' ? ' to ' + info.signedIn : ''}. It keeps those cookies only until the download finishes.`))
        : '');

      function build(info) {
        if (info.playlist) return buildPlaylist(info);
        let choice = info.choices.find((c) => c.recommended) || info.choices[0];
        const catOf = (c) => (c.kind === 'audio' ? 'music' : 'video');
        let base = safeName(opts.title && !info.title ? opts.title : info.title);
        const pathIn = h('input', { class: 'input mono', value: joinPath(folderFor(catOf(choice)), `${base}.${choice.ext}`), spellcheck: 'false' });
        const showEnd = () => { pathIn.scrollLeft = pathIn.scrollWidth; };
        const desc = h('input', { class: 'input', placeholder: 'Optional note shown in the list' });

        // --- quality list
        const list = h('div', { class: 'vd-list', role: 'radiogroup', 'aria-label': 'Quality' });
        const rows = info.choices.map((c) => {
          const input = h('input', { type: 'radio', name: 'vd-q', checked: c === choice, onchange: () => pick(c) });
          return h('label', { class: 'vd-opt' + (c === choice ? ' on' : '') }, input,
            h('span', { class: 'vd-q' }, c.label, c.recommended ? h('span', { class: 'vd-tag' }, 'Recommended') : ''),
            h('span', { class: 'vd-d' }, c.detail),
            h('span', { class: 'vd-s' }, c.size > 0 ? '≈ ' + Fmt.size(c.size) : ''));
        });
        list.append(...rows);
        function pick(c) {
          const prev = choice; choice = c;
          rows.forEach((r, k) => r.classList.toggle('on', info.choices[k] === c));
          // keep the user's own folder and name; follow the category folder and the file type
          let { dir, file } = splitPath(pathIn.value.trim());
          if (!dir || samePath(dir, folderFor(catOf(prev)))) dir = folderFor(catOf(c));
          file = file.replace(new RegExp(`\\.${prev.ext}$`, 'i'), '') || base;
          pathIn.value = joinPath(dir, `${file}.${c.ext}`);
          showEnd(); queueDisk();
          showSubs?.();
        }

        // --- disk
        const diskLine = h('div', { class: 'fi-disk-line' });
        const diskWarn = h('div', { class: 'err-note', hidden: true });
        let diskSeq = 0, diskTimer = null;
        async function refreshDisk() {
          const seq = ++diskSeq;
          const d = await api.diskInfo(splitPath(pathIn.value.trim()).dir || folderFor(catOf(choice))).catch(() => null);
          if (seq !== diskSeq) return;
          if (!d || !(d.total > 0)) { diskLine.textContent = ''; diskWarn.hidden = true; return; }
          const drive = /^[a-z]:\\?$/i.test(d.root) ? 'Drive ' + d.root.slice(0, 2) : 'Disk';
          const size = choice.size > 0 ? choice.size : 0;
          diskLine.replaceChildren(h('span', null, `${drive}  ${Fmt.size(d.free)} free`), h('span', { class: 'fi-disk-after' }, size && size <= d.free ? Fmt.size(d.free - size) + ' left after' : ''));
          diskWarn.hidden = !(size > d.free);
          if (size > d.free) diskWarn.replaceChildren(icon('i-alert'), h('span', null, `Not enough space. This video needs about ${Fmt.size(size)} and ${drive.replace(/^Drive/, 'drive')} has ${Fmt.size(d.free)} free. Pick a smaller quality or another folder.`));
        }
        const queueDisk = () => { clearTimeout(diskTimer); diskTimer = setTimeout(refreshDisk, 250); };
        pathIn.addEventListener('input', () => { pathIn.classList.remove('invalid'); queueDisk(); });
        pathIn.addEventListener('blur', showEnd);
        const browse = btn('Browse…', { icon: 'i-folder', onclick: async () => {
          const { dir, file } = splitPath(pathIn.value.trim());
          const p = await api.chooseFolder(dir || folderFor(catOf(choice)));
          if (p) { pathIn.value = joinPath(p, file || `${base}.${choice.ext}`); showEnd(); queueDisk(); }
        } });

        const meta = [info.uploader, info.duration ? Fmt.duration(info.duration) : '', info.chapters ? `${info.chapters} chapters` : '', info.site].filter(Boolean);
        const row = (label, ...control) => [h('span', { class: 'fi-label' }, label), h('div', { class: 'fi-ctl' }, ...control)];

        // --- subtitles: one language, inside the video or as a .srt next to it
        const subsList = info.subtitles || [];
        let subsSeparate = !info.hasFfmpeg;
        const subSel = h('select', { class: 'input vd-subsel', 'aria-label': 'Subtitles' }, h('option', { value: '' }, 'None'),
          ...subsList.map((x, k) => h('option', { value: String(k) }, x.name)));
        const subSep = checkbox(subsSeparate, (v) => (subsSeparate = v), 'Save as a separate .srt file');
        if (!info.hasFfmpeg) subSep.hidden = true;
        const subsCells = subsList.length ? row('Subtitles', h('div', { class: 'vd-subrow' }, subSel, subSep)) : [];
        const showSubs = () => subsCells.forEach((el) => { el.hidden = choice.kind === 'audio'; });
        showSubs();
        const chosenSubs = () => {
          const x = subSel.value === '' || choice.kind === 'audio' ? null : subsList[Number(subSel.value)];
          return x ? { langs: [x.code], auto: x.auto, embed: !subsSeparate } : null;
        };

        body.replaceChildren(
          h('div', { class: 'vd-head' },
            info.thumbnail ? h('img', { class: 'vd-thumb', src: info.thumbnail, alt: '' }) : h('span', { class: 'vd-thumb none' }, typeTile('video', 'lg')),
            h('div', { class: 'vd-info' }, h('b', { class: 'vd-title', title: info.title }, info.title), h('span', { class: 'vd-meta' }, meta.join(' · ')))),
          info.live ? h('div', { class: 'hint-note' }, icon('i-info'), h('span', null, 'This is a live stream. Volt records it from now until you stop the download or the stream ends.')) : '',
          signInNote(info),
          info.playlistUrl ? h('div', { class: 'hint-note vd-plhint' }, icon('i-info'), h('span', null, 'This video is part of a playlist.'),
            h('button', { class: 'link', onclick: () => { m.close(); openVideoDialog({ url: info.playlistUrl }); } }, 'Get the whole playlist…')) : '',
          h('div', { class: 'field-label' }, 'Quality'),
          list,
          !info.hasFfmpeg ? h('div', { class: 'hint-note' }, icon('i-info'), h('span', null, 'Install ffmpeg (for example with your package manager) for HD qualities, which come as separate video and audio.')) : '',
          h('div', { class: 'fi-form vd-form' },
            ...row('Save as', h('div', { class: 'input-row' }, pathIn, browse)),
            ...subsCells,
            ...row('Description', desc)),
          h('div', { class: 'fi-disk' }, diskLine),
          diskWarn);
        refreshDisk();
        requestAnimationFrame(showEnd);

        const go = async (queueIt) => {
          const { dir, file } = splitPath(pathIn.value.trim());
          if (!file.trim()) { pathIn.classList.add('invalid'); pathIn.focus(); return; }
          startBtn.disabled = laterBtn.disabled = true;
          try {
            await api.addVideo({
              url: info.webpageUrl || opts.url, title: info.title, filename: file.trim(), dir: dir || folderFor(catOf(choice)), choice,
              description: desc.value.trim(), start: !queueIt, queue: queueIt, subs: chosenSubs(), signedIn: info.signedIn, cookieToken: opts.cookieToken,
            });
            m.close();
            if (queueIt) toast('Added to the main queue', { kind: 'success', action: queue.running ? null : { label: 'Start queue', run: () => api.startQueue() } });
          } catch (e) { toast(e.message, { kind: 'error' }); startBtn.disabled = laterBtn.disabled = false; }
        };
        startBtn.disabled = laterBtn.disabled = false;
        startBtn.onclick = () => go(false);
        laterBtn.onclick = () => go(true);
        for (const el of [pathIn, desc]) el.addEventListener('keydown', (e) => { if (e.key === 'Enter') go(false); });
        setTimeout(() => startBtn.focus(), 20);
      }

      /** A playlist: pick a quality ceiling and which videos; they go to one folder, numbered, as an album. */
      function buildPlaylist(info) {
        const dlg = body.closest('.dialog');
        if (dlg) { dlg.querySelector('.dialog-head h2').textContent = 'Download Playlist'; dlg.setAttribute('aria-label', 'Download Playlist'); }
        const entries = info.entries || [];
        const picked = new Set(entries.filter((e) => e.available).map((e) => e.index));
        let choice = info.choices.find((c) => c.recommended) || info.choices[0];
        let number = true, m3u = true;
        const catOf = (c) => (c.kind === 'audio' ? 'music' : 'video');
        const folderName = safeName(info.title || 'Playlist');
        const pathIn = h('input', { class: 'input mono', value: joinPath(folderFor(catOf(choice)), folderName), spellcheck: 'false' });
        const showEnd = () => { pathIn.scrollLeft = pathIn.scrollWidth; };
        const clock = (s) => { s = Math.round(s || 0); const hh = Math.floor(s / 3600), mm = Math.floor((s % 3600) / 60), ss = String(s % 60).padStart(2, '0'); return hh ? `${hh}:${String(mm).padStart(2, '0')}:${ss}` : `${mm}:${ss}`; };
        const chosen = () => entries.filter((e) => picked.has(e.index));
        const seconds = () => chosen().reduce((a, e) => a + (e.duration || 0), 0);
        const estimate = (c) => Math.round(seconds() * (c.kbps || 0) * 125);

        // --- quality: ceilings that each video is fetched at (or the best it has below)
        const list = h('div', { class: 'vd-list vd-short', role: 'radiogroup', 'aria-label': 'Quality' });
        const sizeEls = [];
        const rows = info.choices.map((c) => {
          const input = h('input', { type: 'radio', name: 'vd-q', checked: c === choice, onchange: () => pick(c) });
          const s = h('span', { class: 'vd-s' });
          sizeEls.push(s);
          return h('label', { class: 'vd-opt' + (c === choice ? ' on' : '') }, input,
            h('span', { class: 'vd-q' }, c.label, c.recommended ? h('span', { class: 'vd-tag' }, 'Recommended') : ''),
            h('span', { class: 'vd-d' }, c.detail), s);
        });
        list.append(...rows);
        function pick(c) {
          const prev = choice; choice = c;
          rows.forEach((r, k) => r.classList.toggle('on', info.choices[k] === c));
          if (samePath(pathIn.value.trim(), joinPath(folderFor(catOf(prev)), folderName))) { pathIn.value = joinPath(folderFor(catOf(c)), folderName); showEnd(); }
          refresh();
        }

        // --- the videos
        const countEl = h('span', { class: 'vd-count' });
        const allInput = h('input', { type: 'checkbox', onchange: (e) => { for (const x of entries) if (x.available) e.target.checked ? picked.add(x.index) : picked.delete(x.index); entryBoxes.forEach(([x, inp]) => { inp.checked = picked.has(x.index); }); refresh(); } });
        const allBox = h('label', { class: 'check' }, allInput, h('span', { class: 'check-box' }, icon('i-check')), h('span', null, 'Select all'));
        const entryBoxes = [];
        const ents = h('div', { class: 'vd-ents', role: 'group', 'aria-label': 'Videos in the playlist' },
          ...entries.map((e) => {
            const inp = h('input', { type: 'checkbox', checked: picked.has(e.index), disabled: !e.available, onchange: (ev) => { ev.target.checked ? picked.add(e.index) : picked.delete(e.index); refresh(); } });
            entryBoxes.push([e, inp]);
            return h('label', { class: 'vd-ent check' + (e.available ? '' : ' na'), title: e.available ? e.title : 'This video is private, deleted or needs a sign-in' }, inp,
              h('span', { class: 'check-box' }, icon('i-check')),
              h('span', { class: 'vd-n' }, String(e.index)),
              h('span', { class: 'vd-t' }, e.title),
              h('span', { class: 'vd-dur' }, e.available ? (e.duration ? clock(e.duration) : '') : 'Unavailable'));
          }));

        // --- disk
        const diskLine = h('div', { class: 'fi-disk-line' });
        const diskWarn = h('div', { class: 'err-note', hidden: true });
        let diskSeq = 0, diskTimer = null;
        async function refreshDisk() {
          const seq = ++diskSeq;
          const d = await api.diskInfo(pathIn.value.trim() || folderFor(catOf(choice))).catch(() => null);
          if (seq !== diskSeq) return;
          if (!d || !(d.total > 0)) { diskLine.textContent = ''; diskWarn.hidden = true; return; }
          const drive = /^[a-z]:\\?$/i.test(d.root) ? 'Drive ' + d.root.slice(0, 2) : 'Disk';
          const size = estimate(choice);
          diskLine.replaceChildren(h('span', null, `${drive}  ${Fmt.size(d.free)} free`), h('span', { class: 'fi-disk-after' }, size && size <= d.free ? Fmt.size(d.free - size) + ' left after' : ''));
          diskWarn.hidden = !(size > d.free);
          if (size > d.free) diskWarn.replaceChildren(icon('i-alert'), h('span', null, `Not enough space. These videos need about ${Fmt.size(size)} and ${drive.replace(/^Drive/, 'drive')} has ${Fmt.size(d.free)} free. Pick fewer videos, a smaller quality or another folder.`));
        }
        const queueDisk = () => { clearTimeout(diskTimer); diskTimer = setTimeout(refreshDisk, 250); };
        pathIn.addEventListener('input', () => { pathIn.classList.remove('invalid'); queueDisk(); });
        pathIn.addEventListener('blur', showEnd);
        const browse = btn('Browse…', { icon: 'i-folder', onclick: async () => {
          const p = await api.chooseFolder(pathIn.value.trim() || folderFor(catOf(choice)));
          if (p) { pathIn.value = p; showEnd(); queueDisk(); }
        } });

        function refresh() {
          const n = picked.size, avail = entries.filter((e) => e.available).length;
          sizeEls.forEach((s, k) => { const b = estimate(info.choices[k]); s.textContent = b > 0 ? '≈ ' + Fmt.size(b) : ''; });
          countEl.textContent = `${n} of ${entries.length} selected` + (seconds() ? ` · ${Fmt.duration(seconds())}` : '');
          allInput.checked = n > 0 && n === avail;
          allInput.indeterminate = n > 0 && n < avail;
          startBtn.disabled = laterBtn.disabled = n === 0;
          startBtn.querySelector('span').textContent = n === 1 ? 'Download 1 Video' : `Download ${n} Videos`;
          queueDisk();
        }

        // subtitles: one language for every video (written ones where a video has them, else the
        // site's automatic captions); offered in the languages this computer is set to, plus English
        const langName = (() => { try { const dn = new Intl.DisplayNames([navigator.language], { type: 'language' }); return (c) => dn.of(c) || c; } catch { return (c) => c; } })();
        const subLangs = [...new Set([...(navigator.languages || []).map((l) => l.split('-')[0].toLowerCase()), 'en'])];
        let plSubsSeparate = !info.hasFfmpeg;
        const plSubSel = h('select', { class: 'input vd-subsel', 'aria-label': 'Subtitles' }, h('option', { value: '' }, 'None'),
          ...subLangs.map((c) => h('option', { value: c }, langName(c))));
        const plSubSep = checkbox(plSubsSeparate, (v) => (plSubsSeparate = v), 'Save as separate .srt files');
        if (!info.hasFfmpeg) plSubSep.hidden = true;

        const total = entries.reduce((a, e) => a + (e.duration || 0), 0);
        const meta = [info.uploader, `${info.count || entries.length} videos`, total ? Fmt.duration(total) : ''].filter(Boolean);
        const row = (label, ...control) => [h('span', { class: 'fi-label' }, label), h('div', { class: 'fi-ctl' }, ...control)];
        body.replaceChildren(
          h('div', { class: 'vd-head' },
            info.thumbnail ? h('img', { class: 'vd-thumb', src: info.thumbnail, alt: '' }) : h('span', { class: 'vd-thumb none' }, typeTile('video', 'lg')),
            h('div', { class: 'vd-info' }, h('b', { class: 'vd-title', title: info.title }, info.title), h('span', { class: 'vd-meta' }, meta.join(' · ')),
              h('span', { class: 'vd-meta' }, 'Saved to one folder as an album: players show the videos in order, under the playlist name.'))),
          info.truncated ? h('div', { class: 'hint-note' }, icon('i-info'), h('span', null, `This playlist is long: Volt lists its first ${entries.length.toLocaleString()} videos.`)) : '',
          signInNote(info),
          h('div', { class: 'field-label' }, 'Quality'),
          list,
          !info.hasFfmpeg ? h('div', { class: 'hint-note' }, icon('i-info'), h('span', null, 'Install ffmpeg (for example with your package manager) for HD qualities, which come as separate video and audio.')) : '',
          h('div', { class: 'vd-ents-head' }, h('span', { class: 'field-label' }, 'Videos'), countEl, h('span', { class: 'sp' }), allBox),
          ents,
          h('div', { class: 'fi-form vd-form' },
            ...row('Folder', h('div', { class: 'input-row' }, pathIn, browse)),
            ...row('Subtitles', h('div', { class: 'vd-subrow' }, plSubSel, plSubSep))),
          h('div', { class: 'vd-opts' },
            checkbox(number, (v) => (number = v), 'Number the files in playlist order'),
            checkbox(m3u, (v) => (m3u = v), 'Make a playlist file (.m3u8) for video players')),
          h('div', { class: 'fi-disk' }, diskLine),
          diskWarn);
        refresh();
        requestAnimationFrame(showEnd);
        setTimeout(showEnd, 80); // again once fonts have settled

        const go = async (queueIt) => {
          const dir = pathIn.value.trim();
          if (!dir) { pathIn.classList.add('invalid'); pathIn.focus(); return; }
          const list = chosen();
          startBtn.disabled = laterBtn.disabled = true;
          try {
            await api.addVideoPlaylist({
              playlist: { id: info.id, title: info.title, uploader: info.uploader, count: info.count || entries.length, thumbnail: info.thumbnail },
              entries: list.map(({ index, url, title, duration }) => ({ index, url, title, duration })),
              dir, choice, number, m3u, start: !queueIt, signedIn: info.signedIn, cookieToken: opts.cookieToken,
              subs: plSubSel.value && choice.kind !== 'audio' ? { langs: [plSubSel.value], auto: 'fallback', embed: !plSubsSeparate } : null,
            });
            m.close();
            const what = list.length === 1 ? '1 video' : `${list.length} videos`;
            if (queueIt) toast(`Added ${what} to the main queue`, { kind: 'success', action: queue.running ? null : { label: 'Start queue', run: () => api.startQueue() } });
            else toast(`Downloading ${what}, ${settings.maxConcurrent} at a time`, { kind: 'success' });
          } catch (e) { toast(e.message, { kind: 'error' }); refresh(); }
        };
        startBtn.onclick = () => go(false);
        laterBtn.onclick = () => go(true);
        pathIn.addEventListener('keydown', (e) => { if (e.key === 'Enter') go(false); });
        setTimeout(() => startBtn.focus(), 20);
      }
    }

    function deleteDialog(ids, { force = false } = {}) {
      if (!ids.length) return;
      const list = ids.map((id) => items.get(id)).filter(Boolean);
      const doDelete = async (deleteFile) => { await safe(api.remove)(ids, { deleteFile }); state.sel.clear(); };
      if (!settings.confirmDelete && !force) return doDelete(false);
      let alsoFile = false;
      const anyDone = list.some((i) => i.status === 'completed');
      const m = modal({
        title: list.length === 1 ? 'Delete download?' : `Delete ${list.length} downloads?`, icon: h('span', { class: 'dialog-ic', style: { background: 'var(--danger-soft)', color: 'var(--danger)', width: '30px', height: '30px' } }, icon('i-trash')), width: 460,
        body: [
          h('p', null, list.length === 1 ? h('span', null, 'Remove ', h('b', null, list[0].filename), ' from the list.') : `Remove ${list.length} items from the list.`, list.some((i) => i.status !== 'completed') ? ' Partially downloaded data will be discarded.' : ''),
          anyDone ? checkbox(false, (v) => (alsoFile = v), 'Also delete the downloaded file from disk') : '',
        ],
        footer: [h('span', { class: 'sp' }), btn('Cancel', { onclick: () => m.close() }), btn('Delete', { kind: 'danger', onclick: () => { m.close(); doDelete(alsoFile); } })],
      });
    }

    function renameDialog(id) {
      const i = items.get(id);
      const input = h('input', { class: 'input', value: i.filename, autofocus: true, spellcheck: 'false' });
      const go = async () => { try { await api.rename(id, input.value.trim()); m.close(); } catch (e) { toast(e.message, { kind: 'error' }); } };
      input.addEventListener('keydown', (e) => { if (e.key === 'Enter') go(); });
      const m = modal({ title: 'Rename', width: 460, body: field('File name', input), footer: [h('span', { class: 'sp' }), btn('Cancel', { onclick: () => m.close() }), btn('Rename', { kind: 'primary', onclick: go })] });
      setTimeout(() => { const dot = i.filename.lastIndexOf('.'); input.setSelectionRange(0, dot > 0 ? dot : i.filename.length); }, 40);
    }

    function propertiesDialog(id) {
      const i = items.get(id);
      const plain = i.kind !== 'video' && i.kind !== 'torrent'; // a file over HTTP
      const desc = h('input', { class: 'input', value: i.description || '' });
      const conns = h('input', { class: 'input num', type: 'number', min: 1, max: 32, value: i.maxConnections || settings.maxConnections });
      const limit = h('input', { class: 'input num', type: 'number', min: 0, value: i.speedLimit || 0 });
      const m = modal({
        title: 'Properties', width: 560, icon: typeTile(i.category),
        body: [
          h('dl', { class: 'kv' },
            h('dt', null, 'File'), h('dd', null, i.filename),
            h('dt', null, 'Status'), h('dd', null, Fmt.STATUS[i.status] + (i.error ? ' — ' + i.error : '')),
            h('dt', null, 'Size'), h('dd', null, i.size > 0 ? `${Fmt.size(i.size)} (${i.size.toLocaleString()} bytes)` : 'Unknown'),
            h('dt', null, 'Downloaded'), h('dd', null, Fmt.size(i.downloaded)),
            h('dt', null, 'Saved to'), h('dd', null, i.dir),
            h('dt', null, 'Address'), h('dd', { class: 'code' }, i.url),
            i.finalUrl && i.finalUrl !== i.url ? [h('dt', null, 'Redirected to'), h('dd', { class: 'code' }, i.finalUrl)] : '',
            i.referrer ? [h('dt', null, 'Referrer'), h('dd', null, i.referrer)] : '',
            i.kind === 'video' ? [h('dt', null, 'Quality'), h('dd', null, i.formatLabel || '—')]
              : i.kind === 'torrent' ? [
                h('dt', null, 'Files'), h('dd', null, `${(i.files || []).filter((f) => f.selected).length} of ${(i.files || []).length}`),
                h('dt', null, 'Info hash'), h('dd', { class: 'code' }, i.infoHash || '—'),
                h('dt', null, 'Uploaded'), h('dd', null, Fmt.size(i.uploaded || 0))]
              : [h('dt', null, 'Resume'), h('dd', null, i.resumable === true ? 'Supported' : i.resumable === false ? 'Not supported' : 'Unknown')],
            h('dt', null, 'Added'), h('dd', null, Fmt.date(i.added)),
            h('dt', null, 'Last try'), h('dd', null, Fmt.date(i.lastTry) || '—'),
            i.completedAt ? [h('dt', null, 'Finished'), h('dd', null, Fmt.date(i.completedAt))] : ''),
          field('Description', desc),
          h('div', { class: 'grid2' },
            plain ? field('Connections', h('div', { class: 'input-row' }, conns, h('span', { class: 'unit' }, 'for this file'))) : h('span'),
            field('Speed limit', h('div', { class: 'input-row' }, limit, h('span', { class: 'unit' }, 'KB/s (0 = none)')))),
        ],
        footer: [
          i.status !== 'completed' && plain ? btn('Refresh address…', { icon: 'i-redo', onclick: () => { m.close(); refreshDialog(i); } }) : '',
          h('span', { class: 'sp' }), btn('Cancel', { onclick: () => m.close() }),
          btn('Save', { kind: 'primary', onclick: async () => { await safe(api.update)(id, { description: desc.value, ...(plain ? { maxConnections: +conns.value } : {}), speedLimit: +limit.value }); m.close(); } }),
        ],
      });
    }

    function batchDialog(links) {
      const body = h('div', { style: { display: 'flex', flexDirection: 'column', gap: '12px' } });
      const picked = new Set();
      const m = modal({ title: 'Batch download', icon: 'i-list', width: 620, body, footer: [] });
      const build = (urls) => {
        urls.forEach((u) => picked.add(u));
        if (!urls.length) {
          body.replaceChildren(h('div', { class: 'hint-note' }, icon('i-info'), h('span', null, 'Copy some links (or a whole page of text containing links) to the clipboard, then open this again.')));
          m.box.querySelector('.dialog-foot')?.remove();
          return;
        }
        const count = h('b');
        const upd = () => { count.textContent = `${picked.size} of ${urls.length} selected`; addBtn.disabled = queueBtn.disabled = !picked.size; };
        const addBtn = btn('Start now', { kind: 'primary', onclick: () => go(false) });
        const queueBtn = btn('Add to queue', { onclick: () => go(true) });
        body.replaceChildren(
          h('p', null, 'Volt found these links. Untick any you don’t want.'),
          h('div', { class: 'batch-list' }, ...urls.map((u) => h('label', null, checkbox(true, (v) => { v ? picked.add(u) : picked.delete(u); upd(); }, ''), typeTile(guessCat(u)), h('span', { class: 'u', title: u }, u)))),
        );
        const foot = m.box.querySelector('.dialog-foot') || m.box.appendChild(h('div', { class: 'dialog-foot' }));
        foot.replaceChildren(count, h('span', { class: 'sp' }), btn('Cancel', { onclick: () => m.close() }), queueBtn, addBtn);
        upd();
      };
      const go = async (q) => {
        for (const url of picked) await safe(api.add)({ url, start: !q, queue: q, quiet: true });
        m.close();
        toast(`${picked.size} downloads added${q ? ' to the queue' : ''}`, { kind: 'success' });
      };
      if (links) build(links); else api.clipboard().then((t) => build(extractLinks(t)));
    }
    function guessCat(u) {
      const ext = (u.split('?')[0].replace(/\.\d{3}$/, '').split('.').pop() || '').toLowerCase(); // x.7z.003 -> 7z
      const map = { zip: 'compressed', rar: 'compressed', '7z': 'compressed', gz: 'compressed', iso: 'compressed', pdf: 'documents', docx: 'documents', txt: 'documents', mp3: 'music', flac: 'music', wav: 'music', exe: 'programs', msi: 'programs', dmg: 'programs', apk: 'programs', mp4: 'video', mkv: 'video', webm: 'video', avi: 'video', jpg: 'images', png: 'images', webp: 'images', gif: 'images' };
      return map[ext] || 'general';
    }

    function optionsDialog(tab = 'general') {
      const draft = structuredClone(settings);
      const tabs = [
        ['general', 'General', 'i-gear'], ['save', 'Save to', 'i-folder'], ['connection', 'Connection', 'i-globe'],
        ['speed', 'Speed limiter', 'i-gauge'], ['browser', 'Browser', 'i-plug'], ['video', 'Video', 't-video'], ['appearance', 'Appearance', 'i-sun'],
      ];
      const panel = h('div', { class: 'opt-panel' });
      const tabEls = tabs.map(([id, label, ic]) => h('button', { class: id === tab ? 'on' : '', onclick: () => show(id) }, icon(ic), label));
      const row = (title, desc, control) => h('div', { class: 'opt-row' }, h('div', { class: 'txt' }, h('b', null, title), desc ? h('span', null, desc) : ''), control);
      const sw = (path) => toggle(get(path), (v) => set(path, v));
      const get = (p) => p.split('.').reduce((o, k) => o[k], draft);
      const set = (p, v) => { const ks = p.split('.'); ks.slice(0, -1).reduce((o, k) => o[k], draft)[ks.at(-1)] = v; };
      const numInput = (p, min, max) => h('input', { class: 'input num', type: 'number', min, max, value: get(p), oninput: (e) => set(p, Math.max(min, Math.min(max, +e.target.value || min))) });

      function show(id) {
        tab = id;
        tabEls.forEach((b, k) => b.classList.toggle('on', tabs[k][0] === id));
        const P = {
          general: () => [h('h3', null, 'General'),
            row('Ask before each download', 'Show the Download File Info dialog with name, folder and category', sw('showFileInfoDialog')),
            row('Show progress window', 'Open a progress window when a download starts', sw('showProgressDialog')),
            row('Show completion window', 'Keep the progress window open with Open / Open folder when done', sw('showCompleteDialog')),
            row('Confirm before deleting', null, sw('confirmDelete')),
            row('Keep running in the tray', 'Closing the window keeps downloads going', sw('minimizeToTray')),
            row('Keep Volt up to date', 'Download new versions in the background. They install when you restart Volt.', sw('autoUpdate')),
            row('Watch the clipboard', 'Offer to download when you copy a link to a file type listed under Browser', sw('clipboardMonitor'))],
          save: () => {
            // Folders picked with "Remember this folder for …" in the Download File Info dialog.
            const rememberedFolders = () => {
              const list = h('div', { class: 'remembered' });
              const draw = () => {
                const set = Object.entries(draft.categoryDirs || {}).filter(([, d]) => d);
                list.hidden = !set.length;
                list.replaceChildren(h('span', { class: 'field-label' }, 'Remembered folders'), ...set.map(([c, d]) => h('div', { class: 'remembered-row' },
                  h('span', { class: 'remembered-cat' }, Fmt.catName(c)), h('span', { class: 'code', title: d }, d),
                  btn('Forget', { kind: 'sm', onclick: () => { draft.categoryDirs = { ...draft.categoryDirs, [c]: '' }; draw(); } }))));
              };
              draw();
              return list;
            };
            const dir = h('input', { class: 'input mono', value: draft.downloadRoot, oninput: (e) => (draft.downloadRoot = e.target.value) });
            return [h('h3', null, 'Save to'),
              field('Download folder', h('div', { class: 'input-row' }, dir, btn('Browse…', { icon: 'i-folder', onclick: async () => { const p = await api.chooseFolder(dir.value); if (p) { dir.value = p; draft.downloadRoot = p; } } }))),
              row('Sort into category folders', 'Compressed, Documents, Music, Programs, Video and Images each get a sub-folder', sw('useCategoryFolders')),
              rememberedFolders(),
              h('div', { class: 'hint-note' }, icon('i-info'), h('span', null, 'Files are written to a ', h('span', { class: 'code' }, '.volt-part'), ' file while downloading and renamed when complete.'))];
          },
          connection: () => [h('h3', null, 'Connection'),
            row('Connections per download', 'More connections usually means more speed. Some servers limit this; 8 is a safe default.', h('div', { class: 'range-row' },
              h('input', { type: 'range', min: 1, max: 32, value: draft.maxConnections, oninput: (e) => { draft.maxConnections = +e.target.value; e.target.nextSibling.textContent = e.target.value; } }), h('b', { style: { width: '24px' } }, String(draft.maxConnections)))),
            row('Downloads at once (queue)', 'How many queued downloads run at the same time', numInput('maxConcurrent', 1, 20)),
            row('Connection timeout', 'Seconds to wait for a server before retrying', h('div', { class: 'input-row' }, numInput('timeout', 5, 300), h('span', { class: 'unit' }, 'sec')))],
          speed: () => [h('h3', null, 'Speed limiter'),
            row('Limit total download speed', 'Leave bandwidth for calls, games and streaming', sw('speedLimitEnabled')),
            row('Maximum speed', null, h('div', { class: 'input-row' }, numInput('speedLimit', 16, 10_000_000), h('span', { class: 'unit' }, 'KB/s'))),
            h('div', { class: 'hint-note' }, icon('i-info'), h('span', null, 'Right-click the Speed Limiter toolbar button for quick presets. Per-file limits are in each download’s Properties and progress window.'))],
          browser: () => [h('h3', null, 'Browser integration'),
            field('Capture these file types', h('textarea', { class: 'input mono', rows: 3, oninput: (e) => (draft.captureExtensions = e.target.value.replace(/[,.]/g, ' ').replace(/\s+/g, ' ').trim()) }, draft.captureExtensions), 'Space-separated extensions. The extension hands these to Volt instead of the browser.'),
            row('Local port', 'Where the extension talks to Volt (127.0.0.1 only)', numInput('browserPort', 1024, 65535)),
            btn('How to install the extension…', { icon: 'i-plug', onclick: () => browserDialog() })],
          video: () => {
            const box = h('div', { class: 'opt-video' });
            const line = h('div', { class: 'vs-line' });
            let busy = false;
            const draw = async () => {
              const st = await api.videoTools(true).catch(() => null);
              if (!st) return;
              busy = !!st.installing;
              const run = (which) => async () => {
                busy = true; draw();
                try { await api.videoInstall(which); toast('Updated', { kind: 'success' }); } catch (e) { toast(e.message, { kind: 'error' }); }
                busy = false; line.textContent = ''; draw();
              };
              box.replaceChildren(
                row('yt-dlp', st.ytdlp.installed ? `Version ${st.ytdlp.version || 'unknown'}. Video sites change often: update when a video stops working.` : 'Not installed. Reads video pages on YouTube and over a thousand other sites.',
                  btn(st.ytdlp.installed ? 'Update' : 'Install', { disabled: busy, onclick: run(['ytdlp']) })),
                st.ytdlp.runtime ? row('Deno', st.ytdlp.runtime.installed ? `Version ${st.ytdlp.runtime.version || 'unknown'}${st.ytdlp.runtime.own ? '' : ' (your system’s)'}. Runs YouTube’s player code for yt-dlp.` : 'Not installed. yt-dlp needs it for YouTube.',
                  btn(st.ytdlp.runtime.own ? 'Update' : 'Install', { disabled: busy, onclick: run(['deno']) })) : '',
                row('ffmpeg', st.ffmpeg.installed ? `Version ${String(st.ffmpeg.version || 'unknown').slice(0, 24)}${st.ffmpeg.system ? ' (your system’s)' : ''}. Joins video and audio, converts to MP3.` : st.ffmpeg.canInstall ? 'Not installed. Needed for HD qualities and MP3.' : 'Not found. Install it with your package manager for HD qualities and MP3.',
                  st.ffmpeg.canInstall ? btn(st.ffmpeg.installed ? 'Update' : 'Install', { disabled: busy, onclick: run(['ffmpeg']) }) : h('span')),
                line,
                h('div', { class: 'hint-note' }, icon('i-info'), h('span', null, 'Volt keeps these in its own folder. yt-dlp is checked against its developers’ signing key, the others against their release checksums, before any of them runs.')));
            };
            const off = api.on('video-tools', (p) => { if (!box.isConnected) return off(); line.textContent = toolProgressText(p); });
            draw();
            return [h('h3', null, 'Video downloads'), box];
          },
          appearance: () => [h('h3', null, 'Appearance'),
            row('Theme', null, segCtl([['system', 'System', 'i-gear'], ['light', 'Light', 'i-sun'], ['dark', 'Dark', 'i-moon']], draft.theme, (v) => (draft.theme = v))),
            row('Row density', 'Compact fits more rows, like classic download managers', segCtl([['comfortable', 'Comfortable'], ['compact', 'Compact']], draft.density, (v) => (draft.density = v)))],
        };
        panel.replaceChildren(...P[id]());
      }
      const m = modal({
        title: 'Options', icon: 'i-gear', width: 720, className: 'options-dialog',
        body: h('div', { class: 'options' }, h('nav', { class: 'opt-tabs' }, ...tabEls), panel),
        footer: [h('span', { class: 'sp' }), btn('Cancel', { onclick: () => m.close() }), btn('Save', { kind: 'primary', onclick: async () => { await safe(api.setSettings)(draft); m.close(); toast('Options saved', { kind: 'success' }); } })],
      });
      m.box.querySelector('.dialog-body').style.padding = '0';
      show(tab);
    }
    function segCtl(opts, value, onchange) {
      const el = h('div', { class: 'seg-ctl', role: 'radiogroup' });
      const draw = () => el.replaceChildren(...opts.map(([v, l, ic]) => h('button', { class: v === value ? 'on' : '', role: 'radio', 'aria-checked': String(v === value), onclick: () => { value = v; onchange(v); draw(); } }, ic ? icon(ic) : '', l)));
      draw();
      return el;
    }

    function schedulerDialog() {
      const s = structuredClone(settings.scheduler);
      const DAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
      const days = h('div', { class: 'days' });
      const drawDays = () => days.replaceChildren(...DAYS.map((d, k) => h('button', { class: s.days.includes(k) ? 'on' : '', 'aria-pressed': String(s.days.includes(k)), onclick: () => { s.days = s.days.includes(k) ? s.days.filter((x) => x !== k) : [...s.days, k].sort(); drawDays(); } }, d)));
      drawDays();
      const start = h('input', { class: 'input num', type: 'time', value: s.start, oninput: (e) => (s.start = e.target.value) });
      const stopT = h('input', { class: 'input num', type: 'time', value: s.stop, disabled: !s.useStop, oninput: (e) => (s.stop = e.target.value) });
      const whenDone = h('select', { class: 'input', onchange: (e) => (s.whenDone = e.target.value) },
        ...[['nothing', 'Do nothing'], ['exit', 'Exit Volt'], ['shutdown', 'Shut down the computer']].map(([v, l]) => h('option', { value: v, selected: s.whenDone === v }, l)));
      const m = modal({
        title: 'Scheduler', icon: 'i-alarm', width: 520,
        body: [
          h('div', { class: 'opt-row' }, h('div', { class: 'txt' }, h('b', null, 'Run the main queue on a schedule'), h('span', null, `${queue.total} item${queue.total === 1 ? '' : 's'} in the queue · ${queue.remaining} waiting`)), toggle(s.enabled, (v) => (s.enabled = v))),
          h('div', { class: 'grid2' },
            field('Start at', start),
            field('Stop at', h('div', { class: 'input-row' }, stopT, checkbox(s.useStop, (v) => { s.useStop = v; stopT.disabled = !v; }, 'Enabled')))),
          field('On these days', days),
          field('When the queue is done', whenDone),
          h('div', { class: 'hint-note' }, icon('i-info'), h('span', null, 'Use “Download Later” in the Download File Info dialog, or right-click › Add to queue, to put files in the queue.')),
        ],
        footer: [btn('Start queue now', { icon: 'i-q-start', onclick: () => { api.startQueue(); m.close(); } }), h('span', { class: 'sp' }), btn('Cancel', { onclick: () => m.close() }), btn('Save', { kind: 'primary', onclick: async () => { await safe(api.setSettings)({ scheduler: s }); m.close(); } })],
      });
    }

    async function browserDialog() {
      const info = await api.info();
      const m = modal({
        title: 'Browser integration', icon: 'i-plug', width: 560,
        body: [
          h('p', null, 'The Volt extension hands downloads from your browser to Volt, with the cookies and referrer the site expects, and adds “Download with Volt” to the right-click menu on links.'),
          h('ol', { style: { margin: 0, paddingLeft: '18px', display: 'flex', flexDirection: 'column', gap: '8px', color: 'var(--text-2)' } },
            h('li', null, 'Open ', h('span', { class: 'code' }, 'chrome://extensions'), ' (or edge://, brave://) and turn on ', h('b', null, 'Developer mode'), '.'),
            h('li', null, 'Click ', h('b', null, 'Load unpacked'), ' and pick the ', h('span', { class: 'code' }, 'extension'), ' folder.'),
            h('li', null, 'Pin the Volt icon. A green dot means it can reach the app.')),
          h('div', { class: info.bridgePort ? 'hint-note' : 'err-note' }, icon(info.bridgePort ? 'i-check' : 'i-alert'),
            h('span', null, info.bridgePort ? `Volt is listening on 127.0.0.1:${info.bridgePort}.` : 'The browser bridge is not running — another app may be using its port. Change it in Options › Browser.')),
        ],
        footer: [h('span', { class: 'sp' }), btn('Open extension folder', { icon: 'i-folder', onclick: () => api.openExtensionFolder() }), btn('Done', { kind: 'primary', onclick: () => m.close() })],
      });
    }

    function shortcutsDialog() {
      const rowsK = [['Add URL', MOD + 'N'], ...(canTorrent ? [['Open torrent file', MOD + 'O']] : []),['Paste link(s) from clipboard', MOD + 'V'], ['Batch download from clipboard', MOD + 'B'], ['Search', MOD + 'F'], ['Options', MOD + ','],
        ['Open / show progress', 'Enter'], ['Pause or resume selection', 'Space'], ['Rename', 'F2'], ['Properties', 'Alt+Enter'], ['Delete', 'Del'], ['Select all', MOD + 'A']];
      const m = modal({ title: 'Keyboard shortcuts', width: 420, body: h('dl', { class: 'kv', style: { gridTemplateColumns: '1fr auto' } }, ...rowsK.flatMap(([a, b]) => [h('dt', { style: { color: 'var(--text)' } }, a), h('dd', null, h('span', { class: 'code' }, b))])), footer: [h('span', { class: 'sp' }), btn('Close', { kind: 'primary', onclick: () => m.close() })] });
    }

    async function aboutDialog() {
      const info = await api.info();
      const m = modal({
        title: 'About Volt Download Manager', width: 420,
        body: h('div', { style: { textAlign: 'center', display: 'flex', flexDirection: 'column', alignItems: 'center', gap: '8px', padding: '6px 0' } },
          h('img', { src: '../../assets/logo-mark.svg', alt: '', style: { width: '64px', height: '64px' } }),
          h('h3', { style: { margin: '6px 0 0', font: '600 18px var(--font-display)' } }, 'Volt Download Manager'),
          h('p', null, `Version ${info.version}`),
          h('p', { style: { color: 'var(--text-3)' } }, 'Every connection at full power. Parallel, resumable downloads with a familiar layout.')),
        footer: [btn('Check for updates…', { icon: 'i-down', onclick: () => { m.close(); updateDialog(); } }), h('span', { class: 'sp' }), btn('Close', { kind: 'primary', onclick: () => m.close() })],
      });
    }

    // ---------------------------------------------------------------- updates
    let update = { state: 'off' };
    let redrawUpdate = null; // the open "Check for updates" dialog, if any
    api.updateState().then((st) => { if (st) update = st; }, () => {});
    api.on('update', (st) => {
      const was = update.state;
      update = st;
      redrawUpdate?.();
      if (st.state === 'ready' && was !== 'ready' && !redrawUpdate) {
        toast(`Volt ${st.version} is ready to install`, { kind: 'success', timeout: 30000, action: { label: 'Restart now', run: () => api.installUpdate().catch((e) => toast(e.message, { kind: 'error' })) } });
      }
    });

    function updateDialog() {
      const line = h('div', { class: 'up-line' });
      const bar = h('div', { class: 'pbar up-bar', hidden: true }, h('i'), h('span'));
      const notes = h('div', { class: 'up-notes', hidden: true });
      const checkBtn = btn('Check again', { icon: 'i-redo', onclick: () => api.checkUpdate().catch((e) => toast(e.message, { kind: 'error' })) });
      const installBtn = btn('Restart and update', { kind: 'primary', icon: 'i-down', onclick: () => api.installUpdate().catch((e) => toast(e.message, { kind: 'error' })) });
      const draw = () => {
        const st = update;
        const busy = st.state === 'checking' || st.state === 'downloading';
        bar.hidden = st.state !== 'downloading';
        bar.firstChild.style.width = (st.percent || 0) + '%';
        notes.hidden = !(st.notes && (st.state === 'ready' || st.state === 'downloading'));
        notes.textContent = st.notes || '';
        checkBtn.hidden = st.state === 'off' || st.state === 'ready';
        checkBtn.disabled = busy;
        installBtn.hidden = st.state !== 'ready';
        line.replaceChildren(...({
          off: [h('b', null, "This copy of Volt can't update itself."), h('span', null, ' It was built without a release address. Get new versions from wherever you got this one.')],
          idle: [h('span', null, 'Checking…')],
          checking: [h('span', null, 'Checking for a new version…')],
          none: [h('b', null, "You're up to date."), h('span', null, ` Volt ${st.current} is the newest version.`)],
          downloading: [h('b', null, `Volt ${st.version || ''} is available.`), h('span', null, ` Downloading… ${st.percent || 0}%`)],
          ready: [h('b', null, `Volt ${st.version} is ready.`), h('span', null, ' Restart to install it. Downloads in progress pause and pick up again after the restart.')],
          error: [h('b', null, "Couldn't check for updates."), h('span', null, ' ' + (st.error || ''))],
        }[st.state] || [h('span', null, st.state)]));
      };
      redrawUpdate = draw;
      const m = modal({
        title: 'Volt updates', icon: 'i-down', width: 460,
        body: [h('p', { class: 'up-current' }, `You have Volt ${update.current || ''}.`), line, bar, notes],
        footer: [checkBtn, h('span', { class: 'sp' }), btn('Close', { onclick: () => m.close() }), installBtn],
        onClose: () => { redrawUpdate = null; },
      });
      draw();
      if (update.state !== 'off' && !['checking', 'downloading', 'ready'].includes(update.state)) api.checkUpdate().catch(() => {});
    }

    // ---------------------------------------------------------------- live events
    api.on('updates', (list) => { for (const i of list) items.set(i.id, i); patchRows(list); sidebarSoon(); });
    api.on('added', (i) => {
      items.set(i.id, i);
      if (!inFilter(i)) { state.filter = { group: 'all', cat: null }; renderSidebar(); }
      state.sel = new Set([i.id]); state.anchor = i.id;
      renderSidebar(); renderList();
      rows.get(i.id)?.tr.scrollIntoView({ block: 'nearest' });
    });
    api.on('removed', (ids) => { for (const id of ids) { items.delete(id); state.sel.delete(id); } renderSidebar(); renderList(); });
    api.on('queue', (q) => { queue = q; renderSidebar(); renderToolbar(); renderStatus(); });
    api.on('settings', () => { renderToolbar(); renderStatus(); });
    api.on('prompt-add', (o) => { if (o.url && canTorrent && isMagnet(o.url)) torrentDialog({ magnet: o.url }); else if (o.url) fileInfoDialog(o); else addUrlDialog(); });
    api.on('prompt-torrent', (o) => torrentDialog(o));
    api.onFileDrop?.((paths) => { const t = paths.find((p) => /\.torrent$/i.test(p)); if (t && !UI.anyModal()) torrentDialog({ path: t }); });
    api.on('prompt-batch', (urls) => batchDialog(urls));
    api.on('prompt-video', (o) => videoDialog(o));
    let sbTimer = null;
    const sidebarSoon = () => { if (!sbTimer) sbTimer = setTimeout(() => { sbTimer = null; renderSidebar(); }, 600); };

    renderHead();
    renderSidebar();
    renderList();
  }

  // ====================================================================================
  //  PROGRESS WINDOW (one per download)
  // ====================================================================================
  async function ProgressView(id) {
    const root = document.getElementById('root');
    let item = (await api.list()).find((i) => i.id === id);
    if (!item) { api.win('close'); return; }
    let tab = 'status';
    let openWhenDone = false;
    let details = store.get('pw-details', true);
    let lastStatus = null;

    const segColor = (k) => `var(--seg-${(k % 8) + 1})`;
    // size the window to its content: compact when details are hidden or the download is done
    const FULL = 560;
    const fit = () => requestAnimationFrame(() => {
      const pw = root.querySelector('.pw');
      if (!pw) return;
      if (details && item.status !== 'completed') return api.fitHeight(FULL);
      const used = [...pw.children].filter((c) => !c.hidden).reduce((a, c) => a + c.offsetHeight, 0);
      api.fitHeight(used + 2);
    });
    const isRunning = () => item.status === 'downloading' || item.status === 'connecting' || item.status === 'finishing';

    const title = h('span', { class: 'app-title' });
    const tabsEl = h('div', { class: 'pw-tabs', role: 'tablist' });
    const page = h('div', { class: 'pw-page' });
    const detailsEl = h('div', { class: 'pw-details' });
    root.append(h('div', { class: 'pw' },
      h('header', { class: 'titlebar' }, h('img', { class: 'app-icon', src: '../../assets/logo-mark.svg', alt: '' }), title, h('div', { class: 'drag' })),
      tabsEl, page, detailsEl));

    // live pieces (updated in place)
    const statusEl = h('div', { class: 'pw-status' });
    const kv = h('dl', { class: 'pw-kv' });
    const pbar = h('div', { class: 'pbar' }, h('i'), h('span'));
    const buttons = h('div', { class: 'pw-buttons' });
    const segBar = h('div', { class: 'seg-bar' });
    const cap = h('div', { class: 'cap' });
    const connBody = h('tbody');

    function renderTabs() {
      const T = [['status', 'Download status'], ['limit', 'Speed Limiter'], ['done', 'Options on completion']];
      tabsEl.replaceChildren(...T.map(([k, l]) => h('button', { role: 'tab', 'aria-selected': String(k === tab), class: k === tab ? 'on' : '', onclick: () => { tab = k; renderTabs(); renderPage(); } }, l)));
    }

    function renderPage() {
      const top = h('div', { class: 'pw-file' }, typeTile(item.category, 'lg'),
        h('div', null, h('b', { title: item.filename }, item.filename),
          h('div', { class: 'pw-url' }, h('span', { class: 'u', title: item.url }, item.url),
            h('button', { class: 'icon-btn', title: 'Copy address', onclick: () => { api.copy(item.url); toast('Address copied'); } }, icon('i-copy')))));
      let body;
      if (tab === 'status') body = [statusEl, kv];
      else if (tab === 'limit') {
        const val = h('input', { class: 'input num', type: 'number', min: 8, value: item.speedLimit || 512 });
        const on = item.speedLimit > 0;
        body = [h('div', { class: 'pw-kv', style: { gridTemplateColumns: '1fr' } },
          checkbox(on, (v) => safe(api.update)(id, { speedLimit: v ? +val.value || 512 : 0 }), 'Use speed limiter for this download'),
          h('div', { class: 'input-row' }, h('span', null, 'Maximum download speed'), val, h('span', { class: 'unit' }, 'KB/s'), btn('Apply', { kind: 'sm', onclick: () => safe(api.update)(id, { speedLimit: +val.value || 0 }) })),
          h('span', { style: { color: 'var(--text-3)' } }, 'This is applied on top of the global Speed Limiter.'))];
      } else {
        body = [h('div', { class: 'pw-kv', style: { gridTemplateColumns: '1fr' } },
          checkbox(settings.showCompleteDialog, (v) => api.setSettings({ showCompleteDialog: v }), 'Show download complete dialog'),
          checkbox(openWhenDone, (v) => (openWhenDone = v), 'Open the file when the download completes'))];
      }
      page.replaceChildren(top, ...body, pbar, buttons);
      renderLive();
    }

    function renderLive() {
      const pct = Fmt.pct(item);
      const st = item.status;
      const n = (item.connections || []).length;
      statusEl.className = 'pw-status' + (st === 'paused' || st === 'queued' ? ' paused' : st === 'error' ? ' error' : '');
      const vid = item.kind === 'video';
      const tor = item.kind === 'torrent';
      statusEl.textContent = st === 'error' ? 'Error: ' + (item.error || 'download failed')
        : (vid || tor) && (st === 'downloading' || st === 'connecting' || st === 'finishing') ? (item.note || Fmt.STATUS[st])
        : st === 'downloading' ? `Receiving data… (${n} connection${n === 1 ? '' : 's'})`
          : st === 'connecting' ? 'Connecting…' : st === 'paused' ? 'Stopped' : Fmt.STATUS[st];
      kv.replaceChildren(
        h('dt', null, 'File size'), h('dd', null, item.size > 0 ? Fmt.size(item.size) : 'Unknown'),
        h('dt', null, 'Downloaded'), h('dd', null, Fmt.size(item.downloaded) + (pct != null ? ` (${pct.toFixed(2)} %)` : '')),
        h('dt', null, 'Transfer rate'), h('dd', null, isRunning() && item.speed > 0 ? Fmt.speed(item.speed) : '—'),
        h('dt', null, 'Time left'), h('dd', null, isRunning() && item.eta > 0 ? Fmt.duration(item.eta) : '—'),
        ...(vid ? [h('dt', null, 'Quality'), h('dd', { title: item.formatLabel || '' }, item.formatLabel || '—')]
          : tor ? [h('dt', null, 'Peers'), h('dd', null, isRunning() ? `${item.peers || 0} connected · ${item.seeds || 0} seeding` : '—'),
            h('dt', null, 'Uploading'), h('dd', null, isRunning() && item.upSpeed > 0 ? Fmt.speed(item.upSpeed) : '—')]
          : [h('dt', null, 'Resume capability'), h('dd', { class: item.resumable === true ? 'ok' : item.resumable === false ? 'warn' : '' }, item.resumable === true ? 'Yes' : item.resumable === false ? 'No' : 'Checking…')]));
      pbar.className = 'pbar' + (st === 'paused' || st === 'queued' ? ' paused' : st === 'error' ? ' error' : '');
      pbar.firstChild.style.width = (pct ?? 0) + '%';
      pbar.lastChild.textContent = pct != null ? pct.toFixed(1) + '%' : '';
      const label = (pct != null ? Math.floor(pct) + '% ' : '') + item.filename;
      title.textContent = label;
      api.setTitle(label);
      renderSegBar();
      if (lastStatus !== st) renderButtons();
    }

    function renderButtons() {
      const st = item.status;
      buttons.replaceChildren(
        btn(details ? 'Hide details' : 'Show details', { icon: details ? 'i-chev-down' : 'i-chev', onclick: () => { details = !details; store.set('pw-details', details); detailsEl.hidden = !details; renderButtons(); fit(); } }),
        h('span', { class: 'sp' }),
        // an expired link fails the same way every time: offer a new one first
        st === 'error' && item.kind !== 'video' && item.kind !== 'torrent' ? btn('Refresh address…', { onclick: () => refreshDialog(item) }) : '',
        st === 'error' ? btn('Retry', { kind: 'primary', icon: 'i-redo', onclick: () => safe(api.start)([id]) })
          : isRunning() ? btn('Pause', { icon: 'i-pause', onclick: () => safe(api.pause)([id]) })
            : btn('Resume', { kind: 'primary', icon: 'i-play', onclick: () => safe(api.start)([id]) }),
        btn('Cancel', { title: 'Stop and close this window. Progress is kept.', onclick: async () => { if (isRunning()) await safe(api.pause)([id]); api.win('close'); } }),
      );
    }

    function renderSegBar() {
      const segs = item.segments || [];
      const total = item.size > 0 ? item.size : 0;
      const tor = item.kind === 'torrent';
      // a torrent fetches all its files at once, from whichever peers have the pieces
      const live = new Set(tor && item.status === 'downloading' ? segs.map((_, k) => k) : item.connections || []);
      segBar.className = 'seg-bar' + (item.status === 'paused' || item.status === 'queued' ? ' paused' : '') + (item.status === 'error' ? ' error' : '');
      const plural = (n, w) => `${n} ${w}${n === 1 ? '' : 's'}`;
      cap.replaceChildren(item.kind === 'video' ? h('span', null, 'Download progress by stream')
        : tor ? h('span', null, 'Download progress by file')
        : h('span', null, 'Start positions and download progress by connections'), h('span', null, plural(segs.length, item.kind === 'video' ? 'stream' : tor ? 'file' : 'segment')));
      if (!total || !segs.length) segBar.replaceChildren(h('div', { class: 'sg', style: { left: 0, width: '100%' } }, h('i', { style: { width: '0%' } })));
      else {
        while (segBar.children.length > segs.length) segBar.lastChild.remove();
        segs.forEach((s, k) => {
          let el = segBar.children[k];
          if (!el) { el = h('div', { class: 'sg' }, h('i')); segBar.append(el); }
          const len = s.end - s.start + 1;
          const done = Math.max(0, Math.min(len, s.pos - s.start));
          el.style.left = (s.start / total) * 100 + '%';
          el.style.width = (len / total) * 100 + '%';
          el.style.setProperty('--c', segColor(k));
          el.className = 'sg' + (done >= len ? ' done' : live.has(k) ? '' : ' idle');
          el.firstChild.style.width = (done / len) * 100 + '%';
        });
      }
      connBody.replaceChildren(...segs.map((s, k) => {
        const len = s.end >= 0 ? s.end - s.start + 1 : -1;
        const got = Math.max(0, s.pos - s.start);
        const done = len >= 0 && got >= len;
        return h('tr', null,
          h('td', null, h('span', { class: 'sw', style: { background: done ? 'var(--ok)' : segColor(k) } }), String(k + 1)),
          h('td', { class: 'num' }, Fmt.size(got)),
          h('td', { class: 'num' }, len >= 0 ? Fmt.size(len) : '?'),
          h('td', { title: s.label || '' }, [s.label, done ? 'Finished' : live.has(k) ? (item.status === 'connecting' ? 'Connecting…' : 'Receiving data…') : isRunning() ? 'Waiting' : ''].filter(Boolean).join(' · ')));
      }));
    }

    function renderDetails() {
      detailsEl.hidden = !details;
      detailsEl.replaceChildren(cap, segBar, h('div', { class: 'conns-wrap' }, h('table', { class: 'conns' },
        h('thead', null, h('tr', null, h('th', { style: { width: '48px' } }, 'N.'), h('th', { class: 'num' }, 'Downloaded'), h('th', { class: 'num' }, item.kind === 'video' || item.kind === 'torrent' ? 'Size' : 'Segment size'), h('th', null, item.kind === 'torrent' ? 'File' : 'Info'))),
        connBody)));
    }

    function renderDone() {
      tabsEl.replaceChildren();
      detailsEl.hidden = true;
      const full = item.dir + SEP + item.filename;
      page.replaceChildren(
        h('div', { class: 'pw-done' }, h('span', { class: 'ok-ic' }, icon('i-check')), h('div', { style: { minWidth: 0 } },
          h('h2', null, 'Download complete'),
          h('div', { style: { color: 'var(--text-2)' } }, item.elapsed ? `${Fmt.size(item.size)} in ${Fmt.duration(item.elapsed / 1000)}` : Fmt.size(item.size)))),
        h('dl', { class: 'pw-kv' },
          h('dt', null, 'Address'), h('dd', { title: item.url }, item.url),
          h('dt', null, 'File'), h('dd', { title: full }, full),
          h('dt', null, 'Size'), h('dd', null, `${Fmt.size(item.size)} (${item.size.toLocaleString()} bytes)`)),
        h('div', { class: 'pw-buttons' },
          checkbox(false, (v) => api.setSettings({ showCompleteDialog: !v }), 'Don’t show this dialog again'),
          h('span', { class: 'sp' }),
          btn('Open', { kind: 'primary', onclick: () => { safe(api.openFile)(id); api.win('close'); } }),
          btn('Open folder', { onclick: () => { safe(api.openFolder)(id); api.win('close'); } }),
          btn('Close', { onclick: () => api.win('close') })),
      );
      fit();
      title.textContent = 'Download complete';
      api.setTitle('Download complete — ' + item.filename);
      setTimeout(() => page.querySelector('.btn.primary')?.focus(), 50);
    }

    function render() {
      if (item.status === 'completed') { if (lastStatus !== 'completed') renderDone(); }
      else {
        if (lastStatus === null || lastStatus === 'completed') { renderTabs(); renderDetails(); renderPage(); fit(); }
        else renderLive();
      }
      lastStatus = item.status;
    }

    api.on('updates', (list) => {
      const next = list.find((i) => i.id === id);
      if (!next) return;
      const finished = next.status === 'completed' && item.status !== 'completed';
      const newAddress = next.url !== item.url; // Refresh address: the header shows the link
      item = next;
      render();
      if (newAddress && item.status !== 'completed') renderPage();
      if (finished && openWhenDone) api.openFile(id);
    });
    api.on('removed', (ids) => { if (ids.includes(id)) api.win('close'); });
    document.addEventListener('keydown', (e) => {
      if (UI.anyModal() || /INPUT/.test(document.activeElement?.tagName)) return;
      if (e.key === 'Escape') api.win('close');
      if (e.key === ' ' && item.status !== 'completed') { e.preventDefault(); isRunning() ? api.pause([id]) : api.start([id]); }
    });
    render();
  }
})();
