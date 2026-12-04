//! Browser cookies for videos behind a sign-in (port of src/main/video/cookies.js). The extension
//! sends the site's cookies with a video; Volt keeps them in memory, and writes them to a cookie
//! file (the Netscape format yt-dlp reads with --cookies) only when the video turns out to need
//! them. A download's file lives in Volt's own data folder and is deleted when the download
//! finishes or is removed.

use rand::RngCore;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cookie {
    pub domain: String,
    pub host_only: bool,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub expires: u64,
    pub name: String,
    pub value: String,
}

fn text(v: Option<&Value>, max: usize) -> String {
    let s = match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    };
    s.chars().take(max).collect()
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn safe(s: &str) -> bool {
    !s.contains(['\t', '\r', '\n'])
}

/// Cookies as the extension sends them (chrome.cookies objects) → a safe list: at most 300, no
/// tabs or line breaks, a plain domain and a name.
pub fn normalize(list: &Value) -> Vec<Cookie> {
    static DOMAIN: OnceLock<Regex> = OnceLock::new();
    let domain_ok = DOMAIN.get_or_init(|| Regex::new(r"^[A-Za-z0-9_.-]+$").unwrap());
    let Some(list) = list.as_array() else { return Vec::new() };
    list.iter()
        .take(300)
        .map(|c| {
            let path = text(c.get("path"), 1024);
            let expires = c.get("expires").and_then(Value::as_f64).filter(|f| f.is_finite() && *f > 0.0).map_or(0, |f| f.floor() as u64);
            Cookie {
                domain: text(c.get("domain"), 255),
                host_only: truthy(c.get("hostOnly")),
                path: if path.is_empty() { "/".into() } else { path },
                secure: truthy(c.get("secure")),
                http_only: truthy(c.get("httpOnly")),
                expires,
                name: text(c.get("name"), 4096),
                value: text(c.get("value"), 8192),
            }
        })
        .filter(|c| {
            !c.domain.is_empty()
                && !c.name.is_empty()
                && domain_ok.is_match(c.domain.trim_start_matches('.'))
                && safe(&c.name)
                && safe(&c.value)
                && safe(&c.path)
        })
        .collect()
}

/// The Netscape cookie file format (the one curl, wget and yt-dlp read).
pub fn to_netscape(list: &[Cookie]) -> String {
    let mut out = String::from("# Netscape HTTP Cookie File\n# Written by Volt for yt-dlp. Deleted when the download is done.\n\n");
    for c in list {
        let domain = if c.host_only {
            c.domain.trim_start_matches('.').to_string()
        } else if c.domain.starts_with('.') {
            c.domain.clone()
        } else {
            format!(".{}", c.domain)
        };
        let tf = |b: bool| if b { "TRUE" } else { "FALSE" };
        out += &format!(
            "{}{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            if c.http_only { "#HttpOnly_" } else { "" },
            domain,
            tf(!c.host_only),
            c.path,
            tf(c.secure),
            c.expires,
            c.name,
            c.value
        );
    }
    out
}

/// Write a cookie file that only this user can read.
pub fn write_cookie_file(file: &Path, list: &[Cookie]) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    use std::io::Write;
    opts.open(file)?.write_all(to_netscape(list).as_bytes())
}

/// Cookies handed over with a video, kept for an hour under a random token the renderer can name.
/// The renderer only ever sees the token.
#[derive(Default)]
pub struct CookieJar {
    items: Mutex<HashMap<String, Kept>>,
}

/// Cookies, the site they came from, and when they arrived.
type Kept = (Vec<Cookie>, String, Instant);

const KEEP: Duration = Duration::from_secs(3600);

impl CookieJar {
    /// Keep the cookies; returns their token ("" if none were usable).
    pub fn put(&self, list: &Value, host: &str) -> String {
        let cookies = normalize(list);
        if cookies.is_empty() {
            return String::new();
        }
        let mut bytes = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut bytes);
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let mut items = self.items.lock().unwrap();
        items.retain(|_, v| v.2.elapsed() < KEEP);
        items.insert(token.clone(), (cookies, host.to_string(), Instant::now()));
        token
    }

    /// The cookies and the site they came from, if the token is known and not too old.
    pub fn get(&self, token: &str) -> Option<(Vec<Cookie>, String)> {
        let items = self.items.lock().unwrap();
        items.get(token).filter(|v| v.2.elapsed() < KEEP).map(|v| (v.0.clone(), v.1.clone()))
    }

    /// For tests: make a token look older than it is.
    pub fn age(&self, token: &str, by: Duration) {
        if let Some(v) = self.items.lock().unwrap().get_mut(token) {
            v.2 = v.2.checked_sub(by).unwrap_or(v.2);
        }
    }
}

/// Errors that a signed-in browser could get past.
pub fn needs_sign_in(text: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)sign in|log ?in|login|logged-in|--cookies|cookies|private video|this video is private|members[- ]only|join this channel|age[- ]restricted|confirm your age|inappropriate for some users|not a bot|requires? (an? )?(account|subscription|payment|premium)|authenticat|rate-limit reached").unwrap()
    })
    .is_match(text)
}
