//! Video pages through yt-dlp (port of the reading half of src/main/video/ytdlp.js): read what a
//! page offers, turn yt-dlp's format list into a short list of quality choices, and the
//! options and output lines of a download.

use super::cookies::needs_sign_in;
use super::tools::Tools;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

pub const MAX_PLAYLIST: usize = 1000;

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

// ------------------------------------------------------------------ reading values

/// A field as text: strings as they are, numbers written out, anything else "".
fn s(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(t)) => t.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// A number field, 0 when missing or not a number.
fn n(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(Value::as_f64).filter(|f| f.is_finite()).unwrap_or(0.0)
}

/// The first of these fields that holds non-empty text.
fn first(v: &Value, keys: &[&str]) -> String {
    keys.iter().map(|k| s(v, k)).find(|t| !t.is_empty()).unwrap_or_default()
}

/// JavaScript truthiness, for fields like has_drm (true, false or "maybe").
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(x)) => x.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(t)) => !t.is_empty(),
        Some(_) => true,
    }
}

/// A number field kept as yt-dlp wrote it (so 1103 stays 1103), or 0.
fn num_or_zero(v: &Value, key: &str) -> Value {
    match v.get(key) {
        Some(x @ Value::Number(_)) if n(v, key) != 0.0 => x.clone(),
        _ => 0.into(),
    }
}

fn is_web(u: &str) -> bool {
    let l = u.to_ascii_lowercase();
    l.starts_with("http:") || l.starts_with("https:")
}

// ------------------------------------------------------------------ reading a page

#[derive(Debug)]
pub struct ProbeError {
    pub message: String,
    pub needs_sign_in: bool,
}

/// What a page offers, as the video dialog shows it.
pub async fn probe(tools: &Tools, url: &str, has_ffmpeg: bool, cookie_file: Option<&Path>) -> Result<Value, ProbeError> {
    // --flat-playlist lists a playlist's videos without opening each one (fast even for long lists)
    let mut args = tools.base_args();
    args.extend(["-J", "--no-playlist", "--flat-playlist", "--playlist-end"].map(String::from));
    args.push(MAX_PLAYLIST.to_string());
    args.push("--no-warnings".into());
    if let Some(f) = cookie_file {
        args.push("--cookies".into());
        args.push(f.to_string_lossy().into_owned());
    }
    args.push("--".into());
    args.push(url.into());
    let out = super::run(&tools.ytdlp_path(), &args, Duration::from_secs(180)).await.map_err(|e| ProbeError { message: e, needs_sign_in: false })?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if out.timed_out {
        return Err(ProbeError { message: "The site took too long to answer.".into(), needs_sign_in: false });
    }
    if !out.success {
        let msg = clean_error(&stderr);
        return Err(ProbeError {
            message: if msg.is_empty() { format!("yt-dlp stopped unexpectedly (exit code {}).", out.code) } else { msg },
            needs_sign_in: needs_sign_in(&stderr),
        });
    }
    let j: Value = serde_json::from_slice(&out.stdout).map_err(|_| ProbeError { message: "yt-dlp's answer couldn't be read.".into(), needs_sign_in: false })?;
    let mut info = summarize(&j, has_ffmpeg);
    if info["playlist"] == false {
        info["playlistUrl"] = playlist_of(url).into();
    }
    Ok(info)
}

/// A YouTube watch link that also names a playlist (…&list=PL…): that playlist's own address.
/// Mixes (RD…) and personal lists are endless or private, so not those.
pub fn playlist_of(link: &str) -> String {
    let Ok(u) = url::Url::parse(link) else { return String::new() };
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    let yt = ["youtube.com", "youtu.be"].iter().any(|d| host == *d || host.ends_with(&format!(".{d}")));
    if !yt || u.path() == "/playlist" {
        return String::new();
    }
    let Some(list) = u.query_pairs().find(|(k, _)| k == "list").map(|(_, v)| v.into_owned()) else { return String::new() };
    if list.is_empty() || ["RD", "UL", "LL", "WL"].iter().any(|p| list.starts_with(p)) {
        return String::new();
    }
    let enc: String = url::form_urlencoded::byte_serialize(list.as_bytes()).collect();
    format!("https://www.youtube.com/playlist?list={enc}")
}

