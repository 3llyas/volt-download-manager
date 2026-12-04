'use strict';
const fs = require('fs');
const fsp = fs.promises;
const path = require('path');
const { EventEmitter } = require('events');
const { openRequest, describeHttpError, safeHost } = require('./http');
const { RateLimiter } = require('./limiter');
const { filenameFromContentDisposition, filenameFromUrl, sanitizeFilename, categoryFor } = require('./util');

const MIN_SPLIT = 1024 * 1024; // never split a segment that has less than 2 x this left
const MAX_SEGMENT_RETRIES = 8;
const retry = { baseMs: 500, maxMs: 15000 }; // back-off between a connection's retries (tests shorten it)

/**
 * One download. Persistent fields are listed in toJSON(); everything else is runtime state.
 *
 * Segments: [{ start, end, pos }] where pos is the next byte to write and end is inclusive
 * (end = -1 means "unknown length, read to EOF").  A segment is done when pos > end.
 * Like IDM, when a connection finishes its segment it splits the largest remaining segment
 * in half and takes over the second half, so every connection stays busy until the last byte.
 */
class Download extends EventEmitter {
  constructor(data, manager) {
    super();
    this.manager = manager;
    Object.assign(this, {
      id: data.id,
      url: data.url,
      finalUrl: data.finalUrl || null,
      referrer: data.referrer || '',
      cookies: data.cookies || '',
      userAgent: data.userAgent || '',
      filename: data.filename,
      dir: data.dir,
      category: data.category || categoryFor(data.filename),
      description: data.description || '',
      size: data.size ?? -1,
      resumable: data.resumable ?? null,
      status: data.status === 'downloading' || data.status === 'connecting' ? 'paused' : data.status || 'paused',
      segments: data.segments || [],
      added: data.added || Date.now(),
      lastTry: data.lastTry || null,
      completedAt: data.completedAt || null,
      error: data.error || null,
      maxConnections: data.maxConnections || null,
      queued: !!data.queued,
      speedLimit: data.speedLimit || 0, // KB/s, per file
      elapsed: data.elapsed || 0,
    });
    this.conns = new Set();
    this.fd = null;
    this.stopping = false;
    this.samples = [];
    this.speed = 0;
    this.limiter = new RateLimiter(this.speedLimit * 1024);
    this.runStart = 0;
  }

  get partPath() { return path.join(this.dir, this.filename + '.weft-part'); }
  get finalPath() { return path.join(this.dir, this.filename); }
  get downloaded() {
    if (this.status === 'completed') return this.size > 0 ? this.size : this.segments.reduce((a, s) => a + (s.pos - s.start), 0);
    return this.segments.reduce((a, s) => a + Math.max(0, s.pos - s.start), 0);
  }
  get active() { return this.status === 'downloading' || this.status === 'connecting'; }

  toJSON() {
    const keys = ['id', 'url', 'finalUrl', 'referrer', 'cookies', 'userAgent', 'filename', 'dir', 'category', 'description',
      'size', 'resumable', 'status', 'segments', 'added', 'lastTry', 'completedAt', 'error', 'maxConnections', 'queued', 'speedLimit', 'elapsed'];
    const o = {};
    for (const k of keys) o[k] = this[k];
    o.segments = this.segments.map(({ start, end, pos }) => ({ start, end, pos }));
    return o;
  }

  snapshot() {
    const downloaded = this.downloaded;
    const remaining = this.size > 0 ? this.size - downloaded : -1;
    return {
      ...this.toJSON(),
      cookies: undefined,
      downloaded,
      speed: this.active ? this.speed : 0,
      eta: this.active && this.speed > 0 && remaining >= 0 ? remaining / this.speed : -1,
      connections: [...this.conns].map((c) => this.segments.indexOf(c.seg)).filter((i) => i >= 0),
      elapsed: this.elapsed + (this.runStart ? Date.now() - this.runStart : 0),
    };
  }

  setSpeedLimit(kbps) {
    this.speedLimit = Math.max(0, kbps | 0);
    this.limiter.setRate(this.speedLimit * 1024);
    this.changed(true);
  }

