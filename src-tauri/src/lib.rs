//! Volt on Tauri 2: windows, commands and events around the Rust engine.
//!
//! Stages 1 to 4 of the migration (docs/tauri-migration.md): the main and progress windows,
//! regular downloads, the main queue and its scheduler, the browser bridge, the tray, a single
//! instance (`Volt.exe <url>`), the clipboard watcher, taskbar progress and video pages
//! (yt-dlp), and in stage 5 the updater and the browser extension's folder.

pub mod bridge;
pub mod desktop;
pub mod engine;
pub mod torrent;
pub mod updater;
pub mod video;

use bridge::{Bridge, BridgeAdd, BridgeHandler, BridgeVideo};
use desktop::{Activity, Taskbar};
use engine::manager::{AddOptions, InspectOptions, PlaylistAddOptions, TorrentAddOptions, VideoAddOptions};
use engine::{Emitter, Manager, RetryPolicy};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::window::{ProgressBarState, ProgressBarStatus};
use tauri::{AppHandle, Emitter as _, Manager as _, WebviewUrl, WebviewWindow, WebviewWindowBuilder, Wry};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;
use updater::Updater;
use video::cookies::CookieJar;
use video::tools::VideoTools;

type Res<T> = Result<T, String>;

/// Where Volt keeps its data. Release builds use the same folder as the Electron build, so the
/// download list and settings carry over. Debug builds never touch it: they use
/// VOLT_USER_DATA, or a "(Tauri dev)" folder beside it.
fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("VOLT_USER_DATA") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    let base = dirs::data_dir().unwrap_or_else(std::env::temp_dir);
    if cfg!(debug_assertions) {
        base.join("Volt Download Manager (Tauri dev)")
    } else {
        base.join("Volt Download Manager")
    }
}

/// Volt was called Strata up to 0.2.0 and kept its data in %APPDATA%\Strata. On the first start
/// without a Volt store, copy Strata's download list, settings and video helpers across (as 0.3
/// does). The old folder is left alone; uninstalling Strata removes it.
fn migrate_from_strata(to: &std::path::Path) {
    let Some(from) = dirs::data_dir().map(|d| d.join("Strata")) else { return };
    if to.join("volt-store.json").exists() || !from.join("strata-store.json").is_file() {
        return;
    }
    let copy = || -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        std::fs::copy(from.join("strata-store.json"), to.join("volt-store.json"))?;
        for dir in ["tools", "cookies"] {
            if from.join(dir).is_dir() {
                copy_dir(&from.join(dir), &to.join(dir))?;
            }
        }
        Ok(())
    };
    if let Err(e) = copy() {
        eprintln!("Could not copy data from Strata: {e}");
    }
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

const TRAY: &str = "volt";

/// The desktop shell's own state, beside the engine's.
#[derive(Default)]
struct Ui {
    /// Dialogs for the main window (add a link, a batch, a video), held until its page listens.
    prompts: Mutex<Prompts>,
    bridge: tokio::sync::Mutex<Option<Bridge>>,
    /// The port the bridge listens on, 0 if it isn't running.
    bridge_port: AtomicU16,
    speed_item: Mutex<Option<CheckMenuItem<Wry>>>,
    tooltip: Mutex<String>,
    taskbar: Mutex<Option<Taskbar>>,
    #[cfg(windows)]
    awake: Mutex<Option<awake::KeepAwake>>,
    /// Site cookies the extension sent with a video, by token (the renderer only sees tokens).
    cookies: CookieJar,
}

#[derive(Default)]
struct Prompts {
    ready: bool,
    pending: Vec<(String, Value)>,
}

struct AppEmitter(AppHandle);

impl Emitter for AppEmitter {
    fn emit(&self, event: &str, payload: Value) {
        match event {
            "completed" => on_completed(&self.0, &payload),
            "failed" => on_failed(&self.0, &payload),
            "queue-finished" => on_queue_finished(&self.0, payload.as_str().unwrap_or("nothing")),
            "updates" => {
                let _ = self.0.emit(event, payload);
                refresh_status(&self.0);
            }
            "settings" => {
                sync_tray_menu(&self.0, &payload);
                let _ = self.0.emit(event, payload);
            }
            _ => {
                let _ = self.0.emit(event, payload);
            }
        }
    }
}

fn setting(app: &AppHandle, key: &str) -> Value {
    app.try_state::<Arc<Manager>>().map(|m| m.settings()[key].clone()).unwrap_or(Value::Null)
}

fn setting_bool(app: &AppHandle, key: &str, default: bool) -> bool {
    setting(app, key).as_bool().unwrap_or(default)
}

fn on_completed(app: &AppHandle, item: &Value) {
    let _ = app.emit("updates", json!([item]));
    refresh_status(app);
    let id = item["id"].as_str().unwrap_or_default();
    if let Some(w) = app.get_webview_window(&progress_label(id)) {
        if setting_bool(app, "showCompleteDialog", true) {
            let _ = w.show();
        } else {
            let _ = w.close();
        }
    }
    let _ = app
        .notification()
        .builder()
        .title("Download complete")
        .body(item["filename"].as_str().unwrap_or_default())
        .show();
}