/// The last "ERROR:" line of yt-dlp's output, without its prefixes, said plainly.
pub fn clean_error(text: &str) -> String {
    static PFX: OnceLock<Regex> = OnceLock::new();
    static SITE: OnceLock<Regex> = OnceLock::new();
    static ID: OnceLock<Regex> = OnceLock::new();
    static UNSUP: OnceLock<Regex> = OnceLock::new();
    static SIGN: OnceLock<Regex> = OnceLock::new();
    static PRIV: OnceLock<Regex> = OnceLock::new();
    static GONE: OnceLock<Regex> = OnceLock::new();
    let Some(last) = text.lines().rfind(|l| l.starts_with("ERROR:")) else { return String::new() };
    let msg = re(&PFX, r"^ERROR:\s*").replace(last, "");
    let msg = re(&SITE, r"^\[[^\]]+\]\s*").replace(&msg, "");
    let mut msg = re(&ID, r"^[A-Za-z0-9_-]{6,}:\s*").replace(&msg, "").into_owned();
    if re(&UNSUP, r"(?i)Unsupported URL").is_match(&msg) {
        msg = "Volt couldn't find a video on this page. The site may not be supported.".into();
    }
    if re(&SIGN, r"(?i)Sign in to confirm|--cookies|cookies-from-browser|login required|log ?in to|logged-in|requires? (an? )?account").is_match(&msg) {
        msg = "The site wants you to sign in before it shows this video.".into();
    }
    if re(&PRIV, r"(?i)Private video|members-only|This video is private").is_match(&msg) {
        msg = "This video is private or for members only.".into();
    }
    if re(&GONE, r"(?i)Video unavailable").is_match(&msg) {
        msg = "This video is unavailable.".into();
    }
    msg
}

pub fn summarize(j: &Value, has_ffmpeg: bool) -> Value {
    static GONE: OnceLock<Regex> = OnceLock::new();
    let gone = re(&GONE, r"(?i)^\[(private|deleted|unavailable)");
    if s(j, "_type") == "playlist" {
        let empty = Vec::new();
        let raw = j.get("entries").and_then(Value::as_array).unwrap_or(&empty);
        let entries: Vec<Value> = raw
            .iter()
            .filter(|e| e.is_object() && !(s(e, "url").is_empty() && s(e, "webpage_url").is_empty() && s(e, "id").is_empty()))
            .enumerate()
            .map(|(k, e)| {
                let id = s(e, "id");
                let title = first(e, &["title", "id"]);
                let title = if title.is_empty() { format!("Video {}", k + 1) } else { title };
                let link = s(e, "url");
                let url = Some(s(e, "webpage_url"))
                    .filter(|u| !u.is_empty())
                    .or_else(|| Some(link.clone()).filter(|u| is_web(u)))
                    .or_else(|| (s(e, "ie_key") == "Youtube" && !id.is_empty()).then(|| format!("https://www.youtube.com/watch?v={id}")))
                    .unwrap_or(link);
                let availability = s(e, "availability");
                json!({
                    "index": k + 1,
                    "id": id,
                    "url": url,
                    "title": title,
                    "duration": num_or_zero(e, "duration"),
                    "uploader": first(e, &["channel", "uploader"]),
                    // YouTube lists removed videos with placeholder titles and no length
                    "available": !gone.is_match(&title) && availability != "needs_auth" && availability != "subscriber_only",
                })
            })
            .filter(|e| is_web(e["url"].as_str().unwrap_or("")))
            .collect();
        let count = j.get("playlist_count").and_then(Value::as_u64).filter(|&c| c > 0);
        let thumb = best_thumb(j.get("thumbnails")).or_else(|| best_thumb(raw.first().and_then(|e| e.get("thumbnails")))).unwrap_or_default();
        let title = s(j, "title");
        return json!({
            "playlist": true,
            "id": s(j, "id"),
            "title": if title.is_empty() { "Playlist".into() } else { title },
            "uploader": first(j, &["uploader", "channel"]),
            "thumbnail": thumb,
            "webpageUrl": first(j, &["webpage_url", "original_url"]),
            "site": first(j, &["extractor_key", "extractor"]),
            "count": count.unwrap_or(entries.len() as u64),
            "truncated": count.unwrap_or(0) > entries.len() as u64,
            "entries": entries,
            "choices": playlist_choices(has_ffmpeg),
            "hasFfmpeg": has_ffmpeg,
        });
    }
    let formats = match j.get("formats").and_then(Value::as_array) {
        Some(f) if !f.is_empty() => f.clone(),
        _ => vec![j.clone()],
    };
    let duration = n(j, "duration");
    let title = first(j, &["title", "id"]);
    json!({
        "playlist": false,
        "id": j.get("id").cloned().unwrap_or(Value::Null),
        "title": if title.is_empty() { "video".into() } else { title },
        "uploader": first(j, &["uploader", "channel", "creator"]),
        "duration": num_or_zero(j, "duration"),
        "thumbnail": s(j, "thumbnail"),
        "webpageUrl": first(j, &["webpage_url", "original_url"]),
        "site": first(j, &["extractor_key", "extractor"]),
        "live": truthy(j.get("is_live")),
        "choices": build_choices(&formats, duration, has_ffmpeg),
        "subtitles": subtitle_list(j),
        "chapters": j.get("chapters").and_then(Value::as_array).map_or(0, Vec::len),
        "hasFfmpeg": has_ffmpeg,
    })
}

