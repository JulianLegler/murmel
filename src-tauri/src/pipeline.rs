use crate::{
    audio::{duration_ms, encode_wav, split_for_upload, to_16k_mono, LevelEvent, Recorder},
    history::{CostInfo, HistoryStore},
    hotkey::HotkeyEvent,
    inject, pricing,
    presets::Preset,
    realtime::{self, RealtimeEvent, RealtimeSession},
    refine::{Refine, RefineError, StreamItem},
    secrets::SecretStore,
    selection::{is_meaningful, SelectionProber},
    settings::{PasteMode, Settings, TriggerMode},
    stt::{Stt, SttError, SttProvider, SttRequest},
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Mutex};

const MAX_RECORDING_SECS: u64 = 60 * 60; // 60 minutes

/// Recordings shorter than this are treated as a slipped hotkey rather than
/// speech and are dropped before any API call. Well under the length of even
/// a clipped single syllable, so real utterances aren't at risk.
const MIN_RECORDING_MS: u64 = 250;
/// Target chunk length when splitting a long recording for Whisper upload.
/// 16 kHz mono ⇒ 1.92 MB/min, so 10 min ≈ 19 MB — safely under 25 MB.
const UPLOAD_CHUNK_SECS: u32 = 10 * 60;
const UPLOAD_CHUNK_FLEX_SECS: u32 = 30;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PipelineEvent {
    SelectionDetected { chars: usize },
    Recording { level: f32 },
    /// Tail of the running live transcript while recording.
    Preview { text: String },
    Transcribing { estimated_secs: f32 },
    Refining { estimated_secs: f32 },
    Done,
    Cancelled,
    Error { message: String },
    ContextConsumed,
    /// The foreground window changed between the end of the dictation and
    /// the paste, so the text was not (fully) inserted. It is in the history
    /// entry `entry_id`; the overlay offers to copy it to the clipboard.
    FocusChanged { entry_id: String },
}

/// True when focus has demonstrably left `target`, the window that was in
/// front when the user finished speaking. No target (unknown at release)
/// means there is nothing to compare against, so the paste goes ahead.
fn focus_moved(target: Option<isize>) -> bool {
    match target {
        Some(t) => crate::foreground::foreground_hwnd() != Some(t),
        None => false,
    }
}

/// Whisper API turnaround estimate. Empirical from production logs:
/// whisper-1 runs ~10× realtime with ~1.2 s overhead per request;
/// chunked uploads pay the overhead per chunk. The previous 0.18 / 1.5
/// constants overshot reality by ~2×, so the progress bar only reached
/// ~50% before the request actually completed and then snapped to 100%.
fn estimate_transcribe_secs(audio_secs: f32, chunks: usize) -> f32 {
    let chunks = chunks.max(1) as f32;
    let per_chunk_overhead = 1.2;
    let realtime_factor = 0.08;
    audio_secs * realtime_factor + chunks * per_chunk_overhead
}

/// Rough chat-completion turnaround estimate. Most refinements are short;
/// the dominant factor is output token count which scales with input length.
fn estimate_refine_secs(input_chars: usize) -> f32 {
    let base = 1.0;
    let per_char = 1.0 / 220.0;
    base + input_chars as f32 * per_char
}

pub struct Pipeline<E: Fn(PipelineEvent) + Send + Sync + 'static> {
    stt: Arc<Stt>,
    refine: Arc<Refine>,
    settings: Arc<Mutex<Settings>>,
    history: Arc<HistoryStore>,
    secrets: Arc<dyn SecretStore>,
    selection_prober: Arc<dyn SelectionProber>,
    context_store: Arc<crate::context::ContextStore>,
    tts_service: Arc<crate::tts_service::TtsService>,
    on_event: Arc<E>,
    cancel: Arc<AtomicBool>,
}

/// State shared between the live-session task and the pipeline. The task
/// writes, `finish_recording` reads once the session has ended.
struct LiveShared {
    /// Concatenated transcript deltas received so far.
    transcript: std::sync::Mutex<String>,
    /// Live paste mode: exactly what has been typed into the target field.
    /// Lags behind `transcript` while a modifier key is held.
    typed: std::sync::Mutex<String>,
    /// While true, the session task types deltas (Live paste mode only).
    /// Cleared at hotkey release; from then on `finish_recording` types the
    /// rest of the final transcript.
    typing_on: AtomicBool,
    /// Authoritative final transcript from the server's `completed` event.
    completed: std::sync::Mutex<Option<String>>,
    /// First reason the session became unusable (connect failure, server
    /// error, socket drop). Only set while no final transcript exists.
    failure: std::sync::Mutex<Option<String>>,
    /// Notified once when the session has a final transcript or has failed.
    /// `notify_one` stores a permit, so a failure during recording is still
    /// seen by the waiter that only starts after the hotkey is released.
    ended: tokio::sync::Notify,
    /// While true, deltas are forwarded to the overlay as `Preview` events.
    /// Cleared at hotkey release so late deltas cannot re-open the bubble.
    preview_on: AtomicBool,
    bytes_sent: std::sync::atomic::AtomicU64,
    bytes_received: std::sync::atomic::AtomicU64,
    /// Wall-clock cost of `RealtimeSession::start` (WS open + session.update).
    ws_connect_ms: std::sync::Mutex<Option<u64>>,
    /// Set on the first transcript delta. Used to derive
    /// `time_to_first_delta_ms` relative to `active.started`.
    first_delta_at: std::sync::Mutex<Option<Instant>>,
}

impl LiveShared {
    fn new(preview_on: bool, typing_on: bool) -> Self {
        Self {
            transcript: std::sync::Mutex::new(String::new()),
            typed: std::sync::Mutex::new(String::new()),
            typing_on: AtomicBool::new(typing_on),
            completed: std::sync::Mutex::new(None),
            failure: std::sync::Mutex::new(None),
            ended: tokio::sync::Notify::new(),
            preview_on: AtomicBool::new(preview_on),
            bytes_sent: std::sync::atomic::AtomicU64::new(0),
            bytes_received: std::sync::atomic::AtomicU64::new(0),
            ws_connect_ms: std::sync::Mutex::new(None),
            first_delta_at: std::sync::Mutex::new(None),
        }
    }

    /// Record that the session is unusable. A no-op once a final transcript
    /// has arrived (errors on teardown must not discard a good result).
    fn fail(&self, reason: String) {
        if self.completed.lock().map(|c| c.is_some()).unwrap_or(false) {
            return;
        }
        if let Ok(mut f) = self.failure.lock() {
            if f.is_none() {
                *f = Some(reason);
            }
        }
        self.ended.notify_one();
    }
}

enum LiveCmd {
    /// Flush the remaining audio and commit the buffer (hotkey released).
    Commit,
    /// Tear the session down.
    Close,
}

