//! The download list, the main queue and its scheduler, settings, and persistence to
//! volt-store.json (port of src/main/engine/manager.js).
//!
//! The store is shared with the Electron build: entries of a kind this build doesn't know and
//! settings it doesn't know are kept and written back unchanged.

use super::download::{DlEvent, Download, Record};
use super::limiter::RateLimiter;
use super::util::{category_for, category_name, filename_from_url, now_ms, sanitize_filename, uid};
use super::{Emitter, RetryPolicy, Shared};
use crate::torrent::download::{TorrentDownload, TorrentRecord};
use crate::torrent::{self, TorrentFile};
use crate::video::cookies::{write_cookie_file, Cookie};
use crate::video::download::{PlaylistInfo, Stream, VideoDownload, VideoRecord};
use crate::video::tools::Tools;
use crate::video::ytdlp::Subs;
use base64::Engine as _;
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const UNKNOWN_KIND: &str = "This download was added by another version of Volt, and this one can't run it.";

pub fn default_settings(home: &Path) -> Value {
    json!({
        "downloadRoot": home.join("Downloads").to_string_lossy(),
        "useCategoryFolders": true,
        "categoryDirs": {},
        "maxConnections": 8,
        "maxConcurrent": 3,
        "timeout": 30,
        "speedLimitEnabled": false,
        "speedLimit": 2048,
        "showFileInfoDialog": true,
        "showProgressDialog": true,
        "showCompleteDialog": true,
        "confirmDelete": true,
        "minimizeToTray": true,
        "autoUpdate": true,
        "clipboardMonitor": false,
        "theme": "system",
        "density": "compact",
        "captureExtensions": "zip rar 7z gz tar iso exe msi dmg apk pdf mp3 mp4 mkv avi mov webm flac wav",
        "browserPort": 6830,
        "scheduler": { "enabled": false, "start": "02:00", "stop": "07:00", "useStop": false, "days": [0, 1, 2, 3, 4, 5, 6], "whenDone": "nothing" }
    })
}

