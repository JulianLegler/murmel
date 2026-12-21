<script lang="ts">
  import { listen } from "@tauri-apps/api/event";
  import { onMount, onDestroy } from "svelte";
  import { api, type Preset, type Settings, type ContextPreview, type TtsState, type UpdateInfo } from "$lib/api";

  type Ev =
    | { kind: "selection_detected"; chars: number }
    | { kind: "recording"; level: number }
    | { kind: "preview"; text: string }
    | { kind: "transcribing"; estimated_secs: number }
    | { kind: "refining"; estimated_secs: number }
    | { kind: "done" }
    | { kind: "cancelled" }
    | { kind: "error"; message: string }
    | { kind: "context_consumed" }
    | { kind: "focus_changed"; entry_id: string };

  const BAR_COUNT = 18;
  let status = $state("Ready");
  let level = $state(0);
  let visible = $state(true);
  let recording = $state(false);
  // Tail of the running live transcript, shown in the bubble above the pill.
  let previewText = $state("");
  let selectionChars = $state(0);
  let history = $state<number[]>(new Array(BAR_COUNT).fill(0));
  let phase = $state<"idle" | "transcribing" | "refining">("idle");
  let phaseStart = 0;
  let phaseEst = 0;
  let progress = $state(0);
  let progressTimer: ReturnType<typeof setInterval> | null = null;
  let presets = $state<Preset[]>([]);
  let activeId = $state<string | null>(null);
  let menuOpen = $state(false);
  let settingsRef = $state<Settings | null>(null);
  let pillEl = $state<HTMLDivElement | null>(null);
  // Slack around the pill (per side) inside the host window. Generous so the
  // PillClassic drop-shadow + accent-ring glow render without being clipped
  // by the invisible window borders.
  const PILL_PADDING = 40;
  let lastReportedWidth = 0;
  let resizeObserver: ResizeObserver | null = null;
  let menuEl = $state<HTMLDivElement | null>(null);
  let stripEl = $state<HTMLDivElement | null>(null);
  let previewEl = $state<HTMLDivElement | null>(null);
  let ttsState = $state<TtsState>({ kind: "idle" });
  let unlistenTts: (() => void) | null = null;
  let unlistenUpdate: (() => void) | null = null;
  // Update hint: shown in the pill from the moment an update is found until
  // the first recording starts, so it never gets in the way of dictating.
  let updateInfo = $state<UpdateInfo | null>(null);
  let updateHint = $state(false);
  let updating = $state(false);
  // Focus left the target window before the paste, so the text was not
  // inserted. Holds the history entry to copy; the warning stays until the
  // user copies, dismisses, or starts the next recording.
  let rescueEntryId = $state<string | null>(null);

  async function copyRescued(e: MouseEvent) {
    e.stopPropagation();
    if (!rescueEntryId) return;
    try {
      await api.copyHistoryEntry(rescueEntryId);
      rescueEntryId = null;
      show("Copied, paste with Ctrl+V", 2500);
    } catch (err) {
      show(`⚠ Copy failed: ${err}`, 4000);
    }
  }

  function dismissRescue(e: MouseEvent) {
    e.stopPropagation();
    rescueEntryId = null;
    show("Ready");
  }

  function offerUpdate(info: UpdateInfo) {
    updateInfo = info;
    updateHint = true;
    minimized = false;
  }

  async function installUpdate(e: MouseEvent) {
    e.stopPropagation();
    if (updating) return;
    updating = true;
    try {
      // On success the app restarts, so this only returns on failure.
      await api.updateInstall();
    } catch (err) {
      updating = false;
      show(`⚠ Update: ${err}`, 4000);
    }
  }
  let contextPreview = $state<ContextPreview | null>(null);
  let stripExpanded = $state(false);
  let collapseTimer: ReturnType<typeof setTimeout> | null = null;
  const STRIP_COLLAPSE_DELAY_MS = 2000;
  let minimized = $state(false);
  let pillHovered = $state(false);
  let idleTimer: ReturnType<typeof setTimeout> | null = null;

  function clearIdleTimer() {
    if (idleTimer) {
      clearTimeout(idleTimer);
      idleTimer = null;
    }
  }

  function cancelMinimize() {
    minimized = false;
    clearIdleTimer();
  }
  let unlistenContextCaptured: (() => void) | null = null;
  let unlistenContextCleared: (() => void) | null = null;

  async function loadPresets() {
    try {
      const s = await api.getSettings();
      settingsRef = s;
      presets = s.presets.presets;
      activeId = s.presets.active_id;
    } catch (e) {
      console.warn("[overlay] loadPresets failed", e);
    }
  }

  async function togglePasteMode(e: MouseEvent) {
    e.stopPropagation();
    if (!settingsRef) return;
    const order = ["clipboard", "streaming", "live"] as const;
    const idx = order.indexOf(settingsRef.paste_mode);
    settingsRef.paste_mode = order[(idx + 1) % order.length];
    try {
      await api.saveSettings(settingsRef);
    } catch (err) {
      console.warn("[overlay] toggle paste_mode failed", err);
    }
  }

  function modeLabel(mode: string): string {
    switch (mode) {
      case "live": return "🎙 Live";
      case "streaming": return "⌨ Type";
      default: return "📋 Paste";
    }
  }

  async function pickPreset(id: string) {
    activeId = id;
    menuOpen = false;
    api.setOverlayExpanded(false).catch(() => {});
    try {
      await api.setActivePreset(id);
    } catch (e) {
      console.warn("[overlay] setActivePreset failed", e);
    }
  }

  function toggleMenu(e: MouseEvent) {
    e.stopPropagation();
    menuOpen = !menuOpen;
    api.setOverlayExpanded(menuOpen).catch(() => {});
  }

  function pushLevel(v: number) {
    // Light compression so quiet speech shows clearly without clipping shouts.
    const scaled = Math.min(1, Math.pow(v, 0.6) * 2.2);
    history = [...history.slice(1), scaled];
  }

  function resetHistory() {
    history = new Array(BAR_COUNT).fill(0);
  }

  function startProgress(kind: "transcribing" | "refining", est: number) {
    phase = kind;
    phaseStart = performance.now();
    phaseEst = Math.max(0.5, est);
    progress = 0;
    if (progressTimer) clearInterval(progressTimer);
    progressTimer = setInterval(() => {
      const elapsed = (performance.now() - phaseStart) / 1000;
      const linear = elapsed / phaseEst;
      // Asymptote at 95% so the bar never claims completion before the
      // server actually responds. Past the estimate it slows toward 99%.
      const eased =
        linear < 1 ? linear * 0.9 : 0.9 + (1 - 1 / (1 + (linear - 1) * 2)) * 0.09;
      progress = Math.min(0.99, eased);
    }, 50);
  }

  function stopProgress() {
    phase = "idle";
    progress = 0;
    if (progressTimer) {
      clearInterval(progressTimer);
      progressTimer = null;
    }
  }

  function expandStripWithTimer() {
    stripExpanded = true;
    if (collapseTimer) clearTimeout(collapseTimer);
    collapseTimer = setTimeout(() => {
      stripExpanded = false;
      collapseTimer = null;
      // Strip sits ABOVE the pill (outside the always-interactive bottom
      // hot-zone), so we keep the overlay expanded while the strip is
      // visible — even when collapsed to an icon. Only context_cleared
      // / context_consumed fully release expanded.
    }, STRIP_COLLAPSE_DELAY_MS);
  }

  function clearCollapseTimer() {
    if (collapseTimer) {
      clearTimeout(collapseTimer);
      collapseTimer = null;
    }
  }

  async function clearContextClicked() {
    clearCollapseTimer();
    try {
      await api.clearContext();
    } catch (e) {
      console.warn("[overlay] clearContext failed", e);
    }
  }

  let hideTimeout: ReturnType<typeof setTimeout> | null = null;
  let unlisten: (() => void) | null = null;

  function show(s: string, autohideMs: number | null = null) {
    console.log("[overlay] show", s);
    status = s;
    visible = true;
    if (hideTimeout) {
      clearTimeout(hideTimeout);
      hideTimeout = null;
    }
    if (autohideMs !== null) {
      hideTimeout = setTimeout(() => {
        status = "Ready";
      }, autohideMs);
    }
  }

  let unlistenPreset: (() => void) | null = null;
  let unlistenPresetsChanged: (() => void) | null = null;
  let unlistenSelection: (() => void) | null = null;
  onMount(async () => {
    console.log("[overlay] mount, registering pipeline listener");
    await loadPresets();
    unlistenPreset = await listen<string>("active_preset_changed", (e) => {
      activeId = e.payload;
    });
    unlistenPresetsChanged = await listen("presets_changed", () => {
      loadPresets();
    });
    unlistenSelection = await listen<number>("selection_state", (e) => {
      const n = e.payload;
      // Only cancel idle-minimize on a real selection (n > 0). The poll
      // thread emits an initial n=0 right after startup, and unconditionally
      // cancelling here killed the very first idle timer before it could
      // fire — meaning the pill never minimized until after the first
      // recording toggled the effect's inputs.
      if (n > 0) cancelMinimize();
      selectionChars = n;
      if (!recording) {
        if (n > 0) {
          show(`📝 Selected (${n})`);
        } else if (status.startsWith("📝") || status === "Ready") {
          show("Ready");
        }
      }
    });

    // Bootstrap if a capture happened before the overlay mounted.
    try {
      const p = await api.getContextPreview();
      if (p) {
        contextPreview = p;
        expandStripWithTimer();
        api.setOverlayExpanded(true).catch(() => {});
      }
    } catch (e) {
      console.warn("[overlay] getContextPreview failed", e);
    }

    unlistenContextCaptured = await listen<ContextPreview | null>(
      "context_captured",
      (ev) => {
        cancelMinimize();
        console.log("[overlay] context_captured", ev.payload);
        if (!ev.payload) return;
        contextPreview = ev.payload;
        expandStripWithTimer();
        api.setOverlayExpanded(true).catch(() => {});
      },
    );

    unlistenContextCleared = await listen("context_cleared", () => {
      contextPreview = null;
      clearCollapseTimer();
      if (!menuOpen) api.setOverlayExpanded(false).catch(() => {});
    });

    unlistenUpdate = await listen<UpdateInfo>("update_available", (e) => {
      offerUpdate(e.payload);
    });
    // The startup check may have finished before this listener existed.
    try {
      const pending = await api.updatePending();
      if (pending) offerUpdate(pending);
    } catch (err) {
      console.warn("[overlay] updatePending failed", err);
    }

    unlistenTts = await listen<TtsState>("tts_state", (e) => {
      ttsState = e.payload;
      if (e.payload.kind === "error") {
        show(`⚠ TTS: ${e.payload.message}`, 3000);
      }
    });
    // Bootstrap: in case the overlay mounted while a playback was in flight.
    try {
      const s = await api.ttsStateGet();
      ttsState = s;
    } catch (err) {
      console.warn("[overlay] ttsStateGet failed", err);
    }

    unlisten = await listen<Ev>("pipeline", (e) => {
      console.log("[overlay] pipeline event", e.payload);
      const p = e.payload;
      cancelMinimize();
      switch (p.kind) {
        case "selection_detected":
          selectionChars = p.chars;
          show(`📝 Selected (${p.chars})`);
          break;
        case "recording":
          if (!recording) {
            show(selectionChars > 0
              ? `Recording (sel: ${selectionChars})…`
              : "Recording…");
            recording = true;
            rescueEntryId = null;
            if (!updating) updateHint = false;
            previewText = "";
            resetHistory();
          }
          level = p.level;
          pushLevel(p.level);
          break;
        case "preview":
          // Each event carries the full current tail, so dropping one that
          // arrives outside a recording (late delta after release) is safe.
          if (recording) previewText = p.text;
          break;
        case "transcribing":
          recording = false;
          previewText = "";
          resetHistory();
          startProgress("transcribing", p.estimated_secs);
          show("Transcribing…");
          break;
        case "refining":
          previewText = "";
          startProgress("refining", p.estimated_secs);
          show("Refining…");
          break;
        case "done":
          recording = false;
          previewText = "";
          selectionChars = 0;
          resetHistory();
          stopProgress();
          show("Done", 600);
          break;
        case "cancelled":
          recording = false;
          previewText = "";
          selectionChars = 0;
          resetHistory();
          stopProgress();
          show("Cancelled", 1200);
          break;
        case "focus_changed":
          recording = false;
          previewText = "";
          selectionChars = 0;
          resetHistory();
          stopProgress();
          rescueEntryId = p.entry_id;
          show("⚠ Window changed, not pasted");
          break;
        case "context_consumed":
          contextPreview = null;
          clearCollapseTimer();
          if (!menuOpen) api.setOverlayExpanded(false).catch(() => {});
          break;
        case "error":
          recording = false;
          previewText = "";
          selectionChars = 0;
          resetHistory();
          stopProgress();
          show(`⚠ ${p.message}`, 3000);
          break;
      }
    });
    console.log("[overlay] listener ready");
  });

  onDestroy(() => {
    if (unlisten) unlisten();
    if (unlistenPreset) unlistenPreset();
    if (unlistenPresetsChanged) unlistenPresetsChanged();
    if (unlistenSelection) unlistenSelection();
    if (unlistenContextCaptured) unlistenContextCaptured();
    if (unlistenContextCleared) unlistenContextCleared();
    if (unlistenTts) unlistenTts();
    if (unlistenUpdate) unlistenUpdate();
    clearCollapseTimer();
    clearIdleTimer();
    if (resizeObserver) resizeObserver.disconnect();
    if (progressTimer) clearInterval(progressTimer);
  });

  function reportWidth(w: number) {
    const target = Math.ceil(w + PILL_PADDING * 2);
    if (Math.abs(target - lastReportedWidth) < 2) return;
    lastReportedWidth = target;
    api.setOverlayWidth(target).catch((e) => {
      console.warn("[overlay] setOverlayWidth failed", e);
    });
  }

  // Track widest of pill + (optional) open dropdown menu so the host window
  // grows to fit either. ResizeObserver fires after layout, so the value
  // reflects actual rendered width including dynamic content.
  $effect(() => {
    if (!pillEl) return;
    if (resizeObserver) resizeObserver.disconnect();
    resizeObserver = new ResizeObserver(() => {
      const pillW = pillEl?.offsetWidth ?? 0;
      const menuW = menuEl?.offsetWidth ?? 0;
      const stripW = stripEl?.offsetWidth ?? 0;
      // The pill is narrow while recording (compact form), so the preview
      // bubble has its own width and the window has to make room for it.
      const previewW = previewEl?.offsetWidth ?? 0;
      reportWidth(Math.max(pillW, menuW, stripW, previewW));
    });
    resizeObserver.observe(pillEl);
    if (menuEl) resizeObserver.observe(menuEl);
    if (stripEl) resizeObserver.observe(stripEl);
    if (previewEl) resizeObserver.observe(previewEl);
  });

  $effect(() => {
    const handler = (ev: MouseEvent) => {
      if (!(ev.target as HTMLElement).closest(".preset-wrap")) {
        menuOpen = false;
        api.setOverlayExpanded(false).catch(() => {});
      }
    };
    if (menuOpen) {
      window.addEventListener("click", handler);
      return () => window.removeEventListener("click", handler);
    }
  });

  // Central idle-minimize controller. Re-runs whenever any input to the
  // "is the pill idle?" decision changes — single source of truth instead
  // of timer plumbing scattered across event handlers.
  $effect(() => {
    const timeout = settingsRef?.idle_minimize_timeout_ms ?? 0;
    if (timeout <= 0) {
      cancelMinimize();
      return;
    }
    const idle =
      status === "Ready" &&
      phase === "idle" &&
      !menuOpen &&
      !recording &&
      !updateHint &&
      !rescueEntryId &&
      !pillHovered;
    clearIdleTimer();
    if (idle) {
      idleTimer = setTimeout(() => {
        minimized = true;
        idleTimer = null;
      }, timeout);
    }
  });

  async function ttsClicked(e: MouseEvent) {
    e.stopPropagation();
    try {
      await api.ttsPlayOrToggle();
    } catch (err) {
      console.warn("[overlay] ttsPlayOrToggle failed", err);
    }
  }

  const ttsIcon = $derived(
    ttsState.kind === "playing" ? "⏸"
      : ttsState.kind === "paused" ? "▶"
      : ttsState.kind === "synthing" ? "⏳"
      : "🔊"
  );

  const ttsTitle = $derived(
    ttsState.kind === "playing" ? "Pausieren"
      : ttsState.kind === "paused" ? "Weiter"
      : ttsState.kind === "synthing" ? "Lade…"
      : "Vorlesen"
  );

  const activeName = $derived(
    presets.find((p) => p.id === activeId)?.name ?? "—"
  );

  // Single source of truth for the pill's visual phase, fed to data-phase for
  // CSS to colour the dot, ring shadow, and progress bar accent.
  const dataPhase = $derived(
    recording
      ? "recording"
      : phase === "transcribing"
        ? "transcribing"
        : phase === "refining"
          ? "refining"
          : status === "Done"
            ? "done"
            : "idle"
  );

  // `overlay_enabled` used to be written to config and read by nobody, so the
  // toggle did nothing. Default to on if settings haven't loaded yet.
  const pillEnabled = $derived(settingsRef?.overlay_enabled !== false);

  /** A dictation is actually in flight (recording, transcribing or refining). */
  const busy = $derived(recording || phase !== "idle");

  /** With the pill switched off, only the bare level meter ever appears. */
  const chromeless = $derived(!pillEnabled && !rescueEntryId);

  /** Nothing at all to draw: pill off and nothing happening. */
  const showPill = $derived(pillEnabled || busy || rescueEntryId !== null);

  /**
   * Narrow form — status text, mode chip, preset picker and divider drop out,
   * leaving the dot and the level meter. Hovering restores the full pill, but
   * only when the pill is switched on; with it off, hovering shouldn't
   * resurrect the chrome the user just turned off.
   */
  const compact = $derived(chromeless || (recording && !pillHovered));

  // Keep the cursor-passthrough thread in step: while nothing is drawn, the
  // window must not claim an interactive region at the bottom of the screen.
  $effect(() => {
    api.setOverlayInteractive(showPill && !chromeless).catch(() => {});
  });
