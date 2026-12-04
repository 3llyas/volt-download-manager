//! One video download: a yt-dlp run shown as a row of the download list (port of
//! VideoDownload in src/main/video/ytdlp.js). Each of the video's streams (picture, sound) is a
//! band of the segment bar. yt-dlp resumes its own partial files, so pausing stops the process
//! and starting runs it again.

use super::tools::Tools;
use super::ytdlp::{clean_error, parse_progress, sub_args, tag_args, Subs, TagPlaylist, SUB_EXTS, TEMPLATE};
use crate::engine::download::DlEvent;
use crate::engine::util::{now_ms, sanitize_filename};
use crate::engine::Shared;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

fn neg1() -> i64 {
    -1
}
fn one() -> u32 {
    1
}
fn video_kind() -> String {
    "video".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Stream {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub done: i64,
}

/// A video saved as part of a playlist.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistInfo {
    pub key: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub uploader: String,
    #[serde(default)]
    pub count: u64,
    #[serde(default)]
    pub m3u: bool,
    #[serde(default)]
    pub index: u64,
    #[serde(default)]
    pub duration: Option<f64>,
}

/// What is saved in volt-store.json, as 0.3 saves it. Unknown fields are kept in `extra`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoRecord {
    #[serde(default = "video_kind")]
    pub kind: String,
    pub id: String,
    pub url: String,
    #[serde(default)]
    pub title: String,
    pub filename: String,
    pub dir: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "neg1")]
    pub size: i64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub added: i64,
    #[serde(default)]
    pub last_try: Option<i64>,
    #[serde(default)]
    pub completed_at: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub queued: bool,
    #[serde(default)]
    pub speed_limit: u32,
    #[serde(default)]
    pub elapsed: i64,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub format_label: String,
    #[serde(default)]
    pub mp3: bool,
    #[serde(default)]
    pub ext: String,
    #[serde(default)]
    pub streams: Vec<Stream>,
    #[serde(default = "one")]
    pub stream_count: u32,
    #[serde(default)]
    pub playlist: Option<PlaylistInfo>,
    #[serde(default)]
    pub subs: Option<Subs>,
    /// The browser's cookies for the site, when the video needs a sign-in (deleted when done).
    #[serde(default)]
    pub cookie_file: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl VideoRecord {
    pub fn active(&self) -> bool {
        matches!(self.status.as_str(), "downloading" | "connecting" | "finishing")
    }
    /// The file name without its extension (yt-dlp's output template is `<base>.%(ext)s`).
    pub fn base(&self) -> String {
        match self.filename.rfind('.') {
            Some(i) if i > 0 => self.filename[..i].to_string(),
            _ => self.filename.clone(),
        }
    }
    pub fn final_path(&self) -> PathBuf {
        Path::new(&self.dir).join(&self.filename)
    }
    pub fn downloaded(&self) -> i64 {
        if self.status == "completed" {
            return self.size.max(0);
        }
        self.streams.iter().map(|s| if s.size > 0 { s.done.min(s.size) } else { s.done }).sum()
    }
    pub fn total_size(&self) -> i64 {
        let t: i64 = self.streams.iter().map(|s| s.size.max(0)).sum();
        // until every stream has started, the estimate made when it was added is the better total
        if (self.streams.len() as u32) < self.stream_count && self.size > t {
            return self.size;
        }
        if t > 0 { t } else { self.size }
    }
    fn music(&self) -> bool {
        self.category == "music" || self.mp3
    }
}

struct State {
    rec: VideoRecord,
    /// yt-dlp's process while it runs.
    pid: Option<u32>,
    /// A run is under way (from start until its process has ended).
    running: bool,
    stopping: bool,
    /// Start again once stopped (a new speed limit: yt-dlp takes its limit at start).
    restart: bool,
    speed: f64,
    note: String,
    /// The stream downloading now (-1: none).
    current: i64,
    run_start: Option<i64>,
    last_error: String,
    sub_phase: bool,
    postprocess_failed: bool,
    embedding_subs: bool,
}

pub struct VideoDownload {
    pub id: String,
    state: Mutex<State>,
    shared: Arc<Shared>,
}