/// Objects merge key by key; anything else replaces.
pub fn deep_merge(a: &mut Value, b: &Value) {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                match a.get_mut(k) {
                    Some(av @ Value::Object(_)) if v.is_object() => deep_merge(av, v),
                    _ => {
                        a.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (a, b) => *a = b.clone(),
    }
}

/// The fields the list and the queue use, whatever the kind of download.
trait Common {
    fn queued(&mut self) -> &mut bool;
    fn status(&mut self) -> &mut String;
    fn error(&mut self) -> &mut Option<String>;
    fn place(&self) -> (&str, &str);
    fn running(&self) -> bool;
}

impl Common for Record {
    fn queued(&mut self) -> &mut bool {
        &mut self.queued
    }
    fn status(&mut self) -> &mut String {
        &mut self.status
    }
    fn error(&mut self) -> &mut Option<String> {
        &mut self.error
    }
    fn place(&self) -> (&str, &str) {
        (&self.dir, &self.filename)
    }
    fn running(&self) -> bool {
        self.active()
    }
}

impl Common for VideoRecord {
    fn queued(&mut self) -> &mut bool {
        &mut self.queued
    }
    fn status(&mut self) -> &mut String {
        &mut self.status
    }
    fn error(&mut self) -> &mut Option<String> {
        &mut self.error
    }
    fn place(&self) -> (&str, &str) {
        (&self.dir, &self.filename)
    }
    fn running(&self) -> bool {
        self.active()
    }
}

impl Common for TorrentRecord {
    fn queued(&mut self) -> &mut bool {
        &mut self.queued
    }
    fn status(&mut self) -> &mut String {
        &mut self.status
    }
    fn error(&mut self) -> &mut Option<String> {
        &mut self.error
    }
    fn place(&self) -> (&str, &str) {
        (&self.dir, &self.filename)
    }
    fn running(&self) -> bool {
        self.active()
    }
}

/// A download the manager runs: a file (segmented HTTP), a video page (yt-dlp) or a torrent.
#[derive(Clone)]
pub enum Job {
    File(Arc<Download>),
    Video(Arc<VideoDownload>),
    Torrent(Arc<TorrentDownload>),
}

impl Job {
    pub fn id(&self) -> &str {
        match self {
            Job::File(d) => &d.id,
            Job::Video(v) => &v.id,
            Job::Torrent(t) => &t.id,
        }
    }
    pub fn snapshot(&self) -> Value {
        match self {
            Job::File(d) => d.snapshot(),
            Job::Video(v) => v.snapshot(),
            Job::Torrent(t) => t.snapshot(),
        }
    }
    /// What volt-store.json keeps.
    fn saved(&self) -> Value {
        match self {
            Job::File(d) => serde_json::to_value(d.record()).unwrap_or(Value::Null),
            Job::Video(v) => serde_json::to_value(v.record()).unwrap_or(Value::Null),
            Job::Torrent(t) => serde_json::to_value(t.record()).unwrap_or(Value::Null),
        }
    }
    fn with<R>(&self, f: impl FnOnce(&mut dyn Common) -> R) -> R {
        match self {
            Job::File(d) => d.with_record(|r| f(r)),
            Job::Video(v) => v.with_record(|r| f(r)),
            Job::Torrent(t) => t.with_record(|r| f(r)),
        }
    }
    pub fn status(&self) -> String {
        match self {
            Job::File(d) => d.status(),
            Job::Video(v) => v.status(),
            Job::Torrent(t) => t.status(),
        }
    }
    /// Running (for a video, also while it is finishing the file).
    pub fn active(&self) -> bool {
        match self {
            Job::File(d) => d.active(),
            Job::Video(v) => v.active(),
            Job::Torrent(t) => t.active(),
        }
    }
    pub fn start(&self) {
        match self {
            Job::File(d) => d.start(),
            Job::Video(v) => v.start(),
            Job::Torrent(t) => t.start(),
        }
    }
    pub fn pause(&self) {
        match self {
            Job::File(d) => d.pause(),
            Job::Video(v) => v.pause(),
            Job::Torrent(t) => t.pause(),
        }
    }
    fn changed(&self, persist: bool) {
        match self {
            Job::File(d) => d.changed(persist),
            Job::Video(v) => v.changed(persist),
            Job::Torrent(t) => t.changed(persist),
        }
    }
    fn activity(&self) -> Option<(f64, i64, i64)> {
        match self {
            Job::File(d) => d.activity(),
            Job::Video(v) => v.activity(),
            Job::Torrent(t) => t.activity(),
        }
    }
    async fn wait_until_stopped(&self, max: Duration) {
        match self {
            Job::File(d) => d.wait_until_stopped(max).await,
            Job::Video(v) => v.wait_until_stopped(max).await,
            Job::Torrent(t) => t.wait_until_stopped(max).await,
        }
    }
    async fn remove_files(&self, delete_file: bool) {
        match self {
            Job::File(d) => d.remove_files(delete_file).await,
            Job::Video(v) => v.remove_files(delete_file).await,
            Job::Torrent(t) => t.remove_files(delete_file).await,
        }
    }
    fn place(&self) -> (String, String) {
        self.with(|r| {
            let (d, f) = r.place();
            (d.to_string(), f.to_string())
        })
    }
}

enum Item {
    Job(Job),
    /// A download of a kind this build doesn't know: kept as it was saved.
    Other(Value),
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AddOptions {
    pub url: String,
    pub referrer: String,
    pub cookies: String,
    pub user_agent: String,
    pub filename: Option<String>,
    pub dir: Option<String>,
    pub category: Option<String>,
    pub description: String,
    pub start: Option<bool>,
    pub queue: bool,
    pub size: Option<i64>,
    pub resumable: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct InspectOptions {
    pub url: String,
    pub referrer: String,
    pub cookies: String,
    pub filename: Option<String>,
}

/// A torrent the torrent dialog read (`token`, from `torrent::info`), with the files to fetch.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct TorrentAddOptions {
    pub token: String,
    pub dir: Option<String>,
    /// The torrent's file indices to download; all when missing.
    pub files: Option<Vec<usize>>,
    pub category: Option<String>,
    pub description: String,
    pub start: Option<bool>,
    pub queue: bool,
}

/// A video page in a quality the video dialog offered (`choice`, one of video_info's choices).
#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase", default)]
pub struct VideoAddOptions {
    pub url: String,
    pub title: String,
    pub filename: Option<String>,
    pub dir: Option<String>,
    pub choice: Value,
    pub description: String,
    pub start: Option<bool>,
    pub queue: bool,
    pub playlist: Option<PlaylistInfo>,
    pub size: Option<f64>,
    pub subs: Option<Value>,
    /// The browser's sign-in for the site, when the video was found only with it.
    #[serde(skip)]
    pub cookies: Vec<Cookie>,
}

/// The chosen videos of a playlist.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct PlaylistAddOptions {
    pub playlist: Value,
    pub entries: Vec<Value>,
    pub dir: Option<String>,
    pub choice: Value,
    pub number: Option<bool>,
    pub m3u: Option<bool>,
    pub start: Option<bool>,
    pub subs: Option<Value>,
    #[serde(skip)]
    pub cookies: Vec<Cookie>,
}

fn text(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn is_web_url(u: &str) -> bool {
    matches!(url::Url::parse(u), Ok(p) if p.scheme() == "http" || p.scheme() == "https")
}

/// A video's subtitle request as the dialog sends it → what the download keeps (none for audio).
fn subs_for(subs: Option<&Value>, audio: bool) -> Option<Subs> {
    let s = subs?;
    let langs: Vec<String> = s.get("langs")?.as_array()?.iter().take(10).map(|l| l.as_str().map(str::to_string).unwrap_or_else(|| l.to_string())).collect();
    if langs.is_empty() || audio {
        return None;
    }
    let auto = match s.get("auto") {
        Some(Value::Bool(true)) => Value::Bool(true),
        Some(Value::Bool(false)) | Some(Value::Null) | None => Value::Bool(false),
        Some(Value::String(t)) if t.is_empty() => Value::Bool(false),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => Value::Bool(false),
        Some(_) => Value::String("fallback".into()),
    };
    Some(Subs { langs, auto, embed: s.get("embed") != Some(&Value::Bool(false)) })
}

pub struct Manager {
    shared: Arc<Shared>,
    store_file: PathBuf,
    items: Mutex<IndexMap<String, Item>>,
    emitter: Arc<dyn Emitter>,
    dirty: Mutex<HashSet<String>>,
    save_due: Mutex<Option<Instant>>,
    queue_running: AtomicBool,
    /// The minute (with its date) the scheduler last started and stopped the queue.
    sched_last: Mutex<(String, String)>,
}

impl Manager {
    pub async fn load(store_file: PathBuf, home: &Path, emitter: Arc<dyn Emitter>, retry: RetryPolicy) -> Arc<Manager> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut settings = default_settings(home);
        let mut raw_downloads = Vec::new();
        match tokio::fs::read(&store_file).await {
            Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                Ok(raw) => {
                    if let Some(s) = raw.get("settings") {
                        deep_merge(&mut settings, s);
                    }
                    if let Some(Value::Array(list)) = raw.get("downloads") {
                        raw_downloads = list.clone();
                    }
                }
                Err(e) => eprintln!("Could not read the store: {e}"),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("Could not read the store: {e}"),
        }
        let shared = Arc::new(Shared {
            settings: RwLock::new(settings),
            limiter: RateLimiter::new(0),
            tx,
            rt: tokio::runtime::Handle::current(),
            retry,
            data_dir: store_file.parent().map(Path::to_path_buf).unwrap_or_default(),
        });
        let mut items = IndexMap::new();
        for v in raw_downloads {
            let Some(id) = v.get("id").and_then(Value::as_str).map(str::to_string) else { continue };
            let kind = v.get("kind").and_then(Value::as_str).unwrap_or("file").to_string();
            let item = match kind.as_str() {
                "file" => serde_json::from_value::<Record>(v.clone()).ok().map(|r| Item::Job(Job::File(Download::new(r, shared.clone())))),
                "video" => serde_json::from_value::<VideoRecord>(v.clone()).ok().map(|r| Item::Job(Job::Video(VideoDownload::new(r, shared.clone())))),
                "torrent" => serde_json::from_value::<TorrentRecord>(v.clone()).ok().map(|r| Item::Job(Job::Torrent(TorrentDownload::new(r, shared.clone())))),
                _ => None,
            };
            let item = item.unwrap_or_else(|| {
                let mut v = v;
                if matches!(v.get("status").and_then(Value::as_str), Some("downloading" | "connecting" | "finishing")) {
                    v["status"] = "paused".into();
                }
                Item::Other(v)
            });
            items.insert(id, item);
        }
        let m = Arc::new(Manager {
            shared,
            store_file,
            items: Mutex::new(items),
            emitter,
            dirty: Mutex::new(HashSet::new()),
            save_due: Mutex::new(None),
            queue_running: AtomicBool::new(false),
            sched_last: Mutex::new((String::new(), String::new())),
        });
        m.apply_limiter();
        m.shared.rt.spawn(Self::event_loop(Arc::downgrade(&m), rx));
        m.shared.rt.spawn(Self::scheduler_loop(Arc::downgrade(&m)));
        m
    }

    /// Where yt-dlp, Deno and ffmpeg are kept.
    pub fn tools(&self) -> Tools {
        Tools::new(self.shared.data_dir.join("tools"))
    }

    /// Where the cookie files of videos that need a sign-in are kept.
    pub fn cookie_dir(&self) -> PathBuf {
        self.shared.data_dir.join("cookies")
    }

    /// Handles the downloads' events, batches window updates (about 4 a second) and saves the
    /// store at most every 800 ms.
    async fn event_loop(me: Weak<Manager>, mut rx: mpsc::UnboundedReceiver<DlEvent>) {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            tokio::select! {
                ev = rx.recv() => {
                    let (Some(ev), Some(m)) = (ev, me.upgrade()) else { return };
                    m.on_event(ev);
                }
                _ = tick.tick() => {
                    let Some(m) = me.upgrade() else { return };
                    m.flush_updates();
                    let due = { let d = m.save_due.lock().unwrap(); d.is_some_and(|t| Instant::now() >= t) };
                    if due {
                        if let Err(e) = m.save_now().await {
                            eprintln!("Could not save the store: {e}");
                        }
                    }
                }
            }
        }
    }

    fn on_event(self: &Arc<Self>, ev: DlEvent) {
        match ev {
            DlEvent::Changed { id, persist } => {
                self.dirty.lock().unwrap().insert(id);
                if persist {
                    self.save();
                }
            }
            DlEvent::Completed { id } => {
                if let Some(j) = self.job(&id) {
                    self.emitter.emit("completed", j.snapshot());
                    if let Job::Video(v) = &j {
                        if let Some(key) = v.record().playlist.map(|p| p.key) {
                            let me = self.clone();
                            self.shared.rt.spawn(async move {
                                if let Err(e) = me.write_playlist_file(&key).await {
                                    eprintln!("Playlist file: {e}");
                                }
                            });
                        }
                    }
                }
                self.pump();
                self.check_queue_done();
            }
            DlEvent::Failed { id, error } => {
                if let Some(j) = self.job(&id) {
                    self.emitter.emit("failed", json!({ "item": j.snapshot(), "error": error }));
                }
                self.pump();
                self.check_queue_done();
            }
            DlEvent::Stopped { .. } => {
                self.pump();
                self.check_queue_done();
            }
        }
    }

    fn flush_updates(&self) {
        let ids: Vec<String> = self.dirty.lock().unwrap().drain().collect();
        if ids.is_empty() {
            return;
        }
        let items: Vec<Value> = ids.iter().filter_map(|id| self.job(id)).map(|j| j.snapshot()).collect();
        if !items.is_empty() {
            self.emitter.emit("updates", Value::Array(items));
        }
    }

    // ------------------------------------------------------------------ persistence

    pub fn save(&self) {
        *self.save_due.lock().unwrap() = Some(Instant::now() + Duration::from_millis(800));
    }

    pub async fn save_now(&self) -> std::io::Result<()> {
        *self.save_due.lock().unwrap() = None;
        let downloads: Vec<Value> = self
            .items
            .lock()
            .unwrap()
            .values()
            .map(|i| match i {
                Item::Job(j) => j.saved(),
                Item::Other(v) => v.clone(),
            })
            .collect();
        let settings = self.shared.settings.read().unwrap().clone();
        let data = serde_json::to_vec_pretty(&json!({ "version": 1, "settings": settings, "downloads": downloads }))?;
        if let Some(dir) = self.store_file.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        let tmp = self.store_file.with_extension("json.tmp");
        tokio::fs::write(&tmp, data).await?;
        tokio::fs::rename(&tmp, &self.store_file).await
    }

    // ------------------------------------------------------------------ downloads

    pub fn job(&self, id: &str) -> Option<Job> {
        match self.items.lock().unwrap().get(id) {
            Some(Item::Job(j)) => Some(j.clone()),
            _ => None,
        }
    }

    /// A file download.
    pub fn get(&self, id: &str) -> Option<Arc<Download>> {
        match self.job(id) {
            Some(Job::File(d)) => Some(d),
            _ => None,
        }
    }

    /// A video download.
    pub fn video(&self, id: &str) -> Option<Arc<VideoDownload>> {
        match self.job(id) {
            Some(Job::Video(v)) => Some(v),
            _ => None,
        }
    }

    /// A torrent download.
    pub fn torrent(&self, id: &str) -> Option<Arc<TorrentDownload>> {
        match self.job(id) {
            Some(Job::Torrent(t)) => Some(t),
            _ => None,
        }
    }

    /// The folder volt-store.json is in.
    pub fn data_dir(&self) -> &Path {
        &self.shared.data_dir
    }

    fn require(&self, id: &str) -> Result<Job, String> {
        match self.items.lock().unwrap().get(id) {
            Some(Item::Job(j)) => Ok(j.clone()),
            Some(Item::Other(_)) => Err(UNKNOWN_KIND.into()),
            None => Err("That download is no longer in the list.".into()),
        }
    }

    fn jobs(&self) -> Vec<Job> {
        self.items
            .lock()
            .unwrap()
            .values()
            .filter_map(|i| if let Item::Job(j) = i { Some(j.clone()) } else { None })
            .collect()
    }

    pub fn list(&self) -> Vec<Value> {
        self.items
            .lock()
            .unwrap()
            .values()
            .map(|i| match i {
                Item::Job(j) => j.snapshot(),
                Item::Other(v) => other_snapshot(v),
            })
            .collect()
    }

    /// What is downloading, for the tray and the taskbar button: (downloads, bytes a second,
    /// total size and bytes done of those whose size is known).
    pub fn activity(&self) -> (usize, f64, i64, i64) {
        let mut a = (0, 0.0, 0, 0);
        for (speed, size, done) in self.jobs().iter().filter_map(Job::activity) {
            a.0 += 1;
            a.1 += speed;
            if size > 0 {
                a.2 += size;
                a.3 += done;
            }
        }
        a
    }

    pub fn settings(&self) -> Value {
        self.shared.settings.read().unwrap().clone()
    }

    pub fn set_settings(&self, patch: &Value) -> Value {
        let s = {
            let mut s = self.shared.settings.write().unwrap();
            deep_merge(&mut s, patch);
            s.clone()
        };
        self.apply_limiter();
        self.save();
        self.emitter.emit("settings", s.clone());
        self.pump(); // the number of downloads at once may have changed
        s
    }

    fn apply_limiter(&self) {
        let s = self.shared.settings.read().unwrap();
        let on = s.get("speedLimitEnabled").and_then(Value::as_bool).unwrap_or(false);
        let kbps = s.get("speedLimit").and_then(Value::as_u64).unwrap_or(0);
        self.shared.limiter.set_rate(if on { kbps * 1024 } else { 0 });
        torrent::apply_limits(&s);
    }

    /// The folder a category's downloads go to.
    pub fn folder_for(&self, category: &str) -> String {
        let s = self.shared.settings.read().unwrap();
        if let Some(own) = s.pointer(&format!("/categoryDirs/{category}")).and_then(Value::as_str) {
            if !own.is_empty() {
                return own.to_string();
            }
        }
        let root = s.get("downloadRoot").and_then(Value::as_str).unwrap_or_default().to_string();
        let per_category = s.get("useCategoryFolders").and_then(Value::as_bool).unwrap_or(true);
        match category_name(category) {
            Some(name) if per_category && category != "general" => Path::new(&root).join(name).to_string_lossy().into_owned(),
            _ => root,
        }
    }

    /// Probe a URL before showing the "Download File Info" dialog.
    pub async fn inspect(&self, o: InspectOptions) -> Result<Value, String> {
        let info = Download::probe_url(&self.shared, &o.url, &o.referrer, &o.cookies, "").await?;
        let name = sanitize_filename(
            &o.filename.filter(|f| !f.is_empty()).or(info.filename).or_else(|| filename_from_url(&o.url)).unwrap_or_else(|| "download".into()),
        );
        let category = category_for(&name);
        Ok(json!({
            "url": o.url, "finalUrl": info.final_url, "filename": name, "size": info.size,
            "resumable": info.resumable, "type": info.content_type, "category": category, "dir": self.folder_for(category),
        }))
    }

    fn insert(&self, job: Job, start: bool, queue: bool) -> Value {
        self.items.lock().unwrap().insert(job.id().to_string(), Item::Job(job.clone()));
        let snap = job.snapshot();
        self.emitter.emit("added", snap.clone());
        self.save();
        if start && !queue {
            job.start();
        }
        if queue {
            self.pump();
            self.emitter.emit("queue", self.queue_state());
        }
        snap
    }

    pub fn add(&self, o: AddOptions) -> Result<Value, String> {
        let url = o.url.trim().to_string();
        if !is_web_url(&url) {
            return Err("Enter a valid http(s) address.".into());
        }
        let name = sanitize_filename(
            &o.filename.filter(|f| !f.is_empty()).or_else(|| filename_from_url(&url)).unwrap_or_else(|| "download".into()),
        );
        let category = o.category.filter(|c| !c.is_empty()).unwrap_or_else(|| category_for(&name).into());
        let dir = o.dir.filter(|d| !d.is_empty()).unwrap_or_else(|| self.folder_for(&category));
        let name = self.unique_name(&dir, &name);
        let rec = Record {
            id: uid(),
            url,
            final_url: None,
            referrer: o.referrer,
            cookies: o.cookies,
            user_agent: o.user_agent,
            filename: name,
            dir,
            category,
            description: o.description,
            size: o.size.unwrap_or(-1),
            resumable: o.resumable,
            status: if o.queue { "queued".into() } else { "paused".into() },
            segments: Vec::new(),
            added: now_ms(),
            last_try: None,
            completed_at: None,
            error: None,
            max_connections: None,
            queued: o.queue,
            speed_limit: 0,
            elapsed: 0,
            extra: Map::new(),
        };
        Ok(self.insert(Job::File(Download::new(rec, self.shared.clone())), o.start.unwrap_or(true), o.queue))
    }

    /// A video page, downloaded through yt-dlp in the chosen quality.
    pub fn add_video(&self, o: VideoAddOptions) -> Result<Value, String> {
        let url = o.url.trim().to_string();
        if !is_web_url(&url) {
            return Err("Enter a valid http(s) address.".into());
        }
        let c = &o.choice;
        let format = text(c, "format");
        if format.is_empty() {
            return Err("Pick a quality first.".into());
        }
        let ext = Some(text(c, "ext")).filter(|e| !e.is_empty()).unwrap_or_else(|| "mp4".into());
        let audio = text(c, "kind") == "audio";
        let category = if audio { "music" } else { "video" };
        let named = o.filename.clone().filter(|f| !f.is_empty()).unwrap_or_else(|| if o.title.is_empty() { "video".into() } else { o.title.clone() });
        let named = match named.len().checked_sub(ext.len() + 1) {
            Some(i) if named.is_char_boundary(i) && named[i..].eq_ignore_ascii_case(&format!(".{ext}")) => named[..i].to_string(),
            _ => named,
        };
        let base = sanitize_filename(&named);
        let dir = o.dir.clone().filter(|d| !d.is_empty()).unwrap_or_else(|| self.folder_for(category));
        let name = self.unique_name(&dir, &format!("{base}.{ext}"));
        let id = uid();
        let cookie_file = if o.cookies.is_empty() {
            String::new()
        } else {
            let file = self.cookie_dir().join(format!("{id}.txt"));
            write_cookie_file(&file, &o.cookies).map_err(|e| format!("Couldn't keep the site's sign-in: {e}"))?;
            file.to_string_lossy().into_owned()
        };
        let streams: Vec<Stream> = c
            .get("streams")
            .and_then(Value::as_array)
            .map(|l| l.iter().map(|s| Stream { id: text(s, "id"), label: text(s, "label"), size: s.get("size").and_then(Value::as_f64).unwrap_or(0.0) as i64, done: 0 }).collect())
            .unwrap_or_default();
        let choice_size = c.get("size").and_then(Value::as_f64).unwrap_or(0.0);
        let size = match o.size {
            Some(s) if s > 0.0 => s as i64,
            _ if choice_size > 0.0 => choice_size as i64,
            _ => -1,
        };
        let label = [text(c, "label"), text(c, "detail")].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        let stream_count = c.get("streamCount").and_then(Value::as_u64).filter(|&n| n > 0).map(|n| n as u32).unwrap_or((streams.len() as u32).max(1));
        let rec = VideoRecord {
            kind: "video".into(),
            id,
            url,
            title: if o.title.is_empty() { base.clone() } else { o.title.clone() },
            filename: name,
            dir,
            category: category.into(),
            description: o.description.clone(),
            size,
            status: if o.queue { "queued".into() } else { "paused".into() },
            added: now_ms(),
            last_try: None,
            completed_at: None,
            error: None,
            queued: o.queue,
            speed_limit: 0,
            elapsed: 0,
            format,
            format_label: label,
            mp3: c.get("mp3").and_then(Value::as_bool).unwrap_or(false),
            ext,
            streams,
            stream_count,
            playlist: o.playlist.clone(),
            subs: subs_for(o.subs.as_ref(), audio),
            cookie_file,
            extra: Map::new(),
        };
        Ok(self.insert(Job::Video(VideoDownload::new(rec, self.shared.clone())), o.start.unwrap_or(true), o.queue))
    }

    /// The chosen videos of a playlist, each a queued video download in one folder, numbered in
    /// playlist order. Each file is tagged with the playlist as its album; a .m3u8 playlist file
    /// and folder.jpg (the playlist's picture) are written so players show the folder as one list.
    pub async fn add_video_playlist(&self, o: PlaylistAddOptions) -> Result<Vec<Value>, String> {
        if text(&o.choice, "format").is_empty() {
            return Err("Pick a quality first.".into());
        }
        let entries: Vec<&Value> = o.entries.iter().filter(|e| is_web_url(&text(e, "url"))).collect();
        if entries.is_empty() {
            return Err("Pick at least one video.".into());
        }
        let p = &o.playlist;
        let title = Some(text(p, "title")).filter(|t| !t.is_empty()).unwrap_or_else(|| "Playlist".into());
        let audio = text(&o.choice, "kind") == "audio";
        let dir = o
            .dir
            .clone()
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| Path::new(&self.folder_for(if audio { "music" } else { "video" })).join(sanitize_filename(&title)).to_string_lossy().into_owned());
        tokio::fs::create_dir_all(&dir).await.map_err(|e| format!("Could not create the folder: {e}"))?;
        let index_of = |e: &Value| e.get("index").and_then(Value::as_u64).unwrap_or(0);
        let count = entries.iter().map(|e| index_of(e)).chain([p.get("count").and_then(Value::as_u64).unwrap_or(0)]).max().unwrap_or(0);
        let width = count.to_string().len().max(2);
        let id = Some(text(p, "id")).filter(|t| !t.is_empty()).unwrap_or_else(|| title.clone());
        let key = format!("{id}|{dir}").to_lowercase();
        let kbps = o.choice.get("kbps").and_then(Value::as_f64).unwrap_or(0.0);
        let mut added = Vec::new();
        for e in entries {
            let index = index_of(e);
            let etitle = text(e, "title");
            let base = if o.number.unwrap_or(true) { format!("{index:0width$} - {etitle}") } else { etitle.clone() };
            let duration = e.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
            added.push(self.add_video(VideoAddOptions {
                url: text(e, "url"),
                title: etitle,
                filename: Some(sanitize_filename(&base)),
                dir: Some(dir.clone()),
                choice: o.choice.clone(),
                start: Some(false),
                queue: true,
                subs: o.subs.clone(),
                cookies: o.cookies.clone(),
                size: Some(if duration > 0.0 && kbps > 0.0 { (duration * kbps * 125.0).round() } else { -1.0 }),
                playlist: Some(PlaylistInfo {
                    key: key.clone(),
                    title: title.clone(),
                    uploader: text(p, "uploader"),
                    count,
                    m3u: o.m3u.unwrap_or(true),
                    index,
                    duration: Some(duration),
                }),
                ..Default::default()
            })?);
        }
        let thumb = text(p, "thumbnail");
        if !thumb.is_empty() {
            let d = dir.clone();
            self.shared.rt.spawn(async move {
                let _ = save_cover(Path::new(&d), &thumb).await;
            });
        }
        if o.start.unwrap_or(true) {
            self.start_queue();
        } else {
            self.emitter.emit("queue", self.queue_state());
        }
        Ok(added)
    }

    /// A torrent the torrent dialog read, with the files the user chose.
    pub async fn add_torrent(&self, o: TorrentAddOptions) -> Result<Value, String> {
        let p = torrent::take_pending(&o.token).ok_or("This torrent's details have expired. Open it again.")?;
        let files: Vec<TorrentFile> = p
            .files
            .iter()
            .map(|f| TorrentFile { selected: o.files.as_ref().map_or(true, |c| c.contains(&f.index)), done: 0, ..f.clone() })
            .collect();
        let chosen: Vec<TorrentFile> = files.iter().filter(|f| f.selected).cloned().collect();
        if chosen.is_empty() {
            return Err("Pick at least one file.".into());
        }
        if self.jobs().iter().any(|j| matches!(j, Job::Torrent(t) if t.record().info_hash == p.info_hash)) {
            return Err("This torrent is already in the list.".into());
        }
        let category = o.category.filter(|c| !c.is_empty()).unwrap_or_else(|| torrent::largest_category(&chosen).into());
        let dir = o.dir.filter(|d| !d.is_empty()).unwrap_or_else(|| self.folder_for(&category));
        let multi = files.len() > 1;
        let filename = self.torrent_place(&dir, &p.name, &files, multi)?;
        let id = uid();
        let file = torrent::torrent_file_path(&self.shared.data_dir, &id);
        if let Some(parent) = file.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| format!("Couldn't keep the torrent: {e}"))?;
        }
        tokio::fs::write(&file, &p.bytes).await.map_err(|e| format!("Couldn't keep the torrent: {e}"))?;
        let rec = TorrentRecord {
            kind: "torrent".into(),
            id,
            url: p.source.clone(),
            info_hash: p.info_hash.clone(),
            title: p.name.clone(),
            filename,
            dir,
            category,
            description: o.description,
            size: chosen.iter().map(|f| f.size).sum(),
            status: if o.queue { "queued".into() } else { "paused".into() },
            added: now_ms(),
            last_try: None,
            completed_at: None,
            error: None,
            queued: o.queue,
            speed_limit: 0,
            elapsed: 0,
            files,
            multi,
            uploaded: 0,
            extra: Map::new(),
        };
        torrent::forget_pending(&o.token);
        Ok(self.insert(Job::Torrent(TorrentDownload::new(rec, self.shared.clone())), o.start.unwrap_or(true), o.queue))
    }

    /// The name a torrent is saved under in `dir`: its own folder (made unique) when it has
    /// several files, or its one file, which librqbit names itself, so it mustn't be there yet.
    fn torrent_place(&self, dir: &str, name: &str, files: &[TorrentFile], multi: bool) -> Result<String, String> {
        if multi {
            return Ok(self.unique_name(dir, &sanitize_filename(name)));
        }
        let one = files.first().map(|f| f.name.clone()).unwrap_or_else(|| name.to_string());
        let taken = self.jobs().iter().map(Job::place).any(|(d, f)| d == dir && f.eq_ignore_ascii_case(&one));
        if taken || Path::new(dir).join(&one).exists() {
            return Err(format!("“{one}” is already in {dir}. Pick another folder, or move that file first."));
        }
        Ok(one)
    }

    /// Rewrite <playlist>.m3u8 with the videos of the playlist that have finished, in order.
    pub async fn write_playlist_file(&self, key: &str) -> std::io::Result<()> {
        let mut items: Vec<VideoRecord> = self
            .jobs()
            .into_iter()
            .filter_map(|j| if let Job::Video(v) = j { Some(v.record()) } else { None })
            .filter(|r| r.playlist.as_ref().is_some_and(|p| p.key == key))
            .collect();
        items.sort_by_key(|r| r.playlist.as_ref().map_or(0, |p| p.index));
        let Some(first) = items.first().cloned() else { return Ok(()) };
        let pl = first.playlist.clone().unwrap_or_default();
        if !pl.m3u {
            return Ok(());
        }
        let done: Vec<&VideoRecord> = items.iter().filter(|r| r.status == "completed" && r.dir == first.dir).collect();
        if done.is_empty() {
            return Ok(());
        }
        let one_line = |s: &str| s.split(['\r', '\n']).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
        let mut lines = vec!["#EXTM3U".to_string(), format!("#PLAYLIST:{}", one_line(&pl.title))];
        for r in done {
            let secs = r.playlist.as_ref().and_then(|p| p.duration).map_or(0, |d| d.round() as i64);
            let name = if r.title.is_empty() { &r.filename } else { &r.title };
            lines.push(format!("#EXTINF:{},{}", if secs != 0 { secs } else { -1 }, one_line(name)));
            lines.push(r.filename.clone());
        }
        let file = Path::new(&first.dir).join(format!("{}.m3u8", sanitize_filename(&pl.title)));
        tokio::fs::write(file, lines.join("\r\n") + "\r\n").await
    }

    /// A name not used by another download in that folder, nor by a file already there.
    pub fn unique_name(&self, dir: &str, name: &str) -> String {
        let taken: HashSet<String> = self.jobs().iter().map(Job::place).filter(|(d, _)| d == dir).map(|(_, f)| f.to_lowercase()).collect();
        let p = Path::new(name);
        let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| name.into());
        let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        let mut n = name.to_string();
        let mut i = 1;
        while taken.contains(&n.to_lowercase()) || Path::new(dir).join(&n).exists() {
            n = format!("{stem} ({i}){ext}");
            i += 1;
        }
        n
    }

    pub fn start(&self, ids: &[String]) -> Result<(), String> {
        for id in ids {
            self.require(id)?.start();
        }
        Ok(())
    }

    pub fn pause(&self, ids: &[String]) {
        for id in ids {
            if let Some(j) = self.job(id) {
                j.pause();
            }
        }
    }

    pub fn pause_all(&self) {
        self.queue_running.store(false, Ordering::SeqCst);
        for j in self.jobs() {
            j.pause();
        }
        self.emitter.emit("queue", self.queue_state());
    }

    pub async fn remove(&self, ids: &[String], delete_file: bool) {
        for id in ids {
            let item = self.items.lock().unwrap().get(id).map(|i| match i {
                Item::Job(j) => Some(j.clone()),
                Item::Other(_) => None,
            });
            match item {
                Some(Some(j)) => {
                    if j.active() {
                        j.pause();
                        j.wait_until_stopped(Duration::from_secs(5)).await;
                    }
                    j.remove_files(delete_file).await;
                }
                Some(None) => {}
                None => continue,
            }
            self.items.lock().unwrap().shift_remove(id);
        }
        self.emitter.emit("removed", json!(ids));
        self.save();
    }

    pub async fn remove_completed(&self) -> Vec<String> {
        let ids: Vec<String> = self.jobs().iter().filter(|j| j.status() == "completed").map(|j| j.id().to_string()).collect();
        self.remove(&ids, false).await;
        ids
    }

    pub fn update(&self, id: &str, patch: &Value) -> Result<(), String> {
        let job = self.require(id)?;
        let desc = patch.get("description").map(|d| d.as_str().map(str::to_string).unwrap_or_else(|| d.to_string()));
        let name = patch.get("filename").and_then(Value::as_str).filter(|n| !n.is_empty());
        let limit = patch.get("speedLimit").map(|s| s.as_u64().unwrap_or(0) as u32);
        match &job {
            Job::File(d) => {
                if let Some(desc) = desc {
                    d.with_record(|r| r.description = desc);
                }
                if let Some(mc) = patch.get("maxConnections") {
                    d.with_record(|r| r.max_connections = mc.as_u64().filter(|&n| n > 0).map(|n| n as u32));
                }
                if let Some(l) = limit {
                    d.set_speed_limit(l);
                }
                if let Some(name) = name {
                    if !d.active() && d.status() != "completed" {
                        d.suggest_name(name);
                    }
                }
            }
            Job::Video(v) => {
                if let Some(desc) = desc {
                    v.with_record(|r| r.description = desc);
                }
                if let Some(l) = limit {
                    v.set_speed_limit(l);
                }
                if let Some(name) = name {
                    if !v.active() && v.status() != "completed" {
                        v.suggest_name(name);
                    }
                }
            }
            Job::Torrent(t) => {
                if let Some(desc) = desc {
                    t.with_record(|r| r.description = desc);
                }
                if let Some(l) = limit {
                    t.set_speed_limit(l);
                }
            }
        }
        job.changed(true);
        Ok(())
    }

    pub async fn rename(&self, id: &str, new_name: &str) -> Result<(), String> {
        let job = self.require(id)?;
        if let Job::Torrent(t) = &job {
            if t.status() != "completed" {
                return Err("A torrent keeps the names it came with until it has finished.".into());
            }
        }
        let new_name = sanitize_filename(new_name);
        let (dir, old) = job.place();
        if job.status() == "completed" {
            let target = Path::new(&dir).join(&new_name);
            if target.exists() {
                return Err("A file with that name already exists.".into());
            }
            tokio::fs::rename(Path::new(&dir).join(&old), &target).await.map_err(|e| e.to_string())?;
            match &job {
                Job::File(d) => d.with_record(|r| r.filename = new_name.clone()),
                Job::Video(v) => v.with_record(|r| {
                    r.filename = new_name.clone();
                    r.ext = super::util::ext_of(&new_name);
                }),
                Job::Torrent(t) => t.with_record(|r| {
                    if !r.multi {
                        if let Some(f) = r.files.first_mut() {
                            f.name = new_name.clone();
                        }
                    }
                    r.filename = new_name.clone();
                }),
            }
        } else {
            if job.active() {
                return Err("Pause the download before renaming it.".into());
            }
            match &job {
                Job::File(d) => {
                    let old_part = d.record().part_path();
                    d.with_record(|r| r.filename = new_name.clone());
                    let _ = tokio::fs::rename(old_part, d.record().part_path()).await;
                }
                Job::Video(v) => {
                    if v.record().streams.iter().any(|s| s.done > 0) {
                        return Err("Rename this video once it has finished downloading.".into());
                    }
                    v.suggest_name(&new_name);
                    job.changed(true);
                    return Ok(());
                }
                Job::Torrent(_) => unreachable!("an unfinished torrent returned above"),
            }
        }
        let category = category_for(&new_name).to_string();
        match &job {
            Job::File(d) => d.with_record(|r| r.category = category),
            Job::Video(v) => v.with_record(|r| r.category = category),
            Job::Torrent(_) => {} // a folder name says nothing about what is in it
        }
        job.changed(true);
        Ok(())
    }

    pub async fn refresh_address(&self, id: &str, url: String) -> Result<(), String> {
        match self.require(id)? {
            Job::File(d) => d.refresh_address(url).await,
            Job::Video(_) => Err("Videos don't need this: Volt asks the site for fresh links each time the download starts.".into()),
            Job::Torrent(_) => Err("Torrents don't need this: they find their peers again each time they start.".into()),
        }
    }

    pub fn redownload(&self, id: &str) -> Result<Value, String> {
        match self.require(id)? {
            Job::File(d) => {
                let r = d.record();
                self.add(AddOptions {
                    url: r.url,
                    referrer: r.referrer,
                    cookies: r.cookies,
                    filename: Some(r.filename),
                    dir: Some(r.dir),
                    description: r.description,
                    start: Some(true),
                    ..Default::default()
                })
            }
            Job::Video(v) => {
                let r = v.record();
                let choice = json!({
                    "format": r.format, "label": r.format_label, "ext": r.ext, "mp3": r.mp3,
                    "kind": if r.category == "music" { "audio" } else { "video" }, "streamCount": r.stream_count,
                    "streams": r.streams.iter().map(|s| json!({ "id": s.id, "label": s.label, "size": s.size })).collect::<Vec<_>>(),
                });
                self.add_video(VideoAddOptions {
                    url: r.url,
                    title: r.title,
                    filename: Some(r.filename),
                    dir: Some(r.dir),
                    description: r.description,
                    playlist: r.playlist,
                    subs: r.subs.and_then(|s| serde_json::to_value(s).ok()),
                    choice,
                    ..Default::default()
                })
            }
            Job::Torrent(t) => {
                let r = t.record();
                let filename = self.torrent_place(&r.dir, &r.title, &r.files, r.multi)?;
                let id = uid();
                std::fs::copy(t.torrent_file(), torrent::torrent_file_path(&self.shared.data_dir, &id))
                    .map_err(|e| format!("The copy of the .torrent Volt kept is missing ({e}). Add the torrent again."))?;
                let rec = TorrentRecord {
                    id,
                    filename,
                    files: r.files.iter().map(|f| TorrentFile { done: 0, ..f.clone() }).collect(),
                    status: "paused".into(),
                    added: now_ms(),
                    last_try: None,
                    completed_at: None,
                    error: None,
                    queued: false,
                    elapsed: 0,
                    uploaded: 0,
                    ..r
                };
                Ok(self.insert(Job::Torrent(TorrentDownload::new(rec, self.shared.clone())), true, false))
            }
        }
    }

    /// Where a download's file is (or will be), and whether it's finished.
    pub fn paths(&self, id: &str) -> Option<(PathBuf, PathBuf, bool)> {
        let job = self.job(id)?;
        let (dir, name) = job.place();
        Some((Path::new(&dir).join(name), PathBuf::from(&dir), job.status() == "completed"))
    }

    // ------------------------------------------------------------------ queue

    pub fn queue_running(&self) -> bool {
        self.queue_running.load(Ordering::SeqCst)
    }

    pub fn queue_state(&self) -> Value {
        let items = self.items.lock().unwrap();
        let queued: Vec<String> = items
            .values()
            .filter_map(|i| match i {
                Item::Job(j) => j.with(|r| (*r.queued()).then(|| r.status().clone())),
                Item::Other(v) => v.get("queued").and_then(Value::as_bool).filter(|&q| q).map(|_| v["status"].as_str().unwrap_or("").to_string()),
            })
            .collect();
        json!({ "running": self.queue_running(), "total": queued.len(), "remaining": queued.iter().filter(|s| *s != "completed").count() })
    }

    /// Put downloads in the main queue or take them out. Downloads in the queue that aren't
    /// running wait as "queued"; taken out, they are "paused".
    pub fn set_queued(&self, ids: &[String], queued: bool) {
        for id in ids {
            let Some(j) = self.job(id) else { continue };
            let changed = j.with(|r| {
                if r.status() == "completed" {
                    return false;
                }
                *r.queued() = queued;
                if !r.running() && r.status() != "finishing" {
                    *r.status() = if queued { "queued".into() } else { "paused".into() };
                }
                true
            });
            if changed {
                j.changed(true);
            }
        }
        if queued {
            self.pump();
        }
        self.emitter.emit("queue", self.queue_state());
    }

    pub fn start_queue(&self) {
        self.queue_running.store(true, Ordering::SeqCst);
        for j in self.jobs() {
            let woke = j.with(|r| {
                let wake = *r.queued() && (r.status() == "paused" || r.status() == "error");
                if wake {
                    *r.status() = "queued".into();
                    *r.error() = None;
                }
                wake
            });
            if woke {
                j.changed(true);
            }
        }
        self.pump();
        self.emitter.emit("queue", self.queue_state());
        self.check_queue_done(); // nothing to do: finish at once
    }

    pub fn stop_queue(&self) {
        self.queue_running.store(false, Ordering::SeqCst);
        for j in self.jobs() {
            if j.with(|r| *r.queued()) {
                j.pause();
            }
        }
        self.emitter.emit("queue", self.queue_state());
    }

    /// Start waiting downloads, in list order, while fewer than `maxConcurrent` are running.
    ///
    /// Only downloads waiting as "queued" start. The Node version also restarted queued
    /// downloads the user had paused, so pausing one in a running queue didn't stick.
    pub fn pump(&self) {
        if !self.queue_running() {
            return;
        }
        let max = self.shared.setting_u64("maxConcurrent", 3).max(1) as usize;
        let jobs = self.jobs();
        let running = jobs.iter().filter(|j| j.active()).count();
        let mut slots = max.saturating_sub(running);
        for j in jobs {
            if slots == 0 {
                break;
            }
            if j.with(|r| *r.queued() && r.status() == "queued") {
                j.start(); // turns "connecting" before it returns, so the count stays right
                slots -= 1;
            }
        }
    }

    /// The queue is done when nothing in it is waiting or running. Then it stops, and the
    /// app is told what to do next (the scheduler's "when done" setting).
    fn check_queue_done(&self) {
        if !self.queue_running() {
            return;
        }
        let busy = self
            .jobs()
            .iter()
            .any(|j| j.with(|r| *r.queued() && matches!(r.status().as_str(), "queued" | "connecting" | "downloading" | "finishing")));
        if busy {
            return;
        }
        if self.queue_running.swap(false, Ordering::SeqCst) {
            self.emitter.emit("queue", self.queue_state());
            let when_done = self
                .shared
                .settings
                .read()
                .unwrap()
                .pointer("/scheduler/whenDone")
                .and_then(Value::as_str)
                .unwrap_or("nothing")
                .to_string();
            self.emitter.emit("queue-finished", Value::String(when_done));
        }
    }

    // ------------------------------------------------------------------ scheduler

    async fn scheduler_loop(me: Weak<Manager>) {
        let mut tick = tokio::time::interval(Duration::from_secs(20));
        loop {
            tick.tick().await;
            let Some(m) = me.upgrade() else { return };
            m.scheduler_tick(chrono::Local::now().naive_local());
        }
    }

    /// Start (and optionally stop) the queue at the times set in the scheduler, on the chosen
    /// days (0 = Sunday). Each runs once per day, however often this is called in that minute.
    pub fn scheduler_tick(&self, now: chrono::NaiveDateTime) {
        use chrono::{Datelike, Timelike};
        let s = self.shared.settings.read().unwrap().get("scheduler").cloned().unwrap_or(Value::Null);
        if s.get("enabled").and_then(Value::as_bool) != Some(true) {
            return;
        }
        let day = now.weekday().num_days_from_sunday() as u64;
        let on_day = s.get("days").and_then(Value::as_array).is_some_and(|d| d.iter().any(|v| v.as_u64() == Some(day)));
        if !on_day {
            return;
        }
        let hm = format!("{:02}:{:02}", now.hour(), now.minute());
        let key = format!("{hm} {}", now.date());
        let (start, stop) = {
            let mut last = self.sched_last.lock().unwrap();
            let start = s.get("start").and_then(Value::as_str) == Some(hm.as_str()) && last.0 != key;
            if start {
                last.0 = key.clone();
            }
            let use_stop = s.get("useStop").and_then(Value::as_bool) == Some(true);
            let stop = use_stop && s.get("stop").and_then(Value::as_str) == Some(hm.as_str()) && last.1 != key;
            if stop {
                last.1 = key;
            }
            (start, stop)
        };
        if start {
            self.start_queue();
        }
        if stop {
            self.stop_queue();
        }
    }

    // ------------------------------------------------------------------ shutdown

    /// Pause everything that is running (waiting up to 3 s), then save.
    /// The downloads running now (to pick up again after an update restarts Volt).
    pub fn active_ids(&self) -> Vec<String> {
        self.jobs().into_iter().filter(Job::active).map(|j| j.id().to_string()).collect()
    }

    pub async fn shutdown(&self) {
        let active: Vec<Job> = self.jobs().into_iter().filter(Job::active).collect();
        for j in &active {
            j.pause();
        }
        for j in &active {
            j.wait_until_stopped(Duration::from_secs(3)).await;
        }
        if let Err(e) = self.save_now().await {
            eprintln!("Could not save the store: {e}");
        }
    }
}

