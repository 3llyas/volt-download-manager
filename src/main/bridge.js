'use strict';
const http = require('http');

/**
 * Local HTTP endpoint the browser extension talks to (127.0.0.1 only).
 *
 * Web pages must not be able to push downloads into Strata, so a request is accepted only if
 *  - it carries an Origin of chrome-extension:// or moz-extension:// (browsers set Origin
 *    themselves; pages cannot forge it), or
 *  - it has no Origin at all but carries the X-Strata-Extension header. An extension with host
 *    permissions fetches as a privileged client, so Chrome/Edge send no Origin on its GETs. A web
 *    page can't add that header without a CORS preflight, and preflights from web origins are
 *    refused here.
 * POST bodies must also be application/json, which likewise forces a preflight from web pages.
 */
function startBridge({ port, onAdd, onBatch, onPing, onVideo }) {
  const extensionOrigin = (origin) => /^(chrome|moz|safari-web)-extension:\/\//.test(origin || '');
  const allowed = (req) => {
    const origin = req.headers.origin;
    if (origin) return extensionOrigin(origin);
    // no Origin: only a privileged client (the extension, or a local program) sends that.
    // A preflight lists the header's name instead of sending it.
    if (req.method === 'OPTIONS') return /(^|,)\s*x-strata-extension\s*(,|$)/i.test(req.headers['access-control-request-headers'] || '');
    return req.headers['x-strata-extension'] === '1';
  };

  const server = http.createServer((req, res) => {
    const origin = req.headers.origin;
    if (!allowed(req)) { res.writeHead(403); return res.end(); }
    const cors = {
      ...(origin ? { 'Access-Control-Allow-Origin': origin } : {}),
      'Access-Control-Allow-Methods': 'GET, POST',
      'Access-Control-Allow-Headers': 'Content-Type, X-Strata-Extension',
    };
    if (req.method === 'OPTIONS') { res.writeHead(204, cors); return res.end(); }

    if (req.method === 'GET' && req.url === '/ping') {
      res.writeHead(200, { ...cors, 'Content-Type': 'application/json' });
      return res.end(JSON.stringify(onPing()));
    }

    if (req.method === 'POST' && req.url === '/video') {
      if (!/^application\/json/.test(req.headers['content-type'] || '')) { res.writeHead(415, cors); return res.end(); }
      let body = '';
      req.on('data', (c) => { body += c; if (body.length > 1024 * 1024) req.destroy(); });
      req.on('end', () => {
        try {
          const j = JSON.parse(body);
          if (!/^https?:\/\//i.test(j?.url || '')) throw new Error('bad url');
          onVideo?.({
            url: String(j.url),
            title: j.title ? String(j.title).slice(0, 300) : '',
            media: /^https?:\/\//i.test(j.media || '') ? String(j.media) : '',
            cookies: Array.isArray(j.cookies) ? j.cookies : [], // the site's cookies, for videos behind a sign-in
          });
          res.writeHead(200, { ...cors, 'Content-Type': 'application/json' });
          res.end('{"ok":true}');
        } catch {
          res.writeHead(400, cors); res.end();
        }
      });
      return;
    }

    if (req.method === 'POST' && req.url === '/add') {
      if (!/^application\/json/.test(req.headers['content-type'] || '')) { res.writeHead(415, cors); return res.end(); }
      let body = '';
      req.on('data', (c) => { body += c; if (body.length > 256 * 1024) req.destroy(); });
      req.on('end', () => {
        try {
          const j = JSON.parse(body);
          const items = (Array.isArray(j.items) ? j.items : [j]).filter((it) => /^https?:\/\//i.test(it?.url || '')).slice(0, 500);
          if (items.length > 1 && onBatch) onBatch(items.map((it) => String(it.url)));
          else for (const it of items) {
            onAdd({
              url: String(it.url),
              referrer: String(it.referrer || ''),
              cookies: String(it.cookies || ''),
              userAgent: String(it.userAgent || ''),
              filename: it.filename ? String(it.filename) : undefined,
            });
          }
          res.writeHead(200, { ...cors, 'Content-Type': 'application/json' });
          res.end('{"ok":true}');
        } catch {
          res.writeHead(400, cors); res.end();
        }
      });
      return;
    }
    res.writeHead(404, cors); res.end();
  });

  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(port, '127.0.0.1', () => resolve({
      port,
      close: () => new Promise((r) => { server.closeAllConnections?.(); server.close(() => r()); }),
    }));
  });
}

module.exports = { startBridge };
