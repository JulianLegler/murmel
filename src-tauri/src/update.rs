//! Self-update via `tauri-plugin-updater`.
//!
//! The update feed is the `latest.json` asset of the newest GitHub Release
//! (endpoint and signing public key live in `tauri.conf.json` under
//! `plugins.updater`). Installers are signed in CI with the matching private
//! key, and the plugin refuses anything whose signature does not verify.
//!
//! Flow: `check_on_startup` runs once in the background. If a newer version
//! exists it is remembered in `UpdateStore` and announced with the
//! `update_available` event so the overlay can show a hint. The frontend can
//! also ask via `update_pending` (it may mount after the event fired),
//! trigger a manual check, and start the install.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

#[derive(Debug, Clone, serde::Serialize)]
pub struct UpdateInfo {
    /// Version offered by the feed.
    pub version: String,
    /// Version of the running app.
    pub current_version: String,
    /// Release notes from the feed, if any.
    pub notes: Option<String>,
}

#[derive(Default)]
pub struct UpdateStore {
    pending: Mutex<Option<UpdateInfo>>,
    installing: AtomicBool,
}

impl UpdateStore {
    fn set(&self, info: Option<UpdateInfo>) {
        if let Ok(mut g) = self.pending.lock() {
            *g = info;
        }
    }

    fn get(&self) -> Option<UpdateInfo> {
        self.pending.lock().ok().and_then(|g| g.clone())
    }
}

/// Ask the feed whether a newer version exists and remember the answer.
async fn check(app: &AppHandle) -> Result<Option<UpdateInfo>, String> {
    let updater = app.updater().map_err(|e| e.to_string())?;
    let found = updater.check().await.map_err(|e| e.to_string())?;
    let info = found.map(|u| UpdateInfo {
        version: u.version.clone(),
        current_version: u.current_version.clone(),
        notes: u.body.clone(),
    });
    app.state::<UpdateStore>().set(info.clone());
    Ok(info)
}

/// Background check at app start. Failures (offline, no release yet) are
/// only logged: a missing update check must never bother the user.
pub fn check_on_startup(app: AppHandle) {
    // A dev build is not an installed app; offering to replace it with a
    // release installer would only confuse.
    if cfg!(debug_assertions) {
        tracing::info!("update: skipping startup check in dev build");
        return;
    }
    tauri::async_runtime::spawn(async move {
        match check(&app).await {
            Ok(Some(info)) => {
                tracing::info!(
                    version = %info.version,
                    current = %info.current_version,
                    "update: new version available"
                );
                let _ = app.emit("update_available", &info);
            }
            Ok(None) => tracing::info!("update: app is up to date"),
            Err(e) => tracing::warn!(error = %e, "update: startup check failed"),
        }
    });
}

/// The update found by the last check, if any.
#[tauri::command]
pub fn update_pending(store: tauri::State<'_, UpdateStore>) -> Option<UpdateInfo> {
    store.get()
}

/// Manual check from the settings window.
#[tauri::command]
pub async fn update_check(app: AppHandle) -> Result<Option<UpdateInfo>, String> {
    let info = check(&app).await?;
    if let Some(info) = &info {
        let _ = app.emit("update_available", info);
    }
    Ok(info)
}

#[derive(Debug, Clone, serde::Serialize)]
struct UpdateProgress {
    downloaded: u64,
    /// Total size in bytes if the server reported it.
    total: Option<u64>,
}

/// Download and install the newest version, then restart into it.
///
/// Checks the feed again instead of reusing the remembered result, so the
/// install always targets what is actually the latest release right now.
#[tauri::command]
pub async fn update_install(app: AppHandle) -> Result<(), String> {
    let store = app.state::<UpdateStore>();
    if store.installing.swap(true, Ordering::AcqRel) {
        return Err("Update is already being installed".into());
    }
    let result = install(&app).await;
    // Only reached on failure, or on platforms where the installer does not
    // replace the running process.
    store.installing.store(false, Ordering::Release);
    if let Err(e) = &result {
        tracing::warn!(error = %e, "update: install failed");
    }
    result
}

async fn install(app: &AppHandle) -> Result<(), String> {
    let updater = app.updater().map_err(|e| e.to_string())?;
    let update = updater
        .check()
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "No update available".to_string())?;
    tracing::info!(version = %update.version, "update: downloading");

    let mut downloaded: u64 = 0;
    let app_for_progress = app.clone();
    update
        .download_and_install(
            move |chunk, total| {
                downloaded += chunk as u64;
                let _ = app_for_progress.emit(
                    "update_progress",
                    UpdateProgress { downloaded, total },
                );
            },
            || tracing::info!("update: download finished, installing"),
        )
        .await
        .map_err(|e| e.to_string())?;

    // On Windows the installer has already taken over and the process exits
    // before this line. Elsewhere the new binary is in place: restart into it.
    tracing::info!("update: installed, restarting");
    app.restart();
}
