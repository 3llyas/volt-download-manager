//! Categories and file names (port of src/main/engine/util.js).

use percent_encoding::percent_decode_str;
use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

pub struct Category {
    pub id: &'static str,
    pub name: &'static str,
    pub exts: &'static [&'static str],
}

pub const CATEGORIES: &[Category] = &[
    Category { id: "compressed", name: "Compressed", exts: &["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst", "iso", "cab", "arj", "lzh", "tgz"] },
    Category { id: "documents", name: "Documents", exts: &["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "rtf", "odt", "ods", "epub", "csv", "md"] },
    Category { id: "music", name: "Music", exts: &["mp3", "wav", "flac", "aac", "ogg", "m4a", "wma", "opus", "aif"] },
    Category { id: "programs", name: "Programs", exts: &["exe", "msi", "msix", "appx", "dmg", "pkg", "deb", "rpm", "apk", "appimage", "bat", "jar"] },
    Category { id: "video", name: "Video", exts: &["mp4", "mkv", "avi", "mov", "wmv", "webm", "flv", "m4v", "mpg", "mpeg", "3gp", "ts"] },
    Category { id: "images", name: "Images", exts: &["jpg", "jpeg", "png", "gif", "webp", "bmp", "svg", "tif", "tiff", "heic", "avif", "psd"] },
];

/// The extension of a file name, lower-case, without the dot ("" if none).
pub fn ext_of(filename: &str) -> String {
    Path::new(filename)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

pub fn category_for(filename: &str) -> &'static str {
    let ext = ext_of(filename);
    CATEGORIES
        .iter()
        .find(|c| c.exts.contains(&ext.as_str()))
        .map(|c| c.id)
        .unwrap_or("general")
}

pub fn category_name(id: &str) -> Option<&'static str> {
    CATEGORIES.iter().find(|c| c.id == id).map(|c| c.name)
}

pub(crate) fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

/// Windows-safe file names (also fine on Linux and macOS).
pub fn sanitize_filename(name: &str) -> String {
    static BAD: OnceLock<Regex> = OnceLock::new();
    static TRAIL: OnceLock<Regex> = OnceLock::new();
    static RESERVED: OnceLock<Regex> = OnceLock::new();
    let n = re(&BAD, r#"[\x00-\x1f<>:"/\\|?*]+"#).replace_all(name, "_");
    let n = re(&TRAIL, r"[. ]+$").replace(&n, "");
    let mut n = n.trim().to_string();
    if re(&RESERVED, r"(?i)^(con|prn|aux|nul|com\d|lpt\d)(\..*)?$").is_match(&n) {
        n = format!("_{n}");
    }
    let n: String = n.chars().take(200).collect();
    if n.is_empty() { "download".into() } else { n }
}

pub fn filename_from_content_disposition(cd: Option<&str>) -> Option<String> {
    static STAR: OnceLock<Regex> = OnceLock::new();
    static PLAIN: OnceLock<Regex> = OnceLock::new();
    let cd = cd?;
    if let Some(m) = re(&STAR, r#"(?i)filename\*\s*=\s*([^']*)'[^']*'([^;]+)"#).captures(cd) {
        let raw = m[2].trim().trim_matches('"');
        if let Ok(s) = percent_decode_str(raw).decode_utf8() {
            return Some(s.into_owned());
        }
    }
    if let Some(m) = re(&PLAIN, r#"(?i)filename\s*=\s*("([^"]*)"|[^;]+)"#).captures(cd) {
        let v = m.get(2).or_else(|| m.get(1)).map(|g| g.as_str().trim().to_string());
        return v;
    }
    None
}

pub fn filename_from_url(u: &str) -> Option<String> {
    let url = url::Url::parse(u).ok()?;
    let last = url.path_segments()?.filter(|s| !s.is_empty()).last()?.to_string();
    let decoded = percent_decode_str(&last).decode_utf8().ok()?.into_owned();
    if decoded.is_empty() { None } else { Some(decoded) }
}

/// A short unique id, like the Node version (time in base 36 + random).
pub fn uid() -> String {
    use rand::Rng;
    let now = now_ms() as u64;
    let mut s = to_base36(now);
    let mut rng = rand::thread_rng();
    for _ in 0..6 {
        let d = rng.gen_range(0..36u32);
        s.push(std::char::from_digit(d, 36).unwrap());
    }
    s
}

fn to_base36(mut n: u64) -> String {
    if n == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(std::char::from_digit((n % 36) as u32, 36).unwrap());
        n /= 36;
    }
    out.iter().rev().collect()
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories() {
        assert_eq!(category_for("a.ZIP"), "compressed");
        assert_eq!(category_for("song.mp3"), "music");
        assert_eq!(category_for("noext"), "general");
    }

    #[test]
    fn sanitizes() {
        assert_eq!(sanitize_filename("a<b>:c?.txt"), "a_b_c_.txt");
        assert_eq!(sanitize_filename("name. . "), "name");
        assert_eq!(sanitize_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_filename("   "), "download");
    }

    #[test]
    fn content_disposition() {
        assert_eq!(filename_from_content_disposition(Some(r#"attachment; filename="sample archive.zip""#)).as_deref(), Some("sample archive.zip"));
        assert_eq!(filename_from_content_disposition(Some("attachment; filename*=UTF-8''na%C3%AFve.txt")).as_deref(), Some("naïve.txt"));
        assert_eq!(filename_from_content_disposition(Some("attachment; filename=plain.bin")).as_deref(), Some("plain.bin"));
        assert_eq!(filename_from_content_disposition(None), None);
    }

    #[test]
    fn url_names() {
        assert_eq!(filename_from_url("https://x.test/a/b%20c.iso?x=1").as_deref(), Some("b c.iso"));
        assert_eq!(filename_from_url("https://x.test/"), None);
    }
}
