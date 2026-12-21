mod app_rules;
mod foreground;
mod logging;
mod migration;
mod presets;
mod settings;
mod secrets;
mod stt;
pub mod tts;
pub mod playback;
pub mod tts_service;
mod refine;
mod audio;
mod context;
mod ctrlc_watch;
mod inject;
mod hotkey;
mod modkey;
mod history;
mod selection;
mod pipeline;
mod pricing;
mod realtime;
mod update;

use crate::history::{HistoryEntry, HistoryStore};
use crate::hotkey::HotkeyDispatcher;
use crate::pipeline::{Pipeline, PipelineEvent};
use crate::refine::{Refine, RefineConfig, RefineFallback};
use crate::secrets::{KeyringStore, SecretStore, KEY_OPENAI, KEY_OPENROUTER};
use crate::selection::SelectionProber;
use crate::settings::{HotkeyBinding, Settings};
use crate::stt::{Stt, SttConfig};
use std::sync::Arc;
use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::{mpsc, Mutex};

/// `HotkeyDispatcher` holds an HWND (`*mut c_void`) and is therefore
/// `!Send`. The Win32 hotkey message loop runs on the Tauri main thread,
/// which is where the dispatcher was created and where its `register` /
/// `unregister` calls *must* be issued. We promise via convention to only
/// touch this from inside `app_handle.run_on_main_thread`.
struct DispatcherCell(HotkeyDispatcher);
unsafe impl Send for DispatcherCell {}
unsafe impl Sync for DispatcherCell {}

/// Registers `binding` with whichever backend can express it and hands back
/// the event stream. Modifier-only combos (`Ctrl + Win`, no main key) go
/// through the low-level keyboard hook in [`modkey`]; everything else uses
/// the `RegisterHotKey`-based dispatcher.
///
/// `toggle_on_release` only matters for the hook — see [`modkey`] for why a
/// bare modifier combo has to wait for the release in toggle mode.
/// Returns the dispatcher id (needed to unregister later; `None` for the
/// hook-based path, where dropping the receiver is enough) and the stream.
fn register_binding(
    dispatcher: &HotkeyDispatcher,
    binding: &HotkeyBinding,
    toggle_on_release: bool,
    shared: bool,
) -> anyhow::Result<(Option<u32>, mpsc::UnboundedReceiver<crate::hotkey::HotkeyEvent>)> {
    if crate::hotkey::is_modifier_only(binding) {
        Ok((
            None,
            crate::modkey::register(&binding.modifiers, toggle_on_release)?,
        ))
    } else if shared {
        // Observe only: other apps bound to the same combo keep receiving it.
        Ok((
            None,
            crate::modkey::register_combo(&binding.modifiers, &binding.key)?,
        ))
    } else {
        let (id, rx) = dispatcher.register_with_id(binding)?;
        Ok((Some(id), rx))
    }
}

/// Lets the hotkey be swapped while the app runs.
///
/// The pipeline is handed one long-lived receiver at startup; a forwarder
/// task pumps whichever binding is currently registered into it. Re-binding
/// therefore means registering a new source and posting its receiver here,
/// rather than restarting the pipeline.
struct HotkeyControl {
    reload: mpsc::UnboundedSender<mpsc::UnboundedReceiver<crate::hotkey::HotkeyEvent>>,
    current_id: std::sync::Mutex<Option<u32>>,
}

/// Tells the settings UI whether the current binding is actually live.
/// A failed registration used to be a log line nobody read.
fn emit_hotkey_status(app: &tauri::AppHandle, ok: bool, message: String) {
    let _ = app.emit(
        "hotkey_status",
        serde_json::json!({ "ok": ok, "message": message }),
    );
}

/// Drops the previous binding and registers `binding` in its place. Must hop
/// to the main thread: the dispatcher owns an HWND that belongs there.
fn reapply_hotkey(
    app: &tauri::AppHandle,
    binding: HotkeyBinding,
    toggle_on_release: bool,
    shared: bool,
) {
    let Some(dispatcher) = app.try_state::<Arc<std::sync::Mutex<DispatcherCell>>>() else {
        return;
    };
    let Some(ctl) = app.try_state::<Arc<HotkeyControl>>() else {
        return;
    };
    let dispatcher = dispatcher.inner().clone();
    let ctl = ctl.inner().clone();
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        let d = dispatcher.lock().unwrap();
        if let Some(old) = ctl.current_id.lock().unwrap().take() {
            if let Err(e) = d.0.unregister(old) {
                tracing::warn!(error = %e, "unregistering previous hotkey failed");
            }
        }
        match register_binding(&d.0, &binding, toggle_on_release, shared) {
            Ok((id, rx)) => {
                *ctl.current_id.lock().unwrap() = id;
                // Dropping the old receiver on the forwarder side also
                // retires any hook route left over from a modifier-only
                // binding.
                let _ = ctl.reload.send(rx);
                tracing::info!(hotkey = ?binding, "hotkey re-registered");
                emit_hotkey_status(&app, true, String::new());
            }
            Err(e) => {
                tracing::warn!(error = %e, "hotkey re-registration failed");
                emit_hotkey_status(&app, false, e.to_string());
            }
        }
    });
}

