//! Video pages: yt-dlp and its helpers, reading a page, sign-in cookies and video downloads.
//! Like the engine, nothing here depends on Tauri.

pub mod cookies;
pub mod download;
pub mod pgp;
pub mod tools;
pub mod ytdlp;

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

/// A helper program, without a console window, its output read as UTF-8.
pub fn command(program: &Path, args: &[String]) -> tokio::process::Command {
    let mut c = tokio::process::Command::new(program);
    c.args(args)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    #[cfg(unix)]
    c.process_group(0); // so the whole group can be stopped
    c
}

pub struct Output {
    pub success: bool,
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
}

/// Run a helper to the end (or until `timeout`, when it and its children are stopped).
pub async fn run(program: &Path, args: &[String], timeout: Duration) -> Result<Output, String> {
    let child = command(program, args).spawn().map_err(|e| format!("Couldn't run {}: {e}", program.file_name().unwrap_or_default().to_string_lossy()))?;
    let pid = child.id();
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(o)) => Ok(Output { success: o.status.success(), code: o.status.code().unwrap_or(-1), stdout: o.stdout, stderr: o.stderr, timed_out: false }),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => {
            if let Some(pid) = pid {
                kill_tree(pid);
            }
            Ok(Output { success: false, code: -1, stdout: Vec::new(), stderr: Vec::new(), timed_out: true })
        }
    }
}

/// yt-dlp.exe is a launcher with a child process (and runs ffmpeg), so stop the whole tree.
pub fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/pid", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("kill").args(["-TERM", &format!("-{pid}")]).spawn();
    }
}