  changed(persist = false) {
    this.emit('changed', persist);
  }

  headers() {
    const h = {};
    if (this.referrer) h.Referer = this.referrer;
    if (this.cookies) h.Cookie = this.cookies;
    if (this.userAgent) h['User-Agent'] = this.userAgent;
    return h;
  }

  // ---------------------------------------------------------------- probe
  async probe() {
    const { res, req, finalUrl } = await openRequest(this.url, {
      headers: { ...this.headers(), Range: 'bytes=0-' },
      timeout: this.manager.settings.timeout * 1000,
    });
    req.destroy();
    res.destroy();
    const code = res.statusCode;
    if (code >= 400) throw new Error(describeHttpError(code));
    this.finalUrl = finalUrl;
    const total = /\/(\d+)\s*$/.exec(res.headers['content-range'] || '');
    if (code === 206 && total) {
      this.resumable = true;
      this.size = Number(total[1]);
    } else {
      this.resumable = false;
      const len = Number(res.headers['content-length']);
      this.size = Number.isFinite(len) && len > 0 ? len : -1;
    }
    return {
      filename: filenameFromContentDisposition(res.headers['content-disposition']) || filenameFromUrl(finalUrl),
      type: res.headers['content-type'] || '',
    };
  }

  // ---------------------------------------------------------------- lifecycle
  async start() {
    if (this.active || this.status === 'completed') return;
    this.stopping = false;
    this.error = null;
    this.status = 'connecting';
    this.lastTry = Date.now();
    this.changed(true);

    try {
      if (this.resumable === null || this.segments.length === 0) await this.probe();
      if (this.stopping) return this.finishStop();

      await fsp.mkdir(this.dir, { recursive: true });
      const fresh = !this.segments.length || !this.resumable;
      if (fresh) this.planSegments();
      // A download started before the rename to Weft has a .strata-part file: carry it over.
      if (!fresh) await fsp.rename(path.join(this.dir, this.filename + '.strata-part'), this.partPath).catch(() => {});
      const exists = await fsp.access(this.partPath).then(() => true, () => false);
      this.fd = await fsp.open(this.partPath, fresh || !exists ? 'w+' : 'r+');
      if (!exists && !fresh) this.planSegments(); // part file vanished: start over
      if (this.size > 0) await this.fd.truncate(this.size).catch(() => {});

      this.status = 'downloading';
      this.runStart = Date.now();
      this.changed(true);

      const pending = this.segments.filter((s) => !segDone(s));
      if (!pending.length) return this.complete();
      const limit = this.connectionLimit();
      for (const seg of pending.slice(0, limit)) this.spawn(seg);
      // more idle connection slots than unfinished segments? split to fill them
      while (this.conns.size < limit && this.splitAndSpawn()) { /* fill */ }
    } catch (err) {
      this.fail(err);
    }
  }

  connectionLimit() {
    if (!this.resumable) return 1;
    return Math.max(1, Math.min(32, this.maxConnections || this.manager.settings.maxConnections));
  }

  planSegments() {
    this.segments = [];
    if (!this.resumable || this.size <= 0) {
      this.segments.push({ start: 0, end: this.size > 0 ? this.size - 1 : -1, pos: 0 });
      return;
    }
    const n = Math.max(1, Math.min(this.connectionLimit(), Math.floor(this.size / MIN_SPLIT) || 1));
    const chunk = Math.floor(this.size / n);
    for (let i = 0; i < n; i++) {
      const start = i * chunk;
      const end = i === n - 1 ? this.size - 1 : start + chunk - 1;
      this.segments.push({ start, end, pos: start });
    }
  }

  splitAndSpawn() {
    if (!this.resumable || this.stopping) return false;
    let best = null;
    let bestLeft = 0;
    for (const s of this.segments) {
      if (segDone(s)) continue;
      const left = s.end - (s.pos + (s.inflight || 0)) + 1;
      if (left > bestLeft) { best = s; bestLeft = left; }
    }
    if (!best) return false;
    const busy = [...this.conns].some((c) => c.seg === best);
    if (!busy) { this.spawn(best); return true; } // an orphaned segment: just pick it up
    if (bestLeft < MIN_SPLIT * 2) return false;
    const mid = best.pos + (best.inflight || 0) + Math.floor(bestLeft / 2);
    const fresh = { start: mid, end: best.end, pos: mid };
    best.end = mid - 1;
    this.segments.splice(this.segments.indexOf(best) + 1, 0, fresh);
    this.spawn(fresh);
    return true;
  }