fn on_failed(app: &AppHandle, payload: &Value) {
    let item = &payload["item"];
    let _ = app.emit("updates", json!([item]));
    refresh_status(app);
    let id = item["id"].as_str().unwrap_or_default();
    if app.get_webview_window(&progress_label(id)).is_none() {
        let body = format!("{}: {}", item["filename"].as_str().unwrap_or_default(), payload["error"].as_str().unwrap_or_default());
        let _ = app.notification().builder().title("Download failed").body(body).show();
    }
}

/// The scheduler's "when the queue is done" choice.
fn on_queue_finished(app: &AppHandle, when_done: &str) {
    match when_done {
        "exit" => quit(app),
        "shutdown" => {
            // a minute's grace, as in 0.3: `shutdown /a` cancels it
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                let _ = std::process::Command::new("shutdown").args(["/s", "/t", "60"]).creation_flags(CREATE_NO_WINDOW).spawn();
            }
            // Volt stays open (as in 0.3), so cancelling the shutdown leaves it running; save now.
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = app.state::<Arc<Manager>>().save_now().await;
            });
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------- windows

fn progress_label(id: &str) -> String {
    // window labels allow letters, digits, - / : _
    let safe: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    format!("progress-{safe}")
}

fn renderer_url(query: &str) -> WebviewUrl {
    WebviewUrl::App(format!("src/renderer/index.html?{query}").into())
}

fn create_main(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    WebviewWindowBuilder::new(app, "main", renderer_url("view=main&platform=win32"))
        .title("Volt Download Manager")
        .inner_size(1180.0, 720.0)
        .min_inner_size(820.0, 480.0)
        .decorations(false)
        .shadow(true)
        .visible(true)
        .build()
}

fn show_main_window(app: &AppHandle) {
    let w = match app.get_webview_window("main") {
        Some(w) => w,
        None => match create_main(app) {
            Ok(w) => w,
            Err(e) => return eprintln!("Could not open the main window: {e}"),
        },
    };
    let _ = w.unminimize();
    let _ = w.show();
    let _ = w.set_focus();
}

fn show_progress_window(app: &AppHandle, id: &str, force: bool) {
    if !force && !setting_bool(app, "showProgressDialog", true) {
        return;
    }
    let label = progress_label(id);
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let url = renderer_url(&format!("view=progress&id={id}&platform=win32"));
    if let Err(e) = WebviewWindowBuilder::new(app, label, url)
        .title("Volt Download Manager")
        .inner_size(600.0, 560.0)
        .min_inner_size(500.0, 180.0)
        .maximizable(false)
        .decorations(false)
        .shadow(true)
        .build()
    {
        eprintln!("Could not open the progress window: {e}");
    }
}

/// Opens a dialog in the main window: `prompt-add` (one link, or the Add URL dialog when it has
/// none), `prompt-batch` or `prompt-video`. Until the window's page listens, it waits.
fn prompt(app: &AppHandle, event: &str, payload: Value) {
    show_main_window(app);
    let ui = app.state::<Ui>();
    let mut p = ui.prompts.lock().unwrap();
    if p.ready {
        let _ = app.emit_to("main", event, payload);
    } else {
        p.pending.push((event.to_string(), payload));
    }
}

/// Open the torrent dialog for a magnet link or .torrent file on the command line. False if
/// there is none.
fn prompt_torrent_from_argv(app: &AppHandle, argv: &[String]) -> bool {
    match desktop::torrent_from_argv(argv) {
        Some(desktop::TorrentArg::Magnet(m)) => prompt(app, "prompt-torrent", json!({ "magnet": m })),
        Some(desktop::TorrentArg::File(p)) => prompt(app, "prompt-torrent", json!({ "path": p })),
        None => return false,
    }
    true
}

// ---------------------------------------------------------------------- tray and status

fn create_tray(app: &AppHandle) -> tauri::Result<()> {
    let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
    let speed = CheckMenuItem::with_id(app, "speed", "Speed limiter", true, setting_bool(app, "speedLimitEnabled", false), None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &item("open", "Open Volt Download Manager")?,
            &item("add", "Add URL…")?,
            &PredefinedMenuItem::separator(app)?,
            &item("start-queue", "Start queue")?,
            &item("stop-all", "Stop all downloads")?,
            &speed,
            &PredefinedMenuItem::separator(app)?,
            &item("exit", "Exit")?,
        ],
    )?;
    TrayIconBuilder::with_id(TRAY)
        .icon(Image::from_bytes(include_bytes!("../../assets/tray.png"))?)
        .tooltip("Volt Download Manager")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            let app = app.clone();
            let id = event.id().as_ref().to_string();
            // off the event loop: these may open a window
            tauri::async_runtime::spawn(async move {
                let m = app.state::<Arc<Manager>>();
                match id.as_str() {
                    "open" => show_main_window(&app),
                    "add" => prompt(&app, "prompt-add", json!({})),
                    "start-queue" => m.start_queue(),
                    "stop-all" => m.pause_all(),
                    "speed" => {
                        // from the setting, not the menu's own tick, which Windows has already flipped
                        let on = !setting_bool(&app, "speedLimitEnabled", false);
                        m.set_settings(&json!({ "speedLimitEnabled": on }));
                    }
                    "exit" => quit(&app),
                    _ => {}
                }
            });
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                let app = tray.app_handle().clone();
                tauri::async_runtime::spawn(async move { show_main_window(&app) });
            }
        })
        .build(app)?;
    *app.state::<Ui>().speed_item.lock().unwrap() = Some(speed);
    Ok(())
}

