'use strict';
/**
 * Video pages through yt-dlp: read what a page offers (probe), turn yt-dlp's format list into a
 * short list of quality choices, and run one download as a row in the download list (VideoDownload).
 */
const fs = require('fs');
const fsp = fs.promises;
const os = require('os');
const path = require('path');
const { spawn, execFile } = require('child_process');
const { EventEmitter } = require('events');
const { sanitizeFilename } = require('../engine/util');
const { NEEDS_SIGN_IN } = require('./cookies');

// yt-dlp needs a JavaScript runtime for full YouTube support. Electron is one: with
// ELECTRON_RUN_AS_NODE it runs as plain Node, so Strata lends yt-dlp its own executable.
const ENV = { ...process.env, ELECTRON_RUN_AS_NODE: '1', PYTHONIOENCODING: 'utf-8', PYTHONUTF8: '1' };
const BASE_ARGS = () => ['--js-runtimes', `node:${process.execPath}`, '--no-colors', '--encoding', 'utf-8'];

// ------------------------------------------------------------------ reading a page
function probe(tools, url, { hasFfmpeg = true, cookieFile = '' } = {}) {
  return new Promise((resolve, reject) => {
    // --flat-playlist lists a playlist's videos without opening each one (fast even for long lists)
    const args = [...BASE_ARGS(), '-J', '--no-playlist', '--flat-playlist', '--playlist-end', String(MAX_PLAYLIST), '--no-warnings'];
    if (cookieFile) args.push('--cookies', cookieFile);
    args.push('--', url);
    execFile(tools.ytdlpPath, args, { env: ENV, windowsHide: true, timeout: 180000, maxBuffer: 256 * 1024 * 1024 }, (err, stdout, stderr) => {
      if (err) {
        const e = new Error(cleanError(String(stderr)) || (err.killed ? 'The site took too long to answer.' : err.message));
        e.needsSignIn = NEEDS_SIGN_IN.test(String(stderr));
        return reject(e);
      }
      let j;
      try { j = JSON.parse(stdout); } catch { return reject(new Error("yt-dlp's answer couldn't be read.")); }
      const info = summarize(j, hasFfmpeg);
      if (!info.playlist) info.playlistUrl = playlistOf(url);
      resolve(info);
    });
  });
}

const MAX_PLAYLIST = 1000;

/** A YouTube watch link that also names a playlist (…&list=PL…): that playlist's own address. Mixes (RD…) are endless, so no. */
function playlistOf(url) {
  try {
    const u = new URL(url);
    if (!/(^|\.)(youtube\.com|youtu\.be)$/i.test(u.hostname)) return '';
    const list = u.searchParams.get('list');
    if (!list || /^(RD|UL|LL|WL)/.test(list) || u.pathname === '/playlist') return '';
    return `https://www.youtube.com/playlist?list=${encodeURIComponent(list)}`;
  } catch { return ''; }
}

/** The last "ERROR:" line of yt-dlp's output, without its prefixes. */
function cleanError(text) {
  const lines = String(text).split(/\r?\n/).filter((l) => /^ERROR:/.test(l));
  const last = lines.pop();
  if (!last) return '';
  let msg = last.replace(/^ERROR:\s*/, '').replace(/^\[[^\]]+\]\s*/, '').replace(/^[\w-]{6,}:\s*/, '');
  if (/Unsupported URL/i.test(msg)) msg = "Strata couldn't find a video on this page. The site may not be supported.";
  if (/Sign in to confirm|--cookies|cookies-from-browser|login required|log ?in to|logged-in|requires? (an? )?account/i.test(msg)) msg = 'The site wants you to sign in before it shows this video.';
  if (/Private video|members-only|This video is private/i.test(msg)) msg = 'This video is private or for members only.';
  if (/Video unavailable/i.test(msg)) msg = 'This video is unavailable.';
  return msg;
}

