//! The helpers video downloads need, kept in Volt's own folder (<data>/tools) (port of
//! src/main/video/tools.js):
//!  - yt-dlp, from its official GitHub release. Its SHA2-256SUMS list must carry a valid
//!    signature from yt-dlp's release key (pinned in pgp.rs), and the program must match it.
//!  - Deno, the JavaScript runtime yt-dlp uses for YouTube's player code. 0.3 lent yt-dlp its
//!    own Electron executable as Node; Tauri has no JavaScript runtime to lend. From Deno's
//!    GitHub release, checked against the release's .sha256sum.
//!  - ffmpeg (Windows), BtbN's LGPL shared build, checked against its release's
//!    checksums.sha256. Elsewhere the system's ffmpeg is used.

use super::pgp::verify_detached;
use crate::engine::http::client;
use futures_util::StreamExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const YTDLP_BASE: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/";
const DENO_BASE: &str = "https://github.com/denoland/deno/releases/latest/download/";
const FFMPEG_BASE: &str = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/";

fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

fn ytdlp_asset() -> &'static str {
    let arm = cfg!(target_arch = "aarch64");
    if cfg!(windows) {
        if arm { "yt-dlp_arm64.exe" } else { "yt-dlp.exe" }
    } else if cfg!(target_os = "macos") {
        "yt-dlp_macos"
    } else if arm {
        "yt-dlp_linux_aarch64"
    } else {
        "yt-dlp_linux"
    }
}

/// Deno's release zip for this system (Windows on Arm runs the x64 build).
fn deno_asset() -> &'static str {
    let arm = cfg!(target_arch = "aarch64");
    if cfg!(windows) {
        "deno-x86_64-pc-windows-msvc.zip"
    } else if cfg!(target_os = "macos") {
        if arm { "deno-aarch64-apple-darwin.zip" } else { "deno-x86_64-apple-darwin.zip" }
    } else if arm {
        "deno-aarch64-unknown-linux-gnu.zip"
    } else {
        "deno-x86_64-unknown-linux-gnu.zip"
    }
}

fn ffmpeg_asset() -> String {
    format!("ffmpeg-master-latest-{}-lgpl-shared.zip", if cfg!(target_arch = "aarch64") { "winarm64" } else { "win64" })
}

/// The sha256 (lower-case hex) of `name` in a "hash  name" checksum list.
pub fn hash_from_list(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.trim_end();
        let (hash, rest) = line.split_once(char::is_whitespace)?;
        let file = rest.trim_start().trim_start_matches('*');
        (hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) && file == name).then(|| hash.to_ascii_lowercase())
    })
}

/// The one sha256 in a file that checksums a single download: either "hash  name", or
/// PowerShell's Get-FileHash listing ("Hash : HEX"), which is what Deno's Windows releases carry.
pub fn single_hash(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_hexdigit()).find(|t| t.len() == 64).map(str::to_ascii_lowercase)
}

/// Where the helpers are. Cheap to make; the download code only needs this.
#[derive(Clone, Debug)]
pub struct Tools {
    pub dir: PathBuf,
}

impl Tools {
    pub fn new(dir: PathBuf) -> Tools {
        Tools { dir }
    }
    pub fn ytdlp_path(&self) -> PathBuf {
        self.dir.join(exe("yt-dlp"))
    }
    pub fn deno_path(&self) -> PathBuf {
        self.dir.join(exe("deno"))
    }
    pub fn ffmpeg_dir(&self) -> PathBuf {
        self.dir.join("ffmpeg")
    }

    /// Deno: Volt's own, or one on the PATH.
    pub fn deno(&self) -> Option<PathBuf> {
        let own = self.deno_path();
        if own.exists() {
            return Some(own);
        }
        on_path(&exe("deno"))
    }

    /// The folder holding ffmpeg (for yt-dlp's --ffmpeg-location).
    pub fn ffmpeg_location(&self) -> Option<PathBuf> {
        if self.ffmpeg_dir().join(exe("ffmpeg")).exists() {
            return Some(self.ffmpeg_dir());
        }
        if cfg!(windows) {
            return None;
        }
        on_path("ffmpeg").and_then(|p| p.parent().map(Path::to_path_buf))
    }

    /// Options every yt-dlp run starts with.
    pub fn base_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(deno) = self.deno() {
            args.push("--js-runtimes".into());
            args.push(format!("deno:{}", deno.to_string_lossy()));
        }
        args.extend(["--no-colors", "--encoding", "utf-8"].map(String::from));
        args
    }
}