fn sync_tray_menu(app: &AppHandle, settings: &Value) {
    if let Some(ui) = app.try_state::<Ui>() {
        if let Some(item) = ui.speed_item.lock().unwrap().as_ref() {
            let _ = item.set_checked(settings["speedLimitEnabled"].as_bool().unwrap_or(false));
        }
    }
}

/// The tray's tooltip, the taskbar button's progress, and keeping Windows awake while
/// something downloads.
fn refresh_status(app: &AppHandle) {
    let (Some(m), Some(ui)) = (app.try_state::<Arc<Manager>>(), app.try_state::<Ui>()) else { return };
    let (active, speed, total, done) = m.activity();
    let a = Activity { active, speed, total, done };

    let tip = a.tooltip();
    let mut last_tip = ui.tooltip.lock().unwrap();
    if *last_tip != tip {
        if let Some(tray) = app.tray_by_id(TRAY) {
            let _ = tray.set_tooltip(Some(&tip));
        }
        *last_tip = tip;
    }

    let bar = a.taskbar();
    let mut last_bar = ui.taskbar.lock().unwrap();
    if *last_bar != Some(bar) {
        if let Some(w) = app.get_webview_window("main") {
            let (status, progress) = match bar {
                Taskbar::None => (ProgressBarStatus::None, None),
                Taskbar::Indeterminate => (ProgressBarStatus::Indeterminate, None),
                Taskbar::Percent(p) => (ProgressBarStatus::Normal, Some(p)),
            };
            let _ = w.set_progress_bar(ProgressBarState { status: Some(status), progress });
        }
        *last_bar = Some(bar);
    }

    #[cfg(windows)]
    {
        let mut awake = ui.awake.lock().unwrap();
        if active > 0 && awake.is_none() {
            *awake = awake::KeepAwake::start();
        } else if active == 0 {
            *awake = None;
        }
    }
}

#[cfg(windows)]
mod awake {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Power::{PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest};
    use windows_sys::Win32::System::Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0};

    /// Keeps Windows from sleeping while it lives, as 0.3's `powerSaveBlocker` did.
    pub struct KeepAwake(HANDLE);

    // The handle is a kernel object, usable from any thread.
    unsafe impl Send for KeepAwake {}

    impl KeepAwake {
        pub fn start() -> Option<KeepAwake> {
            let mut reason: Vec<u16> = "Volt is downloading".encode_utf16().chain(Some(0)).collect();
            let ctx = REASON_CONTEXT {
                Version: 0, // POWER_REQUEST_CONTEXT_VERSION
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 { SimpleReasonString: reason.as_mut_ptr() },
            };
            unsafe {
                let h = PowerCreateRequest(&ctx);
                if h.is_null() || h == INVALID_HANDLE_VALUE {
                    return None;
                }
                if PowerSetRequest(h, PowerRequestSystemRequired) == 0 {
                    CloseHandle(h);
                    return None;
                }
                Some(KeepAwake(h))
            }
        }
    }

    impl Drop for KeepAwake {
        fn drop(&mut self) {
            unsafe {
                PowerClearRequest(self.0, PowerRequestSystemRequired);
                CloseHandle(self.0);
            }
        }
    }
}

// ---------------------------------------------------------------------- browser bridge

struct AppBridge(AppHandle);

impl BridgeHandler for AppBridge {
    fn ping(&self) -> Value {
        json!({ "app": "volt", "version": self.0.package_info().version.to_string(), "extensions": setting(&self.0, "captureExtensions") })
    }

    fn add(&self, item: BridgeAdd) {
        let app = &self.0;
        if setting_bool(app, "showFileInfoDialog", true) {
            let mut v = serde_json::to_value(&item).unwrap_or_default();
            v["source"] = "browser".into();
            return prompt(app, "prompt-add", v);
        }
        let opts = AddOptions {
            url: item.url,
            referrer: item.referrer,
            cookies: item.cookies,
            user_agent: item.user_agent,
            filename: item.filename,
            start: Some(true),
            ..Default::default()
        };
        match app.state::<Arc<Manager>>().add(opts) {
            Ok(s) => show_progress_window(app, s["id"].as_str().unwrap_or_default(), false),
            Err(e) => eprintln!("Could not add the browser's download: {e}"),
        }
    }

