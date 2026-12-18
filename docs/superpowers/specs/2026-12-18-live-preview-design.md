# Live preview transcription: design

Date: 2026-12-18
Status: draft, awaiting approval

## Intent

Dictation should feel instant and alive. Today the user speaks blind, releases
the hotkey, and waits a median of 1.9 s (1.7 s transcription + 0.16 s paste)
before text appears; with a refine preset about 4 s. Measured over the last 300
dictations, all on `whisper-1` in Clipboard mode.

The goal is that transcription already happens while the user speaks. The
running transcript is visible in the overlay pill, and on release the finished
text is pasted almost immediately.

## Findings that shape the design

- The existing Live mode is broken. The log shows
  `The Realtime Beta API is no longer supported. Please use /v1/realtime for
  the GA API.` on every attempt (last seen 2026-12-18 20:15). `realtime.rs`
  uses the `OpenAI-Beta: realtime=v1` header and `transcription_session.update`,
  both removed by OpenAI in May 2026.
- `whisper-1`, `gpt-4o-transcribe` and `gpt-4o-mini-transcribe` are deprecated
  with a shutdown date of 2027-02-26 (OpenAI deprecations page). The batch path
  has to move to `gpt-transcribe` before then.
- Current OpenAI transcription models (docs read 2026-12-18):
  - `gpt-live-transcribe`: low-latency streaming, word-level deltas while audio
    is appended, no server VAD (`turn_detection: null`), $0.017/min.
  - `gpt-transcribe`: high accuracy, file upload and commit-based realtime
    turns, $0.0045/min.
- Even 2 s recordings take about 1.3 s on the batch path, so most of the wait
  is fixed per-request overhead, not audio length.

## Goals

- Running transcript visible in the pill while speaking, in Clipboard and
  Streaming paste modes.
- Wait between hotkey release and pasted text of about 0.3 to 0.5 s for raw
  dictation (target, to be measured), independent of recording length.
- Refine presets keep working and start earlier, since the raw text is ready at
  release.
- No lost dictations: a failed or slow live session never costs the user their
  recording.
- The Live paste mode (type deltas into the field while speaking) works again.

## Non-goals

- Local/offline transcription.
- Providers other than OpenAI.
- Keeping an idle connection warm between dictations.
- Correcting text that Live paste mode has already typed.

## Anti-goals

- First words cut off because the connection was not ready yet.
- Unfinished or wrong preview text ending up in the target field (Clipboard and
  Streaming modes paste only the final transcript).
- A noticeably slower start of recording than today.

## Approaches considered

A. **Polish Live typing.** Make typing deltas into the target field the default.
   Text appears in the editor word by word, but typed text can never be
   corrected and refine presets (a third of all dictations) cannot run.

B. **Live preview, paste at the end (chosen).** Stream audio while speaking,
   show the transcript in the pill, paste the final text on release. Both wishes
   (fast and live) are met, only final text reaches the editor, refine still
   works, and the batch path remains as fallback.

C. **Only speed up the batch path.** Smallest change, but a realistic floor of
   0.5 to 1 s and nothing live.

The user picked B. A stays available as the Live paste mode because it has to
be migrated to the new API anyway and then shares all of its code with B.

## Design

### Realtime session (`realtime.rs`, rewritten for the GA API)

- Connect to `wss://api.openai.com/v1/realtime?intent=transcription` with only
  the `Authorization` header.
- Send `session.update`:
  `{"type":"session.update","session":{"type":"transcription","audio":{"input":{"format":{"type":"audio/pcm","rate":24000},"transcription":{"model":"gpt-live-transcribe","languages":["de"],"prompt":"..."},"turn_detection":null}}}}`
  - `languages` is sent only when an effective language is set (app rule or
    global setting); omitted for "auto".
  - `prompt` carries the app-rule glossary plus the truncated captured context,
    the same string the batch path sends to Whisper today.
- Audio: `input_audio_buffer.append` with base64 PCM16 24 kHz mono (existing
  resampler), one `input_audio_buffer.commit` on release.
- Events consumed: `conversation.item.input_audio_transcription.delta`,
  `.completed` (authoritative final text), `.failed`, `error`.
- `finish()` replaces the fixed 800 ms sleep: commit, then wait for
  `completed`. Timeout: 2 s plus 1 s per 30 s of audio. On timeout or failure
  it returns an error and the caller falls back.

### Recording start: never lose speech, never delay

The recorder starts first, exactly as in the buffered path today. The
WebSocket connect runs in a spawned task in parallel. Audio chunks queue in the
existing unbounded chunk channel and are flushed once the session is up. So the
first words are captured regardless of how long the connect takes, and
recording start is not delayed by the network.

### Captured context and API key at recording start

- Captured context is peeked at recording start in every mode and feeds the
  session prompt and the batch fallback prompt. It is consumed exactly once in
  `finish_recording`, after the too-short and cancel checks, and then feeds
  the refine step and the history flags. A slipped hotkey or an ESC cancel
  therefore leaves the context lined up. (Revised after merging the
  collaborator's fix that protects the context from slipped hotkeys; the
  first draft consumed it at start.) While the strip is visible during
  recording, the preview bubble sits above it.
- Live paste mode now uses the context as session prompt too, so the overlay's
  "Wird im Live-Modus nicht genutzt" warning is removed.
- A missing OpenAI key is reported at hotkey press in every mode (today the
  buffered path only fails at release, after the user has already spoken).

### Pipeline (`pipeline.rs`)

Every recording keeps buffering the full audio locally, as today. The live
session is an accelerator on top.

- `ActiveRecording.live` becomes present in all paste modes when live
  transcription is enabled.
