import { invoke } from "@tauri-apps/api/core";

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
  presets: PresetStore;
};

export const api = {
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (s: Settings) => invoke<void>("save_settings", { new: s }),
  getApiKey: (name: string) => invoke<string | null>("get_api_key", { name }),
  setApiKey: (name: string, value: string) =>
    invoke<void>("set_api_key", { name, value }),
  listAudioDevices: () => invoke<string[]>("list_audio_devices"),
  setActivePreset: (id: string) =>
    invoke<void>("set_active_preset", { id }),
};
