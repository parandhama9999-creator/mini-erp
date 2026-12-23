//! Tauri shell: shows the window and passes its calls to `erp_net::Desk`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use erp_net::{Desk, Fault, Reply};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, WindowEvent};

/// The window may call before Tauri has finished starting, so whoever comes first sets this up.
fn desk(app: &AppHandle) -> Result<&Desk, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(app.state::<OnceLock<Desk>>().inner().get_or_init(|| Desk::new(dir)))
}

/// Runs beside the window, so that a slow network never freezes it.
#[tauri::command]
async fn call(app: AppHandle, cmd: String, args: Value) -> Result<Reply, Fault> {
    let work = tauri::async_runtime::spawn_blocking(move || desk(&app)?.call(&cmd, &args));
    work.await.unwrap_or_else(|e| Err(Fault::Said(format!("Mini ERP made a mistake: {e}"))))
}

/// Save an exported report to the Downloads folder. Returns the full path.
#[tauri::command]
fn save_export(app: AppHandle, name: String, text: String) -> Result<String, String> {
    // Keep only safe characters, so the name can never point to another folder.
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
    let dir = app.path().download_dir().map_err(|e| e.to_string())?;
    let file = (0..)
        .map(|n| dir.join(if n == 0 { format!("{safe}.csv") } else { format!("{safe} ({n}).csv") }))
        .find(|p| !p.exists())
        .ok_or("No free file name")?;
    std::fs::write(&file, text).map_err(|e| e.to_string())?;
    Ok(file.display().to_string())
}

/// Close although other PCs are working with the data on this one.
#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

fn main() {
    let asked = Mutex::new(None::<Instant>);
    tauri::Builder::default()
        .manage(OnceLock::<Desk>::new())
        .invoke_handler(tauri::generate_handler![call, save_export, quit])
        .on_window_event(move |window, event| {
            let WindowEvent::CloseRequested { api, .. } = event else { return };
            let others = desk(window.app_handle()).map(Desk::others).unwrap_or_default();
            let mut asked = asked.lock().unwrap_or_else(|e| e.into_inner());
            // Closing again within some seconds closes it, so the window can never get stuck.
            if !others.is_empty() && asked.is_none_or(|t| t.elapsed() > Duration::from_secs(15)) && window.emit("close-asked", others).is_ok() {
                *asked = Some(Instant::now());
                api.prevent_close();
            }
        })
        .run(tauri::generate_context!())
        .expect("failed to start Mini ERP");
}
