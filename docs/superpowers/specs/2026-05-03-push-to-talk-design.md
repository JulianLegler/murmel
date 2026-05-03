# Push-to-Talk Trigger Mode — Design Spec

**Date:** 2026-05-03
**Status:** Draft v1, awaiting user review

## Overview

Today the global hotkey works as a toggle: press once to start recording, press again to stop. This works for longer dictations but is awkward for short utterances — users have to remember to press twice and risk leaving a hot mic running if the second press is missed.

This spec adds a **Push-to-Talk** (PTT) trigger mode as a user-selectable alternative to the existing Toggle mode. In PTT, holding the hotkey records and releasing it stops and submits. The mode applies to a single global hotkey binding; switching modes does not change the binding itself.

**Non-goals:**
- Adding a second, dedicated PTT hotkey alongside the toggle one (rejected — keeps UI surface minimal).
- Tap-vs-hold disambiguation (rejected — adds 200 ms latency to recording start).
- Per-preset or per-app trigger-mode overrides (YAGNI).
- Changing the existing Selection-Refine behavior (preserved as-is in both modes).

## User-Facing Behavior

### Setting

- A new **Trigger** control on the General settings tab, directly under the hotkey picker.
- Two options, presented as a segmented control or radio group: **Toggle** (default) and **Push-to-Talk**.
- The choice is persisted in `config.json` and takes effect immediately — no restart required.

### Toggle mode (unchanged)

- Press starts a recording (or triggers Selection-Refine if UIA finds a meaningful text selection).
- A second press stops the recording, with a 400 ms debounce against double-presses.
- Hotkey release events are ignored.

### Push-to-Talk mode

- **Press**:
  - If no recording is active: same flow as Toggle's first press — UIA selection probe, then either Selection-Refine or `start_recording`.
  - If a recording is already active (only possible via a hotkey-event race): ignored.
- **Release**:
  - If a recording is active: stop it via the same `stop_recording` path Toggle uses for its second press.
  - If no recording is active (e.g. Selection-Refine was triggered on the press, or no recording was running): ignored.
- **No 400 ms debounce.** The existing `ms < 300` filter in `stop_recording` already silently discards too-short recordings, which covers accidental taps.
- The ESC-cancel pathway is preserved. In PTT it is mostly redundant (releasing the key already stops), but harmless.

### Selection-Refine interaction

- Unchanged in both modes. Press → if UIA finds a meaningful selection → refine the selection without recording. The release event in PTT mode does nothing in that case.
- Trade-off accepted: in PTT, you cannot abort an in-flight Selection-Refine by releasing the key. Same constraint as Toggle today.

### Live mode + PTT

- Works without special handling: Press opens the WebSocket and starts the recorder; Release commits the audio buffer and closes the session.
- The WebSocket connect cost (a few hundred ms) already exists in Toggle mode; PTT does not change it.

## Architecture

### Backend

**New enum** in `settings.rs`:

```rust
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TriggerMode {
    Toggle,
    PushToTalk,
}

impl Default for TriggerMode {
    fn default() -> Self { TriggerMode::Toggle }
}
```

**New field** on `Settings`:

```rust
#[serde(default)]
pub trigger_mode: TriggerMode,
```

`#[serde(default)]` so existing `config.json` files without the field load cleanly.

**Pipeline changes** (`pipeline::run_loop`):

The hotkey-event arm changes from "ignore Released, debounce Pressed, toggle current" to a mode-dependent branch. The mode is read from `settings` on every event so a UI change takes effect on the next press without restart.

```text
on hotkey event:
  mode = settings.trigger_mode  // snapshot per event
  match mode:
    Toggle:
      if ev != Pressed: continue
      if debounce: continue
      toggle current  // existing behavior
    PushToTalk:
      match ev:
        Pressed:
          if current.is_none(): start (with selection-refine probe, as today)
          else: ignore
        Released:
          if let Some(active) = current.take(): stop_recording(active)
          else: ignore
```

The existing 1 s timeout branch (which handles ESC cancel and the MAX_RECORDING_SECS auto-stop) is unchanged.

**Tauri command surface**: no new commands. The existing `update_settings` (or whichever path persists `Settings`) carries the new field along with the rest of the struct.

### Frontend

- `src/lib/views/General.svelte`: add a Trigger Mode control next to the existing hotkey picker. Wire to a new field in the settings object exposed by `api.ts`.
- `src/lib/api.ts`: extend the `Settings` TypeScript type with `trigger_mode: 'toggle' | 'push_to_talk'`. No new wrapper functions.
- No overlay changes — the pill displays the same Recording state regardless of how the recording was started.

## Edge cases

- **Hotkey released before recording fully started in Live mode** (release fires while WebSocket is still connecting): `current` is still `None` when Release arrives, so Release is ignored. The recording continues to start; user can stop it via a second tap or ESC. This is a narrow race (a few hundred ms window) and not worth a special-case.
- **Mid-recording mode switch**: if the user changes the Trigger Mode setting while a recording is active, the active recording continues under the mode that started it. The next press uses the new mode. (No special handling needed — `current` carries no mode info, and the mode is sampled per event.)
- **Hotkey auto-repeat**: `global-hotkey` emits exactly one Pressed and one Released per physical key cycle, no auto-repeat. No filtering needed.
- **Modifier-key release order** (e.g. Ctrl+Space, user releases Ctrl before Space): `global-hotkey` fires Released when the combination breaks. PTT will stop on that event, which matches the natural "I let go of the chord" expectation.

## What does not change

- `HotkeyDispatcher` already emits both Pressed and Released — no module-level changes needed.
- `start_recording` and `stop_recording` bodies are untouched.
- Selection-Refine flow, history schema, pricing, audio pipeline, inject paths: all unchanged.
- Existing 400 ms toggle debounce stays for Toggle mode only.

## Manual verification checklist

(Per project convention — no new unit tests.)

1. Fresh install / no `trigger_mode` in `config.json` → defaults to Toggle, hotkey behaves as before.
2. Switch to Push-to-Talk in General tab → save → hold hotkey → speak → release → text is pasted.
3. PTT: tap hotkey briefly (<300 ms) → silent discard, no error.
4. PTT: hold hotkey while text is selected in another app → Selection-Refine fires on press, release does nothing, refined text is pasted.
5. PTT + Live mode → hold → speak → see live transcription deltas → release → final text committed.
6. PTT: hold hotkey, press ESC mid-recording → recording cancelled, release after that does nothing untoward.
7. Switch back to Toggle → press once to start, press again to stop → behaves as before.
8. Change trigger mode mid-recording → current recording finishes under old mode, next press uses new mode.
