# Whisper — Design Spec

**Date:** 2026-04-27
**Status:** Draft v1, awaiting user review

## Overview

A native Windows desktop app — working title **Whisper** — that provides Wispr-Flow-style push-to-talk dictation system-wide. The user holds a global hotkey, speaks, releases — the audio is transcribed via OpenAI Whisper, optionally refined by an LLM via OpenRouter according to a user-selected preset, and pasted into whatever text field currently has focus.

**Non-goals:** cross-platform support, local STT models, live streaming transcription, dictation history, telemetry, auto-updates. See *Out-of-Scope* below.

## Tech Stack

- **Tauri 2** — Rust backend, web frontend (settings window + overlay).
- **Frontend:** Svelte or plain HTML/TS — UI surface is small.
- **Target:** Windows 10/11 only. Distributed as `.msi` bundle.

## Architecture

The app is decomposed into focused Rust modules. Each has one responsibility, a narrow public interface, and is independently testable where it does not require OS/hardware access.

| Module | Responsibility | Key crate |
|---|---|---|
| `hotkey` | Register the global push-to-talk hotkey, emit press/release events | `global-hotkey` |
| `audio` | Capture microphone input as 16 kHz mono PCM into an in-memory buffer; emit RMS level samples for the overlay | `cpal` + `hound` |
| `stt` | POST audio buffer to OpenAI Whisper API, return transcript | `reqwest` |
| `refine` | POST text + preset prompt to OpenRouter chat-completions, return refined text | `reqwest` |
| `inject` | Save clipboard → set new clipboard → send `Ctrl+V` → restore clipboard | `arboard` + `enigo` |
| `overlay` | Floating, transparent, always-on-top pill window showing recording state and audio level | Tauri window + frontend |
| `settings` | Persist non-secret config to `%APPDATA%\whisper\config.json`; secrets to Windows Credential Manager | `tauri-plugin-store` + `keyring` |
| `presets` | Manage refinement presets (CRUD, active selection, custom prompts) | pure Rust |
| `tray` | System tray icon + menu (active preset, settings, quit) | `tauri-plugin-tray` |

**Communication:** modules expose async Rust APIs to a thin orchestrator. Frontend (settings, overlay) talks to the backend via Tauri commands and events. The recording/transcription/refine/inject pipeline runs entirely in the backend; the frontend only renders status events.

**Concurrency:** Tokio-based async. Each dictation invocation has its own pipeline instance with a unique ID, so a new dictation can start while a previous one is still being refined.

## Data Flow — One Dictation Cycle

1. **Hotkey press** — `hotkey` emits press event.
   - Overlay shows pill: "Recording…" with animated audio level.
   - `audio` starts capture: 16 kHz mono PCM into in-memory buffer; emits RMS samples ~every 50 ms to the overlay.
2. **Hotkey release** — `hotkey` emits release event.
   - `audio` stops, finalises a WAV buffer in RAM. Hard cap: 5 minutes (auto-stop with overlay notice "Max duration reached").
   - If buffer < 300 ms: silently abort (user just tapped the key).
   - Overlay status: "Transcribing…".
3. **STT** — `stt` posts WAV via multipart to OpenAI Whisper (`/v1/audio/transcriptions`). Language from settings (or `auto`).
   - Returns raw transcript string.
   - If active preset is `Raw`, skip step 4 and go to inject.
4. **Refine** — `refine` posts transcript to OpenRouter chat-completions with the preset's system prompt. Overlay status: "Refining…".
   - Returns refined text.
   - On any refine error: fall back to raw transcript and show "Refine failed — pasted raw" for 2 s.
5. **Inject** — `inject`:
   1. Save current clipboard contents (text + format).
   2. Write transcript/refined text to clipboard.
   3. Send `Ctrl+V` keystroke to the foreground window via `enigo`.
   4. Wait ~150 ms for the paste to complete.
   5. Restore previous clipboard contents.
6. **Cleanup** — Overlay fades out (~300 ms).

**Cancel path:** Pressing `Esc` during step 3 or 4 cancels the in-flight request, no text is pasted, overlay closes.

## Settings

Opened from the tray menu. Tabs:

### General
- **Hotkey** — default `Ctrl+Space`. Modifier + key. Conflict-checked at save time.
- **Audio input device** — dropdown of `cpal`-enumerated devices. Default = system default.
- **Language** — `auto`, `de`, `en`, … (passed to Whisper API).
- **STT model** — default `whisper-1`. Free text, prepared for future models.
- **Refine model** — default `openai/gpt-4o-mini` via OpenRouter. Free text.
- **Active preset** — default applied to new dictations.
- **Toggles** — start sound beep, end sound beep, overlay enabled, auto-start with Windows, verbose logging.

### API Keys
- **OpenAI key** — stored in Windows Credential Manager via `keyring`.
- **OpenRouter key** — same. If empty, refinement is disabled and only the `Raw` preset is usable.
- Each field has a "Test" button that performs a minimal sanity request.

