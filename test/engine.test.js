'use strict';
const test = require('node:test');
const assert = require('node:assert');
const http = require('http');
const fs = require('fs');
const os = require('os');
const path = require('path');
const crypto = require('crypto');
const { DownloadManager } = require('../src/main/engine/manager');

const SIZE = 12 * 1024 * 1024 + 12345;
const BODY = crypto.randomBytes(SIZE);
const HASH = crypto.createHash('sha256').update(BODY).digest('hex');
let requests = 0;

// Range-capable server that streams slowly-ish and can drop connections.
function makeServer({ ranges = true, flaky = false, refuseFrom = -1, refuseCount = 0, chunkDelayMs = 0 } = {}) {
  let refused = 0;
  return http.createServer((req, res) => {
    requests++;
    if (req.url.startsWith('/redirect')) { res.writeHead(302, { Location: '/file.bin' }); return res.end(); }
    if (req.url.startsWith('/missing')) { res.writeHead(404); return res.end(); }
    let start = 0, end = SIZE - 1, code = 200;
    const m = ranges && /bytes=(\d+)-(\d*)/.exec(req.headers.range || '');
    if (m) { start = +m[1]; end = m[2] ? Math.min(+m[2], SIZE - 1) : SIZE - 1; code = 206; }
    const headers = { 'Content-Length': end - start + 1, 'Content-Type': 'application/octet-stream', 'Content-Disposition': 'attachment; filename="sample archive.zip"' };
    // refuse the first few requests for one part of the file (like a mirror that rejects extra connections)
    if (refuseFrom >= 0 && start >= refuseFrom && start < refuseFrom + SIZE / 4 && refused < refuseCount) { refused++; return req.socket.destroy(); }
    if (code === 206) headers['Content-Range'] = `bytes ${start}-${end}/${SIZE}`;
    if (ranges) headers['Accept-Ranges'] = 'bytes';
    res.writeHead(code, headers);
    let pos = start, sent = 0;
    const pump = () => {
      while (pos <= end) {
        const n = Math.min(64 * 1024, end - pos + 1);
        if (flaky && sent > 2 * 1024 * 1024 && Math.random() < 0.05) return res.destroy();
        const ok = res.write(BODY.subarray(pos, pos + n));
        pos += n; sent += n;
        if (chunkDelayMs) return setTimeout(pump, chunkDelayMs);
        if (!ok) return res.once('drain', () => setTimeout(pump, 2));
      }
      res.end();
    };
    pump();
  });
}

async function withServer(opts, fn) {
  const srv = makeServer(opts);
  await new Promise((r) => srv.listen(0, '127.0.0.1', r));
  try { return await fn(`http://127.0.0.1:${srv.address().port}`); } finally { srv.closeAllConnections(); srv.close(); }
}

async function newManager() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'strata-test-'));
  const m = new DownloadManager(path.join(dir, 'store.json'));
  await m.load();
  m.setSettings({ downloadRoot: dir, useCategoryFolders: false });
  return { m, dir };
}

function waitFor(m, id, status, ms = 30000) {
  return new Promise((resolve, reject) => {
    const t = setTimeout(() => reject(new Error('timeout waiting for ' + status + ' (now ' + m.get(id)?.status + ')')), ms);
    const check = () => { const d = m.get(id); if (d && d.status === status) { clearTimeout(t); resolve(d); } else if (d && d.status === 'error' && status !== 'error') { clearTimeout(t); reject(new Error(d.error)); } };
    m.on('updates', check);
    check();
  });
}

const sha = (p) => crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex');

test('inspect reads name, size and resume support (following redirects)', async () => {
  await withServer({}, async (base) => {
    const { m } = await newManager();
    const info = await m.inspect({ url: base + '/redirect' });
    assert.equal(info.filename, 'sample archive.zip');
    assert.equal(info.size, SIZE);
    assert.equal(info.resumable, true);
    assert.equal(info.category, 'compressed');
    await m.shutdown();
  });
});

test('segmented download produces an identical file', async () => {
  await withServer({}, async (base) => {
    const { m } = await newManager();
    const s = m.add({ url: base + '/file.bin', filename: 'a.bin' });
    const d = await waitFor(m, s.id, 'completed');
    assert.ok(d.segments.length >= 4, 'used several segments: ' + d.segments.length);
    assert.equal(sha(d.finalPath), HASH);
    await m.shutdown();
  });
});

