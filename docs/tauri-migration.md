# Tauri 2 migration plan

Branch: `tauri-2-migration` (from `v0.3.0`, `af0b781`).

## Where we start

| Part | Lines | Electron-specific? |
|---|---|---|
| `src/renderer/` (app.js, ui.js, format.js, styles.css, index.html) | ~2,650 | No. It only talks to `window.volt` (preload.js). |
| `src/main/engine/` (download, manager, limiter, http, util) | ~1,000 | No. Plain Node (`http`, `https`, `fs`, `events`). |
| `src/main/video/` (ytdlp, tools, pgp, cookies) | ~1,000 | Only one trick: yt-dlp borrows `Volt.exe` as its JS runtime (`ELECTRON_RUN_AS_NODE`). |
| `src/main/bridge.js` | ~100 | No (Node `http` on 127.0.0.1:6830). |
| `src/main/main.js`, `preload.js`, `updater.js` | ~600 | Yes. This is what Tauri replaces. |

The renderer can stay as is. A small `tauri-shim.js` gives it the same `window.volt` object
on top of `invoke()` and `listen()`, so `app.js` and `ui.js` don't change. The preload has 37 calls and 11 events.

## Electron → Tauri 2 mapping

| Electron | Tauri 2 |
|---|---|
| `BrowserWindow` (main + progress windows) | `WebviewWindow` (two labels: `main`, `progress-<id>`) |
| `titleBarOverlay` (native caption buttons) | Tauri has no overlay on Windows. Use `decorations: false` and draw min/max/close in the renderer, with `data-tauri-drag-region`. Snap layouts need the max button to answer `WM_NCHITTEST` (`window-vibrancy`/`tauri-plugin-decorum`, or our own hit-test). |
| `Tray`, `Menu` | `tauri::tray::TrayIconBuilder`, `tauri::menu` |
| `Notification` (toasts) | `tauri-plugin-notification` |
| `dialog.showOpenDialog` | `tauri-plugin-dialog` |
| `clipboard.readText/writeText` (and the clipboard watcher) | `tauri-plugin-clipboard-manager` |
| `shell.openPath/showItemInFolder/openExternal` | `tauri-plugin-opener` |
| `requestSingleInstanceLock` + `second-instance` (`Volt.exe <url>`) | `tauri-plugin-single-instance` (passes argv) |
| `setProgressBar` (taskbar progress) | `Window::set_progress_bar` |
| `powerSaveBlocker` | `keepawake` crate (or `SetThreadExecutionState` through `windows` crate) |
| `nativeTheme` | `Window::theme()` + `tauri://theme-changed` |
| `setAppUserModelId` | Set by the NSIS bundle from `identifier`. Keep `app.volt.downloadmanager`. |
| `electron-updater` | `tauri-plugin-updater` (needs an updater signing key and a `latest.json` feed) |
| `electron-builder` NSIS | `tauri build` NSIS bundle (`bundle.windows.nsis`, `installMode: currentUser`) |

## The decision: what happens to the engine

