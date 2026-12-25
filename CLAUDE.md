# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project

Murmel is a Windows-only push-to-talk dictation app: hold a global hotkey, speak, release; audio goes to OpenAI for transcription, optionally through an LLM refine step, and the text is pasted into the focused text field. (The repo and Cargo crate are still named `whisper`; the user-facing rebrand to "Murmel" lives in `productName`, window titles, icons, and the `%APPDATA%\murmel\` data dir.) Architecture and feature decisions are spec'd in `docs/superpowers/specs/2026-04-27-whisper-design.md` and the implementation plan in `docs/superpowers/plans/2026-04-27-whisper-implementation.md` — read those first when picking up new work.

## Commands

**Cargo PATH on Windows:** rustup installs to `~/.cargo/bin`, but a Git Bash shell that was already open before installation doesn't have it. Either open a fresh shell or prefix every cargo invocation with `export PATH="$HOME/.cargo/bin:$PATH"`. The Tauri CLI (`npm run tauri ...`) will fail with "program not found: cargo" if PATH isn't set up.

| Task | Command |
|---|---|
| Run dev (frontend hot-reload + cargo build) | `npm run tauri dev` |
| Build production .msi (local, unsigned) | `npm run tauri build -- --config src-tauri/tauri.unsigned.conf.json` |
| Build production .msi (signed, with updater artifacts) | set `TAURI_SIGNING_PRIVATE_KEY` to the key file's content (a path is not accepted) and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` to empty, then `npm run tauri build` |
| Type-check the Svelte/TS frontend | `npm run check` |
| Run all backend tests | `cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=1` |
| Run one backend test module | `cargo test --manifest-path src-tauri/Cargo.toml stt::tests` |
| Compile-check the backend without running tests | `cargo check --manifest-path src-tauri/Cargo.toml` |

The `--test-threads=1` matters for `stt::tests` because the retry tests use real `tokio::time::sleep` and step on each other's mockito servers when run in parallel.

Logs land at `%APPDATA%\murmel\logs\murmel.log`. The dev terminal does NOT see Rust stderr — Tauri detaches it. When debugging "nothing is happening," always read the log file.

## Architecture

### Crate layout
- `src-tauri/` — Rust backend, Tauri 2 host. `[lib] name = "whisper_lib"`, the binary `main.rs` just calls `whisper_lib::run()`.
- `src/` — SvelteKit (Svelte 5 with runes) frontend with `adapter-static` + SPA fallback. Two routes: `/` (settings window) and `/overlay` (the floating pill).

### Backend modules (`src-tauri/src/`)

The pipeline is decomposed into focused single-responsibility modules wired together in `lib.rs`:

- `presets` — `Preset` and `PresetStore` types + CRUD. Pure logic.
- `settings` — `Settings` struct + JSON load/save with version checks. Includes `PasteMode` enum: `Clipboard`, `Streaming`, `Live`. Persisted to `%APPDATA%\murmel\config.json`.
- `secrets` — `SecretStore` trait. `KeyringStore` uses `keyring` crate's `windows-native` feature (the bare `keyring = "3"` ships a no-op store; the feature flag is load-bearing). `InMemoryStore` is the test fake.
- `stt` — Batch transcription client with retry logic (mockito-tested) for OpenAI and Mistral. `SttProvider::for_model` picks the provider from the model id (`voxtral-*` → Mistral, else OpenAI); both use the OpenAI-shaped `/v1/audio/transcriptions`. Mistral has no free-text `prompt`, so the app-rule glossary goes out as repeated `context_bias` terms (`glossary_terms`). Reads the provider's API key from a `SecretStore` on every call so UI changes don't require restart.
- `refine` — OpenRouter chat-completions client. Has both a non-streaming `refine()` returning the full text + usage, and a streaming `refine_stream()` that yields content deltas via SSE for the Streaming paste mode. Falls back to OpenAI's chat endpoint with `gpt-4o-mini` if the OpenRouter key is missing.
- `audio` — `Recorder` wraps `cpal`. **Critical:** `cpal::Stream` is `!Send`, which is why the pipeline runs on a dedicated thread with a `tokio::task::LocalSet` instead of the multi-threaded Tauri runtime. Also contains `to_16k_mono` (downsample for Whisper upload), `split_for_upload` (silence-aware chunking for >25 MB recordings), and pure-logic `rms` / `encode_wav`.
- `hotkey` — `HotkeyDispatcher` owns one `GlobalHotKeyManager` and one reader thread. Per-binding mpsc channels are routed by hotkey id. **Each `HotkeyService` listening to the global event receiver consumes events MPMC-style**, so multiple registrations can't each have their own listener thread — events go to whichever thread happens to be polling. The dispatcher centralises this.
- `pricing` — Per-model rate tables. Whisper is per-minute; `gpt-4o-(mini-)transcribe` use the simplified per-minute rates from OpenAI's pricing page; chat models use per-1M-token rates.
- `realtime` — WebSocket client for live transcription with two dialects behind one `RealtimeSession`, picked from the live model id like `stt`. OpenAI: Realtime API GA interface at `wss://api.openai.com/v1/realtime?intent=transcription`, no server VAD (`turn_detection: null`), the client commits once when the hotkey is released. Mistral: `wss://api.mistral.ai/v1/audio/transcriptions/realtime?model=…`, wait for `session.created` before `session.update`, `input_audio.append` / `input_audio.end`, final text in `transcription.done`. Both emit transcript deltas plus a final `Completed`.
- `inject` — Two strategies: `inject()` saves clipboard → sets text → sends Ctrl+V → restores clipboard. `EnigoKeystroke::type_text()` types Unicode character-by-character for streaming/live modes. Both go through `Clipboard` and `Keystroke` traits so pipeline code is mockable.
- `history` — Append-only log of dictations to `%APPDATA%\murmel\history.json` (rolling 200 entries). Each entry stores raw + final text, audio duration, costs (STT and refine separately), bytes sent/received, and the model used.
- `pipeline` — The orchestrator. `run_loop` holds an `ActiveRecording { rec, started, live: Option<LiveCtx> }` state and toggles on each non-debounced hotkey press. `start_recording` starts the recorder first and, when live transcription is on (setting `live_transcription`, always in Live paste mode), spawns `run_live_session`, which connects the WebSocket in parallel and pumps audio; queued chunks are flushed once the socket is up. Deltas go to the overlay as `Preview` events (Clipboard / Streaming) or are typed (Live). `finish_recording` runs after release: it commits, waits for the final transcript, and falls back to `transcribe_batch` (downsample to 16 kHz mono → split into ~10-min chunks at silence boundaries → upload each) on the locally buffered audio if the session failed, timed out, or was disabled. `finish_with_raw` then refines and clipboard-pastes or stream-types. Session problems never emit `PipelineEvent::Error` during recording (that would drop the ESC hotkey and the overlay's recording state); they are stored as `Timings.live_fallback_reason`.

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
- Model comes from the `live_model` setting (default `gpt-live-transcribe`). Audio is resampled to 24 kHz mono PCM16 from `audio.rs`'s chunk-sink fork (a parallel `mpsc::UnboundedSender<Vec<i16>>` that doesn't disturb the buffered recording path).
- `session.update` with `session.type: "transcription"` configures the session. `gpt-live-transcribe` emits `conversation.item.input_audio_transcription.delta` while audio is appended and `.completed` after `input_audio_buffer.commit`. It takes `languages` (array), not `language`. A rejected `session.update` arrives as an `error` event, not as a failed connect.
- The old Beta interface (`OpenAI-Beta: realtime=v1`, `transcription_session.update`) was shut down by OpenAI in May 2026.
- Bytes sent (PCM to server) and bytes received (transcript deltas) are accumulated in `LiveShared` and surfaced into the history entry. On batch fallback, cost and bytes of both attempts are summed.

### Releases and self-update
- `update` wraps `tauri-plugin-updater`: `check_on_startup` runs once in the background (skipped in debug builds), remembers a found update in `UpdateStore` and emits `update_available`. Commands `update_pending`, `update_check`, `update_install`. The overlay shows an update chip in the pill until the first recording starts; General settings has an Updates card. Everything goes through Rust commands, so no updater capability is needed.
- The feed URL and the signing public key are in `tauri.conf.json` under `plugins.updater`. The feed is the `latest.json` asset of the newest GitHub Release, so the repo's releases must be publicly readable.
- Releasing: push a tag `vMAJOR.MINOR.PATCH`. The workflow writes that version into `tauri.conf.json` (the tag is the only source of the version; the checked-in `version` fields are placeholders), builds and signs the MSI, runs `scripts/make-update-feed.mjs` to write `latest.json`, and publishes all three files as a GitHub Release. MSI versions must be plain numeric, so no `-beta` tags.
- The private signing key is the GitHub secret `TAURI_SIGNING_PRIVATE_KEY` (no password). Losing it means installed copies can never be updated again, because they only accept installers signed with it. `bundle.createUpdaterArtifacts` makes `tauri build` fail without the key; non-release builds therefore pass `--config src-tauri/tauri.unsigned.conf.json`.

## Testing conventions
- Unit tests live in the same file under `#[cfg(test)] mod tests`.
- HTTP-based modules (`stt`, `refine`) use `mockito::Server::new_async()` for fake endpoints.
- The pipeline is too integration-heavy for unit tests; verify changes by running `cargo test` for the modules you touched plus a manual `tauri dev` smoke run.

## Conventions for changes
- Win32-specific code goes inside `#[cfg(windows)]` blocks. Don't pull in the `windows` crate without a real need; prefer Tauri's cross-platform APIs first.
- Backend commands that mutate settings should emit an event so the overlay/UI can refresh (`active_preset_changed`, `presets_changed`).
- Costs added for new STT/refine providers belong in `pricing.rs`'s per-model tables, with the actual public rate as the source of truth.
- New `HistoryEntry` fields must be `#[serde(default)]` so existing `history.json` from prior versions still parses.
