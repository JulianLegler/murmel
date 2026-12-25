<script lang="ts">
  import { onMount } from "svelte";
  import { getVersion } from "@tauri-apps/api/app";
  import { api, type Settings, type PasteMode, type TriggerMode, type UpdateInfo } from "$lib/api";
  import HotkeyCapture from "$lib/HotkeyCapture.svelte";

  let { settings = $bindable(), onchange }: { settings: Settings; onchange: () => void } = $props();
  let devices = $state<string[]>([]);

  let appVersion = $state("");
  let updateInfo = $state<UpdateInfo | null>(null);
  let updateStatus = $state<"idle" | "checking" | "uptodate" | "installing" | "error">("idle");
  let updateError = $state("");

  onMount(async () => {
    devices = await api.listAudioDevices();
    appVersion = await getVersion().catch(() => "");
    updateInfo = await api.updatePending().catch(() => null);
  });

  async function checkForUpdate() {
    updateStatus = "checking";
    updateError = "";
    try {
      updateInfo = await api.updateCheck();
      updateStatus = updateInfo ? "idle" : "uptodate";
    } catch (err) {
      updateStatus = "error";
      updateError = String(err);
    }
  }

  async function installUpdate() {
    updateStatus = "installing";
    updateError = "";
    try {
      // On success the app restarts, so this only returns on failure.
      await api.updateInstall();
    } catch (err) {
      updateStatus = "error";
      updateError = String(err);
    }
  }

  type ModeCard = { id: PasteMode; name: string; sub: string; desc: string; icon: string };
  const modes: ModeCard[] = [
    { id: "clipboard", name: "Clipboard", sub: "Paste at end", desc: "Most accurate — waits for the full transcript, then pastes.", icon: "📋" },
    { id: "streaming", name: "Streaming", sub: "Type as refined", desc: "Words appear as the LLM cleans them up. Best balance.", icon: "⌨" },
    { id: "live",      name: "Live",      sub: "Real-time",     desc: "Text appears while you're still speaking. Lowest latency.", icon: "🎙" },
  ];

  function pickMode(m: PasteMode) {
    settings.paste_mode = m;
    onchange();
  }

  // Live paste mode types the session's deltas, so it cannot run without it.
  const liveForced = $derived(settings.paste_mode === "live");

  function pickTrigger(t: TriggerMode) {
    settings.trigger_mode = t;
    onchange();
  }

  // Curated model lists. `value: null` renders the free-text box so any
  // identifier the provider supports stays reachable.
  type ModelChoice = { value: string | null; label: string; note: string };

  const STT_MODELS: ModelChoice[] = [
    { value: "gpt-4o-mini-transcribe", label: "gpt-4o-mini-transcribe", note: "Recommended — fast, $0.003/min" },
    { value: "gpt-4o-transcribe", label: "gpt-4o-transcribe", note: "Most accurate, $0.006/min" },
    { value: "whisper-1", label: "whisper-1", note: "Older, $0.006/min" },
    { value: "voxtral-mini-transcribe-3", label: "voxtral-mini-transcribe-3", note: "Mistral, $0.0035/min" },
    { value: "voxtral-small-transcribe-3", label: "voxtral-small-transcribe-3", note: "Mistral, most accurate, $0.004/min" },
    { value: null, label: "Custom…", note: "" },
  ];

  // Realtime models for the live session (live transcription / Live paste
  // mode). The id picks the provider, like the STT model.
  const LIVE_MODELS: ModelChoice[] = [
    { value: "gpt-live-transcribe", label: "gpt-live-transcribe", note: "OpenAI, $0.017/min" },
    { value: "voxtral-mini-transcribe-realtime-3", label: "voxtral-mini-transcribe-realtime-3", note: "Mistral, $0.008/min" },
    { value: null, label: "Custom…", note: "" },
  ];

  // Latency is what matters here, not benchmark quality — refine sits between
  // releasing the hotkey and seeing text. Reasoning-capable models can decide
  // to think first and add 10+ seconds, so the safe picks are the ones that
  // can't.
  const REFINE_MODELS: ModelChoice[] = [
    { value: "openai/gpt-4.1-nano", label: "openai/gpt-4.1-nano", note: "Recommended — fastest, no reasoning" },
    { value: "openai/gpt-4o-mini", label: "openai/gpt-4o-mini", note: "Fast, proven, 1.5× the price" },
    { value: "google/gemini-2.5-flash-lite", label: "google/gemini-2.5-flash-lite", note: "Fast, but can think first" },
    { value: "deepseek/deepseek-v4-flash", label: "deepseek/deepseek-v4-flash", note: "Cheapest, but often slow" },
    { value: null, label: "Custom…", note: "" },
  ];

  // `null` = the "Custom…" entry, which reveals the text input.
  let sttCustom = $state(!STT_MODELS.some((m) => m.value === settings.stt_model));
  let refineCustom = $state(!REFINE_MODELS.some((m) => m.value === settings.refine_model));
  let liveCustom = $state(!LIVE_MODELS.some((m) => m.value === settings.live_model));

  function pickModel(kind: "stt" | "live" | "refine", e: Event) {
    const v = (e.currentTarget as HTMLSelectElement).value;
    const custom = v === "";
    if (kind === "stt") {
      sttCustom = custom;
      if (!custom) settings.stt_model = v;
    } else if (kind === "live") {
      liveCustom = custom;
      if (!custom) settings.live_model = v;
    } else {
      refineCustom = custom;
      if (!custom) settings.refine_model = v;
    }
    if (!custom) onchange();
  }
