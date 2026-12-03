/* Browser-only stand-in for the Electron preload bridge, used for UI previews and screenshots. */
(() => {
  if (window.strata) return;
  const MB = 1024 * 1024, GB = 1024 * MB;
  const now = Date.now();
  const listeners = {};
  const emit = (ev, p) => (listeners[ev] || []).forEach((f) => f(p));
  const settings = {
    downloadRoot: 'C:\\Users\\you\\Downloads', useCategoryFolders: true, categoryDirs: {}, maxConnections: 8, maxConcurrent: 3, timeout: 30,
    speedLimitEnabled: false, speedLimit: 2048, showFileInfoDialog: true, showProgressDialog: true, showCompleteDialog: true,
    confirmDelete: true, minimizeToTray: true, clipboardMonitor: false, theme: new URLSearchParams(location.search).get('theme') || 'light', density: 'compact',
    captureExtensions: 'zip rar 7z gz tar iso exe msi dmg apk pdf mp3 mp4 mkv avi mov webm flac wav', browserPort: 6830,
    scheduler: { enabled: true, start: '02:00', stop: '07:00', useStop: false, days: [0, 1, 2, 3, 4, 5, 6], whenDone: 'nothing' },
  };
  function segs(size, n, frac, spread = 0.25) {
    const out = [], chunk = Math.floor(size / n);
    for (let k = 0; k < n; k++) {
      const start = k * chunk, end = k === n - 1 ? size - 1 : start + chunk - 1;
      const f = Math.max(0, Math.min(1, frac + (Math.sin(k * 2.3) * spread)));
      out.push({ start, end, pos: start + Math.floor((end - start + 1) * f) });
    }
    return out;
  }
  const mk = (o) => ({
    id: o.id, url: o.url, filename: o.filename, dir: settings.downloadRoot + '\\' + o.catName, category: o.category, description: o.description || '',
    size: o.size, resumable: o.resumable ?? true, status: o.status, segments: o.segments || [{ start: 0, end: o.size - 1, pos: o.status === 'completed' ? o.size : 0 }],
    added: o.added, lastTry: o.lastTry, completedAt: o.status === 'completed' ? o.lastTry : null, error: o.error || null, queued: !!o.queued,
    speedLimit: 0, elapsed: o.elapsed || 0, speed: o.speed || 0, eta: -1, connections: o.connections || [], downloaded: 0, referrer: '', finalUrl: null,
  });
  const items = [
    mk({ id: 'a', filename: 'ubuntu-24.04.3-desktop-amd64.iso', category: 'compressed', catName: 'Compressed', url: 'https://releases.ubuntu.com/24.04/ubuntu-24.04.3-desktop-amd64.iso', size: Math.round(6.1 * GB), status: 'downloading', segments: segs(Math.round(6.1 * GB), 8, 0.38), connections: [0, 1, 2, 3, 4, 5, 6, 7], speed: 14.2 * MB, added: now - 60e3, lastTry: now - 50e3, elapsed: 170e3, description: 'For the spare laptop' }),
    mk({ id: 'b', filename: 'blender-4.5.2-windows-x64.msi', category: 'programs', catName: 'Programs', url: 'https://download.blender.org/release/Blender4.5/blender-4.5.2-windows-x64.msi', size: 398 * MB, status: 'downloading', segments: segs(398 * MB, 8, 0.74, 0.2), connections: [1, 2, 4, 5, 6, 7], speed: 6.8 * MB, added: now - 120e3, lastTry: now - 110e3 }),
    mk({ id: 'c', filename: 'Lo-fi Sessions Vol. 3 (24-bit).flac', category: 'music', catName: 'Music', url: 'https://cdn.example-music.net/lofi/vol3.flac', size: 512 * MB, status: 'paused', segments: segs(512 * MB, 6, 0.41, 0.1), added: now - 3600e3, lastTry: now - 1800e3 }),
    mk({ id: 'd', filename: 'Big_Buck_Bunny_4K_60fps.mp4', category: 'video', catName: 'Video', url: 'https://media.example.org/bbb/Big_Buck_Bunny_4K_60fps.mp4', size: Math.round(2.4 * GB), status: 'queued', queued: true, segments: [], added: now - 7200e3, lastTry: null, description: 'Watch later' }),
    mk({ id: 'e', filename: 'training-images-v2.zip', category: 'compressed', catName: 'Compressed', url: 'https://storage.example.com/datasets/training-images-v2.zip?sig=expired', size: Math.round(1.3 * GB), status: 'error', error: 'Access denied (403) — the link may have expired', segments: segs(Math.round(1.3 * GB), 8, 0.22, 0.05), added: now - 86400e3, lastTry: now - 86000e3 }),
    mk({ id: 'f', filename: 'Annual Report 2026.pdf', category: 'documents', catName: 'Documents', url: 'https://example.com/reports/annual-2026.pdf', size: Math.round(8.4 * MB), status: 'completed', added: now - 90000e3, lastTry: now - 89000e3, elapsed: 3e3 }),
    mk({ id: 'g', filename: 'node-v24.11.0-x64.msi', category: 'programs', catName: 'Programs', url: 'https://nodejs.org/dist/v24.11.0/node-v24.11.0-x64.msi', size: 31 * MB, status: 'completed', added: now - 180000e3, lastTry: now - 179000e3 }),
    mk({ id: 'h', filename: 'mountain-wallpapers-5k.zip', category: 'compressed', catName: 'Compressed', url: 'https://example.com/w/mountains.zip', size: 287 * MB, status: 'completed', added: now - 260000e3, lastTry: now - 259000e3 }),
    mk({ id: 'i', filename: 'IMG_20261128_0142.jpg', category: 'images', catName: 'Images', url: 'https://photos.example.com/IMG_20261128_0142.jpg', size: Math.round(4.6 * MB), status: 'completed', added: now - 300000e3, lastTry: now - 300000e3 }),
    mk({ id: 'j', filename: 'podcast-ep-214.mp3', category: 'music', catName: 'Music', url: 'https://feeds.example.fm/ep214.mp3', size: 74 * MB, status: 'completed', added: now - 400000e3, lastTry: now - 400000e3, description: 'Interview' }),
  ];
  const calc = (i) => {
    i.downloaded = i.status === 'completed' ? i.size : i.segments.reduce((a, s) => a + Math.max(0, s.pos - s.start), 0);
    i.eta = i.status === 'downloading' && i.speed ? (i.size - i.downloaded) / i.speed : -1;
    return i;
  };
  items.forEach(calc);
  const clone = (x) => JSON.parse(JSON.stringify(x));
  const queue = { running: false, total: 1, remaining: 1 };

  setInterval(() => {
    const changed = [];
    for (const i of items) {
      if (i.status !== 'downloading') continue;
      const per = i.speed * 0.5 / Math.max(1, i.connections.length);
      i.speed *= 0.95 + Math.random() * 0.1;
      for (const k of i.connections) { const s = i.segments[k]; s.pos = Math.min(s.end + 1, s.pos + per * (0.7 + Math.random() * 0.6)); }
      i.elapsed += 500;
      changed.push(clone(calc(i)));
    }
    if (changed.length) emit('updates', changed);
  }, 500);

  const ok = (v) => Promise.resolve(clone(v));
  let tools = new URLSearchParams(location.search).get('tools') === 'missing'
    ? { ytdlp: { installed: false, version: null }, ffmpeg: { installed: false, version: null, system: false, canInstall: true }, installing: null }
    : { ytdlp: { installed: true, version: '2026.11.23' }, ffmpeg: { installed: true, version: 'N-129461-ga2c031c450', system: false, canInstall: true }, installing: null };
  const thumb = 'data:image/svg+xml;base64,' + btoa('<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#3b7d3a"/><stop offset="1" stop-color="#a8d86e"/></linearGradient></defs><rect width="320" height="180" fill="url(#g)"/><circle cx="250" cy="45" r="22" fill="#fff6c2"/><path d="M0 150 Q80 95 160 140 T320 120 V180 H0z" fill="#2f5d2b"/></svg>');
  const vc = (label, height, detail, mb, extra = {}) => ({ id: 'v' + height, kind: 'video', label, height, ext: 'mp4', format: 'x', detail, size: Math.round(mb * MB), streams: [{ id: 'v', label: 'Video ' + label, size: Math.round(mb * 0.93 * MB) }, { id: 'a', label: 'Audio', size: Math.round(mb * 0.07 * MB) }], ...extra });
  const VIDEO = {
    playlist: false, id: 'aqz-KE-bpKQ', title: 'Big Buck Bunny 60fps 4K - Official Blender Foundation Short Film', uploader: 'Blender', duration: 635, thumbnail: thumb, chapters: 6,
    subtitles: [{ code: 'en', name: 'English', auto: false }, { code: 'de', name: 'German', auto: false }, { code: 'fr', name: 'French', auto: false }, { code: 'ms', name: 'Malay', auto: false }],
    signedIn: new URLSearchParams(location.search).get('signin') ? 'youtube.com' : undefined,
    webpageUrl: 'https://www.youtube.com/watch?v=aqz-KE-bpKQ', site: 'Youtube', live: false, hasFfmpeg: true,
    choices: [
      vc('2160p60', 2160, 'MP4 · AV1 · AAC', 689.2), vc('1440p60', 1440, 'MP4 · AV1 · AAC', 307.9), vc('1080p60', 1080, 'MP4 · H.264 · AAC', 255.5, { recommended: true }),
      vc('720p60', 720, 'MP4 · H.264 · AAC', 153.3), vc('480p', 480, 'MP4 · H.264 · AAC', 36.7), vc('360p', 360, 'MP4 · H.264 · AAC', 27.2),
      vc('240p', 240, 'MP4 · H.264 · AAC', 18.7), vc('144p', 144, 'MP4 · H.264 · AAC', 13.9),
      { id: 'a-m4a', kind: 'audio', label: 'Audio only', ext: 'm4a', format: '140', detail: 'M4A · AAC · 129 kbps', size: Math.round(9.8 * MB), streams: [] },
      { id: 'a-mp3', kind: 'audio', label: 'Audio only', ext: 'mp3', format: '251', mp3: true, detail: 'MP3 · converted, best quality', size: Math.round(9.7 * MB), streams: [] },
    ],
  };
  const pc = (h, kbps, rec) => ({ id: 'p' + h, kind: 'video', label: `Up to ${h}p`, height: h, ext: 'mp4', kbps, format: 'x', detail: h <= 1080 ? 'MP4 · H.264 · AAC where offered' : 'MP4 or MKV · best codec', recommended: !!rec, streamCount: 2 });
  const PL_TITLES = ['Character Modeling Preparation', 'Character Modeling Part 1', 'Character Modeling Part 2', '[Private video]', 'Rigging the Bard', 'Texturing Walkthrough', 'Lighting and Rendering', 'Animation Blocking', 'Final Polish and Compositing'];
  const PLAYLIST = {
    playlist: true, id: 'PLa1F2ddGya_8Pn07ZxzgxFRw5iQbovXZv', title: 'Settlers', uploader: 'Blender', thumbnail: thumb, site: 'YoutubeTab', hasFfmpeg: true,
    webpageUrl: 'https://www.youtube.com/playlist?list=PLa1F2ddGya_8Pn07ZxzgxFRw5iQbovXZv', count: PL_TITLES.length, truncated: false,
    entries: PL_TITLES.map((t, i) => ({ index: i + 1, id: 'v' + i, url: 'https://www.youtube.com/watch?v=v' + i, title: t.startsWith('[') ? t : 'Settlers - ' + t, duration: t.startsWith('[') ? 0 : 600 + i * 431, uploader: 'Blender', available: !t.startsWith('[') })),
    choices: [pc(2160, 16000), pc(1440, 8000), pc(1080, 3500, true), pc(720, 2000), pc(480, 750), pc(360, 500),
      { id: 'pa-m4a', kind: 'audio', label: 'Audio only', ext: 'm4a', kbps: 130, format: 'x', detail: 'M4A · AAC', streamCount: 1 },
      { id: 'pa-mp3', kind: 'audio', label: 'Audio only', ext: 'mp3', kbps: 245, mp3: true, format: 'x', detail: 'MP3 · converted, best quality', streamCount: 1 }],
  };
  const upMode = new URLSearchParams(location.search).get('update');
  let UPDATE = upMode === 'off' ? { state: 'off', current: '0.2.0' }
    : upMode === 'ready' ? { state: 'ready', current: '0.2.0', version: '0.3.0', percent: 100, notes: 'Floating video button\nSign-in videos' }
    : { state: 'idle', current: '0.2.0' };
  window.strata = {
    list: () => ok(items), settings: () => ok(settings),
    setSettings: (p) => { Object.assign(settings, p); emit('settings', clone(settings)); return ok(settings); },
    inspect: (o) => new Promise((r) => setTimeout(() => r({ url: o.url, filename: 'Kdenlive-25.08-x64.exe', size: 132 * MB, resumable: true, type: 'application/x-msdownload', category: 'programs', dir: settings.downloadRoot + '\\Programs' }), 500)),
    add: (o) => ok({}), start: () => ok(), pause: () => ok(), pauseAll: () => ok(), remove: () => ok(), removeCompleted: () => ok(),
    update: () => ok(), rename: () => ok(), refreshAddress: () => ok(), redownload: () => ok(), setQueued: () => ok(),
    startQueue: () => ok(), stopQueue: () => ok(), queueState: () => ok(queue), openFile: () => ok(), openFolder: () => ok(),
    // video downloads: ?tools=missing shows the setup dialog first
    videoTools: () => ok(tools),
    videoInstall: (which) => new Promise((res) => {
      let step = 0, got = 0;
      const names = which.map((w) => (w === 'ytdlp' ? 'yt-dlp' : 'ffmpeg')), sizes = which.map((w) => (w === 'ytdlp' ? 23 * MB : 80 * MB));
      const tick = setInterval(() => {
        got += 6 * MB;
        if (got >= sizes[step]) { got = 0; step++; }
        if (step >= names.length) { clearInterval(tick); tools = { ...tools, ytdlp: { installed: true, version: '2026.11.23' }, ffmpeg: { ...tools.ffmpeg, installed: true, version: 'N-129461' } }; emit('video-tools', null); return res(clone(tools)); }
        emit('video-tools', { step: step + 1, of: names.length, name: names[step], phase: 'download', received: got, total: sizes[step] });
      }, 120);
    }),
    videoInfo: (url) => new Promise((r) => setTimeout(() => r(/\/playlist\?/.test(url) ? clone(PLAYLIST)
      : { ...clone(VIDEO), playlistUrl: /[?&]list=PL/.test(url) ? PLAYLIST.webpageUrl : '' }), 700)),
    addVideo: (o) => ok({}),
    // updates: ?update=ready shows a downloaded update, ?update=off a build without a release address
    updateState: () => ok(UPDATE),
    checkUpdate: () => {
      if (UPDATE.state === 'off') return ok(UPDATE);
      UPDATE = { ...UPDATE, state: 'checking' }; emit('update', clone(UPDATE));
      setTimeout(() => { UPDATE = { ...UPDATE, state: 'downloading', version: '0.3.0', percent: 0, notes: 'Floating video button\nSign-in videos\nSubtitles and chapters' }; emit('update', clone(UPDATE)); }, 600);
      let pct = 0;
      const t = setInterval(() => { pct += 20; UPDATE = { ...UPDATE, percent: Math.min(100, pct) }; if (pct >= 100) { clearInterval(t); UPDATE = { ...UPDATE, state: 'ready' }; } emit('update', clone(UPDATE)); }, 500);
      return ok(UPDATE);
    },
    installUpdate: () => ok(),
    addVideoPlaylist: (o) => { console.log('addVideoPlaylist', JSON.stringify(o).slice(0, 600)); return ok(o.entries.map(() => ({}))); },
    chooseFolder: () => ok(null), diskInfo: () => ok({ free: 88.9 * GB, total: 475 * GB, root: 'C:\\' }), showProgress: () => ok(), showMain: () => ok(), clipboard: () => ok('https://files.kde.org/kdenlive/release/Kdenlive-25.08-x64.exe'),
    copy: () => ok(), openExternal: () => ok(), openExtensionFolder: () => ok(), info: () => ok({ version: '0.1.0', platform: 'win32', dark: false, bridgePort: 6830 }),
    win: () => {}, setTitle: () => {}, fitHeight: () => {},
    on: (ev, cb) => { (listeners[ev] = listeners[ev] || []).push(cb); return () => {}; },
  };
})();