test('pause then resume continues where it left off', async () => {
  await withServer({}, async (base) => {
    const { m } = await newManager();
    m.setSettings({ speedLimitEnabled: true, speedLimit: 4096 });
    const s = m.add({ url: base + '/file.bin', filename: 'b.bin' });
    await waitFor(m, s.id, 'downloading');
    await new Promise((r) => setTimeout(r, 900));
    m.pause([s.id]);
    const d = await waitFor(m, s.id, 'paused');
    const got = d.downloaded;
    assert.ok(got > 0 && got < SIZE, 'partial: ' + got);
    m.setSettings({ speedLimitEnabled: false });
    requests = 0;
    m.start([s.id]);
    await waitFor(m, s.id, 'completed');
    assert.equal(sha(d.finalPath), HASH);
    await m.shutdown();
  });
});

test('survives dropped connections', async () => {
  await withServer({ flaky: true }, async (base) => {
    const { m } = await newManager();
    const s = m.add({ url: base + '/file.bin', filename: 'c.bin' });
    const d = await waitFor(m, s.id, 'completed', 60000);
    assert.equal(sha(d.finalPath), HASH);
    await m.shutdown();
  });
});

test('a connection that keeps failing drops out without failing the download', async () => {
  const { retry } = require('../src/main/engine/download');
  const saved = { ...retry };
  Object.assign(retry, { baseMs: 1, maxMs: 5 });
  try {
    // The three connections planned in this quarter are refused until they exhaust their
    // retries (3 x 9 attempts). The rest stream slowly enough that this happens first; they must
    // carry on, then pick up the orphaned range once the server accepts it again.
    await withServer({ refuseFrom: Math.floor(SIZE / 2), refuseCount: 27, chunkDelayMs: 15 }, async (base) => {
      const { m } = await newManager();
      const s = m.add({ url: base + '/file.bin', filename: 'f.bin' });
      const d = await waitFor(m, s.id, 'completed', 60000);
      assert.equal(sha(d.finalPath), HASH);
      await m.shutdown();
    });
  } finally { Object.assign(retry, saved); }
});

test('server without range support falls back to one connection', async () => {
  await withServer({ ranges: false }, async (base) => {
    const { m } = await newManager();
    const s = m.add({ url: base + '/file.bin', filename: 'd.bin' });
    const d = await waitFor(m, s.id, 'completed');
    assert.equal(d.resumable, false);
    assert.equal(d.segments.length, 1);
    assert.equal(sha(d.finalPath), HASH);
    await m.shutdown();
  });
});

test('404 surfaces a readable error', async () => {
  await withServer({}, async (base) => {
    const { m } = await newManager();
    const s = m.add({ url: base + '/missing', filename: 'e.bin' });
    const d = await waitFor(m, s.id, 'error');
    assert.match(d.error, /404/);
    await m.shutdown();
  });
});

test('queue runs downloads with the concurrency limit and persists state', async () => {
  await withServer({}, async (base) => {
    const { m, dir } = await newManager();
    m.setSettings({ maxConcurrent: 2 });
    const ids = [1, 2, 3].map((i) => m.add({ url: base + '/file.bin', filename: `q${i}.bin`, queue: true }).id);
    let maxActive = 0;
    m.on('updates', () => { maxActive = Math.max(maxActive, [...m.downloads.values()].filter((d) => d.active).length); });
    const finished = new Promise((r) => m.once('queue-finished', r));
    m.startQueue();
    await finished;
    assert.ok(maxActive <= 2, 'max active ' + maxActive);
    for (const id of ids) assert.equal(sha(m.get(id).finalPath), HASH);
    await m.shutdown();
    const store = JSON.parse(fs.readFileSync(path.join(dir, 'store.json'), 'utf8'));
    assert.equal(store.downloads.length, 3);
  });
});

test('a remembered category folder wins over the default, and forgetting it restores the default', async () => {
  const { m, dir } = await newManager();
  m.setSettings({ useCategoryFolders: true });
  const own = path.join(dir, 'Games');
  assert.strictEqual(m.folderFor('compressed'), path.join(dir, 'Compressed'));
  m.setSettings({ categoryDirs: { compressed: own } });
  assert.strictEqual(m.folderFor('compressed'), own);
  assert.strictEqual(m.folderFor('video'), path.join(dir, 'Video'), 'other categories keep their default');
  m.setSettings({ categoryDirs: { compressed: '' } });
  assert.strictEqual(m.folderFor('compressed'), path.join(dir, 'Compressed'));
  await m.shutdown();
});
