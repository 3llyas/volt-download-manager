'use strict';
const fs = require('fs');
const fsp = fs.promises;
const path = require('path');
const os = require('os');
const { EventEmitter } = require('events');
const { Download } = require('./download');
const { VideoDownload } = require('../video/ytdlp');
const { toNetscape } = require('../video/cookies');
const { RateLimiter } = require('./limiter');
const { CATEGORIES, categoryFor, sanitizeFilename, filenameFromUrl, uid } = require('./util');

const DEFAULT_SETTINGS = {
  downloadRoot: path.join(os.homedir(), 'Downloads'),
  useCategoryFolders: true,
  categoryDirs: {}, // category id -> folder the user chose to remember for it
  maxConnections: 8,
  maxConcurrent: 3,
  timeout: 30,
  speedLimitEnabled: false,
  speedLimit: 2048, // KB/s
  showFileInfoDialog: true,
  showProgressDialog: true,
  showCompleteDialog: true,
  confirmDelete: true,
  minimizeToTray: true,
  autoUpdate: true, // download new versions of Strata in the background
  clipboardMonitor: false,
  theme: 'system', // system | light | dark
  density: 'compact', // compact (24px rows) | comfortable (30px)
  captureExtensions: 'zip rar 7z gz tar iso exe msi dmg apk pdf mp3 mp4 mkv avi mov webm flac wav',
  browserPort: 6830,
  scheduler: { enabled: false, start: '02:00', stop: '07:00', useStop: false, days: [0, 1, 2, 3, 4, 5, 6], whenDone: 'nothing' },
};

class DownloadManager extends EventEmitter {
  constructor(storeFile) {
    super();
    this.storeFile = storeFile;
    this.downloads = new Map();
    this.settings = structuredClone(DEFAULT_SETTINGS);
    this.queueRunning = false;
    this.limiter = new RateLimiter(0);
    this.saveTimer = null;
    this.dirty = new Set();
    this.flushTimer = null;
    this.videoTools = null; // set by the app: yt-dlp / ffmpeg locations
    this.cookieDir = path.join(path.dirname(storeFile), 'cookies'); // sign-in cookies of videos that need them
  }

  async load() {
    try {
      const raw = JSON.parse(await fsp.readFile(this.storeFile, 'utf8'));
      this.settings = deepMerge(structuredClone(DEFAULT_SETTINGS), raw.settings || {});
      for (const d of raw.downloads || []) this.attach(d.kind === 'video' ? new VideoDownload(d, this) : new Download(d, this));
    } catch (err) {
      if (err.code !== 'ENOENT') console.error('Could not read store:', err.message);
    }
    this.applyLimiter();
    this.schedTimer = setInterval(() => this.schedulerTick(), 20000);
  }

  // ---------------------------------------------------------------- persistence
  save() {
    clearTimeout(this.saveTimer);
    this.saveTimer = setTimeout(() => this.saveNow(), 800);
  }

  async saveNow() {
    clearTimeout(this.saveTimer);
    const data = JSON.stringify({ version: 1, settings: this.settings, downloads: [...this.downloads.values()].map((d) => d.toJSON()) }, null, 1);
    await fsp.mkdir(path.dirname(this.storeFile), { recursive: true });
    const tmp = this.storeFile + '.tmp';
    await fsp.writeFile(tmp, data);
    await fsp.rename(tmp, this.storeFile);
  }

  // ---------------------------------------------------------------- downloads
  attach(d) {
    this.downloads.set(d.id, d);
    d.on('changed', (persist) => {
      this.dirty.add(d.id);
      if (persist) this.save();
      this.scheduleFlush();
    });
    d.on('completed', () => {
      this.emit('completed', d.snapshot());
      if (d.playlist) this.writePlaylistFile(d.playlist.key).catch((err) => console.error('Playlist file:', err.message));
      this.pump();
      this.checkQueueDone();
    });
    d.on('failed', (msg) => { this.emit('failed', d.snapshot(), msg); this.pump(); });
    d.on('stopped', () => this.pump());
    return d;
  }

  // Batch UI updates: at most ~4 per second.
  scheduleFlush() {
    if (this.flushTimer) return;
    this.flushTimer = setTimeout(() => {
      this.flushTimer = null;
      const items = [...this.dirty].map((id) => this.downloads.get(id)).filter(Boolean).map((d) => d.snapshot());
      this.dirty.clear();
      if (items.length) this.emit('updates', items);
    }, 250);
  }

  list() { return [...this.downloads.values()].map((d) => d.snapshot()); }
  get(id) { return this.downloads.get(id); }

  folderFor(category) {
    const own = this.settings.categoryDirs?.[category];
    if (own) return own;
    const root = this.settings.downloadRoot;
    if (!this.settings.useCategoryFolders || category === 'general') return root;
    const c = CATEGORIES.find((c) => c.id === category);
    return c ? path.join(root, c.name) : root;
  }

