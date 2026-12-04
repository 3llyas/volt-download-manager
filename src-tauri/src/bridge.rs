//! The local HTTP endpoint the browser extension talks to (127.0.0.1 only), as in 0.3's
//! `src/main/bridge.js`.
//!
//! Web pages must not be able to push downloads into Volt, so a request is accepted only if
//!  - it carries an Origin of chrome-extension://, moz-extension:// or safari-web-extension://
//!    (browsers set Origin themselves; pages cannot forge it), or
//!  - it has no Origin at all but carries the X-Volt-Extension header. An extension with host
//!    permissions fetches as a privileged client, so Chrome/Edge send no Origin on its GETs. A
//!    web page can't add that header without a CORS preflight, and preflights from web origins
//!    are refused here.
//!
//! POST bodies must also be application/json, which likewise forces a preflight from web pages.

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{HeaderValue, ACCESS_CONTROL_REQUEST_HEADERS, CONTENT_TYPE, ORIGIN};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde_json::Value;
use std::convert::Infallible;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const ADD_LIMIT: usize = 256 * 1024;
const VIDEO_LIMIT: usize = 1024 * 1024;
const MAX_ITEMS: usize = 500;

/// A link the extension sends to download.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeAdd {
    pub url: String,
    pub referrer: String,
    pub cookies: String,
    pub user_agent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
}

/// A video page the extension sends.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct BridgeVideo {
    pub url: String,
    pub title: String,
    pub media: String,
    /// The site's cookies, for videos behind a sign-in.
    pub cookies: Vec<Value>,
}

/// What the app does with what the extension sends.
pub trait BridgeHandler: Send + Sync + 'static {
    fn ping(&self) -> Value;
    fn add(&self, item: BridgeAdd);
    /// Several links at once: the app shows the batch dialog.
    fn batch(&self, urls: Vec<String>);
    fn video(&self, video: BridgeVideo);
}

pub struct Bridge {
    pub port: u16,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

impl Bridge {
    /// Listens on 127.0.0.1:`port` (0 picks a free port; `port` then says which).
    pub async fn start(port: u16, handler: Arc<dyn BridgeHandler>) -> std::io::Result<Bridge> {
        let listener = TcpListener::bind(("127.0.0.1", port)).await?;
        let port = listener.local_addr()?.port();
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        let task = tokio::spawn(async move {
            loop {
                let stream = tokio::select! {
                    _ = stopped.cancelled() => break,
                    accepted = listener.accept() => match accepted {
                        Ok((stream, _)) => stream,
                        Err(_) => continue,
                    },
                };
                let handler = handler.clone();
                let stopped = stopped.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |req| {
                        let handler = handler.clone();
                        async move { Ok::<_, Infallible>(respond(req, &*handler).await) }
                    });
                    let conn = http1::Builder::new().serve_connection(TokioIo::new(stream), service);
                    tokio::pin!(conn);
                    tokio::select! {
                        _ = conn.as_mut() => {}
                        _ = stopped.cancelled() => {
                            conn.as_mut().graceful_shutdown();
                            let _ = conn.await;
                        }
                    }
                });
            }
        });
        Ok(Bridge { port, stop, task })
    }

    /// Stops listening and closes idle connections; the port is free once this returns.
    pub async fn close(self) {
        self.stop.cancel();
        let _ = self.task.await;
    }
}

fn is_extension_origin(origin: &str) -> bool {
    ["chrome-extension://", "moz-extension://", "safari-web-extension://"].iter().any(|p| origin.starts_with(p))
}

fn header<'a>(req: &'a Request<Incoming>, name: impl hyper::header::AsHeaderName) -> Option<&'a str> {
    req.headers().get(name).and_then(|v| v.to_str().ok())
}

fn allowed(req: &Request<Incoming>, origin: Option<&str>) -> bool {
    if let Some(o) = origin {
        return is_extension_origin(o);
    }
    // No Origin: only a privileged client (the extension, or a local program) sends that.
    // A preflight lists the header's name instead of sending it.
    if req.method() == Method::OPTIONS {
        return header(req, ACCESS_CONTROL_REQUEST_HEADERS)
            .unwrap_or("")
            .split(',')
            .any(|h| h.trim().eq_ignore_ascii_case("x-volt-extension"));
    }
    header(req, "x-volt-extension") == Some("1")
}

