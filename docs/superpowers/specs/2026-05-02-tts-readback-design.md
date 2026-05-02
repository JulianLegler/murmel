# TTS Readback — Design

**Date:** 2026-05-02
**Status:** Approved (brainstorming)
**Related:** `2026-04-29-context-capture-design.md`

## Goal

Let the user have any text they have captured into the dictation context (via the existing Ctrl+C+C double-tap workflow) read back to them aloud. Trigger is a new dedicated hotkey **and** a new 🔊 button on the existing context strip above the pill. The existing context-capture workflow stays unchanged — TTS reads the same context that the next dictation would consume, but reading does **not** consume the context.

## Non-Goals

- No TTS for arbitrary clipboard or selection — only the captured context.
- No multiple TTS providers in v1 — OpenAI only. The module boundaries leave room for a second provider later.
- No streaming PCM playback in v1 — the full MP3 is fetched, then played.
- No per-preset TTS configuration — voice/hotkey are global.

## User-Visible Behaviour

1. User selects text somewhere, presses **Ctrl+C+C** (existing). The 📎 strip appears above the pill with a preview.
2. User presses the new TTS hotkey (default **Ctrl+Shift+Space**) **or** clicks the new 🔊 button on the strip.
3. The strip's button changes from 🔊 (idle) → ⏳ (synthesising) → ⏸ (playing) → ▶ (paused) and back to 🔊 (finished).
4. While playing: pressing the TTS hotkey or clicking the button **pauses**. Pressing again **resumes**. (`A3` from brainstorming.)
5. While playing or paused: pressing the dictation hotkey **stops** TTS hard and starts recording (`B1`). Prevents the mic from picking up the synthesised voice.
6. The captured context is **not consumed** by TTS. The same context can be read multiple times and is still available for the next dictation's refine step. Only the existing teardown paths (manual click on the strip, `context_consumed`, `context_cleared`) clear it.
7. The history view shows TTS playbacks alongside dictations, with character count and cost.

## Architecture

### New backend modules (`src-tauri/src/`)

#### `tts.rs`
OpenAI Speech client. Mirrors `stt.rs` patterns.

```rust
pub struct OpenAiTts<S: SecretStore> { /* secret store + base URL */ }

pub struct TtsResponse {
    pub mp3_bytes: Vec<u8>,
    pub bytes_received: u64,
    pub chars: u32,
    pub model: String,
    pub voice: String,
}

impl<S: SecretStore> OpenAiTts<S> {
    pub async fn synthesize(
        &self,
        text: &str,
        voice: &str,
        model: &str,
    ) -> Result<TtsResponse, TtsError>;
}
```

- Endpoint: `POST {base}/v1/audio/speech` with body `{ model, voice, input, response_format: "mp3" }`.
- Reads API key from the `SecretStore` on every call (no restart needed after key change).
- Retries 3× with exponential backoff on 5xx and network errors, same as `stt.rs`. No retry on 4xx.
- Mockito-tested.

#### `playback.rs`
Thin wrapper around `rodio` (~6 transitive crates: `symphonia` for MP3 decode, `cpal` we already have).

```rust
pub struct Player { /* OutputStream + Sink + Arc<AtomicU8> state */ }

pub enum PlayerState { Idle, Playing, Paused, Finished }

impl Player {
    pub fn new() -> Result<Self, PlaybackError>;
    pub fn play(&self, mp3_bytes: Vec<u8>) -> Result<(), PlaybackError>;
    pub fn append(&self, mp3_bytes: Vec<u8>) -> Result<(), PlaybackError>; // chunked long text
    pub fn pause(&self);
    pub fn resume(&self);
    pub fn stop(&self);
    pub fn state(&self) -> PlayerState;
    pub fn on_finished(&self, cb: impl Fn() + Send + 'static);
}
```

A single `Player` instance is constructed at app start and held in app state. The `Sink` is dropped only on app shutdown; `stop()` clears it without dropping the underlying `OutputStream` so subsequent plays don't have device-init latency.

#### `tts_service.rs`
Glue between hotkey/UI events and the player. Holds:

- `Arc<Mutex<TtsServiceState>>` — current state (`Idle | Synthing | Playing | Paused`).
- Channels into the synth task (so a recording-start can cancel an in-flight synthesis before playback begins).
- `pub fn handle_press(state: TtsServiceState, has_context: bool) -> Action` — pure function; tested against a table.

### Modified backend modules

#### `settings.rs`
Add (with `#[serde(default)]` so existing `config.json` parses):

