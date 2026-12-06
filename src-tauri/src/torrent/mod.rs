//! BitTorrent downloads (magnet links and .torrent files), on librqbit.
//!
//! One librqbit session serves every torrent; it starts the first time a torrent is looked at
//! or started. Volt keeps its own list: each torrent download keeps a copy of its .torrent in
//! `<data>/torrents/<id>.torrent`, is added to the session when it starts and taken out again
//! when it pauses or finishes, so librqbit itself remembers nothing between runs.

pub mod download;

use crate::engine::util::{category_for, now_ms, uid};
use bytes::Bytes;
use librqbit::dht::DhtPersistenceConfig;
use librqbit::limits::LimitsConfig;
use librqbit::{AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ListenerOptions, Session, SessionOptions};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long Volt looks for a magnet link's details before giving up.
const MAGNET_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a torrent looked at in the dialog is kept for the Add that follows.
const PENDING_TTL: Duration = Duration::from_secs(3600);

static SESSION: tokio::sync::OnceCell<Arc<Session>> = tokio::sync::OnceCell::const_new();
static PENDING: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();

/// One file of a torrent, as the dialog lists it and a download keeps it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TorrentFile {
    /// Its place in the torrent (librqbit's file index).
    pub index: usize,
    /// Its path inside the torrent, with the system's separators.
    pub name: String,
    pub size: i64,
    #[serde(default)]
    pub done: i64,
    #[serde(default = "yes")]
    pub selected: bool,
}

fn yes() -> bool {
    true
}

/// A torrent read in the dialog, waiting to be added.
#[derive(Clone)]
pub struct Pending {
    pub bytes: Bytes,
    pub name: String,
    pub info_hash: String,
    pub files: Vec<TorrentFile>,
    pub source: String,
    at: Instant,
}

fn pending() -> &'static Mutex<HashMap<String, Pending>> {
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The torrent the dialog read under `token` (it stays until it expires, so Start can be retried).
pub fn take_pending(token: &str) -> Option<Pending> {
    let mut p = pending().lock().unwrap();
    p.retain(|_, v| v.at.elapsed() < PENDING_TTL);
    p.get(token).cloned()
}

pub fn forget_pending(token: &str) {
    pending().lock().unwrap().remove(token);
}

/// librqbit's limit for a speed in KB/s (0: none).
pub fn limit_bps(kbps: u64) -> Option<NonZeroU32> {
    NonZeroU32::new(kbps.saturating_mul(1024).min(u32::MAX as u64) as u32)
}

/// The global speed limit from Volt's settings, in KB/s (0: none).
pub fn global_kbps(settings: &Value) -> u64 {
    let on = settings.get("speedLimitEnabled").and_then(Value::as_bool).unwrap_or(false);
    if on { settings.get("speedLimit").and_then(Value::as_u64).unwrap_or(0) } else { 0 }
}

/// The session, started on first use. `data_dir` is the folder volt-store.json is in.
pub async fn session(data_dir: &Path, settings: &Value) -> Result<Arc<Session>, String> {
    let dir = data_dir.join("torrents");
    let kbps = global_kbps(settings);
    SESSION
        .get_or_try_init(|| async move {
            tokio::fs::create_dir_all(&dir).await.map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
            let opts = SessionOptions {
                dht: Some(DhtSessionConfig {
                    persistence: Some(DhtPersistenceConfig { config_filename: Some(dir.join("dht.json")), ..Default::default() }),
                    ..Default::default()
                }),
                listen: Some(ListenerOptions { enable_upnp_port_forwarding: true, ..Default::default() }),
                ratelimits: LimitsConfig { download_bps: limit_bps(kbps), upload_bps: None },
                fastresume: false,
                persistence: None,
                client_name_and_version: Some(format!("Volt {}", env!("CARGO_PKG_VERSION"))),
                ..Default::default()
            };
            Session::new_with_opts(dir.clone(), opts).await.map_err(|e| format!("Couldn't start the torrent engine: {e:#}"))
        })
        .await
        .cloned()
}

/// The running session, if a torrent has started it.
pub fn running_session() -> Option<Arc<Session>> {
    SESSION.get().cloned()
}

/// Apply Volt's global speed limit to torrents (when the settings change).
pub fn apply_limits(settings: &Value) {
    if let Some(s) = running_session() {
        s.ratelimits.set_download_bps(limit_bps(global_kbps(settings)));
    }
}

/// What the user gave: a magnet link, a web address of a .torrent, or a .torrent file on disk.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct InfoOptions {
    pub magnet: Option<String>,
    pub url: Option<String>,
    pub path: Option<String>,
}