/// Subtitle languages a video has: the ones people wrote, plus the site's automatic captions in
/// the video's own language (not the dozens of machine translations). The video's language
/// comes first.
pub fn subtitle_list(j: &Value) -> Vec<Value> {
    let name_of = |list: Option<&Value>, code: &str| -> String {
        list.and_then(Value::as_array)
            .and_then(|l| l.iter().map(|x| s(x, "name")).find(|n| !n.is_empty()))
            .unwrap_or_else(|| code.to_string())
    };
    let base = |c: &str| -> String { c.strip_suffix("-orig").unwrap_or(c).split('-').next().unwrap_or("").to_lowercase() };
    // (code, name, auto)
    let mut out: Vec<(String, String, bool)> = Vec::new();
    if let Some(subs) = j.get("subtitles").and_then(Value::as_object) {
        for (code, list) in subs {
            if ["live_chat", "rechat", "danmaku"].iter().any(|x| code.eq_ignore_ascii_case(x)) {
                continue;
            }
            out.push((code.clone(), name_of(Some(list), code), false));
        }
    }
    let empty = Map::new();
    let auto = j.get("automatic_captions").and_then(Value::as_object).unwrap_or(&empty);
    let language = s(j, "language");
    let orig = auto
        .keys()
        .find(|k| k.ends_with("-orig"))
        .cloned()
        .or_else(|| (!language.is_empty() && auto.contains_key(&language)).then(|| language.clone()))
        .unwrap_or_default();
    if !orig.is_empty() && !out.iter().any(|x| base(&x.0) == base(&orig)) {
        static ORIGINAL: OnceLock<Regex> = OnceLock::new();
        let name = re(&ORIGINAL, r"(?i)\s*\(original\)$").replace(&name_of(auto.get(&orig), &orig), "").into_owned();
        out.push((orig.clone(), format!("{name} (auto-generated)"), true));
    }
    let lang = base(if !language.is_empty() { &language } else { &orig });
    out.sort_by(|a, b| {
        let la = base(&a.0) == lang;
        let lb = base(&b.0) == lang;
        lb.cmp(&la).then(a.2.cmp(&b.2)).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });
    out.into_iter().map(|(code, name, auto)| json!({ "code": code, "name": name, "auto": auto })).collect()
}

fn best_thumb(list: Option<&Value>) -> Option<String> {
    let list = list?.as_array()?;
    let mut t: Vec<&Value> = list.iter().filter(|x| is_web(&s(x, "url"))).collect();
    t.sort_by(|a, b| {
        let area = |x: &Value| n(x, "width") * n(x, "height");
        area(b).total_cmp(&area(a)).then(n(b, "preference").total_cmp(&n(a, "preference")))
    });
    t.first().map(|x| s(x, "url"))
}

