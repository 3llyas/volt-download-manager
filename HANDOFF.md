# Volt Download Manager: handoff to a local Claude session

Paste this into Claude Code running on my Windows PC, from inside the `volt` folder.

## What this project is

**Volt** is a desktop download manager in the style of Internet Download Manager (IDM) and Mister Download Manager (MDM). It keeps their classic layout so it feels familiar, with better UI and UX on top. Reference for the original look: https://github.com/anefzaoui/misterdownloadmanager (MDM is also installed on this PC).

- **Design direction:** crisp, classic Win32 look. Coloured toolbar icons, a Categories tree, column filter funnels, hard 1 px borders, light and dark themes. I said an earlier version looked "too AI-like and too soft", so avoid soft cards, big radii and drop shadows. The full brand and UI rules are in `BRAND.md`.
- **Stack:** Electron 45, a plain Node download engine, and a vanilla JS renderer (no framework).

## Status

Everything below was built and tested in a Linux cloud session:

- **Engine:** segmented HTTP Range downloads with IDM-style dynamic splitting, pause and resume across restarts, retries with back-off, refreshing an expired download address, a global and per-file speed limiter, a queue, and a scheduler.
- **UI:** a main window (menu, toolbar, Categories tree, sortable and filterable columns, dialogs) and an IDM-style progress window that shrinks to a compact completion window.
- **Browser extension:** MV3, in `extension/`. It talks to the app over a local bridge on `127.0.0.1:6830`, which only accepts extension origins. The manifest now also carries a Firefox add-on id and a `background.scripts` entry, so the same folder loads in Chrome, Edge and Firefox 121+. Firefox still needs it signed through addons.mozilla.org for a permanent install (README › Install the browser extension).
- **Tests:** `npm test` runs 27 tests, and all of them pass on Windows.
- **Windows installer:** `dist/Volt-0.1.0-x64.msi`, built on Linux with wixl. It installs per-user to `%LOCALAPPDATA%\Programs\Volt Download Manager`. It has **not been tested on real Windows**, and it is unsigned, so SmartScreen will warn.
- **NSIS setup `.exe`:** built natively on Windows with `npm run dist` → `dist\Volt-Setup-0.1.0.exe` (unsigned). Installed and tested on Windows 11: per-user install to `%LOCALAPPDATA%\Programs\Volt Download Manager`, Start Menu + Desktop shortcuts, Installed apps entry, silent upgrade over an existing install keeps settings.
- **Checked on Windows 11:** title bar overlay, dark theme, Add URL → File Info probe, 8-connection segmented download, progress window, compact completion window, speed limiter, toast notifications (installed build), taskbar progress bar, tray icon (close hides to tray, click restores), `Volt.exe <url>` / `--add <url>` handing a link to the running app. Not checked: the tray's right-click menu.
- **Known Windows quirk (fixed):** an early dev run left a Start Menu `Electron.lnk` (pointing at `node_modules\electron\dist\electron.exe`) carrying the installed app's AppUserModelID, `app.volt.downloadmanager`. Windows matched Volt's taskbar button and toasts to that shortcut, so they showed "Electron" and the Electron icon. Deleting that shortcut and running `ie4uinit.exe -show` fixed it. Dev runs now use their own ID (`app.volt.downloadmanager.dev`). If it ever comes back, look for another `.lnk` with the same ID.
- **Fixes from the Windows session:** `--add <url>` from a second launch no longer picks up a Chromium switch as the URL (the first instance now reads the sender's own argv). The extension could never connect in a real browser: Chrome/Edge send no `Origin` header on an extension's privileged `GET /ping`, so the bridge answered 403. The extension now sends an `X-Volt-Extension: 1` header, and the bridge accepts either an extension Origin or that header with no Origin (checked end to end in Edge: ping, then a `.zip` download handed over through `/add`).
- **Download File Info dialog (redesigned):** label-left form (URL with copy, Category, one full Save-as path with Browse…, Description) beside a fact panel (type icon, size, file name, type, resume, server, an estimated time from the average speed of the last 10 finished downloads). Below it, a free-space bar for the target drive that turns red with a warning when the file won't fit, and a note for parts of split archives (`.part1.rar`, `.7z.003`, `.r00`, `.z01`). "Remember this folder for <Category>" saves the folder to a new `categoryDirs` setting, which `folderFor()` now checks first (main and renderer); Options › Save to lists remembered folders with Forget. Free space comes from a new `disk-info` IPC (`fs.statfs` on the nearest existing parent). Checked in a browser against `test/ui-mock.js` (light and dark); not yet in the packaged app.
- **Video downloads (yt-dlp + ffmpeg), Windows session:** `src/main/video/`.
  - `tools.js` installs yt-dlp (official GitHub release) and, on Windows, BtbN's LGPL *shared* ffmpeg build (about 80 MB; only `bin/` is unpacked, with Windows' own `tar.exe`) into `userData	ools`. yt-dlp's `SHA2-256SUMS` must verify against yt-dlp's pinned release key (`pgp.js`, a small OpenPGP v4 RSA verifier on Node's `crypto`), and the program must match it; ffmpeg must match `checksums.sha256`. Elsewhere the system's ffmpeg is used.
  - `ytdlp.js`: `probe()` runs `yt-dlp -J` and `buildChoices()` turns the formats into one choice per height (prefers HTTPS over HLS, H.264 up to 1080p for compatibility, stereo AAC/Opus over 5.1, no DRC tracks), plus M4A and MP3. `VideoDownload` has the same interface as `Download` (manager, queue, persistence via `kind: 'video'`). It runs yt-dlp with a `--progress-template` that Volt parses, shows video and audio as two streams in the progress window, kills the whole process tree to pause (yt-dlp.exe is a launcher with a child), and resumes from yt-dlp's `.part` files.
  - YouTube now wants a JavaScript runtime. Volt lends yt-dlp its own executable (`--js-runtimes node:<Volt.exe>` with `ELECTRON_RUN_AS_NODE=1`), which works in the packaged build too, so nothing else needs installing.
  - UI: a "Get ready for video downloads" setup dialog, a quality picker with thumbnail (fetched by the main process as a data: URL, so the CSP stays local-only), Add URL › Get video (video-site links also route there automatically, including paste and drop), File / blank-area menu items, Options › Video (versions and Update), and the extension's "Download video with Volt" right-click item and popup button (new bridge endpoint `POST /video`).
  - Checked end to end in a dev build on Windows 11: install from the setup dialog (43 s), Big Buck Bunny at 480p (H.264 + AAC merged into one MP4, checked with ffprobe), MP3 conversion, and pause and resume mid-download. Not done yet: cookies for sign-in-only videos.
  - Playlists: `probe()` lists a playlist flat (`--flat-playlist`, first 1,000 videos) and `summarize()` returns its entries plus `playlistChoices()` (quality ceilings such as "Up to 1080p", sized from duration × a typical bitrate, since a flat listing has no formats). A YouTube watch link with `list=` gets `playlistUrl`, shown as "Get the whole playlist" in the single-video dialog. `manager.addVideoPlaylist()` queues one `VideoDownload` per chosen video in `<Video or Music>/<playlist>/`, named `NN - title.ext`, each carrying a persisted `playlist` field; it saves `folder.jpg` and rewrites `<playlist>.m3u8` as each video completes. `tagArgs()` adds `--embed-metadata --embed-thumbnail` and, for playlist videos, album / track n/total / album artist through `--parse-metadata` with literal values (`@@` prefix, `%` and `:` escaped). Checked in a dev build: two Settlers videos at 360p and one as MP3, tags and cover read back with ffprobe.
  - Dev runs can use `VOLT_USER_DATA=<folder>` to run beside an installed Volt.
- **0.2.0 (Windows session):**
  - **Download video button:** `extension/video-button.js` (content script, all frames) puts a shadow-DOM button over a hovered `<video>` of at least 200×110 px and sends `{type:'video', url, title, media}` to the background, which posts it to `/video`. Popup setting `videoButton`. Extension version 0.2.0.
  - **Sign-in videos:** the background sends the site's full cookie list with `/video` (body limit 1 MB). `main.js` keeps it in a `CookieJar` (`video/cookies.js`) under a random token for 1 h; the renderer only sees the token. `video-info` probes without cookies, and only if the error matches `NEEDS_SIGN_IN` writes a Netscape cookie file and probes again with `--cookies`. A download that needed them gets `userData/cookies/<id>.txt`, deleted on completion or removal. Not tested with a real members-only account.
  - **Subtitles and chapters:** `subtitleList()` (written subs, the video's language first, plus the `-orig` automatic caption), `subArgs()` (`--write-subs`/`--write-auto-subs`, `--embed-subs` into MP4/MKV or `--convert-subs srt`), `--embed-chapters` in `tagArgs()`. yt-dlp leaves the `.vtt` behind when `--embed-thumbnail` is also on, so `VideoDownload` deletes it. YouTube makes yt-dlp sleep 8–14 s when subtitles are requested; the row says so.
  - **Self-update:** `src/main/updater.js` (electron-updater, GitHub provider from `build.publish` → `3llyas/volt-download-manager`). Checks 20 s after start, then every 6 h; downloads in the background; toast with Restart now; installs on quit otherwise. Help › Check for updates, About, Options › General › Keep Volt up to date (`autoUpdate`). Publish with `GH_TOKEN=… npm run release`. Dev test: `VOLT_UPDATE_URL=http://127.0.0.1:port/` (generic feed). Checked against a local feed: found 0.2.1, downloaded, sha512 verified, ready.
- **Engine fix (Windows session):** a connection that runs out of retries now drops out instead of failing the whole download, and a connection's retry count resets once data flows again.

- **0.3.0: renamed from Strata to Volt.** Strata is the name of another of the author's apps. New name, indigo brand with a yellow-bolt logo (`BRAND.md`), app ID `app.volt.downloadmanager`, data in `%APPDATA%\Volt Download Manager` (`volt-store.json`), part files `.volt-part`, extension header `X-Volt-Extension`, Firefox id `volt@3llyas.github.io`, product name "Volt Download Manager" with `Volt.exe` (`build.executableName`), repo `3llyas/volt-download-manager`. `migrateFromStrata()` in `main.js` copies the store, `tools/` and `cookies/` from `%APPDATA%\Strata` on first start of an installed build, and `Download.start()` renames a leftover `.strata-part`. The new app ID means Volt installs beside Strata, not over it.
- **Releases:** `.github/workflows/release.yml` builds and publishes on a `v*` tag push, on GitHub's Windows runners with the workflow token.

## Run it

```
npm install
npm start
npm test
npm run dist
```

`npm run dist` builds the NSIS setup `.exe` into `dist\` on Windows.

## Files

- `src/main/engine/`: the engine (no Electron dependency).
  - `download.js`: a single download, from probing to segments, splitting, retries and resume.
  - `manager.js`: the download list, queue, scheduler, settings, and persistence to `volt-store.json`.
  - `limiter.js`: the speed limiter.
  - `http.js`: HTTP requests and error handling.
  - `util.js`: categories and filenames.
- `src/main/main.js`: windows, tray, IPC, notifications, clipboard watcher, single-instance lock.
- `src/main/bridge.js`: the local endpoint for the browser extension (`/ping`, `/add`, `/video`).
- `src/main/video/`: video downloads (`tools.js`, `pgp.js`, `ytdlp.js`).
- `src/main/preload.js`: exposes `window.volt` to the renderer.
- `src/renderer/`: `index.html` (SVG icon sprite), `styles.css`, `app.js` (main view and progress view), `ui.js`, `format.js`.
- `extension/`: the MV3 browser extension.
- `assets/`: logo, icon and tray images.
- `build/msi/`: `volt.wxs` and `build.sh` for the MSI.
- `test/`: `engine.test.js`, `bridge.test.js`, `video.test.js` (+ `fixtures/`), and `ui-mock.js` (a browser mock for UI previews; `?tools=missing` shows the video setup dialog).
- `BRAND.md` (brand and UI rules) and `README.md`.

## What I'd like to do next (pick up here)

1. ~~Run `npm install && npm start` on Windows~~ (done).
2. ~~Run `npm run dist`, then install and test it~~ (done). Still to try by hand: the tray's right-click menu.
3. Compare the UI side by side with my installed MDM and tighten anything that still feels off.
4. Ideas not built yet: whole-channel downloads, proxy settings, checksum verification, code signing, and Firefox packaging.
