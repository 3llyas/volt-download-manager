'use strict';
const test = require('node:test');
const assert = require('node:assert');
const { startBridge } = require('../src/main/bridge');

test('bridge accepts the extension only (by origin or header), and JSON only', async () => {
  const added = [];
  const batches = [];
  const b = await startBridge({ port: 46831, onAdd: (o) => added.push(o), onBatch: (u) => batches.push(u), onPing: () => ({ app: 'strata' }) });
  const url = 'http://127.0.0.1:46831';
  try {
    // a web page (or no origin) is refused
    assert.equal((await fetch(url + '/ping', { headers: { Origin: 'https://evil.example' } })).status, 403);
    assert.equal((await fetch(url + '/ping')).status, 403);
    // the extension header doesn't help a web origin (its preflight is refused, and so is the request)
    assert.equal((await fetch(url + '/ping', { headers: { Origin: 'https://evil.example', 'X-Strata-Extension': '1' } })).status, 403);
    assert.equal((await fetch(url + '/ping', { method: 'OPTIONS', headers: { Origin: 'https://evil.example', 'Access-Control-Request-Headers': 'x-strata-extension' } })).status, 403);
    // Chrome/Edge send no Origin on a privileged extension GET: the extension header is accepted
    const bare = await fetch(url + '/ping', { headers: { 'X-Strata-Extension': '1' } });
    assert.equal(bare.status, 200);
    assert.equal(bare.headers.get('access-control-allow-origin'), null);
    assert.equal((await fetch(url + '/ping', { method: 'OPTIONS', headers: { 'Access-Control-Request-Headers': 'x-strata-extension' } })).status, 204);
    // a simple text/plain POST (no CORS preflight) is refused even with an extension origin
    const plain = await fetch(url + '/add', { method: 'POST', headers: { Origin: 'chrome-extension://abc', 'Content-Type': 'text/plain' }, body: '{"url":"https://x.y/a.zip"}' });
    assert.equal(plain.status, 415);
    // the extension can ping and add
    const ping = await fetch(url + '/ping', { headers: { Origin: 'chrome-extension://abc' } });
    assert.equal(ping.status, 200);
    assert.equal(ping.headers.get('access-control-allow-origin'), 'chrome-extension://abc');
    const ok = await fetch(url + '/add', { method: 'POST', headers: { Origin: 'chrome-extension://abc', 'Content-Type': 'application/json' }, body: JSON.stringify({ items: [{ url: 'https://x.y/a.zip', referrer: 'https://x.y/' }, { url: 'javascript:alert(1)' }] }) });
    assert.equal(ok.status, 200);
    assert.equal(added.length, 1);
    assert.equal(added[0].url, 'https://x.y/a.zip');
    // several links go to the batch dialog
    await fetch(url + '/add', { method: 'POST', headers: { Origin: 'moz-extension://abc', 'Content-Type': 'application/json' }, body: JSON.stringify({ items: [{ url: 'https://x.y/1.zip' }, { url: 'https://x.y/2.zip' }] }) });
    assert.deepEqual(batches[0], ['https://x.y/1.zip', 'https://x.y/2.zip']);
    // ...and so is a header-only add
    const bareAdd = await fetch(url + '/add', { method: 'POST', headers: { 'X-Strata-Extension': '1', 'Content-Type': 'application/json' }, body: JSON.stringify({ url: 'https://x.y/b.zip' }) });
    assert.equal(bareAdd.status, 200);
    assert.equal(added.at(-1).url, 'https://x.y/b.zip');
  } finally { await b.close(); }
});