  spawn(seg) {
    const conn = { seg, req: null, res: null, retries: 0 };
    this.conns.add(conn);
    this.runConn(conn);
  }

  async runConn(conn) {
    const { seg } = conn;
    while (!this.stopping && !segDone(seg)) {
      try {
        await this.fetchSegment(conn);
      } catch (err) {
        if (this.stopping) break;
        if (!this.resumable) { this.conns.delete(conn); return this.fail(err); }
        conn.retries++;
        if (conn.retries > MAX_SEGMENT_RETRIES) {
          this.conns.delete(conn);
          // Other connections are still alive: drop only this one (as IDM does). Its segment is left
          // orphaned and splitAndSpawn() picks it up when a healthy connection frees up.
          if (this.conns.size) return;
          return this.fail(err);
        }
        await sleep(Math.min(retry.maxMs, retry.baseMs * 2 ** conn.retries));
      }
    }
    this.conns.delete(conn);
    if (this.stopping) { if (!this.conns.size) this.finishStop(); return; }
    if (this.segments.every(segDone)) { if (!this.conns.size) this.complete(); return; }
    // this connection is free: help with the biggest remaining piece
    this.splitAndSpawn();
    if (!this.conns.size && !this.segments.every(segDone)) this.splitAndSpawn();
  }

  fetchSegment(conn) {
    const { seg } = conn;
    return new Promise((resolve, reject) => {
      const headers = this.headers();
      if (this.resumable) headers.Range = `bytes=${seg.pos}-${seg.end >= 0 ? seg.end : ''}`;
      else { seg.pos = seg.start; } // non-resumable: always from the top
      openRequest(this.finalUrl || this.url, { headers, timeout: this.manager.settings.timeout * 1000, originHost: safeHost(this.url) })
        .then(({ res, req }) => {
          conn.req = req; conn.res = res;
          if (this.stopping) { req.destroy(); return resolve(); }
          if (res.statusCode >= 400) { res.resume(); return reject(new Error(describeHttpError(res.statusCode))); }
          if (this.resumable && res.statusCode !== 206) {
            res.resume(); return reject(new Error('Server stopped honoring resume requests'));
          }
          let done = false;
          const finish = (err) => {
            if (done) return; done = true;
            conn.req = conn.res = null;
            req.destroy();
            // let an in-flight disk write land before handing the segment back
            const settle = () => {
              if (seg.inflight > 0) return setTimeout(settle, 5);
              if (err && !segDone(seg)) reject(err); else resolve();
            };
            settle();
          };
          res.on('data', (chunk) => {
            if (done) return;
            let buf = chunk;
            if (seg.end >= 0) {
              const room = seg.end - (seg.pos + (seg.inflight || 0)) + 1;
              if (room <= 0) return finish();
              if (buf.length > room) buf = buf.subarray(0, room);
            }
            const at = seg.pos + (seg.inflight || 0);
            seg.inflight = (seg.inflight || 0) + buf.length;
            res.pause();
            this.fd.write(buf, 0, buf.length, at).then(() => {
              seg.inflight -= buf.length;
              seg.pos += buf.length;
              conn.retries = 0; // data is flowing again: occasional drops shouldn't add up to a failure
              this.account(buf.length);
              if (seg.end >= 0 && seg.pos > seg.end) return finish();
              const wait = Math.max(this.limiter.take(buf.length), this.manager.limiter.take(buf.length));
              if (wait > 0) setTimeout(() => !done && res.resume(), wait); else res.resume();
            }, (err) => { seg.inflight -= buf.length; finish(err); });
          });
          res.on('end', () => {
            // wait for queued write to land before judging completeness
            const check = () => {
              if (seg.inflight > 0) return setTimeout(check, 10);
              if (seg.end < 0) { seg.end = seg.pos - 1; if (this.size < 0) this.size = seg.pos; }
              finish(segDone(seg) ? null : new Error('Connection closed early'));
            };
            check();
          });
          res.on('error', finish);
          req.on('error', finish);
          // a destroyed socket (pause, network drop) may only emit 'close'
          res.on('close', () => { if (!res.complete) finish(new Error('Connection closed')); });
        }, reject);
    });
  }

