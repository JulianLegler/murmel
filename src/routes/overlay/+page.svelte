<script lang="ts">
  import { listen } from "@tauri-apps/api/event";
  import { onMount, onDestroy } from "svelte";
  import { api, type Preset, type Settings, type ContextPreview } from "$lib/api";

  type Ev =
    | { kind: "selection_detected"; chars: number }
    | { kind: "recording"; level: number }
    | { kind: "transcribing"; estimated_secs: number }
    | { kind: "refining"; estimated_secs: number }
    | { kind: "done" }
    | { kind: "cancelled" }
    | { kind: "error"; message: string }
    | { kind: "context_consumed" };

  const BAR_COUNT = 14;
  let status = $state("Ready");
  let level = $state(0);
  let visible = $state(true);
  let recording = $state(false);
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
  // Margin around the pill so the window has a few pixels of slack on each
  // side for the drop shadow / glow.
  const PILL_PADDING = 24;
  let lastReportedWidth = 0;
  let resizeObserver: ResizeObserver | null = null;
  let menuEl = $state<HTMLDivElement | null>(null);
  let stripEl = $state<HTMLButtonElement | null>(null);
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
            resetHistory();
          }
          level = p.level;
          pushLevel(p.level);
          break;
        case "transcribing":
          recording = false;
          resetHistory();
          startProgress("transcribing", p.estimated_secs);
          show("Transcribing…");
          break;
        case "refining":
          startProgress("refining", p.estimated_secs);
          show("Refining…");
          break;
        case "done":
          recording = false;
          selectionChars = 0;
          resetHistory();
          stopProgress();
          show("Done", 600);
          break;
        case "cancelled":
          recording = false;
          selectionChars = 0;
          resetHistory();
          stopProgress();
          show("Cancelled", 1200);
          break;
        case "context_consumed":
          contextPreview = null;
          clearCollapseTimer();
          if (!menuOpen) api.setOverlayExpanded(false).catch(() => {});
          break;
        case "error":
          recording = false;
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
      reportWidth(Math.max(pillW, menuW, stripW));
    });
    resizeObserver.observe(pillEl);
    if (menuEl) resizeObserver.observe(menuEl);
    if (stripEl) resizeObserver.observe(stripEl);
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
      !pillHovered;
    clearIdleTimer();
    if (idle) {
      idleTimer = setTimeout(() => {
        minimized = true;
        idleTimer = null;
      }, timeout);
    }
  });

  const activeName = $derived(
    presets.find((p) => p.id === activeId)?.name ?? "—"
  );

  const activePresetIsLive = $derived(settingsRef?.paste_mode === "live");

</script>