</script>

<p class="lede">Configure how Murmel behaves day to day.</p>

<!-- Audio -->
<section class="card">
  <header class="card-head">Audio</header>
  <div class="card-body">
    <div class="row">
      <div class="row-meta">
        <div class="row-label">Hotkey</div>
        <div class="row-hint">
          Click <em>Record</em> and press the keys you want. Modifiers on their own work too —
          hold <span class="kbd">Ctrl</span> <span class="kbd">Win</span> and let go.
          Applies immediately, no restart needed.
        </div>
      </div>
      <div class="row-control hotkey-control">
        <HotkeyCapture bind:binding={settings.hotkey} {onchange} status />
      </div>
    </div>
    <div class="row">
      <div class="row-meta">
        <div class="row-label">Share hotkey with other apps</div>
        <div class="row-hint">
          Murmel only listens for the hotkey instead of capturing it, so other apps bound to
          the same keys still react, for example a Discord mute keybind while you dictate.
          The app you are typing in receives the keys too.
        </div>
      </div>
      <div class="row-control">
        <label class="toggle">
          <input type="checkbox" bind:checked={settings.hotkey_shared} onchange={onchange} />
          <span class="track"><span class="thumb"></span></span>
        </label>
      </div>
    </div>
    <div class="row">
      <div class="row-meta">
        <div class="row-label">Trigger</div>
        <div class="row-hint">
          Toggle: tap to start, tap again to stop. Push-to-talk: hold to record, release to submit.
        </div>
      </div>
      <div class="row-control">
        <div class="seg" role="radiogroup" aria-label="Trigger mode">
          <button
            type="button"
            role="radio"
            aria-checked={settings.trigger_mode === "toggle"}
            class:selected={settings.trigger_mode === "toggle"}
            onclick={() => pickTrigger("toggle")}
          >Toggle</button>
          <button
            type="button"
            role="radio"
            aria-checked={settings.trigger_mode === "push_to_talk"}
            class:selected={settings.trigger_mode === "push_to_talk"}
            onclick={() => pickTrigger("push_to_talk")}
          >Push-to-talk</button>
        </div>
      </div>
    </div>
    <div class="row">
      <div class="row-meta">
        <div class="row-label">Microphone</div>
        <div class="row-hint">Defaults to your system input device.</div>
      </div>
      <div class="row-control">
        <select class="select" bind:value={settings.audio_device} onchange={onchange}>
          <option value={null}>System default</option>
          {#each devices as d}
            <option value={d}>{d}</option>
          {/each}
        </select>
      </div>
    </div>
    <div class="row">
      <div class="row-meta">
        <div class="row-label">Language</div>
        <div class="row-hint">Auto-detects per recording. Used when no app rule overrides it.</div>
      </div>
      <div class="row-control">
        <select class="select" bind:value={settings.language} onchange={onchange}>
          <option value="auto">Auto</option>
          <option value="de">Deutsch</option>
          <option value="en">English</option>
        </select>
      </div>
    </div>
    <div class="row">
      <div class="row-meta">
        <div class="row-label">Start sound</div>
        <div class="row-hint">Plays a soft click when recording begins.</div>
      </div>
      <div class="row-control">
        <label class="toggle">
          <input type="checkbox" bind:checked={settings.start_beep} onchange={onchange} />
          <span class="track"><span class="thumb"></span></span>
        </label>
      </div>
    </div>
    <div class="row last">
      <div class="row-meta">
        <div class="row-label">End sound</div>
        <div class="row-hint">Plays once the transcript has been pasted.</div>
      </div>
      <div class="row-control">
        <label class="toggle">
          <input type="checkbox" bind:checked={settings.end_beep} onchange={onchange} />
          <span class="track"><span class="thumb"></span></span>
        </label>
      </div>
    </div>
  </div>
</section>

<!-- Vorlesen -->
<section class="card">
  <header class="card-head">Vorlesen</header>
  <div class="card-body">
    <div class="row">
      <div class="row-meta">
        <div class="row-label">Stimme</div>
        <div class="row-hint">OpenAI TTS-Stimme für die Vorlesefunktion.</div>
      </div>
      <div class="row-control">
        <select class="select" bind:value={settings.tts.voice} onchange={onchange}>
          {#each ["alloy", "ash", "ballad", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer", "verse"] as v}
            <option value={v}>{v}</option>
          {/each}
        </select>
      </div>
    </div>
    <div class="row last">
      <div class="row-meta">
        <div class="row-label">Hotkey</div>
        <div class="row-hint">Vorlesen-Bindung. Aufnehmen und Tasten drücken. Neustart erforderlich.</div>
      </div>
      <div class="row-control hotkey-control">
        <HotkeyCapture bind:binding={settings.tts.hotkey} {onchange} />
      </div>
    </div>
  </div>
</section>

<!-- Models -->
<section class="card">
  <header class="card-head">Models</header>
  <div class="card-body">
    <div class="row">
      <div class="row-meta">
        <div class="row-label">STT model</div>
        <div class="row-hint">
          Speech-to-text. <code>voxtral-*</code> models run on Mistral and need a Mistral key,
          all others run on OpenAI.
        </div>
      </div>
      <div class="row-control model-control">
        <select
          class="select"
          value={sttCustom ? "" : settings.stt_model}
          onchange={(e) => pickModel("stt", e)}
        >
          {#each STT_MODELS as m}
            <option value={m.value ?? ""}>{m.label}{m.note ? ` — ${m.note}` : ""}</option>
          {/each}
        </select>
        {#if sttCustom}
          <input class="input wide" bind:value={settings.stt_model} onchange={onchange} placeholder="model identifier" />
        {/if}
      </div>
    </div>
    <div class="row">
      <div class="row-meta">
        <div class="row-label">Live model</div>
        <div class="row-hint">
          Used while you speak, when live transcription or Live mode is on. The STT model above
          stays the fallback if the live session fails.
        </div>
      </div>
      <div class="row-control model-control">
        <select
          class="select"
          value={liveCustom ? "" : settings.live_model}
          onchange={(e) => pickModel("live", e)}
        >
          {#each LIVE_MODELS as m}
            <option value={m.value ?? ""}>{m.label}{m.note ? ` — ${m.note}` : ""}</option>
          {/each}
        </select>
        {#if liveCustom}
          <input class="input wide" bind:value={settings.live_model} onchange={onchange} placeholder="model identifier" />
        {/if}
      </div>
    </div>
    <div class="row last">
      <div class="row-meta">
        <div class="row-label">Refine model</div>
        <div class="row-hint">
          The LLM clean-up pass. Non-OpenAI models need an OpenRouter key —
          without one, Murmel falls back to OpenAI's <code>gpt-4o-mini</code>.
        </div>
      </div>
      <div class="row-control model-control">
        <select
          class="select"
          value={refineCustom ? "" : settings.refine_model}
          onchange={(e) => pickModel("refine", e)}
        >
          {#each REFINE_MODELS as m}
            <option value={m.value ?? ""}>{m.label}{m.note ? ` — ${m.note}` : ""}</option>
          {/each}
        </select>
        {#if refineCustom}
          <input class="input wide" bind:value={settings.refine_model} onchange={onchange} placeholder="provider/model" />
        {/if}
      </div>
    </div>
  </div>
</section>

<!-- Output -->
<section class="card">
  <header class="card-head">Output</header>
  <div class="card-body wide-pad">
    <div class="block-title">Paste mode</div>
    <div class="block-hint">How transcribed text appears in your focused field.</div>
    <div class="mode-grid">
      {#each modes as m (m.id)}
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div
          class="mode-card"
          class:selected={settings.paste_mode === m.id}
          onclick={() => pickMode(m.id)}
        >
          {#if settings.paste_mode === m.id}
            <span class="check" aria-hidden="true">
              <svg width="10" height="10" viewBox="0 0 16 16" fill="none">
                <path d="M3 8L7 12L13 4" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" />
              </svg>
            </span>
          {/if}
          <div class="mode-icon">{m.icon}</div>
          <div class="mode-name">{m.name}</div>
          <div class="mode-sub">{m.sub}</div>
          <div class="mode-desc">{m.desc}</div>
        </div>
      {/each}
    </div>
    <div class="row last live-row">
      <div class="row-meta">
        <div class="row-label">Live transcription</div>
        <div class="row-hint">
          {#if liveForced}
            Live mode always uses live transcription.
          {:else}
            Transcribes while you speak, shows a live preview in the pill and pastes almost instantly on release. Turn off to use the classic upload-after-release path (cheaper).
          {/if}
        </div>
      </div>
      <div class="row-control">
        <label class="toggle" class:disabled={liveForced}>
          <input
            type="checkbox"
            checked={liveForced || settings.live_transcription}
            disabled={liveForced}
            onchange={(e) => {
              settings.live_transcription = e.currentTarget.checked;
              onchange();
            }}
          />
          <span class="track"><span class="thumb"></span></span>
        </label>
      </div>
    </div>
  </div>
</section>

<!-- System -->
<section class="card">
  <header class="card-head">System</header>
  <div class="card-body">
    <div class="row">
      <div class="row-meta">
        <div class="row-label">Show overlay pill</div>
        <div class="row-hint">
          The floating mic indicator at the bottom of your screen. Off: the pill
          disappears and only a small level meter shows while you're dictating.
        </div>
      </div>
      <div class="row-control">
        <label class="toggle">
          <input type="checkbox" bind:checked={settings.overlay_enabled} onchange={onchange} />
          <span class="track"><span class="thumb"></span></span>
        </label>
      </div>
    </div>
    <div class="row">
      <div class="row-meta">
        <div class="row-label">Launch at startup</div>
        <div class="row-hint">Murmel starts hidden in your tray when you sign in.</div>
      </div>
      <div class="row-control">
        <label class="toggle">
          <input type="checkbox" bind:checked={settings.auto_start} onchange={onchange} />
          <span class="track"><span class="thumb"></span></span>
        </label>
      </div>
    </div>
    <div class="row">
      <div class="row-meta">
        <div class="row-label">Hide settings on launch</div>
        <div class="row-hint">Re-open via the tray icon's “Settings” entry.</div>
      </div>
      <div class="row-control">
        <label class="toggle">
          <input type="checkbox" bind:checked={settings.start_hidden} onchange={onchange} />
          <span class="track"><span class="thumb"></span></span>
        </label>
      </div>
    </div>
    <div class="row">
      <div class="row-meta">
        <div class="row-label">Capture context with double Ctrl+C</div>
        <div class="row-hint">Pre-loads the selected text as prompt context. Restart required.</div>
      </div>
      <div class="row-control">
        <label class="toggle">
          <input type="checkbox" bind:checked={settings.context_capture_enabled} onchange={onchange} />
          <span class="track"><span class="thumb"></span></span>
        </label>
      </div>
    </div>
    <div class="row">
      <div class="row-meta">
        <div class="row-label">Verbose logging</div>
        <div class="row-hint">Writes detailed events to <code>%APPDATA%\murmel\logs\murmel.log</code>.</div>
      </div>
      <div class="row-control">
        <label class="toggle">
          <input type="checkbox" bind:checked={settings.verbose_logging} onchange={onchange} />
          <span class="track"><span class="thumb"></span></span>
        </label>
      </div>
    </div>
    <div class="row last">
      <div class="row-meta">
        <div class="row-label">Auto-minimize pill</div>
        <div class="row-hint">Shrinks the pill to a dot after this many ms of idle. 0 = off.</div>
      </div>
      <div class="row-control">
        <input
          class="input number"
          type="number"
          min="0"
          step="500"
          bind:value={settings.idle_minimize_timeout_ms}
          onchange={onchange}
        />
        <span class="suffix">ms</span>
      </div>
    </div>
  </div>
</section>

<!-- Updates -->
<section class="card">
  <header class="card-head">Updates</header>
  <div class="card-body">
    <div class="row last">
      <div class="row-meta">
        <div class="row-label">
          Murmel {appVersion}
        </div>
        <div class="row-hint">
          {#if updateStatus === "installing"}
            Downloading and installing. Murmel restarts when it is done.
          {:else if updateStatus === "error"}
            Update failed: {updateError}
          {:else if updateInfo}
            Version {updateInfo.version} is available.
          {:else if updateStatus === "checking"}
            Checking for updates.
          {:else if updateStatus === "uptodate"}
            You are on the latest version.
          {:else}
            Murmel checks for updates every time it starts.
          {/if}
        </div>
      </div>
      <div class="row-control">
        {#if updateInfo}
          <button class="update-action primary" disabled={updateStatus === "installing"} onclick={installUpdate}>
            {updateStatus === "installing" ? "Installing" : `Install ${updateInfo.version}`}
          </button>
        {:else}
          <button class="update-action" disabled={updateStatus === "checking"} onclick={checkForUpdate}>
            Check now
          </button>
        {/if}
      </div>
    </div>
  </div>
</section>

<style>
  .update-action {
    display: inline-flex;
    align-items: center;
    padding: 8px 14px;
    border-radius: var(--r-md);
    border: 1px solid oklch(1 0 0 / 0.1);
    background: oklch(1 0 0 / 0.06);
    color: var(--fg-0);
    font-family: inherit;
    font-size: 13px;
    font-weight: 500;
    cursor: pointer;
    transition: all 160ms var(--ease-out);
  }
  .update-action:hover:not(:disabled) {
    background: oklch(1 0 0 / 0.1);
  }
  .update-action.primary {
    background: var(--grad-primary);
    border-color: transparent;
    color: oklch(0.16 0 0);
    font-weight: 600;
  }
  .update-action:disabled {
    opacity: 0.6;
    cursor: default;
  }

  .lede {
    margin: 0 0 20px;
    color: var(--fg-2);
    font-size: 13px;
  }

  .card {
    margin-bottom: 16px;
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-lg);
    overflow: hidden;
    box-shadow: var(--inner-top);
  }
  .card-head {
    padding: 14px 20px;
    border-bottom: 1px solid var(--line-1);
    font-size: 13px;
    font-weight: 600;
    color: var(--fg-1);
    letter-spacing: -0.005em;
  }
  .card-body {
    padding: 0 20px;
  }
  .card-body.wide-pad {
    padding: 20px;
  }

  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 24px;
    padding: 14px 0;
    border-bottom: 1px solid var(--line-1);
  }
  .row.last { border-bottom: none; }

  .row-meta { flex: 1; min-width: 0; }
  .row-label {
    font-size: 13px;
    color: var(--fg-0);
    font-weight: 500;
    letter-spacing: -0.005em;
    margin-bottom: 2px;
  }
  .row-hint {
    font-size: 12px;
    color: var(--fg-2);
    line-height: 1.4;
  }
  .row-hint code {
    font-family: var(--font-mono);
    font-size: 11px;
    background: var(--bg-3);
    padding: 1px 5px;
    border-radius: var(--r-xs);
    color: var(--fg-1);
  }

  .row-control {
    flex-shrink: 0;
    display: inline-flex;
    align-items: center;
    gap: 8px;
  }

  /* Inputs */
  .input {
    background: var(--bg-0);
    color: var(--fg-0);
    border: 1px solid var(--line-2);
    border-radius: var(--r-md);
    padding: 0 12px;
    height: 32px;
    font-size: 13px;
    font-family: inherit;
    outline: none;
    transition: border-color 160ms var(--ease-out), box-shadow 160ms var(--ease-out);
  }
  .input:focus {
    border-color: var(--accent-violet);
    box-shadow: 0 0 0 3px oklch(0.68 0.20 295 / 0.18);
  }
  .input.wide { width: 260px; }
  .input.number { width: 110px; text-align: right; }
  .suffix {
    font-size: 11px;
    color: var(--fg-3);
  }

  /* Selects — use a chevron via background image so they read like the rest */
  .select {
    appearance: none;
    -webkit-appearance: none;
    background: var(--bg-3) url("data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10' viewBox='0 0 8 8'><path d='M1 3L4 6L7 3' stroke='%23c4c4c4' stroke-width='1.2' fill='none' stroke-linecap='round'/></svg>") no-repeat right 10px center;
    color: var(--fg-0);
    border: 1px solid var(--line-2);
    border-radius: var(--r-md);
    padding: 0 30px 0 12px;
    height: 32px;
    font-size: 13px;
    font-family: inherit;
    cursor: pointer;
    min-width: 200px;
    outline: none;
    transition: border-color 160ms;
  }
  .select:focus {
    border-color: var(--accent-violet);
    box-shadow: 0 0 0 3px oklch(0.68 0.20 295 / 0.18);
  }

  /* Toggle — checkbox visually replaced with a sliding pill */
  .toggle {
    position: relative;
    display: inline-block;
    width: 36px;
    height: 22px;
    cursor: pointer;
    flex-shrink: 0;
  }
  .toggle input {
    position: absolute;
    inset: 0;
    opacity: 0;
    margin: 0;
    cursor: pointer;
  }
  .toggle .track {
    position: absolute;
    inset: 0;
    background: var(--bg-4);
    border: 1px solid var(--line-2);
    border-radius: var(--r-pill);
    transition: background 200ms var(--ease-out), border-color 200ms;
  }
  .toggle .thumb {
    position: absolute;
    top: 2px;
    left: 2px;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: white;
    box-shadow: 0 1px 3px oklch(0 0 0 / 0.4);
    transition: left 180ms var(--ease-spring);
  }
  .toggle input:checked + .track {
    background: var(--grad-primary);
    border-color: transparent;
  }
  .toggle input:checked + .track .thumb { left: 17px; }
  .toggle input:focus-visible + .track {
    box-shadow: 0 0 0 3px oklch(0.68 0.20 295 / 0.35);
  }

  .toggle.disabled,
  .toggle.disabled input {
    cursor: not-allowed;
  }
  .toggle.disabled .track {
    opacity: 0.5;
  }

  /* Live transcription row below the paste-mode cards */
  .live-row {
    margin-top: 16px;
    padding-bottom: 0;
    border-top: 1px solid var(--line-1);
  }

  /* Block heading inside Output card */
  .block-title {
    font-size: 13px;
    color: var(--fg-1);
    font-weight: 500;
    margin-bottom: 4px;
  }
  .block-hint {
    font-size: 12px;
    color: var(--fg-2);
    margin-bottom: 12px;
  }

  /* Paste-mode 3-card picker */
  .mode-grid {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 8px;
  }
  .mode-card {
    position: relative;
    padding: 14px;
    border-radius: var(--r-md);
    border: 1px solid var(--line-2);
    background: var(--bg-2);
    cursor: pointer;
    transition: all 200ms var(--ease-out);
  }
  .mode-card:hover {
    border-color: var(--line-3);
    background: var(--bg-3);
  }
  .mode-card.selected {
    border-color: var(--accent-violet);
    background: oklch(0.68 0.20 295 / 0.08);
    box-shadow: 0 0 0 3px oklch(0.68 0.20 295 / 0.15);
  }
  .check {
    position: absolute;
    top: 10px;
    right: 10px;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: var(--accent-violet);
    color: oklch(0.16 0 0);
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .mode-icon {
    font-size: 18px;
    margin-bottom: 8px;
  }
  .mode-name {
    font-size: 13px;
    font-weight: 600;
    margin-bottom: 2px;
  }
  .mode-sub {
    font-size: 11px;
    color: var(--fg-2);
    margin-bottom: 8px;
  }
  .mode-desc {
    font-size: 11.5px;
    color: var(--fg-2);
    line-height: 1.5;
  }

  /* Segmented control */
  .seg {
    display: inline-flex;
    background: var(--bg-3);
    border: 1px solid var(--line-2);
    border-radius: var(--r-md);
    padding: 2px;
    gap: 2px;
  }
  .seg button {
    appearance: none;
    background: transparent;
    border: none;
    color: var(--fg-2);
    font: inherit;
    font-size: 12px;
    padding: 5px 12px;
    border-radius: calc(var(--r-md) - 3px);
    cursor: pointer;
    transition: background 160ms var(--ease-out), color 160ms;
  }
  .seg button:hover {
    color: var(--fg-1);
  }
  .seg button.selected {
    background: var(--bg-1);
    color: var(--fg-0);
    box-shadow: 0 1px 2px oklch(0 0 0 / 0.4);
  }
  .seg button:focus-visible {
    outline: 2px solid var(--accent-violet);
    outline-offset: 1px;
  }

  /* Kbd chip — matches tokens.css .kbd */
  .kbd {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 22px;
    height: 22px;
    padding: 0 6px;
    font-family: var(--font-mono);
    font-size: 11px;
    font-weight: 500;
    color: var(--fg-1);
    background: var(--bg-3);
    border: 1px solid var(--line-2);
    border-radius: var(--r-sm);
    box-shadow: var(--inner-top), 0 1px 0 oklch(0 0 0 / 0.4);
  }

  /* Hotkey row — let chips wrap naturally next to the key input */
  .hotkey-control {
    flex-wrap: wrap;
    justify-content: flex-end;
    max-width: 280px;
    gap: 4px;
  }

  /* Model rows stack the picker over the custom-identifier box */
  .model-control {
    flex-direction: column;
    align-items: stretch;
    gap: 6px;
    min-width: 280px;
  }
</style>
