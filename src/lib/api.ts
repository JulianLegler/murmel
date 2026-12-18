import { invoke } from "@tauri-apps/api/core";

export type UpdateInfo = {
  /** Version offered by the update feed. */
  version: string;
  /** Version of the running app. */
  current_version: string;
  notes: string | null;
};

export type Preset = {
  id: string;
  name: string;
  system_prompt: string;
  model_override: string | null;
  skip_refine: boolean;
};

export type PresetStore = {
  presets: Preset[];
  active_id: string | null;
};

export type HotkeyBinding = {
  modifiers: string[];
  key: string;
};

export type PasteMode = "clipboard" | "streaming" | "live";

export type TriggerMode = "toggle" | "push_to_talk";

export type AppRule = {
  id: string;
  name: string;
  exe: string | null;
  glossary: string;
  language: string | null;
  is_default: boolean;
};

export type AppRulesStore = {
  rules: AppRule[];
};

export type Settings = {
  version: number;
  hotkey: HotkeyBinding;
  audio_device: string | null;
  language: string;
  stt_model: string;
  refine_model: string;
  active_preset_id: string | null;
  overlay_enabled: boolean;
  start_beep: boolean;
  end_beep: boolean;
  auto_start: boolean;
  verbose_logging: boolean;
  paste_mode: PasteMode;
  trigger_mode: TriggerMode;
  context_capture_enabled: boolean;
  idle_minimize_timeout_ms: number;
  start_hidden: boolean;
  hotkey_shared: boolean;
  live_transcription: boolean;
  live_model: string;
  presets: PresetStore;
  tts: TtsSettings;
  app_rules: AppRulesStore;
};

export type HistoryKind = "dictation" | "tts";

export type HistoryEntry = {
  id: string;
  timestamp: number;
  raw: string;
  final_text: string;
  preset_name: string | null;
  audio_seconds: number;
  stt_cost_usd: number;
  stt_model: string | null;
  refine_model: string | null;
  refine_input_tokens: number | null;
  refine_output_tokens: number | null;
  refine_cost_usd: number | null;
  bytes_sent: number;
  bytes_received: number;
  kind?: HistoryKind;
  tts_chars: number | null;
  tts_voice: string | null;
  tts_model: string | null;
  tts_cost_usd: number | null;
  app_rule_name: string | null;
  timings: Timings;
};

export type ContextPreview = {
  preview_60: string;
  char_count: number;
};

export type Timings = {
  recording_ms?: number;
  preprocess_ms?: number;
  stt_ms?: number;
  refine_ms?: number;
  time_to_first_delta_ms?: number;
  paste_ms?: number;
  total_ms?: number;
  ws_connect_ms?: number;
  finalize_ms?: number;
};

export interface TtsSettings {
  voice: string;
  model: string;
  hotkey: HotkeyBinding;
}

export type TtsState =
  | { kind: "idle" }
  | { kind: "synthing" }
  | { kind: "playing" }
  | { kind: "paused" }
  | { kind: "error"; message: string };

export const api = {
  /** Update found by the last check (startup or manual), if any. */
  updatePending: () => invoke<UpdateInfo | null>("update_pending"),
  updateCheck: () => invoke<UpdateInfo | null>("update_check"),
  /** Downloads and installs the update; the app restarts on success. */
  updateInstall: () => invoke<void>("update_install"),
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (s: Settings) => invoke<void>("save_settings", { new: s }),
  getApiKey: (name: string) => invoke<string | null>("get_api_key", { name }),
  setApiKey: (name: string, value: string) =>
    invoke<void>("set_api_key", { name, value }),
  listAudioDevices: () => invoke<string[]>("list_audio_devices"),
  setActivePreset: (id: string) =>
    invoke<void>("set_active_preset", { id }),
  getHistory: () => invoke<HistoryEntry[]>("get_history"),
  copyHistoryEntry: (id: string) =>
    invoke<void>("copy_history_entry", { id }),
  deleteHistoryEntry: (id: string) =>
    invoke<void>("delete_history_entry", { id }),
  clearHistory: () => invoke<void>("clear_history"),
  setOverlayExpanded: (expanded: boolean) =>
    invoke<void>("set_overlay_expanded", { expanded }),
  setOverlayInteractive: (interactive: boolean) =>
    invoke<void>("set_overlay_interactive", { interactive }),
  setOverlayWidth: (width: number) =>
    invoke<void>("set_overlay_width", { width }),
  clearContext: () => invoke<void>("clear_context"),
  getContextPreview: () => invoke<ContextPreview | null>("get_context_preview"),
  hideTrayPopover: () => invoke<void>("hide_tray_popover"),
  showSettingsWindow: () => invoke<void>("show_settings_window"),
  quitApp: () => invoke<void>("quit_app"),
  ttsPlayOrToggle: () => invoke<void>("tts_play_or_toggle"),
  ttsStateGet: () => invoke<TtsState>("tts_state_get"),
  appRulesList: () => invoke<AppRule[]>("app_rules_list"),
  appRulesCreate: (rule: AppRule) =>
    invoke<string>("app_rules_create", { rule }),
  appRulesUpdate: (id: string, rule: AppRule) =>
    invoke<void>("app_rules_update", { id, rule }),
  appRulesDelete: (id: string) =>
    invoke<void>("app_rules_delete", { id }),
  appRulesSetDefault: (id: string) =>
    invoke<void>("app_rules_set_default", { id }),
  foregroundExe: () => invoke<string | null>("foreground_exe"),
  appRulesTestMatch: (id: string) =>
    invoke<boolean>("app_rules_test_match", { id }),
};