    fn batch(&self, urls: Vec<String>) {
        prompt(&self.0, "prompt-batch", json!(urls));
    }

    fn video(&self, video: BridgeVideo) {
        let mut payload = json!({ "url": video.url, "title": video.title, "media": video.media });
        // the renderer only gets a token for the cookies, never the cookies themselves
        if !video.cookies.is_empty() {
            let token = self.0.state::<Ui>().cookies.put(&Value::Array(video.cookies), &site_of(&video.url));
            if !token.is_empty() {
                payload["cookieToken"] = token.into();
            }
        }
        prompt(&self.0, "prompt-video", payload);
    }
}

fn bridge_port_setting(app: &AppHandle) -> u16 {
    let v = setting(app, "browserPort");
    let port = v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).unwrap_or(6830);
    u16::try_from(port).ok().filter(|p| *p != 0).unwrap_or(6830)
}

/// (Re)starts the bridge on the port in the settings.
async fn restart_bridge(app: AppHandle) {
    let ui = app.state::<Ui>();
    let mut slot = ui.bridge.lock().await;
    if let Some(old) = slot.take() {
        old.close().await;
    }
    ui.bridge_port.store(0, Ordering::Relaxed);
    let port = bridge_port_setting(&app);
    match Bridge::start(port, Arc::new(AppBridge(app.clone()))).await {
        Ok(b) => {
            ui.bridge_port.store(b.port, Ordering::Relaxed);
            *slot = Some(b);
        }
        Err(e) => eprintln!("Browser bridge failed on port {port}: {e}"),
    }
}

// ---------------------------------------------------------------------- clipboard watcher

/// Every 1.5 seconds, while "watch the clipboard" is on: a newly copied link to a file type in
/// the capture list opens the add dialog.
async fn watch_clipboard(app: AppHandle) {
    let mut last = String::new();
    let mut tick = tokio::time::interval(Duration::from_millis(1500));
    loop {
        tick.tick().await;
        if !setting_bool(&app, "clipboardMonitor", false) {
            continue;
        }
        let text = app.clipboard().read_text().unwrap_or_default().trim().to_string();
        if text == last {
            continue;
        }
        last = text;
        if let Some(magnet) = desktop::clipboard_magnet(&last) {
            prompt(&app, "prompt-torrent", json!({ "magnet": magnet, "source": "clipboard" }));
            continue;
        }
        let exts = setting(&app, "captureExtensions");
        if let Some(url) = desktop::clipboard_link(&last, exts.as_str().unwrap_or("")) {
            prompt(&app, "prompt-add", json!({ "url": url, "source": "clipboard" }));
        }
    }
}

// ---------------------------------------------------------------------- commands

type M<'a> = tauri::State<'a, Arc<Manager>>;

#[tauri::command]
fn list(m: M) -> Vec<Value> {
    m.list()
}

#[tauri::command]
fn settings(m: M) -> Value {
    m.settings()
}

#[tauri::command]
fn set_settings(app: AppHandle, m: M, patch: Value) -> Value {
    let s = m.set_settings(&patch);
    if let Some(on) = patch.get("autoUpdate").and_then(Value::as_bool) {
        app.state::<Arc<Updater>>().set_auto(&app, on);
    }
    if patch.get("browserPort").is_some() {
        tauri::async_runtime::spawn(restart_bridge(app));
    }
    s
}

#[tauri::command]
async fn inspect(m: M<'_>, opts: InspectOptions) -> Res<Value> {
    m.inspect(opts).await
}

// Commands that open a window are async: building a window inside a synchronous command
// deadlocks on Windows.
#[tauri::command]
async fn add(app: AppHandle, m: M<'_>, opts: Value) -> Res<Value> {
    let start = opts.get("start").and_then(Value::as_bool) != Some(false);
    let queue = opts.get("queue").and_then(Value::as_bool) == Some(true);
    let quiet = opts.get("quiet").and_then(Value::as_bool) == Some(true);
    let o: AddOptions = serde_json::from_value(opts).map_err(|e| e.to_string())?;
    let s = m.add(o)?;
    if start && !queue && !quiet {
        show_progress_window(&app, s["id"].as_str().unwrap_or_default(), false);
    }
    Ok(s)
}

#[tauri::command]
async fn start(app: AppHandle, m: M<'_>, ids: Vec<String>) -> Res<()> {
    m.start(&ids)?;
    if ids.len() == 1 {
        show_progress_window(&app, &ids[0], false);
    }
    Ok(())
}

#[tauri::command]
fn pause(m: M, ids: Vec<String>) {
    m.pause(&ids)
}

#[tauri::command]
fn pause_all(m: M) {
    m.pause_all()
}

