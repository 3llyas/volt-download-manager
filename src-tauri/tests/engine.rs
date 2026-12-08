//! The engine against a local HTTP server (port of test/engine.test.js, stage 1 part).

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use volt_lib::engine::manager::{AddOptions, InspectOptions};
use volt_lib::engine::{Emitter, Manager, RetryPolicy};

const SIZE: usize = 12 * 1024 * 1024 + 12345;

fn body() -> &'static [u8] {
    static BODY: OnceLock<Vec<u8>> = OnceLock::new();
    BODY.get_or_init(|| {
        // deterministic "random" bytes, so a failure can be reproduced
        let mut x: u64 = 0x9e3779b97f4a7c15;
        (0..SIZE)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    })
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn sha_file(p: &Path) -> String {
    sha(&std::fs::read(p).expect("downloaded file"))
}

// ---------------------------------------------------------------------- test server

#[derive(Clone, Default)]
struct ServerOpts {
    no_ranges: bool,
    flaky: bool,
    refuse_from: Option<usize>,
    refuse_count: usize,
    chunk_delay_ms: u64,
    /// Once set, the link has "expired": open transfers are cut and every request gets a 404.
    expired: Option<Arc<AtomicBool>>,
}

impl ServerOpts {
    fn is_expired(&self) -> bool {
        self.expired.as_ref().is_some_and(|e| e.load(Ordering::SeqCst))
    }
}

/// A Range-capable server that streams in 64 KB chunks and can drop or refuse connections.
fn serve(opts: ServerOpts) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let refused = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let opts = opts.clone();
            let refused = refused.clone();
            std::thread::spawn(move || {
                let _ = handle(stream, &opts, &refused);
            });
        }
    });
    base
}

fn handle(mut stream: TcpStream, o: &ServerOpts, refused: &AtomicUsize) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    let mut range: Option<(usize, Option<usize>)> = None;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 || h == "\r\n" {
            break;
        }
        let lower = h.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("range: bytes=") {
            let v = v.trim();
            let (a, b) = v.split_once('-').unwrap_or((v, ""));
            range = Some((a.parse().unwrap_or(0), b.parse().ok()));
        }
    }
    if path.starts_with("/redirect") {
        return stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /file.bin\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }
    if path.starts_with("/missing") || o.is_expired() {
        return stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }
    let (mut start, mut end, mut code) = (0, SIZE - 1, 200);
    if let (false, Some((a, b))) = (o.no_ranges, range) {
        start = a;
        end = b.map(|b| b.min(SIZE - 1)).unwrap_or(SIZE - 1);
        code = 206;
    }
    // refuse the first few requests for one part of the file (like a mirror that rejects extra connections)
    if let Some(from) = o.refuse_from {
        if start >= from && start < from + SIZE / 4 && refused.fetch_add(1, Ordering::SeqCst) < o.refuse_count {
            return Ok(()); // drop the connection without answering
        }
    }
    let mut head = format!(
        "HTTP/1.1 {code} {}\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"sample archive.zip\"\r\nConnection: close\r\n",
        if code == 206 { "Partial Content" } else { "OK" },
        end - start + 1
    );
    if code == 206 {
        head += &format!("Content-Range: bytes {start}-{end}/{SIZE}\r\n");
    }
    if !o.no_ranges {
        head += "Accept-Ranges: bytes\r\n";
    }
    head += "\r\n";
    stream.write_all(head.as_bytes())?;
    let data = body();
    let (mut pos, mut sent) = (start, 0usize);
    let mut seed = (start as u64) | 1;
    while pos <= end {
        if o.is_expired() {
            return stream.shutdown(std::net::Shutdown::Both);
        }
        let n = (64 * 1024).min(end - pos + 1);
        if o.flaky && sent > 2 * 1024 * 1024 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            if (seed >> 33) % 100 < 5 {
                return stream.shutdown(std::net::Shutdown::Both);
            }
        }
        stream.write_all(&data[pos..pos + n])?;
        pos += n;
        sent += n;
        if o.chunk_delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(o.chunk_delay_ms));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------- helpers

struct Quiet;
impl Emitter for Quiet {
    fn emit(&self, _event: &str, _payload: Value) {}
}