### Presets
- List of presets, each with `name`, `system_prompt`, optional `model_override`.
- CRUD: create / edit / delete / duplicate.
- Active preset switchable at runtime via tray submenu (radio).

**Default presets shipped:**

- **Raw** — empty system prompt; refine stage is skipped.
- **Clean-up** — "Remove filler words (uh, um, like), correct obvious grammar mistakes. Preserve style and content. Reply with only the corrected text."
- **Formal Email** — "Rewrite as a polite, professional email passage…"
- **Bullet Points** — "Restructure the content as a concise bullet-point list…"

## Persistence

- **Non-secret settings + presets:** `%APPDATA%\whisper\config.json` via `tauri-plugin-store`.
- **API keys:** Windows Credential Manager via `keyring`. Never written to disk in plaintext.
- **Failed-audio cache:** `%APPDATA%\whisper\failed\<timestamp>.wav` for transcripts that failed after retries (user can retry or delete).
- **Logs:** `%APPDATA%\whisper\logs\whisper.log`, structured via `tracing`, rotated (max 5 files × 1 MB).

## First-Run Wizard

On the very first launch, the settings window opens automatically on a setup wizard:

1. Enter OpenAI API key (with link to docs and a Test button).
2. Enter OpenRouter API key (optional — empty disables refinement).
3. Choose hotkey (default proposed, capture widget).
4. "Done — hold `Ctrl+Space`, say something, release."

## Error Handling

| Error | When | Response |
|---|---|---|
| Microphone unavailable / no permission | Recording start | Overlay shows "🎤 No microphone" 2 s + tray toast. Open settings on audio section. |
| Hotkey already in use | App start or settings save | Inline settings error "Hotkey already in use". App still starts (no hotkey active). |
| API key missing | First dictation | Overlay "⚠ API key missing"; open settings on the wizard step. |
| Whisper API: network timeout / 5xx | STT phase | Up to 2 retries with exponential backoff (1 s, 3 s). Final failure → overlay "Transcription failed" 3 s; **audio buffer is saved** to `%APPDATA%\whisper\failed\` for retry. |
| Whisper API: 401 | STT phase | Abort immediately, no retry. "Invalid API key" + open settings. |
| Whisper API: 429 | STT phase | One retry after 5 s. Persistent 429 → overlay "Rate limited, try later". |
| OpenRouter / refine failure | Refine phase | Fallback: paste raw transcript, overlay shows "Refine failed — pasted raw" 2 s. |
| Audio buffer < 300 ms | Hotkey release | Silent abort, no API calls. |
| Recording > 5 min | Recording phase | Auto-stop, overlay "Max duration reached", pipeline continues normally. |
| Clipboard restore fails | Inject phase | Log, do not crash. User may notice old clipboard lost — acceptable. |
| No focused text field | Inject phase | `Ctrl+V` no-ops; text remains in clipboard. Overlay: "Pasted to clipboard". |
| App panic during recording | Anywhere | Tauri panic hook → log final state; clean restart on next launch; no auto-restart loop. |

**No external telemetry.** All logs are local.

## Testing

**Unit-tested in Rust (`cargo test`):**

- `presets` — CRUD, default resolution, serialisation.
- `refine` — prompt construction, HTTP layer mocked via `mockito` (200 / 4xx / 5xx / timeout).
- `stt` — multipart construction, HTTP layer mocked via `mockito` (retry logic, 401 / 429 / 5xx).
- `audio` — RMS computation on synthetic sine PCM, WAV encoding correctness.
- `inject` — save→set→restore via a mocked clipboard trait.
- `settings` — load/save round-trip, schema migration if version bumps.

**Not automated** (tested manually during development):

- Global hotkey registration, real microphone capture, real keystroke injection, overlay rendering — OS/hardware-dependent, not meaningful headless.
- End-to-end against the real APIs — manual run with real keys before each release.

**Frontend:** no unit tests for v1. UI surface is small enough for click-through. Add Vitest/Playwright later if it grows.

## Out-of-Scope (v1)

- macOS / Linux support
- Local Whisper model (e.g. `whisper.cpp`, `faster-whisper`)
- Live streaming transcription while speaking
- Custom vocabulary / speaker adaptation
- Cloud sync of settings/presets across devices
- Multi-user profiles
- STT providers other than OpenAI (Groq, Azure, …) — architecture leaves room, but v1 ships OpenAI-only
- Auto-update mechanism (Tauri updater can be added later)
- Telemetry / analytics
- Dictation history / transcript archive

## Definition of Done — v1

1. App installs cleanly via a generated `.msi` bundle.
2. First-run wizard walks the user through setup.
3. Hold hotkey → speak → release → correct text appears in standard Windows text fields (verified in Notepad, browser, VS Code, Word).
4. At least two refinement presets work end-to-end against the real OpenRouter API.
5. Every error path listed above produces sensible user feedback rather than a crash.
6. Backend unit tests pass.