/// Toggles the Esc-cancel global hotkey on/off. **Must** be invoked on the
/// Tauri main thread (the thread that owns the dispatcher's HWND) — call
/// via `app_handle.run_on_main_thread` from anywhere else.
fn apply_esc_state(
    dispatcher: &Arc<std::sync::Mutex<DispatcherCell>>,
    esc_state: &Arc<std::sync::Mutex<Option<u32>>>,
    cancel_slot: &Arc<std::sync::OnceLock<Arc<std::sync::atomic::AtomicBool>>>,
    want_active: bool,
) {
    let mut slot = esc_state.lock().unwrap();
    if want_active {
        if slot.is_some() {
            return;
        }
        let binding = HotkeyBinding {
            modifiers: vec![],
            key: "Escape".into(),
        };
        let d = dispatcher.lock().unwrap();
        match d.0.register_with_id(&binding) {
            Ok((id, mut rx)) => {
                *slot = Some(id);
                let cs = cancel_slot.clone();
                std::thread::spawn(move || {
                    while let Some(ev) = rx.blocking_recv() {
                        if matches!(ev, crate::hotkey::HotkeyEvent::Pressed) {
                            if let Some(c) = cs.get() {
                                tracing::info!("esc pressed, requesting cancel");
                                c.store(true, std::sync::atomic::Ordering::Release);
                            }
                        }
                    }
                });
                tracing::info!(id, "esc cancel hotkey registered");
            }
            Err(e) => {
                tracing::warn!(error = %e, "esc cancel hotkey registration failed");
            }
        }
    } else if let Some(id) = slot.take() {
        let d = dispatcher.lock().unwrap();
        if let Err(e) = d.0.unregister(id) {
            tracing::warn!(error = %e, "esc unregister failed");
        } else {
            tracing::info!(id, "esc cancel hotkey released");
        }
    }
}

pub struct AppState {
    pub settings: Arc<Mutex<Settings>>,
    pub secrets: Arc<dyn SecretStore>,
    pub history: Arc<HistoryStore>,
}

#[tauri::command]
async fn get_settings(state: tauri::State<'_, AppState>) -> Result<Settings, String> {
    Ok(state.settings.lock().await.clone())
}