struct LiveCtx {
    cmd_tx: mpsc::UnboundedSender<LiveCmd>,
    shared: Arc<LiveShared>,
    model: String,
}

struct BatchTranscript {
    text: String,
    /// The STT model that produced `text`.
    model: String,
    bytes_sent: u64,
    bytes_received: u64,
}

/// Last `n` characters of `s`, for the overlay's live preview bubble.
fn tail_chars(s: &str, n: usize) -> String {
    let count = s.chars().count();
    if count <= n {
        s.to_string()
    } else {
        s.chars().skip(count - n).collect()
    }
}

struct ActiveRecording {
    rec: Recorder,
    started: Instant,
    /// Running realtime session, present in Live paste mode and whenever
    /// live transcription is enabled. The full audio is buffered locally
    /// either way, so the batch path can take over if the session fails.
    live: Option<LiveCtx>,
    /// Signals the level-event ticker task to exit immediately. Without this,
    /// the 33-ms `tick.tick()` branch can fire one more `Recording` event
    /// after the recorder is dropped. That bounce reaches the on_event
    /// closure and re-registers the global ESC hotkey we just released.
    level_shutdown: tokio::sync::oneshot::Sender<()>,
    /// Paste mode snapshotted at recording start.
    paste_mode: PasteMode,
    /// Snapshotted at recording start: app-rule glossary plus the truncated
    /// captured context. Sent as the prompt of the live session and of the
    /// batch upload.
    stt_prompt: Option<String>,
    /// The resolved app-rule glossary alone (empty if none). Providers without
    /// a free-text prompt (Mistral) get it as vocabulary terms instead.
    glossary: String,
    /// Effective language code (app-rule > default-rule > global-setting).
    effective_language: Option<String>,
    /// Name of the most-specific app rule that contributed to the resolution
    /// (or `None` if neither a default nor a matching app rule applied).
    app_rule_name: Option<String>,
}