/// A playlist is listed without each video's formats, so its choices are ceilings that yt-dlp
/// resolves per video: the best format up to that height, H.264 + AAC (MP4) where the site has
/// it. kbps is a rough average used only to estimate the total size.
pub fn playlist_choices(has_ffmpeg: bool) -> Vec<Value> {
    let mut out = Vec::new();
    if has_ffmpeg {
        for (height, kbps) in [(2160, 16000), (1440, 8000), (1080, 3500), (720, 2000), (480, 750), (360, 500)] {
            out.push(json!({
                "id": format!("p{height}"), "kind": "video", "label": format!("Up to {height}p"), "height": height, "ext": "mp4", "kbps": kbps,
                "streamCount": 2, "recommended": height == 1080,
                "format": format!("bv*[height<={height}][vcodec^=avc1]+ba[ext=m4a]/bv*[height<={height}][ext=mp4]+ba[ext=m4a]/bv*[height<={height}]+ba/b[height<={height}]/b"),
                "detail": if height <= 1080 { "MP4 · H.264 · AAC where offered" } else { "MP4 or MKV · best codec" },
            }));
        }
    } else {
        out.push(json!({ "id": "pbest", "kind": "video", "label": "Best single file", "ext": "mp4", "kbps": 800, "streamCount": 1, "recommended": true, "format": "b", "detail": "Video with sound in one file" }));
    }
    out.push(json!({ "id": "pa-m4a", "kind": "audio", "label": "Audio only", "ext": "m4a", "kbps": 130, "streamCount": 1, "format": "ba[ext=m4a]/ba", "detail": "M4A · AAC" }));
    if has_ffmpeg {
        out.push(json!({ "id": "pa-mp3", "kind": "audio", "label": "Audio only", "ext": "mp3", "kbps": 245, "streamCount": 1, "mp3": true, "format": "ba/b", "detail": "MP3 · converted, best quality" }));
    }
    out
}

// ------------------------------------------------------------------ quality choices

fn codec_set(f: &Value, key: &str) -> bool {
    let c = s(f, key);
    !c.is_empty() && c != "none"
}
fn is_video(f: &Value) -> bool {
    codec_set(f, "vcodec")
}
fn has_audio(f: &Value) -> bool {
    codec_set(f, "acodec")
}
fn usable(f: &Value) -> bool {
    static DRC: OnceLock<Regex> = OnceLock::new();
    s(f, "ext") != "mhtml" && !truthy(f.get("has_drm")) && !s(f, "format_id").ends_with("-drc") && !re(&DRC, r"(?i)DRC").is_match(&s(f, "format_note"))
}
fn is_http(f: &Value) -> bool {
    let p = s(f, "protocol");
    p.is_empty() || p == "http" || p == "https"
}

fn size_of(f: &Value, duration: f64) -> i64 {
    for key in ["filesize", "filesize_approx"] {
        let v = n(f, key);
        if v > 0.0 {
            return v.round() as i64;
        }
    }
    let tbr = n(f, "tbr");
    if tbr > 0.0 && duration > 0.0 {
        return (tbr * 125.0 * duration).round() as i64; // kbit/s -> bytes
    }
    0
}

fn codec_name(c: &str) -> String {
    static NAMES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let names = NAMES.get_or_init(|| {
        [
            (r"(?i)^(avc|h264)", "H.264"),
            (r"(?i)^(hev|hvc|h265)", "H.265"),
            (r"(?i)^vp0?9", "VP9"),
            (r"(?i)^vp0?8", "VP8"),
            (r"(?i)^av01", "AV1"),
            (r"(?i)^(mp4a|aac)", "AAC"),
            (r"(?i)opus", "Opus"),
            (r"(?i)^mp3", "MP3"),
            (r"(?i)vorbis", "Vorbis"),
        ]
        .into_iter()
        .map(|(p, n)| (Regex::new(p).unwrap(), n))
        .collect()
    });
    if let Some((_, name)) = names.iter().find(|(r, _)| r.is_match(c)) {
        return name.to_string();
    }
    if c.is_empty() || c == "none" { String::new() } else { c.split('.').next().unwrap_or("").to_uppercase() }
}

fn join(parts: &[String]) -> String {
    parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(" · ")
}

/// The container yt-dlp merges into, given --merge-output-format mp4/mkv.
fn merged_ext(v: &Value, a: &Value) -> &'static str {
    let mp4ish = |e: String| matches!(e.as_str(), "mp4" | "m4a" | "mov");
    let (ve, ae) = (s(v, "ext"), s(a, "ext"));
    if mp4ish(ve.clone()) && mp4ish(ae.clone()) {
        "mp4"
    } else if ve == "webm" && ae == "webm" {
        "webm"
    } else {
        "mkv"
    }
}

fn stream(id: &str, label: &str, size: i64) -> Value {
    json!({ "id": id, "label": label, "size": size })
}