fn on_path(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if !cfg!(windows) {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    }
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

/// The tools, their versions, and installing or updating them with progress events.
pub struct VideoTools {
    pub tools: Tools,
    installing: Mutex<Option<Value>>,
    cache: Mutex<Option<Value>>,
    on_progress: Box<dyn Fn(Value) + Send + Sync>,
}

impl VideoTools {
    pub fn new(dir: PathBuf, on_progress: impl Fn(Value) + Send + Sync + 'static) -> VideoTools {
        VideoTools { tools: Tools::new(dir), installing: Mutex::new(None), cache: Mutex::new(None), on_progress: Box::new(on_progress) }
    }

    fn installing(&self) -> Value {
        self.installing.lock().unwrap().clone().unwrap_or(Value::Null)
    }

    pub async fn status(&self, fresh: bool) -> Value {
        if !fresh {
            if let Some(c) = self.cache.lock().unwrap().clone() {
                return with_installing(c, self.installing());
            }
        }
        let t = &self.tools;
        let version_of = |out: Result<super::Output, String>| -> String {
            out.ok().filter(|o| o.success).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
        };
        let yt_path = t.ytdlp_path();
        let yt_installed = yt_path.exists();
        let yt_version = if yt_installed { version_of(super::run(&yt_path, &["--version".into()], Duration::from_secs(20)).await) } else { String::new() };
        let deno = t.deno();
        let deno_version = match &deno {
            // "deno 2.5.6 (stable, release, x86_64-pc-windows-msvc)"
            Some(p) => version_of(super::run(p, &["--version".into()], Duration::from_secs(20)).await)
                .lines()
                .next()
                .and_then(|l| l.strip_prefix("deno "))
                .map(|v| v.split_whitespace().next().unwrap_or("").to_string())
                .unwrap_or_default(),
            None => String::new(),
        };
        let loc = t.ffmpeg_location();
        let mut ff = json!({ "installed": loc.is_some(), "version": null, "system": loc.as_ref().is_some_and(|l| *l != t.ffmpeg_dir()), "canInstall": cfg!(windows) });
        if let Some(l) = &loc {
            let out = version_of(super::run(&l.join(exe("ffmpeg")), &["-version".into()], Duration::from_secs(20)).await);
            if out.is_empty() {
                ff["installed"] = false.into();
            } else if let Some(v) = out.strip_prefix("ffmpeg version ").and_then(|r| r.split_whitespace().next()) {
                ff["version"] = v.into();
            }
        }
        let opt = |s: String| if s.is_empty() { Value::Null } else { Value::String(s) };
        let st = json!({
            "ytdlp": {
                "installed": yt_installed,
                "version": opt(yt_version),
                "runtime": { "name": "Deno", "installed": deno.is_some(), "version": opt(deno_version), "own": deno.as_ref().is_some_and(|d| *d == t.deno_path()) },
            },
            "ffmpeg": ff,
        });
        *self.cache.lock().unwrap() = Some(st.clone());
        with_installing(st, self.installing())
    }

    fn progress(&self, patch: Option<Value>) {
        let now = {
            let mut cur = self.installing.lock().unwrap();
            match patch {
                Some(Value::Object(p)) => {
                    let mut base = cur.take().unwrap_or_else(|| json!({}));
                    for (k, v) in p {
                        base[k] = v;
                    }
                    *cur = Some(base);
                }
                _ => *cur = None,
            }
            cur.clone().unwrap_or(Value::Null)
        };
        (self.on_progress)(now);
    }

    /// Install or update. `which` names "ytdlp", "deno" and "ffmpeg". yt-dlp brings Deno along
    /// when there is none; ffmpeg is skipped where Volt can't install it.
    pub async fn install(&self, which: &[String]) -> Result<Value, String> {
        let has = |w: &str| which.iter().any(|x| x == w);
        let mut steps: Vec<&str> = Vec::new();
        if has("ytdlp") {
            steps.push("ytdlp");
        }
        if has("deno") || (has("ytdlp") && self.tools.deno().is_none()) {
            steps.push("deno");
        }
        if has("ffmpeg") && cfg!(windows) {
            steps.push("ffmpeg");
        }
        {
            let mut cur = self.installing.lock().unwrap();
            if cur.is_some() {
                return Err("An install is already running.".into());
            }
            *cur = Some(json!({ "step": 0, "of": steps.len(), "name": "", "phase": "starting", "received": 0, "total": 0 }));
        }
        let result = async {
            tokio::fs::create_dir_all(&self.tools.dir).await.map_err(|e| e.to_string())?;
            for (i, step) in steps.iter().enumerate() {
                let name = match *step {
                    "ytdlp" => "yt-dlp",
                    "deno" => "Deno",
                    _ => "ffmpeg",
                };
                self.progress(Some(json!({ "step": i + 1, "name": name, "phase": "download", "received": 0, "total": 0 })));
                match *step {
                    "ytdlp" => self.install_ytdlp().await?,
                    "deno" => self.install_deno().await?,
                    _ => self.install_ffmpeg().await?,
                }
            }
            Ok::<(), String>(())
        }
        .await;
        *self.cache.lock().unwrap() = None;
        self.progress(None);
        result?;
        Ok(self.status(false).await)
    }

    async fn fetch_bytes(&self, url: &str) -> Result<Vec<u8>, String> {
        let name = url.rsplit('/').next().unwrap_or(url);
        let r = client().get(url).timeout(Duration::from_secs(60)).send().await.map_err(|e| format!("Couldn't download {name} ({e})"))?;
        if !r.status().is_success() {
            return Err(format!("Couldn't download {name} (HTTP {})", r.status().as_u16()));
        }
        r.bytes().await.map(|b| b.to_vec()).map_err(|e| format!("Couldn't download {name} ({e})"))
    }

    /// Stream `url` to `file`, hashing as it goes; returns the sha256 hex.
    async fn fetch_file(&self, url: &str, file: &Path) -> Result<String, String> {
        let name = url.rsplit('/').next().unwrap_or(url).to_string();
        let r = client().get(url).send().await.map_err(|e| format!("Couldn't download {name} ({e})"))?;
        if !r.status().is_success() {
            return Err(format!("Couldn't download {name} (HTTP {})", r.status().as_u16()));
        }
        let total = r.content_length().unwrap_or(0);
        let mut out = std::fs::File::create(file).map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        let mut received: u64 = 0;
        let mut last = Instant::now();
        let mut body = r.bytes_stream();
        while let Some(chunk) = tokio::time::timeout(Duration::from_secs(60), body.next()).await.map_err(|_| format!("Downloading {name} stalled."))? {
            let chunk = chunk.map_err(|e| format!("Couldn't download {name} ({e})"))?;
            hash.update(&chunk);
            out.write_all(&chunk).map_err(|e| e.to_string())?;
            received += chunk.len() as u64;
            if last.elapsed() > Duration::from_millis(150) {
                last = Instant::now();
                self.progress(Some(json!({ "received": received, "total": total })));
            }
        }
        out.flush().map_err(|e| e.to_string())?;
        self.progress(Some(json!({ "received": received, "total": if total > 0 { total } else { received } })));
        Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }

    async fn install_ytdlp(&self) -> Result<(), String> {
        let asset = ytdlp_asset();
        let (sums_url, sig_url) = (format!("{YTDLP_BASE}SHA2-256SUMS"), format!("{YTDLP_BASE}SHA2-256SUMS.sig"));
        let (sums, sig) = tokio::try_join!(self.fetch_bytes(&sums_url), self.fetch_bytes(&sig_url))?;
        if !verify_detached(&sums, &sig, None) {
            return Err("yt-dlp's checksum list isn't signed by yt-dlp's release key. Nothing was installed.".into());
        }
        let want = hash_from_list(&String::from_utf8_lossy(&sums), asset).ok_or_else(|| format!("yt-dlp's checksum list has no entry for {asset}."))?;
        let target = self.tools.ytdlp_path();
        let tmp = with_suffix(&target, ".download");
        let got = self.fetch_file(&format!("{YTDLP_BASE}{asset}"), &tmp).await;
        self.progress(Some(json!({ "phase": "verify" })));
        if got.as_deref() != Ok(want.as_str()) {
            let _ = std::fs::remove_file(&tmp);
            got?;
            return Err("The downloaded yt-dlp doesn't match its signed checksum. Nothing was installed.".into());
        }
        make_executable(&tmp);
        std::fs::rename(&tmp, &target).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            in_use(e, "yt-dlp is in use. Pause video downloads, then update again.")
        })
    }

    async fn install_deno(&self) -> Result<(), String> {
        let asset = deno_asset();
        let sums = self.fetch_bytes(&format!("{DENO_BASE}{asset}.sha256sum")).await?;
        let want = single_hash(&String::from_utf8_lossy(&sums)).ok_or_else(|| format!("Deno's checksum file for {asset} couldn't be read."))?;
        let zip = self.tools.dir.join(asset);
        let got = self.fetch_file(&format!("{DENO_BASE}{asset}"), &zip).await;
        self.progress(Some(json!({ "phase": "verify" })));
        if got.as_deref() != Ok(want.as_str()) {
            let _ = std::fs::remove_file(&zip);
            got?;
            return Err("The downloaded Deno doesn't match its release checksum. Nothing was installed.".into());
        }
        self.progress(Some(json!({ "phase": "extract" })));
        let target = self.tools.deno_path();
        let tmp = with_suffix(&target, ".download");
        let name = exe("deno");
        let (zip2, tmp2) = (zip.clone(), tmp.clone());
        let unpacked = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip2).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            let mut entry = archive.by_name(&name).map_err(|_| "The Deno download has no deno program in it.".to_string())?;
            let mut out = std::fs::File::create(&tmp2).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
        let _ = std::fs::remove_file(&zip);
        if let Err(e) = unpacked {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        make_executable(&tmp);
        std::fs::rename(&tmp, &target).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            in_use(e, "Deno is in use. Pause video downloads, then update again.")
        })
    }

    async fn install_ffmpeg(&self) -> Result<(), String> {
        let asset = ffmpeg_asset();
        let sums = self.fetch_bytes(&format!("{FFMPEG_BASE}checksums.sha256")).await?;
        let want = hash_from_list(&String::from_utf8_lossy(&sums), &asset).ok_or_else(|| format!("ffmpeg's checksum list has no entry for {asset}."))?;
        let zip = self.tools.dir.join(&asset);
        let got = self.fetch_file(&format!("{FFMPEG_BASE}{asset}"), &zip).await;
        self.progress(Some(json!({ "phase": "verify" })));
        if got.as_deref() != Ok(want.as_str()) {
            let _ = std::fs::remove_file(&zip);
            got?;
            return Err("The downloaded ffmpeg doesn't match its release checksum. Nothing was installed.".into());
        }
        self.progress(Some(json!({ "phase": "extract" })));
        let dir = self.tools.ffmpeg_dir();
        let staging = with_suffix(&dir, ".new");
        let (zip2, staging2, dir2) = (zip.clone(), staging.clone(), dir.clone());
        let result = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let _ = std::fs::remove_dir_all(&staging2);
            std::fs::create_dir_all(&staging2).map_err(|e| e.to_string())?;
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip2).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            // Only bin/: ffmpeg, ffprobe and their DLLs (not ffplay).
            let mut found = false;
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
                let path = entry.name().to_string();
                let parts: Vec<&str> = path.split('/').collect();
                let [_, "bin", file] = parts.as_slice() else { continue };
                let lower = file.to_ascii_lowercase();
                if !(lower.ends_with(".exe") || lower.ends_with(".dll")) || lower == "ffplay.exe" || file.contains(['\\', ':']) {
                    continue;
                }
                found |= lower == "ffmpeg.exe";
                let mut out = std::fs::File::create(staging2.join(file)).map_err(|e| e.to_string())?;
                std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
            }
            if !found {
                return Err("The ffmpeg download has no ffmpeg.exe in it.".into());
            }
            if dir2.exists() {
                std::fs::remove_dir_all(&dir2).map_err(|e| in_use(e, "ffmpeg is in use. Pause video downloads, then update again."))?;
            }
            std::fs::rename(&staging2, &dir2).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
        let _ = std::fs::remove_file(&zip);
        let _ = std::fs::remove_dir_all(&staging);
        result
    }
}

fn with_installing(mut st: Value, installing: Value) -> Value {
    st["installing"] = installing;
    st
}

fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn in_use(e: std::io::Error, msg: &str) -> String {
    // Windows: access denied (5) or sharing violation (32) while the program runs
    if e.kind() == std::io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(5 | 32)) {
        msg.to_string()
    } else {
        e.to_string()
    }
}

fn make_executable(_p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(_p, std::fs::Permissions::from_mode(0o755));
    }
}
