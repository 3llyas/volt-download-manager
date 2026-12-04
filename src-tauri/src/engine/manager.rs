//! The download list, the main queue and its scheduler, settings, and persistence to
//! volt-store.json (port of src/main/engine/manager.js; videos come in a later stage).
//!
//! The store is shared with the Electron build: entries this build can't run yet (video
//! downloads) and settings it doesn't know are kept and written back unchanged.

use super::download::{DlEvent, Download, Record};
use super::limiter::RateLimiter;
use super::util::{category_for, category_name, filename_from_url, now_ms, sanitize_filename, uid};
use super::{Emitter, RetryPolicy, Shared};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const NOT_YET: &str = "Video downloads aren't in this preview of the Tauri build yet. Use Volt 0.3 for this one.";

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

enum Item {
    File(Arc<Download>),
    /// A download this build can't run yet (a video): kept as it was saved.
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
        });
        let mut items = IndexMap::new();
        for v in raw_downloads {
            let Some(id) = v.get("id").and_then(Value::as_str).map(str::to_string) else { continue };
            let is_file = v.get("kind").map_or(true, |k| k == "file");
            let item = match (is_file, serde_json::from_value::<Record>(v.clone())) {
                (true, Ok(rec)) => Item::File(Download::new(rec, shared.clone())),
                _ => {
                    let mut v = v;
                    if matches!(v.get("status").and_then(Value::as_str), Some("downloading" | "connecting")) {
                        v["status"] = "paused".into();
                    }
                    Item::Other(v)
                }
            };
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

    fn on_event(&self, ev: DlEvent) {
        match ev {
            DlEvent::Changed { id, persist } => {
                self.dirty.lock().unwrap().insert(id);
                if persist {
                    self.save();
                }
            }
            DlEvent::Completed { id } => {
                if let Some(d) = self.get(&id) {
                    self.emitter.emit("completed", d.snapshot());
                }
                self.pump();
                self.check_queue_done();
            }
            DlEvent::Failed { id, error } => {
                if let Some(d) = self.get(&id) {
                    self.emitter.emit("failed", json!({ "item": d.snapshot(), "error": error }));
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
        let items: Vec<Value> = ids.iter().filter_map(|id| self.get(id)).map(|d| d.snapshot()).collect();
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
                Item::File(d) => serde_json::to_value(d.record()).unwrap_or(Value::Null),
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

    pub fn get(&self, id: &str) -> Option<Arc<Download>> {
        match self.items.lock().unwrap().get(id) {
            Some(Item::File(d)) => Some(d.clone()),
            _ => None,
        }
    }

    fn require(&self, id: &str) -> Result<Arc<Download>, String> {
        let items = self.items.lock().unwrap();
        match items.get(id) {
            Some(Item::File(d)) => Ok(d.clone()),
            Some(Item::Other(_)) => Err(NOT_YET.into()),
            None => Err("That download is no longer in the list.".into()),
        }
    }

    fn files(&self) -> Vec<Arc<Download>> {
        self.items
            .lock()
            .unwrap()
            .values()
            .filter_map(|i| if let Item::File(d) = i { Some(d.clone()) } else { None })
            .collect()
    }

    pub fn list(&self) -> Vec<Value> {
        self.items
            .lock()
            .unwrap()
            .values()
            .map(|i| match i {
                Item::File(d) => d.snapshot(),
                Item::Other(v) => other_snapshot(v),
            })
            .collect()
    }

    /// What is downloading, for the tray and the taskbar button: (downloads, bytes a second,
    /// total size and bytes done of those whose size is known).
    pub fn activity(&self) -> (usize, f64, i64, i64) {
        let items = self.items.lock().unwrap();
        let mut a = (0, 0.0, 0, 0);
        for (speed, size, done) in items.values().filter_map(|i| if let Item::File(d) = i { d.activity() } else { None }) {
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

    pub fn add(&self, o: AddOptions) -> Result<Value, String> {
        let url = o.url.trim().to_string();
        match url::Url::parse(&url) {
            Ok(u) if u.scheme() == "http" || u.scheme() == "https" => {}
            _ => return Err("Enter a valid http(s) address.".into()),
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
        let d = Download::new(rec, self.shared.clone());
        self.items.lock().unwrap().insert(d.id.clone(), Item::File(d.clone()));
        let snap = d.snapshot();
        self.emitter.emit("added", snap.clone());
        self.save();
        if o.start.unwrap_or(true) && !o.queue {
            d.start();
        }
        if o.queue {
            self.pump();
            self.emitter.emit("queue", self.queue_state());
        }
        Ok(snap)
    }

    /// A name not used by another download in that folder, nor by a file already there.
    pub fn unique_name(&self, dir: &str, name: &str) -> String {
        let taken: HashSet<String> = self
            .files()
            .iter()
            .map(|d| d.record())
            .filter(|r| r.dir == dir)
            .map(|r| r.filename.to_lowercase())
            .collect();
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
            let d = self.require(id)?;
            d.start();
        }
        Ok(())
    }

    pub fn pause(&self, ids: &[String]) {
        for id in ids {
            if let Some(d) = self.get(id) {
                d.pause();
            }
        }
    }

    pub fn pause_all(&self) {
        self.queue_running.store(false, Ordering::SeqCst);
        for d in self.files() {
            d.pause();
        }
        self.emitter.emit("queue", self.queue_state());
    }

    pub async fn remove(&self, ids: &[String], delete_file: bool) {
        for id in ids {
            let item = self.items.lock().unwrap().get(id).map(|i| match i {
                Item::File(d) => Some(d.clone()),
                Item::Other(_) => None,
            });
            match item {
                Some(Some(d)) => {
                    if d.active() {
                        d.pause();
                        d.wait_until_stopped(Duration::from_secs(5)).await;
                    }
                    d.remove_files(delete_file).await;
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
        let ids: Vec<String> = self.files().iter().filter(|d| d.status() == "completed").map(|d| d.id.clone()).collect();
        self.remove(&ids, false).await;
        ids
    }

    pub fn update(&self, id: &str, patch: &Value) -> Result<(), String> {
        let d = self.require(id)?;
        if let Some(desc) = patch.get("description") {
            d.with_record(|r| r.description = desc.as_str().map(str::to_string).unwrap_or_else(|| desc.to_string()));
        }
        if let Some(mc) = patch.get("maxConnections") {
            d.with_record(|r| r.max_connections = mc.as_u64().filter(|&n| n > 0).map(|n| n as u32));
        }
        if let Some(sl) = patch.get("speedLimit") {
            d.set_speed_limit(sl.as_u64().unwrap_or(0) as u32);
        }
        if let Some(name) = patch.get("filename").and_then(Value::as_str).filter(|n| !n.is_empty()) {
            let st = d.status();
            if !d.active() && st != "completed" {
                d.suggest_name(name);
            }
        }
        d.changed(true);
        Ok(())
    }

    pub async fn rename(&self, id: &str, new_name: &str) -> Result<(), String> {
        let d = self.require(id)?;
        let new_name = sanitize_filename(new_name);
        let rec = d.record();
        if rec.status == "completed" {
            let target = Path::new(&rec.dir).join(&new_name);
            if target.exists() {
                return Err("A file with that name already exists.".into());
            }
            tokio::fs::rename(rec.final_path(), &target).await.map_err(|e| e.to_string())?;
            d.with_record(|r| r.filename = new_name.clone());
        } else {
            if rec.active() {
                return Err("Pause the download before renaming it.".into());
            }
            let old_part = rec.part_path();
            d.with_record(|r| r.filename = new_name.clone());
            let _ = tokio::fs::rename(old_part, d.record().part_path()).await;
        }
        d.with_record(|r| r.category = category_for(&new_name).into());
        d.changed(true);
        Ok(())
    }

    pub async fn refresh_address(&self, id: &str, url: String) -> Result<(), String> {
        self.require(id)?.refresh_address(url).await
    }

    pub fn redownload(&self, id: &str) -> Result<Value, String> {
        let r = self.require(id)?.record();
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

    /// Where a download's file is (or will be), and whether it's finished.
    pub fn paths(&self, id: &str) -> Option<(PathBuf, PathBuf, bool)> {
        let r = self.get(id)?.record();
        Some((r.final_path(), PathBuf::from(&r.dir), r.status == "completed"))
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
                Item::File(d) => d.with_record(|r| r.queued.then(|| r.status.clone())),
                Item::Other(v) => v.get("queued").and_then(Value::as_bool).filter(|&q| q).map(|_| v["status"].as_str().unwrap_or("").to_string()),
            })
            .collect();
        json!({ "running": self.queue_running(), "total": queued.len(), "remaining": queued.iter().filter(|s| *s != "completed").count() })
    }

    /// Put downloads in the main queue or take them out. Downloads in the queue that aren't
    /// running wait as "queued"; taken out, they are "paused".
    pub fn set_queued(&self, ids: &[String], queued: bool) {
        for id in ids {
            let Some(d) = self.get(id) else { continue };
            let changed = d.with_record(|r| {
                if r.status == "completed" {
                    return false;
                }
                r.queued = queued;
                if !r.active() && r.status != "finishing" {
                    r.status = if queued { "queued".into() } else { "paused".into() };
                }
                true
            });
            if changed {
                d.changed(true);
            }
        }
        if queued {
            self.pump();
        }
        self.emitter.emit("queue", self.queue_state());
    }

    pub fn start_queue(&self) {
        self.queue_running.store(true, Ordering::SeqCst);
        for d in self.files() {
            let woke = d.with_record(|r| {
                let wake = r.queued && (r.status == "paused" || r.status == "error");
                if wake {
                    r.status = "queued".into();
                    r.error = None;
                }
                wake
            });
            if woke {
                d.changed(true);
            }
        }
        self.pump();
        self.emitter.emit("queue", self.queue_state());
        self.check_queue_done(); // nothing to do: finish at once
    }

    pub fn stop_queue(&self) {
        self.queue_running.store(false, Ordering::SeqCst);
        for d in self.files() {
            if d.with_record(|r| r.queued) {
                d.pause();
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
        let files = self.files();
        let running = files.iter().filter(|d| d.active()).count();
        let mut slots = max.saturating_sub(running);
        for d in files {
            if slots == 0 {
                break;
            }
            if d.with_record(|r| r.queued && r.status == "queued") {
                d.start(); // turns "connecting" before it returns, so the count stays right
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
            .files()
            .iter()
            .any(|d| d.with_record(|r| r.queued && matches!(r.status.as_str(), "queued" | "connecting" | "downloading" | "finishing")));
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
    pub async fn shutdown(&self) {
        let active: Vec<Arc<Download>> = self.files().into_iter().filter(|d| d.active()).collect();
        for d in &active {
            d.pause();
        }
        for d in &active {
            d.wait_until_stopped(Duration::from_secs(3)).await;
        }
        if let Err(e) = self.save_now().await {
            eprintln!("Could not save the store: {e}");
        }
    }
}

/// How an entry this build can't run yet looks in the list.
fn other_snapshot(v: &Value) -> Value {
    let mut v = v.clone();
    if let Value::Object(o) = &mut v {
        o.remove("cookies");
        o.remove("cookieFile");
        let completed = o.get("status").and_then(Value::as_str) == Some("completed");
        let size = o.get("size").and_then(Value::as_i64).unwrap_or(-1);
        let done: i64 = o
            .get("streams")
            .and_then(Value::as_array)
            .map(|s| s.iter().filter_map(|st| st.get("done").and_then(Value::as_i64)).sum())
            .unwrap_or(0);
        o.insert("downloaded".into(), (if completed && size > 0 { size } else { done }).into());
        o.insert("speed".into(), 0.into());
        o.insert("eta".into(), (-1).into());
        o.insert("connections".into(), json!([]));
    }
    v
}
