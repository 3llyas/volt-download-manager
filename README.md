# Volt Download Manager

A fast, segmented download manager with the classic IDM / MDM layout and a cleaner, more modern
interaction layer. It's built with Electron, and the download engine is written in Node.

![brand](assets/logo-wordmark.svg)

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
  On first use Volt downloads both helpers (about 100 MB) into its own folder and checks
  them before they run: yt-dlp's checksum list must carry a valid signature from yt-dlp's release
  key (pinned in `src/main/video/pgp.js`), and ffmpeg must match its release's SHA-256 list.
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
- **Updates itself** from this repo's GitHub Releases: a new version downloads in the background,
  and Volt offers **Restart now** (or installs it the next time it quits). Help › Check for
  updates, or switch it off in Options › General.
- **Clipboard watching** (optional), **batch downloads** from the clipboard, and drag-and-drop links.
- Tray icon, taskbar progress, a completion notification, and sleep blocking while downloading.
- Light and dark themes, plus Compact (24 px) and Comfortable (30 px) rows.

## Run it

```bash
npm install
```

```bash
npm start
```

## Coming from Strata

Volt was called Strata up to 0.2.0. Volt installs beside it rather than over it. On first start it
copies Strata's download list, settings and video helpers from `%APPDATA%\Strata`, and unfinished
downloads carry on from their `.strata-part` files. Then uninstall Strata, and load the browser
extension again from Volt's `extension` folder (it now talks to Volt).

## Build an installer

```bash
npm run dist
```

On Windows, this builds an NSIS setup `.exe` in `dist/`. For Linux, use `npm run dist:linux`
(AppImage).

To build the **.msi** on Linux without Wine (`sudo apt install wixl` first):

```bash
npm run dist:msi
```

This writes `dist/Volt-<version>-x64.msi`. It's a per-user install into
`%LOCALAPPDATA%\Programs\Volt Download Manager`, with Start Menu and desktop shortcuts and an entry in Apps &
features. Installing a newer version replaces the old one.

## Publish an update

Installed copies check <https://github.com/3llyas/volt-download-manager/releases> every six hours. To ship a new
version:

1. Raise `version` in `package.json` (for example `0.3.0` → `0.3.1`) and commit it.
2. Push a tag with the same number (`git tag v0.3.1 && git push origin v0.3.1`), or create the
   release on GitHub with that tag, ticked as a **pre-release**.

The **Release** workflow (`.github/workflows/release.yml`) then runs on a Windows machine at
GitHub: it runs the tests, builds the setup `.exe`, and publishes it with `latest.yml` and the
`.blockmap` as release `v<version>`, then marks it as the latest release. It uses the workflow's own token, so no personal token is
needed. Installed copies pick the release up on their next check. Keep the old releases: the
`.blockmap` files let updates download only what changed.

`npm run release` still works from your own PC if you set `GH_TOKEN` to a token with
**Contents: Read and write** on `3llyas/volt-download-manager`.

To test the updater without publishing, serve a folder holding a newer build's `latest.yml`, setup
`.exe` and `.blockmap`, then point a dev run at it:

```powershell
$env:VOLT_UPDATE_URL = "http://127.0.0.1:8000/"; npm start
```

## Install the browser extension

The extension lives in the `extension/` folder. In an installed copy it is at
`%LOCALAPPDATA%\Programs\Volt Download Manager\resources\app.asar.unpacked\extension`, and
**Help › Browser integration › Open extension folder** in the app opens it.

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
| Ctrl+V | Paste link(s) from the clipboard |
| Ctrl+B | Batch download from the clipboard |
| Ctrl+F | Search |
| Ctrl+, | Options |
| Enter / double-click | Open the file, or show progress |
| Space | Pause or resume the selection |
| F2 / Alt+Enter | Rename / Properties |
| Del / Shift+Del | Delete (Shift always asks) |
| Alt+T/F/D/V/H | Open a menu |

## Project layout

```
src/main/engine/   download engine (no Electron dependency)
  download.js      one download: probe, segments, dynamic splitting, retries, resume
  manager.js       list, queue, scheduler, settings, persistence
  limiter.js       token-bucket speed limiter
  http.js          requests, redirects, error messages
src/main/main.js   windows, tray, IPC, notifications, clipboard watcher
src/main/bridge.js local endpoint for the browser extension
src/main/video/    video pages: yt-dlp / ffmpeg install (tools.js), signature check (pgp.js), downloads (ytdlp.js)
src/renderer/      UI (vanilla JS, no framework): main window and progress window
extension/         MV3 browser extension
test/              engine and bridge tests (npm test); ui-mock.js previews the UI in a browser
BRAND.md           brand and UI guidelines
```

## Tests

```bash
npm test
```

The tests run real downloads against a local HTTP server. They check byte-for-byte identical
output, pause and resume, dropped connections, servers without range support, 404 handling, queue
concurrency and persistence, and that the bridge refuses web-page origins. The video tests check
yt-dlp's signature against a saved release, the quality list built from real YouTube format data,
progress parsing, that a video row is saved, restored and cleaned up, and the playlist listing,
album tags and `.m3u8` file. Others check the cookie file format and that a sign-in's cookie file
is removed with its download, the subtitle list and yt-dlp's subtitle options, and the updater's
error messages.

To try a dev build next to an installed Volt, give it its own data folder (the installed app
holds the single-instance lock for the default one):

```powershell
$env:VOLT_USER_DATA = "$env:TEMP\volt-dev"; npm start
```

## Not yet

These aren't built yet: torrents, whole-channel downloads, proxy settings, code signing (so
SmartScreen warns on first install), a checksum check, and a signed Firefox `.xpi` (the extension loads in Firefox, but a
permanent install needs it signed through addons.mozilla.org).
