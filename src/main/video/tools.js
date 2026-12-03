'use strict';
/**
 * The two helpers video downloads need, kept in Strata's own folder (userData/tools):
 *  - yt-dlp, from its official GitHub release. Its SHA2-256SUMS list must carry a valid signature
 *    from yt-dlp's release key (pinned in pgp.js), and the program must match that list.
 *  - ffmpeg (Windows), BtbN's LGPL shared build, checked against its release's checksums.sha256.
 *    Elsewhere the system's ffmpeg is used.
 */
const fs = require('fs');
const fsp = fs.promises;
const path = require('path');
const crypto = require('crypto');
const { execFile } = require('child_process');
const { EventEmitter } = require('events');
const { verifyDetached } = require('./pgp');

const YTDLP_BASE = 'https://github.com/yt-dlp/yt-dlp/releases/latest/download/';
const FFMPEG_BASE = 'https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/';
const isWin = process.platform === 'win32';
const exe = (n) => (isWin ? n + '.exe' : n);

function ytdlpAsset() {
  const arm = process.arch === 'arm64';
  if (isWin) return arm ? 'yt-dlp_arm64.exe' : 'yt-dlp.exe';
  if (process.platform === 'darwin') return 'yt-dlp_macos';
  return arm ? 'yt-dlp_linux_aarch64' : 'yt-dlp_linux';
}
const ffmpegAsset = () => `ffmpeg-master-latest-${process.arch === 'arm64' ? 'winarm64' : 'win64'}-lgpl-shared.zip`;

function run(file, args, opts = {}) {
  return new Promise((resolve, reject) => {
    execFile(file, args, { windowsHide: true, timeout: 20000, maxBuffer: 8 * 1024 * 1024, ...opts }, (err, stdout, stderr) => {
      if (err) { err.stderr = stderr; return reject(err); }
      resolve(String(stdout));
    });
  });
}

/** sha256 hex of `name` in a "hash  name" checksum list, or null. */
function hashFromList(text, name) {
  for (const line of String(text).split(/\r?\n/)) {
    const m = /^([a-f0-9]{64})\s+\*?(.+?)\s*$/i.exec(line);
    if (m && m[2] === name) return m[1].toLowerCase();
  }
  return null;
}

class VideoTools extends EventEmitter {
  constructor(dir) {
    super();
    this.dir = dir;
    this.installing = null; // progress object while an install runs
    this.cache = null;
  }

  get ytdlpPath() { return path.join(this.dir, exe('yt-dlp')); }
  get ffmpegDir() { return path.join(this.dir, 'ffmpeg'); }

  /** Folder holding ffmpeg (for yt-dlp's --ffmpeg-location), or null. */
  async ffmpegLocation() {
    if (fs.existsSync(path.join(this.ffmpegDir, exe('ffmpeg')))) return this.ffmpegDir;
    if (isWin) return null;
    for (const d of [...(process.env.PATH || '').split(path.delimiter), '/opt/homebrew/bin', '/usr/local/bin', '/usr/bin']) {
      if (d && fs.existsSync(path.join(d, 'ffmpeg'))) return d;
    }
    return null;
  }

  async status({ fresh = false } = {}) {
    if (this.cache && !fresh) return { ...this.cache, installing: this.installing };
    const yt = { installed: fs.existsSync(this.ytdlpPath), version: null };
    if (yt.installed) yt.version = (await run(this.ytdlpPath, ['--version']).catch(() => '')).trim() || null;
    const loc = await this.ffmpegLocation();
    const ff = { installed: !!loc, version: null, system: !!loc && loc !== this.ffmpegDir, canInstall: isWin };
    if (loc) {
      const out = await run(path.join(loc, exe('ffmpeg')), ['-version']).catch(() => '');
      ff.version = /ffmpeg version (\S+)/.exec(out)?.[1] || null;
      if (!out) ff.installed = false;
    }
    this.cache = { ytdlp: yt, ffmpeg: ff };
    return { ...this.cache, installing: this.installing };
  }

  progress(p) {
    this.installing = p ? { ...this.installing, ...p } : null;
    this.emit('progress', this.installing);
  }

  /** Install or update. which: ['ytdlp', 'ffmpeg'] (ffmpeg is skipped where it can't be installed). */
  async install(which = ['ytdlp', 'ffmpeg']) {
    if (this.installing) throw new Error('An install is already running.');
    const steps = which.filter((w) => w === 'ytdlp' || (w === 'ffmpeg' && isWin));
    this.installing = { step: 0, of: steps.length, name: '', phase: 'starting', received: 0, total: 0 };
    try {
      await fsp.mkdir(this.dir, { recursive: true });
      for (let i = 0; i < steps.length; i++) {
        this.progress({ step: i + 1, name: steps[i] === 'ytdlp' ? 'yt-dlp' : 'ffmpeg', phase: 'download', received: 0, total: 0 });
        if (steps[i] === 'ytdlp') await this.installYtdlp(); else await this.installFfmpeg();
      }
    } finally {
      this.cache = null;
      this.progress(null);
    }
    return this.status();
  }