#[tauri::command]
async fn save_settings(
    new: Settings,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let path = Settings::config_path().map_err(|e| e.to_string())?;
    new.save(&path).map_err(|e| e.to_string())?;
    let rebind = {
        let mut guard = state.settings.lock().await;
        // Trigger mode matters too: a modifier-only binding fires on press or
        // on clean release depending on it.
        let changed = guard.hotkey != new.hotkey
            || guard.trigger_mode != new.trigger_mode
            || guard.hotkey_shared != new.hotkey_shared;
        *guard = new;
        changed.then(|| (guard.hotkey.clone(), guard.trigger_mode, guard.hotkey_shared))
    };
    if let Some((binding, mode, shared)) = rebind {
        reapply_hotkey(
            &app,
            binding,
            mode == crate::settings::TriggerMode::Toggle,
            shared,
        );
    }
    let _ = app.emit("presets_changed", ());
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

#[tauri::command]
async fn get_history(state: tauri::State<'_, AppState>) -> Result<Vec<HistoryEntry>, String> {
    Ok(state.history.snapshot())
}

#[tauri::command]
async fn copy_history_entry(id: String, state: tauri::State<'_, AppState>) -> Result<(), String> {
    let entry = state
        .history
        .snapshot()
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| "entry not found".to_string())?;
    let mut cb = crate::inject::ArboardClipboard::new().map_err(|e| e.to_string())?;
    use crate::inject::Clipboard;
    cb.set_text(&entry.final_text).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn delete_history_entry(id: String, state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.history.delete(&id);
    Ok(())
}

#[tauri::command]
async fn clear_history(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.history.clear();
    Ok(())
}

#[tauri::command]
async fn set_active_preset(
    id: String,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let mut s = state.settings.lock().await;
    s.presets.set_active(&id).map_err(|e| e.to_string())?;
    let path = Settings::config_path().map_err(|e| e.to_string())?;
    s.save(&path).map_err(|e| e.to_string())?;
    let _ = app.emit("active_preset_changed", &id);
    let _ = app.emit("presets_changed", ());
    Ok(())
}

#[tauri::command]
fn clear_context(
    store: tauri::State<'_, Arc<crate::context::ContextStore>>,
    app: tauri::AppHandle,
) {
    store.clear();
    let _ = app.emit("context_cleared", ());
}

#[tauri::command]
async fn app_rules_list(state: tauri::State<'_, AppState>) -> Result<Vec<crate::app_rules::AppRule>, String> {
    Ok(state.settings.lock().await.app_rules.rules.clone())
}

#[tauri::command]
async fn app_rules_create(
    rule: crate::app_rules::AppRule,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<String, String> {
    let mut s = state.settings.lock().await;
    let id = s.app_rules.create(rule).map_err(|e| e.to_string())?;
    let path = Settings::config_path().map_err(|e| e.to_string())?;
    s.save(&path).map_err(|e| e.to_string())?;
    let _ = app.emit("app_rules_changed", ());
    Ok(id)
}

#[tauri::command]
async fn app_rules_update(
    id: String,
    rule: crate::app_rules::AppRule,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let mut s = state.settings.lock().await;
    s.app_rules.update(&id, rule).map_err(|e| e.to_string())?;
    let path = Settings::config_path().map_err(|e| e.to_string())?;
    s.save(&path).map_err(|e| e.to_string())?;
    let _ = app.emit("app_rules_changed", ());
    Ok(())
}

#[tauri::command]
async fn app_rules_delete(
    id: String,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let mut s = state.settings.lock().await;
    s.app_rules.delete(&id).map_err(|e| e.to_string())?;
    let path = Settings::config_path().map_err(|e| e.to_string())?;
    s.save(&path).map_err(|e| e.to_string())?;
    let _ = app.emit("app_rules_changed", ());
    Ok(())
}

#[tauri::command]
async fn app_rules_set_default(
    id: String,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let mut s = state.settings.lock().await;
    s.app_rules.set_default(&id).map_err(|e| e.to_string())?;
    let path = Settings::config_path().map_err(|e| e.to_string())?;
    s.save(&path).map_err(|e| e.to_string())?;
    let _ = app.emit("app_rules_changed", ());
    Ok(())
}

#[tauri::command]
fn foreground_exe() -> Option<String> {
    crate::foreground::focused_exe_name()
}

#[tauri::command]
async fn app_rules_test_match(
    id: String,
    state: tauri::State<'_, AppState>,
) -> Result<bool, String> {
    let exe = crate::foreground::focused_exe_name();
    let s = state.settings.lock().await;
    let rule = s
        .app_rules
        .rules
        .iter()
        .find(|r| r.id == id)
        .ok_or_else(|| "rule not found".to_string())?;
    let matches = match (rule.exe.as_deref(), exe.as_deref()) {
        (Some(want), Some(got)) => want.eq_ignore_ascii_case(got),
        _ => false,
    };
    Ok(matches)
}

#[tauri::command]
fn get_context_preview(
    store: tauri::State<'_, Arc<crate::context::ContextStore>>,
) -> Option<crate::context::ContextPreview> {
    store.peek()
}

#[tauri::command]
async fn tts_play_or_toggle(
    service: tauri::State<'_, Arc<crate::tts_service::TtsService>>,
) -> Result<(), String> {
    service.handle_press_now();
    Ok(())
}

#[tauri::command]
fn tts_state_get(
    service: tauri::State<'_, Arc<crate::tts_service::TtsService>>,
) -> serde_json::Value {
    let kind = match service.current_state() {
        crate::tts_service::TtsServiceState::Idle => "idle",
        crate::tts_service::TtsServiceState::Synthing => "synthing",
        crate::tts_service::TtsServiceState::Playing => "playing",
        crate::tts_service::TtsServiceState::Paused => "paused",
    };
    serde_json::json!({ "kind": kind })
}

/// Tray popover hides itself after a button is clicked. Called from the
/// frontend at the end of action handlers (Open settings, Quit, …).
#[tauri::command]
async fn hide_tray_popover(app: tauri::AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview_window("tray") {
        let _ = w.hide();
    }
    Ok(())
}

/// Shows (and focuses) the settings window. Used from the tray popover's
/// "Open settings" / "View history" actions. Rebuilds the window if the
/// user has somehow lost it (e.g. CloseRequested handler bug).
#[tauri::command]
async fn show_settings_window(app: tauri::AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    } else {
        WebviewWindowBuilder::new(&app, "main", WebviewUrl::App("/".into()))
            .title("Murmel")
            .inner_size(800.0, 600.0)
            .build()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    app.exit(0);
}

const OVERLAY_W: f64 = 340.0;
const OVERLAY_W_MAX: f64 = 1200.0;
const OVERLAY_W_MIN: f64 = 40.0;
const OVERLAY_FULL_H: f64 = 240.0;
/// Pill css `bottom` — also the size of the transparent strip below the pill
/// that exists so the drop-shadow can render without being clipped. The
/// cursor-passthrough thread keeps that strip click-through so a Windows
/// taskbar underneath stays clickable.
const OVERLAY_PILL_BOTTOM_OFFSET: f64 = 40.0;
/// Distance from the window's bottom edge to the pill's TOP edge. Equals
/// `OVERLAY_PILL_BOTTOM_OFFSET + pill_height` (40 + 40). Defines the upper
/// edge of the click-active region when the dropdown isn't open.
const OVERLAY_PILL_TOP_OFFSET: f64 = 80.0;
/// Margin between the window's bottom and the screen's bottom edge. With the
/// pill now 40 px above the window's bottom, this is intentionally small —
/// the bottom of the window overlaps the taskbar but is fully transparent
/// and click-through, so the pill itself sits well above the taskbar.
const OVERLAY_BOTTOM_GAP: f64 = 14.0;

const TRAY_W: f64 = 296.0;
const TRAY_H: f64 = 440.0;
const TRAY_GAP_PX: f64 = 6.0;

/// Shared with the cursor-polling thread: when true, the pill's interactive
/// region extends to the full window so the open dropdown can be clicked.
static OVERLAY_EXPANDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// False while the overlay renders nothing at all — i.e. the pill is switched
/// off and no dictation is in flight. Without this the cursor-polling thread
/// would still carve an interactive region out of the bottom-centre of the
/// screen, and a fully invisible window would swallow clicks meant for the
/// app underneath.
static OVERLAY_INTERACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// Move the overlay to the bottom-center of whichever monitor contains the
/// cursor right now. The window's size never changes — it's always the full
/// 340x240 — only its position; the empty area above the pill is rendered
/// transparent and made click-through via `ignore_cursor_events`.
fn reposition_overlay_to_cursor(app: &tauri::AppHandle) {
    let Some(overlay) = app.get_webview_window("overlay") else {
        return;
    };
    let cursor = match app.cursor_position() {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(error = %e, "cursor_position failed");
            return;
        }
    };
    let monitors = match overlay.available_monitors() {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(error = %e, "available_monitors failed");
            return;
        }
    };
    let target = monitors.iter().find(|m| {
        let pos = m.position();
        let size = m.size();
        let x_min = pos.x as f64;
        let y_min = pos.y as f64;
        let x_max = x_min + size.width as f64;
        let y_max = y_min + size.height as f64;
        cursor.x >= x_min && cursor.x < x_max && cursor.y >= y_min && cursor.y < y_max
    });
    let Some(m) = target.or_else(|| monitors.first()) else {
        return;
    };
    let scale = m.scale_factor();
    let m_size = m.size();
    let m_pos = m.position();
    let w = OVERLAY_W * scale;
    let h = OVERLAY_FULL_H * scale;
    let x = m_pos.x as f64 + (m_size.width as f64 - w) / 2.0;
    let y = m_pos.y as f64 + m_size.height as f64 - h - OVERLAY_BOTTOM_GAP * scale;
    if let Err(e) = overlay.set_position(tauri::PhysicalPosition::new(x, y)) {
        tracing::warn!(error = %e, "overlay set_position failed");
    }
}

#[tauri::command]
async fn set_overlay_expanded(expanded: bool) -> Result<(), String> {
    OVERLAY_EXPANDED.store(expanded, std::sync::atomic::Ordering::Release);
    Ok(())
}

/// Told by the overlay frontend whether it is drawing anything right now.
#[tauri::command]
async fn set_overlay_interactive(interactive: bool) -> Result<(), String> {
    OVERLAY_INTERACTIVE.store(interactive, std::sync::atomic::Ordering::Release);
    Ok(())
}

