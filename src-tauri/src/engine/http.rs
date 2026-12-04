//! HTTP client and error text (port of src/main/engine/http.js).
//!
//! reqwest follows redirects itself and drops Cookie/Authorization when a redirect goes to
//! another host, which is what the Node version did by hand.

use std::sync::OnceLock;
use std::time::Duration;

pub const DEFAULT_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36 Volt/0.4";

/// One shared client: keeps connections alive and pools them per host, like the Node agents.
pub fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(DEFAULT_UA)
            .redirect(reqwest::redirect::Policy::limited(10))
            .pool_max_idle_per_host(64)
            .connect_timeout(Duration::from_secs(30))
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .build()
            .expect("HTTP client")
    })
}

pub fn describe_http_error(code: u16) -> String {
    match code {
        401 => "Server requires a login (401)".into(),
        403 => "Access denied (403) — the link may have expired".into(),
        404 => "File not found on server (404)".into(),
        410 => "File is gone from the server (410)".into(),
        416 => "Server rejected the requested range (416)".into(),
        429 => "Server is rate-limiting requests (429)".into(),
        500 => "Server error (500)".into(),
        502 => "Bad gateway (502)".into(),
        503 => "Server unavailable (503)".into(),
        _ => format!("Server responded with HTTP {code}"),
    }
}

/// A transport error in plain words.
pub fn describe_error(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "Connection timed out".into()
    } else if err.is_redirect() {
        "Too many redirects".into()
    } else if err.is_connect() {
        "Could not connect to the server".into()
    } else if err.is_body() || err.is_decode() {
        "Connection closed".into()
    } else {
        let s = err.to_string();
        if s.is_empty() { "Network error".into() } else { s }
    }
}
