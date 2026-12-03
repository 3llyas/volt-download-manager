'use strict';
const test = require('node:test');
const assert = require('node:assert');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { normalize, toNetscape, CookieJar, NEEDS_SIGN_IN } = require('../src/main/video/cookies');
const { subtitleList, subArgs, tagArgs, cleanError, buildChoices } = require('../src/main/video/ytdlp');
const { DownloadManager } = require('../src/main/engine/manager');

const YT = JSON.parse(fs.readFileSync(path.join(__dirname, 'fixtures', 'youtube-formats.json'), 'utf8'));

test('browser cookies become a Netscape cookie file, and unsafe ones are dropped', () => {
  const list = normalize([
    { domain: '.youtube.com', hostOnly: false, path: '/', secure: true, httpOnly: true, expires: 1900000000.7, name: 'SID', value: 'abc' },
    { domain: 'www.youtube.com', hostOnly: true, path: '/', secure: false, httpOnly: false, expires: 0, name: 'PREF', value: 'f6=4' },
    { domain: '.evil\tcom', name: 'x', value: 'y' },
    { domain: '.youtube.com', name: 'bad', value: 'line\nbreak' },
    { domain: '', name: 'nodomain', value: 'v' },
  ]);
  assert.strictEqual(list.length, 2);
  assert.strictEqual(toNetscape(list).split('\n').slice(3, 5).join('\n'),
    '#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1900000000\tSID\tabc\nwww.youtube.com\tFALSE\t/\tFALSE\t0\tPREF\tf6=4');
});

test('cookies are kept under a token for an hour, and only a sign-in error asks for them', () => {
  const jar = new CookieJar();
  assert.strictEqual(jar.put([]), '');
  const t = jar.put([{ domain: '.instagram.com', name: 'sessionid', value: 'v' }], 'instagram.com');
  assert.match(t, /^[0-9a-f]{24}$/);
  assert.strictEqual(jar.get(t).host, 'instagram.com');
  jar.items.get(t).at -= 3601e3;
  assert.strictEqual(jar.get(t), null);
  assert.strictEqual(jar.get('nope'), null);
  for (const e of ['Sign in to confirm your age', 'Instagram sent an empty media response. use --cookies-from-browser or --cookies for the authentication', 'This video is private', 'Join this channel to get access to members-only content', "Sign in to confirm you're not a bot"]) assert.ok(NEEDS_SIGN_IN.test(e), e);
  for (const e of ['Video unavailable', 'Unsupported URL: https://example.com/', 'HTTP Error 404: Not Found']) assert.ok(!NEEDS_SIGN_IN.test(e), e);
  assert.strictEqual(cleanError('ERROR: [Instagram] C9K: Instagram sent an empty media response. use --cookies-from-browser or --cookies'), 'The site wants you to sign in before it shows this video.');
});

test("subtitles: written ones by name, the video's own language first, plus its automatic captions", () => {
  const j = {
    language: 'en',
    subtitles: { fr: [{ ext: 'vtt', name: 'French' }], en: [{ ext: 'vtt', name: 'English' }], live_chat: [{ ext: 'json' }], de: [{ ext: 'vtt', name: 'German' }] },
    automatic_captions: { 'en-orig': [{ ext: 'vtt', name: 'English (Original)' }], fr: [{ ext: 'vtt', name: 'French' }] },
  };
  assert.deepStrictEqual(subtitleList(j).map((x) => x.code), ['en', 'fr', 'de']); // en first; no auto English as a written one exists
  const auto = subtitleList({ language: 'en', automatic_captions: j.automatic_captions });
  assert.deepStrictEqual(auto, [{ code: 'en-orig', name: 'English (auto-generated)', auto: true }]);
  assert.deepStrictEqual(subtitleList({}), []);
});

test('subtitle and chapter options for yt-dlp', () => {
  const v = (subs, ext = 'mp4', extra = {}) => ({ ext, category: 'video', subs, ...extra });
  assert.deepStrictEqual(subArgs(v({ langs: ['fr'], auto: false }), true), ['--write-subs', '--sub-langs', 'fr', '--embed-subs']);
  assert.deepStrictEqual(subArgs(v({ langs: ['en-orig'], auto: true }), true), ['--write-auto-subs', '--sub-langs', 'en-orig', '--embed-subs']);
  assert.deepStrictEqual(subArgs(v({ langs: ['en'], auto: 'fallback', embed: false }), true), ['--write-subs', '--write-auto-subs', '--sub-langs', 'en', '--convert-subs', 'srt']);
  assert.deepStrictEqual(subArgs(v({ langs: ['en'] }), false), ['--write-subs', '--sub-langs', 'en']); // no ffmpeg: the site's own file
  assert.deepStrictEqual(subArgs(v({ langs: ['en'] }, 'mp3', { mp3: true, category: 'music' }), true), []);
  assert.deepStrictEqual(subArgs(v(null), true), []);
  assert.ok(tagArgs({ ext: 'mp4' }).includes('--embed-chapters'));
});

test('a video that needed a sign-in keeps its cookies in a file until it is removed', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'strata-signin-'));
  const m = new DownloadManager(path.join(dir, 'store.json'));
  await m.load();
  m.setSettings({ downloadRoot: dir });
  const choice = buildChoices(YT.formats, YT.duration, true).find((x) => x.height === 480);
  const cookies = normalize([{ domain: '.youtube.com', name: 'SID', value: 'abc', secure: true, expires: 1900000000 }]);
  const s = m.addVideo({ url: 'https://www.youtube.com/watch?v=aqz-KE-bpKQ', title: 'Members video', choice, start: false, cookies, subs: { langs: ['fr'], auto: false } });
  const d = m.get(s.id);
  assert.strictEqual(d.cookieFile, path.join(dir, 'cookies', `${s.id}.txt`));
  assert.match(fs.readFileSync(d.cookieFile, 'utf8'), /\.youtube\.com\tTRUE\t\/\tTRUE\t1900000000\tSID\tabc/);
  assert.deepStrictEqual(d.subs, { langs: ['fr'], auto: false, embed: true });
  const plain = m.addVideo({ url: 'https://www.youtube.com/watch?v=x', title: 'Public', choice, start: false });
  assert.strictEqual(m.get(plain.id).cookieFile, '');
  const audio = m.addVideo({ url: 'https://www.youtube.com/watch?v=y', title: 'Song', choice: { ...choice, kind: 'audio', ext: 'm4a' }, start: false, subs: { langs: ['fr'] } });
  assert.strictEqual(m.get(audio.id).subs, null); // no subtitles on audio
  const file = d.cookieFile;
  await m.remove([s.id]);
  assert.strictEqual(fs.existsSync(file), false);
  await m.shutdown();
});

test("the updater's errors read plainly", () => {
  // electron-updater needs Electron; its message helper doesn't
  const Module = require('module');
  const orig = Module._load;
  Module._load = function (req, ...rest) { return req === 'electron' ? { app: { getVersion: () => '0.0.0' } } : orig.call(this, req, ...rest); };
  try {
    const { friendly } = require('../src/main/updater');
    assert.match(friendly(new Error('getaddrinfo ENOTFOUND github.com')), /Couldn't reach/);
    assert.match(friendly(new Error('HttpError: 404 "Not Found" Cannot find latest.yml')), /No release has been published/);
    assert.match(friendly(new Error('sha512 checksum mismatch, expected x')), /damaged/);
  } finally { Module._load = orig; }
});
