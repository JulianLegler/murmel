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

use crate::hotkey::HotkeyService;
use crate::pipeline::{Pipeline, PipelineEvent};
use crate::refine::{Refine, RefineConfig};
use crate::secrets::{KeyringStore, SecretStore, KEY_OPENAI, KEY_OPENROUTER};
use crate::settings::Settings;
use crate::stt::{Stt, SttConfig};
use std::sync::Arc;
use tauri::Emitter;
use tokio::sync::{mpsc, Mutex};

pub struct AppState {
    pub settings: Arc<Mutex<Settings>>,
    pub secrets: Arc<dyn SecretStore>,
}

#[tauri::command]
async fn get_settings(state: tauri::State<'_, AppState>) -> Result<Settings, String> {
    Ok(state.settings.lock().await.clone())
}

#[tauri::command]
async fn save_settings(
    new: Settings,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let path = Settings::config_path().map_err(|e| e.to_string())?;
    new.save(&path).map_err(|e| e.to_string())?;
    *state.settings.lock().await = new;
    Ok(())
}

#[tauri::command]
async fn get_api_key(
    name: String,
    state: tauri::State<'_, AppState>,
) -> Result<Option<String>, String> {
    state.secrets.get(&name).map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_api_key(
    name: String,
    value: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    if value.is_empty() {
        state.secrets.delete(&name).map_err(|e| e.to_string())
    } else {
        state.secrets.set(&name, &value).map_err(|e| e.to_string())
    }
}

#[tauri::command]
async fn list_audio_devices() -> Result<Vec<String>, String> {
    Ok(crate::audio::Recorder::list_input_devices())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = logging::init(false);
    let cfg_path = Settings::config_path().expect("config path");
    let settings = Settings::load(&cfg_path).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "settings load failed, using defaults");
        Settings::default()
    });
    let secrets: Arc<dyn SecretStore> = Arc::new(KeyringStore::new());
    let openai = secrets.get(KEY_OPENAI).ok().flatten().unwrap_or_default();
    let openrouter = secrets
        .get(KEY_OPENROUTER)
        .ok()
        .flatten()
        .unwrap_or_default();

    let stt = Arc::new(Stt::new(SttConfig {
        base_url: "https://api.openai.com".into(),
        api_key: openai,
        model: settings.stt_model.clone(),
        language: if settings.language == "auto" {
            None
        } else {
            Some(settings.language.clone())
        },
    }));
    let refine = Arc::new(Refine::new(RefineConfig {
        base_url: "https://openrouter.ai/api".into(),
        api_key: openrouter,
        default_model: settings.refine_model.clone(),
    }));

    let settings_arc = Arc::new(Mutex::new(settings.clone()));
    let state = AppState {
        settings: settings_arc.clone(),
        secrets: secrets.clone(),
    };

    let initial_hotkey = settings.hotkey.clone();

    tauri::Builder::default()
        .manage(state)
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            get_api_key,
            set_api_key,
            list_audio_devices
        ])
        .setup(move |app| {
            let app_handle = app.handle().clone();
            let (hk_tx, hk_rx) = mpsc::unbounded_channel();
            let hk_service = match HotkeyService::start(&initial_hotkey, hk_tx) {
                Ok(s) => Some(s),
                Err(e) => {
                    tracing::warn!(error = %e, "hotkey registration failed; continuing without push-to-talk");
                    None
                }
            };
            std::mem::forget(hk_service);

            let pipeline = Arc::new(Pipeline::new(
                stt.clone(),
                refine.clone(),
                settings_arc.clone(),
                move |ev: PipelineEvent| {
                    let _ = app_handle.emit("pipeline", &ev);
                },
            ));
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("pipeline runtime");
                let local = tokio::task::LocalSet::new();
                local.block_on(&rt, async move {
                    pipeline.run_loop(hk_rx).await;
                });
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