- During recording, deltas are appended to a running transcript. In Clipboard
  and Streaming modes each delta emits
  `PipelineEvent::Preview { text }` carrying the tail (last 300 characters) of
  the running transcript. In Live paste mode deltas are typed as today.
- Session errors while recording (connect failure, server `error`, socket
  drop) are logged and remembered as the fallback reason. They do not emit
  `PipelineEvent::Error`, because that would unregister ESC and flip the
  overlay out of recording. The user notices nothing until release.
- On release, `stop_recording` stops the recorder and spawns a task (as it does
  for `process()` today), so `run_loop` stays responsive and ESC keeps working.
  Preview events stop at release; late deltas no longer reach the overlay.
  In the task:
  1. Emit `Transcribing { estimated_secs: 0.5 }` so the pill leaves the
     recording state and shows a short progress bar.
  2. `finish()` the session and take the `completed` transcript as raw text.
  3. If the session never connected, errored, timed out, or returned empty
     text for a recording longer than 1 s: emit `Transcribing` again with the
     batch estimate and run the existing batch path on the buffered audio.
  4. Check cancel, then continue with the existing second half of `process()`:
     refine (streamed or not, by paste mode) and paste. `process()` is split
     into "get raw text" and "finish with raw text" so both paths share it.
- Recordings under 300 ms: close the session without committing (an empty
  commit is a server error) and emit `Done`.
- ESC cancel: close the session, drop the audio, as today.
- Live paste mode on release: wait via `finish()`. If the typed text is a
  prefix of `completed`, type the remainder; if they differ, type nothing more
  and log it. No refine. If the session failed and nothing was typed yet, fall
  back to the batch path and paste the result. If it failed after text was
  typed, keep what is there, show an error, and save the typed text to history.
- `PipelineEvent::Preview` gets a no-op arm in the event match in `lib.rs`.

### Settings

- New `live_transcription: bool`, default true via a serde default fn. Off
  means the pure batch path as today (cheaper, no preview). Toggle in General
  settings next to the paste mode cards. Live paste mode always uses the
  session; there the toggle is shown disabled with a short hint.
- New `live_model: String`, default `gpt-live-transcribe`. Not exposed in the
  UI for now; exists so the model is not a hard-coded constant in three places.
- `stt_model` (batch and fallback) stays as it is in this change.

### Overlay (`src/routes/overlay/+page.svelte`)

A preview bubble sits directly above the pill while recording and preview text
exists. It shows the tail of the transcript, at most three lines, newest text
at the bottom right, older text fading out at the top. It is display-only and
click-through, hides on `transcribing`, `refining`, `done`, `cancelled` and
`error`, and is not shown in Live paste mode (the text is already in the
editor).

```
        ┌────────────────────────────────────────┐
        │ ...und dann schauen wir uns morgen     │
        │ noch einmal die Pipeline an, ob der    │
        │ Fallback sauber greift                 │
        └────────────────────────────────────────┘
          ( ● Recording…  ▁▃▅▂▁▃   📋 Paste │ Raw ▾ )
```

After release in the normal case the pill shows `Transcribing…` only for the
few hundred milliseconds of `finish()`, then `Done` or `Refining`.

### History, cost, timings

- `stt_model` records the model that actually produced the text (live model, or
  the batch model on fallback). On fallback `stt_cost_usd`, `bytes_sent` and
  `bytes_received` are the sums of both attempts.
- `pricing.rs`: add `gpt-live-transcribe` $0.017/min and `gpt-transcribe`
  $0.0045/min.
- `Timings`: reuse `ws_connect_ms`, `time_to_first_delta_ms`, `finalize_ms`;
  `stt_ms` is set only when the batch fallback ran. New optional
  `live_fallback_reason: Option<String>` (`#[serde(default)]`).

### Cost note

Live transcription costs $0.017/min instead of $0.006/min for `whisper-1`.
At the median 11 s dictation that is about $0.003 instead of $0.001 per
dictation. When the fallback runs, both models are billed for that recording.

## Calls made by the designer (not decided by the user)

- `gpt-live-transcribe` over `gpt-transcribe` for the live path: word-level
  deltas are what makes the preview feel live. Accuracy on German mixed with
  English terms is unverified and is the first thing to judge in the smoke test.
- Live transcription on by default.
- Connect on hotkey press instead of keeping a warm connection: no idle
  resources, and the parallel connect already removes the cost.
- Preview bubble above the pill, three lines, tail only.
- Batch model migration off `whisper-1` is a separate follow-up, not part of
  this change.
- Missing API key reported at press instead of at release.
- Context is consumed at recording start and now also used in Live paste mode.
- A failing live session is silent during recording; the user only sees the
  normal `Transcribing…` of the batch fallback after release.

## Left to the builder

- Exact bubble styling within the existing token system, and whether the
  overlay window height or `set_overlay_width` logic needs adjusting.
- Whether `Preview` events need throttling (start without).
- Verifying the GA event shapes against the real API as the first step, since
  they come from documentation only. If `gpt-live-transcribe` rejects `prompt`
  or a single commit for long recordings, report back before working around it.

## Verification

No new unit tests beyond keeping existing ones green (user preference). A
manual smoke-test checklist is delivered with the implementation: short and
long dictation, refine preset, Streaming mode, Live mode, network off
(fallback), ESC cancel, under-300 ms tap, missing API key.

## Delivery

Separate commits per feature, on a feature branch:
1. `realtime.rs` GA migration (repairs Live mode).
2. Parallel connect so recording starts before the socket is up; context and
   key check moved to recording start.
3. Settings (`live_transcription`, `live_model`) and pricing entries.
4. Live transcript as raw text source with batch fallback, timings.
5. Preview event and overlay bubble.
