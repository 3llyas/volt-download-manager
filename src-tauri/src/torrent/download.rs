//! One torrent download, shown as a row of the download list. Each chosen file is a band of the
//! segment bar. Starting adds the torrent to librqbit's session (which checks what is already on
//! disk and carries on from there); pausing or finishing takes it out again.

use super::{limit_bps, session, torrent_file_path, TorrentFile};
use crate::engine::download::DlEvent;
use crate::engine::util::now_ms;
use crate::engine::Shared;
use librqbit::api::TorrentIdOrHash;
use librqbit::limits::LimitsConfig;
use librqbit::{AddTorrent, AddTorrentOptions, ManagedTorrent, TorrentStatsState};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

fn neg1() -> i64 {
    -1
}
fn torrent_kind() -> String {
    "torrent".into()
}

/// What is saved in volt-store.json. Unknown fields are kept in `extra`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentRecord {
    #[serde(default = "torrent_kind")]
    pub kind: String,
    pub id: String,
    /// The magnet link, .torrent address or file the torrent came from (shown as its address).
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub info_hash: String,
    /// The torrent's own name.
    #[serde(default)]
    pub title: String,
    /// What is saved in `dir`: the torrent's folder, or its file when it has only one.
    pub filename: String,
    pub dir: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub description: String,
    /// Bytes of the chosen files.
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
    /// KB/s, 0 for none.
    #[serde(default)]
    pub speed_limit: u32,
    #[serde(default)]
    pub elapsed: i64,
    #[serde(default)]
    pub files: Vec<TorrentFile>,
    /// More than one file: they go in a folder named `filename`.
    #[serde(default)]
    pub multi: bool,
    #[serde(default)]
    pub uploaded: i64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl TorrentRecord {
    pub fn active(&self) -> bool {
        matches!(self.status.as_str(), "downloading" | "connecting" | "finishing")
    }
    /// The folder librqbit writes the torrent's files into (their paths are relative to it).
    pub fn output_folder(&self) -> PathBuf {
        if self.multi { Path::new(&self.dir).join(&self.filename) } else { PathBuf::from(&self.dir) }
    }
    pub fn final_path(&self) -> PathBuf {
        Path::new(&self.dir).join(&self.filename)
    }
    fn chosen(&self) -> impl Iterator<Item = &TorrentFile> {
        self.files.iter().filter(|f| f.selected)
    }
    pub fn downloaded(&self) -> i64 {
        if self.status == "completed" {
            return self.size.max(0);
        }
        self.chosen().map(|f| f.done.min(f.size.max(0))).sum()
    }
    /// The files to fetch, or None for all of them.
    fn only_files(&self) -> Option<Vec<usize>> {
        if self.files.iter().all(|f| f.selected) { None } else { Some(self.chosen().map(|f| f.index).collect()) }
    }
}

struct State {
    rec: TorrentRecord,
    /// librqbit's id for the torrent while it is in the session.
    handle: Option<Arc<ManagedTorrent>>,
    /// A run is under way (from start until the torrent is out of the session again).
    running: bool,
    stopping: bool,
    /// Start again once stopped (a new speed limit).
    restart: bool,
    speed: f64,
    up_speed: f64,
    peers: u32,
    seeds: u32,
    note: String,
    run_start: Option<i64>,
}

pub struct TorrentDownload {
    pub id: String,
    state: Mutex<State>,
    wake: Notify,
    shared: Arc<Shared>,
}

