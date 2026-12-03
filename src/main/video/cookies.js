'use strict';
/**
 * Browser cookies for videos behind a sign-in. The extension sends the site's cookies with a
 * video; Strata keeps them in memory, and only writes them to a cookie file (Netscape format,
 * which yt-dlp reads with --cookies) when the video turns out to need them. A download's file
 * lives in Strata's own data folder and is deleted when the download finishes or is removed.
 */
const fs = require('fs');
const fsp = fs.promises;
const crypto = require('crypto');

const clean = (v) => String(v ?? '');
const ok = (v) => !/[\t\r\n]/.test(v);

/** Cookies as sent by the extension -> a safe list (no tabs or line breaks, sane fields). */
function normalize(list) {
  if (!Array.isArray(list)) return [];
  return list.slice(0, 300).map((c) => ({
    domain: clean(c?.domain).slice(0, 255),
    hostOnly: !!c?.hostOnly,
    path: clean(c?.path || '/').slice(0, 1024) || '/',
    secure: !!c?.secure,
    httpOnly: !!c?.httpOnly,
    expires: Math.max(0, Math.floor(Number(c?.expires) || 0)),
    name: clean(c?.name).slice(0, 4096),
    value: clean(c?.value).slice(0, 8192),
  })).filter((c) => c.domain && c.name && /^[\w.-]+$/.test(c.domain.replace(/^\./, '')) && ok(c.name) && ok(c.value) && ok(c.path));
}

/** The Netscape cookie file format (the one curl, wget and yt-dlp read). */
function toNetscape(list) {
  const lines = ['# Netscape HTTP Cookie File', '# Written by Strata for yt-dlp. Deleted when the download is done.', ''];
  for (const c of list) {
    const domain = c.hostOnly ? c.domain.replace(/^\./, '') : c.domain.startsWith('.') ? c.domain : '.' + c.domain;
    lines.push([(c.httpOnly ? '#HttpOnly_' : '') + domain, c.hostOnly ? 'FALSE' : 'TRUE', c.path, c.secure ? 'TRUE' : 'FALSE', String(c.expires), c.name, c.value].join('\t'));
  }
  return lines.join('\n') + '\n';
}

async function writeCookieFile(file, list) {
  await fsp.writeFile(file, toNetscape(list), { mode: 0o600 });
  return file;
}

/** Cookies handed over with a video, kept for an hour under a random token the renderer can name. */
class CookieJar {
  constructor() { this.items = new Map(); }
  put(list, host = '') {
    const cookies = normalize(list);
    if (!cookies.length) return '';
    this.sweep();
    const token = crypto.randomBytes(12).toString('hex');
    this.items.set(token, { cookies, host, at: Date.now() });
    return token;
  }
  get(token) {
    const it = token && this.items.get(String(token));
    return it && Date.now() - it.at < 3600e3 ? it : null;
  }
  sweep() { for (const [k, v] of this.items) if (Date.now() - v.at > 3600e3) this.items.delete(k); }
}

/** Errors that a signed-in browser could get past. */
const NEEDS_SIGN_IN = /sign in|log ?in|login|logged-in|--cookies|cookies|private video|this video is private|members[- ]only|join this channel|age[- ]restricted|confirm your age|inappropriate for some users|not a bot|requires? (an? )?(account|subscription|payment|premium)|authenticat|rate-limit reached/i;

module.exports = { normalize, toNetscape, writeCookieFile, CookieJar, NEEDS_SIGN_IN };