fn reply(status: StatusCode, origin: Option<&str>, json: Option<String>) -> Response<Full<Bytes>> {
    let mut b = Response::builder().status(status);
    if status != StatusCode::FORBIDDEN {
        if let Some(o) = origin.and_then(|o| HeaderValue::from_str(o).ok()) {
            b = b.header("Access-Control-Allow-Origin", o);
        }
        b = b
            .header("Access-Control-Allow-Methods", "GET, POST")
            .header("Access-Control-Allow-Headers", "Content-Type, X-Volt-Extension");
    }
    if json.is_some() {
        b = b.header(CONTENT_TYPE, "application/json");
    }
    b.body(Full::new(Bytes::from(json.unwrap_or_default()))).unwrap()
}

fn web_url(v: &Value) -> Option<&str> {
    let s = v.as_str()?;
    let lower = s.get(..8).unwrap_or(s).to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://")).then_some(s)
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null | Value::Bool(false) => String::new(),
        other => other.to_string(),
    }
}

async fn respond(req: Request<Incoming>, handler: &dyn BridgeHandler) -> Response<Full<Bytes>> {
    // An empty Origin counts as none, as in 0.3.
    let origin = header(&req, ORIGIN).filter(|o| !o.is_empty()).map(str::to_owned);
    let origin = origin.as_deref();
    if !allowed(&req, origin) {
        return reply(StatusCode::FORBIDDEN, None, None);
    }
    if req.method() == Method::OPTIONS {
        return reply(StatusCode::NO_CONTENT, origin, None);
    }
    let path = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("");
    let post = req.method() == Method::POST;
    let limit = match (req.method(), path) {
        (&Method::GET, "/ping") => return reply(StatusCode::OK, origin, Some(handler.ping().to_string())),
        (_, "/add") if post => ADD_LIMIT,
        (_, "/video") if post => VIDEO_LIMIT,
        _ => return reply(StatusCode::NOT_FOUND, origin, None),
    };
    let is_add = path == "/add";
    if !header(&req, CONTENT_TYPE).unwrap_or("").starts_with("application/json") {
        return reply(StatusCode::UNSUPPORTED_MEDIA_TYPE, origin, None);
    }
    let body = match Limited::new(req.into_body(), limit).collect().await {
        Ok(b) => b.to_bytes(),
        Err(_) => return reply(StatusCode::PAYLOAD_TOO_LARGE, origin, None),
    };
    let Ok(j) = serde_json::from_slice::<Value>(&body) else {
        return reply(StatusCode::BAD_REQUEST, origin, None);
    };
    let ok = || reply(StatusCode::OK, origin, Some(r#"{"ok":true}"#.into()));

    if !is_add {
        let Some(url) = web_url(&j["url"]) else { return reply(StatusCode::BAD_REQUEST, origin, None) };
        handler.video(BridgeVideo {
            url: url.to_string(),
            title: text(&j["title"]).chars().take(300).collect(),
            media: web_url(&j["media"]).unwrap_or_default().to_string(),
            cookies: j["cookies"].as_array().cloned().unwrap_or_default(),
        });
        return ok();
    }

    let list = match j.get("items").and_then(Value::as_array) {
        Some(items) => items.clone(),
        None => vec![j],
    };
    let items: Vec<Value> = list.into_iter().filter(|it| web_url(&it["url"]).is_some()).take(MAX_ITEMS).collect();
    if items.len() > 1 {
        handler.batch(items.iter().map(|it| text(&it["url"])).collect());
    } else {
        for it in &items {
            let filename = text(&it["filename"]);
            handler.add(BridgeAdd {
                url: text(&it["url"]),
                referrer: text(&it["referrer"]),
                cookies: text(&it["cookies"]),
                user_agent: text(&it["userAgent"]),
                filename: (!filename.is_empty()).then_some(filename),
            });
        }
    }
    ok()
}
