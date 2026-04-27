mod logging;
mod presets;
mod settings;
mod secrets;
mod stt;
mod refine;
mod audio;
mod inject;
mod hotkey;
mod pipeline;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = logging::init(false);
    tracing::info!("whisper starting");
    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
