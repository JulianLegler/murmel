# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project

Murmur is a Windows-only push-to-talk dictation app: hold a global hotkey, speak, release; audio goes to OpenAI for transcription, optionally through an LLM refine step, and the text is pasted into the focused text field. (The repo and Cargo crate are still named `whisper`; the user-facing rebrand to "Murmur" lives in `productName`, window titles, icons, and the `%APPDATA%\murmur\` data dir.) Architecture and feature decisions are spec'd in `docs/superpowers/specs/2026-04-27-whisper-design.md` and the implementation plan in `docs/superpowers/plans/2026-04-27-whisper-implementation.md` — read those first when picking up new work.

## Commands

**Cargo PATH on Windows:** rustup installs to `~/.cargo/bin`, but a Git Bash shell that was already open before installation doesn't have it. Either open a fresh shell or prefix every cargo invocation with `export PATH="$HOME/.cargo/bin:$PATH"`. The Tauri CLI (`npm run tauri ...`) will fail with "program not found: cargo" if PATH isn't set up.

| Task | Command |
|---|---|
| Run dev (frontend hot-reload + cargo build) | `npm run tauri dev` |
| Build production .msi | `npm run tauri build` |
| Type-check the Svelte/TS frontend | `npm run check` |
| Run all backend tests | `cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=1` |
| Run one backend test module | `cargo test --manifest-path src-tauri/Cargo.toml stt::tests` |
| Compile-check the backend without running tests | `cargo check --manifest-path src-tauri/Cargo.toml` |

The `--test-threads=1` matters for `stt::tests` because the retry tests use real `tokio::time::sleep` and step on each other's mockito servers when run in parallel.

Logs land at `%APPDATA%\murmur\logs\murmur.log`. The dev terminal does NOT see Rust stderr — Tauri detaches it. When debugging "nothing is happening," always read the log file.

## Architecture

### Crate layout
- `src-tauri/` — Rust backend, Tauri 2 host. `[lib] name = "whisper_lib"`, the binary `main.rs` just calls `whisper_lib::run()`.
- `src/` — SvelteKit (Svelte 5 with runes) frontend with `adapter-static` + SPA fallback. Two routes: `/` (settings window) and `/overlay` (the floating pill).

### Backend modules (`src-tauri/src/`)

The pipeline is decomposed into focused single-responsibility modules wired together in `lib.rs`:

- `presets` — `Preset` and `PresetStore` types + CRUD. Pure logic.
- `settings` — `Settings` struct + JSON load/save with version checks. Includes `PasteMode` enum: `Clipboard`, `Streaming`, `Live`. Persisted to `%APPDATA%\murmur\config.json`.
- `secrets` — `SecretStore` trait. `KeyringStore` uses `keyring` crate's `windows-native` feature (the bare `keyring = "3"` ships a no-op store; the feature flag is load-bearing). `InMemoryStore` is the test fake.
- `stt` — OpenAI Whisper API client with retry logic (mockito-tested). Reads the API key from a `SecretStore` on every call so UI changes don't require restart.
- `refine` — OpenRouter chat-completions client. Has both a non-streaming `refine()` returning the full text + usage, and a streaming `refine_stream()` that yields content deltas via SSE for the Streaming paste mode. Falls back to OpenAI's chat endpoint with `gpt-4o-mini` if the OpenRouter key is missing.
- `audio` — `Recorder` wraps `cpal`. **Critical:** `cpal::Stream` is `!Send`, which is why the pipeline runs on a dedicated thread with a `tokio::task::LocalSet` instead of the multi-threaded Tauri runtime. Also contains `to_16k_mono` (downsample for Whisper upload), `split_for_upload` (silence-aware chunking for >25 MB recordings), and pure-logic `rms` / `encode_wav`.
- `hotkey` — `HotkeyDispatcher` owns one `GlobalHotKeyManager` and one reader thread. Per-binding mpsc channels are routed by hotkey id. **Each `HotkeyService` listening to the global event receiver consumes events MPMC-style**, so multiple registrations can't each have their own listener thread — events go to whichever thread happens to be polling. The dispatcher centralises this.
- `pricing` — Per-model rate tables. Whisper is per-minute; `gpt-4o-(mini-)transcribe` use the simplified per-minute rates from OpenAI's pricing page; chat models use per-1M-token rates.
- `realtime` — OpenAI Realtime API (WebSocket) client for the `Live` paste mode: streams PCM16 audio to `wss://api.openai.com/v1/realtime?intent=transcription` and emits transcript deltas. Uses `server_vad` turn detection so deltas arrive while the user is still speaking.
- `inject` — Two strategies: `inject()` saves clipboard → sets text → sends Ctrl+V → restores clipboard. `EnigoKeystroke::type_text()` types Unicode character-by-character for streaming/live modes. Both go through `Clipboard` and `Keystroke` traits so pipeline code is mockable.
- `history` — Append-only log of dictations to `%APPDATA%\murmur\history.json` (rolling 200 entries). Each entry stores raw + final text, audio duration, costs (STT and refine separately), bytes sent/received, and the model used.
- `pipeline` — The orchestrator. `run_loop` holds an `ActiveRecording { rec, started, live: Option<LiveCtx> }` state and toggles on each non-debounced hotkey press. `process()` runs after a buffered (Clipboard / Streaming) recording: downsamples to 16 kHz mono → splits into ~10-min chunks at silence boundaries → transcribes each → branches on `paste_mode` to clipboard-paste or stream-type the text. Live mode bypasses `process()` entirely; `start_recording` opens the WebSocket and wires audio/event drains.

### Tauri-specific gotchas
- The overlay window (`overlay` label) is a fixed-size 340×240 transparent always-on-top window. Click-through (`set_ignore_cursor_events`) is toggled by a 25 Hz Rust polling thread that checks the cursor against the pill's screen rect; the dropdown's full-window region is opted in via the `set_overlay_expanded` command + an atomic flag. Resizing the window per-interaction caused a frame-glitch and was abandoned.
- The overlay HWND is given `WS_EX_NOACTIVATE` (Win32) so clicking the pill never steals focus from the user's editor — otherwise the streamed/typed keystrokes would land in the WebView.
- The main (settings) window's `CloseRequested` is intercepted to `hide()` instead of destroy, so the tray's "Settings" item can re-show the same instance instead of finding nothing.
- Capabilities (`src-tauri/capabilities/default.json`) must include both `"main"` AND `"overlay"` in the `windows` array, plus `core:tray:default` and `core:menu:default`. Missing them silently breaks event listening on the overlay or tray menu rendering.
- Tauri's `set_size` and `set_position` are NOT atomic. We don't use them on the overlay anymore. If you need to resize a window in the future, expect a one-frame visual glitch unless you do `SetWindowPos` directly via `windows-rs` (see git history for the abandoned approach).

### Frontend
- Svelte 5 runes (`$state`, `$derived`, `$effect`). No legacy stores.
- `src/lib/api.ts` is the single Tauri command wrapper layer. Adding a backend command means adding a method here AND registering it in `lib.rs::run`'s `tauri::generate_handler!` list.
- The overlay listens to `pipeline` events for status/level updates, `active_preset_changed` for the dropdown active marker, and `presets_changed` to reload the preset list when settings save.

### Realtime / Live mode notes
- Uses `gpt-4o-mini-transcribe` model. Audio resampled to 24 kHz mono PCM16 inline in the cpal callback path via `audio.rs`'s chunk-sink fork (a parallel `mpsc::UnboundedSender<Vec<i16>>` that doesn't disturb the buffered recording path).
- `transcription_session.update` configures `server_vad` so the server emits `conversation.item.input_audio_transcription.delta` events while the user is still speaking. Without `server_vad`, the server only transcribes after `input_audio_buffer.commit`.
- Bytes sent (PCM to server) and bytes received (transcript deltas) are accumulated in per-session `Arc<AtomicU64>` counters and surfaced into the history entry.

## Testing conventions
- Unit tests live in the same file under `#[cfg(test)] mod tests`.
- HTTP-based modules (`stt`, `refine`) use `mockito::Server::new_async()` for fake endpoints.
- The pipeline is too integration-heavy for unit tests; verify changes by running `cargo test` for the modules you touched plus a manual `tauri dev` smoke run.

## Conventions for changes
- Win32-specific code goes inside `#[cfg(windows)]` blocks. Don't pull in the `windows` crate without a real need; prefer Tauri's cross-platform APIs first.
- Backend commands that mutate settings should emit an event so the overlay/UI can refresh (`active_preset_changed`, `presets_changed`).
- Costs added for new STT/refine providers belong in `pricing.rs`'s per-model tables, with the actual public rate as the source of truth.
- New `HistoryEntry` fields must be `#[serde(default)]` so existing `history.json` from prior versions still parses.
