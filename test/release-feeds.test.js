'use strict';
const test = require('node:test');
const assert = require('node:assert');
const fs = require('fs');
const os = require('os');
const path = require('path');
const crypto = require('crypto');
const { feeds } = require('../scripts/release-feeds');

test('release feeds: latest.json for 0.4+ and latest.yml for 0.3', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'volt-feeds-'));
  const exe = path.join(dir, 'Volt-Download-Manager-Setup-0.4.0.exe');
  const data = crypto.randomBytes(4096);
  fs.writeFileSync(exe, data);
  fs.writeFileSync(exe + '.sig', 'dW50cnVzdGVk\n');
  const date = new Date('2026-12-04T10:00:00Z');
  const f = feeds({ exe, sig: exe + '.sig', version: '0.4.0', base: 'https://github.com/o/r/releases/download/v0.4.0/', notes: ' Notes \n', date });

  const json = JSON.parse(f.json);
  assert.deepStrictEqual(json, {
    version: '0.4.0',
    notes: 'Notes',
    pub_date: '2026-12-04T10:00:00.000Z',
    platforms: { 'windows-x86_64': { signature: 'dW50cnVzdGVk', url: 'https://github.com/o/r/releases/download/v0.4.0/Volt-Download-Manager-Setup-0.4.0.exe' } },
  });

  // what electron-updater reads: the same fields electron-builder wrote for 0.3.0
  const sha512 = crypto.createHash('sha512').update(data).digest('base64');
  assert.strictEqual(f.yml, [
    'version: 0.4.0',
    'files:',
    '  - url: Volt-Download-Manager-Setup-0.4.0.exe',
    `    sha512: ${sha512}`,
    '    size: 4096',
    'path: Volt-Download-Manager-Setup-0.4.0.exe',
    `sha512: ${sha512}`,
    "releaseDate: '2026-12-04T10:00:00.000Z'",
    '',
  ].join('\n'));
  fs.rmSync(dir, { recursive: true, force: true });
});

test('release feeds: an empty signature is refused', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'volt-feeds-'));
  const exe = path.join(dir, 'setup.exe');
  fs.writeFileSync(exe, 'x');
  fs.writeFileSync(exe + '.sig', '  ');
  assert.throws(() => feeds({ exe, sig: exe + '.sig', version: '0.4.0', base: 'https://x/' }), /empty/);
  fs.rmSync(dir, { recursive: true, force: true });
});