  account(n) {
    const now = Date.now();
    this.samples.push([now, n]);
    while (this.samples.length && now - this.samples[0][0] > 3000) this.samples.shift();
    const span = Math.max(1000, now - (this.samples[0]?.[0] ?? now));
    this.speed = this.samples.reduce((a, [, b]) => a + b, 0) / (span / 1000);
    this.changed(false);
  }

  pause() {
    if (!this.active) {
      if (this.status === 'queued' || this.status === 'error') { this.status = 'paused'; this.changed(true); }
      return;
    }
    this.stopping = true;
    for (const c of this.conns) { c.req?.destroy(); c.res?.destroy(); }
    if (!this.conns.size) this.finishStop();
  }

  async closeFd() {
    const fd = this.fd; this.fd = null;
    if (fd) await fd.close().catch(() => {});
    if (this.runStart) { this.elapsed += Date.now() - this.runStart; this.runStart = 0; }
  }

  async finishStop() {
    await this.closeFd();
    this.speed = 0; this.samples = [];
    if (this.status !== 'error') this.status = 'paused';
    this.changed(true);
    this.emit('stopped');
  }

  async fail(err) {
    if (this.status === 'error' || this.stopping) return;
    this.stopping = true;
    for (const c of this.conns) { c.req?.destroy(); c.res?.destroy(); }
    this.conns.clear();
    await this.closeFd();
    this.speed = 0;
    this.status = 'error';
    this.error = err?.message || String(err);
    this.changed(true);
    this.emit('failed', this.error);
  }

  async complete() {
    if (this.status === 'completed') return;
    this.status = 'finishing';
    await this.closeFd();
    try {
      const target = await uniquePath(this.finalPath);
      await fsp.rename(this.partPath, target);
      this.filename = path.basename(target);
      if (this.size < 0) this.size = this.downloaded;
      this.status = 'completed';
      this.completedAt = Date.now();
      this.speed = 0;
      this.queued = false;
      this.changed(true);
      this.emit('completed');
    } catch (err) {
      this.status = 'downloading';
      this.fail(err);
    }
  }

  /** IDM "Refresh download address": swap an expired link for a fresh one, keep progress. */
  async refreshAddress(url) {
    const wasActive = this.active;
    if (wasActive) { this.pause(); await new Promise((r) => this.once('stopped', r)); }
    const oldSize = this.size;
    this.url = url; this.finalUrl = null;
    const prevSegs = this.segments;
    await this.probe();
    if (this.size !== oldSize && oldSize > 0) {
      this.size = oldSize; this.segments = prevSegs;
      throw new Error('The new address points to a different file (size mismatch).');
    }
    this.segments = prevSegs;
    this.status = 'paused'; this.error = null;
    this.changed(true);
    if (wasActive) this.start();
  }

  async removeFiles({ deleteFile }) {
    await fsp.rm(this.partPath, { force: true }).catch(() => {});
    if (deleteFile && this.status === 'completed') await fsp.rm(this.finalPath, { force: true }).catch(() => {});
  }

  suggestName(name) {
    this.filename = sanitizeFilename(name);
    this.category = categoryFor(this.filename);
  }
}

function segDone(s) { return s.end >= 0 && s.pos > s.end; }
function sleep(ms) { return new Promise((r) => setTimeout(r, ms)); }

async function uniquePath(p) {
  const { dir, name, ext } = path.parse(p);
  let candidate = p;
  for (let i = 1; await fsp.access(candidate).then(() => true, () => false); i++) {
    candidate = path.join(dir, `${name} (${i})${ext}`);
  }
  return candidate;
}

module.exports = { Download, segDone, uniquePath, retry };
