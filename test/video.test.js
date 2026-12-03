'use strict';
const test = require('node:test');
const assert = require('node:assert');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { verifyDetached } = require('../src/main/video/pgp');
const { hashFromList } = require('../src/main/video/tools');
const { buildChoices, parseProgress, cleanError, summarize, playlistOf, tagArgs } = require('../src/main/video/ytdlp');
const { DownloadManager } = require('../src/main/engine/manager');

const FIX = path.join(__dirname, 'fixtures');
const SUMS = fs.readFileSync(path.join(FIX, 'ytdlp-SHA2-256SUMS'));
const SIG = fs.readFileSync(path.join(FIX, 'ytdlp-SHA2-256SUMS.sig'));
const YT = JSON.parse(fs.readFileSync(path.join(FIX, 'youtube-formats.json'), 'utf8'));
const PL = JSON.parse(fs.readFileSync(path.join(FIX, 'youtube-playlist.json'), 'utf8'));

test("yt-dlp's checksum list verifies against its signing key, and a changed list does not", () => {
  assert.strictEqual(verifyDetached(SUMS, SIG), true);
  const changed = Buffer.from(SUMS);
  changed[3] ^= 1;
  assert.strictEqual(verifyDetached(changed, SIG), false);
  assert.strictEqual(verifyDetached(SUMS, Buffer.from('not a signature')), false);
});

test('a file hash is looked up by exact name in a checksum list', () => {
  const list = SUMS.toString('utf8');
  assert.match(hashFromList(list, 'yt-dlp.exe'), /^[a-f0-9]{64}$/);
  assert.notStrictEqual(hashFromList(list, 'yt-dlp.exe'), hashFromList(list, 'yt-dlp_x86.exe'));
  assert.strictEqual(hashFromList(list, 'yt-dlp.ex'), null);
});

