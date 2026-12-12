#![cfg_attr(windows, windows_subsystem = "windows")]

use serde::Serialize;
use smd_core::Summary;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

// Only startup arguments and the native picker can grant a scan root.
struct Selection(Mutex<Option<PathBuf>>);

#[derive(Serialize)]
struct Response {
    root: String,
    summary: BridgeSummary,
}

// A WebView parses JSON numbers as doubles. Keep the full integer on the wire.
#[derive(Serialize)]
struct BridgeSummary {
    files: String,
    directories: String,
    unique_files: String,
    logical_bytes: String,
    allocated_bytes: String,
    skipped: String,
    errors: String,
}

impl From<Summary> for BridgeSummary {
    fn from(s: Summary) -> Self {
        Self {
            files: s.files.to_string(),
            directories: s.directories.to_string(),
            unique_files: s.unique_files.to_string(),
            logical_bytes: s.logical_bytes.to_string(),
            allocated_bytes: s.allocated_bytes.to_string(),
            skipped: s.skipped.to_string(),
            errors: s.errors.to_string(),
        }
    }
}

async fn measure(app: AppHandle, choose: bool) -> Result<Option<Response>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Selection>();
        let mut root = state.0.try_lock().map_err(|_| "Scan busy / 正在扫描")?;
        if choose {
            let Some(file) = app.dialog().file().blocking_pick_folder() else {
                return Ok(None);
            };
            *root = Some(file.into_path().map_err(|e| e.to_string())?);
        }
        let Some(path) = root.as_ref() else {
            return Ok(None);
        };
        let summary = smd_platform::scan(path).map_err(|e| e.to_string())?;
        Ok(Some(Response {
            root: path.to_string_lossy().into_owned(),
            summary: summary.into(),
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn scan(app: AppHandle) -> Result<Option<Response>, String> {
    measure(app, false).await
}

#[tauri::command]
async fn choose_folder(app: AppHandle) -> Result<Option<Response>, String> {
    measure(app, true).await
}

fn main() {
    let root = std::env::args_os().nth(1).map(PathBuf::from);
    tauri::Builder::default()
        .manage(Selection(Mutex::new(root)))
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![scan, choose_folder])
        .run(tauri::generate_context!())
        .expect("start SuckMyDisk");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webview_keeps_integer_precision() {
        let summary = BridgeSummary::from(Summary {
            allocated_bytes: (1 << 53) + 1,
            logical_bytes: u64::MAX,
            ..Summary::default()
        });
        assert_eq!(summary.allocated_bytes, "9007199254740993");
        assert_eq!(summary.logical_bytes, "18446744073709551615");
    }
}