impl VideoDownload {
    pub fn new(mut rec: VideoRecord, shared: Arc<Shared>) -> Arc<Self> {
        rec.kind = "video".into();
        if rec.status.is_empty() || rec.active() {
            rec.status = "paused".into();
        }
        if rec.category.is_empty() {
            rec.category = "video".into();
        }
        if rec.added == 0 {
            rec.added = now_ms();
        }
        if rec.ext.is_empty() {
            rec.ext = crate::engine::util::ext_of(&rec.filename);
            if rec.ext.is_empty() {
                rec.ext = "mp4".into();
            }
        }
        if rec.format.is_empty() {
            rec.format = "bv*+ba/b".into();
        }
        if rec.stream_count == 0 {
            rec.stream_count = (rec.streams.len() as u32).max(1);
        }
        Arc::new(VideoDownload {
            id: rec.id.clone(),
            state: Mutex::new(State {
                rec,
                pid: None,
                running: false,
                stopping: false,
                restart: false,
                speed: 0.0,
                note: String::new(),
                current: -1,
                run_start: None,
                last_error: String::new(),
                sub_phase: false,
                postprocess_failed: false,
                embedding_subs: false,
            }),
            shared,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub fn record(&self) -> VideoRecord {
        self.lock().rec.clone()
    }

    pub fn with_record<R>(&self, f: impl FnOnce(&mut VideoRecord) -> R) -> R {
        f(&mut self.lock().rec)
    }

    pub fn active(&self) -> bool {
        self.lock().rec.active()
    }

    pub fn status(&self) -> String {
        self.lock().rec.status.clone()
    }

    pub fn tools(&self) -> Tools {
        Tools::new(self.shared.data_dir.join("tools"))
    }

    /// Speed, size and bytes done, if it is running.
    pub fn activity(&self) -> Option<(f64, i64, i64)> {
        let st = self.lock();
        st.rec.active().then(|| (st.speed, st.rec.total_size(), st.rec.downloaded()))
    }

    pub fn snapshot(&self) -> Value {
        let st = self.lock();
        let rec = &st.rec;
        let completed = rec.status == "completed";
        let size = if completed { rec.size } else { rec.total_size() };
        let downloaded = rec.downloaded();
        // each stream is a band of the segment bar
        let mut at = 0i64;
        let segments: Vec<Value> = rec
            .streams
            .iter()
            .map(|s| {
                let len = (if s.size > 0 { s.size } else { s.done }).max(1);
                let pos = at + if completed { len } else { len.min(s.done) };
                let seg = json!({ "start": at, "end": at + len - 1, "pos": pos, "label": s.label });
                at += len;
                seg
            })
            .collect();
        let active = rec.active();
        let speed = if active { st.speed } else { 0.0 };
        let eta = if rec.status == "downloading" && speed > 0.0 && size > 0 { (size - downloaded).max(0) as f64 / speed } else { -1.0 };
        let connections: Vec<i64> = if rec.status == "downloading" && st.current >= 0 { vec![st.current] } else { Vec::new() };
        let elapsed = rec.elapsed + st.run_start.map(|t| now_ms() - t).unwrap_or(0);
        let mut v = serde_json::to_value(rec).unwrap_or(Value::Null);
        if let Value::Object(o) = &mut v {
            o.remove("cookieFile");
            o.insert("size".into(), size.into());
            o.insert("downloaded".into(), downloaded.into());
            o.insert("resumable".into(), true.into());
            o.insert("referrer".into(), "".into());
            o.insert("finalUrl".into(), Value::Null);
            o.insert("maxConnections".into(), Value::Null);
            o.insert("segments".into(), Value::Array(segments));
            o.insert("connections".into(), json!(connections));
            o.insert("speed".into(), speed.into());
            o.insert("eta".into(), eta.into());
            o.insert("note".into(), (if active { st.note.clone() } else { String::new() }).into());
            o.insert("elapsed".into(), elapsed.into());
        }
        v
    }

    pub fn changed(&self, persist: bool) {
        let _ = self.shared.tx.send(DlEvent::Changed { id: self.id.clone(), persist });
    }

    fn send(&self, ev: DlEvent) {
        let _ = self.shared.tx.send(ev);
    }

    pub fn set_speed_limit(self: &Arc<Self>, kbps: u32) {
        let downloading = {
            let mut st = self.lock();
            st.rec.speed_limit = kbps;
            let d = st.rec.status == "downloading";
            if d {
                st.restart = true;
            }
            d
        };
        self.changed(true);
        if downloading {
            self.pause();
        }
    }

    pub fn suggest_name(&self, name: &str) {
        let mut st = self.lock();
        let clean = sanitize_filename(name);
        let stem = match clean.rfind('.') {
            Some(i) if i > 0 => clean[..i].to_string(),
            _ => clean,
        };
        st.rec.filename = format!("{stem}.{}", st.rec.ext);
    }

    // ------------------------------------------------------------------ running yt-dlp

    pub fn start(self: &Arc<Self>) {
        {
            let mut st = self.lock();
            if st.rec.active() || st.rec.status == "completed" || st.running {
                return;
            }
            if !self.tools().ytdlp_path().exists() {
                drop(st);
                self.fail("Video downloads need yt-dlp. Open Add URL › Video to set it up.".into());
                return;
            }
            st.stopping = false;
            st.restart = false;
            st.running = true;
            st.rec.error = None;
            st.last_error.clear();
            st.sub_phase = false;
            st.postprocess_failed = false;
            st.rec.status = "connecting".into();
            st.note = "Reading the video page…".into();
            st.rec.last_try = Some(now_ms());
        }
        self.changed(true);
        let me = self.clone();
        self.shared.rt.spawn(async move { me.run().await });
    }

    fn result_file(&self) -> PathBuf {
        std::env::temp_dir().join(format!("volt-video-{}.txt", self.id))
    }

    /// yt-dlp's options for this download.
    fn args(&self, tools: &Tools, ffmpeg: Option<&Path>) -> Vec<String> {
        let (max_conn, global_limit) = {
            let s = self.shared.settings.read().unwrap();
            let on = s.get("speedLimitEnabled").and_then(Value::as_bool).unwrap_or(false);
            let limit = s.get("speedLimit").and_then(Value::as_u64).unwrap_or(0);
            (s.get("maxConnections").and_then(Value::as_u64).filter(|&n| n > 0).unwrap_or(4), if on { limit } else { 0 })
        };
        let mut st = self.lock();
        let rec = &st.rec;
        let out = Path::new(&rec.dir).join(format!("{}.%(ext)s", rec.base().replace('%', "%%")));
        let limit = if rec.speed_limit > 0 { rec.speed_limit as u64 } else { global_limit };
        let mut args = tools.base_args();
        args.extend(
            [
                "-f", &rec.format, "--no-playlist", "--newline", "--no-mtime", "--continue", "--merge-output-format", "mp4/mkv",
                "--concurrent-fragments", &max_conn.clamp(1, 8).to_string(), "--progress-template", TEMPLATE,
                "--print-to-file", "after_move:filepath", &self.result_file().to_string_lossy(), "-o", &out.to_string_lossy(),
            ]
            .map(String::from),
        );
        if let Some(f) = ffmpeg {
            args.push("--ffmpeg-location".into());
            args.push(f.to_string_lossy().into_owned());
            let pl = rec.playlist.as_ref().map(|p| TagPlaylist { title: &p.title, uploader: &p.uploader, index: p.index, count: p.count });
            args.extend(tag_args(&rec.ext, pl));
        }
        let subs = sub_args(rec.subs.as_ref(), &rec.ext, rec.music(), ffmpeg.is_some());
        let embedding = subs.iter().any(|a| a == "--embed-subs");
        args.extend(subs);
        if !rec.cookie_file.is_empty() && Path::new(&rec.cookie_file).exists() {
            args.push("--cookies".into());
            args.push(rec.cookie_file.clone());
        }
        if limit > 0 {
            args.push("--limit-rate".into());
            args.push(format!("{limit}K"));
        }
        if rec.mp3 {
            args.extend(["-x", "--audio-format", "mp3", "--audio-quality", "0"].map(String::from));
        }
        args.push("--".into());
        args.push(rec.url.clone());
        st.embedding_subs = embedding;
        args
    }

    async fn run(self: Arc<Self>) {
        let tools = self.tools();
        let dir = self.lock().rec.dir.clone();
        if let Err(e) = tokio::fs::create_dir_all(&dir).await {
            self.lock().running = false;
            self.fail(format!("Could not create the folder: {e}"));
            return;
        }
        if self.lock().stopping {
            self.stopped().await;
            return;
        }
        let ffmpeg = tools.ffmpeg_location();
        let args = self.args(&tools, ffmpeg.as_deref());
        let _ = tokio::fs::remove_file(self.result_file()).await;
        let mut child = match super::command(&tools.ytdlp_path(), &args).spawn() {
            Ok(c) => c,
            Err(e) => {
                self.lock().running = false;
                self.fail(format!("Couldn't run yt-dlp: {e}"));
                return;
            }
        };
        {
            let mut st = self.lock();
            st.pid = child.id();
            st.run_start = Some(now_ms());
            if st.stopping {
                if let Some(pid) = st.pid {
                    super::kill_tree(pid);
                }
            }
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        fn pipe<R: tokio::io::AsyncRead + Unpin + Send + 'static>(r: R, tx: tokio::sync::mpsc::UnboundedSender<String>) {
            tokio::spawn(async move {
                let mut reader = BufReader::new(r);
                let mut buf = Vec::new();
                while reader.read_until(b'\n', &mut buf).await.unwrap_or(0) > 0 {
                    for part in String::from_utf8_lossy(&buf).split('\r') {
                        let line = part.trim_end_matches('\n').trim_end();
                        if !line.is_empty() {
                            let _ = tx.send(line.to_string());
                        }
                    }
                    buf.clear();
                }
            });
        }
        if let Some(out) = child.stdout.take() {
            pipe(out, tx.clone());
        }
        if let Some(err) = child.stderr.take() {
            pipe(err, tx.clone());
        }
        drop(tx);
        while let Some(line) = rx.recv().await {
            if let Some(persist) = self.on_line(&line) {
                self.changed(persist);
            }
        }
        let code = child.wait().await.ok().and_then(|s| s.code()).unwrap_or(-1);
        self.on_exit(code).await;
    }

    /// One line of yt-dlp's output. Returns Some(persist) when the row changed.
    pub fn on_line(&self, line: &str) -> Option<bool> {
        static DEST: OnceLock<Regex> = OnceLock::new();
        static SUBFILE: OnceLock<Regex> = OnceLock::new();
        static SLEEP: OnceLock<Regex> = OnceLock::new();
        static POST: OnceLock<Regex> = OnceLock::new();
        let mut st = self.lock();
        // subtitle files download first and report progress without a format: not a stream
        if let Some(c) = re(&DEST, r"^\[download\] Destination: (.+)$").captures(line) {
            st.sub_phase = re(&SUBFILE, SUB_EXTS).is_match(&c[1]);
        }
        if line.starts_with("[info] Writing video subtitles") || line.starts_with("[info] Writing video automatic captions") {
            st.sub_phase = true;
        }
        let p = parse_progress(line);
        let to_downloading = |st: &mut State| -> bool {
            let was = st.rec.status != "downloading";
            st.rec.status = "downloading".into();
            was
        };
        if p.is_some() && st.sub_phase {
            let persist = to_downloading(&mut st);
            st.note = "Downloading subtitles…".into();
            return Some(persist);
        }
        if let Some(c) = re(&SLEEP, r"^\[download\] Sleeping ([\d.]+) seconds").captures(line) {
            let secs = c[1].parse::<f64>().unwrap_or(0.0).round() as i64;
            st.note = format!("Waiting {secs} s, as the site asks…");
            return Some(false);
        }
        if let Some(p) = p {
            let k = match st.rec.streams.iter().position(|s| s.id == p.format_id) {
                Some(k) => k,
                None => {
                    let audio = p.audio.unwrap_or(!st.rec.streams.is_empty() || st.rec.category == "music");
                    let id = if p.format_id.is_empty() { st.rec.streams.len().to_string() } else { p.format_id.clone() };
                    st.rec.streams.push(Stream { id, label: if audio { "Audio" } else { "Video" }.into(), size: 0, done: 0 });
                    st.rec.streams.len() - 1
                }
            };
            {
                let s = &mut st.rec.streams[k];
                if p.total > 0 {
                    s.size = p.total;
                }
                s.done = if p.status == "finished" { if s.size > 0 { s.size } else { p.downloaded } } else { p.downloaded };
            }
            st.current = k as i64;
            st.speed = p.speed;
            let persist = to_downloading(&mut st);
            let n = st.rec.streams.len();
            let what = if st.rec.streams[k].label.to_lowercase().starts_with("audio") { "audio" } else { "video" };
            st.note = if n > 1 { format!("Downloading {what} ({} of {n})", k + 1) } else { "Downloading".into() };
            return Some(persist);
        }
        if line.starts_with("ERROR:") {
            st.last_error = clean_error(line);
            if st.rec.status == "finishing" && re(&POST, r"(?i)Postprocessing|thumbnail|metadata").is_match(line) {
                st.postprocess_failed = true;
            }
        }
        let note = [
            ("[Merger]", "Joining video and audio…"),
            ("[ExtractAudio]", "Converting to MP3…"),
            ("[EmbedSubtitle]", "Adding subtitles…"),
            ("[SubtitlesConvertor]", "Converting subtitles…"),
            ("[EmbedThumbnail]", "Adding cover art…"),
            ("[Metadata]", "Writing tags and chapters…"),
            ("[Fixup", "Finishing the file…"),
            ("[VideoConvertor]", "Finishing the file…"),
            ("[FFmpeg", "Finishing the file…"),
        ]
        .iter()
        .find(|(p, _)| line.starts_with(p))
        .map(|(_, n)| *n);
        if let Some(note) = note {
            st.rec.status = "finishing".into();
            st.note = note.into();
            st.speed = 0.0;
            return Some(false);
        }
        None
    }

    fn end_run(st: &mut State) {
        st.pid = None;
        if let Some(t) = st.run_start.take() {
            st.rec.elapsed += now_ms() - t;
        }
        st.speed = 0.0;
        st.current = -1;
    }

    /// A run ended because it was paused (or failed while running).
    async fn stopped(self: &Arc<Self>) {
        let restart = {
            let mut st = self.lock();
            Self::end_run(&mut st);
            st.running = false;
            if st.rec.status != "error" {
                st.rec.status = "paused".into();
            }
            std::mem::take(&mut st.restart)
        };
        self.changed(true);
        self.send(DlEvent::Stopped { id: self.id.clone() });
        if restart {
            self.start();
        }
    }

    async fn on_exit(self: &Arc<Self>, code: i32) {
        if self.lock().stopping {
            self.stopped().await;
            return;
        }
        let file = self.result_file();
        let reported = tokio::fs::read_to_string(&file).await.unwrap_or_default();
        let _ = tokio::fs::remove_file(&file).await;
        let mut saved: Option<PathBuf> = reported.lines().map(str::trim).rfind(|l| !l.is_empty()).map(PathBuf::from);
        let (postprocess_failed, last_error) = {
            let mut st = self.lock();
            Self::end_run(&mut st);
            st.running = false;
            (st.postprocess_failed, st.last_error.clone())
        };
        if code != 0 {
            // the video saved, but a finishing touch (tags, cover art) failed: keep the video
            if saved.is_none() && postprocess_failed {
                saved = self.find_saved().await;
            }
            if saved.is_none() {
                self.fail(if last_error.is_empty() { format!("yt-dlp stopped unexpectedly (exit code {code}).") } else { last_error });
                return;
            }
        }
        if let Some(path) = &saved {
            let mut st = self.lock();
            if let Some(d) = path.parent() {
                st.rec.dir = d.to_string_lossy().into_owned();
            }
            if let Some(n) = path.file_name() {
                st.rec.filename = n.to_string_lossy().into_owned();
            }
            st.rec.ext = crate::engine::util::ext_of(&st.rec.filename);
        }
        let final_path = self.lock().rec.final_path();
        let Ok(meta) = tokio::fs::metadata(&final_path).await else {
            self.fail("yt-dlp finished, but Volt couldn't find the saved file.".into());
            return;
        };
        let (embedding, dir, base) = {
            let mut st = self.lock();
            st.rec.size = meta.len() as i64;
            for s in &mut st.rec.streams {
                if s.size > 0 {
                    s.done = s.size;
                }
            }
            st.rec.status = "completed".into();
            st.rec.completed_at = Some(now_ms());
            st.rec.queued = false;
            st.note.clear();
            (st.embedding_subs, st.rec.dir.clone(), st.rec.base())
        };
        self.drop_cookies().await;
        if embedding {
            // subtitles now inside the video: yt-dlp leaves the downloaded file when it also adds cover art
            static SIDE: OnceLock<Regex> = OnceLock::new();
            let side = re(&SIDE, r"(?i)^\.[\w-]+\.(vtt|srt|ttml|json3|srv[123]|ass)$");
            for name in list_dir(&dir).await {
                if let Some(rest) = name.strip_prefix(&format!("{base}.")).map(|r| format!(".{r}")) {
                    if side.is_match(&rest) {
                        let _ = tokio::fs::remove_file(Path::new(&dir).join(&name)).await;
                    }
                }
            }
        }
        self.changed(true);
        self.send(DlEvent::Completed { id: self.id.clone() });
    }

    /// The finished file when yt-dlp couldn't report it: <base>.<ext> for the usual containers.
    async fn find_saved(&self) -> Option<PathBuf> {
        let (dir, base, ext) = {
            let st = self.lock();
            (st.rec.dir.clone(), st.rec.base(), st.rec.ext.clone())
        };
        for e in [ext.as_str(), "mp4", "mkv", "webm", "m4a", "mp3", "opus", "mov"] {
            let f = Path::new(&dir).join(format!("{base}.{e}"));
            if tokio::fs::metadata(&f).await.is_ok_and(|m| m.len() > 0) {
                return Some(f);
            }
        }
        None
    }

    pub fn pause(self: &Arc<Self>) {
        let mut st = self.lock();
        if !st.rec.active() {
            if st.rec.status == "queued" || st.rec.status == "error" {
                st.rec.status = "paused".into();
                drop(st);
                self.changed(true);
            }
            return;
        }
        st.stopping = true;
        match (st.pid, st.running) {
            (Some(pid), _) => super::kill_tree(pid),
            (None, false) => {
                drop(st);
                let me = self.clone();
                self.shared.rt.spawn(async move { me.stopped().await });
            }
            // between start and yt-dlp's launch: the run sees `stopping` and ends
            (None, true) => {}
        }
    }

    fn fail(&self, err: String) {
        {
            let mut st = self.lock();
            if st.rec.status == "error" {
                return;
            }
            if let Some(pid) = st.pid {
                st.stopping = true;
                super::kill_tree(pid);
            }
            if let Some(t) = st.run_start.take() {
                st.rec.elapsed += now_ms() - t;
            }
            st.speed = 0.0;
            st.rec.status = "error".into();
            st.rec.error = Some(err.clone());
            st.note.clear();
        }
        self.changed(true);
        self.send(DlEvent::Failed { id: self.id.clone(), error: err });
    }

    /// Wait (up to `max`) for a pause to land.
    pub async fn wait_until_stopped(&self, max: Duration) {
        let until = Instant::now() + max;
        while Instant::now() < until {
            {
                let st = self.lock();
                if !st.rec.active() && !st.running {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// yt-dlp's leftovers for this download: name.f137.mp4.part, name.mp4.part, name.temp.mp4,
    /// .ytdl files and subtitle files; with `delete_file`, the finished video too.
    pub async fn remove_files(&self, delete_file: bool) {
        static LEFTOVER: OnceLock<Regex> = OnceLock::new();
        static SUBTITLE: OnceLock<Regex> = OnceLock::new();
        // (the cover art yt-dlp fetches before it embeds it, too: <base>.webp or <base>.jpg)
        let leftover = re(&LEFTOVER, r"(?i)\.part(-Frag\d+)?$|\.ytdl$|^\.f[\w-]+\.\w+$|^\.temp\.\w+$|^\.(jpg|jpeg|webp|png)$");
        let subtitle = re(&SUBTITLE, r"(?i)^\.[\w-]+\.(vtt|srt|ttml|json3|srv[123]|ass|lrc)(\.part)?$");
        let (dir, base, done, final_path) = {
            let st = self.lock();
            (st.rec.dir.clone(), st.rec.base(), st.rec.status == "completed", st.rec.final_path())
        };
        let prefix = format!("{base}.");
        for name in list_dir(&dir).await {
            let Some(rest) = name.strip_prefix(&prefix).map(|r| format!(".{r}")) else { continue };
            let is_left = leftover.is_match(&rest);
            let is_sub = subtitle.is_match(&rest);
            if ((is_left || is_sub) && !done) || (is_sub && done && delete_file) {
                let _ = tokio::fs::remove_file(Path::new(&dir).join(&name)).await;
            }
        }
        if delete_file && done {
            let _ = tokio::fs::remove_file(final_path).await;
        }
        self.drop_cookies().await;
    }

    pub async fn drop_cookies(&self) {
        let file = std::mem::take(&mut self.lock().rec.cookie_file);
        if !file.is_empty() {
            let _ = tokio::fs::remove_file(file).await;
        }
    }
}

async fn list_dir(dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(mut rd) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(e)) = rd.next_entry().await {
            out.push(e.file_name().to_string_lossy().into_owned());
        }
    }
    out
}
