//! One download (port of src/main/engine/download.js).
//!
//! Segments are `{ start, end, pos }`: `pos` is the next byte to write and `end` is inclusive
//! (`end = -1` means "unknown length, read to EOF"). A segment is done when `pos > end`.
//! Like IDM, when a connection finishes its segment it splits the largest remaining segment in
//! half and takes the second half, so every connection stays busy until the last byte.

use super::http::{client, describe_error, describe_http_error};
use super::limiter::RateLimiter;
use super::util::{category_for, filename_from_content_disposition, filename_from_url, now_ms, sanitize_filename};
use super::Shared;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::VecDeque;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Never split a segment that has less than twice this left.
pub const MIN_SPLIT: i64 = 1024 * 1024;
pub const MAX_SEGMENT_RETRIES: u32 = 8;
/// Write to disk once this much has arrived on a connection (or every FLUSH_EVERY).
const FLUSH_BYTES: usize = 256 * 1024;
const FLUSH_EVERY: Duration = Duration::from_millis(250);

static SEG_IDS: AtomicU64 = AtomicU64::new(1);
fn next_seg_id() -> u64 {
    SEG_IDS.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Segment {
    pub start: i64,
    pub end: i64,
    pub pos: i64,
    /// Bytes a connection has claimed but not written yet (runtime only).
    #[serde(skip)]
    pub inflight: i64,
    #[serde(skip, default = "next_seg_id")]
    pub id: u64,
}

impl Segment {
    fn new(start: i64, end: i64) -> Self {
        Segment { start, end, pos: start, inflight: 0, id: next_seg_id() }
    }
    pub fn done(&self) -> bool {
        self.end >= 0 && self.pos > self.end
    }
    fn left(&self) -> i64 {
        self.end - (self.pos + self.inflight) + 1
    }
}

/// Why a connection stopped. `dead_link`: the server says the address no longer works (an
/// expired link, usually), so asking again won't help.
struct SegErr {
    msg: String,
    dead_link: bool,
}

impl From<String> for SegErr {
    fn from(msg: String) -> Self {
        SegErr { msg, dead_link: false }
    }
}

impl From<&str> for SegErr {
    fn from(msg: &str) -> Self {
        msg.to_string().into()
    }
}

/// The answers that mean the address itself has stopped working, rather than a busy server.
fn is_dead_link(code: u16) -> bool {
    matches!(code, 401 | 403 | 404 | 410)
}

fn dead_link_message(code: u16) -> String {
    let what = match code {
        401 => "The server now asks for a login (401)",
        403 => "The server refused access (403)",
        404 => "File not found on server (404)",
        _ => "The file is gone from the server (410)",
    };
    format!("{what}. The link may have expired: use Refresh address to paste a new one, and Volt keeps what it has downloaded.")
}

fn neg1() -> i64 {
    -1
}

/// What is saved in volt-store.json. Fields this version doesn't know are kept in `extra`
/// and written back unchanged.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub id: String,
    pub url: String,
    #[serde(default)]
    pub final_url: Option<String>,
    #[serde(default)]
    pub referrer: String,
    #[serde(default)]
    pub cookies: String,
    #[serde(default)]
    pub user_agent: String,
    pub filename: String,
    pub dir: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "neg1")]
    pub size: i64,
    #[serde(default)]
    pub resumable: Option<bool>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub segments: Vec<Segment>,
    #[serde(default)]
    pub added: i64,
    #[serde(default)]
    pub last_try: Option<i64>,
    #[serde(default)]
    pub completed_at: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub max_connections: Option<u32>,
    #[serde(default)]
    pub queued: bool,
    /// KB/s, per file (0 = no limit).
    #[serde(default)]
    pub speed_limit: u32,
    #[serde(default)]
    pub elapsed: i64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Record {
    pub fn part_path(&self) -> PathBuf {
        Path::new(&self.dir).join(format!("{}.volt-part", self.filename))
    }
    pub fn final_path(&self) -> PathBuf {
        Path::new(&self.dir).join(&self.filename)
    }
    pub fn active(&self) -> bool {
        self.status == "downloading" || self.status == "connecting"
    }
    pub fn downloaded(&self) -> i64 {
        let sum: i64 = self.segments.iter().map(|s| (s.pos - s.start).max(0)).sum();
        if self.status == "completed" && self.size > 0 { self.size } else { sum }
    }
}

