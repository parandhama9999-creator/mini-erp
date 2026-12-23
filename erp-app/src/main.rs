//! Tauri shell: opens the data file and forwards UI calls to `erp_core::api`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Mutex;

use erp_core::{api::App, Db, Error};
use serde_json::Value;
use tauri::{Manager, State};

/// The data file is opened by the first call, not before the window exists, so the
/// window can show why it did not open. Until it opens, every call tries again.
#[tauri::command]
fn call(handle: tauri::AppHandle, app: State<'_, Mutex<Option<App>>>, cmd: String, args: Value) -> Result<Value, Error> {
    // A poisoned lock only means an earlier call panicked; its transaction was
    // rolled back when dropped, so the connection is still good to use.
    let mut app = app.lock().unwrap_or_else(|e| e.into_inner());
    if app.is_none() {
        let dir = handle.path().app_data_dir().map_err(|e| Error::Rule(e.to_string()))?;
        *app = Some(App::new(Db::open_or_explain(&dir.join("erp.db"))?));
    }
    app.as_mut().expect("opened above").call(&cmd, &args)
}

/// Save an exported report to the Downloads folder. Returns the full path.
#[tauri::command]
fn save_export(app: tauri::AppHandle, name: String, text: String) -> Result<String, String> {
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

fn main() {
    tauri::Builder::default()
        .manage(Mutex::new(None::<App>))
        .invoke_handler(tauri::generate_handler![call, save_export])
        .run(tauri::generate_context!())
        .expect("failed to start Mini ERP");
}
