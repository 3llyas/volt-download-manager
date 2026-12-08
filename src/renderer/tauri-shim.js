'use strict';
/*
 * Volt on Tauri: gives the renderer the same window.volt API the Electron preload does, over
 * Tauri's invoke() and listen(), and draws the window's caption buttons (Tauri has no native
 * title bar overlay on Windows). Under Electron this file does nothing.
 */
(() => {
  const T = window.__TAURI__;
  if (!T || window.volt) return;
  const { invoke } = T.core;
  const { listen } = T.event;
  const current = T.window.getCurrentWindow();

  const call = (cmd, args) => invoke(cmd, args).catch((e) => { throw new Error(typeof e === 'string' ? e : e?.message || String(e)); });
  const EVENTS = ['updates', 'added', 'removed', 'settings', 'queue', 'video-tools', 'theme', 'update'];
  const view = new URLSearchParams(location.search).get('view');

  // Dialogs Volt opens in the main window (a link from the browser, the clipboard or
  // `Volt.exe <url>`). The renderer subscribes some time after start-up, so the shim listens at
  // once, holds what arrives until then, and tells Volt when it listens; Volt holds what comes
  // before that.
  const PROMPTS = ['prompt-add', 'prompt-batch', 'prompt-video', 'prompt-torrent'];
  const promptHandlers = {};
  const promptWaiting = {};
  if (view === 'main') {
    Promise.all(PROMPTS.map((ev) => listen(ev, (e) => {
      const handlers = promptHandlers[ev] || [];
      if (handlers.length) for (const cb of handlers) cb(e.payload);
      else (promptWaiting[ev] ||= []).push(e.payload);
    }))).then(() => call('main_ready')).catch(() => {});
  }
  const onPrompt = (ev, cb) => {
    if (view !== 'main') return () => {};
    (promptHandlers[ev] ||= []).push(cb);
    const waiting = promptWaiting[ev] || [];
    promptWaiting[ev] = [];
    for (const payload of waiting) setTimeout(() => cb(payload));
    return () => { promptHandlers[ev] = promptHandlers[ev].filter((x) => x !== cb); };
  };

  window.volt = {
    list: () => call('list'),
    settings: () => call('settings'),
    setSettings: (patch) => call('set_settings', { patch }),
    inspect: (opts) => call('inspect', { opts }),
    add: (opts) => call('add', { opts }),
    start: (ids) => call('start', { ids }),
    pause: (ids) => call('pause', { ids }),
    pauseAll: () => call('pause_all'),
    remove: (ids, opts) => call('remove', { ids, opts: opts || null }),
    removeCompleted: () => call('remove_completed'),
    update: (id, patch) => call('update', { id, patch }),
    rename: (id, name) => call('rename', { id, name }),
    refreshAddress: (id, url) => call('refresh_address', { id, url }),
    redownload: (id) => call('redownload', { id }),
    setQueued: (ids, queued) => call('set_queued', { ids, queued: !!queued }),
    startQueue: () => call('start_queue'),
    stopQueue: () => call('stop_queue'),
    queueState: () => call('queue_state'),
    openFile: (id) => call('open_file', { id }),
    openFolder: (id) => call('open_folder', { id }),
    chooseFolder: (def) => call('choose_folder', { def: def || null }),
    diskInfo: (dir) => call('disk_info', { dir: dir || null }),
    videoTools: (fresh) => call('video_tools', { fresh: !!fresh }),
    videoInstall: (which) => call('video_install', { which: which || null }),
    videoInfo: (url, cookieToken) => call('video_info', { url: String(url || ''), cookieToken: cookieToken || null }),
    addVideo: (opts) => call('video_add', { opts }),
    addVideoPlaylist: (opts) => call('video_add_playlist', { opts }),
    torrentInfo: (opts) => call('torrent_info', { opts }),
    addTorrent: (opts) => call('torrent_add', { opts }),
    chooseTorrentFile: () => call('choose_torrent_file'),
    // files dropped on the window from Explorer (Tauri handles file drops, not the page)
    onFileDrop: (cb) => { current.onDragDropEvent((e) => { if (e.payload?.type === 'drop') cb(e.payload.paths || []); }).catch(() => {}); },
    showProgress: (id) => call('show_progress', { id }),
    showMain: () => call('show_main'),
    clipboard: () => call('clipboard'),
    copy: (text) => call('copy', { text: String(text) }),
    openExternal: (url) => call('open_external', { url }),
    openExtensionFolder: () => call('open_extension_folder'),
    info: () => call('info'),
    updateState: () => call('update_state'),
    checkUpdate: () => call('update_check'),
    installUpdate: () => call('update_install'),
    win: (action) => { call('win', { action }).catch(() => {}); },
    setTitle: (title) => { call('set_title', { title: String(title) }).catch(() => {}); },
    fitHeight: (px) => { call('fit_height', { px }).catch(() => {}); },
    on: (event, cb) => {
      if (PROMPTS.includes(event)) return onPrompt(event, cb);
      if (!EVENTS.includes(event)) return () => {};
      let off = null;
      let gone = false;
      listen(event, (e) => cb(e.payload)).then((un) => { if (gone) un(); else off = un; });
      return () => { gone = true; if (off) off(); };
    },
  };

  // ------------------------------------------------------------------ caption buttons
  // Windows 11's own glyphs (Segoe Fluent Icons; Segoe MDL2 Assets on Windows 10).
  const GLYPH = { minimize: '', maximize: '', restore: '', close: '' };
  const progress = view === 'progress';

  function captions() {
    const box = document.createElement('div');
    box.className = 'captions';
    const make = (kind, label, onclick) => {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = 'caption-' + kind;
      b.title = label;
      b.setAttribute('aria-label', label);
      b.textContent = GLYPH[kind];
      b.addEventListener('click', onclick);
      box.append(b);
      return b;
    };
    make('minimize', 'Minimize', () => current.minimize());
    if (!progress) {
      const max = make('maximize', 'Maximize', () => current.toggleMaximize());
      const sync = async () => {
        const on = await current.isMaximized().catch(() => false);
        max.textContent = on ? GLYPH.restore : GLYPH.maximize;
        max.title = on ? 'Restore Down' : 'Maximize';
        document.body.classList.toggle('is-maximized', on);
      };
      current.onResized(sync);
      sync();
    }
    make('close', 'Close', () => current.close());
    return box;
  }

  // The renderer builds its title bar after start-up: mark the parts that drag the window,
  // and add the caption buttons once.
  function decorate() {
    for (const bar of document.querySelectorAll('.titlebar')) {
      if (bar.dataset.tauri) continue;
      bar.dataset.tauri = '1';
      for (const el of [bar, ...bar.querySelectorAll('.drag, .app-title, .app-icon')]) el.setAttribute('data-tauri-drag-region', '');
    }
    if (document.querySelector('.titlebar') && !document.querySelector('.captions')) document.body.append(captions());
  }
  document.documentElement.classList.add('tauri');
  new MutationObserver(decorate).observe(document.documentElement, { childList: true, subtree: true });
  document.addEventListener('DOMContentLoaded', decorate);
})();
