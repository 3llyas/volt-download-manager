//! Torrent downloads through the manager.
//!
//! The first tests run offline. The last downloads Debian's installer over BitTorrent and resolves
//! its magnet link, so it needs the internet and is ignored by default:
//!
//!     cargo test --test torrent -- --ignored --nocapture
//!
//! (Torrents that lean on HTTP web seeds, like the Internet Archive's, are slow: librqbit fetches
//! from peers only.)

use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use volt_lib::engine::manager::TorrentAddOptions;
use volt_lib::engine::{Emitter, Manager, RetryPolicy};
use volt_lib::torrent::download::TorrentDownload;
use volt_lib::torrent::{self, InfoOptions};

struct Quiet;
impl Emitter for Quiet {
    fn emit(&self, _event: &str, _payload: Value) {}
}

async fn new_manager() -> (Arc<Manager>, PathBuf, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let m = Manager::load(dir.join("store.json"), &dir, Arc::new(Quiet), RetryPolicy::default()).await;
    m.set_settings(&json!({ "downloadRoot": dir.join("dl").to_string_lossy(), "useCategoryFolders": false }));
    (m, dir, tmp)
}

async fn wait_until(secs: u64, what: &str, mut cond: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(secs);
    while !cond() {
        assert!(Instant::now() < until, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Prints how a torrent is doing every 10 s while a test waits on it.
fn reporter(t: Arc<TorrentDownload>) -> impl FnMut() {
    let mut last = Instant::now();
    move || {
        if last.elapsed() >= Duration::from_secs(10) {
            last = Instant::now();
            let s = t.snapshot();
            println!("  {} {}/{} bytes, {:.0} KB/s, {} peers ({} seeds) - {}", s["status"], s["downloaded"], s["size"], s["speed"].as_f64().unwrap_or(0.0) / 1024.0, s["peers"], s["seeds"], s["note"]);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_saved_torrent_loads_paused_and_says_when_its_torrent_file_is_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let t = json!({
        "id": "t1", "kind": "torrent", "url": "magnet:?xt=urn:btih:abc", "infoHash": "abc", "title": "Show",
        "filename": "Show", "dir": dir.to_string_lossy(), "status": "downloading", "size": 30, "multi": true,
        "files": [{ "index": 0, "name": "a.mkv", "size": 20, "done": 5 }, { "index": 1, "name": "b.nfo", "size": 10, "done": 0, "selected": false }],
        "laterField": [1, 2],
    });
    let store = json!({ "version": 1, "settings": {}, "downloads": [t] });
    std::fs::write(dir.join("store.json"), serde_json::to_vec(&store).unwrap()).unwrap();

    let m = Manager::load(dir.join("store.json"), &dir, Arc::new(Quiet), RetryPolicy::default()).await;
    let list = m.list();
    assert_eq!(list[0]["kind"], "torrent");
    assert_eq!(list[0]["status"], "paused", "a torrent that was running comes back paused");
    assert_eq!(list[0]["downloaded"], 5);
    assert_eq!(list[0]["category"], "video", "named after its biggest file");
    assert_eq!(list[0]["segments"].as_array().unwrap().len(), 1, "one band per chosen file");
    assert!(m.torrent("t1").is_some());
    assert!(m.refresh_address("t1", "https://x".into()).await.is_err());
    assert!(m.rename("t1", "Other").await.is_err(), "an unfinished torrent keeps its names");

    // no copy of the .torrent: the download says so instead of starting
    m.start(&["t1".into()]).unwrap();
    wait_until(10, "the missing .torrent error", || m.torrent("t1").unwrap().status() == "error").await;
    let rec = m.torrent("t1").unwrap().record();
    assert!(rec.error.unwrap().contains(".torrent"));
    assert!(torrent::running_session().is_none(), "the torrent engine isn't started for nothing");

    m.shutdown().await;
    let saved: Value = serde_json::from_slice(&std::fs::read(dir.join("store.json")).unwrap()).unwrap();
    assert_eq!(saved["downloads"][0]["laterField"], json!([1, 2]), "unknown fields are kept");
    assert_eq!(saved["downloads"][0]["files"][1]["selected"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_an_unfinished_torrent_removes_only_its_own_files_and_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let show = dir.join("Show");
    std::fs::create_dir_all(show.join("Extras")).unwrap();
    for f in ["a.mkv", "Extras/c.txt"] {
        std::fs::write(show.join(f), b"data").unwrap();
    }
    std::fs::write(dir.join("unrelated.zip"), b"keep").unwrap();
    let t = json!({
        "id": "t1", "kind": "torrent", "url": "magnet:?xt=urn:btih:abc", "infoHash": "abc", "title": "Show",
        "filename": "Show", "dir": dir.to_string_lossy(), "status": "paused", "size": 30, "multi": true,
        "files": [{ "index": 0, "name": "a.mkv", "size": 20, "done": 4 }, { "index": 1, "name": "Extras\\c.txt", "size": 10, "done": 4 }],
    });
    let store = json!({ "version": 1, "settings": {}, "downloads": [t] });
    std::fs::write(dir.join("store.json"), serde_json::to_vec(&store).unwrap()).unwrap();
    let m = Manager::load(dir.join("store.json"), &dir, Arc::new(Quiet), RetryPolicy::default()).await;
    let kept = m.torrent("t1").unwrap().torrent_file();
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    std::fs::write(&kept, b"d").unwrap();

    m.remove(&["t1".into()], true).await;
    assert!(!show.exists(), "the torrent's files and the folders they leave empty are gone");
    assert!(!kept.exists(), "the kept .torrent goes too");
    assert!(dir.join("unrelated.zip").exists(), "nothing else is touched");
    m.shutdown().await;
}

/// Debian's installer, shared over BitTorrent by Debian (well seeded, about 700 MB).
const DEBIAN_DIR: &str = "https://cdimage.debian.org/debian-cd/current/amd64/bt-cd/";

/// The download is paused and resumed partway, then deleted. Set VOLT_TORRENT_FULL=1 to download
/// the whole image instead and check the finished file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "downloads real torrents from the internet"]
async fn real_torrents_download_pause_resume_and_magnets_resolve() {
    let (m, _dir, _tmp) = new_manager().await;
    let full = std::env::var_os("VOLT_TORRENT_FULL").is_some();

    // ---- a .torrent from the web
    let html = volt_lib::engine::http::client().get(DEBIAN_DIR).send().await.unwrap().text().await.unwrap();
    let name = regex::Regex::new(r#"href="(debian-[\d.]+-amd64-netinst\.iso\.torrent)""#).unwrap().captures(&html).expect("Debian's torrent")[1].to_string();
    let url = format!("{DEBIAN_DIR}{name}");
    let info = torrent::info(m.data_dir(), &m.settings(), InfoOptions { url: Some(url), ..Default::default() }).await.expect("torrent info");
    let size = info["size"].as_i64().unwrap();
    println!("{}: {} bytes", info["name"], size);
    assert_eq!(info["multi"], false);
    assert_eq!(info["files"].as_array().unwrap().len(), 1);

    // ---- the same torrent from its magnet link: Volt finds peers and reads its details from them
    let magnet = format!("magnet:?xt=urn:btih:{}", info["infoHash"].as_str().unwrap());
    let started = Instant::now();
    let from_magnet = torrent::info(m.data_dir(), &m.settings(), InfoOptions { magnet: Some(magnet), ..Default::default() }).await.expect("magnet info");
    println!("magnet resolved in {:.1}s: {}", started.elapsed().as_secs_f64(), from_magnet["name"]);
    assert_eq!(from_magnet["name"], info["name"]);
    assert_eq!(from_magnet["size"], info["size"]);

    let s = m.add_torrent(TorrentAddOptions { token: info["token"].as_str().unwrap().into(), ..Default::default() }).await.expect("add");
    let id = s["id"].as_str().unwrap().to_string();
    assert_eq!(s["size"], size);
    let t = m.torrent(&id).unwrap();
    assert!(t.torrent_file().exists(), "Volt keeps a copy of the .torrent");
    let file = t.record().final_path();
    // adding it again, here from the magnet link, is refused
    let dup = m.add_torrent(TorrentAddOptions { token: from_magnet["token"].as_str().unwrap().into(), ..Default::default() }).await;
    assert!(dup.unwrap_err().contains("already"));

    // pause once some data has arrived
    let mut report = reporter(t.clone());
    let failed = |t: &Arc<TorrentDownload>| {
        if t.status() == "error" {
            panic!("torrent failed: {:?}", t.record().error);
        }
    };
    // (only checked pieces count, so this is the first whole piece; a slow network is fine)
    wait_until(600, "the first piece", || {
        report();
        failed(&t);
        t.record().downloaded() > 0
    })
    .await;
    m.pause(&[id.clone()]);
    wait_until(20, "the pause", || t.status() == "paused").await;
    let got = t.record().downloaded();
    println!("paused at {got} of {size} bytes");
    assert!(!t.active());
    assert!(file.exists(), "the data is on disk");

    // resuming checks what is on disk, keeps it and carries on
    m.start(&[id.clone()]).unwrap();
    wait_until(120, "the resumed download", || {
        report();
        failed(&t);
        t.status() == "downloading"
    })
    .await;
    let resumed = t.record().downloaded();
    println!("resumed at {resumed} bytes");
    assert!(resumed >= got, "the pieces downloaded before the pause are kept");
    if full {
        wait_until(3600, "the download to finish", || {
            report();
            failed(&t);
            t.status() == "completed"
        })
        .await;
        assert_eq!(t.record().downloaded(), size);
        assert_eq!(std::fs::metadata(&file).unwrap().len() as i64, size, "the finished file is whole");
    } else {
        wait_until(600, "another piece after the resume", || {
            report();
            failed(&t);
            t.record().downloaded() > resumed
        })
        .await;
    }

    // deleting a running torrent stops it and removes its file and the kept .torrent
    m.remove(&[id.clone()], true).await;
    assert!(!file.exists(), "the file is deleted");
    assert!(!t.torrent_file().exists(), "the kept .torrent goes too");

    m.shutdown().await;
}