impl TorrentDownload {
    pub fn new(mut rec: TorrentRecord, shared: Arc<Shared>) -> Arc<Self> {
        rec.kind = "torrent".into();
        if rec.status.is_empty() || rec.active() {
            rec.status = "paused".into();
        }
        if rec.category.is_empty() {
            rec.category = super::largest_category(&rec.files).into();
        }
        if rec.added == 0 {
            rec.added = now_ms();
        }
        Arc::new(TorrentDownload {
            id: rec.id.clone(),
            state: Mutex::new(State {
                rec,
                handle: None,
                running: false,
                stopping: false,
                restart: false,
                speed: 0.0,
                up_speed: 0.0,
                peers: 0,
                seeds: 0,
                note: String::new(),
                run_start: None,
            }),
            wake: Notify::new(),
            shared,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub fn record(&self) -> TorrentRecord {
        self.lock().rec.clone()
    }

    pub fn with_record<R>(&self, f: impl FnOnce(&mut TorrentRecord) -> R) -> R {
        f(&mut self.lock().rec)
    }

    pub fn active(&self) -> bool {
        self.lock().rec.active()
    }

    pub fn status(&self) -> String {
        self.lock().rec.status.clone()
    }

    pub fn torrent_file(&self) -> PathBuf {
        torrent_file_path(&self.shared.data_dir, &self.id)
    }

    /// Speed, size and bytes done, if it is running.
    pub fn activity(&self) -> Option<(f64, i64, i64)> {
        let st = self.lock();
        st.rec.active().then(|| (st.speed, st.rec.size, st.rec.downloaded()))
    }

    pub fn snapshot(&self) -> Value {
        let st = self.lock();
        let rec = &st.rec;
        let completed = rec.status == "completed";
        let downloaded = rec.downloaded();
        // each chosen file is a band of the segment bar
        let mut at = 0i64;
        let segments: Vec<Value> = rec
            .chosen()
            .map(|f| {
                let len = f.size.max(1);
                let pos = at + if completed { len } else { f.done.clamp(0, len) };
                let seg = json!({ "start": at, "end": at + len - 1, "pos": pos, "label": f.name });
                at += len;
                seg
            })
            .collect();
        let active = rec.active();
        let speed = if active { st.speed } else { 0.0 };
        let eta = if rec.status == "downloading" && speed > 0.0 && rec.size > 0 {
            (rec.size - downloaded).max(0) as f64 / speed
        } else {
            -1.0
        };
        let elapsed = rec.elapsed + st.run_start.map(|t| now_ms() - t).unwrap_or(0);
        let mut v = serde_json::to_value(rec).unwrap_or(Value::Null);
        if let Value::Object(o) = &mut v {
            o.insert("downloaded".into(), downloaded.into());
            o.insert("resumable".into(), true.into());
            o.insert("referrer".into(), "".into());
            o.insert("finalUrl".into(), Value::Null);
            o.insert("maxConnections".into(), Value::Null);
            o.insert("segments".into(), Value::Array(segments));
            o.insert("connections".into(), json!([]));
            o.insert("speed".into(), speed.into());
            o.insert("upSpeed".into(), (if active { st.up_speed } else { 0.0 }).into());
            o.insert("peers".into(), (if active { st.peers } else { 0 }).into());
            o.insert("seeds".into(), (if active { st.seeds } else { 0 }).into());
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

    /// A speed limit for this torrent (KB/s, 0 for none). librqbit takes it when the torrent is
    /// added, so a running torrent restarts.
    pub fn set_speed_limit(self: &Arc<Self>, kbps: u32) {
        let running = {
            let mut st = self.lock();
            if st.rec.speed_limit == kbps {
                return;
            }
            st.rec.speed_limit = kbps;
            let r = st.rec.active();
            if r {
                st.restart = true;
            }
            r
        };
        self.changed(true);
        if running {
            self.pause();
        }
    }

    // ------------------------------------------------------------------ running

    pub fn start(self: &Arc<Self>) {
        {
            let mut st = self.lock();
            if st.rec.active() || st.rec.status == "completed" || st.running {
                return;
            }
            st.stopping = false;
            st.restart = false;
            st.running = true;
            st.rec.error = None;
            st.rec.status = "connecting".into();
            st.note = "Starting the torrent…".into();
            st.rec.last_try = Some(now_ms());
            st.run_start = Some(now_ms());
        }
        self.changed(true);
        let me = self.clone();
        self.shared.rt.spawn(async move { me.run().await });
    }

    async fn run(self: Arc<Self>) {
        let bytes = match tokio::fs::read(self.torrent_file()).await {
            Ok(b) => b,
            Err(e) => return self.end_with_error(format!("The copy of the .torrent Volt kept for this download is missing ({e}). Add the torrent again.")).await,
        };
        let settings = self.shared.settings.read().unwrap().clone();
        let session = match session(&self.shared.data_dir, &settings).await {
            Ok(s) => s,
            Err(e) => return self.end_with_error(e).await,
        };
        let (out, only_files, kbps) = {
            let st = self.lock();
            (st.rec.output_folder(), st.rec.only_files(), st.rec.speed_limit as u64)
        };
        if let Err(e) = tokio::fs::create_dir_all(&out).await {
            return self.end_with_error(format!("Could not create the folder: {e}")).await;
        }
        if self.lock().stopping {
            return self.stopped().await;
        }
        let opts = AddTorrentOptions {
            output_folder: Some(out.to_string_lossy().into_owned()),
            only_files,
            // pick up what is already on disk (a paused download, or files from elsewhere)
            overwrite: true,
            ratelimits: LimitsConfig { download_bps: limit_bps(kbps), upload_bps: None },
            ..Default::default()
        };
        let handle = match session.add_torrent(AddTorrent::from_bytes(bytes), Some(opts)).await {
            Ok(r) => match r.into_handle() {
                Some(h) => h,
                None => return self.end_with_error("The torrent engine didn't start this torrent.".into()).await,
            },
            Err(e) => return self.end_with_error(format!("Couldn't start the torrent: {e:#}")).await,
        };
        self.lock().handle = Some(handle.clone());
        self.watch(&handle).await;
        // out of the session again: paused, finished or failed
        if let Err(e) = session.delete(TorrentIdOrHash::Id(handle.id()), false).await {
            eprintln!("Couldn't take torrent {} out of the session: {e:#}", self.id);
        }
        let (stopping, failed, done) = {
            let mut st = self.lock();
            st.handle = None;
            (st.stopping, st.rec.status == "error", st.rec.status == "completed")
        };
        if done {
            self.completed();
        } else if failed {
            self.end_run();
        } else if stopping {
            self.stopped().await;
        } else {
            self.end_run();
        }
    }

    /// Follow the torrent until it finishes, fails or is paused.
    async fn watch(&self, handle: &Arc<ManagedTorrent>) {
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let mut last_save = Instant::now();
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = self.wake.notified() => {}
            }
            if self.lock().stopping {
                return;
            }
            let s = handle.stats();
            let mut persist = false;
            {
                let mut st = self.lock();
                for f in &mut st.rec.files {
                    if let Some(&have) = s.file_progress.get(f.index) {
                        f.done = have as i64;
                    }
                }
                // (the size stays the chosen files' sizes: librqbit's total also counts the
                // edges of neighbouring files that share a piece with them)
                st.rec.uploaded = st.rec.uploaded.max(s.uploaded_bytes as i64);
                match s.state {
                    TorrentStatsState::Initializing { .. } => {
                        st.rec.status = "connecting".into();
                        let pct = if s.total_bytes > 0 { s.progress_bytes as f64 / s.total_bytes as f64 * 100.0 } else { 0.0 };
                        st.note = format!("Checking the files already on disk… {pct:.0}%");
                        st.speed = 0.0;
                    }
                    TorrentStatsState::Live => {
                        if st.rec.status != "downloading" {
                            st.rec.status = "downloading".into();
                            persist = true;
                        }
                        if let Some(live) = &s.live {
                            st.speed = live.download_speed.as_bytes() as f64;
                            st.up_speed = live.upload_speed.as_bytes() as f64;
                            st.peers = live.snapshot.peer_stats.live;
                            st.seeds = live.snapshot.peer_stats.live_seeders;
                            let seen = live.snapshot.peer_stats.seen;
                            st.note = match st.peers {
                                0 if seen == 0 => "Looking for peers…".into(),
                                0 => format!("Connecting to peers ({seen} found)…"),
                                1 => "Downloading from 1 peer".into(),
                                n => format!("Downloading from {n} peers"),
                            };
                        }
                    }
                    TorrentStatsState::Paused => {
                        st.speed = 0.0;
                    }
                    TorrentStatsState::Error => {
                        let err = s.error.clone().unwrap_or_else(|| "The torrent stopped with an error.".into());
                        drop(st);
                        self.fail(err);
                        return;
                    }
                }
                if s.finished && !matches!(s.state, TorrentStatsState::Initializing { .. }) {
                    for f in &mut st.rec.files {
                        if f.selected {
                            f.done = f.size;
                        }
                    }
                    st.rec.status = "completed".into();
                    st.rec.completed_at = Some(now_ms());
                    st.rec.queued = false;
                    st.note.clear();
                    drop(st);
                    return;
                }
            }
            if last_save.elapsed() > Duration::from_secs(10) {
                persist = true;
                last_save = Instant::now();
            }
            self.changed(persist);
        }
    }

    fn end_run(&self) {
        let mut st = self.lock();
        if let Some(t) = st.run_start.take() {
            st.rec.elapsed += now_ms() - t;
        }
        st.speed = 0.0;
        st.up_speed = 0.0;
        st.peers = 0;
        st.seeds = 0;
        st.running = false;
    }

    fn completed(&self) {
        self.end_run();
        self.changed(true);
        self.send(DlEvent::Completed { id: self.id.clone() });
    }

    async fn end_with_error(self: &Arc<Self>, err: String) {
        if self.lock().stopping {
            return self.stopped().await;
        }
        self.fail(err);
        self.end_run();
    }

    /// A run ended because it was paused.
    async fn stopped(self: &Arc<Self>) {
        self.end_run();
        let restart = {
            let mut st = self.lock();
            if st.rec.status != "error" && st.rec.status != "completed" {
                st.rec.status = "paused".into();
            }
            st.stopping = false;
            std::mem::take(&mut st.restart)
        };
        self.changed(true);
        self.send(DlEvent::Stopped { id: self.id.clone() });
        if restart {
            self.start();
        }
    }

    pub fn pause(self: &Arc<Self>) {
        let mut st = self.lock();
        if !st.rec.active() && !st.running {
            if st.rec.status == "queued" || st.rec.status == "error" {
                st.rec.status = "paused".into();
                drop(st);
                self.changed(true);
            }
            return;
        }
        st.stopping = true;
        st.note = "Pausing…".into();
        drop(st);
        self.wake.notify_one();
    }

    fn fail(&self, err: String) {
        {
            let mut st = self.lock();
            if st.rec.status == "error" {
                return;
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

    /// The kept .torrent; the downloaded files too when unfinished, or with `delete_file`.
    /// Only the torrent's own files are deleted, then the folders they leave empty.
    pub async fn remove_files(&self, delete_file: bool) {
        let rec = self.record();
        let _ = tokio::fs::remove_file(self.torrent_file()).await;
        if rec.status == "completed" && !delete_file {
            return;
        }
        let out = rec.output_folder();
        let mut dirs = Vec::new();
        for f in &rec.files {
            let path = out.join(&f.name);
            if !path.starts_with(&out) {
                continue;
            }
            let _ = tokio::fs::remove_file(&path).await;
            let mut d = path.parent().map(Path::to_path_buf);
            while let Some(p) = d {
                if !p.starts_with(&out) || p == Path::new(&rec.dir) {
                    break;
                }
                d = p.parent().map(Path::to_path_buf);
                dirs.push(p);
            }
        }
        // deepest first; remove_dir only removes empty folders
        dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        dirs.dedup();
        for d in dirs {
            let _ = tokio::fs::remove_dir(&d).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(multi: bool, files: Vec<TorrentFile>) -> TorrentRecord {
        serde_json::from_value(json!({
            "id": "t1", "filename": "Show", "dir": "C:\\Downloads", "files": files, "multi": multi, "status": "paused", "size": 30,
        }))
        .unwrap()
    }

    fn file(index: usize, name: &str, size: i64, done: i64, selected: bool) -> TorrentFile {
        TorrentFile { index, name: name.into(), size, done, selected }
    }

    #[test]
    fn folders_and_progress() {
        let r = rec(true, vec![file(0, "a.mkv", 20, 5, true), file(2, "b.nfo", 10, 10, false)]);
        assert_eq!(r.kind, "torrent");
        assert_eq!(r.output_folder(), Path::new("C:\\Downloads").join("Show"));
        assert_eq!(r.downloaded(), 5, "only the chosen files count");
        assert_eq!(r.only_files(), Some(vec![0]));
        let single = rec(false, vec![file(0, "one.iso", 30, 0, true)]);
        assert_eq!(single.output_folder(), PathBuf::from("C:\\Downloads"));
        assert_eq!(single.only_files(), None, "all files chosen: no filter");
    }

    #[test]
    fn keeps_unknown_fields() {
        let r: TorrentRecord = serde_json::from_value(json!({ "kind": "torrent", "id": "x", "filename": "f", "dir": "d", "later": 1 })).unwrap();
        assert_eq!(serde_json::to_value(&r).unwrap()["later"], 1);
        assert_eq!(r.size, -1);
    }
}
