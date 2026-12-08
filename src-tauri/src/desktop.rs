//! Small decisions the desktop shell makes, kept apart from Tauri so they can be tested.

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len()).filter(|h| h.eq_ignore_ascii_case(prefix)).map(|_| &s[prefix.len()..])
}

/// `^https?://\S+$`, as 0.3 tests it.
fn is_web_url(a: &str) -> bool {
    let rest = strip_prefix_ci(a, "https://").or_else(|| strip_prefix_ci(a, "http://"));
    rest.is_some_and(|r| !r.is_empty()) && !a.chars().any(char::is_whitespace)
}

/// The link in `Volt.exe <url>`, `Volt.exe --add <url>` or `Volt.exe --add=<url>`.
pub fn url_from_argv<S: AsRef<str>>(argv: &[S]) -> Option<String> {
    let args: Vec<&str> = argv.iter().map(AsRef::as_ref).collect();
    if let Some(u) = args.iter().find_map(|a| a.strip_prefix("--add=")).filter(|u| is_web_url(u)) {
        return Some(u.to_string());
    }
    if let Some(i) = args.iter().position(|a| *a == "--add") {
        if let Some(u) = args.get(i + 1).filter(|u| is_web_url(u)) {
            return Some(u.to_string());
        }
    }
    args.into_iter().find(|a| is_web_url(a)).map(str::to_string)
}

/// A torrent handed to Volt on its command line.
#[derive(Debug, PartialEq)]
pub enum TorrentArg {
    Magnet(String),
    /// A .torrent file (opened with Volt from Explorer).
    File(String),
}

fn is_magnet(a: &str) -> bool {
    strip_prefix_ci(a.trim(), "magnet:?").is_some_and(|r| !r.is_empty())
}

/// `Volt.exe "magnet:?xt=…"` or `Volt.exe C:\path\to\file.torrent`.
pub fn torrent_from_argv<S: AsRef<str>>(argv: &[S]) -> Option<TorrentArg> {
    let args: Vec<&str> = argv.iter().skip(1).map(AsRef::as_ref).collect();
    if let Some(m) = args.iter().find(|a| is_magnet(a)) {
        return Some(TorrentArg::Magnet(m.trim().to_string()));
    }
    args.into_iter()
        .find(|a| !a.starts_with('-') && a.len() > 8 && a[a.len() - 8..].eq_ignore_ascii_case(".torrent"))
        .map(|a| TorrentArg::File(a.to_string()))
}

/// Copied text that is one magnet link (the clipboard watcher offers it).
pub fn clipboard_magnet(text: &str) -> Option<String> {
    let t = text.trim();
    (is_magnet(t) && !t.chars().any(char::is_whitespace)).then(|| t.to_string())
}

/// The file extension of a link's path, lower-cased ("" if it has none), as Node's
/// `path.extname(new URL(text).pathname)` gives it.
fn link_extension(link: &str) -> Option<String> {
    let url = url::Url::parse(link).ok()?;
    let name = url.path().rsplit('/').next().unwrap_or("");
    Some(match name.rfind('.') {
        Some(i) if i > 0 => name[i + 1..].to_ascii_lowercase(),
        _ => String::new(),
    })
}

/// Whether copied text is a link the clipboard watcher offers to download: a single web
/// address whose file type is in the capture list (space-separated, as in the settings).
pub fn clipboard_link(text: &str, capture_extensions: &str) -> Option<String> {
    let text = text.trim();
    if !is_web_url(text) {
        return None;
    }
    let ext = link_extension(text)?;
    capture_extensions.split_whitespace().any(|e| e == ext).then(|| text.to_string())
}

/// The tray's tooltip and the taskbar button's progress for what is downloading.
pub struct Activity {
    pub active: usize,
    /// Bytes a second across all active downloads.
    pub speed: f64,
    /// Total size and bytes done of the active downloads whose size is known.
    pub total: i64,
    pub done: i64,
}

/// What the taskbar button shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Taskbar {
    None,
    /// Downloads whose size isn't known.
    Indeterminate,
    Percent(u64),
}

impl Activity {
    pub fn tooltip(&self) -> String {
        if self.active == 0 {
            return "Volt Download Manager".into();
        }
        format!("Volt — {} downloading · {}", self.active, fmt_speed(self.speed))
    }

    pub fn taskbar(&self) -> Taskbar {
        match (self.active, self.total) {
            (0, _) => Taskbar::None,
            (_, t) if t <= 0 => Taskbar::Indeterminate,
            (_, t) => Taskbar::Percent(((self.done.max(0) as f64 / t as f64) * 100.0).floor().clamp(0.0, 100.0) as u64),
        }
    }
}