test('quality choices: one per height, compatible picks, stereo audio, recommended 1080p', () => {
  const c = buildChoices(YT.formats, YT.duration, true);
  const video = c.filter((x) => x.kind === 'video');
  assert.deepStrictEqual(video.map((x) => x.height), [2160, 1440, 1080, 720, 480, 360, 240, 144]);
  const hd = video.find((x) => x.height === 1080);
  assert.strictEqual(hd.recommended, true);
  assert.strictEqual(hd.label, '1080p60');
  assert.match(hd.format, /^299\+140\//); // H.264 + stereo AAC, not the 5.1 track
  assert.strictEqual(hd.ext, 'mp4');
  assert.strictEqual(hd.streams.length, 2);
  assert.ok(hd.size > 200 * 1048576 && hd.size < 300 * 1048576);
  assert.ok(!c.some((x) => /-drc/.test(x.format)), 'no DRC audio');
  assert.deepStrictEqual(c.filter((x) => x.kind === 'audio').map((x) => x.ext), ['m4a', 'mp3']);
});

test('without ffmpeg only formats that already carry sound are offered', () => {
  const c = buildChoices(YT.formats, YT.duration, false);
  assert.deepStrictEqual(c.map((x) => x.format.split('/')[0]), ['18', '140/ba[ext=m4a]'.split('/')[0]]);
  assert.ok(!c.some((x) => x.mp3));
});

test('a site with plain files and no picture heights still gets choices', () => {
  const c = buildChoices([{ format_id: '0', ext: 'ogv' }, { format_id: '1', ext: 'mp4', filesize: 100 }], 0, true);
  assert.deepStrictEqual(c.map((x) => [x.label, x.format]), [['Best available', '1'], ['OGV version', '0']]);
});

test("yt-dlp's progress lines and errors are read", () => {
  assert.deepStrictEqual(parseProgress('@@P downloading|1024|18294110|NA|277596.1|134'), { status: 'downloading', downloaded: 1024, total: 18294110, speed: 277596.1, formatId: '134' });
  assert.strictEqual(parseProgress('@@P downloading|1|2|NA|3|140|none').audio, true);
  assert.strictEqual(parseProgress('@@P downloading|1|2|NA|3|134|avc1.4d401e').audio, false);
  assert.deepStrictEqual(parseProgress('@@P downloading|5000|NA|90000.5|NA|NA'), { status: 'downloading', downloaded: 5000, total: 90001, speed: 0, formatId: '' });
  assert.strictEqual(parseProgress('[download] Destination: x.mp4'), null);
  assert.strictEqual(cleanError('WARNING: x\nERROR: [youtube] abcdefghijk: Video unavailable. This video is private'), 'This video is private or for members only.');
  assert.strictEqual(cleanError('ERROR: [youtube] abcdefghijk: Video unavailable'), 'This video is unavailable.');
  assert.match(cleanError('ERROR: Unsupported URL: https://example.com/'), /couldn't find a video/);
});

test('a video download is saved and restored, and deleting it clears only its leftovers', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'strata-video-'));
  const store = path.join(dir, 'store.json');
  const m = new DownloadManager(store);
  await m.load();
  m.setSettings({ downloadRoot: dir });
  const choice = buildChoices(YT.formats, YT.duration, true).find((x) => x.height === 720);
  const s = m.addVideo({ url: 'https://www.youtube.com/watch?v=aqz-KE-bpKQ', title: 'Big Buck: Bunny?', choice, start: false });
  assert.strictEqual(s.kind, 'video');
  assert.strictEqual(s.filename, 'Big Buck_ Bunny_.mp4');
  assert.strictEqual(s.dir, path.join(dir, 'Video'));
  assert.strictEqual(s.segments.length, 2);
  assert.strictEqual(s.status, 'paused');
  await m.saveNow();
  await m.shutdown();

  const m2 = new DownloadManager(store);
  await m2.load();
  const d = m2.get(s.id);
  assert.strictEqual(d.kind, 'video');
  assert.strictEqual(d.format, choice.format);
  assert.deepStrictEqual(d.streams.map((x) => x.label), ['Video 720p60', 'Audio']);
  await assert.rejects(() => m2.refreshAddress(s.id, 'https://example.com/'), /Videos don't need this/);

  fs.mkdirSync(d.dir, { recursive: true });
  const keep = ['Big Buck_ Bunny_ (old).mp4', 'Other.f298.mp4.part'];
  const leftovers = ['Big Buck_ Bunny_.f298.mp4.part', 'Big Buck_ Bunny_.f140.m4a', 'Big Buck_ Bunny_.f298.mp4.ytdl', 'Big Buck_ Bunny_.temp.mp4'];
  for (const n of [...keep, ...leftovers]) fs.writeFileSync(path.join(d.dir, n), 'x');
  await m2.remove([s.id]);
  assert.deepStrictEqual(fs.readdirSync(d.dir).sort(), keep.sort());
  await m2.shutdown();
});