```rust
pub struct TtsSettings {
    pub voice: String,           // default "alloy"
    pub model: String,           // default "gpt-4o-mini-tts"  (not user-editable in v1, but stored so a later toggle is trivial)
    pub hotkey: HotkeyBinding,   // default { modifiers: ["Ctrl","Shift"], key: "Space" }
}

pub struct Settings {
    /* ...existing fields... */
    #[serde(default)]
    pub tts: TtsSettings,
}
```

Default model `gpt-4o-mini-tts` (newest, best quality/cost). Voice list (frontend dropdown source of truth):
`alloy, ash, ballad, coral, echo, fable, nova, onyx, sage, shimmer, verse`.

#### `pricing.rs`
Add per-model TTS rate. `gpt-4o-mini-tts` charges per audio token (output). For the simplified history-cost display we use the per-character approximation from OpenAI's pricing page (current public rate as of writing: `$0.60/1M input chars + $12/1M audio tokens`, ≈ a fixed per-character cost — exact formula verified during implementation against the model's published pricing page). Add a `tts_cost(model, chars: u32) -> f64` function, table-driven.

#### `history.rs`
History is SQLite-backed (`history.db` in `%APPDATA%\murmel\`). Schema changes:

1. Add a `kind` column (`TEXT NOT NULL DEFAULT 'dictation'`) to discriminate `dictation` vs `tts` rows.
2. Add nullable TTS-specific columns: `tts_chars INTEGER`, `tts_voice TEXT`, `tts_model TEXT`, `tts_cost_usd REAL`.
3. Migration: `apply_schema` runs `ALTER TABLE history ADD COLUMN ...` for each new column, ignoring "duplicate column" errors so it's idempotent on existing DBs.

`HistoryEntry` and `CostInfo` get the new fields with `#[serde(default)]` and `Option<T>` types so they're absent for dictation rows. `HistoryStore::append_tts(meta: TtsMeta)` is a separate entry-point that writes a `kind='tts'` row with `raw`/`final_text` set to the synthesised text and the dictation-specific columns left at default. `select_all` reads the new columns and routes them into the typed entry.

```rust
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HistoryKind {
    Dictation,
    Tts,
}

impl Default for HistoryKind {
    fn default() -> Self { HistoryKind::Dictation }
}

pub struct TtsMeta {
    pub text: String,
    pub chars: u32,
    pub voice: String,
    pub model: String,
    pub cost_usd: f32,
    pub bytes_received: u64,
}
```

Old rows (no `kind` column written) get `'dictation'` from the `DEFAULT` clause; in-flight reads of pre-migration JSON-imported entries get `Default::default()` from the Rust side.

#### `lib.rs`
- Construct one `Player` and one `TtsService` at startup; store in app state.
- Register a second `HotkeyService` for `settings.tts.hotkey`, parallel to the dictation hotkey. The existing `HotkeyDispatcher` already supports multiple per-binding channels.
- Add Tauri commands:
  - `tts_play_or_toggle()` — called by the 🔊 button. Goes through the same `handle_press` path as the hotkey.
  - `tts_state_get()` — called on overlay mount to bootstrap the button icon.
- In `pipeline.rs::start_recording`, **first** line: `player.stop()` and emit `tts_state(idle)`. Idempotent if already idle.
- Add to `tauri::generate_handler!` list.
- Emit `tts_state` events: `{ kind: "idle" | "synthing" | "playing" | "paused" | "error", message?: string }`.

### Frontend changes

#### `src/lib/api.ts`
- Add wrappers for `tts_play_or_toggle`, `tts_state_get`.
- Extend the `Settings` TS interface with `tts: TtsSettings`.

#### `src/routes/overlay/+page.svelte` — context strip
The existing `<button class="context-strip">` (whole strip is one click-to-clear button) becomes a flex container `<div>` with three children:

```
[ 🔊/⏸/▶/⏳ button ]  [ 📎 + preview text — click to clear ]  [ optional × ]
```

- The TTS button uses `e.stopPropagation()` so clicking it doesn't also clear the context.
- Icon driven by a new `$state` `ttsState: "idle" | "synthing" | "playing" | "paused"` updated by a `tts_state` event listener. `onMount` calls `api.ttsStateGet()` to bootstrap correctly if the overlay was hidden while a playback was in flight.
- Disabled (greyed out) when `contextPreview === null` (which is also when the strip itself is hidden, so this is mostly defensive — applies if we later show the strip empty).

#### Settings UI
Add a TTS section to the existing settings view:
- Voice dropdown (eleven OpenAI voices).
- Hotkey-rebind input (reuse the same component used for the dictation hotkey).

### Long-text chunking

OpenAI's Speech endpoint hard-limits input to 4096 characters per request. When `context.text.len() > 4096`:

1. Split at sentence/paragraph boundaries via a pure helper `split_into_tts_chunks(&str) -> Vec<&str>` in `tts.rs` (regex on `[.!?]\s+` or `\n\n`, prefer the latest boundary ≤ 4096). Pure function, table-tested.
2. Synthesize chunks sequentially (not parallel — keeps order obvious and simplifies cost accounting).
3. As each chunk's bytes arrive, `player.append(bytes)` queues it onto the existing sink — playback starts after the **first** chunk and continues seamlessly into the next.
4. Pause/resume/stop applies to the whole queue (rodio's Sink semantics).
5. History entry sums chars + bytes_received across chunks, single entry per playback.

## Data Flow

### Trigger (hotkey or 🔊 button)

```
press
  → tts_service.handle_press()
  → match state:
      Idle      → if !has_context: emit tts_state(idle) + brief toast, return
                   else: state = Synthing, emit tts_state(synthing), spawn synth task
      Synthing  → ignore (debounce)
      Playing   → player.pause(), state = Paused, emit tts_state(paused)
      Paused    → player.resume(), state = Playing, emit tts_state(playing)

synth task:
  1. read context text via ContextStore::peek_text() (NOT take() — TTS does not consume context)
  2. chunk if > 4096 chars
  3. for each chunk: tts.synthesize(...) → bytes
        check cancel_flag — if set, abort, but still log accrued cost to history
        player.play(bytes) on first chunk, player.append(bytes) on subsequent
  4. state = Playing, emit tts_state(playing)
  5. on sink finished: state = Idle, emit tts_state(idle), append history entry
```

### Recording starts during TTS

```
pipeline::start_recording first line:
  player.stop()
  tts_service.cancel()  // sets cancel_flag and transitions state to Idle
  emit tts_state(idle)
  ... existing recording start
```

### Settings reload
Voice/model: read fresh from `settings_arc` on each synth call. No restart needed.
Hotkey: rebind uses the same path as the dictation hotkey rebind (re-register via `HotkeyDispatcher`).

## Error Handling

| Failure | Behaviour |
|---|---|
| Network / 5xx | 3× retry with backoff (mirrors `stt.rs`). Final failure → `tts_state(error, msg)`, overlay shows `⚠ TTS: <msg>` for 3 s. |
| 401 (bad key) | No retry. Error event with "API-Key fehlt — in Settings setzen". |
| 429 | Retry with longer backoff. |
| Body > 4096 chars | Not an error — chunked. |
| `rodio` decode error | Error event, state → Idle. |
| No audio output device | Logs + error event. Hotkey is not blocked. |
| 2nd press during Synthing | Ignored (debounce). |
| Recording during Synthing | Synth task aborts after current chunk, accrued cost still logged for transparency. |
| Empty/whitespace context | Cannot occur — `ctrlc_watch` rejects empty captures upstream. Not handled. |

## Tests

- `tts.rs`: mockito tests for success, 401 (no retry), 429 (retry), 5xx+retry, network error, empty body. Mirrors `stt::tests`. **Must use `--test-threads=1`** because of shared mockito-server lifecycle.
- `tts_service` state machine: pure `handle_press(state, has_context) -> Action` tested against a table covering every (state × has_context × press) combination.
- `pricing.rs`: assert `tts_cost("gpt-4o-mini-tts", 1000) ≈ <expected>` against current rate.
- `history.rs`: open a temp DB, insert one dictation + one TTS entry via `append`/`append_tts`, snapshot, assert both round-trip with correct `kind`. Assert idempotent schema migration: open, write, close, re-open same DB without errors.
- `playback.rs`: pure helpers (e.g. chunk-boundary splitter for long text) get unit tests. The `rodio` wrapper itself is verified manually via `tauri dev`.
- Integration (recording cancels TTS, hotkey rebind): manual smoke test via `tauri dev`, no unit test.

## Open Questions / Decisions Deferred

- **Exact `gpt-4o-mini-tts` pricing formula**: OpenAI's pricing page distinguishes input chars from audio tokens. Whether the simplified per-char approximation in `pricing.rs` is "good enough" depends on how the user judges the history's cost column accuracy. Picked at implementation time after checking the live pricing page.
- **Streaming PCM playback** (sub-second first-token latency) is deferred. Revisit if 1–3 s synth latency feels bad in practice.
- **ElevenLabs / second provider**: out of scope for v1; the trait-style boundaries in `tts.rs` (single concrete impl for now) make adding one later straightforward.
