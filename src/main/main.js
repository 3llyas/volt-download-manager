'use strict';
const path = require('path');
const fs = require('fs');
const {
  app, BrowserWindow, ipcMain, shell, dialog, Tray, Menu, nativeImage, Notification,
  clipboard, nativeTheme, powerSaveBlocker,
} = require('electron');
const { DownloadManager } = require('./engine/manager');
const { startBridge } = require('./bridge');
const { VideoTools } = require('./video/tools');
const { probe: probeVideo } = require('./video/ytdlp');
const { CookieJar, writeCookieFile } = require('./video/cookies');
const { Updater } = require('./updater');
const crypto = require('crypto');

const isMac = process.platform === 'darwin';
const ASSETS = path.join(__dirname, '..', '..', 'assets');
const RENDERER = path.join(__dirname, '..', 'renderer', 'index.html');

let manager;
let mainWin = null;
let tray = null;
let quitting = false;
let bridge = null;
let videoTools = null;
let psbId = null;
let updater = null;
const cookieJar = new CookieJar(); // site cookies sent with a video by the extension, by token
const progressWins = new Map(); // download id -> BrowserWindow

// Dev runs can use their own data folder (and so their own single-instance lock), to test
// alongside an installed Volt: VOLT_USER_DATA=C:\some\folder npm start
if (!app.isPackaged && process.env.VOLT_USER_DATA) app.setPath('userData', process.env.VOLT_USER_DATA);

// ------------------------------------------------------------------ single instance + CLI
// Hand our own argv to the first instance: the argv Electron passes to 'second-instance' has
// Chromium's switches mixed in, so "the argument after --add" may not be the URL there.
if (!app.requestSingleInstanceLock({ argv: process.argv })) app.quit();
app.on('second-instance', (_e, argv, _cwd, extra) => {
  showMain();
  const url = urlFromArgv(Array.isArray(extra?.argv) ? extra.argv : argv);
  if (url) promptAdd({ url });
});

const isWebUrl = (a) => typeof a === 'string' && /^https?:\/\/\S+$/i.test(a);
function urlFromArgv(argv) {
  const eq = argv.find((a) => a.startsWith('--add='));
  if (eq && isWebUrl(eq.slice(6))) return eq.slice(6);
  const i = argv.indexOf('--add');
  if (i >= 0 && isWebUrl(argv[i + 1])) return argv[i + 1];
  return argv.find(isWebUrl) || null;
}

// ------------------------------------------------------------------ theme helpers
function isDark() {
  const t = manager?.settings.theme || 'system';
  return t === 'dark' || (t === 'system' && nativeTheme.shouldUseDarkColors);
}
function overlayFor(dark) {
  return { color: dark ? '#202020' : '#f0f0f0', symbolColor: dark ? '#ececec' : '#1b1b1b', height: 32 };
}
function chrome() {
  const dark = isDark();
  return {
    backgroundColor: dark ? '#202020' : '#f0f0f0',
    titleBarStyle: 'hidden',
    ...(isMac ? { trafficLightPosition: { x: 12, y: 10 } } : { titleBarOverlay: overlayFor(dark) }),
  };
}
function applyChromeTheme() {
  const dark = isDark();
  for (const w of BrowserWindow.getAllWindows()) {
    if (!isMac) try { w.setTitleBarOverlay(overlayFor(dark)); } catch { /* frameless window */ }
    w.setBackgroundColor(dark ? '#202020' : '#f0f0f0');
  }
  broadcast('theme', { dark });
}

// ------------------------------------------------------------------ windows
function createMain() {
  mainWin = new BrowserWindow({
    width: 1180, height: 720, minWidth: 820, minHeight: 480,
    title: 'Volt Download Manager', icon: path.join(ASSETS, 'icon.png'), show: false,
    ...chrome(),
    webPreferences: { preload: path.join(__dirname, 'preload.js'), contextIsolation: true, sandbox: true },
  });
  mainWin.loadFile(RENDERER, { query: { view: 'main', platform: process.platform } });
  mainWin.once('ready-to-show', () => mainWin.show());
  mainWin.on('close', (e) => {
    if (!quitting && manager.settings.minimizeToTray && tray) { e.preventDefault(); mainWin.hide(); }
  });
  mainWin.on('closed', () => { mainWin = null; });
  mainWin.webContents.setWindowOpenHandler(({ url }) => { if (/^https?:/.test(url)) shell.openExternal(url); return { action: 'deny' }; });
}

