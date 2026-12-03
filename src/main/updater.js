'use strict';
/**
 * Strata updating itself from its GitHub Releases (electron-updater). New versions download in
 * the background; the user picks when to restart, or the update installs the next time Strata quits.
 *
 * Updates are on only when the build knows where its releases live: electron-builder writes
 * resources/app-update.yml from package.json's build.publish. A dev run can test against any
 * folder of releases with STRATA_UPDATE_URL=http://127.0.0.1:port/ (a generic feed).
 */
const fs = require('fs');
const path = require('path');
const { EventEmitter } = require('events');
const { app } = require('electron');

const DAY = 24 * 3600e3;

class Updater extends EventEmitter {
  constructor() {
    super();
    this.state = { state: 'off', current: app.getVersion() };
    this.au = null;
    this.timer = null;
  }

  /** Whether this build can update itself at all. */
  get available() { return !!this.au; }

  init({ auto = true } = {}) {
    const testUrl = !app.isPackaged && process.env.STRATA_UPDATE_URL;
    const configured = app.isPackaged ? fs.existsSync(path.join(process.resourcesPath, 'app-update.yml')) : !!testUrl;
    if (!configured) return this.set({ state: 'off' });
    const { autoUpdater } = require('electron-updater');
    this.au = autoUpdater;
    autoUpdater.logger = null;
    autoUpdater.autoDownload = true;
    autoUpdater.autoInstallOnAppQuit = true;
    if (testUrl) {
      // what app-update.yml would say in a packaged build (the download step reads it too)
      const yml = path.join(app.getPath('temp'), 'strata-dev-app-update.yml');
      fs.writeFileSync(yml, `provider: generic\nurl: ${JSON.stringify(testUrl)}\nupdaterCacheDirName: strata-updater-dev\n`);
      autoUpdater.forceDevUpdateConfig = true;
      autoUpdater.updateConfigPath = yml;
    }
    autoUpdater.on('checking-for-update', () => this.set({ state: 'checking' }));
    autoUpdater.on('update-not-available', () => this.set({ state: 'none', checkedAt: Date.now() }));
    autoUpdater.on('update-available', (info) => this.set({ state: 'downloading', version: info.version, notes: notesOf(info), percent: 0, checkedAt: Date.now() }));
    autoUpdater.on('download-progress', (p) => this.set({ state: 'downloading', percent: Math.floor(p.percent || 0), bytesPerSecond: p.bytesPerSecond || 0 }));
    autoUpdater.on('update-downloaded', (info) => this.set({ state: 'ready', version: info.version, notes: notesOf(info) || this.state.notes, percent: 100 }));
    autoUpdater.on('error', (err) => this.set({ state: 'error', error: friendly(err) }));
    this.set({ state: 'idle' });
    this.setAuto(auto);
  }

  /** Check shortly after start, then every six hours, while automatic updates are on. */
  setAuto(on) {
    clearInterval(this.timer); clearTimeout(this.first);
    this.timer = null;
    if (!this.au || !on) return;
    this.first = setTimeout(() => this.check(), 20000);
    this.timer = setInterval(() => this.check(), DAY / 4);
  }

  async check() {
    if (!this.au) return this.state;
    if (['checking', 'downloading', 'ready'].includes(this.state.state)) return this.state;
    try { await this.au.checkForUpdates(); } catch (err) { this.set({ state: 'error', error: friendly(err) }); }
    return this.state;
  }

  /** Quit and run the downloaded installer silently, then start Strata again. */
  install() {
    if (this.state.state !== 'ready') throw new Error('No update is ready to install yet.');
    this.emit('installing');
    setImmediate(() => this.au.quitAndInstall(true, true));
  }

  set(patch) {
    this.state = { current: app.getVersion(), ...(patch.state === 'checking' ? { ...this.state, error: '' } : this.state), ...patch };
    this.emit('state', this.state);
    return this.state;
  }
}

function notesOf(info) {
  const n = info?.releaseNotes;
  const text = Array.isArray(n) ? n.map((x) => x.note).join('\n') : String(n || '');
  // GitHub gives HTML: keep it as plain text
  return text.replace(/<br\s*\/?>/gi, '\n').replace(/<\/(p|li|h\d)>/gi, '\n').replace(/<[^>]+>/g, '').replace(/&amp;/g, '&').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/\n{3,}/g, '\n\n').trim().slice(0, 2000);
}

function friendly(err) {
  const m = String(err?.message || err || '');
  if (/ENOTFOUND|ECONNREFUSED|ETIMEDOUT|ECONNRESET|net::ERR_/i.test(m)) return "Couldn't reach the update server. Check the connection and try again.";
  if (/404|Cannot find latest|No published versions|Unable to find latest version/i.test(m)) return 'No release has been published yet.';
  if (/sha512 checksum mismatch/i.test(m)) return 'The downloaded update was damaged. Strata will try again later.';
  return m.split('\n')[0].slice(0, 300) || 'The update check failed.';
}

module.exports = { Updater, friendly };
