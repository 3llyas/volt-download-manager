//! Video pages, as 0.3's test/video.test.js and test/signin-subs.test.js check them, on the
//! same fixtures.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use volt_lib::engine::manager::{PlaylistAddOptions, VideoAddOptions};
use volt_lib::engine::{Emitter, Manager, RetryPolicy};
use volt_lib::video::cookies::{needs_sign_in, normalize, to_netscape, CookieJar};
use volt_lib::video::pgp::verify_detached;
use volt_lib::video::tools::{hash_from_list, single_hash};
use volt_lib::video::ytdlp::{build_choices, clean_error, parse_progress, playlist_of, sub_args, subtitle_list, summarize, tag_args, Progress, Subs, TagPlaylist};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../test/fixtures").join(name)).unwrap()
}
fn json_fixture(name: &str) -> Value {
    serde_json::from_slice(&fixture(name)).unwrap()
}
fn yt() -> Value {
    json_fixture("youtube-formats.json")
}
fn formats() -> Vec<Value> {
    yt()["formats"].as_array().unwrap().clone()
}
fn duration() -> f64 {
    yt()["duration"].as_f64().unwrap()
}

struct Quiet;
impl Emitter for Quiet {
    fn emit(&self, _: &str, _: Value) {}
}

fn temp_dir(prefix: &str) -> PathBuf {
    tempfile::Builder::new().prefix(prefix).tempdir().unwrap().keep()
}

