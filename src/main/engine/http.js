'use strict';
const http = require('http');
const https = require('https');

const agents = {
  'http:': new http.Agent({ keepAlive: true, maxSockets: 256 }),
  'https:': new https.Agent({ keepAlive: true, maxSockets: 256 }),
};

const DEFAULT_UA =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36 Strata/0.1';

/**
 * Open a GET request and resolve with the response once headers arrive,
 * following redirects. Caller owns the response stream (and must consume or destroy it).
 * Resolves { res, req, finalUrl }.
 */
function openRequest(url, { headers = {}, timeout = 30000, maxRedirects = 10, originHost } = {}) {
  return new Promise((resolve, reject) => {
    let redirects = 0;
    const origin = originHost || safeHost(url);

    const go = (current) => {
      let u;
      try { u = new URL(current); } catch { return reject(new Error('Invalid address: ' + current)); }
      const lib = u.protocol === 'https:' ? https : u.protocol === 'http:' ? http : null;
      if (!lib) return reject(new Error('Unsupported protocol ' + u.protocol));

      const h = { 'User-Agent': DEFAULT_UA, Accept: '*/*', 'Accept-Encoding': 'identity', ...headers };
      // Don't leak cookies / auth to a different host after a redirect.
      if (u.host !== origin) { delete h.Cookie; delete h.Authorization; }

      const req = lib.request(u, { method: 'GET', headers: h, agent: agents[u.protocol] }, (res) => {
        const code = res.statusCode;
        if ([301, 302, 303, 307, 308].includes(code) && res.headers.location) {
          res.resume();
          if (++redirects > maxRedirects) return reject(new Error('Too many redirects'));
          return go(new URL(res.headers.location, current).toString());
        }
        resolve({ res, req, finalUrl: current });
      });
      req.setTimeout(timeout, () => req.destroy(new Error('Connection timed out')));
      req.on('error', reject);
      req.end();
    };
    go(url);
  });
}

function safeHost(url) {
  try { return new URL(url).host; } catch { return ''; }
}

function describeHttpError(code) {
  const map = {
    401: 'Server requires a login (401)',
    403: 'Access denied (403) — the link may have expired',
    404: 'File not found on server (404)',
    410: 'File is gone from the server (410)',
    416: 'Server rejected the requested range (416)',
    429: 'Server is rate-limiting requests (429)',
    500: 'Server error (500)',
    502: 'Bad gateway (502)',
    503: 'Server unavailable (503)',
  };
  return map[code] || `Server responded with HTTP ${code}`;
}

module.exports = { openRequest, describeHttpError, DEFAULT_UA, safeHost };
