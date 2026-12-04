//! The browser bridge, as 0.3's test/bridge.test.js checks it, and a little more.

use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use volt_lib::bridge::{Bridge, BridgeAdd, BridgeHandler, BridgeVideo};

#[derive(Default)]
struct Recorder {
    added: Mutex<Vec<BridgeAdd>>,
    batches: Mutex<Vec<Vec<String>>>,
    videos: Mutex<Vec<BridgeVideo>>,
}

impl BridgeHandler for Recorder {
    fn ping(&self) -> Value {
        json!({ "app": "volt" })
    }
    fn add(&self, item: BridgeAdd) {
        self.added.lock().unwrap().push(item);
    }
    fn batch(&self, urls: Vec<String>) {
        self.batches.lock().unwrap().push(urls);
    }
    fn video(&self, video: BridgeVideo) {
        self.videos.lock().unwrap().push(video);
    }
}

async fn start() -> (Bridge, Arc<Recorder>, String, reqwest::Client) {
    let rec = Arc::new(Recorder::default());
    let bridge = Bridge::start(0, rec.clone()).await.unwrap();
    let base = format!("http://127.0.0.1:{}", bridge.port);
    (bridge, rec, base, reqwest::Client::new())
}

fn acao(r: &reqwest::Response) -> Option<String> {
    r.headers().get("access-control-allow-origin").map(|v| v.to_str().unwrap().to_string())
}

#[tokio::test]
async fn the_bridge_accepts_the_extension_only_by_origin_or_header_and_json_only() {
    let (bridge, rec, url, c) = start().await;
    let ping = format!("{url}/ping");
    let add = format!("{url}/add");
    let status = |r: reqwest::Response| r.status().as_u16();

    // a web page (or no origin) is refused
    assert_eq!(status(c.get(&ping).header("Origin", "https://evil.example").send().await.unwrap()), 403);
    assert_eq!(status(c.get(&ping).send().await.unwrap()), 403);
    // the extension header doesn't help a web origin (its preflight is refused, and so is the request)
    assert_eq!(status(c.get(&ping).header("Origin", "https://evil.example").header("X-Volt-Extension", "1").send().await.unwrap()), 403);
    let pre = c.request(reqwest::Method::OPTIONS, &ping).header("Origin", "https://evil.example").header("Access-Control-Request-Headers", "x-volt-extension");
    assert_eq!(status(pre.send().await.unwrap()), 403);
    // Chrome/Edge send no Origin on a privileged extension GET: the extension header is accepted
    let bare = c.get(&ping).header("X-Volt-Extension", "1").send().await.unwrap();
    assert_eq!(bare.status(), 200);
    assert_eq!(acao(&bare), None);
    assert_eq!(bare.json::<Value>().await.unwrap(), json!({ "app": "volt" }));
    let pre = c.request(reqwest::Method::OPTIONS, &ping).header("Access-Control-Request-Headers", "content-type, X-Volt-Extension");
    assert_eq!(status(pre.send().await.unwrap()), 204);
    // a simple text/plain POST (no CORS preflight) is refused even with an extension origin
    let plain = c.post(&add).header("Origin", "chrome-extension://abc").header("Content-Type", "text/plain").body(r#"{"url":"https://x.y/a.zip"}"#);
    assert_eq!(status(plain.send().await.unwrap()), 415);
    // the extension can ping and add
    let ping_ok = c.get(&ping).header("Origin", "chrome-extension://abc").send().await.unwrap();
    assert_eq!(ping_ok.status(), 200);
    assert_eq!(acao(&ping_ok).as_deref(), Some("chrome-extension://abc"));
    let body = json!({ "items": [{ "url": "https://x.y/a.zip", "referrer": "https://x.y/" }, { "url": "javascript:alert(1)" }] });
    let ok = c.post(&add).header("Origin", "chrome-extension://abc").json(&body).send().await.unwrap();
    assert_eq!(ok.status(), 200);
    assert_eq!(ok.json::<Value>().await.unwrap(), json!({ "ok": true }));
    {
        let added = rec.added.lock().unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].url, "https://x.y/a.zip");
        assert_eq!(added[0].referrer, "https://x.y/");
    }
    // several links go to the batch dialog
    let body = json!({ "items": [{ "url": "https://x.y/1.zip" }, { "url": "https://x.y/2.zip" }] });
    c.post(&add).header("Origin", "moz-extension://abc").json(&body).send().await.unwrap();
    assert_eq!(rec.batches.lock().unwrap()[0], vec!["https://x.y/1.zip", "https://x.y/2.zip"]);
    // ...and so is a header-only add, of a single item without "items"
    let body = json!({ "url": "https://x.y/b.zip", "cookies": "a=1", "userAgent": "UA", "filename": "b.zip" });
    let bare_add = c.post(&add).header("X-Volt-Extension", "1").json(&body).send().await.unwrap();
    assert_eq!(bare_add.status(), 200);
    assert_eq!(
        rec.added.lock().unwrap().last().unwrap(),
        &BridgeAdd { url: "https://x.y/b.zip".into(), referrer: "".into(), cookies: "a=1".into(), user_agent: "UA".into(), filename: Some("b.zip".into()) }
    );
    bridge.close().await;
}