function showMain() {
  if (!mainWin) createMain();
  if (mainWin.isMinimized()) mainWin.restore();
  mainWin.show();
  mainWin.focus();
}

function showProgress(id, { force = false } = {}) {
  if (!force && !manager.settings.showProgressDialog) return;
  const existing = progressWins.get(id);
  if (existing && !existing.isDestroyed()) { existing.show(); existing.focus(); return; }
  const w = new BrowserWindow({
    width: 600, height: 560, minWidth: 500, minHeight: 180, resizable: true, maximizable: false, fullscreenable: false,
    title: 'Volt Download Manager', icon: path.join(ASSETS, 'icon.png'), show: false,
    ...chrome(),
    webPreferences: { preload: path.join(__dirname, 'preload.js'), contextIsolation: true, sandbox: true },
  });
  w.loadFile(RENDERER, { query: { view: 'progress', id, platform: process.platform } });
  w.once('ready-to-show', () => w.show());
  w.on('closed', () => progressWins.delete(id));
  progressWins.set(id, w);
}

function broadcast(channel, payload) {
  for (const w of BrowserWindow.getAllWindows()) if (!w.isDestroyed()) w.webContents.send(channel, payload);
}

const safeHost = (url) => { try { return new URL(url).hostname.replace(/^www\./, ''); } catch { return ''; } };

function promptVideo({ cookies, ...opts }) {
  showMain();
  // the renderer only gets a token for the cookies, never the cookies themselves
  if (cookies?.length) opts.cookieToken = cookieJar.put(cookies, safeHost(opts.url));
  const send = () => mainWin.webContents.send('prompt-video', opts);
  if (mainWin.webContents.isLoading()) mainWin.webContents.once('did-finish-load', send); else send();
}

function promptAdd(opts) {
  showMain();
  const send = () => mainWin.webContents.send('prompt-add', opts);
  if (mainWin.webContents.isLoading()) mainWin.webContents.once('did-finish-load', send); else send();
}

// ------------------------------------------------------------------ tray
function createTray() {
  const img = nativeImage.createFromPath(path.join(ASSETS, isMac ? 'trayTemplate.png' : 'tray.png'));
  tray = new Tray(img.isEmpty() ? nativeImage.createFromPath(path.join(ASSETS, 'icon.png')).resize({ width: 16 }) : img);
  tray.setToolTip('Volt Download Manager');
  const menu = () => Menu.buildFromTemplate([
    { label: 'Open Volt Download Manager', click: showMain },
    { label: 'Add URL…', click: () => promptAdd({}) },
    { type: 'separator' },
    { label: 'Start queue', click: () => manager.startQueue() },
    { label: 'Stop all downloads', click: () => manager.pauseAll() },
    { label: 'Speed limiter', type: 'checkbox', checked: manager.settings.speedLimitEnabled, click: (i) => manager.setSettings({ speedLimitEnabled: i.checked }) },
    { type: 'separator' },
    { label: 'Exit', click: () => { quitting = true; app.quit(); } },
  ]);
  tray.setContextMenu(menu());
  manager.on('settings', () => tray && tray.setContextMenu(menu()));
  tray.on('click', showMain);
}

// ------------------------------------------------------------------ status: tray tooltip, taskbar progress, sleep blocking
function refreshStatus() {
  const items = [...manager.downloads.values()];
  const active = items.filter((d) => d.active);
  const speed = active.reduce((a, d) => a + d.speed, 0);
  const sized = active.filter((d) => d.size > 0);
  const total = sized.reduce((a, d) => a + d.size, 0);
  const done = sized.reduce((a, d) => a + d.downloaded, 0);
  if (mainWin && !mainWin.isDestroyed()) mainWin.setProgressBar(active.length ? (total ? done / total : 2) : -1);
  if (tray) tray.setToolTip(active.length ? `Volt — ${active.length} downloading · ${fmtSpeed(speed)}` : 'Volt Download Manager');
  if (active.length && psbId === null) psbId = powerSaveBlocker.start('prevent-app-suspension');
  if (!active.length && psbId !== null) { powerSaveBlocker.stop(psbId); psbId = null; }
}
function fmtSpeed(b) {
  if (b > 1048576) return (b / 1048576).toFixed(1) + ' MB/s';
  return Math.round(b / 1024) + ' KB/s';
}