/// yt-dlp lists formats worst to best. Build one choice per picture height (best first), each
/// the most compatible good format at that height, plus audio-only choices. Without ffmpeg,
/// only formats that already hold picture and sound can be offered.
pub fn build_choices(formats: &[Value], duration: f64, has_ffmpeg: bool) -> Vec<Value> {
    static PLAIN_CODEC: OnceLock<Regex> = OnceLock::new();
    let surround = re(&PLAIN_CODEC, r"(?i)^(ac-3|ec-3|dts)");
    // (original position, format)
    let fs: Vec<(usize, &Value)> = formats.iter().enumerate().filter(|(_, f)| usable(f)).collect();
    let audio_only: Vec<(usize, &Value)> = fs.iter().copied().filter(|(_, f)| has_audio(f) && !is_video(f)).collect();
    let pref = |f: &Value| n(f, "language_preference");
    let lang_pref = audio_only.iter().map(|(_, f)| pref(f)).fold(f64::NEG_INFINITY, f64::max);
    let mut audios: Vec<(usize, &Value)> = audio_only.iter().copied().filter(|(_, f)| pref(f) == lang_pref || !lang_pref.is_finite()).collect();
    // stereo AAC/Opus plays everywhere; 5.1 and AC-3 tracks only when there's nothing else
    let plain: Vec<(usize, &Value)> = audios
        .iter()
        .copied()
        .filter(|(_, f)| {
            let ch = n(f, "audio_channels");
            (if ch > 0.0 { ch } else { 2.0 }) <= 2.0 && !surround.is_match(&s(f, "acodec"))
        })
        .collect();
    if !plain.is_empty() {
        audios = plain;
    }
    let best_audio = |pred: &dyn Fn(&Value) -> bool| -> Option<&Value> {
        let list: Vec<&Value> = audios.iter().map(|(_, f)| *f).filter(|f| pred(f)).collect();
        let http: Vec<&Value> = list.iter().copied().filter(|f| is_http(f)).collect();
        if http.is_empty() { list.last().copied() } else { http.last().copied() }
    };
    let m4a = best_audio(&|f| s(f, "ext") == "m4a");
    let any_audio = best_audio(&|_| true);

    let mut choices: Vec<Value> = Vec::new();
    let mut heights: Vec<i64> = Vec::new();
    let mut by_height: std::collections::HashMap<i64, Vec<(usize, &Value)>> = std::collections::HashMap::new();
    for (i, f) in fs.iter().copied().filter(|(_, f)| is_video(f) && n(f, "height") > 0.0) {
        if !has_ffmpeg && !has_audio(f) {
            continue;
        }
        let h = n(f, "height") as i64;
        if !by_height.contains_key(&h) {
            heights.push(h);
        }
        by_height.entry(h).or_default().push((i, f));
    }
    heights.sort_by(|a, b| b.cmp(a));
    for height in heights {
        let group = &by_height[&height];
        let compat = |f: &Value| -> i64 {
            if height > 1080 {
                return 0;
            }
            let v = s(f, "vcodec").to_lowercase();
            if v.starts_with("avc") || v.starts_with("h264") {
                2
            } else if v.starts_with("vp9") || v.starts_with("vp09") {
                1
            } else {
                0
            }
        };
        let rank = |(i, f): &(usize, &Value)| -> [i64; 5] {
            [n(f, "fps").round() as i64, is_http(f) as i64, compat(f), (has_audio(f) == !has_ffmpeg) as i64, *i as i64]
        };
        let (_, v) = *group.iter().max_by(|a, b| rank(a).cmp(&rank(b))).unwrap();
        let fps = n(v, "fps").round() as i64;
        let label = if fps > 30 { format!("{height}p{fps}") } else { format!("{height}p") };
        let vid = s(v, "format_id");
        let vext = s(v, "ext");
        if has_audio(v) {
            // already has sound
            let size = size_of(v, duration);
            choices.push(json!({
                "id": format!("v{height}"), "kind": "video", "label": label, "height": height, "fps": fps, "ext": vext, "format": vid,
                "detail": join(&[vext.to_uppercase(), codec_name(&s(v, "vcodec")), codec_name(&s(v, "acodec"))]),
                "size": size, "streams": [stream(&vid, &format!("{label} video and audio"), size)],
            }));
            continue;
        }
        let a = if vext == "mp4" || vext == "mov" { m4a.or(any_audio) } else { any_audio };
        let Some(a) = a else { continue };
        let ext = merged_ext(v, a);
        let aid = s(a, "format_id");
        let (vs, as_) = (size_of(v, duration), size_of(a, duration));
        choices.push(json!({
            "id": format!("v{height}"), "kind": "video", "label": label, "height": height, "fps": fps, "ext": ext,
            "format": format!("{vid}+{aid}/bv*[height<={height}]+ba/b[height<={height}]"),
            "detail": join(&[ext.to_uppercase(), codec_name(&s(v, "vcodec")), codec_name(&s(a, "acodec"))]),
            "size": vs + as_,
            "streams": [stream(&vid, &format!("Video {label}"), vs), stream(&aid, "Audio", as_)],
        }));
    }
    // the usual pick: the best up to 1080p
    let rec = choices.iter().position(|c| c["height"].as_i64().is_some_and(|h| h <= 1080)).or(if choices.is_empty() { None } else { Some(0) });
    if let Some(k) = rec {
        choices[k]["recommended"] = true.into();
    }

    if let Some(m) = m4a {
        let id = s(m, "format_id");
        let abr = n(m, "abr");
        let size = size_of(m, duration);
        choices.push(json!({
            "id": "a-m4a", "kind": "audio", "label": "Audio only", "ext": "m4a", "format": format!("{id}/ba[ext=m4a]/ba"),
            "detail": if abr > 0.0 { format!("M4A · AAC · {} kbps", abr.round() as i64) } else { "M4A · AAC".into() },
            "size": size, "streams": [stream(&id, "Audio", size)],
        }));
    } else if let Some(a) = any_audio {
        let id = s(a, "format_id");
        let size = size_of(a, duration);
        choices.push(json!({
            "id": "a-best", "kind": "audio", "label": "Audio only", "ext": s(a, "ext"), "format": format!("{id}/ba"),
            "detail": format!("{} · {}", s(a, "ext").to_uppercase(), codec_name(&s(a, "acodec"))),
            "size": size, "streams": [stream(&id, "Audio", size)],
        }));
    }
    if let (Some(a), true) = (any_audio, has_ffmpeg) {
        // best-quality VBR MP3 averages about 245 kbit/s, whatever the source
        let id = s(a, "format_id");
        let size = if duration > 0.0 { (duration * 245.0 * 125.0).round() as i64 } else { size_of(a, duration) };
        choices.push(json!({
            "id": "a-mp3", "kind": "audio", "label": "Audio only", "ext": "mp3", "format": format!("{id}/ba/b"), "mp3": true,
            "detail": "MP3 · converted, best quality", "size": size, "streams": [stream(&id, "Audio", size_of(a, duration))],
        }));
    }
    if !choices.iter().any(|c| c["kind"] == "video") {
        // formats without picture heights: offer each file as the site lists it
        let files: Vec<&Value> = fs
            .iter()
            .map(|(_, f)| *f)
            .filter(|f| is_video(f) || (s(f, "vcodec").is_empty() && s(f, "acodec").is_empty()))
            .rev()
            .take(8)
            .collect();
        for (k, f) in files.into_iter().enumerate() {
            let id = s(f, "format_id");
            let ext = s(f, "ext");
            let size = size_of(f, duration);
            choices.insert(
                k,
                json!({
                    "id": format!("f{id}"), "kind": "video",
                    "label": if k == 0 { "Best available".to_string() } else { format!("{} version", if ext.is_empty() { "OTHER".into() } else { ext.to_uppercase() }) },
                    "ext": if ext.is_empty() { "mp4".into() } else { ext.clone() },
                    "format": if f.get("format_id").is_some_and(|v| !v.is_null()) { id.clone() } else { "b".into() },
                    "recommended": k == 0,
                    "detail": join(&[ext.to_uppercase(), codec_name(&s(f, "vcodec")), codec_name(&s(f, "acodec"))]),
                    "size": size, "streams": [stream(&id, "Video", size)],
                }),
            );
        }
    }
    if choices.is_empty() {
        choices.push(json!({ "id": "best", "kind": "video", "label": "Best available", "ext": "mp4", "format": if has_ffmpeg { "bv*+ba/b" } else { "b" }, "recommended": true, "detail": "", "size": 0, "streams": [] }));
    }
    choices
}