async fn new_manager_with(retry: RetryPolicy) -> (Arc<Manager>, PathBuf, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let m = Manager::load(dir.join("store.json"), &dir, Arc::new(Quiet), retry).await;
    m.set_settings(&json!({ "downloadRoot": dir.to_string_lossy(), "useCategoryFolders": false }));
    (m, dir, tmp)
}

async fn new_manager() -> (Arc<Manager>, PathBuf, tempfile::TempDir) {
    new_manager_with(RetryPolicy::default()).await
}

fn add(m: &Manager, url: String, filename: &str) -> String {
    let s = m.add(AddOptions { url, filename: Some(filename.into()), ..Default::default() }).unwrap();
    s["id"].as_str().unwrap().to_string()
}

async fn wait_for(m: &Manager, id: &str, status: &str, secs: u64) -> volt_lib::engine::download::Record {
    let until = Instant::now() + Duration::from_secs(secs);
    loop {
        let rec = m.get(id).expect("download").record();
        if rec.status == status {
            return rec;
        }
        if rec.status == "error" && status != "error" {
            panic!("download failed: {:?}", rec.error);
        }
        if Instant::now() > until {
            panic!("timeout waiting for {status} (now {})", rec.status);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

// ---------------------------------------------------------------------- tests

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn inspect_reads_name_size_and_resume_support_following_redirects() {
    let base = serve(ServerOpts::default());
    let (m, _, _tmp) = new_manager().await;
    let info = m.inspect(InspectOptions { url: format!("{base}/redirect"), ..Default::default() }).await.unwrap();
    assert_eq!(info["filename"], "sample archive.zip");
    assert_eq!(info["size"], SIZE as i64);
    assert_eq!(info["resumable"], true);
    assert_eq!(info["category"], "compressed");
    m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn segmented_download_produces_an_identical_file() {
    let base = serve(ServerOpts::default());
    let (m, _, _tmp) = new_manager().await;
    let id = add(&m, format!("{base}/file.bin"), "a.bin");
    let rec = wait_for(&m, &id, "completed", 30).await;
    assert!(rec.segments.len() >= 4, "used several segments: {}", rec.segments.len());
    assert_eq!(sha_file(&rec.final_path()), sha(body()));
    m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_then_resume_continues_where_it_left_off() {
    let base = serve(ServerOpts::default());
    let (m, _, _tmp) = new_manager().await;
    m.set_settings(&json!({ "speedLimitEnabled": true, "speedLimit": 4096 }));
    let id = add(&m, format!("{base}/file.bin"), "b.bin");
    wait_for(&m, &id, "downloading", 30).await;
    tokio::time::sleep(Duration::from_millis(900)).await;
    m.pause(&[id.clone()]);
    let rec = wait_for(&m, &id, "paused", 30).await;
    let got = rec.downloaded();
    assert!(got > 0 && (got as usize) < SIZE, "partial: {got}");
    m.set_settings(&json!({ "speedLimitEnabled": false }));
    m.start(&[id.clone()]).unwrap();
    let rec = wait_for(&m, &id, "completed", 30).await;
    assert_eq!(sha_file(&rec.final_path()), sha(body()));
    m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn survives_dropped_connections() {
    let base = serve(ServerOpts { flaky: true, ..Default::default() });
    let (m, _, _tmp) = new_manager().await;
    let id = add(&m, format!("{base}/file.bin"), "c.bin");
    let rec = wait_for(&m, &id, "completed", 60).await;
    assert_eq!(sha_file(&rec.final_path()), sha(body()));
    m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_connection_that_keeps_failing_drops_out_without_failing_the_download() {
    // The connections planned in this quarter are refused until they run out of retries. The rest
    // stream slowly enough that this happens first; they must carry on, then pick up the orphaned
    // range once the server accepts it again.
    let base = serve(ServerOpts { refuse_from: Some(SIZE / 2), refuse_count: 27, chunk_delay_ms: 15, ..Default::default() });
    let fast = RetryPolicy { base: Duration::from_millis(1), max: Duration::from_millis(5) };
    let (m, _, _tmp) = new_manager_with(fast).await;
    let id = add(&m, format!("{base}/file.bin"), "f.bin");
    let rec = wait_for(&m, &id, "completed", 60).await;
    assert_eq!(sha_file(&rec.final_path()), sha(body()));
    m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_without_range_support_falls_back_to_one_connection() {
    let base = serve(ServerOpts { no_ranges: true, ..Default::default() });
    let (m, _, _tmp) = new_manager().await;
    let id = add(&m, format!("{base}/file.bin"), "d.bin");
    let rec = wait_for(&m, &id, "completed", 30).await;
    assert_eq!(rec.resumable, Some(false));
    assert_eq!(rec.segments.len(), 1);
    assert_eq!(sha_file(&rec.final_path()), sha(body()));
    m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_404_surfaces_a_readable_error() {
    let base = serve(ServerOpts::default());
    let (m, _, _tmp) = new_manager().await;
    let id = add(&m, format!("{base}/missing"), "e.bin");
    let rec = wait_for(&m, &id, "error", 30).await;
    assert!(rec.error.as_deref().unwrap_or("").contains("404"), "{:?}", rec.error);
    m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_that_expires_midway_fails_at_once_and_a_new_address_finishes_it() {
    // With the default retry policy, retrying the 404 on every connection would take a minute
    // or more; the download must give up within seconds and keep what it has.
    let expired = Arc::new(AtomicBool::new(false));
    let base = serve(ServerOpts { chunk_delay_ms: 200, expired: Some(expired.clone()), ..Default::default() });
    let (m, _, _tmp) = new_manager().await;
    let id = add(&m, format!("{base}/file.bin?token=old"), "x.bin");
    wait_until(30, "some data", || m.get(&id).unwrap().record().downloaded() > 1024 * 1024).await;
    expired.store(true, Ordering::SeqCst);
    let at = Instant::now();
    let rec = wait_for(&m, &id, "error", 10).await;
    assert!(at.elapsed() < Duration::from_secs(5), "gave up after {:?}", at.elapsed());
    let err = rec.error.clone().unwrap_or_default();
    assert!(err.contains("404") && err.contains("Refresh address"), "{err}");
    let kept = rec.downloaded();
    assert!(kept > 0 && (kept as usize) < SIZE, "partial progress is kept: {kept}");

    // a fresh link to the same file carries on from there
    let fresh = serve(ServerOpts::default());
    m.refresh_address(&id, format!("{fresh}/file.bin?token=new")).await.unwrap();
    assert!(m.get(&id).unwrap().record().downloaded() >= kept);
    m.start(&[id.clone()]).unwrap();
    let rec = wait_for(&m, &id, "completed", 30).await;
    assert_eq!(sha_file(&rec.final_path()), sha(body()));
    m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_remembered_category_folder_wins_and_forgetting_it_restores_the_default() {
    let (m, dir, _tmp) = new_manager().await;
    m.set_settings(&json!({ "useCategoryFolders": true }));
    let own = dir.join("Games").to_string_lossy().into_owned();
    let def = |c: &str| dir.join(c).to_string_lossy().into_owned();
    assert_eq!(m.folder_for("compressed"), def("Compressed"));
    m.set_settings(&json!({ "categoryDirs": { "compressed": own } }));
    assert_eq!(m.folder_for("compressed"), own);
    assert_eq!(m.folder_for("video"), def("Video"), "other categories keep their default");
    m.set_settings(&json!({ "categoryDirs": { "compressed": "" } }));
    assert_eq!(m.folder_for("compressed"), def("Compressed"));
    m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_store_keeps_what_this_build_cannot_run() {
    // A store written by Volt 0.3 (Electron): its video download loads as a video and keeps its
    // fields; an entry of a kind this build doesn't know and a setting it doesn't know survive
    // a load and a save untouched.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let video = json!({
        "id": "vid1", "kind": "video", "url": "https://video.test/watch?v=1", "title": "A video",
        "filename": "A video.mp4", "dir": dir.to_string_lossy(), "status": "downloading", "format": "137+140",
        "streams": [{ "id": "137", "label": "Video", "size": 100, "done": 40 }], "size": 100, "futureVideoField": "x"
    });
    let file = json!({
        "id": "file1", "url": "https://files.test/x.zip", "filename": "x.zip", "dir": dir.to_string_lossy(),
        "status": "downloading", "size": 10, "segments": [{ "start": 0, "end": 9, "pos": 4 }], "someFutureField": 7
    });
    let other = json!({ "id": "ftp1", "kind": "ftp", "url": "ftp://files.test/x.iso", "status": "paused" });
    let store = json!({ "version": 1, "settings": { "theme": "dark", "futureSetting": { "a": 1 } }, "downloads": [video, file, other] });
    std::fs::write(dir.join("store.json"), serde_json::to_vec(&store).unwrap()).unwrap();

    let m = Manager::load(dir.join("store.json"), &dir, Arc::new(Quiet), RetryPolicy::default()).await;
    let list = m.list();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0]["downloaded"], 40, "a video shows its progress");
    assert_eq!(list[0]["status"], "paused", "a video that was running comes back paused");
    assert!(m.video("vid1").is_some());
    assert_eq!(list[1]["status"], "paused", "a download that was running comes back paused");
    assert_eq!(list[1]["downloaded"], 4);
    assert!(m.start(&["ftp1".into()]).is_err(), "an unknown kind can't run");
    m.set_settings(&json!({ "maxConnections": 4 }));
    m.shutdown().await;

    let saved: Value = serde_json::from_slice(&std::fs::read(dir.join("store.json")).unwrap()).unwrap();
    let v = &saved["downloads"][0];
    for key in ["id", "kind", "url", "title", "filename", "dir", "format", "streams", "size", "futureVideoField"] {
        assert_eq!(v[key], store["downloads"][0][key], "the video keeps {key}");
    }
    assert_eq!(v["status"], "paused");
    assert_eq!(saved["downloads"][1]["someFutureField"], 7);
    assert_eq!(saved["downloads"][1]["segments"][0]["pos"], 4);
    assert_eq!(saved["downloads"][2], store["downloads"][2], "the unknown entry is unchanged");
    assert_eq!(saved["settings"]["futureSetting"]["a"], 1);
    assert_eq!(saved["settings"]["theme"], "dark");
    assert_eq!(saved["settings"]["maxConnections"], 4);
}

// ---------------------------------------------------------------------- queue and scheduler (stage 2)

/// Keeps every event, to check what the windows would be told.
#[derive(Default)]
struct Recorder(std::sync::Mutex<Vec<(String, Value)>>);
impl Emitter for Recorder {
    fn emit(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}
impl Recorder {
    fn events(&self, name: &str) -> Vec<Value> {
        self.0.lock().unwrap().iter().filter(|(e, _)| e == name).map(|(_, p)| p.clone()).collect()
    }
}

async fn recorded_manager() -> (Arc<Manager>, Arc<Recorder>, PathBuf, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let rec = Arc::new(Recorder::default());
    let m = Manager::load(dir.join("store.json"), &dir, rec.clone(), RetryPolicy::default()).await;
    m.set_settings(&json!({ "downloadRoot": dir.to_string_lossy(), "useCategoryFolders": false }));
    (m, rec, dir, tmp)
}

fn add_queued(m: &Manager, url: String, filename: &str) -> String {
    let s = m.add(AddOptions { url, filename: Some(filename.into()), queue: true, ..Default::default() }).unwrap();
    assert_eq!(s["status"], "queued");
    s["id"].as_str().unwrap().to_string()
}

async fn wait_until(secs: u64, what: &str, mut cond: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(secs);
    while !cond() {
        if Instant::now() > until {
            panic!("timeout waiting for {what}");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn active_count(m: &Manager, ids: &[String]) -> usize {
    ids.iter().filter(|id| m.get(id).unwrap().active()).count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queue_runs_downloads_with_the_concurrency_limit_and_persists_state() {
    let base = serve(ServerOpts { chunk_delay_ms: 2, ..Default::default() });
    let (m, rec, dir, _tmp) = recorded_manager().await;
    m.set_settings(&json!({ "maxConcurrent": 2 }));
    let ids: Vec<String> = (1..=3).map(|i| add_queued(&m, format!("{base}/file.bin"), &format!("q{i}.bin"))).collect();
    assert_eq!(active_count(&m, &ids), 0, "queued downloads wait for the queue");
    m.start_queue();
    let mut max_active = 0;
    wait_until(60, "the queue to finish", || {
        max_active = max_active.max(active_count(&m, &ids));
        !m.queue_running()
    })
    .await;
    assert!(max_active <= 2, "max active {max_active}");
    assert_eq!(max_active, 2, "two ran at once");
    for id in &ids {
        let r = m.get(id).unwrap().record();
        assert_eq!(r.status, "completed");
        assert_eq!(sha_file(&r.final_path()), sha(body()));
    }
    assert_eq!(rec.events("queue-finished"), vec![json!("nothing")]);
    assert_eq!(rec.events("queue").last().unwrap()["running"], false);
    m.shutdown().await;
    let store: Value = serde_json::from_slice(&std::fs::read(dir.join("store.json")).unwrap()).unwrap();
    assert_eq!(store["downloads"].as_array().unwrap().len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pausing_a_download_in_a_running_queue_sticks_and_the_queue_still_finishes() {
    let base = serve(ServerOpts { chunk_delay_ms: 5, ..Default::default() });
    let (m, rec, _dir, _tmp) = recorded_manager().await;
    m.set_settings(&json!({ "maxConcurrent": 1, "scheduler": { "whenDone": "exit" } }));
    let a = add_queued(&m, format!("{base}/file.bin"), "a.bin");
    let b = add_queued(&m, format!("{base}/file.bin"), "b.bin");
    m.start_queue();
    wait_until(30, "a to start", || m.get(&a).unwrap().status() == "downloading").await;
    m.pause(&[a.clone()]);
    wait_until(60, "the queue to finish", || !m.queue_running()).await;
    assert_eq!(m.get(&a).unwrap().status(), "paused", "the user's pause sticks");
    assert_eq!(m.get(&b).unwrap().status(), "completed", "the next one ran instead");
    assert_eq!(rec.events("queue-finished"), vec![json!("exit")]);
    m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn taking_a_download_out_of_the_queue_and_back() {
    let base = serve(ServerOpts::default());
    let (m, _rec, _dir, _tmp) = recorded_manager().await;
    let a = add_queued(&m, format!("{base}/file.bin"), "a.bin");
    m.set_queued(&[a.clone()], false);
    let r = m.get(&a).unwrap().record();
    assert!(!r.queued);
    assert_eq!(r.status, "paused");
    assert_eq!(m.queue_state()["total"], 0);
    m.set_queued(&[a.clone()], true);
    assert_eq!(m.get(&a).unwrap().status(), "queued");
    assert_eq!(m.queue_state()["total"], 1);
    assert_eq!(m.queue_state()["remaining"], 1);
    m.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_scheduler_starts_and_stops_the_queue_on_the_chosen_days_once_a_day() {
    use chrono::NaiveDate;
    // slow enough that the queue is still busy between the ticks below
    let base = serve(ServerOpts { chunk_delay_ms: 100, ..Default::default() });
    let (m, _rec, _dir, _tmp) = recorded_manager().await;
    // 4 December 2026 is a Friday (day 5); the scheduler runs on Fridays only
    m.set_settings(&json!({ "scheduler": { "enabled": true, "start": "02:00", "stop": "07:00", "useStop": true, "days": [5] } }));
    let id = add_queued(&m, format!("{base}/file.bin"), "s.bin");
    let at = |d: u32, h: u32, min: u32| NaiveDate::from_ymd_opt(2026, 12, d).unwrap().and_hms_opt(h, min, 0).unwrap();

    m.scheduler_tick(at(4, 1, 59));
    assert!(!m.queue_running(), "not before the start time");
    m.scheduler_tick(at(4, 2, 0));
    assert!(m.queue_running(), "starts at the start time");
    assert!(m.get(&id).unwrap().active());

    m.stop_queue();
    wait_until(10, "the download to stop", || !m.get(&id).unwrap().active()).await;
    m.scheduler_tick(at(4, 2, 0));
    assert!(!m.queue_running(), "a second tick in the same minute doesn't start it again");

    m.start_queue();
    m.scheduler_tick(at(4, 7, 0));
    assert!(!m.queue_running(), "stops at the stop time");
    wait_until(10, "the download to stop", || !m.get(&id).unwrap().active()).await;

    m.scheduler_tick(at(5, 2, 0));
    assert!(!m.queue_running(), "Saturday isn't a chosen day");

    m.set_settings(&json!({ "scheduler": { "enabled": false } }));
    m.scheduler_tick(at(11, 2, 0));
    assert!(!m.queue_running(), "off when the scheduler is off");
    m.shutdown().await;
}