impl<E: Fn(PipelineEvent) + Send + Sync + 'static> Pipeline<E> {
    pub fn new(
        stt: Arc<Stt>,
        refine: Arc<Refine>,
        settings: Arc<Mutex<Settings>>,
        history: Arc<HistoryStore>,
        secrets: Arc<dyn SecretStore>,
        selection_prober: Arc<dyn SelectionProber>,
        context_store: Arc<crate::context::ContextStore>,
        on_event: E,
        tts_service: Arc<crate::tts_service::TtsService>,
    ) -> Self {
        Self {
            stt,
            refine,
            settings,
            history,
            secrets,
            selection_prober,
            context_store,
            tts_service,
            on_event: Arc::new(on_event),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    pub async fn run_loop(self: Arc<Self>, mut hk_rx: mpsc::UnboundedReceiver<HotkeyEvent>) {
        const DEBOUNCE: Duration = Duration::from_millis(400);
        let mut current: Option<ActiveRecording> = None;
        let mut last_toggle = Instant::now() - Duration::from_secs(60);
        loop {
            let timeout = tokio::time::sleep(Duration::from_secs(1));
            tokio::pin!(timeout);
            tokio::select! {
                maybe_ev = hk_rx.recv() => {
                    let Some(ev) = maybe_ev else { break; };
                    let mode = self.settings.lock().await.trigger_mode;

                    // Decide intent: should this event try to start a new
                    // recording, stop the current one, or be ignored?
                    enum Intent { Start, Stop, Ignore }
                    let intent = match (mode, ev) {
                        (TriggerMode::Toggle, HotkeyEvent::Pressed) => {
                            if last_toggle.elapsed() < DEBOUNCE {
                                Intent::Ignore
                            } else {
                                last_toggle = Instant::now();
                                if current.is_some() { Intent::Stop } else { Intent::Start }
                            }
                        }
                        (TriggerMode::Toggle, HotkeyEvent::Released) => Intent::Ignore,
                        (TriggerMode::PushToTalk, HotkeyEvent::Pressed) => {
                            if current.is_some() { Intent::Ignore } else { Intent::Start }
                        }
                        (TriggerMode::PushToTalk, HotkeyEvent::Released) => {
                            if current.is_some() { Intent::Stop } else { Intent::Ignore }
                        }
                    };

                    match intent {
                        Intent::Ignore => {}
                        Intent::Stop => {
                            if let Some(active) = current.take() {
                                self.clone().stop_recording(active).await;
                            }
                        }
                        Intent::Start => {
                            let prober = self.selection_prober.clone();
                            // Only the UIA probe gates the refactor trigger — it
                            // reliably distinguishes "user highlighted text" from
                            // "no selection". The clipboard fallback (Ctrl+C) is
                            // unreliable here because apps like VS Code copy the
                            // current line on Ctrl+C with no selection, which
                            // would falsely trigger refinement.
                            let uia_join = tokio::task::spawn_blocking(move || {
                                prober.probe().filter(is_meaningful)
                            }).await;
                            let uia_sel = match uia_join {
                                Ok(opt) => opt,
                                Err(e) => {
                                    tracing::warn!(error = %e, "selection probe panicked");
                                    None
                                }
                            };

                            if let Some(sel) = uia_sel {
                                let chars = sel.text.chars().count();
                                tracing::info!(
                                    chars,
                                    rect = ?sel.rect,
                                    hwnd = sel.source_window,
                                    "UIA selection found — refactoring"
                                );
                                (self.on_event)(PipelineEvent::SelectionDetected { chars });
                                let me = self.clone();
                                let text = sel.text;
                                tokio::task::spawn_local(async move {
                                    me.refine_selection(text).await;
                                });
                                continue;
                            }
                            tracing::info!("UIA found no selection — starting recording");

                            let paste_mode = self.settings.lock().await.paste_mode;
                            let device = self.settings.lock().await.audio_device.clone();
                            match self.start_recording(paste_mode, device).await {
                                Ok(rec) => current = Some(rec),
                                Err(e) => {
                                    tracing::warn!(error = %e, "start recording failed");
                                    (self.on_event)(PipelineEvent::Error { message: e });
                                }
                            }
                        }
                    }
                }
                _ = &mut timeout => {
                    if current.is_some() && self.cancel.swap(false, Ordering::AcqRel) {
                        if let Some(active) = current.take() {
                            tracing::info!("recording cancelled by user");
                            let _ = active.level_shutdown.send(());
                            if let Some(live) = &active.live {
                                let _ = live.cmd_tx.send(LiveCmd::Close);
                            }
                            let _ = active.rec.stop();
                            (self.on_event)(PipelineEvent::Cancelled);
                            continue;
                        }
                    }
                    if let Some(active) = &current {
                        if active.started.elapsed() >= Duration::from_secs(MAX_RECORDING_SECS) {
                            if let Some(active) = current.take() {
                                tracing::warn!("max recording duration reached, auto-stopping");
                                (self.on_event)(PipelineEvent::Error {
                                    message: "Max duration reached".into(),
                                });
                                self.clone().stop_recording(active).await;
                            }
                        }
                    }
                }
            }
        }
    }

    async fn start_recording(
        self: &Arc<Self>,
        paste_mode: PasteMode,
        device: Option<String>,
    ) -> Result<ActiveRecording, String> {
        // Clear any stale cancel signal accumulated from ESC presses while
        // no recording was active. Without this, a leftover `true` would
        // cause the run_loop's 1 s timeout branch to instantly cancel this
        // new recording.
        self.cancel.store(false, Ordering::Release);
        self.tts_service.cancel_for_recording();

        // Fail before the user starts talking: the batch upload (always the
        // fallback) needs its provider's key, and the live session, if one
        // runs, needs the key of the live model's provider.
        let (live_enabled, live_model, stt_model) = {
            let s = self.settings.lock().await;
            (s.live_transcription, s.live_model.clone(), s.stt_model.clone())
        };
        let type_live = matches!(paste_mode, PasteMode::Live);
        let use_live = type_live || live_enabled;
        self.provider_key(SttProvider::for_model(&stt_model))?;
        let live_key = if use_live {
            Some(self.provider_key(SttProvider::for_model(&live_model))?)
        } else {
            None
        };

        // Sample the foreground app once and resolve the matching rule.
        // PTT does not steal focus, so the foreground here is the user's
        // intended target app.
        let foreground_exe = crate::foreground::focused_exe_name();
        let (resolved, global_lang) = {
            let s = self.settings.lock().await;
            let r = crate::app_rules::resolve(&s.app_rules, foreground_exe.as_deref());
            let g = (s.language != "auto").then(|| s.language.clone());
            (r, g)
        };
        let effective_language = resolved.language.or(global_lang);
        let glossary = resolved.glossary;
        let app_rule_name = resolved.rule_name;
        tracing::info!(
            exe = ?foreground_exe,
            rule = ?app_rule_name,
            language = ?effective_language,
            glossary_len = glossary.len(),
            "app rule resolved"
        );

        let (lvl_tx, mut lvl_rx) = mpsc::unbounded_channel();
        let (level_shutdown_tx, mut level_shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let on_event_for_levels = self.on_event.clone();
        tokio::task::spawn_local(async move {
            let mut peak: f32 = 0.0;
            let mut tick = tokio::time::interval(Duration::from_millis(33));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _ = &mut level_shutdown_rx => break,
                    ev = lvl_rx.recv() => {
                        match ev {
                            Some(LevelEvent::Rms(v)) => { if v > peak { peak = v; } }
                            None => break,
                        }
                    }
                    _ = tick.tick() => {
                        (on_event_for_levels)(PipelineEvent::Recording { level: peak });
                        peak = 0.0;
                    }
                }
            }
        });

        // The captured context is only peeked at here, for the transcription
        // prompt (live and batch). It is consumed in `finish_recording`, so a
        // slipped hotkey or an ESC cancel leaves it lined up for the next try.
        let stt_prompt: Option<String> = match (
            !glossary.is_empty(),
            self.context_store
                .peek_text()
                .map(|t| crate::context::truncate_for_whisper_prompt(&t)),
        ) {
            (false, None) => None,
            (true, None) => Some(glossary.clone()),
            (false, Some(c)) => Some(c),
            (true, Some(c)) => Some(format!("{glossary}\n\n{c}")),
        };

        // The recorder starts first so no speech is lost while the socket is
        // still connecting; chunks queue in the channel until it is up.
        let (chunk_tx, chunk_rx) = mpsc::unbounded_channel::<Vec<i16>>();
        let rec = Recorder::start_with_chunk_sink(
            device.as_deref(),
            lvl_tx,
            use_live.then_some(chunk_tx),
        )
        .map_err(|e| format!("microphone: {e}"))?;
        tracing::info!(live = use_live, "recording started");

        let live = if let Some(key) = live_key {
            let shared = Arc::new(LiveShared::new(!type_live, type_live));
            let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<LiveCmd>();
            tokio::task::spawn_local(Self::run_live_session(
                self.on_event.clone(),
                shared.clone(),
                key,
                live_model.clone(),
                effective_language.clone(),
                stt_prompt.clone(),
                glossary.clone(),
                rec.sample_rate(),
                rec.channels(),
                chunk_rx,
                cmd_rx,
                type_live,
            ));
            Some(LiveCtx {
                cmd_tx,
                shared,
                model: live_model,
            })
        } else {
            None
        };

        (self.on_event)(PipelineEvent::Recording { level: 0.0 });
        Ok(ActiveRecording {
            rec,
            started: Instant::now(),
            live,
            level_shutdown: level_shutdown_tx,
            paste_mode,
            stt_prompt,
            glossary,
            effective_language,
            app_rule_name,
        })
    }

    /// The API key of `provider`, or the message telling the user to set it.
    fn provider_key(&self, provider: SttProvider) -> Result<String, String> {
        self.secrets
            .get(provider.key_name())
            .map_err(|e| e.to_string())?
            .filter(|k| !k.is_empty())
            .ok_or_else(|| format!("Set your {} API key in Settings", provider.label()))
    }

    /// Owns one realtime transcription session for the lifetime of a
    /// recording: connects, pumps audio, and collects transcript events.
    /// Never emits `PipelineEvent::Error`; problems are recorded in `shared`
    /// so `finish_recording` can fall back to the batch path.
    #[allow(clippy::too_many_arguments)]
    async fn run_live_session(
        on_event: Arc<E>,
        shared: Arc<LiveShared>,
        key: String,
        model: String,
        language: Option<String>,
        prompt: Option<String>,
        glossary: String,
        sample_rate: u32,
        channels: u16,
        mut chunk_rx: mpsc::UnboundedReceiver<Vec<i16>>,
        mut cmd_rx: mpsc::UnboundedReceiver<LiveCmd>,
        type_live: bool,
    ) {
        use crate::inject::Keystroke;

        let ws_start = Instant::now();
        let (session, mut events) =
            match RealtimeSession::start(key, model, language, prompt, glossary).await {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(error = %e, "live: connect failed");
                    shared.fail(format!("connect: {e}"));
                    return;
                }
            };
        let ws_connect_ms = ws_start.elapsed().as_millis() as u64;
        if let Ok(mut g) = shared.ws_connect_ms.lock() {
            *g = Some(ws_connect_ms);
        }
        tracing::info!(ws_connect_ms, sample_rate, channels, "live: session ready");

        let mut ks = if type_live {
            match inject::EnigoKeystroke::new() {
                Ok(k) => Some(k),
                Err(e) => {
                    shared.fail(format!("keystroke: {e}"));
                    session.close();
                    return;
                }
            }
        } else {
            None
        };

        let send_chunk = |chunk: Vec<i16>| {
            let pcm = realtime::resample_to_24k_pcm16(&chunk, sample_rate, channels);
            if !pcm.is_empty() {
                shared
                    .bytes_sent
                    .fetch_add(pcm.len() as u64, Ordering::Release);
                session.send_audio(pcm);
            }
        };

        // Live paste mode: deltas not typed yet because a modifier key is
        // held (push-to-talk keeps e.g. Ctrl down, and typing into a field
        // with Ctrl held loses the text). Flushed once the keys are up.
        let mut pending = String::new();
        let flush = |pending: &mut String, ks: &mut Option<inject::EnigoKeystroke>| {
            let Some(ks) = ks.as_mut() else { return };
            if pending.is_empty()
                || !shared.typing_on.load(Ordering::Acquire)
                || inject::modifiers_held()
            {
                return;
            }
            if let Err(e) = ks.type_text(pending) {
                tracing::warn!(error = %e, "live type_text failed");
            }
            if let Ok(mut t) = shared.typed.lock() {
                t.push_str(pending);
            }
            pending.clear();
        };
        let mut flush_tick = tokio::time::interval(Duration::from_millis(30));
        flush_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        let mut audio_open = true;
        loop {
            tokio::select! {
                _ = flush_tick.tick(), if !pending.is_empty() => {
                    flush(&mut pending, &mut ks);
                }
                chunk = chunk_rx.recv(), if audio_open => {
                    match chunk {
                        Some(c) => send_chunk(c),
                        None => audio_open = false,
                    }
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(LiveCmd::Commit) => {
                            // The recorder is already stopped, so everything
                            // it captured is sitting in the channel.
                            while let Ok(c) = chunk_rx.try_recv() {
                                send_chunk(c);
                            }
                            audio_open = false;
                            session.commit();
                            tracing::info!(
                                bytes_sent = shared.bytes_sent.load(Ordering::Acquire),
                                "live: committed"
                            );
                        }
                        Some(LiveCmd::Close) | None => {
                            session.close();
                            break;
                        }
                    }
                }
                ev = events.recv() => {
                    match ev {
                        Some(RealtimeEvent::Delta(s)) => {
                            shared
                                .bytes_received
                                .fetch_add(s.len() as u64, Ordering::Release);
                            if let Ok(mut g) = shared.first_delta_at.lock() {
                                if g.is_none() {
                                    *g = Some(Instant::now());
                                }
                            }
                            if ks.is_some() && shared.typing_on.load(Ordering::Acquire) {
                                pending.push_str(&s);
                                flush(&mut pending, &mut ks);
                            }
                            let tail = match shared.transcript.lock() {
                                Ok(mut t) => {
                                    t.push_str(&s);
                                    tail_chars(&t, 300)
                                }
                                Err(_) => String::new(),
                            };
                            if shared.preview_on.load(Ordering::Acquire) {
                                (on_event)(PipelineEvent::Preview { text: tail });
                            }
                        }
                        Some(RealtimeEvent::Completed(full)) => {
                            tracing::info!(len = full.len(), "live: transcription completed");
                            if let Ok(mut c) = shared.completed.lock() {
                                match c.as_mut() {
                                    Some(prev) => {
                                        prev.push(' ');
                                        prev.push_str(full.trim());
                                    }
                                    None => *c = Some(full),
                                }
                            }
                            shared.ended.notify_one();
                        }
                        Some(RealtimeEvent::Error(msg)) => {
                            tracing::warn!(error = %msg, "live: session error");
                            shared.fail(msg);
                            session.close();
                            break;
                        }
                        Some(RealtimeEvent::Closed) | None => {
                            shared.fail("connection closed".into());
                            break;
                        }
                    }
                }
            }
        }
        tracing::info!("live: session task finished");
    }

    async fn stop_recording(self: Arc<Self>, active: ActiveRecording) {
        let stop_started_at = Instant::now();
        // The window in front at release is where the text belongs. Focus
        // can still be stolen while transcribing/refining (a popup, an agent
        // driving the desktop); the paste step checks against this.
        let target_window = crate::foreground::foreground_hwnd();
        let recording_ms = active.started.elapsed().as_millis() as u64;
        // Stop the level-event ticker before any subsequent state event so
        // it cannot bounce a stale `Recording` event past us and re-register
        // the global ESC hotkey we are about to release.
        let _ = active.level_shutdown.send(());
        let sample_rate = active.rec.sample_rate();
        let channels = active.rec.channels();
        let live = active.live;
        let recording_started_at = active.started;
        // From here on the session task types nothing more: whatever it has
        // not typed yet is typed by `finish_recording` from the final
        // transcript, so the two can never overlap or duplicate text.
        if let Some(live) = &live {
            live.shared.typing_on.store(false, Ordering::Release);
        }
        let samples = active.rec.stop();
        let ms = duration_ms(&samples, sample_rate, channels);
        tracing::info!(ms, sample_rate, channels, "recording stopped");

        if ms < 300 || recording_ms < MIN_RECORDING_MS {
            // A slipped hotkey, too short to contain speech. Committing an
            // empty buffer is a server error, so the session is closed
            // without a commit. The captured context stays untouched.
            tracing::info!(ms, recording_ms, "recording too short, discarding");
            if let Some(live) = &live {
                let _ = live.cmd_tx.send(LiveCmd::Close);
            }
            (self.on_event)(PipelineEvent::Cancelled);
            return;
        }
        // Stop preview events right now, not when the spawned task first
        // runs, so no late delta can re-open the bubble.
        if let Some(live) = &live {
            live.shared.preview_on.store(false, Ordering::Release);
        }
        let me = self.clone();
        let paste_mode = active.paste_mode;
        let stt_prompt = active.stt_prompt;
        let glossary = active.glossary;
        let effective_language = active.effective_language;
        let app_rule_name = active.app_rule_name;
        // Spawned so run_loop stays responsive (ESC cancel, next hotkey)
        // while the transcript is finalized.
        tokio::task::spawn_local(async move {
            me.finish_recording(
                samples,
                sample_rate,
                channels,
                live,
                paste_mode,
                stt_prompt,
                glossary,
                effective_language,
                app_rule_name,
                recording_started_at,
                recording_ms,
                stop_started_at,
                target_window,
            )
            .await;
        });
        tracing::info!("finish task spawned");
    }

    /// Runs after the hotkey is released: obtains the raw transcript (from
    /// the live session, or from the batch upload if there is no usable live
    /// result) and hands it to the refine/paste stage.
    #[allow(clippy::too_many_arguments)]
    async fn finish_recording(
        self: Arc<Self>,
        samples: Vec<i16>,
        sample_rate: u32,
        channels: u16,
        live: Option<LiveCtx>,
        paste_mode: PasteMode,
        stt_prompt: Option<String>,
        glossary: String,
        effective_language: Option<String>,
        app_rule_name: Option<String>,
        recording_started_at: Instant,
        recording_ms: u64,
        stop_started_at: Instant,
        target_window: Option<isize>,
    ) {
        let audio_seconds =
            samples.len() as f32 / (sample_rate.max(1) as f32 * channels.max(1) as f32);
        let mut timings = crate::history::Timings {
            recording_ms: Some(recording_ms),
            ..Default::default()
        };
        let mut bytes_sent: u64 = 0;
        let mut bytes_received: u64 = 0;
        let mut stt_cost_usd: f32 = 0.0;
        // What Live paste mode has already typed into the target field.
        let mut typed_live = String::new();
        // (final transcript, model) when the live session delivered.
        let mut live_result: Option<(String, String)> = None;

        if let Some(live) = live {
            (self.on_event)(PipelineEvent::Transcribing { estimated_secs: 0.5 });
            let _ = live.cmd_tx.send(LiveCmd::Commit);
            // Normally the final transcript arrives within a few hundred ms.
            // The cap grows with the recording so long dictations get a fair
            // chance before the batch path takes over.
            let wait = Duration::from_millis(2000 + (audio_seconds / 30.0 * 1000.0) as u64);
            let timed_out = tokio::time::timeout(wait, live.shared.ended.notified())
                .await
                .is_err();
            let _ = live.cmd_tx.send(LiveCmd::Close);

            let completed = live.shared.completed.lock().ok().and_then(|mut c| c.take());
            let failure = live.shared.failure.lock().ok().and_then(|f| f.clone());
            typed_live = live
                .shared
                .typed
                .lock()
                .map(|t| t.clone())
                .unwrap_or_default();
            timings.ws_connect_ms = live.shared.ws_connect_ms.lock().ok().and_then(|g| *g);
            timings.time_to_first_delta_ms = live
                .shared
                .first_delta_at
                .lock()
                .ok()
                .and_then(|g| *g)
                .map(|i| i.duration_since(recording_started_at).as_millis() as u64);
            timings.finalize_ms = Some(stop_started_at.elapsed().as_millis() as u64);
            bytes_sent += live.shared.bytes_sent.load(Ordering::Acquire);
            bytes_received += live.shared.bytes_received.load(Ordering::Acquire);
            stt_cost_usd += pricing::transcription_cost_usd(&live.model, audio_seconds, "");

            let outcome: Result<String, String> = match completed {
                // An empty transcript is only believable for a very short
                // recording; otherwise let the batch path have a go.
                Some(t) if !t.trim().is_empty() || audio_seconds <= 1.0 => Ok(t),
                Some(_) => Err("empty transcript".into()),
                None => Err(failure.unwrap_or_else(|| {
                    if timed_out { "timeout" } else { "no transcript" }.to_string()
                })),
            };
            match outcome {
                Ok(t) => {
                    tracing::info!(
                        text_len = t.len(),
                        finalize_ms = ?timings.finalize_ms,
                        "live: final transcript"
                    );
                    live_result = Some((t.trim().to_string(), live.model));
                }
                Err(reason) => {
                    tracing::warn!(%reason, "live: no usable transcript, using batch path");
                    timings.live_fallback_reason = Some(reason);
                }
            }
        }
        if self.check_cancel() {
            return;
        }

        // The recording is kept: consume the one-shot context now. It feeds
        // the refine step and the history flags.
        let context_text: Option<String> = self.context_store.take().map(|c| c.text);
        if context_text.is_some() {
            (self.on_event)(PipelineEvent::ContextConsumed);
        }
        let context_used = context_text.is_some();
        let context_chars = context_text
            .as_ref()
            .map(|c| c.chars().count() as u32)
            .unwrap_or(0);
        let make_cost = |stt_model: String,
                         stt_cost_usd: f32,
                         bytes_sent: u64,
                         bytes_received: u64,
                         timings: crate::history::Timings| CostInfo {
            audio_seconds,
            stt_cost_usd,
            stt_model: Some(stt_model),
            refine_model: None,
            refine_input_tokens: None,
            refine_output_tokens: None,
            refine_cost_usd: None,
            bytes_sent,
            bytes_received,
            context_used,
            context_chars,
            app_rule_name: app_rule_name.clone(),
            timings,
        };

        // Live paste mode: the deltas are already in the target field.
        if matches!(paste_mode, PasteMode::Live) {
            if let Some((full, model)) = live_result.take() {
                // Type only what the final transcript adds. If it disagrees
                // with what was typed, leave the field alone.
                let typed_cmp = typed_live.trim_start();
                let rest = full.strip_prefix(typed_cmp).map(str::to_string).or_else(|| {
                    full.strip_prefix(typed_cmp.trim_end())
                        .map(|r| r.trim_start().to_string())
                });
                let final_text = match rest {
                    Some(rest) => {
                        if !rest.is_empty() {
                            use crate::inject::Keystroke;
                            // The hotkey's modifier may still be down (e.g.
                            // Space released before Ctrl); typing then would
                            // be eaten by the target app.
                            if !inject::wait_modifiers_released(Duration::from_secs(5)).await {
                                tracing::warn!("live: modifier still held, typing remainder anyway");
                            }
                            match inject::EnigoKeystroke::new() {
                                Ok(mut ks) => {
                                    if let Err(e) = ks.type_text(&rest) {
                                        tracing::warn!(error = %e, "live: typing remainder failed");
                                    }
                                }
                                Err(e) => tracing::warn!(error = %e, "live: keystroke init failed"),
                            }
                        }
                        full
                    }
                    None => {
                        tracing::info!("live: final transcript differs from typed text, keeping typed");
                        typed_live
                    }
                };
                timings.total_ms = Some(stop_started_at.elapsed().as_millis() as u64);
                if !final_text.is_empty() {
                    let cost = make_cost(model, stt_cost_usd, bytes_sent, bytes_received, timings);
                    self.history
                        .append(final_text.clone(), final_text, None, cost);
                }
                tracing::info!("live: done");
                (self.on_event)(PipelineEvent::Done);
                return;
            }
            if !typed_live.trim().is_empty() {
                // The session died after text was typed. Keep what is in the
                // field; re-transcribing would duplicate it.
                let reason = timings
                    .live_fallback_reason
                    .clone()
                    .unwrap_or_else(|| "session failed".into());
                timings.total_ms = Some(stop_started_at.elapsed().as_millis() as u64);
                let model = self.settings.lock().await.live_model.clone();
                let cost = make_cost(model, stt_cost_usd, bytes_sent, bytes_received, timings);
                self.history
                    .append(typed_live.clone(), typed_live, None, cost);
                (self.on_event)(PipelineEvent::Error {
                    message: format!("realtime: {reason}"),
                });
                return;
            }
            // Nothing was typed: fall through to the batch path and paste.
        }

        let (raw, stt_model_name) = match live_result {
            Some((text, model)) => (text, model),
            None => {
                let batch = match self
                    .transcribe_batch(
                        &samples,
                        sample_rate,
                        channels,
                        &stt_prompt,
                        &glossary,
                        &effective_language,
                        &mut timings,
                    )
                    .await
                {
                    Some(b) => b,
                    None => return,
                };
                if self.check_cancel() {
                    return;
                }
                bytes_sent += batch.bytes_sent;
                bytes_received += batch.bytes_received;
                stt_cost_usd +=
                    pricing::transcription_cost_usd(&batch.model, audio_seconds, &batch.text);
                (batch.text, batch.model)
            }
        };
        // Nothing was actually said: a brushed hotkey, a cough, silence.
        // Sending an empty string through refine costs a full round trip and
        // then pastes nothing, so stop here instead.
        if raw.trim().is_empty() {
            tracing::info!("empty transcript, skipping refine and paste");
            (self.on_event)(PipelineEvent::Cancelled);
            return;
        }
        let cost = make_cost(stt_model_name, stt_cost_usd, bytes_sent, bytes_received, timings);
        // Live paste mode never refines, also not on its batch fallback.
        let allow_refine = !matches!(paste_mode, PasteMode::Live);
        self.finish_with_raw(
            raw,
            cost,
            context_text,
            paste_mode,
            allow_refine,
            stop_started_at,
            target_window,
        )
        .await;
    }

    fn check_cancel(&self) -> bool {
        if self.cancel.swap(false, Ordering::AcqRel) {
            (self.on_event)(PipelineEvent::Cancelled);
            true
        } else {
            false
        }
    }

    /// Batch transcription of the buffered recording: downsample, split at
    /// silence, upload each chunk. Returns `None` if it was cancelled or
    /// failed; the matching event has been emitted in that case.
    async fn transcribe_batch(
        &self,
        samples: &[i16],
        sample_rate: u32,
        channels: u16,
        whisper_prompt: &Option<String>,
        glossary: &str,
        effective_language: &Option<String>,
        timings: &mut crate::history::Timings,
    ) -> Option<BatchTranscript> {
        // Read once so every chunk, the cost and the history entry agree on
        // the model even if the setting changes mid-upload.
        let model = self.settings.lock().await.stt_model.clone();
        let provider = SttProvider::for_model(&model);
        tracing::info!(samples = samples.len(), model = %model, "batch: starting");
        let preprocess_start = Instant::now();
        // Always downsample to 16 kHz mono before upload. Whisper internally
        // resamples there anyway, so it's lossless for accuracy and keeps the
        // file size predictable (1.92 MB/min).
        let mono = to_16k_mono(samples, sample_rate, channels);
        let chunks = split_for_upload(&mono, 16_000, UPLOAD_CHUNK_SECS, UPLOAD_CHUNK_FLEX_SECS);
        let audio_secs = mono.len() as f32 / 16_000.0;
        timings.preprocess_ms = Some(preprocess_start.elapsed().as_millis() as u64);
        let stt_start = Instant::now();
        (self.on_event)(PipelineEvent::Transcribing {
            estimated_secs: estimate_transcribe_secs(audio_secs, chunks.len()),
        });
        if chunks.len() > 1 {
            tracing::info!(
                chunks = chunks.len(),
                total_seconds = audio_secs,
                "process: long recording, splitting into chunks"
            );
        }

        let mut combined = String::new();
        let mut total_bytes_sent: u64 = 0;
        let mut total_bytes_received: u64 = 0;
        for (idx, chunk) in chunks.iter().enumerate() {
            if self.check_cancel() {
                return None;
            }
            let wav = match encode_wav(chunk, 16_000, 1) {
                Ok(b) => b,
                Err(e) => {
                    (self.on_event)(PipelineEvent::Error {
                        message: format!("encode chunk {idx}: {e}"),
                    });
                    return None;
                }
            };
            const WHISPER_MAX_BYTES: usize = 25 * 1024 * 1024;
            if wav.len() > WHISPER_MAX_BYTES {
                tracing::warn!(bytes = wav.len(), idx, "chunk over 25 MB");
                (self.on_event)(PipelineEvent::Error {
                    message: format!(
                        "Chunk {} too large ({} MB > 25 MB)",
                        idx + 1,
                        wav.len() / 1024 / 1024
                    ),
                });
                if let Some(dir) = dirs::data_dir().map(|d| d.join("murmel").join("failed")) {
                    let _ = std::fs::create_dir_all(&dir);
                    let ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    let path = dir.join(format!("oversize-{ts}-{idx}.wav"));
                    let _ = std::fs::write(&path, &wav);
                }
                return None;
            }
            let wav_for_cache = wav.clone();
            total_bytes_sent += wav.len() as u64;
            tracing::info!(
                idx,
                of = chunks.len(),
                bytes = wav.len(),
                "process: posting chunk to whisper"
            );
            let text = match self
                .stt
                .transcribe_request(
                    wav,
                    SttRequest {
                        model: &model,
                        prompt: whisper_prompt.as_deref(),
                        glossary: Some(glossary).filter(|g| !g.trim().is_empty()),
                        language: effective_language.as_deref(),
                    },
                )
                .await
            {
                Ok(t) => {
                    tracing::info!(idx, text_len = t.len(), "process: chunk ok");
                    total_bytes_received += t.len() as u64;
                    t
                }
                Err(SttError::Auth) => {
                    tracing::warn!(provider = provider.label(), "process: stt rejected key (401)");
                    (self.on_event)(PipelineEvent::Error {
                        message: format!("Invalid {} API key", provider.label()),
                    });
                    return None;
                }
                Err(SttError::MissingKey) => {
                    tracing::warn!(provider = provider.label(), "process: no stt key set");
                    (self.on_event)(PipelineEvent::Error {
                        message: format!("Set your {} API key in Settings", provider.label()),
                    });
                    return None;
                }
                Err(e) => {
                    tracing::warn!(idx, error = %e, "process: whisper chunk failed");
                    if let Some(dir) = dirs::data_dir().map(|d| d.join("murmel").join("failed"))
                    {
                        let _ = std::fs::create_dir_all(&dir);
                        let ts = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs();
                        let path = dir.join(format!("{ts}-chunk{idx}.wav"));
                        if let Err(e) = std::fs::write(&path, &wav_for_cache) {
                            tracing::warn!(error = %e, "failed-audio cache write failed");
                        } else {
                            tracing::info!(?path, "failed-audio cached");
                        }
                    }
                    (self.on_event)(PipelineEvent::Error {
                        message: format!("transcription failed (chunk {}): {e}", idx + 1),
                    });
                    return None;
                }
            };
            if !combined.is_empty() && !text.is_empty() {
                combined.push(' ');
            }
            combined.push_str(text.trim());
        }
        timings.stt_ms = Some(stt_start.elapsed().as_millis() as u64);
        Some(BatchTranscript {
            text: combined,
            model,
            bytes_sent: total_bytes_sent,
            bytes_received: total_bytes_received,
        })
    }

    /// Refine (if the active preset asks for it) and deliver the text to the
    /// target field, then record the dictation in the history.
    async fn finish_with_raw(
        self: Arc<Self>,
        raw: String,
        mut cost: CostInfo,
        refine_ctx_owned: Option<String>,
        paste_mode: PasteMode,
        allow_refine: bool,
        total_started_at: Instant,
        target_window: Option<isize>,
    ) {
        let preset_opt: Option<Preset> = if allow_refine {
            let s = self.settings.lock().await;
            s.presets.active().cloned()
        } else {
            None
        };
        let raw_for_history = raw.clone();
        let preset_name = preset_opt.as_ref().map(|p| p.name.clone());

        let should_stream = matches!(paste_mode, PasteMode::Streaming)
            && preset_opt
                .as_ref()
                .map(|p| !p.skip_refine && !p.system_prompt.is_empty())
                .unwrap_or(false);

        if should_stream {
            let preset = preset_opt.clone().unwrap();
            (self.on_event)(PipelineEvent::Refining {
                estimated_secs: estimate_refine_secs(raw.len()),
            });
            let refine_start = Instant::now();
            match self
                .refine
                .refine_stream_with_context(&preset, &raw, refine_ctx_owned.as_deref())
                .await
            {
                Ok((model, mut rx)) => {
                    cost.refine_model = Some(model.clone());
                    let mut ks = match inject::EnigoKeystroke::new() {
                        Ok(k) => k,
                        Err(e) => {
                            (self.on_event)(PipelineEvent::Error {
                                message: format!("keystroke: {e}"),
                            });
                            return;
                        }
                    };
                    use crate::inject::Keystroke;
                    // `typed` is what reached the target window, `full` the
                    // whole refined text. They differ once focus moved away:
                    // typing stops, but the stream is still read to the end
                    // so the full text can be offered for copying.
                    let mut typed = String::new();
                    let mut full = String::new();
                    let mut focus_lost = false;
                    let mut had_first = false;
                    while let Some(item) = rx.recv().await {
                        if self.cancel.swap(false, Ordering::AcqRel) {
                            tracing::info!("streaming cancelled by user");
                            (self.on_event)(PipelineEvent::Cancelled);
                            return;
                        }
                        match item {
                            Ok(StreamItem::Delta(content)) => {
                                if !had_first {
                                    had_first = true;
                                    cost.timings.time_to_first_delta_ms =
                                        Some(refine_start.elapsed().as_millis() as u64);
                                    tracing::info!("process: streaming first chunk");
                                }
                                cost.bytes_received += content.len() as u64;
                                full.push_str(&content);
                                if focus_lost {
                                    continue;
                                }
                                if focus_moved(target_window) {
                                    tracing::warn!(
                                        typed_len = typed.len(),
                                        "focus moved to another window, stopped typing"
                                    );
                                    focus_lost = true;
                                    continue;
                                }
                                if let Err(e) = ks.type_text(&content) {
                                    tracing::warn!(error = %e, "type_text failed mid-stream");
                                    break;
                                }
                                typed.push_str(&content);
                            }
                            Ok(StreamItem::Usage(u)) => {
                                cost.refine_input_tokens = Some(u.prompt_tokens);
                                cost.refine_output_tokens = Some(u.completion_tokens);
                                cost.refine_cost_usd = pricing::refine_cost_usd(
                                    &model,
                                    u.prompt_tokens,
                                    u.completion_tokens,
                                );
                            }
                            Ok(StreamItem::Done) => break,
                            Err(e) => {
                                tracing::warn!(error = %e, "stream error");
                                (self.on_event)(PipelineEvent::Error {
                                    message: format!("refine stream: {e}"),
                                });
                                let kept = if focus_lost { full } else { typed };
                                if !kept.is_empty() {
                                    cost.timings.refine_ms =
                                        Some(refine_start.elapsed().as_millis() as u64);
                                    cost.timings.total_ms =
                                        Some(total_started_at.elapsed().as_millis() as u64);
                                    let entry_id = self.history.append(
                                        raw_for_history,
                                        kept,
                                        preset_name,
                                        cost,
                                    );
                                    if focus_lost {
                                        (self.on_event)(PipelineEvent::FocusChanged { entry_id });
                                    }
                                }
                                return;
                            }
                        }
                    }
                    cost.timings.refine_ms =
                        Some(refine_start.elapsed().as_millis() as u64);
                    cost.timings.total_ms =
                        Some(total_started_at.elapsed().as_millis() as u64);
                    let kept = if focus_lost { full } else { typed.clone() };
                    let entry_id =
                        self.history.append(raw_for_history, kept, preset_name, cost);
                    tracing::info!(typed_len = typed.len(), "process: stream done");
                    if focus_lost {
                        (self.on_event)(PipelineEvent::FocusChanged { entry_id });
                    } else {
                        (self.on_event)(PipelineEvent::Done);
                    }
                    return;
                }
                Err(RefineError::Auth) | Err(RefineError::MissingKey) => {
                    tracing::warn!("streaming refine unavailable, falling back to clipboard mode");
                    (self.on_event)(PipelineEvent::Error {
                        message: "Refine key invalid/missing — pasting raw".into(),
                    });
                    self.clipboard_paste(
                        raw_for_history,
                        raw,
                        preset_name,
                        cost,
                        Some(total_started_at),
                        target_window,
                    )
                    .await;
                    return;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "stream start failed, falling back to clipboard");
                    self.clipboard_paste(
                        raw_for_history,
                        raw,
                        preset_name,
                        cost,
                        Some(total_started_at),
                        target_window,
                    )
                    .await;
                    return;
                }
            }
        }

        // Clipboard path (default).
        let final_text = match preset_opt {
            Some(p) if !p.skip_refine => {
                (self.on_event)(PipelineEvent::Refining {
                    estimated_secs: estimate_refine_secs(raw.len()),
                });
                let refine_start = Instant::now();
                match self
                    .refine
                    .refine_with_context(&p, &raw, refine_ctx_owned.as_deref())
                    .await
                {
                    Ok(r) => {
                        cost.refine_model = Some(r.model.clone());
                        cost.bytes_received += r.text.len() as u64;
                        if let Some(u) = r.usage {
                            cost.refine_input_tokens = Some(u.prompt_tokens);
                            cost.refine_output_tokens = Some(u.completion_tokens);
                            cost.refine_cost_usd = pricing::refine_cost_usd(
                                &r.model,
                                u.prompt_tokens,
                                u.completion_tokens,
                            );
                        }
                        cost.timings.refine_ms =
                            Some(refine_start.elapsed().as_millis() as u64);
                        r.text
                    }
                    Err(RefineError::Auth) => {
                        tracing::warn!("refine: openrouter rejected key (401), pasting raw");
                        (self.on_event)(PipelineEvent::Error {
                            message: "Invalid OpenRouter API key — pasting raw".into(),
                        });
                        raw
                    }
                    Err(RefineError::MissingKey) => {
                        tracing::info!("refine: no openrouter key, pasting raw");
                        raw
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "refine failed, pasting raw");
                        raw
                    }
                }
            }
            _ => raw,
        };
        if self.check_cancel() {
            return;
        }
        self.clipboard_paste(
            raw_for_history,
            final_text,
            preset_name,
            cost,
            Some(total_started_at),
            target_window,
        )
        .await;
    }

    /// Refine selected text directly — bypasses recording. Triggered when the
    /// hotkey is pressed while text is highlighted in the foreground app.
    async fn refine_selection(self: Arc<Self>, raw: String) {
        // Runs right after the hotkey press, so this is the window holding
        // the selection that the refined text replaces.
        let target_window = crate::foreground::foreground_hwnd();
        let preset_opt: Option<Preset> = {
            let s = self.settings.lock().await;
            s.presets.active().cloned()
        };
        let preset = match preset_opt {
            Some(p) if !p.skip_refine && !p.system_prompt.is_empty() => p,
            _ => {
                tracing::info!("refine_selection: no active refine preset, ignoring");
                (self.on_event)(PipelineEvent::Error {
                    message: "Active preset has no refine prompt".into(),
                });
                return;
            }
        };
        let preset_name = Some(preset.name.clone());
        let captured = self.context_store.take();
        let refine_ctx_owned: Option<String> = captured.as_ref().map(|c| c.text.clone());
        let context_chars: u32 = captured
            .as_ref()
            .map(|c| c.text.chars().count() as u32)
            .unwrap_or(0);
        let context_used_flag = captured.is_some();
        if context_used_flag {
            (self.on_event)(PipelineEvent::ContextConsumed);
        }
        let mut cost = CostInfo {
            audio_seconds: 0.0,
            stt_cost_usd: 0.0,
            stt_model: None,
            refine_model: None,
            refine_input_tokens: None,
            refine_output_tokens: None,
            refine_cost_usd: None,
            bytes_sent: raw.len() as u64,
            bytes_received: 0,
            context_used: context_used_flag,
            context_chars,
            app_rule_name: None,
            timings: crate::history::Timings::default(),
        };
        (self.on_event)(PipelineEvent::Refining {
            estimated_secs: estimate_refine_secs(raw.len()),
        });
        let final_text = match self
            .refine
            .refine_with_context(&preset, &raw, refine_ctx_owned.as_deref())
            .await
        {
            Ok(r) => {
                cost.refine_model = Some(r.model.clone());
                cost.bytes_received += r.text.len() as u64;
                if let Some(u) = r.usage {
                    cost.refine_input_tokens = Some(u.prompt_tokens);
                    cost.refine_output_tokens = Some(u.completion_tokens);
                    cost.refine_cost_usd = pricing::refine_cost_usd(
                        &r.model,
                        u.prompt_tokens,
                        u.completion_tokens,
                    );
                }
                r.text
            }
            Err(RefineError::Auth) => {
                (self.on_event)(PipelineEvent::Error {
                    message: "Invalid refine API key".into(),
                });
                return;
            }
            Err(RefineError::MissingKey) => {
                (self.on_event)(PipelineEvent::Error {
                    message: "Set your OpenRouter/OpenAI key in Settings".into(),
                });
                return;
            }
            Err(e) => {
                tracing::warn!(error = %e, "refine_selection: refine failed");
                (self.on_event)(PipelineEvent::Error {
                    message: format!("refine: {e}"),
                });
                return;
            }
        };
        self.clipboard_paste(raw, final_text, preset_name, cost, None, target_window)
            .await;
    }

    async fn clipboard_paste(
        self: Arc<Self>,
        raw_for_history: String,
        final_text: String,
        preset_name: Option<String>,
        mut cost: CostInfo,
        total_started_at: Option<Instant>,
        target_window: Option<isize>,
    ) {
        if focus_moved(target_window) {
            tracing::warn!(
                text_len = final_text.len(),
                "focus moved to another window, not pasting"
            );
            if let Some(t0) = total_started_at {
                cost.timings.total_ms = Some(t0.elapsed().as_millis() as u64);
            }
            let entry_id = self
                .history
                .append(raw_for_history, final_text, preset_name, cost);
            (self.on_event)(PipelineEvent::FocusChanged { entry_id });
            return;
        }
        let mut cb = match inject::ArboardClipboard::new() {
            Ok(c) => c,
            Err(e) => {
                (self.on_event)(PipelineEvent::Error {
                    message: format!("clipboard: {e}"),
                });
                return;
            }
        };
        let mut ks = match inject::EnigoKeystroke::new() {
            Ok(k) => k,
            Err(e) => {
                (self.on_event)(PipelineEvent::Error {
                    message: format!("keystroke: {e}"),
                });
                return;
            }
        };
        tracing::info!(
            text_len = final_text.len(),
            stt_usd = cost.stt_cost_usd,
            refine_usd = ?cost.refine_cost_usd,
            "process: pasting"
        );
        let paste_start = Instant::now();
        let inject_result = inject::inject(&final_text, &mut cb, &mut ks).await;
        cost.timings.paste_ms = Some(paste_start.elapsed().as_millis() as u64);
        if let Some(t0) = total_started_at {
            cost.timings.total_ms = Some(t0.elapsed().as_millis() as u64);
        }
        self.history.append(
            raw_for_history,
            final_text.clone(),
            preset_name,
            cost,
        );
        if let Err(e) = inject_result {
            tracing::warn!(error = %e, "process: inject failed");
            (self.on_event)(PipelineEvent::Error {
                message: format!("inject: {e} (text saved to history)"),
            });
            return;
        }
        tracing::info!("process: done");
        (self.on_event)(PipelineEvent::Done);
    }
}
