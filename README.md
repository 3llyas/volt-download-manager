# Volt Download Manager

A fast, segmented download manager with the classic IDM / MDM layout and a cleaner, more modern
interaction layer. Since 0.4 it's built with [Tauri 2](https://tauri.app): the download engine,
the browser bridge and the video downloads are written in Rust, and the interface runs in
Windows' own WebView2. The installer is under 3 MB, down from 122 MB for the Electron build
(0.3).

![brand](assets/logo-wordmark.svg)

## Download

Get the latest `Volt-Download-Manager-Setup-<version>.exe` from
[Releases](https://github.com/3llyas/volt-download-manager/releases/latest). It installs for the
current user (no administrator rights needed) into `%LOCALAPPDATA%\Volt Download Manager`, and
Volt keeps itself up to date from there.

The installer isn't code-signed yet, so Windows SmartScreen may warn on first install
(**More info › Run anyway**). Updates are signed with Volt's own update key, and Volt
refuses an update without a valid signature.

## Features

- **Multi-connection downloads.** Up to 32 connections per file, 8 by default. When a connection
  finishes early, it splits the largest remaining segment in half and takes the second half, so
  every connection stays busy until the last byte.
- **Pause and resume**, including after a restart. Progress is kept per segment in
  `volt-store.json`.
- **Retries** with back-off for dropped connections, plus **Refresh download address** for expired
  links. Progress is kept when the address changes, as long as the file size matches.
- **Servers without resume support** fall back to a single connection automatically.
- **Categories:** Compressed, Documents, Music, Programs, Video and Images, each with its own folder.
  The tree has All / Unfinished / Finished / Queues branches.
- **Main queue:** a concurrency limit and Download Later. The **Scheduler** handles start and stop
  times, days of the week, and exit or shut down when the queue is done.
- **Speed limiter:** a global limit (toolbar toggle with presets) plus a per-file limit.
- **Browser integration** through an MV3 extension (Chrome, Edge, Brave, Opera, Vivaldi). It
  catches downloads by file type, passes cookies and the referrer, and adds "Download with Volt"
  and "Download all links with Volt" to the right-click menu.
- **Video downloads** from YouTube and 1,000+ other sites through
  [yt-dlp](https://github.com/yt-dlp/yt-dlp), with ffmpeg joining the separate video and audio
  streams into one file. Volt lists each quality the page offers (up to 4K, plus audio-only M4A
  and MP3), and the download then runs as a normal row: pause, resume, queue and speed limit.
  On first use Volt downloads three helpers (about 144 MB) into its own folder and checks each one
  before it runs:
  - yt-dlp: its checksum list must carry a valid signature from yt-dlp's release key (pinned in
    `src-tauri/src/video/pgp.rs`).
  - ffmpeg: must match its release's SHA-256 list.
  - [Deno](https://deno.com): must match its release checksum. yt-dlp needs a JavaScript runtime
    to read YouTube's player, and runs that code in Deno's sandbox.

  Paste a video page link, use Add URL › **Get video**, or right-click a page or video in the
  browser › **Download video with Volt**. Options › Video updates the helpers.
- **Playlists:** send a playlist link (or a video link that is part of one, then **Get the whole
  playlist**) and pick a quality ceiling and which videos to save. They go to one folder,
  numbered in playlist order, and download through the queue. Each file is tagged with the
  playlist as its album (track *n*/total, album artist, cover art), and Volt writes
  `folder.jpg` and a `<playlist>.m3u8`, so music and video players show them as one album or list.
- **Download video button:** hover over a video on any page and a **Download video** button appears
  in its top-right corner (it follows fullscreen too). One click sends the page to Volt. The
  extension popup can switch it off.
- **Videos behind a sign-in** (members-only, age-restricted, private Instagram and so on): when a
  video is sent from the browser, the extension passes along your cookies for that site. Volt
  first tries without them and uses them only if the site asks for a sign-in. They are kept in
  memory for an hour, and for a download that needs them, written to a file only that download
  reads, deleted when it finishes or is removed.
- **Subtitles and chapters:** pick a subtitle language (the site's own, or its automatic captions)
  and Volt embeds it in the MP4/MKV, or saves it as a separate `.srt`. Chapters are always
  embedded, so players show them as chapter marks.
- **Torrents:** magnet links and `.torrent` files, through
  [librqbit](https://github.com/ikatson/rqbit). Paste a magnet link (or put it in Add URL), drop
  a `.torrent` file on the window, or use Tasks › **Open torrent file…** (Ctrl+O). `Volt.exe "magnet:?…"` and
  `Volt.exe file.torrent` work too, and the clipboard watcher offers magnet links. Volt reads the
  torrent first and lists its files, so you can tick only the ones you want, then the torrent runs
  as a normal row: pause, resume (Volt checks what is already on disk and carries on from there),
  queue, the global speed limit and a per-torrent one. The progress window shows each file as a
  band, plus peers and upload speed. A torrent with several files goes in a folder of its own.
  Volt keeps a copy of each `.torrent` in `%APPDATA%\Volt Download Manager\torrents` and stops
  sharing a torrent once it has finished (no seeding afterwards). Volt downloads from peers only,
  not from HTTP web seeds, so a torrent with few peers that leans on web seeds (such as the
  Internet Archive's) is slow.
- **Updates itself** from this repo's GitHub Releases: a new version downloads in the background,
  and Volt offers **Restart now** (or installs it the next time it quits). Downloads that were
  running pick up again after the restart. Help › Check for updates, or switch it off in
  Options › General.
- **Clipboard watching** (optional), **batch downloads** from the clipboard, and drag-and-drop links.
- One Volt at a time: `Volt.exe <url>` (or `--add <url>`) hands the link to the running Volt.
- Tray icon, taskbar progress, a completion notification, and sleep blocking while downloading.
- Light and dark themes, plus Compact (24 px) and Comfortable (30 px) rows.

## Coming from Volt 0.3

0.3 (Electron) updates itself to 0.4 like any other update, or you can run the 0.4 installer over
it. The installer removes the Electron copy first, then installs the new one. Your download list,
settings and video helpers stay where they were (`%APPDATA%\Volt Download Manager`), and
unfinished downloads carry on.

Chrome remembers the folder the extension was loaded from, so the installer leaves the extension
in 0.3's folder (`%LOCALAPPDATA%\Programs\Volt\resources\app.asar.unpacked\extension`) and keeps
it up to date there. You don't need to load it again. Uninstalling Volt removes that folder.

## Coming from Strata

Volt was called Strata up to 0.2.0. Volt installs beside it rather than over it. On first start it
copies Strata's download list, settings and video helpers from `%APPDATA%\Strata`, and unfinished
downloads carry on from their `.strata-part` files. Then uninstall Strata, and load the browser
extension again from Volt's `extension` folder (it now talks to Volt).

## Install the browser extension

**Help › Browser integration › Open extension folder** in the app opens the extension's folder.
In a new install it's `%LOCALAPPDATA%\Volt Download Manager\extension`. In this repository it's
`extension/`.

**Chrome / Edge / Brave / Opera / Vivaldi**

1. Open `chrome://extensions` (Edge: `edge://extensions`) and switch on **Developer mode**.
2. Click **Load unpacked** and choose the extension folder.
3. Pin the Volt icon. A red **!** badge means it can't reach the app.

**Firefox** (121 or later)

- To try it: open `about:debugging#/runtime/this-firefox`, click **Load Temporary Add-on…** and pick
  `manifest.json` in the extension folder. Firefox removes it when it closes.
- To keep it: Firefox only installs signed add-ons for good. Zip the *contents* of the extension
  folder, upload it to addons.mozilla.org as an **unlisted** (self-distributed) add-on, and install
  the signed `.xpi` it gives back. Signing is free and automatic.
- In `about:addons` › Volt › Permissions, make sure access to all websites is on, so the
  extension can pass cookies to Volt.

The app listens on `127.0.0.1:6830`. You can change the port in Options › Browser and in the
extension popup. It only accepts requests from browser-extension origins, and only as JSON, so
ordinary web pages can't push downloads into it.

## Keyboard

| | |
|---|---|
| Ctrl+N | Add URL |
| Ctrl+O | Open torrent file |
| Ctrl+V | Paste link(s) from the clipboard |
| Ctrl+B | Batch download from the clipboard |
| Ctrl+F | Search |
| Ctrl+, | Options |
| Enter / double-click | Open the file, or show progress |
| Space | Pause or resume the selection |
| F2 / Alt+Enter | Rename / Properties |
| Del / Shift+Del | Delete (Shift always asks) |
| Alt+T/F/D/V/H | Open a menu |

## Run it from source

You need Node 22, [Rust](https://rustup.rs) (stable, with the MSVC toolchain) and the WebView2
runtime (part of Windows 11).

```powershell
npm install
npm run tauri dev
```

A dev build keeps its data in `%APPDATA%\Volt Download Manager (Tauri dev)`, or in
`VOLT_USER_DATA` if set, so it never touches an installed Volt's list. It can't run alongside an
installed 0.4, since both hold the same single-instance lock.

## Build an installer

Release builds are signed with the updater key, so set it first (the key and its password come
from `npx tauri signer generate`):

```powershell
$env:TAURI_SIGNING_PRIVATE_KEY = Get-Content -Raw "$HOME\.tauri\volt-updater.key"
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = Get-Content -Raw "$HOME\.tauri\volt-updater.key.password"
npm run tauri build
```

This writes the NSIS setup `.exe` and its `.sig` to `src-tauri/target/release/bundle/nsis/`.

## Publish an update

Installed copies check <https://github.com/3llyas/volt-download-manager/releases> every six hours.
To ship a new version:

1. Raise the version in `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml` and `package.json`
   (for example `0.4.0` → `0.4.1`) and commit it.
2. Push a tag with the same number (`git tag v0.4.1 && git push origin v0.4.1`), or create the
   release on GitHub with that tag, ticked as a **pre-release**.

The **Release** workflow (`.github/workflows/release.yml`) then runs on a Windows machine at
GitHub:
- it runs the tests and builds the signed setup `.exe`
- it publishes it as release `v<version>` with two update feeds: `latest.json` for 0.4 and later,
  and `latest.yml` for copies still on 0.3
- it marks the release as the latest

It needs two repository secrets, `TAURI_SIGNING_PRIVATE_KEY` and
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Keep the private key safe: installed copies only accept
updates signed with it, and a lost key means users have to reinstall by hand.

To test the updater without publishing, serve a folder holding a newer build's `latest.json` and
setup `.exe`, then point Volt at it (the signature check still applies):

```powershell
$env:VOLT_UPDATE_URL = "http://127.0.0.1:8000/latest.json"; npm run tauri dev
```

## Project layout

```
src-tauri/src/lib.rs      windows, tray, commands and events, the clipboard watcher
src-tauri/src/engine/     download engine: segments, dynamic splitting, retries, resume (download.rs),
                          list, queue, scheduler, settings, store (manager.rs), speed limiter (limiter.rs)
src-tauri/src/bridge.rs   local endpoint for the browser extension
src-tauri/src/video/      video pages: yt-dlp, ffmpeg and Deno install (tools.rs), signature check
                          (pgp.rs), downloads (download.rs, ytdlp.rs), browser cookies (cookies.rs)
src-tauri/src/torrent/    torrents on librqbit: the session and reading a torrent's files (mod.rs),
                          one torrent download (download.rs)
src-tauri/src/updater.rs  updates from GitHub Releases
src-tauri/nsis/hooks.nsh  installer: the upgrade from 0.3
src/renderer/             UI (vanilla JS, no framework): main window and progress window;
                          tauri-shim.js gives it the window.volt API over Tauri
extension/                MV3 browser extension
scripts/                  staging the UI for Tauri, writing the update feeds
src/main/                 the 0.3 Electron app (npm start still runs it), kept for reference
test/, src-tauri/tests/   tests
docs/tauri-migration.md   how 0.4 was ported from Electron, stage by stage
BRAND.md                  brand and UI guidelines
```

## Tests

```powershell
npm run test:rust
npm test
```

The Rust tests run real downloads against a local HTTP server. They check:
- byte-for-byte identical output, pause and resume, dropped connections, servers without range
  support and 404 handling
- queue concurrency, the scheduler and persistence, including store entries from other versions
- that the bridge refuses web-page origins and bad requests
- video pages: yt-dlp's signature against a saved release, the quality list built from real
  YouTube format data, progress parsing, playlists, album tags and the `.m3u8`, the cookie file
  and subtitle options
- the updater's error messages
- torrents: saving and loading a torrent row, deleting one, and (with
  `cargo test --test torrent -- --ignored`, which needs the internet) a real download of Debian's
  installer with a pause and resume, then reading the same torrent from its magnet link
  (`VOLT_TORRENT_FULL=1` downloads the whole image)

`npm test` runs the 0.3 (Node) engine's tests and the update feed script's.

## Not yet

These aren't built yet: seeding a torrent after it finishes, making Volt the app that opens
`.torrent` files and magnet links in Windows, whole-channel downloads, proxy settings, code signing (so
SmartScreen warns on first install), a checksum check, snap layouts on the maximize button, Linux
and `.msi` builds (0.3 had them), and a signed Firefox `.xpi` (the extension loads in Firefox, but
a permanent install needs it signed through addons.mozilla.org).
