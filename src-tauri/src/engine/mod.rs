//! The download engine. It has no Tauri dependency: the app hands it an `Emitter`, and the
//! tests run it against a local HTTP server.

pub mod download;
pub mod http;
pub mod limiter;
pub mod manager;
pub mod util;

use serde_json::Value;
use std::sync::RwLock;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

pub use manager::{Job, Manager};

/// Sends an event to the windows (`updates`, `added`, `removed`, `settings`, `queue`, ...).
pub trait Emitter: Send + Sync + 'static {
    fn emit(&self, event: &str, payload: Value);
}

/// Back-off between a connection's retries (the tests shorten it).
#[derive(Clone, Copy, Debug)]
pub struct RetryPolicy {
    pub base: Duration,
    pub max: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy { base: Duration::from_millis(500), max: Duration::from_secs(15) }
    }
}

impl RetryPolicy {
    pub fn backoff(&self, retries: u32) -> Duration {
        let ms = self.base.as_millis() as u64 * 2u64.saturating_pow(retries.min(20));
        Duration::from_millis(ms).min(self.max)
    }
}

/// What every download shares with the manager.
pub struct Shared {
    pub settings: RwLock<Value>,
    pub limiter: limiter::RateLimiter,
    pub tx: UnboundedSender<download::DlEvent>,
    /// The runtime downloads run on (commands may call in from outside it).
    pub rt: tokio::runtime::Handle,
    pub retry: RetryPolicy,
    /// The folder volt-store.json is in; video helpers (`tools`) and sign-in cookies
    /// (`cookies`) live beside it.
    pub data_dir: std::path::PathBuf,
}

impl Shared {
    pub fn setting_u64(&self, key: &str, default: u64) -> u64 {
        self.settings.read().unwrap().get(key).and_then(Value::as_u64).unwrap_or(default)
    }
    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.setting_u64("timeout", 30).max(1))
    }
    pub fn max_connections(&self) -> usize {
        self.setting_u64("maxConnections", 8) as usize
    }
}