pub fn is_magnet(s: &str) -> bool {
    s.trim().get(..8).is_some_and(|p| p.eq_ignore_ascii_case("magnet:?"))
}

/// Read a torrent's name and files for the dialog. A magnet link has to find peers first, which
/// can take a while. Returns a token for `Manager::add_torrent`.
pub async fn info(data_dir: &Path, settings: &Value, o: InfoOptions) -> Result<Value, String> {
    let (add, source) = if let Some(m) = o.magnet.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        if !is_magnet(m) {
            return Err("That isn't a magnet link.".into());
        }
        (AddTorrent::from_url(m.to_string()), m.to_string())
    } else if let Some(u) = o.url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
        if !(u.starts_with("http://") || u.starts_with("https://")) {
            return Err("Enter a magnet link or the address of a .torrent file.".into());
        }
        (AddTorrent::from_url(u.to_string()), u.to_string())
    } else if let Some(p) = o.path.as_deref().filter(|p| !p.is_empty()) {
        let bytes = tokio::fs::read(p).await.map_err(|e| format!("Couldn't open {p}: {e}"))?;
        (AddTorrent::from_bytes(bytes), p.to_string())
    } else {
        return Err("Enter a magnet link or pick a .torrent file.".into());
    };
    let session = session(data_dir, settings).await?;
    let magnet = is_magnet(&source);
    let opts = AddTorrentOptions { list_only: true, ..Default::default() };
    let res = tokio::time::timeout(MAGNET_TIMEOUT, session.add_torrent(add, Some(opts)))
        .await
        .map_err(|_| "No one sharing this torrent could be found. Check the link, or try again later.".to_string())?
        .map_err(|e| {
            if magnet {
                format!("Couldn't read the magnet link: {e:#}")
            } else {
                format!("Couldn't read the torrent: {e:#}")
            }
        })?;
    let AddTorrentResponse::ListOnly(r) = res else {
        return Err("Couldn't read the torrent's details.".into());
    };
    let mut files = Vec::new();
    for (index, fd) in r.info.iter_file_details().enumerate() {
        if fd.attrs().padding {
            continue; // BEP 47 padding: not a real file
        }
        files.push(TorrentFile { index, name: fd.filename.to_pathbuf().to_string_lossy().into_owned(), size: fd.len as i64, done: 0, selected: true });
    }
    let name = r
        .info
        .name()
        .map(|n| n.into_owned())
        .filter(|n| !n.trim().is_empty())
        .or_else(|| files.first().map(|f| f.name.clone()))
        .unwrap_or_else(|| "torrent".into());
    let info_hash = r.info_hash.as_string();
    let size: i64 = files.iter().map(|f| f.size).sum();
    let token = uid();
    let multi = files.len() > 1;
    let category = largest_category(&files);
    let out = json!({
        "token": token, "name": name, "infoHash": info_hash, "size": size, "multi": multi,
        "files": files, "category": category, "source": source, "private": r.info.info().private,
    });
    pending().lock().unwrap().insert(token, Pending { bytes: r.torrent_bytes, name, info_hash, files, source, at: Instant::now() });
    Ok(out)
}

/// The category of the biggest file (a film torrent with a sample and a .nfo is "video").
pub fn largest_category(files: &[TorrentFile]) -> &'static str {
    files.iter().max_by_key(|f| f.size).map(|f| category_for(&f.name)).unwrap_or("general")
}

/// Where a download's .torrent copy is kept.
pub fn torrent_file_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("torrents").join(format!("{id}.torrent"))
}

pub fn stamp() -> i64 {
    now_ms()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magnets() {
        assert!(is_magnet("magnet:?xt=urn:btih:abc"));
        assert!(is_magnet("  MAGNET:?xt=urn:btih:abc"));
        assert!(!is_magnet("https://x.y/a.torrent"));
        assert!(!is_magnet("magnet"));
    }

    #[test]
    fn speed_limits() {
        assert_eq!(limit_bps(0), None);
        assert_eq!(limit_bps(2).map(|n| n.get()), Some(2048));
        assert_eq!(global_kbps(&json!({ "speedLimitEnabled": false, "speedLimit": 500 })), 0);
        assert_eq!(global_kbps(&json!({ "speedLimitEnabled": true, "speedLimit": 500 })), 500);
    }

    #[test]
    fn category_of_the_biggest_file() {
        let f = |name: &str, size| TorrentFile { index: 0, name: name.into(), size, done: 0, selected: true };
        assert_eq!(largest_category(&[f("film.mkv", 900), f("sample.mkv", 10), f("info.nfo", 1)]), "video");
        assert_eq!(largest_category(&[f("album/01.flac", 30), f("album/cover.jpg", 2)]), "music");
        assert_eq!(largest_category(&[]), "general");
    }
}