**A. Port the engine to Rust.** Use `reqwest` + `tokio` for segmented Range downloads, a token-bucket limiter, a queue and scheduler, `serde_json` for the store, `axum`/`hyper` for the bridge, and `tokio::process` for yt-dlp.
- Gains: about a 10 MB installer (it's 122 MB now), low memory, one process, no Node to ship.
- Costs: about 2,000 lines to rewrite and the 27 Node tests to re-create in Rust. It's the bigger job. Do it in stages: download → manager/queue → bridge → video.

**B. Keep the Node engine as a sidecar.** Ship a Node binary (or a `node --experimental-sea` / `pkg` single executable) as a Tauri sidecar. The Rust side only proxies `invoke` ↔ JSON lines on the sidecar's stdio.
- Gains: fastest path. The engine and its tests stay untouched, and yt-dlp still gets a JS runtime from the sidecar.
- Costs: the installer stays around 40–50 MB (Node itself), there are two processes, and most of Tauri's size and memory gains are gone.

A hybrid also works: start with B to ship sooner, then replace the sidecar module by module with A.

## Things to watch either way

- **Data location:** Tauri's default `app_data_dir` would be `%APPDATA%\app.volt.downloadmanager`. Point it at `%APPDATA%\Volt Download Manager` so `volt-store.json`, `tools\` and `cookies\` carry over.
- **Upgrading 0.3.x users:** installed Electron copies check `latest.yml` through electron-updater. The first Tauri release has to publish its NSIS installer with a `latest.yml` (sha512 and size) as well as `latest.json`. Then 0.3.x upgrades itself once, and Tauri's updater takes over. The Tauri installer must also remove the Electron install (its uninstall entry and `%LOCALAPPDATA%\Programs\Volt Download Manager`) without touching user data.
- **yt-dlp's JS runtime:** without Electron there's no `Volt.exe`-as-Node. Option A: `tools.js` installs Deno (yt-dlp's default runtime, signed releases). Option B: point `--js-runtimes node:` at the sidecar.
- **WebView2** ships with Windows 11. For Windows 10, use the NSIS `webviewInstallMode: downloadBootstrapper`.
- **CSP:** keep it local-only (`default-src 'self'`). Thumbnails stay as data: URLs from the backend.
- **Release workflow:** switch to `tauri-apps/tauri-action` on `windows-latest`. Add the updater signing key as a repo secret (`TAURI_SIGNING_PRIVATE_KEY`).

## Toolchain needed on this PC

None of this is installed yet:
- Rust (`winget install Rustlang.Rustup`, stable `x86_64-pc-windows-msvc`)
- Visual Studio 2022 Build Tools with the "Desktop development with C++" workload (MSVC + Windows SDK, several GB)
- `npm i -D @tauri-apps/cli@^2`

## Status

**Decision: A, porting the engine to Rust, in stages.**

**Stage 1 (done, `0.4.0-alpha.1`):**
- `src-tauri/` holds the app; the identifier is `app.volt.downloadmanager` and the binary is `Volt.exe`.
- `scripts/stage-web.js` copies the renderer into `web/` for Tauri.
- `src/renderer/tauri-shim.js` provides `window.volt` and the caption buttons; it does nothing under Electron.
- The Rust engine (`src-tauri/src/engine/`) covers segmented downloads with dynamic splitting, pause and resume, retries, the global and per-file speed limits, refreshing a link, and the download list with its store.
- The store is shared with 0.3: entries it can't run yet (videos) and unknown settings are written back unchanged.
- The main and progress windows work, with toasts.
- Debug builds use `%APPDATA%\Volt Download Manager (Tauri dev)`, or `VOLT_USER_DATA`, so they never touch real data.
- Tests: `npm run test:rust` (6 unit tests, plus 9 engine tests against a local Range server).
- Checked on Windows 11: a 60 MB download over 8 connections, byte-identical; the speed limiter; the progress and completion windows; the list restored from the store.
- Fixed while porting: when connections drop out, a free one now picks up an orphaned segment before splitting a busy one. The Node engine has the same flaw.
- Lesson: a command that opens a window must be `async`. Building a window in a sync command deadlocks on Windows.

**Stage 2 (done):**
- The queue in Rust (`engine/manager.rs`): adding to and taking out of the queue, Start/Stop queue, a running queue starts waiting downloads up to "max downloads at once", and the queue state is sent to the renderer as before.
- When the queue empties, "When done" runs: quit Volt, or shut Windows down (`shutdown /s /t 60`, so it can still be cancelled; Volt stays open and saves first).
- The scheduler checks every 20 seconds, starts and stops the queue on the chosen days, and fires each at most once a day.
- Differences from 0.3, on purpose:
  - Pausing a download in a running queue sticks; the queue doesn't restart it, it moves on and can still finish.
  - Start queue also retries queued downloads that failed.
  - The queue counts as done once nothing in it is waiting or running, so a paused or failed one doesn't keep it open forever.
- Tests: 4 more engine tests (13 in all): the concurrency limit and saved state, a pause inside a running queue, taking a download out and back in, and the scheduler's days and once-a-day rule.
- Checked on Windows 11: three 60 MB downloads queued with 2 at once and a 6 MB/s limit; never more than 2 ran, the third started when a slot freed, the queue stopped itself at the end, and all three files were byte-identical.

**Stage 3 (done):**
- The browser bridge (`src-tauri/src/bridge.rs`, on hyper) listens on `browserPort` (6830) with 0.3's rules: an extension Origin, or no Origin plus `X-Volt-Extension: 1`; JSON bodies only; `/ping`, `/add` (one link, or several for the batch dialog) and `/video`. Changing the port in Options restarts it.
- The tray: Open, Add URL…, Start queue, Stop all downloads, Speed limiter, Exit. Left-click opens Volt; the tooltip shows what is downloading. Closing the main window hides it to the tray, or quits when "minimize to tray" is off.
- One Volt at a time (`tauri-plugin-single-instance`): `Volt.exe <url>`, `--add <url>` or `--add=<url>` hands the link to the running Volt and exits.
- The clipboard watcher (every 1.5 s, when it's turned on) offers newly copied links to file types in the capture list.
- The taskbar button shows overall progress, and Windows is kept from sleeping while anything downloads (a power request, like 0.3's `powerSaveBlocker`).
- Dialogs for the main window (`prompt-add`, `prompt-batch`, `prompt-video`) wait in Rust until the page says it listens (`main_ready`), and in the shim until the renderer subscribes, so a link given at start-up isn't lost.
- Tests: 3 bridge tests (0.3's bridge test, plus video, bad and oversized requests, unknown paths, a busy port and closing) and 3 unit tests (the command line, the clipboard rule, tooltip and taskbar figures).
- Checked on Windows 11: the extension's ping and add (the File Info dialog, or a direct start with its progress window when that dialog is off), a batch, a web page refused; closing to the tray with the bridge still answering; a second `Volt.exe --add <url>` passing its link and exiting in about 120 ms; a link given at first launch; the clipboard watcher ignoring a page and offering a `.ZIP`; quitting freeing the port.
- Not checked by eye: the tray icon and its menu, and the taskbar progress (they need a screen session). The keep-awake request needs an elevated `powercfg /requests` to see.
- `/video` opens the video dialog, but the site's cookies are dropped until video downloads come in stage 4.
- The single-instance lock follows the app identifier, so a dev build and an installed 0.4 build can't run at once. 0.3 (Electron) uses its own lock, so it can.
- A debug `Volt.exe` started on its own looks for the static server `tauri dev` runs: start it with `npm run tauri dev -- -- <args>` instead.

**Stage 4 (done):**
- Video downloads in Rust (`src-tauri/src/video/`): yt-dlp runs as a child process with no console window, progress comes from a `--progress-template`, and the saved path from `--print-to-file after_move:filepath`. Pausing or deleting stops the whole process tree (`taskkill /T /F` on Windows).
- The tools install (`video/tools.rs`) fetches yt-dlp, Deno and ffmpeg into `<data>/tools`:
  - yt-dlp: `SHA2-256SUMS`, checked against its release signature and the pinned yt-dlp key (`video/pgp.rs`: OpenPGP parsing by hand plus the `rsa` crate). Only SHA-2 signatures count; 0.3 also took SHA-1.
  - ffmpeg (Windows): BtbN's `checksums.sha256`; only `bin/*.exe|dll` are kept, without ffplay.
  - Deno: the release's `.sha256sum`.
- **Deno replaces Electron's Node** as yt-dlp's JS runtime for YouTube (`--js-runtimes deno:<path>`). yt-dlp runs it sandboxed (no `--allow-*` flags, `--no-remote`). A Deno already on PATH is used if Volt hasn't installed its own. The setup dialog and Options list it (about 41 MB); Options keeps working against 0.3, whose status has no runtime field.
- Reading a page, quality choices, MP3, subtitles, tags and cover art, chapters, playlists (numbered files, an ordered `.m3u8`, `folder.jpg`), the speed limits (a per-file change restarts yt-dlp), pause and resume: all ported from 0.3 (`video/ytdlp.rs`, `video/download.rs`).
- Cookies from the bridge's `/video` wait in memory for an hour under a random token (`video/cookies.rs`); the renderer only sees the token. A page is read as a visitor first; only a sign-in error makes Volt write a cookie file (in `<data>/cookies`) and try again. A download's cookie file is deleted when it finishes or is removed.
- The manager holds files and videos side by side (`Job::File` / `Job::Video`); an unknown kind in the store (a later Volt's) is kept unchanged and can't start.
- Fixed while porting: deleting an unfinished video also removes yt-dlp's not-yet-embedded cover art (`.jpg`/`.webp`/`.png` next to the `.part`).
- Tests: 17 video tests (0.3's `video.test.js` and `signin-subs.test.js` on the same fixtures, the Deno hash file, a missing yt-dlp), and the store test now covers a video entry and an unknown kind. 10 unit, 3 bridge, 13 engine, 17 video in all.
- Checked on Windows 11: `/video` with cookies opened the setup dialog (yt-dlp, Deno, ffmpeg, about 144 MB); all three installed and passed their checks; the video dialog then opened by itself and read the page (thumbnail, chapters, choices). Downloaded a 240p video (merged H.264 + AAC with cover, tags and 3 chapters, per ffprobe); a 360p 4K short film under a 400 KB/s global limit, paused, resumed, switched to a 1500 KB/s per-file limit (about 1493 KB/s) and completed intact; 2 playlist entries as MP3 through the queue (numbered, `.m3u8`, `folder.jpg`, album and track tags). Errors for a page with no video and an unavailable one read as in 0.3. Deleting a running video left no files and no yt-dlp process.
- Not checked: the sign-in retry with real cookies (it needs a video that requires signing in).

**Stage 5 (done, `0.4.0`):**
- The updater (`src-tauri/src/updater.rs`, on `tauri-plugin-updater`) gives the renderer 0.3's states and timing: a check 20 s after start and every 6 hours while "Keep Volt up to date" is on, a background download, then **Restart now** or an install when Volt quits. An update only runs if it carries a valid signature from Volt's updater key; the public half is in `tauri.conf.json`, and the private key and its password live outside the repo (`%USERPROFILE%\.tauri\volt-updater.key*`) and as the repository secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. The installer runs quietly (`/S`).
- New over 0.3: downloads that were running when you click Restart now pick up again after the restart (`resume-after-update.json` in the data folder).
- `VOLT_UPDATE_URL` points the check at another `latest.json`. Release builds only accept HTTPS feeds; a test build can allow plain HTTP with `--config '{"plugins":{"updater":{"dangerousInsecureTransportProtocol":true}}}'`.
- The installer is Tauri's NSIS (per user, `%LOCALAPPDATA%\Volt Download Manager`, 2.8 MB). It bundles the browser extension (`extension\`), so **Open extension folder** works again.
- Upgrading from 0.3 (`src-tauri/nsis/hooks.nsh`):
  - Before installing, the hook finds 0.3 by electron-builder's key for `app.volt.downloadmanager` (`HKCU\Software\fd1e4d3d-5ac7-53a9-a163-cb45ccc60497`, `InstallLocation`). It runs 0.3's own uninstaller silently and in place (`_?=`), which keeps the data folder.
  - 0.3 installed into `%LOCALAPPDATA%\Programs\Volt` (not `…\Volt Download Manager`, as the 0.3 README said).
  - Chrome loads the extension unpacked from 0.3's folder and remembers that path, so the hook keeps `<0.3 folder>\resources\app.asar.unpacked\extension`. It refreshes that folder on every install and update, and names it in `legacy-extension.txt`; Open extension folder opens it. Uninstalling Volt removes it.
  - 0.3's electron-updater starts the installer with `--updated /S --force-run`. With `--force-run` the hook starts Volt after installing, as 0.3's installer did.
  - 0.3 falls back to a full download when a release has no `.blockmap`. It checks no code signature, since 0.3 has no `publisherName`.
- Each release carries two feeds (`scripts/release-feeds.js`): `latest.json` (0.4+: URL and minisign signature) and `latest.yml` (0.3: sha512 and size). The installer keeps 0.3's file name, `Volt-Download-Manager-Setup-<version>.exe`.
- The release workflow builds with Tauri on `windows-latest`:
  - checks that the tag matches `tauri.conf.json`, `Cargo.toml` and `package.json`
  - runs the Node and Rust tests
  - builds and signs, writes the feeds and uploads them
  - then marks the release as the latest
- Ported as well: copying Strata's data on first start (`migrate_from_strata`, release builds only).
- Tests: the updater's error messages (a unit test) and the feed script (`test/release-feeds.test.js`, which checks the exact `latest.yml` fields electron-builder wrote for 0.3.0).
- Checked on Windows 11 with the v0.3.0 installer from GitHub:
  - 0.3 installed with a list carried over from Strata, plus a finished and a paused 60 MB download.
  - 0.3's own updater, pointed at a local feed, found 0.4.0, fell back to a full download (no `.blockmap`), verified it and showed "ready". **Restart and update** removed 0.3 (files, uninstall entry, registry key), kept only its extension folder (identical to 0.4's copy), installed 0.4.0 and started it.
  - The shortcuts point to the new `Volt.exe`.
  - 0.4 showed the whole list. The paused download resumed and finished byte-identical.
  - 0.4 to 0.4, with two throwaway builds allowing an HTTP feed (0.4.0 and 0.4.1):
    - 0.4.0 found 0.4.1, downloaded it and checked its signature while a download was running.
    - **Restart and update** paused and saved, installed quietly and started 0.4.1. The download carried on by itself and finished byte-identical.
  - Reinstalling put back extension files changed in 0.3's folder.
  - Uninstalling removed the install, 0.3's extension folder, the uninstall entry and the shortcuts, and kept `%APPDATA%\Volt Download Manager`.
- Not checked: an update over HTTPS from GitHub itself; that comes with the first release after 0.4.0. 0.3's leftover Chromium caches (`Cache`, `GPUCache` and so on) stay in the data folder.

**Not yet:**
- Snap layouts on the maximize button.
- Linux and `.msi` builds (0.3 had them).

## Steps

1. Install the toolchain. Scaffold `src-tauri/` (`tauri init`) with identifier `app.volt.downloadmanager`, product name "Volt Download Manager" and binary `Volt`.
2. Add `src/renderer/tauri-shim.js` (the `window.volt` API over `invoke`/`listen`). Main window, custom caption buttons in the Win32 style (BRAND.md), theme.
3. Engine (A or B), the bridge on 6830, the progress window, tray, toasts, taskbar progress, single instance + `Volt.exe <url>`.
4. Video: the yt-dlp runtime, cookies, tools install.
5. Updater, NSIS bundle, upgrade path from 0.3.x, release workflow (done).
6. Check on Windows 11 against the same list as 0.3.0 (HANDOFF.md › Checked on Windows 11).
