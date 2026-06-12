# Murmel

Push-to-talk dictation for Windows. Hold a global hotkey, speak, release — your
audio is transcribed by OpenAI (optionally cleaned up by an LLM) and the text is
pasted straight into whatever app has focus. Speak anywhere, type at the speed of
thought.

> The repo and Cargo crate are still named `whisper`; the app itself ships as
> **Murmel**.

## What you need

- **Windows** (Murmel is Windows-only).
- An **OpenAI API key** — required, used for speech-to-text.
  Get one at <https://platform.openai.com/api-keys>.
- An **OpenRouter API key** — *optional*, used for the LLM "refine" step that
  cleans up your transcript. Without it, refining falls back to OpenAI's
  `gpt-4o-mini`. Get one at <https://openrouter.ai/keys>.

Keys are stored in the Windows credential store (not in plain-text config) and
can be changed any time from the settings window without restarting.

## Install

Grab the latest `.msi` from the releases page and run it, or build it yourself
(see [Building from source](#building-from-source)).

## First steps

1. **Launch Murmel.** On first run you'll be asked for your OpenAI key (and,
   optionally, an OpenRouter key). Paste them in and continue.
2. **Click into any text field** — an editor, a chat box, a browser, anywhere.
3. **Hold the hotkey** (default: `Ctrl` + `Space`), speak, then release.
4. Watch the floating **overlay pill** show the recording level, then your
   transcribed text lands at the cursor.

That's the whole loop: hold → talk → release → text appears.

## Day-to-day use

- **Overlay pill** — a small always-on-top window shows recording status and
  audio level. It's click-through except for its dropdown, so it never steals
  focus from your editor.
- **Tray icon** — right-click it to reopen **Settings** or quit. Closing the
  settings window hides it to the tray rather than exiting.
- **Settings window** lets you configure:
  - **Hotkey & trigger mode** — toggle (press once to start, again to stop) or
    push-to-talk (hold to record).
  - **Paste mode**:
    - *Clipboard* — waits for the full transcript, then pastes via Ctrl+V.
    - *Streaming* — types the refined text as the LLM streams it.
    - *Live* — streams audio to OpenAI's Realtime API and types words as you
      speak (skips the refine step).
  - **Language & STT model** (e.g. `whisper-1`, `gpt-4o-mini-transcribe`).
  - **Refine model** and **presets** — reusable prompts that shape the LLM
    cleanup (e.g. "fix grammar", "make it an email").
  - **Audio input device**, start/end beeps, auto-start on login, and more.
- **History** — your recent dictations (raw + final text, duration, and per-call
  costs) are kept in the app, rolling over the last 200 entries.

## Building from source

Requires [Rust](https://rustup.rs/) and [Node.js](https://nodejs.org/).

```sh
npm install

# Run in dev (frontend hot-reload + cargo build)
npm run tauri dev

# Build a production .msi
npm run tauri build
```

> **Cargo on PATH:** rustup installs to `~/.cargo/bin`. If a Git Bash shell was
> open before you installed Rust, either open a fresh shell or run
> `export PATH="$HOME/.cargo/bin:$PATH"` first, or the Tauri CLI will fail with
> "program not found: cargo".

## Troubleshooting

- **Nothing happens when I press the hotkey** — check the log at
  `%APPDATA%\murmel\logs\murmel.log`. The dev terminal does not capture Rust
  stderr, so the log file is the source of truth.
- **Transcription fails** — verify your OpenAI key in Settings and that you have
  API credit.
- Config and data live in `%APPDATA%\murmel\` (`config.json`, `history.json`,
  `logs\`).

## Tech

Built with [Tauri 2](https://tauri.app/) (Rust backend) and SvelteKit
(Svelte 5 runes) frontend. Architecture details live in `CLAUDE.md` and the
specs under `docs/superpowers/`.