async fn manager(dir: &Path) -> Arc<Manager> {
    let m = Manager::load(dir.join("store.json"), dir, Arc::new(Quiet), RetryPolicy::default()).await;
    m.set_settings(&json!({ "downloadRoot": dir.to_string_lossy() }));
    m
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

#[test]
fn ytdlp_checksum_list_verifies_against_its_signing_key_and_a_changed_list_does_not() {
    let sums = fixture("ytdlp-SHA2-256SUMS");
    let sig = fixture("ytdlp-SHA2-256SUMS.sig");
    assert!(verify_detached(&sums, &sig, None));
    let mut changed = sums.clone();
    changed[3] ^= 1;
    assert!(!verify_detached(&changed, &sig, None));
    assert!(!verify_detached(&sums, b"not a signature", None));
    assert!(!verify_detached(&sums, &[], None));
}

#[test]
fn a_file_hash_is_looked_up_by_exact_name_and_deno_checksums_are_read() {
    let list = String::from_utf8(fixture("ytdlp-SHA2-256SUMS")).unwrap();
    let exe = hash_from_list(&list, "yt-dlp.exe").unwrap();
    assert_eq!(exe.len(), 64);
    assert_ne!(Some(exe), hash_from_list(&list, "yt-dlp_x86.exe"));
    assert_eq!(hash_from_list(&list, "yt-dlp.ex"), None);
    // Deno's Windows release lists its hash the way PowerShell's Get-FileHash prints it
    let ps = "Algorithm : SHA256\r\nHash      : CBA84B26E0DF5AE7F74FC66B86A95B866872A86292EBD84FA1E959927EDD93BF\r\nPath      : C:\\a\\deno\\deno\\target\\release\\deno-x86_64-pc-windows-msvc.zip\r\n";
    assert_eq!(single_hash(ps).as_deref(), Some("cba84b26e0df5ae7f74fc66b86a95b866872a86292ebd84fa1e959927edd93bf"));
    let plain = "cba84b26e0df5ae7f74fc66b86a95b866872a86292ebd84fa1e959927edd93bf  deno-x86_64-unknown-linux-gnu.zip\n";
    assert_eq!(single_hash(plain).as_deref(), Some("cba84b26e0df5ae7f74fc66b86a95b866872a86292ebd84fa1e959927edd93bf"));
    assert_eq!(single_hash("no hash here"), None);
}

#[test]
fn quality_choices_one_per_height_compatible_picks_stereo_audio_recommended_1080p() {
    let c = build_choices(&formats(), duration(), true);
    let video: Vec<&Value> = c.iter().filter(|x| x["kind"] == "video").collect();
    let heights: Vec<i64> = video.iter().map(|x| x["height"].as_i64().unwrap()).collect();
    assert_eq!(heights, [2160, 1440, 1080, 720, 480, 360, 240, 144]);
    let hd = video.iter().find(|x| x["height"] == 1080).unwrap();
    assert_eq!(hd["recommended"], true);
    assert_eq!(hd["label"], "1080p60");
    assert!(hd["format"].as_str().unwrap().starts_with("299+140/"), "H.264 + stereo AAC, not the 5.1 track");
    assert_eq!(hd["ext"], "mp4");
    assert_eq!(hd["streams"].as_array().unwrap().len(), 2);
    let size = hd["size"].as_i64().unwrap();
    assert!(size > 200 * 1048576 && size < 300 * 1048576);
    assert_eq!(c.iter().filter(|x| x["recommended"] == true).count(), 1);
    assert!(!c.iter().any(|x| x["format"].as_str().unwrap().contains("-drc")), "no DRC audio");
    let audio: Vec<&str> = c.iter().filter(|x| x["kind"] == "audio").map(|x| x["ext"].as_str().unwrap()).collect();
    assert_eq!(audio, ["m4a", "mp3"]);
}

#[test]
fn without_ffmpeg_only_formats_that_already_carry_sound_are_offered() {
    let c = build_choices(&formats(), duration(), false);
    let firsts: Vec<&str> = c.iter().map(|x| x["format"].as_str().unwrap().split('/').next().unwrap()).collect();
    assert_eq!(firsts, ["18", "140"]);
    assert!(!c.iter().any(|x| x["mp3"] == true));
}

#[test]
fn a_site_with_plain_files_and_no_picture_heights_still_gets_choices() {
    let c = build_choices(&[json!({ "format_id": "0", "ext": "ogv" }), json!({ "format_id": "1", "ext": "mp4", "filesize": 100 })], 0.0, true);
    let got: Vec<(&str, &str)> = c.iter().map(|x| (x["label"].as_str().unwrap(), x["format"].as_str().unwrap())).collect();
    assert_eq!(got, [("Best available", "1"), ("OGV version", "0")]);
}

#[test]
fn ytdlp_progress_lines_and_errors_are_read() {
    assert_eq!(
        parse_progress("@@P downloading|1024|18294110|NA|277596.1|134"),
        Some(Progress { status: "downloading".into(), downloaded: 1024, total: 18294110, speed: 277596.1, format_id: "134".into(), audio: None })
    );
    assert_eq!(parse_progress("@@P downloading|1|2|NA|3|140|none").unwrap().audio, Some(true));
    assert_eq!(parse_progress("@@P downloading|1|2|NA|3|134|avc1.4d401e").unwrap().audio, Some(false));
    let est = parse_progress("@@P downloading|5000|NA|90000.5|NA|NA").unwrap();
    assert_eq!((est.downloaded, est.total, est.speed, est.format_id.as_str()), (5000, 90001, 0.0, ""));
    assert_eq!(parse_progress("[download] Destination: x.mp4"), None);
    assert_eq!(clean_error("WARNING: x\nERROR: [youtube] abcdefghijk: Video unavailable. This video is private"), "This video is private or for members only.");
    assert_eq!(clean_error("ERROR: [youtube] abcdefghijk: Video unavailable"), "This video is unavailable.");
    assert!(clean_error("ERROR: Unsupported URL: https://example.com/").contains("couldn't find a video"));
    assert_eq!(clean_error("all fine"), "");
}

#[tokio::test]
async fn a_video_download_is_saved_and_restored_and_deleting_it_clears_only_its_leftovers() {
    let dir = temp_dir("volt-video-");
    let m = manager(&dir).await;
    let choice = build_choices(&formats(), duration(), true).into_iter().find(|x| x["height"] == 720).unwrap();
    let s = m
        .add_video(VideoAddOptions { url: "https://www.youtube.com/watch?v=aqz-KE-bpKQ".into(), title: "Big Buck: Bunny?".into(), choice: choice.clone(), start: Some(false), ..Default::default() })
        .unwrap();
    assert_eq!(s["kind"], "video");
    assert_eq!(s["filename"], "Big Buck_ Bunny_.mp4");
    assert_eq!(s["dir"], dir.join("Video").to_string_lossy().as_ref());
    assert_eq!(s["segments"].as_array().unwrap().len(), 2);
    assert_eq!(s["status"], "paused");
    assert!(s.get("cookieFile").is_none(), "the window isn't told where cookies are");
    let id = s["id"].as_str().unwrap().to_string();
    m.save_now().await.unwrap();
    m.shutdown().await;
    drop(m);

    let m2 = Manager::load(dir.join("store.json"), &dir, Arc::new(Quiet), RetryPolicy::default()).await;
    let d = m2.video(&id).expect("restored as a video");
    let r = d.record();
    assert_eq!(r.format, choice["format"].as_str().unwrap());
    assert_eq!(r.streams.iter().map(|x| x.label.as_str()).collect::<Vec<_>>(), ["Video 720p60", "Audio"]);
    let err = m2.refresh_address(&id, "https://example.com/".into()).await.unwrap_err();
    assert!(err.contains("Videos don't need this"));
    // saved with the fields 0.3 reads
    let raw: Value = serde_json::from_slice(&std::fs::read(dir.join("store.json")).unwrap()).unwrap();
    assert_eq!(raw["downloads"][0]["kind"], "video");
    assert_eq!(raw["downloads"][0]["streamCount"], 2);

    let vdir = PathBuf::from(&r.dir);
    std::fs::create_dir_all(&vdir).unwrap();
    let keep = ["Big Buck_ Bunny_ (old).mp4", "Other.f298.mp4.part"];
    let leftovers = ["Big Buck_ Bunny_.f298.mp4.part", "Big Buck_ Bunny_.f140.m4a", "Big Buck_ Bunny_.f298.mp4.ytdl", "Big Buck_ Bunny_.temp.mp4", "Big Buck_ Bunny_.fr.vtt", "Big Buck_ Bunny_.webp"];
    for n in keep.iter().chain(&leftovers) {
        std::fs::write(vdir.join(n), "x").unwrap();
    }
    m2.remove(&[id.clone()], false).await;
    let mut want: Vec<String> = keep.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(names(&vdir), want);
    assert!(m2.job(&id).is_none());
    m2.shutdown().await;
}

#[test]
fn a_playlist_is_listed_with_its_videos_and_its_choices_are_quality_ceilings() {
    let mut j = json_fixture("youtube-playlist.json");
    j["entries"].as_array_mut().unwrap().push(json!({ "_type": "url", "ie_key": "Youtube", "id": "xxxxxxxxxxx", "url": "https://www.youtube.com/watch?v=xxxxxxxxxxx", "title": "[Private video]", "duration": null }));
    let p = summarize(&j, true);
    assert_eq!(p["playlist"], true);
    assert_eq!(p["title"], "Settlers");
    assert_eq!(p["uploader"], "Blender");
    assert_eq!(p["count"], 8);
    assert_eq!(p["entries"].as_array().unwrap().len(), 9);
    assert_eq!(
        p["entries"][0],
        json!({ "index": 1, "id": "BIRCCQHz-B8", "url": "https://www.youtube.com/watch?v=BIRCCQHz-B8", "title": "Settlers - Character Modeling Preparation", "duration": 1103, "uploader": "Blender", "available": true })
    );
    assert_eq!(p["entries"][8]["available"], false);
    assert!(p["thumbnail"].as_str().unwrap().starts_with("https://i.ytimg.com/"));
    let hd = p["choices"].as_array().unwrap().iter().find(|c| c["recommended"] == true).unwrap();
    assert_eq!(hd["label"], "Up to 1080p");
    assert!(hd["format"].as_str().unwrap().starts_with("bv*[height<=1080][vcodec^=avc1]+ba[ext=m4a]/"));
    let plain: Vec<Value> = summarize(&j, false)["choices"].as_array().unwrap().iter().map(|c| c["format"].clone()).collect();
    assert_eq!(plain, [json!("b"), json!("ba[ext=m4a]/ba")]);
}

#[test]
fn a_youtube_video_link_that_names_a_playlist_leads_to_that_playlist_but_not_to_a_mix() {
    assert_eq!(
        playlist_of("https://www.youtube.com/watch?v=BIRCCQHz-B8&list=PLa1F2ddGya_8Pn07ZxzgxFRw5iQbovXZv&index=2"),
        "https://www.youtube.com/playlist?list=PLa1F2ddGya_8Pn07ZxzgxFRw5iQbovXZv"
    );
    assert_eq!(playlist_of("https://www.youtube.com/watch?v=BIRCCQHz-B8&list=RDBIRCCQHz-B8"), "");
    assert_eq!(playlist_of("https://www.youtube.com/watch?v=BIRCCQHz-B8"), "");
    assert_eq!(playlist_of("https://vimeo.com/123?list=PLx"), "");
}

#[test]
fn playlist_videos_are_tagged_as_an_album_with_text_kept_literal() {
    let a = tag_args("mp4", Some(TagPlaylist { title: "Demos: 100% C:\\x", uploader: "Blender", index: 3, count: 12 }));
    assert_eq!(a[..5], ["--embed-metadata", "--embed-chapters", "--embed-thumbnail", "--convert-thumbnails", "jpg"]);
    let pm: Vec<&String> = a.iter().enumerate().filter(|(k, _)| *k > 0 && a[k - 1] == "--parse-metadata").map(|(_, v)| v).collect();
    assert_eq!(pm, ["@@Demos\\: 100%% C\\:/x:@@(?P<album>.*)", "@@3/12:@@(?P<track_number>.*)", "@@Blender:@@(?P<album_artist>.*)"]);
    assert_eq!(tag_args("webm", None), ["--embed-metadata", "--embed-chapters"], "webm can't hold cover art");
}

#[tokio::test]
async fn a_playlist_becomes_numbered_queued_videos_in_one_folder_with_an_m3u8_of_the_finished_ones() {
    let dir = temp_dir("volt-pl-");
    let m = manager(&dir).await;
    let p = summarize(&json_fixture("youtube-playlist.json"), true);
    let choice = p["choices"].as_array().unwrap().iter().find(|c| c["id"] == "pa-mp3").unwrap().clone();
    let picked = vec![p["entries"][1].clone(), p["entries"][7].clone()];
    let added = m
        .add_video_playlist(PlaylistAddOptions {
            playlist: json!({ "id": p["id"], "title": "Settlers: Act/1", "uploader": p["uploader"], "count": p["count"] }),
            entries: picked,
            choice,
            start: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();
    let folder = dir.join("Music").join("Settlers_ Act_1");
    let got: Vec<(String, String, String)> = added.iter().map(|s| (s["dir"].as_str().unwrap().into(), s["filename"].as_str().unwrap().into(), s["status"].as_str().unwrap().into())).collect();
    let f = folder.to_string_lossy().into_owned();
    assert_eq!(
        got,
        [
            (f.clone(), "02 - Settlers - Character Modeling Setup.mp3".to_string(), "queued".to_string()),
            (f.clone(), "08 - Settlers - _Gabby_ Character creation.mp3".to_string(), "queued".to_string())
        ]
    );
    assert_eq!(added[0]["size"], (927.0f64 * 245.0 * 125.0).round() as i64, "estimated from the length");
    m.save_now().await.unwrap();
    m.shutdown().await;
    drop(m);

    let m2 = Manager::load(dir.join("store.json"), &dir, Arc::new(Quiet), RetryPolicy::default()).await;
    let a = m2.video(added[0]["id"].as_str().unwrap()).unwrap();
    let b = m2.video(added[1]["id"].as_str().unwrap()).unwrap();
    let pa = a.record().playlist.unwrap();
    assert_eq!((pa.index, pa.count, pa.title.as_str(), a.record().stream_count), (2, 8, "Settlers: Act/1", 1));
    b.with_record(|r| r.status = "completed".into());
    m2.write_playlist_file(&pa.key).await.unwrap();
    let m3u = std::fs::read_to_string(folder.join("Settlers_ Act_1.m3u8")).unwrap();
    assert_eq!(m3u, "#EXTM3U\r\n#PLAYLIST:Settlers: Act/1\r\n#EXTINF:826,Settlers - \"Gabby\" Character creation\r\n08 - Settlers - _Gabby_ Character creation.mp3\r\n");
    a.with_record(|r| r.status = "completed".into());
    m2.write_playlist_file(&pa.key).await.unwrap();
    let m3u = std::fs::read_to_string(folder.join("Settlers_ Act_1.m3u8")).unwrap();
    let lines: Vec<&str> = m3u.split("\r\n").collect();
    assert!(lines[2].starts_with("#EXTINF:927,") && lines[3].starts_with("02 - ") && lines[4].starts_with("#EXTINF:826,") && lines[5].starts_with("08 - "), "{m3u}");
    m2.shutdown().await;
}

#[test]
fn browser_cookies_become_a_netscape_cookie_file_and_unsafe_ones_are_dropped() {
    let list = normalize(&json!([
        { "domain": ".youtube.com", "hostOnly": false, "path": "/", "secure": true, "httpOnly": true, "expires": 1900000000.7, "name": "SID", "value": "abc" },
        { "domain": "www.youtube.com", "hostOnly": true, "path": "/", "secure": false, "httpOnly": false, "expires": 0, "name": "PREF", "value": "f6=4" },
        { "domain": ".evil\tcom", "name": "x", "value": "y" },
        { "domain": ".youtube.com", "name": "bad", "value": "line\nbreak" },
        { "domain": "", "name": "nodomain", "value": "v" },
    ]));
    assert_eq!(list.len(), 2);
    let text = to_netscape(&list);
    let lines: Vec<&str> = text.split('\n').collect();
    assert_eq!(lines[3..5].join("\n"), "#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1900000000\tSID\tabc\nwww.youtube.com\tFALSE\t/\tFALSE\t0\tPREF\tf6=4");
    assert!(normalize(&json!("not a list")).is_empty());
}

#[test]
fn cookies_are_kept_under_a_token_for_an_hour_and_only_a_sign_in_error_asks_for_them() {
    let jar = CookieJar::default();
    assert_eq!(jar.put(&json!([]), ""), "");
    let t = jar.put(&json!([{ "domain": ".instagram.com", "name": "sessionid", "value": "v" }]), "instagram.com");
    assert!(t.len() == 24 && t.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(jar.get(&t).unwrap().1, "instagram.com");
    jar.age(&t, Duration::from_secs(3601));
    assert!(jar.get(&t).is_none());
    assert!(jar.get("nope").is_none());
    for e in [
        "Sign in to confirm your age",
        "Instagram sent an empty media response. use --cookies-from-browser or --cookies for the authentication",
        "This video is private",
        "Join this channel to get access to members-only content",
        "Sign in to confirm you're not a bot",
    ] {
        assert!(needs_sign_in(e), "{e}");
    }
    for e in ["Video unavailable", "Unsupported URL: https://example.com/", "HTTP Error 404: Not Found"] {
        assert!(!needs_sign_in(e), "{e}");
    }
    assert_eq!(
        clean_error("ERROR: [Instagram] C9K: Instagram sent an empty media response. use --cookies-from-browser or --cookies"),
        "The site wants you to sign in before it shows this video."
    );
}

#[test]
fn subtitles_written_ones_by_name_the_videos_own_language_first_plus_its_automatic_captions() {
    let j = json!({
        "language": "en",
        "subtitles": { "fr": [{ "ext": "vtt", "name": "French" }], "en": [{ "ext": "vtt", "name": "English" }], "live_chat": [{ "ext": "json" }], "de": [{ "ext": "vtt", "name": "German" }] },
        "automatic_captions": { "en-orig": [{ "ext": "vtt", "name": "English (Original)" }], "fr": [{ "ext": "vtt", "name": "French" }] },
    });
    let codes: Vec<Value> = subtitle_list(&j).iter().map(|x| x["code"].clone()).collect();
    assert_eq!(codes, [json!("en"), json!("fr"), json!("de")], "en first; no auto English as a written one exists");
    let auto = subtitle_list(&json!({ "language": "en", "automatic_captions": j["automatic_captions"] }));
    assert_eq!(auto, [json!({ "code": "en-orig", "name": "English (auto-generated)", "auto": true })]);
    assert!(subtitle_list(&json!({})).is_empty());
}

#[test]
fn subtitle_and_chapter_options_for_ytdlp() {
    let subs = |langs: &[&str], auto: Value, embed: bool| Subs { langs: langs.iter().map(|s| s.to_string()).collect(), auto, embed };
    assert_eq!(sub_args(Some(&subs(&["fr"], json!(false), true)), "mp4", false, true), ["--write-subs", "--sub-langs", "fr", "--embed-subs"]);
    assert_eq!(sub_args(Some(&subs(&["en-orig"], json!(true), true)), "mp4", false, true), ["--write-auto-subs", "--sub-langs", "en-orig", "--embed-subs"]);
    assert_eq!(
        sub_args(Some(&subs(&["en"], json!("fallback"), false)), "mp4", false, true),
        ["--write-subs", "--write-auto-subs", "--sub-langs", "en", "--convert-subs", "srt"]
    );
    assert_eq!(sub_args(Some(&subs(&["en"], json!(false), true)), "mp4", false, false), ["--write-subs", "--sub-langs", "en"], "no ffmpeg: the site's own file");
    assert!(sub_args(Some(&subs(&["en"], json!(false), true)), "mp3", true, true).is_empty());
    assert!(sub_args(None, "mp4", false, true).is_empty());
    assert!(tag_args("mp4", None).contains(&"--embed-chapters".to_string()));
}

#[tokio::test]
async fn a_video_that_needed_a_sign_in_keeps_its_cookies_in_a_file_until_it_is_removed() {
    let dir = temp_dir("volt-signin-");
    let m = manager(&dir).await;
    let choice = build_choices(&formats(), duration(), true).into_iter().find(|x| x["height"] == 480).unwrap();
    let cookies = normalize(&json!([{ "domain": ".youtube.com", "name": "SID", "value": "abc", "secure": true, "expires": 1900000000 }]));
    let s = m
        .add_video(VideoAddOptions {
            url: "https://www.youtube.com/watch?v=aqz-KE-bpKQ".into(),
            title: "Members video".into(),
            choice: choice.clone(),
            start: Some(false),
            cookies,
            subs: Some(json!({ "langs": ["fr"], "auto": false })),
            ..Default::default()
        })
        .unwrap();
    let id = s["id"].as_str().unwrap().to_string();
    let d = m.video(&id).unwrap().record();
    assert_eq!(PathBuf::from(&d.cookie_file), dir.join("cookies").join(format!("{id}.txt")));
    assert!(std::fs::read_to_string(&d.cookie_file).unwrap().contains(".youtube.com\tTRUE\t/\tTRUE\t1900000000\tSID\tabc"));
    assert_eq!(d.subs, Some(Subs { langs: vec!["fr".into()], auto: json!(false), embed: true }));
    let plain = m.add_video(VideoAddOptions { url: "https://www.youtube.com/watch?v=x".into(), title: "Public".into(), choice: choice.clone(), start: Some(false), ..Default::default() }).unwrap();
    assert_eq!(m.video(plain["id"].as_str().unwrap()).unwrap().record().cookie_file, "");
    let mut audio_choice = choice.clone();
    audio_choice["kind"] = "audio".into();
    audio_choice["ext"] = "m4a".into();
    let audio = m
        .add_video(VideoAddOptions { url: "https://www.youtube.com/watch?v=y".into(), title: "Song".into(), choice: audio_choice, start: Some(false), subs: Some(json!({ "langs": ["fr"] })), ..Default::default() })
        .unwrap();
    assert_eq!(m.video(audio["id"].as_str().unwrap()).unwrap().record().subs, None, "no subtitles on audio");
    m.remove(&[id], false).await;
    assert!(!Path::new(&d.cookie_file).exists());
    m.shutdown().await;
}

#[tokio::test]
async fn a_video_without_ytdlp_fails_with_a_plain_message() {
    let dir = temp_dir("volt-noyt-");
    let m = manager(&dir).await;
    let choice = build_choices(&formats(), duration(), true).into_iter().next().unwrap();
    let s = m.add_video(VideoAddOptions { url: "https://www.youtube.com/watch?v=z".into(), title: "x".into(), choice, ..Default::default() }).unwrap();
    let v = m.video(s["id"].as_str().unwrap()).unwrap();
    assert_eq!(v.status(), "error");
    assert!(v.record().error.unwrap().contains("need yt-dlp"));
    m.shutdown().await;
}
