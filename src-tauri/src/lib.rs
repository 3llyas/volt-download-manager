//! Volt on Tauri 2: windows, commands and events around the Rust engine.
//!
//! Stages 1 and 2 of the migration (docs/tauri-migration.md): the main window, the progress
//! window, regular downloads, the main queue and its scheduler. The tray, browser bridge, video,
//! updater and installer upgrade path come in later stages; their commands answer with a short
//! "not yet" error meanwhile.

pub mod engine;

use engine::manager::{AddOptions, InspectOptions};
use engine::{Emitter, Manager, RetryPolicy};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Emitter as _, Manager as _, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;

type Res<T> = Result<T, String>;

const NOT_YET: &str = "This isn't in this preview of the Tauri build yet. Use Volt 0.3 for it.";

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

struct AppEmitter(AppHandle);

impl Emitter for AppEmitter {
    fn emit(&self, event: &str, payload: Value) {
        match event {
            "completed" => on_completed(&self.0, &payload),
            "failed" => on_failed(&self.0, &payload),
            "queue-finished" => on_queue_finished(&self.0, payload.as_str().unwrap_or("nothing")),
            _ => {
                let _ = self.0.emit(event, payload);
            }
        }
    }
}

fn setting_bool(app: &AppHandle, key: &str, default: bool) -> bool {
    app.state::<Arc<Manager>>().settings().get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn on_completed(app: &AppHandle, item: &Value) {
    let _ = app.emit("updates", json!([item]));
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
fn set_settings(m: M, patch: Value) -> Value {
    m.set_settings(&patch)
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

#[tauri::command]
fn video_tools() -> Value {
    json!({ "ytdlp": { "installed": false, "version": null }, "ffmpeg": { "installed": false, "version": null, "canInstall": false }, "installing": null })
}

#[tauri::command]
fn not_yet() -> Res<()> {
    Err(NOT_YET.into())
}

#[tauri::command]
async fn show_progress(app: AppHandle, id: String) {
    show_progress_window(&app, &id, true)
}

#[tauri::command]
async fn show_main(app: AppHandle) {
    show_main_window(&app)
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
    json!({ "version": app.package_info().version.to_string(), "platform": "win32", "dark": dark, "bridgePort": null, "tauri": true })
}

#[tauri::command]
fn update_state() -> Value {
    json!({ "state": "off" })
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

/// Pause what is running, save, then exit.
fn quit(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        app.state::<Arc<Manager>>().shutdown().await;
        app.exit(0);
    });
}

// ---------------------------------------------------------------------- app

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let home = dirs::home_dir().unwrap_or_else(std::env::temp_dir);
            let store = data_dir().join("volt-store.json");
            let manager = tauri::async_runtime::block_on(Manager::load(
                store,
                &home,
                Arc::new(AppEmitter(handle.clone())),
                RetryPolicy::default(),
            ));
            app.manage(manager);
            create_main(&handle)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the main window quits (the tray, which keeps Volt running, is stage 3).
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    quit(window.app_handle());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            list, settings, set_settings, inspect, add, start, pause, pause_all, remove, remove_completed,
            update, rename, refresh_address, redownload, queue_state, set_queued, start_queue, stop_queue,
            open_file, open_folder, choose_folder, disk_info, video_tools, not_yet, show_progress, show_main,
            clipboard, copy, open_external, info, update_state, win, set_title, fit_height
        ])
        .run(tauri::generate_context!())
        .expect("error while running Volt");
}