  /** Probe a URL before showing the "Download File Info" dialog. */
  async inspect({ url, referrer, cookies, filename }) {
    const tmp = new Download({ id: 'probe', url, referrer, cookies, filename: 'probe', dir: os.tmpdir() }, this);
    const info = await tmp.probe();
    const name = sanitizeFilename(filename || info.filename || filenameFromUrl(url) || 'download');
    const category = categoryFor(name);
    return { url, finalUrl: tmp.finalUrl, filename: name, size: tmp.size, resumable: tmp.resumable, type: info.type, category, dir: this.folderFor(category) };
  }

  add({ url, referrer = '', cookies = '', userAgent = '', filename, dir, category, description = '', start = true, queue = false, size, resumable }) {
    url = String(url || '').trim();
    try { const u = new URL(url); if (!/^https?:$/.test(u.protocol)) throw 0; } catch { throw new Error('Enter a valid http(s) address.'); }
    let name = sanitizeFilename(filename || filenameFromUrl(url) || 'download');
    category = category || categoryFor(name);
    dir = dir || this.folderFor(category);
    name = this.uniqueName(dir, name);
    const d = this.attach(new Download({
      id: uid(), url, referrer, cookies, userAgent, filename: name, dir, category, description,
      status: queue ? 'queued' : 'paused', queued: queue, size: size ?? -1, resumable: resumable ?? null,
    }, this));
    this.emit('added', d.snapshot());
    this.save();
    if (start && !queue) d.start();
    if (queue && this.queueRunning) this.pump();
    return d.snapshot();
  }

  /** A video page, downloaded through yt-dlp in the chosen quality (a choice from video-info). */
  addVideo({ url, title, filename, dir, choice, description = '', start = true, queue = false, playlist = null, size, subs = null, cookies = null }) {
    url = String(url || '').trim();
    try { const u = new URL(url); if (!/^https?:$/.test(u.protocol)) throw 0; } catch { throw new Error('Enter a valid http(s) address.'); }
    if (!choice?.format) throw new Error('Pick a quality first.');
    const ext = choice.ext || 'mp4';
    const category = choice.kind === 'audio' ? 'music' : 'video';
    const base = sanitizeFilename(String(filename || title || 'video').replace(new RegExp(`\\.${ext}$`, 'i'), ''));
    dir = dir || this.folderFor(category);
    const name = this.uniqueName(dir, `${base}.${ext}`);
    const id = uid();
    let cookieFile = '';
    if (cookies?.length) {
      fs.mkdirSync(this.cookieDir, { recursive: true });
      cookieFile = path.join(this.cookieDir, `${id}.txt`);
      fs.writeFileSync(cookieFile, toNetscape(cookies), { mode: 0o600 });
    }
    subs = subs?.langs?.length && choice.kind !== 'audio' ? { langs: subs.langs.map(String).slice(0, 10), auto: subs.auto === true ? true : subs.auto ? 'fallback' : false, embed: subs.embed !== false } : null;
    const d = this.attach(new VideoDownload({
      id, url, title: title || base, filename: name, dir, category, description, subs, cookieFile,
      status: queue ? 'queued' : 'paused', queued: queue, size: size > 0 ? size : choice.size > 0 ? choice.size : -1,
      format: choice.format, formatLabel: [choice.label, choice.detail].filter(Boolean).join(' · '), mp3: !!choice.mp3, ext,
      streams: (choice.streams || []).map((st) => ({ id: st.id, label: st.label, size: st.size || 0, done: 0 })),
      streamCount: choice.streamCount || (choice.streams || []).length || 1,
      playlist,
    }, this));
    this.emit('added', d.snapshot());
    this.save();
    if (start && !queue) d.start();
    if (queue && this.queueRunning) this.pump();
    return d.snapshot();
  }