/// Events a download sends to its manager.
#[derive(Debug)]
pub enum DlEvent {
    Changed { id: String, persist: bool },
    Completed { id: String },
    Failed { id: String, error: String },
    Stopped { id: String },
}

struct Conn {
    id: u64,
    seg: u64,
}

struct State {
    rec: Record,
    conns: Vec<Conn>,
    stopping: bool,
    cancel: CancellationToken,
    file: Option<Arc<File>>,
    samples: VecDeque<(Instant, usize)>,
    speed: f64,
    run_start: Option<i64>,
}

pub struct Download {
    pub id: String,
    state: Mutex<State>,
    limiter: RateLimiter,
    shared: Arc<Shared>,
}

pub struct ProbeInfo {
    pub final_url: String,
    pub size: i64,
    pub resumable: bool,
    pub filename: Option<String>,
    pub content_type: String,
}

impl Download {
    pub fn new(mut rec: Record, shared: Arc<Shared>) -> Arc<Self> {
        if rec.category.is_empty() {
            rec.category = category_for(&rec.filename).into();
        }
        // A download that was running when Volt closed comes back paused.
        if rec.status.is_empty() || rec.status == "downloading" || rec.status == "connecting" {
            rec.status = "paused".into();
        }
        if rec.added == 0 {
            rec.added = now_ms();
        }
        let limiter = RateLimiter::new(rec.speed_limit as u64 * 1024);
        Arc::new(Download {
            id: rec.id.clone(),
            state: Mutex::new(State {
                rec,
                conns: Vec::new(),
                stopping: false,
                cancel: CancellationToken::new(),
                file: None,
                samples: VecDeque::new(),
                speed: 0.0,
                run_start: None,
            }),
            limiter,
            shared,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// A copy of the saved fields.
    pub fn record(&self) -> Record {
        self.lock().rec.clone()
    }

    pub fn with_record<R>(&self, f: impl FnOnce(&mut Record) -> R) -> R {
        f(&mut self.lock().rec)
    }

    pub fn active(&self) -> bool {
        self.lock().rec.active()
    }

    pub fn status(&self) -> String {
        self.lock().rec.status.clone()
    }

    /// Speed (bytes a second), size and bytes done, if it is downloading.
    pub fn activity(&self) -> Option<(f64, i64, i64)> {
        let st = self.lock();
        st.rec.active().then(|| (st.speed, st.rec.size, st.rec.downloaded()))
    }

    /// What the window shows: the saved fields (without cookies) plus live figures.
    pub fn snapshot(&self) -> Value {
        let st = self.lock();
        let rec = &st.rec;
        let downloaded = rec.downloaded();
        let active = rec.active();
        let remaining = if rec.size > 0 { rec.size - downloaded } else { -1 };
        let speed = if active { st.speed } else { 0.0 };
        let eta = if active && speed > 0.0 && remaining >= 0 { remaining as f64 / speed } else { -1.0 };
        let connections: Vec<usize> = st
            .conns
            .iter()
            .filter_map(|c| rec.segments.iter().position(|s| s.id == c.seg))
            .collect();
        let elapsed = rec.elapsed + st.run_start.map(|t| now_ms() - t).unwrap_or(0);
        let mut v = serde_json::to_value(rec).unwrap_or(Value::Null);
        if let Value::Object(o) = &mut v {
            o.remove("cookies");
            o.insert("downloaded".into(), downloaded.into());
            o.insert("speed".into(), speed.into());
            o.insert("eta".into(), eta.into());
            o.insert("connections".into(), serde_json::to_value(connections).unwrap());
            o.insert("elapsed".into(), elapsed.into());
        }
        v
    }

    pub fn set_speed_limit(&self, kbps: u32) {
        self.lock().rec.speed_limit = kbps;
        self.limiter.set_rate(kbps as u64 * 1024);
        self.changed(true);
    }

    pub fn changed(&self, persist: bool) {
        let _ = self.shared.tx.send(DlEvent::Changed { id: self.id.clone(), persist });
    }

    fn send(&self, ev: DlEvent) {
        let _ = self.shared.tx.send(ev);
    }

    // ------------------------------------------------------------------ probe

    /// Ask the server about a file without downloading it.
    pub async fn probe_url(shared: &Shared, url: &str, referrer: &str, cookies: &str, user_agent: &str) -> Result<ProbeInfo, String> {
        let req = request(url, referrer, cookies, user_agent).header("Range", "bytes=0-");
        let res = tokio::time::timeout(shared.timeout(), req.send())
            .await
            .map_err(|_| "Connection timed out".to_string())?
            .map_err(|e| describe_error(&e))?;
        let code = res.status().as_u16();
        if code >= 400 {
            return Err(describe_http_error(code));
        }
        let final_url = res.url().to_string();
        let h = res.headers();
        let header = |n: &str| h.get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
        let total = header("content-range")
            .and_then(|cr| cr.rsplit('/').next().and_then(|t| t.trim().parse::<i64>().ok()));
        let (resumable, size) = match (code, total) {
            (206, Some(t)) => (true, t),
            _ => (false, header("content-length").and_then(|l| l.parse::<i64>().ok()).filter(|&l| l > 0).unwrap_or(-1)),
        };
        let filename = filename_from_content_disposition(header("content-disposition").as_deref())
            .or_else(|| filename_from_url(&final_url));
        Ok(ProbeInfo { final_url, size, resumable, filename, content_type: header("content-type").unwrap_or_default() })
    }

    async fn probe(&self) -> Result<ProbeInfo, String> {
        let (url, referrer, cookies, ua) = {
            let st = self.lock();
            (st.rec.url.clone(), st.rec.referrer.clone(), st.rec.cookies.clone(), st.rec.user_agent.clone())
        };
        let info = Self::probe_url(&self.shared, &url, &referrer, &cookies, &ua).await?;
        let mut st = self.lock();
        st.rec.final_url = Some(info.final_url.clone());
        st.rec.resumable = Some(info.resumable);
        st.rec.size = info.size;
        Ok(info)
    }

    // ------------------------------------------------------------------ lifecycle

    /// Start (or resume) the download. The status turns to "connecting" before this returns, so
    /// the queue can count it as running straight away; the rest happens on the runtime.
    pub fn start(self: &Arc<Self>) {
        let cancel = {
            let mut st = self.lock();
            if st.rec.active() || st.rec.status == "completed" || st.rec.status == "finishing" {
                return;
            }
            st.stopping = false;
            st.cancel = CancellationToken::new();
            st.rec.error = None;
            st.rec.status = "connecting".into();
            st.rec.last_try = Some(now_ms());
            st.cancel.clone()
        };
        self.changed(true);
        let me = self.clone();
        self.shared.rt.spawn(async move { me.run(cancel).await });
    }

    async fn run(self: Arc<Self>, cancel: CancellationToken) {
        match self.prepare(&cancel).await {
            Err(e) => self.fail(e).await,
            Ok(false) => {} // paused while connecting: pause() already wrapped up
            Ok(true) => {
                let (pending, limit) = {
                    let st = self.lock();
                    let pending: Vec<u64> = st.rec.segments.iter().filter(|s| !s.done()).map(|s| s.id).collect();
                    (pending, self.connection_limit(&st.rec))
                };
                if pending.is_empty() {
                    return self.complete().await;
                }
                for seg in pending.into_iter().take(limit) {
                    self.spawn(seg);
                }
                // more idle connection slots than unfinished segments? split to fill them
                while self.conn_count() < limit && self.split_and_spawn() {}
            }
        }
    }

    /// Probe if needed, plan segments and open the part file. Ok(false) if paused meanwhile.
    async fn prepare(&self, cancel: &CancellationToken) -> Result<bool, String> {
        let needs_probe = {
            let st = self.lock();
            st.rec.resumable.is_none() || st.rec.segments.is_empty()
        };
        if needs_probe {
            tokio::select! {
                _ = cancel.cancelled() => return Ok(false),
                r = self.probe() => { r?; }
            }
        }
        let (dir, part, legacy, fresh) = {
            let st = self.lock();
            if st.stopping {
                return Ok(false);
            }
            let fresh = st.rec.segments.is_empty() || st.rec.resumable != Some(true);
            let legacy = Path::new(&st.rec.dir).join(format!("{}.strata-part", st.rec.filename));
            (PathBuf::from(&st.rec.dir), st.rec.part_path(), legacy, fresh)
        };
        tokio::fs::create_dir_all(&dir).await.map_err(|e| format!("Could not create the folder: {e}"))?;
        // A download started before the rename to Volt has a .strata-part file: carry it over.
        if !fresh {
            let _ = tokio::fs::rename(&legacy, &part).await;
        }
        let exists = tokio::fs::metadata(&part).await.is_ok();
        let truncate = fresh || !exists;
        let size = self.lock().rec.size;
        let file = {
            let part = part.clone();
            tokio::task::spawn_blocking(move || -> std::io::Result<File> {
                let f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(truncate).open(&part)?;
                if size > 0 {
                    let _ = f.set_len(size as u64);
                }
                Ok(f)
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("Could not open the file: {e}"))?
        };
        let mut st = self.lock();
        if st.stopping {
            return Ok(false);
        }
        if fresh || !exists {
            // a fresh start, or the part file vanished: start over
            let limit = self.connection_limit(&st.rec);
            plan_segments(&mut st.rec, limit);
        }
        st.file = Some(Arc::new(file));
        st.rec.status = "downloading".into();
        st.run_start = Some(now_ms());
        drop(st);
        self.changed(true);
        Ok(true)
    }

    fn connection_limit(&self, rec: &Record) -> usize {
        if rec.resumable != Some(true) {
            return 1;
        }
        let n = rec.max_connections.unwrap_or(0) as usize;
        let n = if n > 0 { n } else { self.shared.max_connections() };
        n.clamp(1, 32)
    }

    /// Give a free connection work: an orphaned segment (one whose connection dropped out) if
    /// there is one, otherwise the second half of the busiest segment. False if there is none.
    ///
    /// Orphans come first: several can be left with the same amount to do, and looking only at
    /// "the biggest piece" would send every free connection to the same one, leaving the others
    /// until a lone connection fails on them.
    fn split_and_spawn(self: &Arc<Self>) -> bool {
        let seg_id = {
            let mut st = self.lock();
            if st.rec.resumable != Some(true) || st.stopping {
                return false;
            }
            let busy = |st: &State, id: u64| st.conns.iter().any(|c| c.seg == id);
            let orphan = st
                .rec
                .segments
                .iter()
                .filter(|s| !s.done() && s.left() > 0 && !busy(&st, s.id))
                .max_by_key(|s| s.left())
                .map(|s| s.id);
            if let Some(id) = orphan {
                id
            } else {
                let best = st
                    .rec
                    .segments
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| !s.done())
                    .max_by_key(|(_, s)| s.left())
                    .map(|(i, s)| (i, s.left()));
                let Some((idx, left)) = best else { return false };
                if left < MIN_SPLIT * 2 {
                    return false;
                }
                let s = &st.rec.segments[idx];
                let mid = s.pos + s.inflight + left / 2;
                let fresh = Segment::new(mid, s.end);
                let id = fresh.id;
                st.rec.segments[idx].end = mid - 1;
                st.rec.segments.insert(idx + 1, fresh);
                id
            }
        };
        self.spawn(seg_id);
        true
    }

    fn spawn(self: &Arc<Self>, seg: u64) {
        static CONN_IDS: AtomicU64 = AtomicU64::new(1);
        let id = CONN_IDS.fetch_add(1, Ordering::Relaxed);
        let cancel = {
            let mut st = self.lock();
            st.conns.push(Conn { id, seg });
            st.cancel.clone()
        };
        let me = self.clone();
        self.shared.rt.spawn(async move { me.run_conn(id, seg, cancel).await });
    }

    fn conn_count(&self) -> usize {
        self.lock().conns.len()
    }

    fn remove_conn(&self, conn: u64) -> usize {
        let mut st = self.lock();
        st.conns.retain(|c| c.id != conn);
        st.conns.len()
    }

    async fn run_conn(self: Arc<Self>, conn: u64, seg: u64, cancel: CancellationToken) {
        let mut retries: u32 = 0;
        loop {
            {
                let st = self.lock();
                let done = st.rec.segments.iter().find(|s| s.id == seg).map_or(true, |s| s.done());
                if st.stopping || done {
                    break;
                }
            }
            if let Err(err) = self.fetch_segment(seg, &cancel, &mut retries).await {
                let (stopping, resumable) = {
                    let st = self.lock();
                    (st.stopping, st.rec.resumable == Some(true))
                };
                if stopping {
                    break;
                }
                if !resumable {
                    self.remove_conn(conn);
                    return self.fail(err.msg).await;
                }
                if err.dead_link {
                    // Retrying an expired link only hangs the download for minutes. Drop out at
                    // once: connections still receiving data finish what they have open, any
                    // piece left over meets the same answer, and the last one out reports it.
                    if self.remove_conn(conn) > 0 {
                        return;
                    }
                    return self.fail(err.msg).await;
                }
                let err = err.msg;
                retries += 1;
                if retries > MAX_SEGMENT_RETRIES {
                    // Other connections are still alive: drop only this one (as IDM does). Its
                    // segment is left orphaned and split_and_spawn() picks it up later.
                    if self.remove_conn(conn) > 0 {
                        return;
                    }
                    return self.fail(err).await;
                }
                let wait = self.shared.retry.backoff(retries);
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(wait) => {}
                }
            }
        }
        let left = self.remove_conn(conn);
        let (stopping, all_done) = {
            let st = self.lock();
            (st.stopping, st.rec.segments.iter().all(Segment::done))
        };
        if stopping {
            if left == 0 {
                self.finish_stop().await;
            }
            return;
        }
        if all_done {
            if left == 0 {
                self.complete().await;
            }
            return;
        }
        // this connection is free: help with the biggest remaining piece
        self.split_and_spawn();
    }

    /// Download one segment until it is done, the connection drops, or the download stops.
    async fn fetch_segment(&self, seg: u64, cancel: &CancellationToken, retries: &mut u32) -> Result<(), SegErr> {
        let (url, referrer, cookies, ua, resumable, range, file) = {
            let mut st = self.lock();
            let resumable = st.rec.resumable == Some(true);
            let file = st.file.clone().ok_or("The download is not open")?;
            let s = st.rec.segments.iter_mut().find(|s| s.id == seg).ok_or("Segment vanished")?;
            if !resumable {
                s.pos = s.start; // no resume support: always from the top
            }
            let range = format!("bytes={}-{}", s.pos, if s.end >= 0 { s.end.to_string() } else { String::new() });
            let url = st.rec.final_url.clone().unwrap_or_else(|| st.rec.url.clone());
            (url, st.rec.referrer.clone(), st.rec.cookies.clone(), st.rec.user_agent.clone(), resumable, range, file)
        };
        let mut req = request(&url, &referrer, &cookies, &ua);
        if resumable {
            req = req.header("Range", range);
        }
        let timeout = self.shared.timeout();
        let res = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            r = tokio::time::timeout(timeout, req.send()) => r
                .map_err(|_| "Connection timed out".to_string())?
                .map_err(|e| describe_error(&e))?,
        };
        let code = res.status().as_u16();
        if is_dead_link(code) {
            return Err(SegErr { msg: dead_link_message(code), dead_link: true });
        }
        if code >= 400 {
            return Err(describe_http_error(code).into());
        }
        if resumable && code != 206 {
            return Err("Server stopped honoring resume requests".into());
        }

        let mut stream = res.bytes_stream();
        let mut buf: Vec<u8> = Vec::with_capacity(FLUSH_BYTES + 64 * 1024);
        let mut last_flush = Instant::now();
        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => {
                    self.flush(seg, &file, &mut buf, retries).await?;
                    return Ok(());
                }
                n = tokio::time::timeout(timeout, stream.next()) => n,
            };
            match next {
                Err(_) => {
                    self.flush(seg, &file, &mut buf, retries).await?;
                    return Err("Connection timed out".into());
                }
                Ok(None) => {
                    self.flush(seg, &file, &mut buf, retries).await?;
                    let mut st = self.lock();
                    let s = st.rec.segments.iter_mut().find(|s| s.id == seg).ok_or("Segment vanished")?;
                    if s.end < 0 {
                        s.end = s.pos - 1;
                        let pos = s.pos;
                        if st.rec.size < 0 {
                            st.rec.size = pos;
                        }
                        return Ok(());
                    }
                    return if s.done() { Ok(()) } else { Err("Connection closed early".into()) };
                }
                Ok(Some(Err(e))) => {
                    self.flush(seg, &file, &mut buf, retries).await?;
                    return Err(describe_error(&e).into());
                }
                Ok(Some(Ok(bytes))) => {
                    // Another connection may have taken the end of this segment meanwhile.
                    let take = {
                        let mut st = self.lock();
                        let s = st.rec.segments.iter_mut().find(|s| s.id == seg).ok_or("Segment vanished")?;
                        let room = if s.end >= 0 { s.left() } else { i64::MAX };
                        let take = (bytes.len() as i64).min(room.max(0)) as usize;
                        s.inflight += take as i64;
                        take
                    };
                    buf.extend_from_slice(&bytes[..take]);
                    let clipped = take < bytes.len();
                    if clipped || buf.len() >= FLUSH_BYTES || last_flush.elapsed() >= FLUSH_EVERY {
                        self.flush(seg, &file, &mut buf, retries).await?;
                        last_flush = Instant::now();
                    }
                    if clipped {
                        return Ok(()); // this segment is complete
                    }
                    let wait = self.limiter.take(take).max(self.shared.limiter.take(take));
                    if !wait.is_zero() {
                        tokio::select! {
                            _ = cancel.cancelled() => {
                                self.flush(seg, &file, &mut buf, retries).await?;
                                return Ok(());
                            }
                            _ = tokio::time::sleep(wait) => {}
                        }
                    }
                }
            }
        }
    }

    /// Write what a connection has buffered at its segment's position.
    async fn flush(&self, seg: u64, file: &Arc<File>, buf: &mut Vec<u8>, retries: &mut u32) -> Result<(), String> {
        if buf.is_empty() {
            return Ok(());
        }
        let at = {
            let st = self.lock();
            st.rec.segments.iter().find(|s| s.id == seg).map(|s| s.pos).ok_or("Segment vanished")?
        };
        let data = std::mem::take(buf);
        let n = data.len();
        let f = file.clone();
        let written = tokio::task::spawn_blocking(move || write_all_at(&f, &data, at as u64).map(|_| data))
            .await
            .map_err(|e| e.to_string())?;
        let mut st = self.lock();
        let s = st.rec.segments.iter_mut().find(|s| s.id == seg).ok_or("Segment vanished")?;
        s.inflight -= n as i64;
        match written {
            Ok(mut data) => {
                s.pos += n as i64;
                *retries = 0; // data is flowing again: occasional drops shouldn't add up to a failure
                data.clear();
                *buf = data; // keep the allocation
                account(&mut st, n);
                drop(st);
                self.changed(false);
                Ok(())
            }
            Err(e) => Err(format!("Could not write to disk: {e}")),
        }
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
        st.cancel.cancel();
        let idle = st.conns.is_empty();
        drop(st);
        if idle {
            let me = self.clone();
            self.shared.rt.spawn(async move { me.finish_stop().await });
        }
    }

    fn close_file(st: &mut State) {
        st.file = None;
        if let Some(t) = st.run_start.take() {
            st.rec.elapsed += now_ms() - t;
        }
    }

    async fn finish_stop(&self) {
        {
            let mut st = self.lock();
            Self::close_file(&mut st);
            st.speed = 0.0;
            st.samples.clear();
            if st.rec.status != "error" {
                st.rec.status = "paused".into();
            }
        }
        self.changed(true);
        self.send(DlEvent::Stopped { id: self.id.clone() });
    }

    async fn fail(&self, err: String) {
        {
            let mut st = self.lock();
            if st.rec.status == "error" || st.stopping {
                return;
            }
            st.stopping = true;
            st.cancel.cancel();
            st.conns.clear();
            Self::close_file(&mut st);
            st.speed = 0.0;
            st.rec.status = "error".into();
            st.rec.error = Some(err.clone());
        }
        self.changed(true);
        self.send(DlEvent::Failed { id: self.id.clone(), error: err });
    }

    async fn complete(&self) {
        let (part, target) = {
            let mut st = self.lock();
            if st.rec.status == "completed" {
                return;
            }
            st.rec.status = "finishing".into();
            Self::close_file(&mut st);
            (st.rec.part_path(), st.rec.final_path())
        };
        let result = tokio::task::spawn_blocking(move || -> std::io::Result<PathBuf> {
            let target = unique_path(&target);
            std::fs::rename(&part, &target)?;
            Ok(target)
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r.map_err(|e| format!("Could not finish the file: {e}")));
        match result {
            Ok(target) => {
                {
                    let mut st = self.lock();
                    if let Some(name) = target.file_name() {
                        st.rec.filename = name.to_string_lossy().into_owned();
                    }
                    if st.rec.size < 0 {
                        st.rec.size = st.rec.segments.iter().map(|s| s.pos - s.start).sum();
                    }
                    st.rec.status = "completed".into();
                    st.rec.completed_at = Some(now_ms());
                    st.rec.queued = false;
                    st.speed = 0.0;
                }
                self.changed(true);
                self.send(DlEvent::Completed { id: self.id.clone() });
            }
            Err(e) => {
                self.lock().rec.status = "downloading".into();
                self.fail(e).await;
            }
        }
    }

    /// IDM's "Refresh download address": swap an expired link for a fresh one, keep progress.
    pub async fn refresh_address(self: &Arc<Self>, url: String) -> Result<(), String> {
        let was_active = self.active();
        if was_active {
            self.pause();
            self.wait_until_stopped(Duration::from_secs(10)).await;
        }
        let (old_size, referrer, cookies, ua) = {
            let st = self.lock();
            (st.rec.size, st.rec.referrer.clone(), st.rec.cookies.clone(), st.rec.user_agent.clone())
        };
        let info = Self::probe_url(&self.shared, &url, &referrer, &cookies, &ua).await?;
        if old_size > 0 && info.size != old_size {
            return Err("The new address points to a different file (size mismatch).".into());
        }
        {
            let mut st = self.lock();
            st.rec.url = url;
            st.rec.final_url = Some(info.final_url);
            st.rec.resumable = Some(info.resumable);
            st.rec.size = info.size;
            st.rec.status = "paused".into();
            st.rec.error = None;
        }
        self.changed(true);
        if was_active {
            self.start();
        }
        Ok(())
    }

    /// Wait (up to `max`) for a pause to land.
    pub async fn wait_until_stopped(&self, max: Duration) {
        let until = Instant::now() + max;
        while Instant::now() < until {
            {
                let st = self.lock();
                if !st.rec.active() && st.conns.is_empty() && st.file.is_none() {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub async fn remove_files(&self, delete_file: bool) {
        let (part, fin, completed) = {
            let st = self.lock();
            (st.rec.part_path(), st.rec.final_path(), st.rec.status == "completed")
        };
        let _ = tokio::fs::remove_file(part).await;
        if delete_file && completed {
            let _ = tokio::fs::remove_file(fin).await;
        }
    }

    pub fn suggest_name(&self, name: &str) {
        let mut st = self.lock();
        st.rec.filename = sanitize_filename(name);
        st.rec.category = category_for(&st.rec.filename).into();
    }
}

fn request(url: &str, referrer: &str, cookies: &str, user_agent: &str) -> reqwest::RequestBuilder {
    let mut req = client().get(url).header("Accept", "*/*").header("Accept-Encoding", "identity");
    if !referrer.is_empty() {
        req = req.header("Referer", referrer);
    }
    if !cookies.is_empty() {
        req = req.header("Cookie", cookies);
    }
    if !user_agent.is_empty() {
        req = req.header("User-Agent", user_agent);
    }
    req
}

fn account(st: &mut State, n: usize) {
    let now = Instant::now();
    st.samples.push_back((now, n));
    while st.samples.front().is_some_and(|(t, _)| now.duration_since(*t) > Duration::from_secs(3)) {
        st.samples.pop_front();
    }
    let first = st.samples.front().map(|(t, _)| *t).unwrap_or(now);
    let span = now.duration_since(first).as_secs_f64().max(1.0);
    let total: usize = st.samples.iter().map(|(_, b)| b).sum();
    st.speed = total as f64 / span;
}

/// Split a fresh download into one segment per connection (one if it can't resume).
pub fn plan_segments(rec: &mut Record, limit: usize) {
    rec.segments.clear();
    if rec.resumable != Some(true) || rec.size <= 0 {
        rec.segments.push(Segment::new(0, if rec.size > 0 { rec.size - 1 } else { -1 }));
        return;
    }
    let n = (limit as i64).min((rec.size / MIN_SPLIT).max(1)).max(1);
    let chunk = rec.size / n;
    for i in 0..n {
        let start = i * chunk;
        let end = if i == n - 1 { rec.size - 1 } else { start + chunk - 1 };
        rec.segments.push(Segment::new(start, end));
    }
}

/// `name.ext`, or `name (1).ext`, `name (2).ext`… if it's taken.
pub fn unique_path(p: &Path) -> PathBuf {
    if !p.exists() {
        return p.to_path_buf();
    }
    let dir = p.parent().unwrap_or(Path::new(""));
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (1..)
        .map(|i| dir.join(format!("{stem} ({i}){ext}")))
        .find(|c| !c.exists())
        .unwrap()
}

#[cfg(windows)]
fn write_all_at(f: &File, mut data: &[u8], mut at: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !data.is_empty() {
        let n = f.seek_write(data, at)?;
        if n == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::WriteZero, "wrote nothing"));
        }
        data = &data[n..];
        at += n as u64;
    }
    Ok(())
}

#[cfg(unix)]
fn write_all_at(f: &File, data: &[u8], at: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    f.write_all_at(data, at)
}