/// folder.jpg: the picture Windows Explorer, Kodi, VLC and others show for a folder of media.
async fn save_cover(dir: &Path, url: &str) -> Result<(), String> {
    let file = dir.join("folder.jpg");
    if file.exists() {
        return Ok(());
    }
    let data = if url.starts_with("data:image/") {
        let b64 = url.split_once(',').map(|x| x.1).unwrap_or("");
        base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| e.to_string())?
    } else if url.starts_with("https://") {
        let res = super::http::client().get(url).timeout(Duration::from_secs(15)).send().await.map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Ok(());
        }
        res.bytes().await.map_err(|e| e.to_string())?.to_vec()
    } else {
        return Ok(());
    };
    // only JPEG bytes belong in a .jpg (YouTube sometimes sends WebP)
    if data.len() > 100 && data[0] == 0xff && data[1] == 0xd8 {
        tokio::fs::write(file, data).await.map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// How an entry this build can't run looks in the list.
fn other_snapshot(v: &Value) -> Value {
    let mut v = v.clone();
    if let Value::Object(o) = &mut v {
        o.remove("cookies");
        o.remove("cookieFile");
        let completed = o.get("status").and_then(Value::as_str) == Some("completed");
        let size = o.get("size").and_then(Value::as_i64).unwrap_or(-1);
        o.insert("downloaded".into(), (if completed && size > 0 { size } else { 0 }).into());
        o.insert("speed".into(), 0.into());
        o.insert("eta".into(), (-1).into());
        o.insert("connections".into(), json!([]));
    }
    v
}