#[tokio::test]
async fn video_pages_bad_requests_and_unknown_paths() {
    let (bridge, rec, url, c) = start().await;
    let ext = |rb: reqwest::RequestBuilder| rb.header("Origin", "chrome-extension://abc");

    let long_title = "t".repeat(400);
    let body = json!({ "url": "https://v.example/watch?v=1", "title": long_title, "media": "blob:x", "cookies": [{ "name": "s", "value": "1" }] });
    assert_eq!(ext(c.post(format!("{url}/video"))).json(&body).send().await.unwrap().status(), 200);
    {
        let v = &rec.videos.lock().unwrap()[0];
        assert_eq!(v.url, "https://v.example/watch?v=1");
        assert_eq!(v.title.chars().count(), 300);
        assert_eq!(v.media, "", "only a web address is kept as the media link");
        assert_eq!(v.cookies.len(), 1);
    }
    // a video needs a web address; broken JSON is a bad request
    let s = ext(c.post(format!("{url}/video"))).json(&json!({ "url": "file:///etc/passwd" })).send().await.unwrap().status();
    assert_eq!(s, 400);
    let s = ext(c.post(format!("{url}/add"))).header("Content-Type", "application/json").body("{not json").send().await.unwrap().status();
    assert_eq!(s, 400);
    // too big
    let huge = json!({ "url": format!("https://x.y/{}", "a".repeat(300 * 1024)) });
    let s = ext(c.post(format!("{url}/add"))).json(&huge).send().await.unwrap().status();
    assert_eq!(s, 413);
    // unknown paths, wrong methods and a query on /ping are not found
    assert_eq!(ext(c.get(format!("{url}/nope"))).send().await.unwrap().status(), 404);
    assert_eq!(ext(c.get(format!("{url}/add"))).send().await.unwrap().status(), 404);
    assert_eq!(ext(c.get(format!("{url}/ping?x=1"))).send().await.unwrap().status(), 404);
    assert!(rec.added.lock().unwrap().is_empty());
    bridge.close().await;
}

#[tokio::test]
async fn a_busy_port_is_an_error_and_closing_frees_the_port() {
    let (bridge, _rec, _url, c) = start().await;
    let port = bridge.port;
    assert!(Bridge::start(port, Arc::new(Recorder::default())).await.is_err());
    // an open keep-alive connection doesn't hold the port
    let r = c.get(format!("http://127.0.0.1:{port}/ping")).header("X-Volt-Extension", "1").send().await.unwrap();
    assert_eq!(r.status(), 200);
    bridge.close().await;
    let again = Bridge::start(port, Arc::new(Recorder::default())).await.expect("the port is free again");
    again.close().await;
}