fn fmt_speed(b: f64) -> String {
    if b > 1_048_576.0 {
        format!("{:.1} MB/s", b / 1_048_576.0)
    } else {
        format!("{} KB/s", (b / 1024.0).round() as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_link_on_the_command_line() {
        assert_eq!(url_from_argv(&["Volt.exe", "https://x.y/a.zip"]).as_deref(), Some("https://x.y/a.zip"));
        assert_eq!(url_from_argv(&["Volt.exe", "--add", "http://x.y/b"]).as_deref(), Some("http://x.y/b"));
        assert_eq!(url_from_argv(&["Volt.exe", "--add=HTTPS://x.y/c"]).as_deref(), Some("HTTPS://x.y/c"));
        // --add wins over another link earlier on the line
        assert_eq!(url_from_argv(&["Volt.exe", "https://first/", "--add", "https://second/"]).as_deref(), Some("https://second/"));
        assert_eq!(url_from_argv(&["Volt.exe", "http://x"]).as_deref(), Some("http://x"));
        assert_eq!(url_from_argv(&["Volt.exe", "https://"]), None);
        assert_eq!(url_from_argv(&["Volt.exe", "--add", "ftp://x.y/c"]), None);
        assert_eq!(url_from_argv(&["Volt.exe", "file:///C:/x.zip", "javascript:alert(1)"]), None);
        assert_eq!(url_from_argv::<&str>(&[]), None);
    }

    #[test]
    fn finds_a_torrent_on_the_command_line() {
        let m = "magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862";
        assert_eq!(torrent_from_argv(&["Volt.exe", m]), Some(TorrentArg::Magnet(m.into())));
        assert_eq!(torrent_from_argv(&["Volt.exe", "C:\\Users\\me\\Downloads\\Ubuntu.TORRENT"]), Some(TorrentArg::File("C:\\Users\\me\\Downloads\\Ubuntu.TORRENT".into())));
        assert_eq!(torrent_from_argv(&["Volt.exe", "https://x.y/a.zip"]), None);
        assert_eq!(torrent_from_argv(&["C:\\x\\a.torrent"]), None, "the first argument is Volt itself");
        assert_eq!(torrent_from_argv(&["Volt.exe", "magnet:?"]), None);
    }

    #[test]
    fn the_clipboard_watcher_offers_magnet_links() {
        assert_eq!(clipboard_magnet("  magnet:?xt=urn:btih:abc&dn=x \n").as_deref(), Some("magnet:?xt=urn:btih:abc&dn=x"));
        assert_eq!(clipboard_magnet("see magnet:?xt=urn:btih:abc"), None);
        assert_eq!(clipboard_magnet("https://x.y/a.torrent"), None);
    }

    #[test]
    fn the_clipboard_watcher_takes_only_links_to_listed_file_types() {
        let exts = "zip rar 7z gz mp4";
        assert_eq!(clipboard_link("  https://x.y/files/a.ZIP?x=1#top \n", exts).as_deref(), Some("https://x.y/files/a.ZIP?x=1#top"));
        assert_eq!(clipboard_link("https://x.y/a.tar.gz", exts).as_deref(), Some("https://x.y/a.tar.gz"));
        assert_eq!(clipboard_link("https://x.y/page.html", exts), None);
        assert_eq!(clipboard_link("https://x.y/", exts), None);
        assert_eq!(clipboard_link("https://x.y/.zip", exts), None, "a dot file has no extension");
        assert_eq!(clipboard_link("see https://x.y/a.zip", exts), None);
        assert_eq!(clipboard_link("https://x.y/a.zip https://x.y/b.zip", exts), None);
        assert_eq!(clipboard_link("ftp://x.y/a.zip", exts), None);
    }

    #[test]
    fn tooltip_and_taskbar_progress() {
        let idle = Activity { active: 0, speed: 0.0, total: 0, done: 0 };
        assert_eq!(idle.tooltip(), "Volt Download Manager");
        assert_eq!(idle.taskbar(), Taskbar::None);
        let busy = Activity { active: 2, speed: 3.5 * 1_048_576.0, total: 200, done: 50 };
        assert_eq!(busy.tooltip(), "Volt — 2 downloading · 3.5 MB/s");
        assert_eq!(busy.taskbar(), Taskbar::Percent(25));
        let unknown = Activity { active: 1, speed: 2048.0, total: 0, done: 0 };
        assert_eq!(unknown.tooltip(), "Volt — 1 downloading · 2 KB/s");
        assert_eq!(unknown.taskbar(), Taskbar::Indeterminate);
    }
}
