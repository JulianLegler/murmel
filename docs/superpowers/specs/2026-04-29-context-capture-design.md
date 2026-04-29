# Context Capture (Doppel-Ctrl+C) — Design Spec

**Date:** 2026-04-29
**Status:** Draft v1, awaiting user review

## Overview

A new way to enrich a single dictation cycle with surrounding text the user is referring to. Workflow: the user selects text in any application, presses **Ctrl+C twice in quick succession**, and Whisper captures the just-copied clipboard contents as one-shot context. The next dictation:

- **Clipboard / Streaming modes:** the context is fed both to the Whisper STT call (as the `prompt` field, biasing transcription toward proper nouns and terms) and to the refine LLM (as an additional `system` message before the user's raw transcript).
- **Live mode:** the captured context is consumed (cleared) but not used; an overlay warning indicates this.

After the dictation finishes (or is aborted), the context is cleared. The user can also manually clear it by clicking the overlay strip.

**Non-goals:** persistent context across dictations, multi-buffer context, image/RTF context, configurable double-tap window, applying context to history-replay.

## User-Facing Behavior

### Trigger

- Two `Ctrl+C` presses with the same modifier configuration, where the gap between the second press and the previous press is `≤ 500 ms`.
- The first `Ctrl+C` is **always passed through** to the foreground app (it performs the native copy as usual). The second `Ctrl+C` is also passed through, but additionally fires a `DoubleTap` event into Whisper.
- Modifier filter: `Ctrl` must be down, `Shift`/`Alt`/`Win` must be up. Numpad `C` is not accepted (only `VK_C`).
- Self-injected keystrokes (Whisper's own `Ctrl+V` paste, and the `Ctrl+C` from `selection.rs::probe_via_clipboard`) are filtered out via the `LLKHF_INJECTED` flag and never count toward the double-tap detection.
- Auto-repeat (key held down) is filtered: a keydown with `< 30 ms` since the previous keydown of the same key is treated as a repeat and ignored for double-tap purposes.
- The detector is suspended while the dictation hotkey is pressed (i.e. while a recording is in progress). Double-Ctrl+C taps during recording are silently ignored.

### Capture flow

1. `DoubleTap` event arrives.
2. A 60 ms grace delay (so the foreground app has finished writing to the clipboard).
3. Read the clipboard via `arboard`. If the read fails, returns empty/whitespace, or returns non-text content: no capture, no UI change, info-level log.
4. Build a `CapturedContext { text, captured_at, source_window }` (HWND captured for log diagnostics only).
5. Store in the in-memory `ContextStore` (single-slot, `Mutex<Option<CapturedContext>>`); a new capture overwrites any prior one.
6. Emit Tauri event `context_captured` with a preview payload `{ preview_60: String, char_count: u32 }`.

### Overlay strip

- Hidden when no context is stored.
- When a `context_captured` event arrives: render a thin strip below the pill. Strip content: `📎 "first ~60 chars of context…"`.
- After 2 s of being shown, auto-collapse to a 16 px clip-icon-only state. Mouseenter on the icon expands again. Mouseleave restarts the 2 s timer.
- Click anywhere on the strip (expanded or collapsed) calls the `clear_context` Tauri command. Backend clears the store and emits `context_cleared`. Strip animates out.
- If the **active preset's `paste_mode == Live`**, render a `⚠️` glyph next to the `📎` and a tooltip "Wird im Live-Modus nicht genutzt". Determined from `active_preset_changed` events the overlay already subscribes to.
- The strip's screen rect is included in the overlay's "expanded region" calculation (the existing 25 Hz cursor-passthrough toggle uses `set_overlay_expanded`); when the strip is visible, `set_overlay_expanded(true)` so clicks are received.

### Lifetime

- Strictly one-shot. The context is `take()`-d (consumed) at the start of `pipeline::process()` for buffered modes, and at the start of `pipeline::start_recording()` for Live mode. Both paths emit `context_consumed` so the overlay clears the strip immediately when the recording begins.
- A capture event during a recording is ignored at the source (the `ctrlc_watch` hook check), so no `context_captured` events are emitted mid-recording.
- The store survives app suspend/resume but is cleared on app exit (no disk persistence).

## Module Layout

### New modules

#### `src-tauri/src/ctrlc_watch.rs` — `#[cfg(windows)]`

Encapsulates the low-level keyboard hook. Public API:

```rust
pub enum CtrlCEvent {
    DoubleTap,
}

pub struct CtrlCWatch {
    stop: Arc<AtomicBool>,
    thread_id: Arc<AtomicU32>,
    join: Option<JoinHandle<()>>,
}

impl CtrlCWatch {
    pub fn start(tx: tokio::sync::mpsc::UnboundedSender<CtrlCEvent>, recording_flag: Arc<AtomicBool>) -> std::io::Result<Self>;
    pub fn stop(self);  // also Drop-safe
}
```

Implementation notes:

- Spawned thread: calls `SetWindowsHookExW(WH_KEYBOARD_LL, hook_proc, GetModuleHandleW(None), 0)`, then `GetMessageW` loop until `WM_QUIT`.
- The hook callback is a `extern "system"` C function. It cannot capture closures, so the `Sender`, the recording flag, and the per-key state (last keydown timestamps + last successful Ctrl+C timestamp) live in a `static OnceLock<Mutex<HookState>>` populated by `start`.
- Hook callback timing budget: Windows enforces `LowLevelHooksTimeout` (default 300 ms). Callback must do only: a flag check, a timestamp comparison, a lock-and-update on the static state, optionally a non-blocking `tx.send(...)`. No syscalls beyond `GetAsyncKeyState`. Always returns `CallNextHookEx(...)`.
- `Drop`: sets `stop` flag, calls `PostThreadMessageW(thread_id, WM_QUIT, 0, 0)`, joins the thread, then `UnhookWindowsHookEx`.
- On non-Windows builds: a no-op stub with the same public signature so `lib.rs` compiles cross-platform without `cfg` walls.

Tests: not unit-tested (hook is OS-coupled). Manual smoke test: start the app, double-tap Ctrl+C in Notepad with a selection, verify the strip appears.

#### `src-tauri/src/context.rs`

Pure-logic store and helpers. Public API:

```rust
pub struct CapturedContext {
    pub text: String,
    pub captured_at: std::time::Instant,
    pub source_window: i64,
}

pub struct ContextPreview {
    pub preview_60: String,
    pub char_count: u32,
}

pub struct ContextStore {
    inner: std::sync::Mutex<Option<CapturedContext>>,
}

impl ContextStore {
    pub fn new() -> Self;
    pub fn set(&self, ctx: CapturedContext);
    pub fn take(&self) -> Option<CapturedContext>;
    pub fn peek(&self) -> Option<ContextPreview>;
    pub fn clear(&self);
    pub fn is_set(&self) -> bool;
}

pub fn truncate_for_whisper_prompt(text: &str) -> String;
pub fn build_refine_context_message(text: &str) -> String;
```

- `truncate_for_whisper_prompt`: Whisper's `prompt` field accepts up to ~224 tokens. Conservative cut: keep the **last** 800 chars on a word boundary (i.e. trim from the start at the next whitespace). Reasoning: in an email-reply scenario, the most relevant text is at the bottom (signature, names, recent quote). If under 800 chars, return as-is.
- `build_refine_context_message`: returns `"Kontext, auf den sich der Nutzer in der nächsten Eingabe bezieht:\n\n{text}"` — German wording matches the rest of the app.
- `peek` clones a 60-char preview (truncated at char boundary, ellipsis appended if truncated) and the full character count.

Tests: full unit-test coverage for the four pure functions and the store transitions. No HTTP, no OS surface.

### Modified modules

#### `src-tauri/src/stt.rs`

`pub async fn transcribe(...)` gains an additional parameter:

```rust
pub async fn transcribe(
    &self,
    wav: &[u8],
    language: Option<&str>,
    model: &str,
    prompt: Option<&str>,  // NEW
) -> Result<TranscribeResult, SttError>;
```

When `Some`, append a `prompt` text part to the multipart form. Existing call sites pass `None` until pipeline plumbing is updated.

The `mockito` test that asserts the multipart body is extended with one new test that also exercises a non-empty `prompt` and verifies the form contains the expected field. Existing assertions stay unchanged (passing `None` remains the default).

#### `src-tauri/src/refine.rs`

`pub async fn refine(...)` and `pub async fn refine_stream(...)` each gain `context: Option<&str>`.

Message construction when `context` is `Some`:

1. `system` — preset.system_prompt (unchanged, dominant)
2. `system` — `build_refine_context_message(context)`
3. `user` — raw_text

Reasoning: keeping the preset prompt as message #1 preserves preset semantics (tone, format). The context as a separate `system` message #2 is auxiliary. The user message stays the user's actual transcript.

Mockito tests are extended to verify the system message ordering when `context` is non-empty and that the message list has length 2 (no context) or 3 (with context).

#### `src-tauri/src/pipeline.rs`

Pipeline takes the `Arc<ContextStore>` via its constructor.

`process()` (Clipboard + Streaming):

1. At the very start: `let captured = self.context_store.take();`
2. Compute `whisper_prompt: Option<String>` = `captured.as_ref().map(|c| truncate_for_whisper_prompt(&c.text))`.
3. Compute `refine_ctx: Option<&str>` = `captured.as_ref().map(|c| c.text.as_str())`.
4. For each chunk, pass `whisper_prompt.as_deref()` to `stt.transcribe`. (Whisper uses the same prompt across all chunks of a recording — this is acceptable; alternatives like sliding window are out of scope.)
5. Pass `refine_ctx` to `refine()` / `refine_stream()`.
6. Emit Tauri event `context_consumed` so the overlay clears the strip.

`start_recording()` (Live mode entry):

1. `let _captured = self.context_store.take();` (consumed but discarded).
2. Emit `context_consumed` so the overlay updates.
3. Optionally include a `live_context_skipped: true` field in the existing pipeline event for diagnostics; not required for the strip behavior because the strip already cleared on `context_consumed`.

`HistoryEntry` is extended with two new fields:

```rust
#[serde(default)]
pub context_used: bool,
#[serde(default)]
pub context_chars: u32,
```

`context_used == true` only when the context actually flowed into STT and/or refine (i.e. Clipboard/Streaming with a non-None capture). For Live with a discarded capture, `context_used` stays `false` and `context_chars == 0`.

#### `src-tauri/src/lib.rs`

At app boot:

1. Construct `let context_store = Arc::new(ContextStore::new());`.
2. Construct `let recording_flag = Arc::new(AtomicBool::new(false));` — toggled by the pipeline when a recording starts/stops; passed both to `CtrlCWatch::start` and to the existing pipeline-state plumbing if not already there.
3. Call `CtrlCWatch::start(ctrlc_tx, recording_flag.clone())`. On `Err`, log a warning and surface a settings-page banner; the rest of the app continues.
4. Spawn a Tokio task that drains `ctrlc_rx`. For each `DoubleTap`:
   - `tokio::time::sleep(Duration::from_millis(60))`.
   - Read clipboard text via `arboard::Clipboard::new()?.get_text()` (on a `spawn_blocking`).
   - If empty, whitespace, or error → log info, do nothing.
   - Else: build `CapturedContext`, call `context_store.set(...)`, emit `context_captured` Tauri event with the preview.
5. Register two new commands in `tauri::generate_handler!`:
   - `clear_context(state) -> ()` — calls `store.clear()`, emits `context_cleared`.
   - `get_context_preview(state) -> Option<ContextPreview>` — for the overlay to bootstrap if it (re)mounts after a capture.

The kill-switch setting `context_capture_enabled: bool` (default `true`, persisted in `Settings`) gates step 3. When disabled, `CtrlCWatch` is not started; the strip is permanently hidden; `clear_context` is a no-op (or returns immediately since the store is always empty).

#### Frontend

`src/lib/api.ts` gains:

```ts
export async function clearContext(): Promise<void>;
export async function getContextPreview(): Promise<ContextPreview | null>;
export type ContextPreview = { preview_60: string; char_count: number };
```

`src/routes/overlay/+page.svelte`:

- New runes:
  - `let contextPreview = $state<ContextPreview | null>(null);`
  - `let stripExpanded = $state(false);`
  - `let activePresetIsLive = $derived(...);` (already derivable from the existing active-preset state)
  - `let collapseTimer: number | null = null;`
- Event subscriptions on mount:
  - `context_captured` → set `contextPreview`, expand strip, start 2 s collapse timer.
  - `context_cleared` and `context_consumed` → set `contextPreview = null`, clear timer, animate out.
- Markup: a `<div class="context-strip">` rendered conditionally below the pill. CSS transitions for expand/collapse animations. Mouseenter/mouseleave on the strip toggle `stripExpanded` and reset the timer. Click → `clearContext()`.
- The cursor-passthrough opt-in: when `contextPreview != null`, call `setOverlayExpanded(true)` (this command already exists for the dropdown). When also dropdown-closed and no strip, `setOverlayExpanded(false)`.

`src/lib/views/Settings.svelte` (or wherever paste-mode/hotkey live): a simple toggle `Kontext per Doppel-Ctrl+C erfassen` bound to `settings.context_capture_enabled`. When toggled off, the backend stops the watch on next save+restart-recommendation banner. (For v1, requiring an app restart to apply this toggle is acceptable; document it in the toggle's helper text.)

## Settings

```rust
pub struct Settings {
    // ... existing fields
    #[serde(default = "default_true")]
    pub context_capture_enabled: bool,
}
```

Default: `true`. Stored in `%APPDATA%\whisper\config.json`. No new secrets, no new external endpoints.

No setting for the double-tap window or the auto-collapse delay in v1; constants in `ctrlc_watch.rs` and the overlay component respectively. They can be promoted to settings later if real usage demands it.

## History

`HistoryEntry` adds the two `#[serde(default)]` fields described above. Existing `history.json` entries continue to deserialize (defaults to `false` / `0`). No UI surface change in the History view in v1 — the fields are persisted only.

## Errors & Edge Cases

| Situation | Behavior |
|---|---|
| Hook install fails at startup | Log warning, settings shows "Kontext-Erfassung nicht verfügbar" banner, app otherwise works |
| Clipboard contains image / file / non-text | No capture, info-level log only |
| First Ctrl+C was a no-op (no selection) | Stale clipboard text is captured; user notices via the strip preview and clears with one click |
| User captures context A, then captures B without dictating | B overwrites A; strip refreshes to B's preview |
| User captures context, then no dictation for hours | Context persists in memory until app exit, manual clear, or next dictation |
| Whisper's own `Ctrl+V` paste keystroke | `LLKHF_INJECTED` filtered → not counted toward double-tap detection |
| `selection.rs::probe_via_clipboard` sends `Ctrl+C` | Same: injected, filtered |
| Double-tap during a recording | Ignored at the hook layer (recording_flag check) |
| Double-tap with kill-switch off | Hook isn't installed, nothing happens |
| Live mode preset receives a captured context | Context consumed-and-discarded; strip clears; ⚠️ on the strip warned beforehand |
| Antivirus blocks `WH_KEYBOARD_LL` | Same as "hook install fails" — graceful fallback |
| Clipboard has > 50 KB of text | Stored as-is in memory; truncation only happens for the Whisper prompt path; refine LLM gets the full text and the user pays the token cost (visible in History) |

## Testing

- `context.rs`: full unit-test coverage. `ContextStore` (set/take/peek/clear/is_set transitions), `truncate_for_whisper_prompt` (under-limit, over-limit-with-whitespace, over-limit-no-whitespace, multi-byte chars on the boundary), `build_refine_context_message` (formatting, empty, multiline).
- `stt.rs`: extend the existing mockito test set with one new case asserting that passing `prompt = Some("…")` adds a `prompt` form field. Existing tests assert behavior with `prompt = None` and stay green unchanged.
- `refine.rs`: extend mockito tests for both `refine` and `refine_stream` with cases asserting the system-message ordering and count when `context` is `Some` vs. `None`.
- `ctrlc_watch.rs`: not unit-tested. Manual smoke test in QA checklist:
  1. App running, no context. Open Notepad, select "Hallo Welt", press Ctrl+C twice within 0.5 s. Strip appears with `📎 "Hallo Welt"`.
  2. Wait 2 s. Strip collapses to a clip icon. Hover. Strip expands. Mouseleave. Strip collapses again.
  3. Click the strip. Strip disappears.
  4. Capture context, then start a Clipboard-mode dictation. Verify in `history.json` that `context_used: true` and the dictation result reflects the context (proper-noun bias visible).
  5. Capture context, then start a Live-mode dictation. Verify `context_used: false`, strip cleared at recording start, and the captured context is gone.
  6. Toggle `context_capture_enabled` off, restart, verify double-Ctrl+C does nothing.
- `pipeline.rs`: integration-tested manually as before; no new automated coverage.

## Out of Scope (v1)

- Configurable double-tap window
- Persisting context across app restarts
- Multi-buffer or named contexts
- Image/RTF/HTML context (only `text/plain` clipboard)
- Showing the captured context in the History view
- Cross-platform support (Windows-only feature)
- Realtime API `session.update.input_audio_transcription.prompt` for Live mode
