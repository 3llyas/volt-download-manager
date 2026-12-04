'use strict';
/**
 * Writes the two update feeds a release carries, next to its setup .exe:
 *   latest.json  for Volt 0.4 and later (tauri-plugin-updater): the installer's URL and its
 *                minisign signature (the .sig `tauri build` writes with TAURI_SIGNING_PRIVATE_KEY)
 *   latest.yml   for Volt 0.3 (electron-updater): the installer's sha512 and size, so 0.3 copies
 *                update themselves once to this version, and the new updater takes over from there
 *
 * node scripts/release-feeds.js --exe <setup.exe> --sig <setup.exe.sig> --version 0.4.0
 *   --base https://github.com/<owner>/<repo>/releases/download/v0.4.0 [--notes <file>] [--out <dir>]
 */
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');

function args(argv) {
  const o = {};
  for (let i = 0; i < argv.length; i += 2) {
    if (!argv[i].startsWith('--')) throw new Error(`Unexpected argument: ${argv[i]}`);
    o[argv[i].slice(2)] = argv[i + 1];
  }
  for (const k of ['exe', 'sig', 'version', 'base']) if (!o[k]) throw new Error(`--${k} is required`);
  return o;
}

function feeds({ exe, sig, version, base, notes = '', date = new Date() }) {
  const name = path.basename(exe);
  const bytes = fs.readFileSync(exe);
  const sha512 = crypto.createHash('sha512').update(bytes).digest('base64');
  const signature = fs.readFileSync(sig, 'utf8').trim();
  if (!signature) throw new Error(`${sig} is empty`);
  const url = `${base.replace(/\/+$/, '')}/${encodeURIComponent(name)}`;
  const json = {
    version,
    notes: notes.trim(),
    pub_date: date.toISOString(),
    platforms: { 'windows-x86_64': { signature, url } },
  };
  const yml = [
    `version: ${version}`,
    'files:',
    `  - url: ${name}`,
    `    sha512: ${sha512}`,
    `    size: ${bytes.length}`,
    `path: ${name}`,
    `sha512: ${sha512}`,
    `releaseDate: '${date.toISOString()}'`,
    '',
  ].join('\n');
  return { json: JSON.stringify(json, null, 2) + '\n', yml };
}

if (require.main === module) {
  const o = args(process.argv.slice(2));
  const notes = o.notes && fs.existsSync(o.notes) ? fs.readFileSync(o.notes, 'utf8') : '';
  const out = o.out || path.dirname(o.exe);
  const f = feeds({ ...o, notes });
  fs.writeFileSync(path.join(out, 'latest.json'), f.json);
  fs.writeFileSync(path.join(out, 'latest.yml'), f.yml);
  console.log(`Wrote latest.json and latest.yml to ${out}`);
}

module.exports = { feeds };