#[tauri::command]
async fn remove(app: AppHandle, m: M<'_>, ids: Vec<String>, opts: Option<Value>) -> Res<()> {
    let delete_file = opts.as_ref().and_then(|o| o.get("deleteFile")).and_then(Value::as_bool).unwrap_or(false);
    m.remove(&ids, delete_file).await;
    for id in &ids {
        if let Some(w) = app.get_webview_window(&progress_label(id)) {
            let _ = w.close();
        }
    }
    Ok(())
}

#[tauri::command]
async fn remove_completed(m: M<'_>) -> Res<Vec<String>> {
    Ok(m.remove_completed().await)
}

#[tauri::command]
fn update(m: M, id: String, patch: Value) -> Res<()> {
    m.update(&id, &patch)
}

#[tauri::command]
async fn rename(m: M<'_>, id: String, name: String) -> Res<()> {
    m.rename(&id, &name).await
}

#[tauri::command]
async fn refresh_address(m: M<'_>, id: String, url: String) -> Res<()> {
    m.refresh_address(&id, url).await
}

#[tauri::command]
async fn redownload(app: AppHandle, m: M<'_>, id: String) -> Res<Value> {
    let s = m.redownload(&id)?;
    show_progress_window(&app, s["id"].as_str().unwrap_or_default(), false);
    Ok(s)
}

#[tauri::command]
fn queue_state(m: M) -> Value {
    m.queue_state()
}

#[tauri::command]
fn set_queued(m: M, ids: Vec<String>, queued: bool) {
    m.set_queued(&ids, queued)
}

#[tauri::command]
fn start_queue(m: M) {
    m.start_queue()
}

#[tauri::command]
fn stop_queue(m: M) {
    m.stop_queue()
}

