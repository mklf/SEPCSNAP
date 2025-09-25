mod downloader;

use tauri::Manager;

// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
#[tauri::command]
fn greet(name: &str) -> String {
    format!("Hello, {}! You've been greeted from Rust!", name)
}

#[tauri::command]
async fn start_download(
    window: tauri::Window,
    request: downloader::DownloadRequest,
) -> Result<(), String> {
    let window_label = window.label().to_string();
    let app_handle = window.app_handle().clone();
    downloader::start_download(app_handle, window_label, request)
        .await
        .map_err(|err| err.to_string())
}

#[tauri::command]
async fn cancel_download() -> Result<(), String> {
    downloader::cancel_download()
        .await
        .map_err(|err| err.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            greet,
            start_download,
            cancel_download
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