test('a playlist is listed with its videos, and its choices are quality ceilings', () => {
  const j = structuredClone(PL);
  j.entries.push({ _type: 'url', ie_key: 'Youtube', id: 'xxxxxxxxxxx', url: 'https://www.youtube.com/watch?v=xxxxxxxxxxx', title: '[Private video]', duration: null });
  const p = summarize(j, true);
  assert.strictEqual(p.playlist, true);
  assert.strictEqual(p.title, 'Settlers');
  assert.strictEqual(p.uploader, 'Blender');
  assert.strictEqual(p.count, 8);
  assert.strictEqual(p.entries.length, 9);
  assert.deepStrictEqual(p.entries[0], { index: 1, id: 'BIRCCQHz-B8', url: 'https://www.youtube.com/watch?v=BIRCCQHz-B8', title: 'Settlers - Character Modeling Preparation', duration: 1103, uploader: 'Blender', available: true });
  assert.strictEqual(p.entries[8].available, false);
  assert.match(p.thumbnail, /^https:\/\/i\.ytimg\.com\//);
  const hd = p.choices.find((c) => c.recommended);
  assert.strictEqual(hd.label, 'Up to 1080p');
  assert.match(hd.format, /^bv\*\[height<=1080\]\[vcodec\^=avc1\]\+ba\[ext=m4a\]\//);
  assert.deepStrictEqual(summarize(j, false).choices.map((c) => c.format), ['b', 'ba[ext=m4a]/ba']);
});

test("a YouTube video link that names a playlist leads to that playlist (but not to a mix)", () => {
  assert.strictEqual(playlistOf('https://www.youtube.com/watch?v=BIRCCQHz-B8&list=PLa1F2ddGya_8Pn07ZxzgxFRw5iQbovXZv&index=2'), 'https://www.youtube.com/playlist?list=PLa1F2ddGya_8Pn07ZxzgxFRw5iQbovXZv');
  assert.strictEqual(playlistOf('https://www.youtube.com/watch?v=BIRCCQHz-B8&list=RDBIRCCQHz-B8'), '');
  assert.strictEqual(playlistOf('https://www.youtube.com/watch?v=BIRCCQHz-B8'), '');
  assert.strictEqual(playlistOf('https://vimeo.com/123?list=PLx'), '');
});

test('playlist videos are tagged as an album, with text kept literal', () => {
  const a = tagArgs({ ext: 'mp4', playlist: { title: 'Demos: 100% C:\\x', uploader: 'Blender', index: 3, count: 12 } });
  assert.deepStrictEqual(a.slice(0, 5), ['--embed-metadata', '--embed-chapters', '--embed-thumbnail', '--convert-thumbnails', 'jpg']);
  const pm = a.filter((_, k) => a[k - 1] === '--parse-metadata');
  assert.deepStrictEqual(pm, ['@@Demos\\: 100%% C\\:/x:@@(?P<album>.*)', '@@3/12:@@(?P<track_number>.*)', '@@Blender:@@(?P<album_artist>.*)']);
  assert.deepStrictEqual(tagArgs({ ext: 'webm' }), ['--embed-metadata', '--embed-chapters']); // webm can't hold cover art
});

test('a playlist becomes numbered, queued videos in one folder, with an .m3u8 of the finished ones', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'strata-pl-'));
  const store = path.join(dir, 'store.json');
  const m = new DownloadManager(store);
  await m.load();
  m.setSettings({ downloadRoot: dir });
  const p = summarize(PL, true);
  const choice = p.choices.find((c) => c.id === 'pa-mp3');
  const picked = [p.entries[1], p.entries[7]];
  const added = await m.addVideoPlaylist({ playlist: { id: p.id, title: 'Settlers: Act/1', uploader: p.uploader, count: p.count }, entries: picked, choice, start: false });
  const folder = path.join(dir, 'Music', 'Settlers_ Act_1');
  assert.deepStrictEqual(added.map((s) => [s.dir, s.filename, s.status]), [
    [folder, '02 - Settlers - Character Modeling Setup.mp3', 'queued'],
    [folder, '08 - Settlers - _Gabby_ Character creation.mp3', 'queued']]);
  assert.strictEqual(added[0].size, Math.round(927 * 245 * 125)); // estimated from the length
  await m.saveNow();
  await m.shutdown();

  const m2 = new DownloadManager(store);
  await m2.load();
  const [a, b] = added.map((s) => m2.get(s.id));
  assert.deepStrictEqual([a.playlist.index, a.playlist.count, a.playlist.title, a.streamCount], [2, 8, 'Settlers: Act/1', 1]);
  b.status = 'completed';
  await m2.writePlaylistFile(b.playlist.key);
  const m3u = fs.readFileSync(path.join(folder, 'Settlers_ Act_1.m3u8'), 'utf8');
  assert.strictEqual(m3u, '#EXTM3U\r\n#PLAYLIST:Settlers: Act/1\r\n#EXTINF:826,Settlers - "Gabby" Character creation\r\n08 - Settlers - _Gabby_ Character creation.mp3\r\n');
  a.status = 'completed';
  await m2.writePlaylistFile(a.playlist.key);
  assert.match(fs.readFileSync(path.join(folder, 'Settlers_ Act_1.m3u8'), 'utf8'), /^#EXTM3U\r\n#PLAYLIST:.*\r\n#EXTINF:927,.*\r\n02 - .*\r\n#EXTINF:826,.*\r\n08 - /);
  await m2.shutdown();
});