// ------------------------------------------------------------------ clipboard monitor
let lastClip = '';
function clipboardTick() {
  if (!manager.settings.clipboardMonitor) return;
  const text = clipboard.readText().trim();
  if (text === lastClip) return;
  lastClip = text;
  if (!/^https?:\/\/\S+$/i.test(text)) return;
  const exts = manager.settings.captureExtensions.split(/\s+/).filter(Boolean);
  let ext = '';
  try { ext = path.extname(new URL(text).pathname).slice(1).toLowerCase(); } catch { return; }
  if (exts.includes(ext)) promptAdd({ url: text, source: 'clipboard' });
}

// ------------------------------------------------------------------ IPC
function handle(name, fn) {
  ipcMain.handle(name, async (_e, ...args) => {
    try { return { ok: true, value: await fn(...args) }; } catch (err) { return { ok: false, error: err?.message || String(err) }; }
  });
}

/** A video's thumbnail as a data: URL (the renderer only loads local images), or '' if it can't be had quickly. */
async function thumbnailData(url) {
  if (!/^https:\/\//i.test(url || '')) return '';
  try {
    const r = await fetch(url, { signal: AbortSignal.timeout(6000) });
    const type = (r.headers.get('content-type') || '').split(';')[0];
    if (!r.ok || !/^image\/(jpeg|png|webp|gif|avif)$/.test(type)) return '';
    const buf = Buffer.from(await r.arrayBuffer());
    return buf.length > 3 * 1024 * 1024 ? '' : `data:${type};base64,${buf.toString('base64')}`;
  } catch { return ''; }
}

/** Free/total space of the drive a folder is on (the folder need not exist yet). */
async function diskInfo(dir) {
  let p = path.resolve(String(dir || app.getPath('downloads')));
  for (;;) {
    try {
      const st = await fs.promises.statfs(p);
      return { free: st.bavail * st.bsize, total: st.blocks * st.bsize, root: path.parse(p).root };
    } catch {
      const up = path.dirname(p);
      if (up === p) return null;
      p = up;
    }
  }
}

function registerIpc() {
  handle('list', () => manager.list());
  handle('settings', () => manager.settings);
  handle('set-settings', (patch) => {
    const s = manager.setSettings(patch);
    if (patch.theme !== undefined) applyChromeTheme();
    if (patch.browserPort !== undefined) restartBridge();
    if (patch.autoUpdate !== undefined) updater?.setAuto(!!patch.autoUpdate);
    return s;
  });
  handle('update-state', () => updater?.state || { state: 'off' });
  handle('update-check', () => updater?.check());
  handle('update-install', () => updater?.install());
  handle('inspect', (opts) => manager.inspect(opts));
  handle('add', (opts) => {
    const s = manager.add(opts);
    if (opts.start !== false && !opts.queue && !opts.quiet) showProgress(s.id);
    return s;
  });
  handle('start', (ids) => { manager.start(ids); if (ids.length === 1) showProgress(ids[0]); });
  handle('pause', (ids) => manager.pause(ids));
  handle('pause-all', () => manager.pauseAll());
  handle('remove', (ids, opts) => manager.remove(ids, opts));
  handle('remove-completed', () => manager.removeCompleted());
  handle('update', (id, patch) => manager.update(id, patch));
  handle('rename', (id, name) => manager.rename(id, name));
  handle('refresh-address', (id, url) => manager.refreshAddress(id, url));
  handle('redownload', (id) => manager.redownload(id));
  handle('set-queued', (ids, q) => manager.setQueued(ids, q));
  handle('start-queue', () => manager.startQueue());
  handle('stop-queue', () => manager.stopQueue());
  handle('queue-state', () => manager.queueState());
  handle('open-file', async (id) => {
    const d = manager.get(id);
    if (!d) return;
    const err = await shell.openPath(d.status === 'completed' ? d.finalPath : d.dir);
    if (err) throw new Error(err);
  });
  handle('open-folder', (id) => {
    const d = manager.get(id);
    if (!d) return;
    if (d.status === 'completed' && fs.existsSync(d.finalPath)) shell.showItemInFolder(d.finalPath);
    else shell.openPath(d.dir);
  });
  handle('choose-folder', async (def) => {
    const r = await dialog.showOpenDialog(BrowserWindow.getFocusedWindow() || mainWin, { defaultPath: def, properties: ['openDirectory', 'createDirectory'] });
    return r.canceled ? null : r.filePaths[0];
  });
  handle('disk-info', (dir) => diskInfo(dir));
  // video pages (yt-dlp + ffmpeg)
  handle('video-tools', (fresh) => videoTools.status({ fresh: !!fresh }));
  handle('video-install', (which) => videoTools.install(which));
  handle('video-info', async (url, cookieToken) => {
    if (!/^https?:\/\//i.test(String(url || ''))) throw new Error('Enter an address that starts with http:// or https://');
    const st = await videoTools.status();
    if (!st.ytdlp.installed) throw new Error('yt-dlp is not installed yet.');
    const hasFfmpeg = st.ffmpeg.installed;
    let info;
    try {
      // first as a visitor: signed-in requests can get fewer formats from some sites
      info = await probeVideo(videoTools, String(url), { hasFfmpeg });
    } catch (err) {
      const jar = err.needsSignIn && cookieJar.get(cookieToken);
      if (!jar) {
        if (err.needsSignIn) err.message += ' If you can watch it in your browser, send it from there with the Download video button so Volt can use your sign-in.';
        throw err;
      }
      const file = path.join(manager.cookieDir, `probe-${crypto.randomBytes(6).toString('hex')}.txt`);
      try {
        await fs.promises.mkdir(manager.cookieDir, { recursive: true });
        await writeCookieFile(file, jar.cookies);
        info = await probeVideo(videoTools, String(url), { hasFfmpeg, cookieFile: file });
      } catch (again) {
        if (again.needsSignIn || /\b(401|403)\b|unauthori[sz]ed|forbidden/i.test(again.message)) {
          again.message = `The site didn't accept your browser's sign-in${jar.host ? ' to ' + jar.host : ''}. Check that you're signed in and can play the video in your browser, then send it again.`;
        }
        throw again;
      } finally {
        fs.promises.rm(file, { force: true }).catch(() => {});
      }
      info.signedIn = jar.host || true;
    }
    info.thumbnail = await thumbnailData(info.thumbnail);
    return info;
  });
  // a video found only through the browser's sign-in keeps those cookies for its download
  const signIn = (opts) => (opts.signedIn && cookieJar.get(opts.cookieToken)?.cookies) || null;
  handle('video-add', (opts) => {
    const s = manager.addVideo({ ...opts, cookies: signIn(opts) });
    if (opts.start !== false && !opts.queue) showProgress(s.id);
    return s;
  });
  handle('video-add-playlist', (opts) => manager.addVideoPlaylist({ ...opts, cookies: signIn(opts) }));
  handle('show-progress', (id) => showProgress(id, { force: true }));
  handle('show-main', () => showMain());
  handle('clipboard', () => clipboard.readText());
  handle('copy', (text) => clipboard.writeText(String(text)));
  handle('open-external', (url) => { if (/^https?:\/\//.test(url)) shell.openExternal(url); });
  handle('open-extension-folder', () => shell.openPath(app.isPackaged
    ? path.join(process.resourcesPath, 'app.asar.unpacked', 'extension')
    : path.join(__dirname, '..', '..', 'extension')));
  handle('info', () => ({ version: app.getVersion(), platform: process.platform, dark: isDark(), bridgePort: bridge?.port || null }));

  ipcMain.on('win', (e, action) => {
    const w = BrowserWindow.fromWebContents(e.sender);
    if (!w) return;
    if (action === 'close') w.close();
    if (action === 'minimize') w.minimize();
    if (action === 'quit') { quitting = true; app.quit(); }
  });
  ipcMain.on('set-title', (e, title) => BrowserWindow.fromWebContents(e.sender)?.setTitle(String(title)));
  ipcMain.on('fit-height', (e, height) => {
    const w = BrowserWindow.fromWebContents(e.sender);
    if (!w || w === mainWin || !Number.isFinite(height)) return;
    const [width] = w.getContentSize();
    w.setContentSize(width, Math.max(180, Math.min(900, Math.round(height))));
  });
}

// ------------------------------------------------------------------ browser bridge
async function restartBridge() {
  if (bridge) await bridge.close();
  bridge = await startBridge({
    port: manager.settings.browserPort,
    onAdd: (opts) => {
      if (manager.settings.showFileInfoDialog) promptAdd({ ...opts, source: 'browser' });
      else { const s = manager.add({ ...opts, start: true }); showProgress(s.id); }
    },
    onVideo: (opts) => promptVideo(opts),
    onBatch: (urls) => { showMain(); const send = () => mainWin.webContents.send('prompt-batch', urls); if (mainWin.webContents.isLoading()) mainWin.webContents.once('did-finish-load', send); else send(); },
    onPing: () => ({ app: 'volt', version: app.getVersion(), extensions: manager.settings.captureExtensions }),
  }).catch((err) => { console.error('Browser bridge failed:', err.message); return null; });
}

// ------------------------------------------------------------------ rename from Strata
// Volt was called Strata up to 0.2.0, and kept its data in %APPDATA%\Strata. On the first start
// after the rename, copy the download list, settings and video helpers across so nothing is lost.
// The old folder is left alone; uninstalling Strata removes it.
function migrateFromStrata() {
  const to = app.getPath('userData');
  const from = path.join(app.getPath('appData'), 'Strata');
  try {
    if (fs.existsSync(path.join(to, 'volt-store.json')) || !fs.existsSync(path.join(from, 'strata-store.json'))) return;
    fs.mkdirSync(to, { recursive: true });
    fs.copyFileSync(path.join(from, 'strata-store.json'), path.join(to, 'volt-store.json'));
    for (const dir of ['tools', 'cookies']) {
      if (fs.existsSync(path.join(from, dir))) fs.cpSync(path.join(from, dir), path.join(to, dir), { recursive: true });
    }
  } catch (err) {
    console.error('Could not copy data from Strata:', err.message);
  }
}

// ------------------------------------------------------------------ app lifecycle
app.whenReady().then(async () => {
  // The installer's shortcuts carry this ID; Windows ties toasts and the taskbar icon to it.
  // A dev run (electron.exe) uses its own ID so Windows doesn't cache "Electron" and the
  // Electron icon for the installed app.
  app.setAppUserModelId(app.isPackaged ? 'app.volt.downloadmanager' : 'app.volt.downloadmanager.dev');
  if (app.isPackaged) migrateFromStrata();
  manager = new DownloadManager(path.join(app.getPath('userData'), 'volt-store.json'));
  videoTools = new VideoTools(path.join(app.getPath('userData'), 'tools'));
  videoTools.on('progress', (p) => broadcast('video-tools', p));
  manager.videoTools = videoTools;
  manager.cookieDir = path.join(app.getPath('userData'), 'cookies');
  await manager.load();

  manager.on('updates', (items) => { broadcast('updates', items); refreshStatus(); });
  manager.on('added', (s) => broadcast('added', s));
  manager.on('removed', (ids) => {
    broadcast('removed', ids);
    for (const id of ids) progressWins.get(id)?.close();
  });
  manager.on('settings', (s) => broadcast('settings', s));
  manager.on('queue', (q) => broadcast('queue', q));
  manager.on('completed', (s) => {
    const w = progressWins.get(s.id);
    if (w && !w.isDestroyed()) { if (manager.settings.showCompleteDialog) w.show(); else w.close(); }
    if (Notification.isSupported()) {
      const n = new Notification({ title: 'Download complete', body: s.filename, icon: path.join(ASSETS, 'icon.png') });
      n.on('click', () => shell.showItemInFolder(path.join(s.dir, s.filename)));
      n.show();
    }
  });
  manager.on('failed', (s, msg) => {
    if (Notification.isSupported() && !progressWins.has(s.id)) new Notification({ title: 'Download failed', body: `${s.filename}: ${msg}` }).show();
  });
  manager.on('queue-finished', (whenDone) => {
    if (whenDone === 'exit') { quitting = true; app.quit(); }
    if (whenDone === 'shutdown') {
      const { exec } = require('child_process');
      const cmd = process.platform === 'win32' ? 'shutdown /s /t 60' : isMac ? 'osascript -e \'tell app "System Events" to shut down\'' : 'systemctl poweroff';
      exec(cmd);
    }
  });
  nativeTheme.on('updated', applyChromeTheme);

  registerIpc();
  createMain();
  createTray();
  updater = new Updater();
  updater.on('state', (st) => broadcast('update', st));
  updater.on('installing', () => { quitting = true; });
  updater.init({ auto: manager.settings.autoUpdate !== false });
  restartBridge();
  setInterval(clipboardTick, 1500);

  const url = urlFromArgv(process.argv);
  if (url) promptAdd({ url });
});

app.on('activate', showMain);
app.on('window-all-closed', () => { if (!tray || quitting) app.quit(); });
app.on('before-quit', (e) => {
  quitting = true;
  if (manager && !manager._shutdown) {
    e.preventDefault();
    manager._shutdown = true;
    Promise.resolve(bridge?.close()).then(() => manager.shutdown()).finally(() => app.quit());
  }
});