// ------------------------------------------------------------------ a download's options and output

pub const TEMPLATE: &str = "download:@@P %(progress.status)s|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(info.format_id)s|%(info.vcodec)s";

#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub status: String,
    pub downloaded: i64,
    pub total: i64,
    pub speed: f64,
    pub format_id: String,
    /// Whether the stream has no picture (None when yt-dlp didn't say).
    pub audio: Option<bool>,
}

/// A progress line written with TEMPLATE.
pub fn parse_progress(line: &str) -> Option<Progress> {
    let rest = line.strip_prefix("@@P ")?;
    let parts: Vec<&str> = rest.split('|').collect();
    let num = |i: usize| -> f64 {
        parts.get(i).filter(|v| !v.is_empty() && **v != "NA" && **v != "None").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0)
    };
    let total = if num(2) > 0.0 { num(2) as i64 } else { num(3).round() as i64 };
    let format_id = parts.get(5).filter(|v| **v != "NA").map(|v| v.to_string()).unwrap_or_default();
    Some(Progress {
        status: parts.first().unwrap_or(&"").to_string(),
        downloaded: num(1) as i64,
        total,
        speed: num(4),
        format_id,
        audio: parts.get(6).map(|v| *v == "none"),
    })
}

/// The playlist a video was saved from, as its tags say.
pub struct TagPlaylist<'a> {
    pub title: &'a str,
    pub uploader: &'a str,
    pub index: u64,
    pub count: u64,
}