</script>

{#if visible && showPill}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="pill"
    class:recording
    class:minimized
    class:compact
    class:chromeless
    data-phase={dataPhase}
    bind:this={pillEl}
    onmouseenter={() => { pillHovered = true; cancelMinimize(); }}
    onmouseleave={() => { pillHovered = false; }}
  >
    <div class="dot-wrap">
      <div class="dot"></div>
      {#if recording}
        <div class="dot-ring"></div>
      {/if}
    </div>
    <div class="content">
      <span class="status">{status}</span>
      {#if recording}
        <div class="wave">
          {#each history as h, i (i)}
            <div class="bar" style="height: {Math.max(10, h * 100)}%"></div>
          {/each}
        </div>
      {:else if phase !== "idle"}
        <div class="progress" class:refine={phase === "refining"}>
          <div class="progress-fill" style="width: {progress * 100}%"></div>
        </div>
      {/if}
      {#if rescueEntryId && !recording}
        <button
          class="chip rescue-btn"
          title="Text in die Zwischenablage kopieren, dann im richtigen Fenster mit Strg+V einfügen"
          onclick={copyRescued}
        >
          📋 Copy
        </button>
        <button
          class="chip rescue-close"
          title="Verwerfen (der Text bleibt in der History)"
          aria-label="Verwerfen"
          onclick={dismissRescue}
        >
          ✕
        </button>
      {/if}
      {#if updateHint && updateInfo && !recording}
        <button
          class="chip update-btn"
          title={updating
            ? "Update wird installiert"
            : `Murmel ${updateInfo.version} ist verfügbar. Klick zum Installieren und Neustarten.`}
          disabled={updating}
          onclick={installUpdate}
        >
          <span class="update-dot"></span>
          <span>{updating ? "Updating…" : `Update ${updateInfo.version}`}</span>
        </button>
      {/if}
      {#if selectionChars > 0 && !recording}
        <span class="hint">Press shortcut to refactor</span>
      {:else if settingsRef}
        <button
          class="chip mode-btn"
          title="Paste mode (click to cycle)"
          onclick={togglePasteMode}
        >
          {modeLabel(settingsRef.paste_mode)}
        </button>
      {/if}
      <div class="divider"></div>
      <div class="preset-wrap">
        <button
          class="chip preset-btn"
          title="Active preset"
          onclick={toggleMenu}
        >
          <span class="preset-dot"></span>
          <span>{activeName}</span>
          <svg class="caret" width="8" height="8" viewBox="0 0 8 8" aria-hidden="true">
            <path d="M 1 3 L 4 6 L 7 3" stroke="currentColor" stroke-width="1.2" fill="none" stroke-linecap="round" />
          </svg>
        </button>
        {#if menuOpen}
          <div class="menu" bind:this={menuEl}>
            {#each presets as p (p.id)}
              <button
                class="menu-item"
                class:active={p.id === activeId}
                onclick={() => pickPreset(p.id)}
              >
                {p.name}
              </button>
            {/each}
          </div>
        {/if}
      </div>
    </div>
  </div>
  {#if contextPreview && !minimized && !chromeless}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div
      class="context-strip"
      class:expanded={stripExpanded}
      bind:this={stripEl}
      onmouseenter={() => { stripExpanded = true; clearCollapseTimer(); }}
      onmouseleave={() => expandStripWithTimer()}
    >
      <button
        type="button"
        class="strip-tts"
        title={ttsTitle}
        aria-label={ttsTitle}
        onclick={ttsClicked}
      >
        <span class="strip-icon-tts">{ttsIcon}</span>
      </button>
      <button
        type="button"
        class="strip-clear"
        aria-label="Klick zum Verwerfen"
        title="Klick zum Verwerfen"
        onclick={clearContextClicked}
      >
        <span class="strip-icon">📎</span>
        {#if stripExpanded}
          <span class="strip-text">{contextPreview.preview_60}</span>
        {/if}
      </button>
    </div>
  {/if}
  {#if recording && previewText && !minimized && !menuOpen && !chromeless}
    <div class="preview-wrap" class:above-strip={contextPreview !== null} aria-hidden="true">
      <div class="preview-bubble" bind:this={previewEl}>
        <div class="preview-clip">
          <span class="preview-text">{previewText}</span>
        </div>
      </div>
    </div>
  {/if}
{/if}

<style>
  :global(html), :global(body) {
    margin: 0;
    padding: 0;
    background: transparent;
    overflow: hidden;
  }

  /* ============================================================
     Pill — PillClassic from Murmur design handoff.
     Layered gradient surface, soft drop shadow, accent-tinted ring
     while recording, gradient progress bar.
     ============================================================ */
  .pill {
    position: fixed;
    /* Sits 40 px above the window's bottom edge so the drop-shadow + accent
       glow have room before the (invisible) window border clips them. The
       Rust side moves the host window 26 px lower on screen to compensate
       so the pill's on-screen position is unchanged. */
    bottom: 40px;
    left: 50%;
    transform: translateX(-50%);
    height: 40px;
    display: inline-flex;
    align-items: center;
    gap: 10px;
    padding: 8px 8px 8px 14px;
    border-radius: var(--r-pill);
    font-family: var(--font-sans);
    font-size: 13px;
    color: var(--fg-0);
    background: oklch(0.20 0 0 / 0.93);
    backdrop-filter: blur(20px) saturate(140%);
    -webkit-backdrop-filter: blur(20px) saturate(140%);
    border: 1px solid oklch(1 0 0 / 0.08);
    box-shadow:
      0 10px 30px oklch(0 0 0 / 0.45),
      inset 0 1px 0 oklch(1 0 0 / 0.05);
    transition:
      height 240ms var(--ease-out),
      padding 240ms var(--ease-out),
      gap 240ms var(--ease-out),
      background 240ms var(--ease-out),
      box-shadow 200ms linear;
  }

  /* Phase-tinted accent ring shadows */
  .pill[data-phase="recording"] {
    box-shadow:
      0 10px 30px oklch(0 0 0 / 0.45),
      0 0 0 1px oklch(0.70 0.22 25 / 0.4),
      0 0 28px oklch(0.70 0.22 25 / 0.35),
      inset 0 1px 0 oklch(1 0 0 / 0.05);
  }
  .pill[data-phase="transcribing"] {
    box-shadow:
      0 10px 30px oklch(0 0 0 / 0.45),
      0 0 0 1px oklch(0.78 0.14 210 / 0.35),
      0 0 24px oklch(0.78 0.14 210 / 0.25),
      inset 0 1px 0 oklch(1 0 0 / 0.05);
  }
  .pill[data-phase="refining"] {
    box-shadow:
      0 10px 30px oklch(0 0 0 / 0.45),
      0 0 0 1px oklch(0.68 0.20 295 / 0.4),
      0 0 24px oklch(0.68 0.20 295 / 0.3),
      inset 0 1px 0 oklch(1 0 0 / 0.05);
  }
  .pill[data-phase="done"] {
    box-shadow:
      0 10px 30px oklch(0 0 0 / 0.45),
      0 0 0 1px oklch(0.78 0.16 155 / 0.4),
      0 0 24px oklch(0.78 0.16 155 / 0.3),
      inset 0 1px 0 oklch(1 0 0 / 0.05);
  }

  .content {
    display: flex;
    align-items: center;
    gap: 10px;
    /* Clip horizontally for the width animation; keep vertical visible so the
       absolutely-positioned preset-menu (opens upward) is not clipped. */
    overflow: clip visible;
    max-width: 1200px;
    opacity: 1;
    transition:
      max-width 240ms var(--ease-out),
      opacity 140ms var(--ease-out) 100ms;
  }

  .pill.minimized {
    height: 24px;
    padding: 6px;
    gap: 0;
    background: oklch(0.20 0 0 / 0.32);
  }
  .pill.minimized .content {
    max-width: 0;
    opacity: 0;
    transition:
      max-width 240ms var(--ease-out) 80ms,
      opacity 140ms var(--ease-out);
  }
  .pill.minimized .content > * {
    pointer-events: none;
  }
  /* ------------------------------------------------------------
     Compact — recording, cursor elsewhere. Everything that makes
     the pill wide drops out; the level meter stays.
     ------------------------------------------------------------ */
  .pill.compact {
    padding: 8px 12px;
    gap: 8px;
  }
  .pill.compact .status,
  .pill.compact .hint,
  .pill.compact .chip,
  .pill.compact .divider,
  .pill.compact .preset-wrap {
    display: none;
  }
  .pill.compact .wave {
    width: 54px;
  }
  .pill.compact .progress {
    width: 54px;
  }

  /* Pill switched off in settings: no surface at all, just the meter
     floating over whatever is underneath. */
  .pill.chromeless {
    background: none;
    backdrop-filter: none;
    -webkit-backdrop-filter: none;
    /* Also clears the phase-tinted accent rings above — those are equal
       specificity, so this rule has to stay below them in the file. */
    box-shadow: none;
    border: 0;
    padding: 4px;
  }

  @keyframes dot-tuck {
    0% { transform: scale(1); }
    50% { transform: scale(1.12); }
    100% { transform: scale(1); }
  }
  .pill.minimized .dot {
    animation: dot-tuck 320ms var(--ease-spring);
  }

  /* Status dot + ring pulse */
  .dot-wrap {
    position: relative;
    width: 10px;
    height: 10px;
    flex-shrink: 0;
  }
  .dot {
    width: 10px;
    height: 10px;
    border-radius: 50%;
    background: var(--fg-3);
    transition: background 200ms, box-shadow 200ms;
  }
  .pill[data-phase="recording"] .dot {
    background: var(--accent-red);
    box-shadow: 0 0 8px var(--accent-red);
  }
  .pill[data-phase="transcribing"] .dot {
    background: var(--accent-cyan);
    box-shadow: 0 0 8px oklch(0.78 0.14 210 / 0.7);
  }
  .pill[data-phase="refining"] .dot {
    background: var(--accent-violet);
    box-shadow: 0 0 8px oklch(0.68 0.20 295 / 0.7);
  }
  .pill[data-phase="done"] .dot {
    background: var(--success);
    box-shadow: 0 0 8px oklch(0.78 0.16 155 / 0.7);
  }
  .dot-ring {
    position: absolute;
    inset: -4px;
    border-radius: 50%;
    border: 1px solid var(--accent-red);
    opacity: 0.5;
    animation: ring-pulse 1.4s var(--ease-out) infinite;
    pointer-events: none;
  }
  @keyframes ring-pulse {
    0%   { transform: scale(0.7); opacity: 0.7; }
    100% { transform: scale(2.2); opacity: 0; }
  }

  .status {
    white-space: nowrap;
    color: var(--fg-0);
    font-weight: 500;
    letter-spacing: -0.01em;
  }

  /* Waveform */
  .wave {
    display: flex;
    align-items: center;
    gap: 2px;
    width: 88px;
    height: 22px;
  }
  .bar {
    flex: 1;
    background: linear-gradient(180deg,
      oklch(0.82 0.18 25),
      oklch(0.65 0.22 25));
    border-radius: 2px;
    min-height: 10%;
    transition: height 60ms var(--ease-out);
  }

  /* Progress bar */
  .progress {
    width: 96px;
    height: 4px;
    background: oklch(1 0 0 / 0.08);
    border-radius: var(--r-pill);
    overflow: hidden;
  }
  .progress-fill {
    height: 100%;
    background: var(--grad-primary);
    border-radius: var(--r-pill);
    transition: width 120ms linear;
  }
  .progress.refine .progress-fill {
    background: linear-gradient(90deg, var(--accent-pink), var(--accent-violet));
  }

  /* Chips (mode + preset) */
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 24px;
    padding: 4px 10px;
    background: oklch(1 0 0 / 0.06);
    border: 1px solid oklch(1 0 0 / 0.06);
    color: var(--fg-1);
    border-radius: var(--r-pill);
    font-size: 12px;
    font-family: inherit;
    cursor: pointer;
    white-space: nowrap;
    transition: background 160ms var(--ease-out), color 160ms var(--ease-out);
  }
  .chip:hover {
    background: oklch(1 0 0 / 0.12);
    color: var(--fg-0);
  }
  .chip svg { opacity: 0.6; }

  .update-btn {
    background: oklch(0.78 0.16 155 / 0.14);
    border-color: oklch(0.78 0.16 155 / 0.35);
    color: oklch(0.90 0.10 155);
  }
  .update-btn:hover {
    background: oklch(0.78 0.16 155 / 0.24);
  }
  .update-btn:disabled {
    cursor: default;
    opacity: 0.8;
  }
  .rescue-btn {
    background: oklch(0.80 0.15 75 / 0.16);
    border-color: oklch(0.80 0.15 75 / 0.40);
    color: oklch(0.92 0.09 75);
  }
  .rescue-btn:hover {
    background: oklch(0.80 0.15 75 / 0.28);
  }
  .rescue-close {
    padding: 4px 8px;
  }
  .update-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: oklch(0.78 0.16 155);
    flex-shrink: 0;
  }

  .preset-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--grad-primary);
    flex-shrink: 0;
  }

  .divider {
    width: 1px;
    height: 16px;
    background: oklch(1 0 0 / 0.08);
    flex-shrink: 0;
  }

  .hint {
    font-size: 12px;
    color: var(--fg-2);
    white-space: nowrap;
    font-style: italic;
  }

  /* Preset menu (popover above pill) */
  .preset-wrap {
    position: relative;
  }
  .menu {
    position: absolute;
    bottom: calc(100% + 10px);
    right: 0;
    min-width: 180px;
    padding: 6px;
    background: oklch(0.18 0 0 / 0.96);
    border: 1px solid oklch(1 0 0 / 0.08);
    border-radius: var(--r-md);
    backdrop-filter: blur(20px) saturate(140%);
    -webkit-backdrop-filter: blur(20px) saturate(140%);
    box-shadow: var(--shadow-lg);
    display: flex;
    flex-direction: column;
    /* Cap to the available space above the pill inside the fixed-height
       overlay window so items past the top stay reachable via scroll. */
    max-height: 180px;
    overflow-y: auto;
    scrollbar-width: thin;
    scrollbar-color: oklch(1 0 0 / 0.2) transparent;
  }
  .menu::-webkit-scrollbar { width: 6px; }
  .menu::-webkit-scrollbar-track { background: transparent; }
  .menu::-webkit-scrollbar-thumb {
    background: oklch(1 0 0 / 0.2);
    border-radius: 3px;
  }
  .menu::-webkit-scrollbar-thumb:hover {
    background: oklch(1 0 0 / 0.35);
  }
  .menu-item {
    background: transparent;
    color: var(--fg-1);
    border: none;
    padding: 8px 10px;
    border-radius: var(--r-sm);
    font-family: inherit;
    font-size: 12.5px;
    text-align: left;
    cursor: pointer;
    white-space: nowrap;
    transition: background 120ms var(--ease-out);
  }
  .menu-item:hover {
    background: oklch(0.68 0.20 295 / 0.18);
    color: var(--fg-0);
  }
  .menu-item.active {
    background: oklch(0.68 0.20 295 / 0.22);
    color: var(--fg-0);
  }

  /* Context strip — paperclip pill above the main pill */
  .context-strip {
    position: fixed;
    /* Above the 40 px pill at bottom:40 + 6 gap = 86. */
    bottom: 86px;
    left: 50%;
    transform: translateX(-50%);
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 3px 10px;
    border-radius: var(--r-pill);
    background: oklch(0.18 0 0 / 0.85);
    color: var(--fg-1);
    border: 1px solid oklch(1 0 0 / 0.06);
    font-family: var(--font-sans);
    font-size: 11px;
    line-height: 1;
    white-space: nowrap;
    overflow: hidden;
    backdrop-filter: blur(20px) saturate(140%);
    -webkit-backdrop-filter: blur(20px) saturate(140%);
    box-shadow: var(--shadow-md);
    transition: max-width 200ms var(--ease-out), padding 200ms var(--ease-out), background 160ms var(--ease-out);
    max-width: 30px;
  }
  .context-strip.expanded {
    max-width: 320px;
    padding: 3px 12px;
  }
  .context-strip:hover {
    background: oklch(0.22 0 0 / 0.92);
    color: var(--fg-0);
  }
  .strip-tts {
    background: transparent;
    border: none;
    padding: 0 6px 0 0;
    margin-right: 6px;
    border-right: 1px solid oklch(1 0 0 / 0.1);
    color: var(--fg-1);
    font-size: 14px;
    line-height: 1;
    cursor: pointer;
    transition: color 120ms var(--ease-out);
  }
  .strip-tts:hover { color: var(--fg-0); }
  .strip-icon-tts { display: inline-block; }
  .strip-clear {
    background: transparent;
    border: none;
    padding: 0;
    color: inherit;
    font: inherit;
    display: flex;
    align-items: center;
    gap: 6px;
    cursor: pointer;
  }
  .strip-icon { font-size: 13px; flex-shrink: 0; }
  .strip-text {
    text-overflow: ellipsis;
    overflow: hidden;
  }

  /* Live preview bubble: tail of the running transcript above the pill.
     It has a fixed width of its own, because the pill is in its narrow
     compact form while recording. The width is reported together with the
     pill's (see the ResizeObserver), so the host window makes room for it. */
  .preview-wrap {
    position: fixed;
    /* Same slot as the context strip: 40 px pill at bottom:40 + 6 gap. */
    bottom: 86px;
    left: 40px;
    right: 40px;
    display: flex;
    justify-content: center;
    pointer-events: none;
  }
  /* A context captured mid-recording keeps its strip; sit above it. */
  .preview-wrap.above-strip {
    bottom: 116px;
  }
  .preview-bubble {
    box-sizing: border-box;
    width: 300px;
    flex-shrink: 0;
    padding: 8px 14px;
    border-radius: var(--r-lg);
    background: oklch(0.20 0 0 / 0.93);
    backdrop-filter: blur(20px) saturate(140%);
    -webkit-backdrop-filter: blur(20px) saturate(140%);
    border: 1px solid oklch(1 0 0 / 0.08);
    box-shadow:
      0 10px 30px oklch(0 0 0 / 0.45),
      inset 0 1px 0 oklch(1 0 0 / 0.05);
    font-family: var(--font-sans);
    font-size: 12px;
    line-height: 18px;
    color: var(--fg-1);
  }
  .preview-clip {
    /* Three lines. Content is bottom-anchored, so overflow is cut at the top
       and new words push older ones up and out. */
    max-height: 54px;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    justify-content: flex-end;
    /* Stops are measured from the bottom: two lines fully visible, the third
       (oldest) fades out. Shorter text sits entirely in the opaque part. */
    -webkit-mask-image: linear-gradient(to top, black 36px, transparent 56px);
    mask-image: linear-gradient(to top, black 36px, transparent 56px);
  }
  .preview-text {
    overflow-wrap: anywhere;
  }
</style>