/// Resize the overlay window so the pill (centered inside it) fits without
/// being clipped. Called from the overlay frontend whenever the pill's
/// rendered width changes. Width is in CSS pixels (logical).
#[tauri::command]
async fn set_overlay_width(app: tauri::AppHandle, width: f64) -> Result<(), String> {
    let Some(overlay) = app.get_webview_window("overlay") else {
        return Ok(());
    };
    let scale = overlay.scale_factor().unwrap_or(1.0);
    let target_logical = width.clamp(OVERLAY_W_MIN, OVERLAY_W_MAX);
    let target_phys = (target_logical * scale).round() as i32;

    let cur_pos = overlay
        .outer_position()
        .map_err(|e| format!("outer_position: {e}"))?;
    let cur_size = overlay
        .outer_size()
        .map_err(|e| format!("outer_size: {e}"))?;
    if (cur_size.width as i32 - target_phys).abs() < 2 {
        return Ok(());
    }
    // Re-derive x from the monitor center each call rather than shifting
    // from cur_pos by half the delta. The latter accumulates a 0.5 px
    // truncation error per frame; over a 240 ms 60 fps animation the pill
    // visibly drifts off-center.
    let monitors = overlay
        .available_monitors()
        .map_err(|e| format!("available_monitors: {e}"))?;
    let cur_center_x = cur_pos.x as f64 + cur_size.width as f64 / 2.0;
    let cur_center_y = cur_pos.y as f64 + cur_size.height as f64 / 2.0;
    let monitor = monitors
        .iter()
        .find(|m| {
            let p = m.position();
            let s = m.size();
            let x_min = p.x as f64;
            let y_min = p.y as f64;
            let x_max = x_min + s.width as f64;
            let y_max = y_min + s.height as f64;
            cur_center_x >= x_min
                && cur_center_x < x_max
                && cur_center_y >= y_min
                && cur_center_y < y_max
        })
        .or_else(|| monitors.first())
        .ok_or_else(|| "no monitor found".to_string())?;
    let m_pos = monitor.position();
    let m_size = monitor.size();
    let new_x = m_pos.x + (m_size.width as i32 - target_phys) / 2;
    let new_y = cur_pos.y;
    let new_h = cur_size.height as i32;

    #[cfg(windows)]
    {
        // SetWindowPos sets both size and position atomically, avoiding the
        // one-frame glitch the documented Tauri pair shows.
        if let Ok(hwnd) = overlay.hwnd() {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{
                SetWindowPos, HWND_TOP, SWP_NOACTIVATE, SWP_NOZORDER,
            };
            unsafe {
                let _ = SetWindowPos(
                    HWND(hwnd.0),
                    HWND_TOP,
                    new_x,
                    new_y,
                    target_phys,
                    new_h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            return Ok(());
        }
    }

    overlay
        .set_size(tauri::PhysicalSize::new(target_phys as u32, new_h as u32))
        .map_err(|e| format!("set_size: {e}"))?;
    overlay
        .set_position(tauri::PhysicalPosition::new(new_x, new_y))
        .map_err(|e| format!("set_position: {e}"))?;
    Ok(())
}

/// Place the tray popover near the tray icon and show it. The TrayIconEvent
/// gives us the icon's screen rect (already in physical pixels) and the click
/// position; we anchor the popover above-and-right-aligned with the icon, then
/// clamp into the monitor that contains the icon.
fn show_tray_popover(
    app: &tauri::AppHandle,
    rect: tauri::Rect,
    fallback_pos: tauri::PhysicalPosition<f64>,
) {
    let Some(win) = app.get_webview_window("tray") else {
        tracing::warn!("tray popover window missing");
        return;
    };
    // If already visible, treat the click as a toggle and hide instead.
    if win.is_visible().unwrap_or(false) {
        let _ = win.hide();
        return;
    }
    let monitors = match win.available_monitors() {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(error = %e, "available_monitors failed");
            return;
        }
    };
    // tauri::Rect carries Position/Size as enums (Physical | Logical). The
    // tray plugin emits physical pixels on Windows but we still need to
    // unwrap defensively. Convert to physical f64 once, up-front.
    let (icon_x, icon_y, icon_w, icon_h): (f64, f64, f64, f64) = {
        let scale = win.scale_factor().unwrap_or(1.0);
        let (px, py) = match rect.position {
            tauri::Position::Physical(p) => (p.x as f64, p.y as f64),
            tauri::Position::Logical(p) => (p.x * scale, p.y * scale),
        };
        let (sw, sh) = match rect.size {
            tauri::Size::Physical(s) => (s.width as f64, s.height as f64),
            tauri::Size::Logical(s) => (s.width * scale, s.height * scale),
        };
        (px, py, sw, sh)
    };
    let anchor_x = icon_x;
    let anchor_y = icon_y;
    let target = monitors
        .iter()
        .find(|m| {
            let p = m.position();
            let s = m.size();
            let x_min = p.x as f64;
            let y_min = p.y as f64;
            let x_max = x_min + s.width as f64;
            let y_max = y_min + s.height as f64;
            anchor_x >= x_min && anchor_x < x_max && anchor_y >= y_min && anchor_y < y_max
        })
        .or_else(|| {
            monitors.iter().find(|m| {
                let p = m.position();
                let s = m.size();
                let x_min = p.x as f64;
                let y_min = p.y as f64;
                let x_max = x_min + s.width as f64;
                let y_max = y_min + s.height as f64;
                fallback_pos.x >= x_min
                    && fallback_pos.x < x_max
                    && fallback_pos.y >= y_min
                    && fallback_pos.y < y_max
            })
        })
        .or_else(|| monitors.first());
    let Some(monitor) = target else {
        tracing::warn!("no monitor found for tray popover");
        return;
    };

    let scale = monitor.scale_factor();
    let m_pos = monitor.position();
    let m_size = monitor.size();
    let popover_w = (TRAY_W * scale).round();
    let popover_h = (TRAY_H * scale).round();
    let gap = (TRAY_GAP_PX * scale).round();

    // Right-align with the icon's right edge; if the icon is on the bottom
    // taskbar (the common case) we sit above; if it's on the top, we drop
    // below.
    let icon_right = icon_x + icon_w;
    let mut x = icon_right - popover_w;
    let prefer_above =
        anchor_y + icon_h / 2.0 >= m_pos.y as f64 + m_size.height as f64 / 2.0;
    let mut y = if prefer_above {
        icon_y - popover_h - gap
    } else {
        icon_y + icon_h + gap
    };

    // Clamp into the monitor so the popover stays fully visible.
    let m_left = m_pos.x as f64;
    let m_top = m_pos.y as f64;
    let m_right = m_left + m_size.width as f64;
    let m_bottom = m_top + m_size.height as f64;
    if x + popover_w > m_right { x = m_right - popover_w - gap; }
    if x < m_left { x = m_left + gap; }
    if y + popover_h > m_bottom { y = m_bottom - popover_h - gap; }
    if y < m_top { y = m_top + gap; }

    if let Err(e) = win.set_position(tauri::PhysicalPosition::new(x, y)) {
        tracing::warn!(error = %e, "tray popover set_position failed");
    }
    let _ = win.show();
}

/// Background thread that toggles the overlay's `ignore_cursor_events` so the
/// transparent area above the pill stays click-through, but the pill itself
/// (or the whole window when the dropdown is open) accepts mouse events.
fn spawn_cursor_passthrough_thread(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        let mut last_passthrough = true;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(40));
            let Some(overlay) = app.get_webview_window("overlay") else {
                continue;
            };
            let Ok(cursor) = app.cursor_position() else { continue };
            let Ok(win_pos) = overlay.outer_position() else { continue };
            let Ok(win_size) = overlay.outer_size() else { continue };

            let expanded = OVERLAY_EXPANDED.load(std::sync::atomic::Ordering::Acquire);
            let scale = overlay.scale_factor().unwrap_or(1.0);
            let win_bottom = win_pos.y as f64 + win_size.height as f64;
            // Active region top: full window when the menu is open (so it
            // stays interactive even though it pops upward), else just the
            // top of the pill itself.
            let active_top = if expanded {
                win_pos.y as f64
            } else {
                win_bottom - OVERLAY_PILL_TOP_OFFSET * scale
            };
            // Active region bottom: above the transparent strip that exists
            // for the drop-shadow / taskbar overlap, never the window's
            // physical bottom.
            let active_bottom = win_bottom - OVERLAY_PILL_BOTTOM_OFFSET * scale;
            let in_x = cursor.x >= win_pos.x as f64
                && cursor.x < win_pos.x as f64 + win_size.width as f64;
            let in_y = cursor.y >= active_top && cursor.y < active_bottom;
            let interactive =
                OVERLAY_INTERACTIVE.load(std::sync::atomic::Ordering::Acquire);
            let want_passthrough = !interactive || !(in_x && in_y);
            if want_passthrough != last_passthrough {
                if let Err(e) = overlay.set_ignore_cursor_events(want_passthrough) {
                    tracing::warn!(error = %e, "set_ignore_cursor_events failed");
                } else {
                    last_passthrough = want_passthrough;
                }
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    migration::migrate_data_dir();
    let _ = logging::init(false);
    tracing::info!("murmel starting");
    migration::migrate_keyring();
    let cfg_path = Settings::config_path().expect("config path");
    let mut settings = Settings::load(&cfg_path).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "settings load failed, using defaults");
        Settings::default()
    });
    if migration::migrate_stale_defaults(&mut settings) {
        if let Err(e) = settings.save(&cfg_path) {
            tracing::warn!(error = %e, "could not persist migrated defaults");
        }
    }
    let settings = settings;
    tracing::info!(hotkey = ?settings.hotkey, "loaded settings");
    let secrets: Arc<dyn SecretStore> = Arc::new(KeyringStore::new());
    let openai = secrets.get(KEY_OPENAI).ok().flatten().unwrap_or_default();
    let openrouter = secrets
        .get(KEY_OPENROUTER)
        .ok()
        .flatten()
        .unwrap_or_default();

    let stt = Arc::new(
        Stt::new(SttConfig {
            base_url: "https://api.openai.com".into(),
            api_key: openai,
            model: settings.stt_model.clone(),
            language: if settings.language == "auto" {
                None
            } else {
                Some(settings.language.clone())
            },
        })
        .with_secret_source(secrets.clone(), KEY_OPENAI),
    );
    let refine = Arc::new(
        Refine::new(RefineConfig {
            base_url: "https://openrouter.ai/api".into(),
            api_key: openrouter,
            default_model: settings.refine_model.clone(),
        })
        .with_secret_source(secrets.clone(), KEY_OPENROUTER)
        .with_fallback(RefineFallback {
            base_url: "https://api.openai.com".into(),
            key_name: KEY_OPENAI.to_string(),
            default_model: "gpt-4o-mini".to_string(),
        }),
    );

    let settings_arc = Arc::new(Mutex::new(settings.clone()));
    let history = Arc::new(HistoryStore::open().unwrap_or_else(|e| {
        tracing::warn!(error = %e, "history open failed, using empty in-memory store");
        // Fallback: still use a real HistoryStore so persistence is attempted
        // again later — open() only fails if dirs::data_dir() does, which we
        // already rely on elsewhere; reuse the same call for symmetry.
        HistoryStore::open().expect("history reopen")
    }));
    let state = AppState {
        settings: settings_arc.clone(),
        secrets: secrets.clone(),
        history: history.clone(),
    };

    let initial_hotkey = settings.hotkey.clone();
    let initial_toggle_mode = settings.trigger_mode == crate::settings::TriggerMode::Toggle;
    let initial_hotkey_shared = settings.hotkey_shared;
    let start_hidden = settings.start_hidden;

    let context_store: Arc<crate::context::ContextStore> =
        Arc::new(crate::context::ContextStore::new());

    tauri::Builder::default()
        .manage(state)
        .manage(context_store.clone())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(crate::update::UpdateStore::default())
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            get_api_key,
            set_api_key,
            list_audio_devices,
            set_active_preset,
            get_history,
            copy_history_entry,
            delete_history_entry,
            clear_history,
            set_overlay_expanded,
            set_overlay_interactive,
            set_overlay_width,
            clear_context,
            get_context_preview,
            hide_tray_popover,
            show_settings_window,
            quit_app,
            tts_play_or_toggle,
            tts_state_get,
            app_rules_list,
            app_rules_create,
            app_rules_update,
            app_rules_delete,
            app_rules_set_default,
            foreground_exe,
            app_rules_test_match,
            update::update_pending,
            update::update_check,
            update::update_install
        ])
        .setup(move |app| {
            let app_handle = app.handle().clone();
            crate::update::check_on_startup(app_handle.clone());

            // Overlay window — transparent, always-on-top, no decorations
            let overlay = WebviewWindowBuilder::new(
                app,
                "overlay",
                WebviewUrl::App("overlay".into()),
            )
            .title("Murmel Overlay")
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .focused(false)
            .shadow(false)
            .inner_size(OVERLAY_W, OVERLAY_FULL_H)
            .build()?;
            // Window is fully transparent above the pill; rely on
            // ignore_cursor_events to keep that area click-through.
            let _ = overlay.set_ignore_cursor_events(true);
            // Mark the window WS_EX_NOACTIVATE so clicks on the toolbar
            // pill never steal focus from whatever app the user is typing in.
            #[cfg(windows)]
            {
                if let Ok(hwnd) = overlay.hwnd() {
                    use windows::Win32::Foundation::HWND;
                    use windows::Win32::UI::WindowsAndMessaging::{
                        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_NOACTIVATE,
                    };
                    unsafe {
                        let hwnd = HWND(hwnd.0);
                        let cur = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                        let new = cur | WS_EX_NOACTIVATE.0 as isize;
                        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new);
                    }
                }
            }
            if let Some(monitor) = overlay.primary_monitor()? {
                let s = monitor.size();
                let scale = monitor.scale_factor();
                let w = OVERLAY_W * scale;
                let h = OVERLAY_FULL_H * scale;
                let x = (s.width as f64 - w) / 2.0;
                let y = s.height as f64 - h - OVERLAY_BOTTOM_GAP * scale;
                let _ = overlay.set_position(tauri::PhysicalPosition::new(x, y));
            }
            spawn_cursor_passthrough_thread(app.handle().clone());

            // Tray popover — small transparent webview, hidden until the user
            // left-clicks the tray icon. Right-clicking still pops the native
            // menu (configured below) as a platform-native fallback.
            let tray_win = WebviewWindowBuilder::new(
                app,
                "tray",
                WebviewUrl::App("tray".into()),
            )
            .title("Murmel Tray")
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .focused(false)
            .visible(false)
            .shadow(false)
            .inner_size(TRAY_W, TRAY_H)
            .build()?;
            #[cfg(windows)]
            {
                if let Ok(hwnd) = tray_win.hwnd() {
                    use windows::Win32::Foundation::HWND;
                    use windows::Win32::UI::WindowsAndMessaging::{
                        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_NOACTIVATE,
                    };
                    unsafe {
                        let hwnd = HWND(hwnd.0);
                        let cur = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                        let new = cur | WS_EX_NOACTIVATE.0 as isize;
                        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new);
                    }
                }
            }
            // Auto-hide on focus loss so clicking elsewhere closes the popover.
            // Despite WS_EX_NOACTIVATE the webview can still receive Focused
            // events when the user interacts with it; we only hide on the
            // unfocused edge.
            {
                let tray_for_blur = tray_win.clone();
                tray_win.on_window_event(move |event| {
                    if let tauri::WindowEvent::Focused(false) = event {
                        let _ = tray_for_blur.hide();
                    }
                });
            }

            // Closing the main (settings) window only hides it, so the tray
            // entry can re-open the same instance instead of finding nothing.
            if let Some(main) = app.get_webview_window("main") {
                let main_for_handler = main.clone();
                main.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        let _ = main_for_handler.hide();
                        api.prevent_close();
                    }
                });
                if start_hidden {
                    let _ = main.hide();
                }
            }

            // Tray icon with active-preset submenu, Settings, Quit
            let presets_snapshot: Vec<(String, String)> = {
                let s = settings_arc.blocking_lock();
                s.presets
                    .presets
                    .iter()
                    .map(|p| (p.id.clone(), p.name.clone()))
                    .collect()
            };
            let mut preset_submenu = SubmenuBuilder::new(app, "Active Preset");
            for (id, name) in &presets_snapshot {
                preset_submenu =
                    preset_submenu.text(format!("preset:{id}"), name.clone());
            }
            let preset_submenu = preset_submenu.build()?;

            let settings_item = MenuItemBuilder::with_id("settings", "Settings…").build(app)?;
            let quit_item = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
            let menu = MenuBuilder::new(app)
                .item(&preset_submenu)
                .item(&PredefinedMenuItem::separator(app)?)
                .item(&settings_item)
                .item(&quit_item)
                .build()?;

            let settings_for_tray = settings_arc.clone();
            let _tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().unwrap().clone())
                .menu(&menu)
                // Right-click keeps the native menu (Windows convention);
                // left-click is handled below to show the styled popover.
                .show_menu_on_left_click(false)
                .tooltip("Murmel")
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        rect,
                        position,
                        ..
                    } = event
                    {
                        show_tray_popover(tray.app_handle(), rect, position);
                    }
                })
                .on_menu_event(move |app, event| {
                    let id = event.id().0.as_str().to_string();
                    if id == "quit" {
                        app.exit(0);
                        return;
                    }
                    if id == "settings" {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.unminimize();
                            let _ = w.set_focus();
                        } else {
                            tracing::warn!("settings window not found; rebuilding");
                            let _ = WebviewWindowBuilder::new(
                                app,
                                "main",
                                WebviewUrl::App("/".into()),
                            )
                            .title("Murmel")
                            .inner_size(800.0, 600.0)
                            .build();
                        }
                        return;
                    }
                    if let Some(pid) = id.strip_prefix("preset:") {
                        let pid = pid.to_string();
                        let s = settings_for_tray.clone();
                        std::thread::spawn(move || {
                            let rt = tokio::runtime::Builder::new_current_thread()
                                .enable_all()
                                .build()
                                .expect("rt");
                            rt.block_on(async move {
                                let mut g = s.lock().await;
                                if let Err(e) = g.presets.set_active(&pid) {
                                    tracing::warn!(error = %e, "set_active failed");
                                    return;
                                }
                                if let Ok(path) = Settings::config_path() {
                                    if let Err(e) = g.save(&path) {
                                        tracing::warn!(error = %e, "settings save failed");
                                    }
                                }
                            });
                        });
                    }
                })
                .build(app)?;

            let dispatcher = HotkeyDispatcher::new().map_err(|e| e.to_string())?;
            let (initial_id, initial_rx) =
                match register_binding(
                    &dispatcher,
                    &initial_hotkey,
                    initial_toggle_mode,
                    initial_hotkey_shared,
                ) {
                    Ok((id, rx)) => {
                        tracing::info!(hotkey = ?initial_hotkey, "hotkey registered");
                        (id, Some(rx))
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "hotkey registration failed; app runs without a hotkey until it's rebound");
                        let h = app_handle.clone();
                        let msg = e.to_string();
                        // The settings window isn't listening yet, so give it
                        // a moment before announcing the bad binding.
                        tauri::async_runtime::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                            emit_hotkey_status(&h, false, msg);
                        });
                        (None, None)
                    }
                };

            // The pipeline reads this one receiver for the whole run; the
            // forwarder below decides what feeds it. Keeping the pipeline
            // alive even with no valid binding means a broken hotkey no
            // longer takes the tray, overlay and TTS down with it.
            let (hk_out_tx, hk_out_rx) = mpsc::unbounded_channel();
            let (reload_tx, mut reload_rx) =
                mpsc::unbounded_channel::<mpsc::UnboundedReceiver<crate::hotkey::HotkeyEvent>>();
            tauri::async_runtime::spawn(async move {
                let mut cur = initial_rx;
                loop {
                    match cur.take() {
                        Some(mut rx) => {
                            tokio::select! {
                                next = reload_rx.recv() => match next {
                                    // The old `rx` is deliberately dropped here.
                                    Some(n) => cur = Some(n),
                                    None => return,
                                },
                                ev = rx.recv() => match ev {
                                    Some(e) => {
                                        if hk_out_tx.send(e).is_err() {
                                            return;
                                        }
                                        cur = Some(rx);
                                    }
                                    // Source retired; idle until a rebind.
                                    None => {}
                                },
                            }
                        }
                        None => match reload_rx.recv().await {
                            Some(n) => cur = Some(n),
                            None => return,
                        },
                    }
                }
            });

            let dispatcher: Arc<std::sync::Mutex<DispatcherCell>> =
                Arc::new(std::sync::Mutex::new(DispatcherCell(dispatcher)));
            app.manage(dispatcher.clone());
            app.manage(Arc::new(HotkeyControl {
                reload: reload_tx,
                current_id: std::sync::Mutex::new(initial_id),
            }));
            let esc_state: Arc<std::sync::Mutex<Option<u32>>> =
                Arc::new(std::sync::Mutex::new(None));
            let cancel_slot: Arc<std::sync::OnceLock<Arc<std::sync::atomic::AtomicBool>>> =
                Arc::new(std::sync::OnceLock::new());

            // TTS service. Player creation requires an audio output device;
            // failure here is rare on Windows desktops. We expect() because
            // the rest of the wiring (commands, state) needs a valid handle.
            // If a user with no audio device complains, swap to a pattern
            // that conditionally skips the registration below.
            let player = Arc::new(
                crate::playback::Player::new()
                    .expect("tts player init failed — no audio output device"),
            );
            let tts_service = Arc::new(crate::tts_service::TtsService {
                player: player.clone(),
                state: Arc::new(std::sync::atomic::AtomicU8::new(0)),
                context: context_store.clone(),
                settings: settings_arc.clone(),
                history: history.clone(),
                secrets: secrets.clone(),
                app: app_handle.clone(),
                cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                spawn_lock: std::sync::Mutex::new(()),
            });
            app.manage(tts_service.clone());

            // 2nd hotkey: TTS readback. Reuses the same dispatcher.
            let tts_hk = {
                let g = settings_arc.blocking_lock();
                g.tts.hotkey.clone()
            };
            let tts_rx = {
                let d = dispatcher.lock().unwrap();
                // TTS is a tap action, so a modifier-only binding should fire
                // once on a clean release rather than on press *and* release.
                match register_binding(&d.0, &tts_hk, true, false) {
                    Ok((_id, rx)) => Some(rx),
                    Err(e) => {
                        tracing::warn!(error = %e, "tts hotkey registration failed");
                        None
                    }
                }
            };
            if let Some(mut rx) = tts_rx {
                let svc = tts_service.clone();
                tauri::async_runtime::spawn(async move {
                    while let Some(_ev) = rx.recv().await {
                        svc.handle_press_now();
                    }
                });
            }

            let recording_state = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let selection_prober: Arc<dyn SelectionProber> = {
                #[cfg(windows)]
                {
                    Arc::new(crate::selection::WindowsSelectionProber::new())
                }
                #[cfg(not(windows))]
                {
                    Arc::new(crate::selection::NoopSelectionProber)
                }
            };

            // Spawn a polling thread that runs the (cheap, UIA-only) probe every
            // 500ms and emits a `selection_state` event whenever the detected
            // char count changes. Lets the overlay show "Selected (N)" before
            // the user even presses the hotkey. The clipboard fallback is NOT
            // used here — that would constantly hijack the user's clipboard.
            {
                let prober_for_poll = selection_prober.clone();
                let app_handle_poll = app_handle.clone();
                std::thread::spawn(move || {
                    let mut last: i64 = -1;
                    loop {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                        let chars = prober_for_poll
                            .probe()
                            .filter(crate::selection::is_meaningful)
                            .map(|s| s.text.chars().count() as i64)
                            .unwrap_or(0);
                        if chars != last {
                            last = chars;
                            let _ = app_handle_poll.emit("selection_state", chars);
                        }
                    }
                });
            }

            // --- Doppel-Ctrl+C context capture ---
            let capture_enabled = settings_arc.blocking_lock().context_capture_enabled;
            if capture_enabled {
                let (ctrlc_tx, mut ctrlc_rx) =
                    tokio::sync::mpsc::unbounded_channel::<crate::ctrlc_watch::CtrlCEvent>();
                let mut hook_ok = false;
                match crate::ctrlc_watch::CtrlCWatch::start(ctrlc_tx, recording_state.clone()) {
                    Ok(watch) => {
                        // Keep the watch alive for the lifetime of the app — drop happens on shutdown.
                        std::mem::forget(watch);
                        tracing::info!("ctrlc_watch installed");
                        hook_ok = true;
                    }
                    Err(e) => {
                        tracing::warn!(error = ?e, "ctrlc_watch failed to install");
                    }
                }

                if hook_ok {
                    let ctx_store_for_task = context_store.clone();
                    let app_handle_for_task = app_handle.clone();
                    std::thread::spawn(move || {
                        // enable_all() is load-bearing: the time driver powers
                        // tokio::time::sleep for the 60 ms grace delay, and
                        // the blocking pool (present on enabled runtimes) is
                        // required for the spawn_blocking clipboard read.
                        let rt = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                            .expect("ctrlc drain runtime");
                        rt.block_on(async move {
                            while let Some(crate::ctrlc_watch::CtrlCEvent::DoubleTap) = ctrlc_rx.recv().await {
                                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                                let read = tokio::task::spawn_blocking(|| {
                                    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
                                    cb.get_text().map_err(|e| e.to_string())
                                })
                                .await;
                                let text = match read {
                                    Ok(Ok(t)) => t,
                                    Ok(Err(e)) => {
                                        tracing::info!(error = %e, "ctrlc_watch: clipboard read failed");
                                        continue;
                                    }
                                    Err(e) => {
                                        tracing::warn!(error = %e, "ctrlc_watch: spawn_blocking panicked");
                                        continue;
                                    }
                                };
                                if text.trim().is_empty() {
                                    tracing::info!("ctrlc_watch: clipboard had no text — no capture");
                                    continue;
                                }
                                #[cfg(windows)]
                                // SAFETY: GetForegroundWindow has no
                                // preconditions and is safe to call from any
                                // thread per MSDN; returns a valid-or-null
                                // HWND.
                                let hwnd = unsafe {
                                    windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as i64
                                };
                                #[cfg(not(windows))]
                                let hwnd: i64 = 0;

                                let chars = text.chars().count();
                                let captured = crate::context::CapturedContext {
                                    text,
                                    captured_at: std::time::Instant::now(),
                                    source_window: hwnd,
                                };
                                ctx_store_for_task.set(captured);
                                tracing::info!(chars, "ctrlc_watch: context captured");
                                let preview = ctx_store_for_task.peek();
                                let _ = app_handle_for_task.emit("context_captured", &preview);
                            }
                        });
                    });
                }
            }
            // --- end Doppel-Ctrl+C ---

            let dispatcher_for_cb = dispatcher.clone();
            let esc_state_for_cb = esc_state.clone();
            let cancel_slot_for_cb = cancel_slot.clone();
            let pipeline = Arc::new(Pipeline::new(
                stt.clone(),
                refine.clone(),
                settings_arc.clone(),
                history.clone(),
                secrets.clone(),
                selection_prober,
                context_store.clone(),
                move |ev: PipelineEvent| {
                    use std::sync::atomic::Ordering;
                    let want_esc = match &ev {
                        PipelineEvent::Recording { .. } => {
                            let was = recording_state.swap(true, Ordering::AcqRel);
                            if !was {
                                reposition_overlay_to_cursor(&app_handle);
                            }
                            Some(true)
                        }
                        PipelineEvent::Transcribing { .. } | PipelineEvent::Refining { .. } => {
                            recording_state.store(false, Ordering::Release);
                            Some(true)
                        }
                        PipelineEvent::Done
                        | PipelineEvent::Cancelled
                        | PipelineEvent::Error { .. }
                        | PipelineEvent::FocusChanged { .. } => {
                            recording_state.store(false, Ordering::Release);
                            Some(false)
                        }
                        PipelineEvent::SelectionDetected { .. }
                        | PipelineEvent::Preview { .. }
                        | PipelineEvent::ContextConsumed => None,
                    };
                    if let Some(want) = want_esc {
                        let dispatcher = dispatcher_for_cb.clone();
                        let esc_state = esc_state_for_cb.clone();
                        let cancel_slot = cancel_slot_for_cb.clone();
                        let _ = app_handle.run_on_main_thread(move || {
                            apply_esc_state(&dispatcher, &esc_state, &cancel_slot, want);
                        });
                    }
                    let _ = app_handle.emit("pipeline", &ev);
                },
                tts_service.clone(),
            ));
            cancel_slot.set(pipeline.cancel_handle()).ok();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("pipeline runtime");
                let local = tokio::task::LocalSet::new();
                local.block_on(&rt, async move {
                    pipeline.run_loop(hk_out_rx).await;
                });
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
