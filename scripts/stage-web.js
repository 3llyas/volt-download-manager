'use strict';
// Copies the renderer and the images it uses into web/, the folder Tauri serves and bundles.
// The renderer refers to images as ../../assets/..., so the same layout is kept:
//   web/src/renderer/*   web/assets/*
const fs = require('fs');
const path = require('path');

const root = path.join(__dirname, '..');
const out = path.join(root, 'web');

fs.rmSync(out, { recursive: true, force: true });
fs.cpSync(path.join(root, 'src', 'renderer'), path.join(out, 'src', 'renderer'), { recursive: true });
fs.mkdirSync(path.join(out, 'assets'), { recursive: true });
for (const f of ['logo-mark.svg', 'logo-wordmark.svg', 'icon.png']) {
  fs.copyFileSync(path.join(root, 'assets', f), path.join(out, 'assets', f));
}
// The page's own CSP must also let it reach Tauri's IPC endpoint (Electron doesn't need this).
const html = path.join(out, 'src', 'renderer', 'index.html');
const page = fs.readFileSync(html, 'utf8');
const csp = page.replace("img-src 'self' data:;", "img-src 'self' data:; connect-src ipc: http://ipc.localhost;");
if (csp === page) throw new Error('stage-web: the CSP in index.html changed; update the connect-src rewrite');
fs.writeFileSync(html, csp);
console.log('Staged the renderer in web/');