/// Tags written into the file, so players show title, channel and date, with the thumbnail as
/// cover art. A playlist's videos also get album (the playlist), track n/total and album artist,
/// which is how music players group files into an album.
pub fn tag_args(ext: &str, playlist: Option<TagPlaylist>) -> Vec<String> {
    let mut args: Vec<String> = vec!["--embed-metadata".into(), "--embed-chapters".into()];
    if ["mp4", "m4a", "mp3", "mkv", "mka", "mov", "m4v"].contains(&ext) {
        args.extend(["--embed-thumbnail", "--convert-thumbnails", "jpg"].map(String::from));
    }
    if let Some(pl) = playlist {
        // --parse-metadata "FROM:TO": FROM is a template, so text needs %% and \: escaped; the
        // @@ marker keeps a one-word value from being read as a field name.
        let lit = |v: &str| {
            let one_line: String = v.split(['\r', '\n']).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
            format!("@@{}", one_line.replace('\\', "/").replace('%', "%%").replace(':', "\\:"))
        };
        let mut set = |field: &str, value: String| {
            if !value.is_empty() {
                args.push("--parse-metadata".into());
                args.push(format!("{}:@@(?P<{field}>.*)", lit(&value)));
            }
        };
        set("album", pl.title.to_string());
        set("track_number", if pl.count > 0 { format!("{}/{}", pl.index, pl.count) } else { pl.index.to_string() });
        set("album_artist", pl.uploader.to_string());
    }
    args
}

/// Subtitles as a download asks for them.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Subs {
    pub langs: Vec<String>,
    /// false = written subtitles only, true = the site's automatic captions, "fallback" =
    /// written ones where they exist and automatic captions otherwise (for playlists).
    #[serde(default = "no")]
    pub auto: Value,
    #[serde(default = "yes")]
    pub embed: bool,
}
fn no() -> Value {
    false.into()
}
fn yes() -> bool {
    true
}

pub const SUB_EXTS: &str = r"(?i)\.(vtt|srt|ttml|json3|srv[123]|ass|lrc)$";

/// Subtitles: the chosen languages, put inside the video (MP4 or MKV) or saved next to it as .srt.
pub fn sub_args(subs: Option<&Subs>, ext: &str, music: bool, has_ffmpeg: bool) -> Vec<String> {
    let Some(s) = subs.filter(|s| !s.langs.is_empty() && !music) else { return Vec::new() };
    let mut args: Vec<String> = Vec::new();
    let auto_always = s.auto == true;
    if !auto_always {
        args.push("--write-subs".into());
    }
    if truthy(Some(&s.auto)) {
        args.push("--write-auto-subs".into());
    }
    args.push("--sub-langs".into());
    args.push(s.langs.join(","));
    if s.embed && has_ffmpeg && ["mp4", "mkv", "mov", "m4v", "webm"].contains(&ext) {
        args.push("--embed-subs".into());
    } else if has_ffmpeg {
        args.extend(["--convert-subs", "srt"].map(String::from));
    }
    args
}