  /**
   * The chosen videos of a playlist, each a queued video download in one folder, numbered in
   * playlist order. Each file is tagged with the playlist as its album; a .m3u8 playlist file and
   * folder.jpg (the playlist's picture) are written so players show the folder as one list.
   */
  async addVideoPlaylist({ playlist, entries, dir, choice, number = true, m3u = true, start = true, subs = null, cookies = null }) {
    if (!choice?.format) throw new Error('Pick a quality first.');
    entries = (entries || []).filter((e) => /^https?:\/\//.test(e?.url || ''));
    if (!entries.length) throw new Error('Pick at least one video.');
    const title = String(playlist?.title || 'Playlist');
    const category = choice.kind === 'audio' ? 'music' : 'video';
    dir = dir || path.join(this.folderFor(category), sanitizeFilename(title));
    await fsp.mkdir(dir, { recursive: true });
    const count = Math.max(playlist?.count || 0, ...entries.map((e) => e.index || 0));
    const width = Math.max(2, String(count).length);
    const key = `${playlist?.id || title}|${dir}`.toLowerCase();
    const info = { key, title, uploader: String(playlist?.uploader || ''), count, m3u: !!m3u };
    const added = entries.map((e) => {
      const base = number ? `${String(e.index).padStart(width, '0')} - ${e.title}` : e.title;
      return this.addVideo({
        url: e.url, title: e.title, filename: sanitizeFilename(base), dir, choice, start: false, queue: true, subs, cookies,
        size: e.duration > 0 && choice.kbps ? Math.round(e.duration * choice.kbps * 125) : -1,
        playlist: { ...info, index: e.index, duration: e.duration || 0 },
      });
    });
    if (playlist?.thumbnail) this.saveCover(dir, playlist.thumbnail).catch(() => {});
    if (start) this.startQueue();
    else this.emit('queue', this.queueState());
    return added;
  }

  /** folder.jpg: the picture Windows Explorer, Kodi, VLC and others show for a folder of media. */
  async saveCover(dir, url) {
    const file = path.join(dir, 'folder.jpg');
    if (fs.existsSync(file)) return;
    let data;
    if (/^data:image\//.test(url)) data = Buffer.from(url.slice(url.indexOf(',') + 1), 'base64');
    else {
      const res = await fetch(url, { signal: AbortSignal.timeout(15000) });
      if (!res.ok) return;
      data = Buffer.from(await res.arrayBuffer());
    }
    // only JPEG bytes belong in a .jpg (YouTube sometimes sends WebP)
    if (data.length > 100 && data[0] === 0xff && data[1] === 0xd8) await fsp.writeFile(file, data);
  }

  /** Rewrite <playlist>.m3u8 with the videos of the playlist that have finished, in order. */
  async writePlaylistFile(key) {
    const items = [...this.downloads.values()].filter((d) => d.playlist?.key === key).sort((a, b) => a.playlist.index - b.playlist.index);
    const first = items[0];
    if (!first?.playlist.m3u) return;
    const done = items.filter((d) => d.status === 'completed' && d.dir === first.dir);
    if (!done.length) return;
    const oneLine = (v) => String(v).replace(/[\r\n]+/g, ' ');
    const lines = ['#EXTM3U', `#PLAYLIST:${oneLine(first.playlist.title)}`];
    for (const d of done) lines.push(`#EXTINF:${Math.round(d.playlist.duration) || -1},${oneLine(d.title || d.filename)}`, d.filename);
    const file = path.join(first.dir, `${sanitizeFilename(first.playlist.title)}.m3u8`);
    await fsp.writeFile(file, lines.join('\r\n') + '\r\n', 'utf8');
  }

  uniqueName(dir, name) {
    const taken = new Set([...this.downloads.values()].filter((d) => d.dir === dir).map((d) => d.filename.toLowerCase()));
    const { name: base, ext } = path.parse(name);
    let n = name;
    for (let i = 1; taken.has(n.toLowerCase()) || fs.existsSync(path.join(dir, n)); i++) n = `${base} (${i})${ext}`;
    return n;
  }

  start(ids) { for (const id of ids) this.get(id)?.start(); }
  pause(ids) { for (const id of ids) this.get(id)?.pause(); }
  pauseAll() { for (const d of this.downloads.values()) d.pause(); this.queueRunning = false; this.emit('queue', this.queueState()); }

  async remove(ids, { deleteFile = false } = {}) {
    for (const id of ids) {
      const d = this.get(id);
      if (!d) continue;
      if (d.active) { d.pause(); await new Promise((r) => (d.active ? d.once('stopped', r) : r())); }
      await d.removeFiles({ deleteFile });
      d.removeAllListeners();
      this.downloads.delete(id);
    }
    this.emit('removed', ids);
    this.save();
  }

  removeCompleted() {
    const ids = [...this.downloads.values()].filter((d) => d.status === 'completed').map((d) => d.id);
    return this.remove(ids).then(() => ids);
  }

  update(id, patch) {
    const d = this.get(id);
    if (!d) return;
    if (patch.description !== undefined) d.description = String(patch.description);
    if (patch.maxConnections !== undefined) d.maxConnections = patch.maxConnections | 0 || null;
    if (patch.speedLimit !== undefined) d.setSpeedLimit(patch.speedLimit);
    if (patch.filename && !d.active && d.status !== 'completed') d.suggestName(patch.filename);
    d.changed(true);
  }

  async rename(id, newName) {
    const d = this.get(id);
    if (!d) return;
    newName = sanitizeFilename(newName);
    if (d.status === 'completed') {
      const target = path.join(d.dir, newName);
      if (fs.existsSync(target)) throw new Error('A file with that name already exists.');
      await fsp.rename(d.finalPath, target);
      d.filename = newName;
    } else {
      if (d.active) throw new Error('Pause the download before renaming it.');
      if (d.kind === 'video') {
        if (d.streams.some((st) => st.done > 0)) throw new Error('Rename this video once it has finished downloading.');
        d.suggestName(newName);
        return d.changed(true);
      }
      const oldPart = d.partPath;
      d.filename = newName;
      await fsp.rename(oldPart, d.partPath).catch(() => {});
    }
    d.category = categoryFor(newName);
    d.changed(true);
  }

  refreshAddress(id, url) { return this.get(id)?.refreshAddress(url); }

  redownload(id) {
    const d = this.get(id);
    if (!d) return;
    const s = d.snapshot();
    if (d.kind === 'video') {
      return this.addVideo({ url: s.url, title: s.title, filename: s.filename, dir: s.dir, description: s.description, playlist: d.playlist, subs: d.subs,
        choice: { format: d.format, label: d.formatLabel, ext: d.ext, mp3: d.mp3, kind: d.category === 'music' ? 'audio' : 'video', streamCount: d.streamCount, streams: d.streams.map(({ id, label, size }) => ({ id, label, size })) } });
    }
    return this.add({ url: s.url, referrer: s.referrer, cookies: d.cookies, filename: s.filename, dir: s.dir, description: s.description, start: true });
  }

  // ---------------------------------------------------------------- queue
  queueState() {
    const items = [...this.downloads.values()].filter((d) => d.queued);
    return { running: this.queueRunning, total: items.length, remaining: items.filter((d) => d.status !== 'completed').length };
  }

  setQueued(ids, queued) {
    for (const id of ids) {
      const d = this.get(id);
      if (!d || d.status === 'completed') continue;
      d.queued = queued;
      if (!d.active) d.status = queued ? 'queued' : 'paused';
      d.changed(true);
    }
    if (queued && this.queueRunning) this.pump();
    this.emit('queue', this.queueState());
  }

  startQueue() {
    this.queueRunning = true;
    for (const d of this.downloads.values()) if (d.queued && d.status === 'paused') { d.status = 'queued'; d.changed(true); }
    this.pump();
    this.emit('queue', this.queueState());
  }

  stopQueue() {
    this.queueRunning = false;
    for (const d of this.downloads.values()) if (d.queued) d.pause();
    this.emit('queue', this.queueState());
  }

  pump() {
    if (!this.queueRunning) return;
    const running = [...this.downloads.values()].filter((d) => d.active).length;
    let slots = this.settings.maxConcurrent - running;
    for (const d of this.downloads.values()) {
      if (slots <= 0) break;
      if (d.queued && (d.status === 'queued' || d.status === 'paused')) { d.start(); slots--; }
    }
  }

  checkQueueDone() {
    if (!this.queueRunning) return;
    const left = [...this.downloads.values()].filter((d) => d.queued && d.status !== 'completed' && d.status !== 'error');
    if (left.length) return;
    this.queueRunning = false;
    this.emit('queue', this.queueState());
    this.emit('queue-finished', this.settings.scheduler.whenDone);
  }

  schedulerTick(now = new Date()) {
    const s = this.settings.scheduler;
    if (!s.enabled || !s.days.includes(now.getDay())) return;
    const hm = `${String(now.getHours()).padStart(2, '0')}:${String(now.getMinutes()).padStart(2, '0')}`;
    if (hm === s.start && this.lastSchedStart !== hm + now.toDateString()) {
      this.lastSchedStart = hm + now.toDateString();
      this.startQueue();
    }
    if (s.useStop && hm === s.stop && this.lastSchedStop !== hm + now.toDateString()) {
      this.lastSchedStop = hm + now.toDateString();
      this.stopQueue();
    }
  }

  // ---------------------------------------------------------------- settings
  setSettings(patch) {
    this.settings = deepMerge(this.settings, patch);
    this.applyLimiter();
    this.save();
    this.emit('settings', this.settings);
    this.pump();
    return this.settings;
  }

  applyLimiter() {
    this.limiter.setRate(this.settings.speedLimitEnabled ? this.settings.speedLimit * 1024 : 0);
  }

  async shutdown() {
    clearInterval(this.schedTimer);
    const active = [...this.downloads.values()].filter((d) => d.active);
    await Promise.all(active.map((d) => new Promise((r) => { d.once('stopped', r); d.pause(); setTimeout(r, 3000); })));
    await this.saveNow();
  }
}

function deepMerge(a, b) {
  for (const [k, v] of Object.entries(b || {})) {
    if (v && typeof v === 'object' && !Array.isArray(v) && a[k] && typeof a[k] === 'object') a[k] = deepMerge(a[k], v);
    else a[k] = v;
  }
  return a;
}

module.exports = { DownloadManager, DEFAULT_SETTINGS, CATEGORIES };
