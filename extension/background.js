'use strict';
// Strata browser bridge. Talks to the desktop app on 127.0.0.1 only.

const DEFAULTS = { enabled: true, port: 6830, minSizeKB: 0 };
let config = { ...DEFAULTS };
let appInfo = null; // { extensions: 'zip rar …' } once the app has answered

async function loadConfig() {
  config = { ...DEFAULTS, ...(await chrome.storage.local.get(Object.keys(DEFAULTS))) };
}
chrome.storage.onChanged.addListener(() => loadConfig().then(ping));

const base = () => `http://127.0.0.1:${config.port}`;
// Chrome/Edge send no Origin on this extension's GETs, so Strata checks this header instead.
const STRATA = { 'X-Strata-Extension': '1' };

async function ping() {
  try {
    const r = await fetch(base() + '/ping', { cache: 'no-store', headers: STRATA });
    appInfo = r.ok ? await r.json() : null;
  } catch { appInfo = null; }
  chrome.action.setBadgeText({ text: appInfo ? '' : '!' });
  chrome.action.setBadgeBackgroundColor({ color: '#d1242f' });
  return appInfo;
}

async function cookiesFor(url) {
  try {
    const list = await chrome.cookies.getAll({ url });
    return list.map((c) => `${c.name}=${c.value}`).join('; ');
  } catch { return ''; }
}

async function send(items) {
  const payload = await Promise.all(items.map(async (it) => ({ ...it, cookies: await cookiesFor(it.url), userAgent: navigator.userAgent })));
  const r = await fetch(base() + '/add', {
    method: 'POST',
    headers: { ...STRATA, 'Content-Type': 'application/json' },
    body: JSON.stringify({ items: payload }),
  });
  if (!r.ok) throw new Error('Strata refused the request (' + r.status + ')');
}

// The site's cookies in full (domain, path, expiry…), for yt-dlp's cookie file. Strata uses them
// only if the video turns out to need a sign-in (members-only, age-restricted, private…).
async function cookieListFor(url) {
  try {
    const list = await chrome.cookies.getAll({ url });
    return list.slice(0, 300).map((c) => ({
      domain: c.domain, hostOnly: !!c.hostOnly, path: c.path || '/', secure: !!c.secure, httpOnly: !!c.httpOnly,
      expires: c.session ? 0 : Math.floor(c.expirationDate || 0), name: c.name, value: c.value,
    }));
  } catch { return []; }
}

// A page with a video on it: Strata reads it with yt-dlp and asks which quality to save.
// media: the address the page's <video> plays from, if it is a plain file (a fallback for sites
// yt-dlp doesn't know).
async function sendVideo(url, title = '', media = '') {
  if (!/^https?:/i.test(url || '')) throw new Error('Not a web page');
  const r = await fetch(base() + '/video', {
    method: 'POST',
    headers: { ...STRATA, 'Content-Type': 'application/json' },
    body: JSON.stringify({ url, title, media: /^https?:/i.test(media || '') ? media : '', cookies: await cookieListFor(url) }),
  });
  if (!r.ok) throw new Error('Strata refused the request (' + r.status + ')');
}

function wanted(url, filename) {
  if (!appInfo || !config.enabled) return false;
  if (!/^https?:/i.test(url)) return false; // blob:, data:, file: stay in the browser
  const exts = String(appInfo.extensions || '').toLowerCase().split(/\s+/).filter(Boolean);
  const name = (filename || new URL(url).pathname).toLowerCase();
  const ext = name.includes('.') ? name.split('.').pop() : '';
  return exts.includes(ext);
}

// Catch browser downloads, cancel them, and hand them to Strata.
chrome.downloads.onCreated.addListener(async (item) => {
  if (item.state !== 'in_progress' || item.byExtensionId === chrome.runtime.id) return;
  await loadConfig();
  if (!appInfo) await ping();
  const url = item.finalUrl || item.url;
  if (!wanted(url, item.filename)) return;
  if (config.minSizeKB && item.totalBytes > 0 && item.totalBytes < config.minSizeKB * 1024) return;
  try {
    await send([{ url, referrer: item.referrer || '', filename: item.filename ? item.filename.split(/[\\/]/).pop() : undefined }]);
    await chrome.downloads.cancel(item.id).catch(() => {});
    await chrome.downloads.erase({ id: item.id }).catch(() => {});
  } catch {
    // app went away: let the browser keep the download
  }
});

// Right-click menus
chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.create({ id: 'strata-link', title: 'Download with Strata', contexts: ['link', 'image', 'audio'] });
  chrome.contextMenus.create({ id: 'strata-video', title: 'Download video with Strata', contexts: ['page', 'video', 'link', 'frame'] });
  chrome.contextMenus.create({ id: 'strata-all', title: 'Download all links with Strata', contexts: ['page'] });
});

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  await loadConfig();
  try {
    if (info.menuItemId === 'strata-video') {
      // a link to a video page, an embedded player's frame, or the page itself
      const url = info.linkUrl || info.frameUrl || info.pageUrl;
      await sendVideo(url, info.linkUrl || info.frameUrl ? '' : tab?.title || '');
    } else if (info.menuItemId === 'strata-link') {
      const url = info.linkUrl || info.srcUrl;
      if (url) await send([{ url, referrer: info.pageUrl || '' }]);
    } else if (info.menuItemId === 'strata-all' && tab?.id) {
      const [{ result }] = await chrome.scripting.executeScript({
        target: { tabId: tab.id },
        func: () => [...new Set([...document.querySelectorAll('a[href]')].map((a) => a.href).filter((h) => /^https?:/i.test(h)))],
      });
      if (result?.length) await send(result.slice(0, 500).map((url) => ({ url, referrer: tab.url })));
    }
  } catch {
    chrome.action.setBadgeText({ text: '!' });
  }
});

loadConfig().then(ping);
chrome.runtime.onStartup.addListener(() => loadConfig().then(ping));
chrome.runtime.onMessage.addListener((msg, _s, reply) => {
  if (msg === 'status') { ping().then((i) => reply({ connected: !!i, info: i, config })); return true; }
  if (msg?.type === 'video') { loadConfig().then(() => sendVideo(msg.url, msg.title, msg.media)).then(() => reply({ ok: true }), (e) => reply({ ok: false, error: e.message })); return true; }
  return false;
});