  async fetchText(url) {
    const r = await fetch(url, { redirect: 'follow' });
    if (!r.ok) throw new Error(`Couldn't download ${path.basename(url)} (HTTP ${r.status})`);
    return Buffer.from(await r.arrayBuffer());
  }

  /** Stream url to file, hashing as it goes; returns the sha256 hex. */
  async fetchFile(url, file) {
    const r = await fetch(url, { redirect: 'follow' });
    if (!r.ok || !r.body) throw new Error(`Couldn't download ${path.basename(url)} (HTTP ${r.status})`);
    const total = Number(r.headers.get('content-length')) || 0;
    const hash = crypto.createHash('sha256');
    const out = fs.createWriteStream(file);
    let received = 0, last = 0;
    try {
      for await (const chunk of r.body) {
        hash.update(chunk);
        if (!out.write(chunk)) await new Promise((res) => out.once('drain', res));
        received += chunk.length;
        if (Date.now() - last > 150) { last = Date.now(); this.progress({ received, total }); }
      }
      this.progress({ received, total: total || received });
    } finally {
      await new Promise((res) => out.end(res));
    }
    return hash.digest('hex');
  }

  async installYtdlp() {
    const asset = ytdlpAsset();
    const [sums, sig] = await Promise.all([this.fetchText(YTDLP_BASE + 'SHA2-256SUMS'), this.fetchText(YTDLP_BASE + 'SHA2-256SUMS.sig')]);
    if (!verifyDetached(sums, sig)) throw new Error("yt-dlp's checksum list isn't signed by yt-dlp's release key. Nothing was installed.");
    const want = hashFromList(sums.toString('utf8'), asset);
    if (!want) throw new Error(`yt-dlp's checksum list has no entry for ${asset}.`);
    const tmp = this.ytdlpPath + '.download';
    const got = await this.fetchFile(YTDLP_BASE + asset, tmp);
    this.progress({ phase: 'verify' });
    if (got !== want) { await fsp.rm(tmp, { force: true }); throw new Error("The downloaded yt-dlp doesn't match its signed checksum. Nothing was installed."); }
    if (!isWin) await fsp.chmod(tmp, 0o755);
    await fsp.rename(tmp, this.ytdlpPath).catch(async (e) => {
      await fsp.rm(tmp, { force: true });
      throw new Error(e.code === 'EBUSY' || e.code === 'EPERM' ? 'yt-dlp is in use. Pause video downloads, then update again.' : e.message);
    });
  }

  async installFfmpeg() {
    const asset = ffmpegAsset();
    const sums = await this.fetchText(FFMPEG_BASE + 'checksums.sha256');
    const want = hashFromList(sums.toString('utf8'), asset);
    if (!want) throw new Error(`ffmpeg's checksum list has no entry for ${asset}.`);
    const zip = path.join(this.dir, asset);
    const got = await this.fetchFile(FFMPEG_BASE + asset, zip);
    this.progress({ phase: 'verify' });
    if (got !== want) { await fsp.rm(zip, { force: true }); throw new Error("The downloaded ffmpeg doesn't match its release checksum. Nothing was installed."); }
    this.progress({ phase: 'extract' });
    const staging = this.ffmpegDir + '.new';
    await fsp.rm(staging, { recursive: true, force: true });
    await fsp.mkdir(staging, { recursive: true });
    try {
      // Windows 10+ ships bsdtar, which reads zip files. Take only bin/: ffmpeg, ffprobe and their DLLs.
      const tar = path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'tar.exe');
      const members = (await run(tar, ['-tf', zip], { timeout: 120000 })).split(/\r?\n/)
        .filter((m) => /^[^/]+\/bin\/[^/]+\.(exe|dll)$/i.test(m) && !/\/ffplay\.exe$/i.test(m));
      if (!members.some((m) => /\/ffmpeg\.exe$/i.test(m))) throw new Error('The ffmpeg download has no ffmpeg.exe in it.');
      await run(tar, ['-xf', zip, '-C', staging, '--strip-components=2', ...members], { timeout: 300000 });
      await fsp.rm(this.ffmpegDir, { recursive: true, force: true }).catch((e) => {
        throw new Error(e.code === 'EBUSY' || e.code === 'EPERM' ? 'ffmpeg is in use. Pause video downloads, then update again.' : e.message);
      });
      await fsp.rename(staging, this.ffmpegDir);
    } finally {
      await fsp.rm(zip, { force: true });
      await fsp.rm(staging, { recursive: true, force: true });
    }
  }
}

module.exports = { VideoTools, hashFromList };