{#if visible}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="pill"
    class:recording
    class:minimized
    bind:this={pillEl}
    onmouseenter={() => { pillHovered = true; cancelMinimize(); }}
    onmouseleave={() => { pillHovered = false; }}
  >
    <div class="dot"></div>
    <div class="content">
      <span class="status">{status}</span>
      {#if recording}
        <div class="wave">
          {#each history as h, i (i)}
            <div class="bar" style="height: {Math.max(8, h * 100)}%"></div>
          {/each}
        </div>
      {:else if phase !== "idle"}
        <div class="progress" class:refine={phase === "refining"}>
          <div class="progress-fill" style="width: {progress * 100}%"></div>
        </div>
      {/if}
      {#if selectionChars > 0 && !recording}
        <span class="hint">Press shortcut to refactor</span>
      {:else if settingsRef}
        <button
          class="mode-btn"
          title="Paste mode (click to cycle)"
          onclick={togglePasteMode}
        >
          {modeLabel(settingsRef.paste_mode)}
        </button>
      {/if}
      <div class="preset-wrap">
        <button
          class="preset-btn"
          title="Active preset"
          onclick={toggleMenu}
        >
          {activeName} <span class="caret">▾</span>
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
  {#if contextPreview}
    <button
      type="button"
      class="context-strip"
      class:expanded={stripExpanded}
      class:warn={activePresetIsLive}
      bind:this={stripEl}
      aria-label={activePresetIsLive
        ? "Wird im Live-Modus nicht genutzt — Klick zum Verwerfen"
        : "Klick zum Verwerfen"}
      title={activePresetIsLive
        ? "Wird im Live-Modus nicht genutzt — Klick zum Verwerfen"
        : "Klick zum Verwerfen"}
      onmouseenter={() => { stripExpanded = true; clearCollapseTimer(); }}
      onmouseleave={() => expandStripWithTimer()}
      onclick={clearContextClicked}
    >
      <span class="strip-icon">📎</span>
      {#if activePresetIsLive}
        <span class="strip-warn">⚠️</span>
      {/if}
      {#if stripExpanded}
        <span class="strip-text">{contextPreview.preview_60}</span>
      {/if}
    </button>
  {/if}
{/if}

<style>
  :global(html), :global(body) {
    margin: 0;
    padding: 0;
    background: transparent;
    overflow: hidden;
  }
  .pill {
    position: fixed;
    bottom: 14px;
    left: 50%;
    transform: translateX(-50%);
    background: rgba(20, 20, 20, 0.9);
    color: #fff;
    padding: 8px 16px;
    border-radius: 999px;
    font-family: -apple-system, system-ui, sans-serif;
    font-size: 13px;
    backdrop-filter: blur(8px);
    display: flex;
    align-items: center;
    gap: 10px;
    box-shadow: 0 2px 12px rgba(0, 0, 0, 0.3);
    transition:
      padding 240ms cubic-bezier(0.4, 0, 0.2, 1),
      gap 240ms cubic-bezier(0.4, 0, 0.2, 1);
  }
  .content {
    display: flex;
    align-items: center;
    gap: 10px;
    /* Clip horizontally for the width animation; keep vertical visible so the
       absolutely-positioned preset-menu (which opens upward) is not clipped. */
    overflow: clip visible;
    max-width: 1200px;
    opacity: 1;
    transition:
      max-width 240ms cubic-bezier(0.4, 0, 0.2, 1),
      opacity 140ms cubic-bezier(0.4, 0, 0.2, 1) 100ms;
  }
  .pill.minimized {
    padding: 6px;
    gap: 0;
  }
  .pill.minimized .content {
    max-width: 0;
    opacity: 0;
    transition:
      max-width 240ms cubic-bezier(0.4, 0, 0.2, 1) 80ms,
      opacity 140ms cubic-bezier(0.4, 0, 0.2, 1);
  }
  .pill.minimized .content > * {
    pointer-events: none;
  }
  @keyframes dot-tuck {
    0% { transform: scale(1); }
    50% { transform: scale(1.12); }
    100% { transform: scale(1); }
  }
  .pill.minimized .dot {
    animation: dot-tuck 320ms cubic-bezier(0.34, 1.56, 0.64, 1);
  }
  .dot {
    width: 10px;
    height: 10px;
    border-radius: 50%;
    background: #888;
    transition: background 200ms;
  }
  .pill.recording .dot {
    background: #f33;
    animation: pulse 1.2s ease-in-out infinite;
  }
  @keyframes pulse {
    0%, 100% { opacity: 1; }
    50% { opacity: 0.5; }
  }
  .status {
    white-space: nowrap;
  }
  .wave {
    display: flex;
    align-items: center;
    gap: 2px;
    width: 80px;
    height: 22px;
  }
  .bar {
    flex: 1;
    background: linear-gradient(180deg, #ff7b6b, #f33);
    border-radius: 2px;
    transition: height 80ms ease-out;
    min-height: 8%;
  }
  .progress {
    width: 100px;
    height: 6px;
    background: rgba(255, 255, 255, 0.12);
    border-radius: 999px;
    overflow: hidden;
  }
  .progress-fill {
    height: 100%;
    background: linear-gradient(90deg, #4aa8ff, #6bd0ff);
    border-radius: 999px;
    transition: width 120ms linear;
  }
  .progress.refine .progress-fill {
    background: linear-gradient(90deg, #b070ff, #e07bff);
  }
  .preset-wrap {
    position: relative;
  }
  .preset-btn,
  .mode-btn {
    background: rgba(255, 255, 255, 0.08);
    color: #ddd;
    border: none;
    padding: 4px 10px;
    border-radius: 999px;
    font-size: 12px;
    font-family: inherit;
    cursor: pointer;
    display: flex;
    align-items: center;
    gap: 4px;
    white-space: nowrap;
  }
  .preset-btn:hover,
  .mode-btn:hover {
    background: rgba(255, 255, 255, 0.16);
    color: #fff;
  }
  .hint {
    font-size: 12px;
    color: #bbb;
    white-space: nowrap;
    font-style: italic;
  }
  .caret {
    font-size: 10px;
    opacity: 0.7;
  }
  .menu {
    position: absolute;
    bottom: calc(100% + 8px);
    right: 0;
    background: rgba(28, 28, 28, 0.97);
    border-radius: 10px;
    padding: 4px;
    min-width: 140px;
    box-shadow: 0 6px 20px rgba(0, 0, 0, 0.5);
    backdrop-filter: blur(8px);
    display: flex;
    flex-direction: column;
    /* Cap to the available space above the pill inside the fixed-height
       (240px) overlay window so items past the top stay reachable via
       scroll instead of being clipped by the window edge. */
    max-height: 180px;
    overflow-y: auto;
    scrollbar-width: thin;
    scrollbar-color: rgba(255, 255, 255, 0.2) transparent;
  }
  .menu::-webkit-scrollbar {
    width: 6px;
  }
  .menu::-webkit-scrollbar-track {
    background: transparent;
  }
  .menu::-webkit-scrollbar-thumb {
    background: rgba(255, 255, 255, 0.2);
    border-radius: 3px;
  }
  .menu::-webkit-scrollbar-thumb:hover {
    background: rgba(255, 255, 255, 0.35);
  }
  .menu-item {
    background: transparent;
    color: #ddd;
    border: none;
    padding: 6px 10px;
    border-radius: 6px;
    font-family: inherit;
    font-size: 12px;
    text-align: left;
    cursor: pointer;
    white-space: nowrap;
  }
  .menu-item:hover {
    background: rgba(255, 255, 255, 0.1);
    color: #fff;
  }
  .menu-item.active {
    background: rgba(255, 51, 51, 0.25);
    color: #fff;
  }
  .context-strip {
    position: fixed;
    /* Sits above the pill: pill bottom=14px + ~36px height + 6px gap = 56px. */
    bottom: 56px;
    left: 50%;
    transform: translateX(-50%);
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 3px 10px;
    border-radius: 999px;
    background: rgba(20, 20, 20, 0.85);
    color: #ddd;
    border: none;
    font-family: -apple-system, system-ui, sans-serif;
    font-size: 11px;
    line-height: 1;
    cursor: pointer;
    white-space: nowrap;
    overflow: hidden;
    backdrop-filter: blur(8px);
    box-shadow: 0 2px 8px rgba(0, 0, 0, 0.25);
    transition: max-width 200ms ease, padding 200ms ease;
    max-width: 28px;
  }
  .context-strip.expanded {
    max-width: 320px;
    padding: 3px 12px;
  }
  .context-strip.warn {
    border: 1px solid rgba(255, 200, 0, 0.45);
  }
  .context-strip:hover {
    background: rgba(40, 40, 40, 0.92);
    color: #fff;
  }
  .strip-icon {
    font-size: 13px;
    flex-shrink: 0;
  }
  .strip-warn {
    font-size: 12px;
    flex-shrink: 0;
  }
  .strip-text {
    text-overflow: ellipsis;
    overflow: hidden;
  }
</style>
