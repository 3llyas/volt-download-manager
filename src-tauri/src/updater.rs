//! Volt updating itself from its GitHub Releases (port of src/main/updater.js, on
//! tauri-plugin-updater). A new version downloads in the background; the user picks when to
//! restart, or it installs the next time Volt quits. The installer must carry a valid signature
//! from Volt's updater key (its public half is in tauri.conf.json) before it runs.
//!
//! The renderer sees the same states as 0.3: off, idle, checking, none, downloading, ready, error.
//! VOLT_UPDATE_URL points the check at another feed (a latest.json), for testing; the signature
//! check still applies.

use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::{Update, UpdaterExt};

const FIRST_CHECK: Duration = Duration::from_secs(20);
const EVERY: Duration = Duration::from_secs(6 * 3600);

pub struct Updater {
    state: Mutex<Value>,
    ready: Mutex<Option<(Update, Arc<Vec<u8>>)>>,
    timer: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    feed: Option<url::Url>,
    enabled: bool,
}

impl Updater {
    pub fn new(app: &AppHandle) -> Arc<Self> {
        let feed = std::env::var("VOLT_UPDATE_URL").ok().and_then(|u| url::Url::parse(&u).ok());
        // Debug builds only check when given a test feed.
        let enabled = feed.is_some() || !cfg!(debug_assertions);
        let current = app.package_info().version.to_string();
        let state = json!({ "state": if enabled { "idle" } else { "off" }, "current": current });
        Arc::new(Updater { state: Mutex::new(state), ready: Mutex::new(None), timer: Mutex::new(None), feed, enabled })
    }

    pub fn state(&self) -> Value {
        self.state.lock().unwrap().clone()
    }

    fn set(&self, app: &AppHandle, patch: Value) -> Value {
        let st = {
            let mut st = self.state.lock().unwrap();
            if patch["state"] == "checking" {
                st["error"] = "".into();
            }
            if let (Some(st), Some(patch)) = (st.as_object_mut(), patch.as_object()) {
                for (k, v) in patch {
                    st.insert(k.clone(), v.clone());
                }
            }
            st.clone()
        };
        let _ = app.emit("update", &st);
        st
    }

    /// Check shortly after start, then every six hours, while automatic updates are on.
    pub fn set_auto(self: &Arc<Self>, app: &AppHandle, on: bool) {
        let mut timer = self.timer.lock().unwrap();
        if let Some(t) = timer.take() {
            t.abort();
        }
        if !self.enabled || !on {
            return;
        }
        let (me, app) = (self.clone(), app.clone());
        *timer = Some(tauri::async_runtime::spawn(async move {
            tokio::time::sleep(FIRST_CHECK).await;
            loop {
                me.check(&app).await;
                tokio::time::sleep(EVERY).await;
            }
        }));
    }

    pub async fn check(self: &Arc<Self>, app: &AppHandle) -> Value {
        if !self.enabled {
            return self.state();
        }
        if matches!(self.state()["state"].as_str(), Some("checking" | "downloading" | "ready")) {
            return self.state();
        }
        self.set(app, json!({ "state": "checking" }));
        let found = match self.updater(app) {
            Ok(u) => u.check().await.map_err(|e| e.to_string()),
            Err(e) => Err(e),
        };
        let update = match found {
            Ok(Some(u)) => u,
            Ok(None) => return self.set(app, json!({ "state": "none", "checkedAt": now_ms() })),
            Err(e) => return self.set(app, json!({ "state": "error", "error": friendly(&e) })),
        };
        let notes = notes_of(update.body.as_deref());
        self.set(app, json!({ "state": "downloading", "version": update.version, "notes": notes, "percent": 0, "bytesPerSecond": 0, "checkedAt": now_ms() }));

        let started = Instant::now();
        let mut received: u64 = 0;
        let mut shown: i64 = -1;
        let (me, progress_app) = (self.clone(), app.clone());
        let got = update
            .download(
                move |chunk, total| {
                    received += chunk as u64;
                    let percent = total.filter(|t| *t > 0).map_or(0, |t| (received * 100 / t).min(99) as i64);
                    if percent != shown {
                        shown = percent;
                        let secs = started.elapsed().as_secs_f64().max(0.001);
                        me.set(&progress_app, json!({ "state": "downloading", "percent": percent, "bytesPerSecond": (received as f64 / secs).round() }));
                    }
                },
                || {},
            )
            .await;
        match got {
            Ok(bytes) => {
                let version = update.version.clone();
                *self.ready.lock().unwrap() = Some((update, Arc::new(bytes)));
                self.set(app, json!({ "state": "ready", "version": version, "notes": notes, "percent": 100 }))
            }
            Err(e) => self.set(app, json!({ "state": "error", "error": friendly(&e.to_string()) })),
        }
    }

    fn updater(&self, app: &AppHandle) -> Result<tauri_plugin_updater::Updater, String> {
        let mut b = app.updater_builder().timeout(Duration::from_secs(60));
        if let Some(feed) = &self.feed {
            b = b.endpoints(vec![feed.clone()]).map_err(|e| e.to_string())?;
        }
        b.build().map_err(|e| e.to_string())
    }

    /// Whether a downloaded update is waiting.
    pub fn is_ready(&self) -> bool {
        self.ready.lock().unwrap().is_some()
    }

    /// Run the downloaded installer (quietly) and exit; with `restart`, the installer starts Volt
    /// again. Returns only if the installer could not be started.
    pub fn install(&self, app: &AppHandle, restart: bool) -> Result<(), String> {
        let Some((update, bytes)) = self.ready.lock().unwrap().clone() else {
            return Err("No update is ready to install yet.".into());
        };
        let res = update.restart_after_install(restart).install(&bytes[..]).map_err(|e| e.to_string());
        if let Err(e) = &res {
            self.set(app, json!({ "state": "error", "error": format!("Couldn't start the installer: {e}") }));
            *self.ready.lock().unwrap() = None;
        }
        res
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Release notes as plain text, at most 2,000 characters.
fn notes_of(body: Option<&str>) -> String {
    let text = body.unwrap_or_default().replace("\r\n", "\n");
    let text = text.trim();
    text.chars().take(2000).collect()
}

/// The updater's errors in words a person can act on.
pub fn friendly(err: &str) -> String {
    let lower = err.to_lowercase();
    if ["error sending request", "dns", "connect", "timed out", "timeout", "network"].iter().any(|s| lower.contains(s)) {
        return "Couldn't reach the update server. Check the connection and try again.".into();
    }
    if lower.contains("404") || lower.contains("could not fetch a valid release json") {
        return "No release has been published yet.".into();
    }
    if lower.contains("signature") || lower.contains("minisign") {
        return "The downloaded update failed its signature check. Volt will try again later.".into();
    }
    let first = err.lines().next().unwrap_or("").trim();
    if first.is_empty() {
        "The update check failed.".into()
    } else {
        first.chars().take(300).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_read_plainly() {
        assert!(friendly("error sending request for url (https://github.com/...)").starts_with("Couldn't reach"));
        assert_eq!(friendly("Could not fetch a valid release JSON from the remote"), "No release has been published yet.");
        assert!(friendly("The signature ... could not be decoded").contains("signature check"));
        assert_eq!(friendly(""), "The update check failed.");
        assert_eq!(friendly("Something odd\nmore"), "Something odd");
        assert_eq!(notes_of(Some("  a\r\nb  ")), "a\nb");
    }
}