#[tauri::command]
fn open_file(app: AppHandle, m: M, id: String) -> Res<()> {
    let Some((file, dir, completed)) = m.paths(&id) else { return Ok(()) };
    let target = if completed { file } else { dir };
    app.opener().open_path(target.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn open_folder(app: AppHandle, m: M, id: String) -> Res<()> {
    let Some((file, dir, completed)) = m.paths(&id) else { return Ok(()) };
    if completed && file.exists() {
        app.opener().reveal_item_in_dir(file).map_err(|e| e.to_string())
    } else {
        app.opener().open_path(dir.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
    }
}

#[tauri::command]
async fn choose_folder(window: WebviewWindow, def: Option<String>) -> Res<Option<String>> {
    let mut dialog = window.dialog().file().set_parent(&window);
    if let Some(d) = def.filter(|d| !d.is_empty()) {
        dialog = dialog.set_directory(d);
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    dialog.pick_folder(move |p| {
        let _ = tx.send(p);
    });
    let picked = rx.await.map_err(|e| e.to_string())?;
    Ok(picked.and_then(|p| p.into_path().ok()).map(|p| p.to_string_lossy().into_owned()))
}

/// Free and total space of the drive a folder is on (the folder need not exist yet).
#[tauri::command]
fn disk_info(m: M, dir: Option<String>) -> Option<Value> {
    let start = dir.filter(|d| !d.is_empty()).unwrap_or_else(|| m.folder_for("general"));
    let mut p = PathBuf::from(start);
    loop {
        if p.exists() {
            let free = fs4::available_space(&p).ok()?;
            let total = fs4::total_space(&p).ok()?;
            let root = p.ancestors().last().map(|r| r.to_string_lossy().into_owned()).unwrap_or_default();
            return Some(json!({ "free": free, "total": total, "root": root }));
        }
        if !p.pop() {
            return None;
        }
    }
}

// ---------------------------------------------------------------------- video pages

type T<'a> = tauri::State<'a, Arc<VideoTools>>;

/// A site's name for messages: its host without "www.".
fn site_of(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string())).unwrap_or_default()
}

#[tauri::command]
async fn video_tools(t: T<'_>, fresh: Option<bool>) -> Res<Value> {
    Ok(t.status(fresh.unwrap_or(false)).await)
}

#[tauri::command]
async fn video_install(t: T<'_>, which: Option<Vec<String>>) -> Res<Value> {
    let which = which.unwrap_or_else(|| vec!["ytdlp".into(), "ffmpeg".into()]);
    t.install(&which).await
}

/// A video's thumbnail as a data: URL (the page only loads local images), or "" if it can't be
/// had quickly.
async fn thumbnail_data(url: &str) -> String {
    use base64::Engine as _;
    if !url.to_ascii_lowercase().starts_with("https://") {
        return String::new();
    }
    let fetch = async {
        let r = engine::http::client().get(url).timeout(Duration::from_secs(6)).send().await.ok()?;
        let kind = r.headers().get("content-type")?.to_str().ok()?.split(';').next()?.trim().to_ascii_lowercase();
        let ok = ["image/jpeg", "image/png", "image/webp", "image/gif", "image/avif"].contains(&kind.as_str());
        if !r.status().is_success() || !ok {
            return None;
        }
        let bytes = r.bytes().await.ok()?;
        (bytes.len() <= 3 * 1024 * 1024).then(|| format!("data:{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes)))
    };
    fetch.await.unwrap_or_default()
}

/// What a video page offers. It is read first as a visitor (signed-in requests can get fewer
/// formats from some sites); if the site wants a sign-in and the browser sent its cookies with
/// the page, it is read again with them.
#[tauri::command]
async fn video_info(app: AppHandle, m: M<'_>, t: T<'_>, url: String, cookie_token: Option<String>) -> Res<Value> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("Enter an address that starts with http:// or https://".into());
    }
    let st = t.status(false).await;
    if st["ytdlp"]["installed"] != true {
        return Err("yt-dlp is not installed yet.".into());
    }
    let has_ffmpeg = st["ffmpeg"]["installed"] == true;
    let tools = m.tools();
    let mut info = match video::ytdlp::probe(&tools, &url, has_ffmpeg, None).await {
        Ok(i) => i,
        Err(err) => {
            let jar = cookie_token.filter(|_| err.needs_sign_in).and_then(|tok| app.state::<Ui>().cookies.get(&tok));
            let Some((cookies, host)) = jar else {
                return Err(if err.needs_sign_in {
                    format!("{} If you can watch it in your browser, send it from there with the Download video button so Volt can use your sign-in.", err.message)
                } else {
                    err.message
                });
            };
            let mut nonce = [0u8; 6];
            rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut nonce);
            let file = m.cookie_dir().join(format!("probe-{}.txt", nonce.iter().map(|b| format!("{b:02x}")).collect::<String>()));
            video::cookies::write_cookie_file(&file, &cookies).map_err(|e| e.to_string())?;
            let again = video::ytdlp::probe(&tools, &url, has_ffmpeg, Some(&file)).await;
            let _ = tokio::fs::remove_file(&file).await;
            let mut info = again.map_err(|e| {
                let refused = e.needs_sign_in || regex::Regex::new(r"(?i)\b(401|403)\b|unauthori[sz]ed|forbidden").unwrap().is_match(&e.message);
                if refused {
                    let to = if host.is_empty() { String::new() } else { format!(" to {host}") };
                    format!("The site didn't accept your browser's sign-in{to}. Check that you're signed in and can play the video in your browser, then send it again.")
                } else {
                    e.message
                }
            })?;
            info["signedIn"] = if host.is_empty() { true.into() } else { host.into() };
            info
        }
    };
    let thumb = info["thumbnail"].as_str().unwrap_or_default().to_string();
    info["thumbnail"] = thumbnail_data(&thumb).await.into();
    Ok(info)
}

/// A video found only through the browser's sign-in keeps those cookies for its download.
fn sign_in(app: &AppHandle, opts: &Value) -> Vec<video::cookies::Cookie> {
    let signed_in = opts.get("signedIn").is_some_and(|v| !v.is_null() && *v != false && *v != "");
    let token = opts.get("cookieToken").and_then(Value::as_str).unwrap_or_default();
    if !signed_in || token.is_empty() {
        return Vec::new();
    }
    app.state::<Ui>().cookies.get(token).map(|c| c.0).unwrap_or_default()
}

#[tauri::command]
async fn video_add(app: AppHandle, m: M<'_>, opts: Value) -> Res<Value> {
    let start = opts.get("start").and_then(Value::as_bool) != Some(false);
    let queue = opts.get("queue").and_then(Value::as_bool) == Some(true);
    let mut o: VideoAddOptions = serde_json::from_value(opts.clone()).map_err(|e| e.to_string())?;
    o.cookies = sign_in(&app, &opts);
    let s = m.add_video(o)?;
    if start && !queue {
        show_progress_window(&app, s["id"].as_str().unwrap_or_default(), false);
    }
    Ok(s)
}

#[tauri::command]
async fn video_add_playlist(app: AppHandle, m: M<'_>, opts: Value) -> Res<Vec<Value>> {
    let mut o: PlaylistAddOptions = serde_json::from_value(opts.clone()).map_err(|e| e.to_string())?;
    o.cookies = sign_in(&app, &opts);
    m.add_video_playlist(o).await
}

// ---------------------------------------------------------------------- torrents

/// A torrent's name and files, for the torrent dialog: `{ magnet }`, `{ url }` (a .torrent on
/// the web) or `{ path }` (a .torrent on disk). A magnet link has to find peers first.
#[tauri::command]
async fn torrent_info(m: M<'_>, opts: torrent::InfoOptions) -> Res<Value> {
    let mut v = torrent::info(m.data_dir(), &m.settings(), opts).await?;
    let category = v["category"].as_str().unwrap_or("general").to_string();
    v["dir"] = m.folder_for(&category).into();
    Ok(v)
}

#[tauri::command]
async fn torrent_add(app: AppHandle, m: M<'_>, opts: TorrentAddOptions) -> Res<Value> {
    let show = opts.start != Some(false) && !opts.queue;
    let s = m.add_torrent(opts).await?;
    if show {
        show_progress_window(&app, s["id"].as_str().unwrap_or_default(), false);
    }
    Ok(s)
}

#[tauri::command]
async fn choose_torrent_file(window: WebviewWindow) -> Res<Option<String>> {
    let dialog = window.dialog().file().set_parent(&window).add_filter("Torrent files", &["torrent"]);
    let (tx, rx) = tokio::sync::oneshot::channel();
    dialog.pick_file(move |p| {
        let _ = tx.send(p);
    });
    let picked = rx.await.map_err(|e| e.to_string())?;
    Ok(picked.and_then(|p| p.into_path().ok()).map(|p| p.to_string_lossy().into_owned()))
}

#[tauri::command]
async fn show_progress(app: AppHandle, id: String) {
    show_progress_window(&app, &id, true)
}

#[tauri::command]
async fn show_main(app: AppHandle) {
    show_main_window(&app)
}

/// The main window's page listens for dialogs now: send it any that waited.
#[tauri::command]
fn main_ready(app: AppHandle, window: WebviewWindow) {
    if window.label() != "main" {
        return;
    }
    let ui = app.state::<Ui>();
    let mut p = ui.prompts.lock().unwrap();
    p.ready = true;
    for (event, payload) in p.pending.drain(..) {
        let _ = app.emit_to("main", &event, payload);
    }
}

#[tauri::command]
fn clipboard(app: AppHandle) -> String {
    app.clipboard().read_text().unwrap_or_default()
}

#[tauri::command]
fn copy(app: AppHandle, text: String) -> Res<()> {
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}

#[tauri::command]
fn open_external(app: AppHandle, url: String) -> Res<()> {
    if url.starts_with("http://") || url.starts_with("https://") {
        app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn info(app: AppHandle, m: M) -> Value {
    let theme = m.settings().get("theme").and_then(Value::as_str).unwrap_or("system").to_string();
    let system_dark = app
        .get_webview_window("main")
        .and_then(|w| w.theme().ok())
        .is_some_and(|t| t == tauri::Theme::Dark);
    let dark = theme == "dark" || (theme == "system" && system_dark);
    let port = app.state::<Ui>().bridge_port.load(Ordering::Relaxed);
    let bridge_port = if port == 0 { Value::Null } else { port.into() };
    json!({ "version": app.package_info().version.to_string(), "platform": "win32", "dark": dark, "bridgePort": bridge_port, "tauri": true })
}

#[tauri::command]
fn update_state(u: tauri::State<Arc<Updater>>) -> Value {
    u.state()
}

#[tauri::command]
async fn update_check(app: AppHandle, u: tauri::State<'_, Arc<Updater>>) -> Res<Value> {
    Ok(u.inner().clone().check(&app).await)
}

/// Pause and save everything, then run the downloaded installer, which starts Volt again; the
/// downloads that were running carry on after the restart.
#[tauri::command]
async fn update_install(app: AppHandle, u: tauri::State<'_, Arc<Updater>>) -> Res<()> {
    if !u.is_ready() {
        return Err("No update is ready to install yet.".into());
    }
    let running = wind_down(&app).await;
    let _ = std::fs::write(resume_file(), serde_json::to_vec(&running).unwrap_or_default());
    app.remove_tray_by_id(TRAY);
    if let Err(e) = u.install(&app, true) {
        // the installer didn't start: carry on as before
        let _ = std::fs::remove_file(resume_file());
        tauri::async_runtime::spawn(restart_bridge(app.clone()));
        let _ = create_tray(&app);
        let _ = app.state::<Arc<Manager>>().start(&running);
        return Err(e);
    }
    Ok(())
}

/// Downloads to start again once an update has restarted Volt.
fn resume_file() -> PathBuf {
    data_dir().join("resume-after-update.json")
}

fn resume_after_update(m: &Manager) {
    let file = resume_file();
    let Ok(text) = std::fs::read(&file) else { return };
    let _ = std::fs::remove_file(&file);
    let ids: Vec<String> = serde_json::from_slice(&text).unwrap_or_default();
    for id in ids {
        let _ = m.start(&[id]);
    }
}

/// The browser extension's folder, for "Load unpacked". After an upgrade from 0.3 the installer
/// keeps the extension where 0.3 had it, since Chrome remembers that path, and names that 0.3
/// folder in legacy-extension.txt (src-tauri/nsis/hooks.nsh).
fn extension_dir(app: &AppHandle) -> PathBuf {
    if cfg!(debug_assertions) {
        return PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("extension");
    }
    let res = app.path().resource_dir().unwrap_or_default();
    if let Ok(old) = std::fs::read_to_string(res.join("legacy-extension.txt")) {
        let kept = PathBuf::from(old.trim()).join("resources").join("app.asar.unpacked").join("extension");
        if kept.join("manifest.json").is_file() {
            return kept;
        }
    }
    res.join("extension")
}

#[tauri::command]
fn open_extension_folder(app: AppHandle) -> Res<()> {
    let dir = extension_dir(&app);
    app.opener().open_path(dir.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn win(app: AppHandle, window: WebviewWindow, action: String) {
    match action.as_str() {
        "close" => {
            let _ = window.close();
        }
        "minimize" => {
            let _ = window.minimize();
        }
        "maximize" => {
            if window.is_maximized().unwrap_or(false) {
                let _ = window.unmaximize();
            } else {
                let _ = window.maximize();
            }
        }
        "quit" => quit(&app),
        _ => {}
    }
}

#[tauri::command]
fn set_title(window: WebviewWindow, title: String) {
    let _ = window.set_title(&title);
}

#[tauri::command]
fn fit_height(window: WebviewWindow, px: f64) {
    if window.label() == "main" || !px.is_finite() {
        return;
    }
    let scale = window.scale_factor().unwrap_or(1.0);
    if let Ok(size) = window.inner_size() {
        let width = size.width as f64 / scale;
        let height = px.round().clamp(180.0, 900.0);
        let _ = window.set_size(tauri::LogicalSize::new(width, height));
    }
}

/// Stop the bridge, pause what is running and save. Returns the downloads that were running.
async fn wind_down(app: &AppHandle) -> Vec<String> {
    let ui = app.state::<Ui>();
    if let Some(b) = ui.bridge.lock().await.take() {
        b.close().await;
    }
    let m = app.state::<Arc<Manager>>();
    let running = m.active_ids();
    m.shutdown().await;
    #[cfg(windows)]
    ui.awake.lock().unwrap().take();
    running
}

/// Wind down, then exit; an update that has downloaded installs now (as in 0.3), without
/// starting Volt again.
fn quit(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        wind_down(&app).await;
        let u = app.state::<Arc<Updater>>();
        if u.is_ready() {
            app.remove_tray_by_id(TRAY);
            let _ = u.install(&app, false);
        }
        app.exit(0);
    });
}

// ---------------------------------------------------------------------- app

pub fn run() {
    tauri::Builder::default()
        // First: a second Volt.exe hands its command line to this one and exits.
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if !prompt_torrent_from_argv(&app, &argv) {
                    match desktop::url_from_argv(&argv) {
                        Some(url) => prompt(&app, "prompt-add", json!({ "url": url })),
                        None => show_main_window(&app),
                    }
                }
            });
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let handle = app.handle().clone();
            app.manage(Ui::default());
            let home = dirs::home_dir().unwrap_or_else(std::env::temp_dir);
            if !cfg!(debug_assertions) {
                migrate_from_strata(&data_dir());
            }
            let store = data_dir().join("volt-store.json");
            let manager = tauri::async_runtime::block_on(Manager::load(
                store,
                &home,
                Arc::new(AppEmitter(handle.clone())),
                RetryPolicy::default(),
            ));
            let tools_dir = manager.tools().dir;
            let resume = manager.clone();
            tauri::async_runtime::spawn(async move { resume_after_update(&resume) });
            let updater = Updater::new(&handle);
            updater.set_auto(&handle, manager.settings()["autoUpdate"].as_bool() != Some(false));
            app.manage(updater);
            app.manage(manager);
            let progress_app = handle.clone();
            app.manage(Arc::new(VideoTools::new(tools_dir, move |p| {
                let _ = progress_app.emit("video-tools", p);
            })));
            create_main(&handle)?;
            if let Err(e) = create_tray(&handle) {
                eprintln!("Could not add the tray icon: {e}");
            }
            tauri::async_runtime::spawn(restart_bridge(handle.clone()));
            tauri::async_runtime::spawn(watch_clipboard(handle.clone()));
            let argv: Vec<String> = std::env::args().collect();
            if !prompt_torrent_from_argv(&handle, &argv) {
                if let Some(url) = desktop::url_from_argv(&argv) {
                    prompt(&handle, "prompt-add", json!({ "url": url }));
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            let app = window.app_handle();
            match event {
                // Closing the main window hides it to the tray, or quits when that's turned off.
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    if setting_bool(app, "minimizeToTray", true) && app.tray_by_id(TRAY).is_some() {
                        let _ = window.hide();
                    } else {
                        quit(app);
                    }
                }
                tauri::WindowEvent::Destroyed => {
                    let ui = app.state::<Ui>();
                    ui.prompts.lock().unwrap().ready = false;
                    *ui.taskbar.lock().unwrap() = None;
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            list, settings, set_settings, inspect, add, start, pause, pause_all, remove, remove_completed,
            update, rename, refresh_address, redownload, queue_state, set_queued, start_queue, stop_queue,
            open_file, open_folder, choose_folder, disk_info, video_tools, video_install, video_info, video_add,
            video_add_playlist, torrent_info, torrent_add, choose_torrent_file, show_progress, show_main, main_ready,
            clipboard, copy, open_external,
            open_extension_folder, info, update_state, update_check, update_install, win, set_title, fit_height
        ])
        .run(tauri::generate_context!())
        .expect("error while running Volt");
}