function summarize(j, hasFfmpeg) {
  if (j._type === 'playlist') {
    const entries = (j.entries || []).filter((e) => e && (e.url || e.webpage_url || e.id)).map((e, k) => {
      const title = e.title || e.id || `Video ${k + 1}`;
      return {
        index: k + 1,
        id: e.id || '',
        url: e.webpage_url || (/^https?:/.test(e.url || '') ? e.url : '') || (e.ie_key === 'Youtube' && e.id ? `https://www.youtube.com/watch?v=${e.id}` : e.url || ''),
        title,
        duration: e.duration || 0,
        uploader: e.channel || e.uploader || '',
        // YouTube lists removed videos with placeholder titles and no length
        available: !/^\[(private|deleted|unavailable)/i.test(title) && e.availability !== 'needs_auth' && e.availability !== 'subscriber_only',
      };
    }).filter((e) => /^https?:/.test(e.url));
    return {
      playlist: true,
      id: j.id || '',
      title: j.title || 'Playlist',
      uploader: j.uploader || j.channel || '',
      thumbnail: bestThumb(j.thumbnails) || bestThumb(j.entries?.[0]?.thumbnails) || '',
      webpageUrl: j.webpage_url || j.original_url || '',
      site: j.extractor_key || j.extractor || '',
      count: j.playlist_count || entries.length,
      truncated: (j.playlist_count || 0) > entries.length,
      entries,
      choices: playlistChoices(hasFfmpeg),
      hasFfmpeg,
    };
  }
  return {
    playlist: false,
    id: j.id,
    title: j.title || j.id || 'video',
    uploader: j.uploader || j.channel || j.creator || '',
    duration: j.duration || 0,
    thumbnail: j.thumbnail || '',
    webpageUrl: j.webpage_url || j.original_url || '',
    site: j.extractor_key || j.extractor || '',
    live: !!j.is_live,
    choices: buildChoices(j.formats?.length ? j.formats : [j], j.duration || 0, hasFfmpeg),
    subtitles: subtitleList(j),
    chapters: (j.chapters || []).length,
    hasFfmpeg,
  };
}

/**
 * Subtitle languages a video has: the ones people wrote, plus the site's automatic captions in the
 * video's own language (not the dozens of machine translations). The video's language comes first.
 */
function subtitleList(j) {
  const nameOf = (list, code) => (Array.isArray(list) && list.find((x) => x?.name)?.name) || code;
  const out = [];
  for (const [code, list] of Object.entries(j.subtitles || {})) {
    if (/^(live_chat|rechat|danmaku)$/i.test(code)) continue;
    out.push({ code, name: nameOf(list, code), auto: false });
  }
  const auto = j.automatic_captions || {};
  const orig = Object.keys(auto).find((k) => /-orig$/.test(k)) || (j.language && auto[j.language] ? j.language : '');
  const base = (c) => c.replace(/-orig$/, '').split('-')[0].toLowerCase();
  if (orig && !out.some((x) => base(x.code) === base(orig))) {
    out.push({ code: orig, name: nameOf(auto[orig], orig).replace(/\s*\(original\)$/i, '') + ' (auto-generated)', auto: true });
  }
  const lang = base(j.language || orig || '');
  return out.sort((a, b) => (base(b.code) === lang) - (base(a.code) === lang) || a.auto - b.auto || a.name.localeCompare(b.name));
}

function bestThumb(list) {
  const t = (list || []).filter((x) => /^https?:/.test(x?.url || '')).sort((a, b) => (b.width || 0) * (b.height || 0) - (a.width || 0) * (a.height || 0) || (b.preference || 0) - (a.preference || 0));
  return t[0]?.url || '';
}

/**
 * A playlist is listed without each video's formats, so its choices are ceilings that yt-dlp
 * resolves per video: the best format up to that height, H.264 + AAC (MP4) where the site has it.
 * kbps is a rough average used only to estimate the total size.
 */
function playlistChoices(hasFfmpeg) {
  const out = [];
  if (hasFfmpeg) {
    for (const [height, kbps] of [[2160, 16000], [1440, 8000], [1080, 3500], [720, 2000], [480, 750], [360, 500]]) {
      out.push({
        id: `p${height}`, kind: 'video', label: `Up to ${height}p`, height, ext: 'mp4', kbps, streamCount: 2, recommended: height === 1080,
        format: `bv*[height<=${height}][vcodec^=avc1]+ba[ext=m4a]/bv*[height<=${height}][ext=mp4]+ba[ext=m4a]/bv*[height<=${height}]+ba/b[height<=${height}]/b`,
        detail: height <= 1080 ? 'MP4 · H.264 · AAC where offered' : 'MP4 or MKV · best codec',
      });
    }
  } else {
    out.push({ id: 'pbest', kind: 'video', label: 'Best single file', ext: 'mp4', kbps: 800, streamCount: 1, recommended: true, format: 'b', detail: 'Video with sound in one file' });
  }
  out.push({ id: 'pa-m4a', kind: 'audio', label: 'Audio only', ext: 'm4a', kbps: 130, streamCount: 1, format: 'ba[ext=m4a]/ba', detail: 'M4A · AAC' });
  if (hasFfmpeg) out.push({ id: 'pa-mp3', kind: 'audio', label: 'Audio only', ext: 'mp3', kbps: 245, streamCount: 1, mp3: true, format: 'ba/b', detail: 'MP3 · converted, best quality' });
  return out;
}

// ------------------------------------------------------------------ quality choices
const isVideo = (f) => !!f.vcodec && f.vcodec !== 'none';
const hasAudio = (f) => !!f.acodec && f.acodec !== 'none';
const usable = (f) => f.ext !== 'mhtml' && !f.has_drm && !/-drc$/.test(String(f.format_id)) && !/DRC/i.test(f.format_note || '');
const isHttp = (f) => /^https?$/.test(f.protocol || 'https');

function sizeOf(f, duration) {
  if (f.filesize) return f.filesize;
  if (f.filesize_approx) return f.filesize_approx;
  if (f.tbr && duration) return Math.round(f.tbr * 125 * duration); // kbit/s -> bytes
  return 0;
}

function codecName(c) {
  c = String(c || '');
  if (/^(avc|h264)/i.test(c)) return 'H.264';
  if (/^(hev|hvc|h265)/i.test(c)) return 'H.265';
  if (/^vp0?9/i.test(c)) return 'VP9';
  if (/^vp0?8/i.test(c)) return 'VP8';
  if (/^av01/i.test(c)) return 'AV1';
  if (/^(mp4a|aac)/i.test(c)) return 'AAC';
  if (/opus/i.test(c)) return 'Opus';
  if (/^mp3/i.test(c)) return 'MP3';
  if (/vorbis/i.test(c)) return 'Vorbis';
  return c && c !== 'none' ? c.split('.')[0].toUpperCase() : '';
}

/** Container yt-dlp will merge into, given --merge-output-format mp4/webm/mkv. */
function mergedExt(v, a) {
  const mp4ish = (e) => ['mp4', 'm4a', 'mov'].includes(e);
  if (mp4ish(v.ext) && mp4ish(a.ext)) return 'mp4';
  if (v.ext === 'webm' && a.ext === 'webm') return 'webm';
  return 'mkv';
}

/**
 * yt-dlp lists formats worst to best. Build one choice per picture height (best first), each the
 * most compatible good format at that height, plus audio-only choices. Without ffmpeg, only
 * formats that already hold picture and sound can be offered.
 */
function buildChoices(formats, duration, hasFfmpeg) {
  const fs_ = formats.map((f, i) => ({ ...f, _i: i })).filter(usable);
  const audioOnly = fs_.filter((f) => hasAudio(f) && !isVideo(f));
  const langPref = Math.max(-Infinity, ...audioOnly.map((f) => f.language_preference ?? 0));
  let audios = audioOnly.filter((f) => (f.language_preference ?? 0) === langPref || !Number.isFinite(langPref));
  // stereo AAC/Opus plays everywhere; 5.1 and AC-3 tracks only when there's nothing else
  const plain = audios.filter((f) => (f.audio_channels || 2) <= 2 && !/^(ac-3|ec-3|dts)/i.test(f.acodec));
  if (plain.length) audios = plain;
  const bestAudio = (pred = () => true) => {
    const list = audios.filter(pred);
    const http = list.filter(isHttp);
    return (http.length ? http : list).at(-1) || null;
  };
  const m4a = bestAudio((f) => f.ext === 'm4a');
  const anyAudio = bestAudio();

  const choices = [];
  const byHeight = new Map();
  for (const f of fs_.filter((f) => isVideo(f) && f.height)) {
    if (!hasFfmpeg && !hasAudio(f)) continue;
    (byHeight.get(f.height) || byHeight.set(f.height, []).get(f.height)).push(f);
  }
  for (const height of [...byHeight.keys()].sort((a, b) => b - a)) {
    const group = byHeight.get(height);
    const compat = (f) => (height <= 1080 ? (/^(avc|h264)/i.test(f.vcodec) ? 2 : /^vp0?9/i.test(f.vcodec) ? 1 : 0) : 0);
    const rank = (f) => [Math.round(f.fps || 0), isHttp(f) ? 1 : 0, compat(f), hasAudio(f) === !hasFfmpeg ? 1 : 0, f._i];
    const v = group.sort((a, b) => { const ra = rank(a), rb = rank(b); for (let k = 0; k < ra.length; k++) if (ra[k] !== rb[k]) return rb[k] - ra[k]; return 0; })[0];
    const fps = Math.round(v.fps || 0);
    const label = `${height}p${fps > 30 ? fps : ''}`;
    if (hasAudio(v)) { // already has sound
      choices.push({ id: `v${height}`, kind: 'video', label, height, fps, ext: v.ext, format: String(v.format_id),
        detail: [v.ext.toUpperCase(), codecName(v.vcodec), codecName(v.acodec)].filter(Boolean).join(' · '),
        size: sizeOf(v, duration), streams: [{ id: String(v.format_id), label: `${label} video and audio`, size: sizeOf(v, duration) }] });
      continue;
    }
    const a = (['mp4', 'mov'].includes(v.ext) && m4a) || anyAudio;
    if (!a) continue;
    const ext = mergedExt(v, a);
    choices.push({
      id: `v${height}`, kind: 'video', label, height, fps, ext,
      format: `${v.format_id}+${a.format_id}/bv*[height<=${height}]+ba/b[height<=${height}]`,
      detail: [ext.toUpperCase(), codecName(v.vcodec), codecName(a.acodec)].filter(Boolean).join(' · '),
      size: sizeOf(v, duration) + sizeOf(a, duration),
      streams: [{ id: String(v.format_id), label: `Video ${label}`, size: sizeOf(v, duration) }, { id: String(a.format_id), label: 'Audio', size: sizeOf(a, duration) }],
    });
  }
  // the usual pick: the best up to 1080p
  const rec = choices.find((c) => c.height <= 1080) || choices[0];
  if (rec) rec.recommended = true;

  if (m4a) {
    choices.push({ id: 'a-m4a', kind: 'audio', label: 'Audio only', ext: 'm4a', format: `${m4a.format_id}/ba[ext=m4a]/ba`, detail: `M4A · AAC${m4a.abr ? ` · ${Math.round(m4a.abr)} kbps` : ''}`,
      size: sizeOf(m4a, duration), streams: [{ id: String(m4a.format_id), label: 'Audio', size: sizeOf(m4a, duration) }] });
  } else if (anyAudio) {
    choices.push({ id: 'a-best', kind: 'audio', label: 'Audio only', ext: anyAudio.ext, format: `${anyAudio.format_id}/ba`, detail: [anyAudio.ext.toUpperCase(), codecName(anyAudio.acodec)].join(' · '),
      size: sizeOf(anyAudio, duration), streams: [{ id: String(anyAudio.format_id), label: 'Audio', size: sizeOf(anyAudio, duration) }] });
  }
  if (anyAudio && hasFfmpeg) {
    // best-quality VBR MP3 averages about 245 kbit/s, whatever the source
    choices.push({ id: 'a-mp3', kind: 'audio', label: 'Audio only', ext: 'mp3', format: `${anyAudio.format_id}/ba/b`, mp3: true, detail: 'MP3 · converted, best quality',
      size: duration ? Math.round(duration * 245 * 125) : sizeOf(anyAudio, duration), streams: [{ id: String(anyAudio.format_id), label: 'Audio', size: sizeOf(anyAudio, duration) }] });
  }
  if (!choices.some((c) => c.kind === 'video')) { // formats without picture heights: offer each file as the site lists it
    const files = fs_.filter((f) => isVideo(f) || (!f.vcodec && !f.acodec)).reverse().slice(0, 8);
    files.forEach((f, k) => choices.splice(k, 0, {
      id: `f${f.format_id}`, kind: 'video', label: k === 0 ? 'Best available' : `${String(f.ext || 'Other').toUpperCase()} version`, ext: f.ext || 'mp4',
      format: String(f.format_id ?? 'b'), recommended: k === 0,
      detail: [String(f.ext || '').toUpperCase(), codecName(f.vcodec), codecName(f.acodec)].filter(Boolean).join(' · '),
      size: sizeOf(f, duration), streams: [{ id: String(f.format_id), label: 'Video', size: sizeOf(f, duration) }],
    }));
  }
  if (!choices.length) choices.push({ id: 'best', kind: 'video', label: 'Best available', ext: 'mp4', format: hasFfmpeg ? 'bv*+ba/b' : 'b', recommended: true, detail: '', size: 0, streams: [] });
  return choices;
}

// ------------------------------------------------------------------ progress lines
const TEMPLATE = 'download:@@P %(progress.status)s|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(info.format_id)s|%(info.vcodec)s';
function parseProgress(line) {
  if (!line.startsWith('@@P ')) return null;
  const [status, done, total, estimate, speed, formatId, vcodec] = line.slice(4).split('|');
  const num = (v) => (v && v !== 'NA' && v !== 'None' ? Number(v) : 0);
  const p = { status, downloaded: num(done), total: num(total) || Math.round(num(estimate)), speed: num(speed), formatId: formatId && formatId !== 'NA' ? formatId : '' };
  if (vcodec !== undefined) p.audio = vcodec === 'none';
  return p;
}

// ------------------------------------------------------------------ one download
class VideoDownload extends EventEmitter {
  constructor(data, manager) {
    super();
    this.manager = manager;
    Object.assign(this, {
      kind: 'video',
      id: data.id,
      url: data.url,
      title: data.title || '',
      filename: data.filename,
      dir: data.dir,
      category: data.category || 'video',
      description: data.description || '',
      size: data.size ?? -1,
      status: ['downloading', 'connecting', 'finishing'].includes(data.status) ? 'paused' : data.status || 'paused',
      added: data.added || Date.now(),
      lastTry: data.lastTry || null,
      completedAt: data.completedAt || null,
      error: data.error || null,
      queued: !!data.queued,
      speedLimit: data.speedLimit || 0,
      elapsed: data.elapsed || 0,
      format: data.format || 'bv*+ba/b',
      formatLabel: data.formatLabel || '',
      mp3: !!data.mp3,
      ext: data.ext || path.extname(data.filename || '').slice(1) || 'mp4',
      streams: (data.streams || []).map((s) => ({ id: String(s.id), label: s.label || '', size: s.size || 0, done: s.done || 0 })),
      streamCount: data.streamCount || (data.streams || []).length || 1,
      // { key, title, uploader, index, count, url } for a video saved as part of a playlist
      playlist: data.playlist || null,
      // { langs: ['fr'], auto: false | true | 'fallback', embed: true } or null
      subs: data.subs || null,
      // the browser's cookies for this site, when the video needs a sign-in (deleted when done)
      cookieFile: data.cookieFile || '',
    });
    this.proc = null;
    this.stopping = false;
    this.speed = 0;
    this.note = '';
    this.current = -1;
    this.runStart = 0;
    this.lastError = '';
  }

  get active() { return this.status === 'downloading' || this.status === 'connecting' || this.status === 'finishing'; }
  get base() { return this.filename.replace(/\.[^.]+$/, ''); }
  get finalPath() { return path.join(this.dir, this.filename); }
  get partPath() { return this.finalPath; }
  get downloaded() {
    if (this.status === 'completed') return this.size > 0 ? this.size : 0;
    return this.streams.reduce((a, s) => a + Math.min(s.done, s.size || s.done), 0);
  }
  get totalSize() {
    const t = this.streams.reduce((a, s) => a + (s.size || 0), 0);
    // until every stream has started, the estimate made when it was added is the better total
    if (this.streams.length < this.streamCount && this.size > t) return this.size;
    return t > 0 ? t : this.size;
  }
  get resumable() { return true; }

  toJSON() {
    const keys = ['kind', 'id', 'url', 'title', 'filename', 'dir', 'category', 'description', 'size', 'status', 'added', 'lastTry', 'completedAt',
      'error', 'queued', 'speedLimit', 'elapsed', 'format', 'formatLabel', 'mp3', 'ext', 'streams', 'streamCount', 'playlist', 'subs', 'cookieFile'];
    const o = {};
    for (const k of keys) o[k] = this[k];
    o.streams = this.streams.map((s) => ({ ...s }));
    return o;
  }

  snapshot() {
    const size = this.status === 'completed' ? this.size : this.totalSize;
    const downloaded = this.downloaded;
    // show each stream as a layer of the strata bar
    let at = 0;
    const segments = this.streams.map((s) => {
      const len = Math.max(1, s.size || s.done || 1);
      const seg = { start: at, end: at + len - 1, pos: at + Math.min(len, this.status === 'completed' ? len : s.done), label: s.label };
      at += len;
      return seg;
    });
    return {
      ...this.toJSON(),
      size,
      downloaded,
      resumable: true,
      referrer: '',
      finalUrl: null,
      maxConnections: null,
      segments,
      connections: this.status === 'downloading' && this.current >= 0 ? [this.current] : [],
      speed: this.active ? this.speed : 0,
      eta: this.status === 'downloading' && this.speed > 0 && size > 0 ? Math.max(0, size - downloaded) / this.speed : -1,
      note: this.active ? this.note : '',
      elapsed: this.elapsed + (this.runStart ? Date.now() - this.runStart : 0),
    };
  }

  changed(persist = false) { this.emit('changed', persist); }

  setSpeedLimit(kbps) {
    this.speedLimit = Math.max(0, kbps | 0);
    this.changed(true);
    if (this.status === 'downloading') { this.once('stopped', () => this.start()); this.pause(); } // yt-dlp takes its limit at start
  }

  suggestName(name) {
    const n = sanitizeFilename(name).replace(/\.[^.]+$/, '');
    this.filename = `${n}.${this.ext}`;
  }

  async refreshAddress() { throw new Error("Videos don't need this: Strata asks the site for fresh links each time the download starts."); }

  async start() {
    if (this.active || this.status === 'completed') return;
    const tools = this.manager.videoTools;
    if (!tools || !fs.existsSync(tools.ytdlpPath)) return this.fail(new Error('Video downloads need yt-dlp. Open Add URL › Video to set it up.'));
    this.stopping = false;
    this.error = null;
    this.lastError = '';
    this.status = 'connecting';
    this.note = 'Reading the video page…';
    this.lastTry = Date.now();
    this.changed(true);

    try {
      await fsp.mkdir(this.dir, { recursive: true });
      const ffmpeg = await tools.ffmpegLocation();
      const out = path.join(this.dir, this.base.replace(/%/g, '%%') + '.%(ext)s');
      this.resultFile = path.join(os.tmpdir(), `strata-video-${this.id}.txt`);
      await fsp.rm(this.resultFile, { force: true });
      const s = this.manager.settings;
      const limit = this.speedLimit || (s.speedLimitEnabled ? s.speedLimit : 0);
      const args = [
        ...BASE_ARGS(), '-f', this.format, '--no-playlist', '--newline', '--no-mtime', '--continue',
        '--merge-output-format', 'mp4/mkv',
        '--concurrent-fragments', String(Math.max(1, Math.min(8, s.maxConnections || 4))),
        '--progress-template', TEMPLATE,
        '--print-to-file', 'after_move:filepath', this.resultFile,
        '-o', out,
      ];
      if (ffmpeg) args.push('--ffmpeg-location', ffmpeg, ...tagArgs(this));
      const subs = subArgs(this, !!ffmpeg);
      this.embeddingSubs = subs.includes('--embed-subs');
      args.push(...subs);
      if (this.cookieFile && fs.existsSync(this.cookieFile)) args.push('--cookies', this.cookieFile);
      if (limit > 0) args.push('--limit-rate', `${limit}K`);
      if (this.mp3) args.push('-x', '--audio-format', 'mp3', '--audio-quality', '0');
      args.push('--', this.url);

      const proc = spawn(tools.ytdlpPath, args, { env: ENV, windowsHide: true, detached: process.platform !== 'win32' });
      this.proc = proc;
      this.runStart = Date.now();
      const onLine = (line) => this.onLine(line.trimEnd());
      lines(proc.stdout, onLine);
      lines(proc.stderr, onLine);
      proc.on('error', (err) => { this.proc = null; this.fail(err); });
      proc.on('close', (code) => this.onExit(code));
    } catch (err) {
      this.fail(err);
    }
  }

  onLine(line) {
    // subtitle files download first and report progress without a format: not a stream
    const dest = /^\[download\] Destination: (.+)$/.exec(line);
    if (dest) this.subPhase = SUB_FILE.test(dest[1]);
    if (/^\[info\] Writing video (subtitles|automatic captions)/.test(line)) this.subPhase = true;
    const p = parseProgress(line);
    if (p && this.subPhase) {
      if (this.status !== 'downloading') { this.status = 'downloading'; this.changed(true); }
      this.note = 'Downloading subtitles…';
      this.changed(false);
      return;
    }
    const wait = /^\[download\] Sleeping ([\d.]+) seconds/.exec(line);
    if (wait) { this.note = `Waiting ${Math.round(Number(wait[1]))} s, as the site asks…`; this.changed(false); return; }
    if (p) {
      let k = this.streams.findIndex((s) => s.id === p.formatId);
      if (k < 0) {
        const audio = p.audio ?? (this.streams.length > 0 || this.category === 'music');
        this.streams.push({ id: p.formatId || String(this.streams.length), label: audio ? 'Audio' : 'Video', size: 0, done: 0 });
        k = this.streams.length - 1;
      }
      const s = this.streams[k];
      if (p.total) s.size = p.total;
      s.done = p.status === 'finished' ? (s.size || p.downloaded) : p.downloaded;
      this.current = k;
      this.speed = p.speed;
      if (this.status !== 'downloading') { this.status = 'downloading'; this.changed(true); }
      const n = this.streams.length;
      this.note = n > 1 ? `Downloading ${s.label.toLowerCase().startsWith('audio') ? 'audio' : 'video'} (${k + 1} of ${n})` : 'Downloading';
      this.changed(false);
      return;
    }
    if (/^ERROR:/.test(line)) {
      this.lastError = cleanError(line);
      if (/Postprocessing|thumbnail|metadata/i.test(line) && this.status === 'finishing') this.postprocessFailed = true;
    }
    let note = '';
    if (/^\[Merger\]/.test(line)) note = 'Joining video and audio…';
    else if (/^\[ExtractAudio\]/.test(line)) note = 'Converting to MP3…';
    else if (/^\[EmbedSubtitle\]/.test(line)) note = 'Adding subtitles…';
    else if (/^\[SubtitlesConvertor\]/.test(line)) note = 'Converting subtitles…';
    else if (/^\[EmbedThumbnail\]/.test(line)) note = 'Adding cover art…';
    else if (/^\[Metadata\]/.test(line)) note = 'Writing tags and chapters…';
    else if (/^\[(Fixup\w*|VideoConvertor|FFmpeg\w*)\]/.test(line)) note = 'Finishing the file…';
    if (note) { this.status = 'finishing'; this.note = note; this.speed = 0; this.changed(false); }
  }

  async onExit(code) {
    this.proc = null;
    if (this.runStart) { this.elapsed += Date.now() - this.runStart; this.runStart = 0; }
    this.speed = 0; this.current = -1;
    if (this.stopping) {
      if (this.status !== 'error') this.status = 'paused';
      this.changed(true);
      this.emit('stopped');
      return;
    }
    let final = (await fsp.readFile(this.resultFile, 'utf8').catch(() => '')).split(/\r?\n/).filter(Boolean).pop();
    await fsp.rm(this.resultFile, { force: true }).catch(() => {});
    if (code !== 0) {
      // the video saved, but a finishing touch (tags, cover art) failed: keep the video
      if (!final && this.postprocessFailed) final = await this.findSaved();
      if (!final) return this.fail(new Error(this.lastError || `yt-dlp stopped unexpectedly (exit code ${code}).`));
    }
    try {
      if (final) { this.dir = path.dirname(final); this.filename = path.basename(final); this.ext = path.extname(final).slice(1); }
      this.size = (await fsp.stat(this.finalPath)).size;
      for (const s of this.streams) s.done = s.size || s.done;
      this.status = 'completed';
      this.completedAt = Date.now();
      this.queued = false;
      this.note = '';
      await this.dropCookies();
      // subtitles now inside the video: yt-dlp leaves the downloaded file when it also adds cover art
      if (this.embeddingSubs) {
        for (const n of await fsp.readdir(this.dir).catch(() => [])) {
          if (n.startsWith(this.base + '.') && /^\.[\w-]+\.(vtt|srt|ttml|json3|srv[123]|ass)$/i.test(n.slice(this.base.length))) await fsp.rm(path.join(this.dir, n), { force: true }).catch(() => {});
        }
      }
      this.changed(true);
      this.emit('completed');
    } catch {
      this.fail(new Error("yt-dlp finished, but Strata couldn't find the saved file."));
    }
  }

  /** The finished file when yt-dlp couldn't report it: <base>.<ext> for the usual containers. */
  async findSaved() {
    for (const ext of [this.ext, 'mp4', 'mkv', 'webm', 'm4a', 'mp3', 'opus', 'mov']) {
      const f = path.join(this.dir, `${this.base}.${ext}`);
      if (await fsp.stat(f).then((st) => st.size > 0, () => false)) return f;
    }
    return '';
  }

  pause() {
    if (!this.active) {
      if (this.status === 'queued' || this.status === 'error') { this.status = 'paused'; this.changed(true); }
      return;
    }
    this.stopping = true;
    if (!this.proc) { this.status = 'paused'; this.changed(true); this.emit('stopped'); return; }
    killTree(this.proc);
  }

  fail(err) {
    if (this.status === 'error') return;
    if (this.proc) { this.stopping = true; killTree(this.proc); this.proc = null; }
    if (this.runStart) { this.elapsed += Date.now() - this.runStart; this.runStart = 0; }
    this.speed = 0;
    this.status = 'error';
    this.error = err?.message || String(err);
    this.note = '';
    this.changed(true);
    this.emit('failed', this.error);
  }

  /** yt-dlp's leftovers for this download: name.f137.mp4.part, name.mp4.part, name.temp.mp4, .ytdl files. */
  async removeFiles({ deleteFile }) {
    const base = this.base;
    const names = await fsp.readdir(this.dir).catch(() => []);
    const done = this.status === 'completed';
    for (const n of names) {
      if (!n.startsWith(base + '.')) continue;
      const rest = n.slice(base.length);
      const leftover = /\.part(-Frag\d+)?$|\.ytdl$|^\.f[\w-]+\.\w+$|^\.temp\.\w+$/i.test(rest);
      const subtitle = /^\.[\w-]+\.(vtt|srt|ttml|json3|srv[123]|ass|lrc)(\.part)?$/i.test(rest);
      if ((leftover || subtitle) && !done) await fsp.rm(path.join(this.dir, n), { force: true }).catch(() => {});
      else if (subtitle && done && deleteFile) await fsp.rm(path.join(this.dir, n), { force: true }).catch(() => {});
    }
    if (deleteFile && done) await fsp.rm(this.finalPath, { force: true }).catch(() => {});
    await this.dropCookies();
  }

  async dropCookies() {
    if (!this.cookieFile) return;
    await fsp.rm(this.cookieFile, { force: true }).catch(() => {});
    this.cookieFile = '';
  }
}

/**
 * Tags written into the file, so players show title, channel and date, with the thumbnail as cover
 * art. A playlist's videos also get album (the playlist), track n/total and album artist, which is
 * how music players group files into an album.
 */
function tagArgs(d) {
  const args = ['--embed-metadata', '--embed-chapters'];
  if (['mp4', 'm4a', 'mp3', 'mkv', 'mka', 'mov', 'm4v'].includes(d.ext)) args.push('--embed-thumbnail', '--convert-thumbnails', 'jpg');
  const pl = d.playlist;
  if (pl) {
    // --parse-metadata "FROM:TO": FROM is a template, so text needs %% and \: escaped; the @@ marker
    // keeps a one-word value from being read as a field name.
    const lit = (v) => '@@' + String(v ?? '').replace(/[\r\n]+/g, ' ').replace(/\\/g, '/').replace(/%/g, '%%').replace(/:/g, '\\:');
    const set = (field, value) => { if (value) args.push('--parse-metadata', `${lit(value)}:@@(?P<${field}>.*)`); };
    set('album', pl.title);
    set('track_number', pl.count ? `${pl.index}/${pl.count}` : pl.index);
    set('album_artist', pl.uploader);
  }
  return args;
}

const SUB_FILE = /\.(vtt|srt|ttml|json3|srv[123]|ass|lrc)$/i;

/**
 * Subtitles: the chosen languages, put inside the video (MP4 or MKV) or saved next to it as .srt.
 * auto: false = written subtitles only, true = the site's automatic captions, 'fallback' = written
 * ones where they exist and automatic captions otherwise (for playlists, where each video differs).
 */
function subArgs(d, hasFfmpeg) {
  const s = d.subs;
  if (!s?.langs?.length || d.category === 'music' || d.mp3) return [];
  const args = [];
  if (s.auto !== true) args.push('--write-subs');
  if (s.auto) args.push('--write-auto-subs');
  args.push('--sub-langs', s.langs.join(','));
  if (s.embed !== false && hasFfmpeg && ['mp4', 'mkv', 'mov', 'm4v', 'webm'].includes(d.ext)) args.push('--embed-subs');
  else if (hasFfmpeg) args.push('--convert-subs', 'srt');
  return args;
}

function lines(stream, cb) {
  let buf = '';
  stream.setEncoding('utf8');
  stream.on('data', (chunk) => {
    buf += chunk;
    const parts = buf.split(/\r?\n|\r/);
    buf = parts.pop();
    for (const l of parts) if (l) cb(l);
  });
  stream.on('end', () => { if (buf) cb(buf); });
}

/** yt-dlp.exe is a launcher with a child process (and runs ffmpeg), so stop the whole tree. */
function killTree(proc) {
  if (!proc?.pid) return;
  if (process.platform === 'win32') execFile('taskkill', ['/pid', String(proc.pid), '/T', '/F'], { windowsHide: true }, () => {});
  else { try { process.kill(-proc.pid, 'SIGTERM'); } catch { proc.kill('SIGTERM'); } }
}

module.exports = { probe, summarize, subtitleList, buildChoices, playlistChoices, playlistOf, tagArgs, subArgs, parseProgress, cleanError, VideoDownload };
