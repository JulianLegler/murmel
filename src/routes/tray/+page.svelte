<script lang="ts">
  import { listen } from "@tauri-apps/api/event";
  import { onMount, onDestroy } from "svelte";
  import {
    api,
    type HistoryEntry,
    type Preset,
    type Settings,
    type PasteMode,
  } from "$lib/api";

  let settings = $state<Settings | null>(null);
  let history = $state<HistoryEntry[]>([]);
  let presets = $state<Preset[]>([]);
  let activeId = $state<string | null>(null);
  let pasteMode = $state<PasteMode>("clipboard");
  let unlistenPreset: (() => void) | null = null;
  let unlistenChanged: (() => void) | null = null;

  async function load() {
    settings = await api.getSettings();
    presets = settings.presets.presets;
    activeId = settings.presets.active_id;
    pasteMode = settings.paste_mode;
    history = await api.getHistory();
  }

  onMount(async () => {
    await load();
    unlistenPreset = await listen<string>("active_preset_changed", (e) => {
      activeId = e.payload;
    });
    unlistenChanged = await listen("presets_changed", () => {
      load();
    });
  });

  onDestroy(() => {
    if (unlistenPreset) unlistenPreset();
    if (unlistenChanged) unlistenChanged();
  });

  async function pickPreset(id: string) {
    activeId = id;
    try {
      await api.setActivePreset(id);
    } finally {
      await api.hideTrayPopover();
    }
  }

  async function pickMode(m: PasteMode) {
    if (!settings) return;
    pasteMode = m;
    settings.paste_mode = m;
    try {
      await api.saveSettings(settings);
    } finally {
      await api.hideTrayPopover();
    }
  }

  async function openSettings(tab: "general" | "history" = "general") {
    // The settings page listens for this event and switches tabs accordingly.
    const { emit } = await import("@tauri-apps/api/event");
    await emit("tray_open_settings", tab);
    await api.showSettingsWindow();
    await api.hideTrayPopover();
  }

  async function quit() {
    await api.hideTrayPopover();
    await api.quitApp();
  }

  function todayBounds(): { from: number; to: number } {
    const now = new Date();
    const start = new Date(now.getFullYear(), now.getMonth(), now.getDate());
    return { from: start.getTime() / 1000, to: now.getTime() / 1000 };
  }

  function entryTotal(e: HistoryEntry): number {
    return e.stt_cost_usd + (e.refine_cost_usd ?? 0) + (e.tts_cost_usd ?? 0);
  }

  const todayEntries = $derived.by(() => {
    const { from } = todayBounds();
    return history.filter((e) => e.timestamp >= from);
  });
  const todayCost = $derived(
    todayEntries.reduce((acc, e) => acc + entryTotal(e), 0)
  );

  function formatCost(usd: number): string {
    if (usd === 0) return "$0";
    if (usd < 0.001) return "<$0.001";
    if (usd < 1) return `$${usd.toFixed(3)}`;
    return `$${usd.toFixed(2)}`;
  }

  function hotkeyLabel(s: Settings): string {
    const mods = s.hotkey.modifiers.length ? s.hotkey.modifiers.join("+") : "Ctrl";
    return `${mods}+${s.hotkey.key}`;
  }
</script>

<div class="popover">
  <header class="head">
    <div class="logo" aria-hidden="true">
      <span></span><span></span><span></span>
    </div>
    <div class="head-meta">
      <div class="title">Murmel</div>
      <div class="status">
        <span class="status-dot" aria-hidden="true"></span>
        <span class="status-text">
          Listening · <span class="kbd">{settings ? hotkeyLabel(settings) : "Ctrl+Space"}</span>
        </span>
      </div>
    </div>
  </header>

  <div class="divider"></div>

  <section class="block">
    <div class="block-label">Active preset</div>
    {#each presets as p (p.id)}
      <button
        class="preset"
        class:active={p.id === activeId}
        onclick={() => pickPreset(p.id)}
      >
        <span class="preset-dot"></span>
        <span class="preset-name">{p.name}</span>
        {#if p.id === activeId}
          <svg class="check" width="12" height="12" viewBox="0 0 16 16" fill="none" aria-hidden="true">
            <path d="M3 8L7 12L13 4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" />
          </svg>
        {/if}
      </button>
    {:else}
      <div class="preset-empty">No presets configured.</div>
    {/each}
  </section>

  <div class="divider"></div>

  <section class="block">
    <div class="block-label">Paste mode</div>
    <div class="seg">
      <button class:on={pasteMode === "clipboard"} onclick={() => pickMode("clipboard")}>Paste</button>
      <button class:on={pasteMode === "streaming"} onclick={() => pickMode("streaming")}>Type</button>
      <button class:on={pasteMode === "live"} onclick={() => pickMode("live")}>Live</button>
    </div>
  </section>

  <div class="divider"></div>

  <section class="usage">
    <span class="usage-label">Today</span>
    <span class="usage-value">
      {formatCost(todayCost)} · {todayEntries.length} session{todayEntries.length === 1 ? "" : "s"}
    </span>
  </section>

  <div class="divider"></div>

  <nav class="actions">
    <button class="action" onclick={() => openSettings("general")}>
      <span>Open settings</span>
    </button>
    <button class="action" onclick={() => openSettings("history")}>
      <span>View history</span>
    </button>
    <button class="action danger" onclick={quit}>
      <span>Quit Murmel</span>
    </button>
  </nav>
</div>

<style>
  :global(html), :global(body) {
    margin: 0;
    padding: 0;
    background: transparent;
    overflow: hidden;
  }

  .popover {
    width: 100%;
    background: oklch(0.18 0.02 270 / 0.94);
    backdrop-filter: blur(24px) saturate(140%);
    -webkit-backdrop-filter: blur(24px) saturate(140%);
    border: 1px solid oklch(1 0 0 / 0.08);
    border-radius: 12px;
    padding: 6px;
    box-shadow: 0 20px 60px oklch(0 0 0 / 0.5);
    color: var(--fg-0);
    font-family: var(--font-sans);
    font-size: 13px;
  }

  /* Header */
  .head {
    padding: 10px 12px;
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .logo {
    position: relative;
    width: 22px;
    height: 22px;
    flex-shrink: 0;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .logo span {
    position: absolute;
    border-radius: 50%;
  }
  .logo span:nth-child(1) {
    width: 7px; height: 7px;
    background: var(--grad-primary);
  }
  .logo span:nth-child(2) {
    width: 14px; height: 14px;
    border: 1px solid var(--accent-violet);
    opacity: 0.55;
  }
  .logo span:nth-child(3) {
    width: 22px; height: 22px;
    border: 1px solid var(--accent-cyan);
    opacity: 0.35;
  }
  .head-meta { flex: 1; min-width: 0; }
  .title {
    font-size: 13px;
    font-weight: 600;
    color: var(--fg-0);
    letter-spacing: -0.01em;
  }
  .status {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-top: 1px;
    font-size: 11px;
    color: var(--fg-2);
  }
  .status-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--success);
    box-shadow: 0 0 6px var(--success);
  }
  .status-text { display: inline-flex; align-items: center; gap: 4px; }
  .kbd {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    height: 18px;
    padding: 0 5px;
    font-family: var(--font-mono);
    font-size: 10px;
    color: var(--fg-1);
    background: var(--bg-3);
    border: 1px solid var(--line-2);
    border-radius: 4px;
  }

  .divider {
    height: 1px;
    background: oklch(1 0 0 / 0.06);
    margin: 4px 0;
  }

  /* Block heading */
  .block { padding: 6px 8px; }
  .block-label {
    font-size: 10px;
    color: var(--fg-3);
    text-transform: uppercase;
    letter-spacing: 0.08em;
    font-weight: 600;
    padding: 4px 4px 6px;
  }

  /* Preset list */
  .preset {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    padding: 7px 10px;
    background: transparent;
    border: none;
    border-radius: var(--r-sm);
    color: var(--fg-1);
    font-family: inherit;
    font-size: 12.5px;
    text-align: left;
    cursor: pointer;
    transition: background 120ms var(--ease-out), color 120ms var(--ease-out);
  }
  .preset:hover {
    background: oklch(1 0 0 / 0.04);
    color: var(--fg-0);
  }
  .preset.active {
    background: oklch(0.68 0.20 295 / 0.18);
    color: var(--fg-0);
  }
  .preset-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--grad-primary);
    flex-shrink: 0;
  }
  .preset-name {
    flex: 1;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .check { color: var(--accent-violet); flex-shrink: 0; }
  .preset-empty {
    padding: 6px 10px;
    font-size: 12px;
    color: var(--fg-3);
    font-style: italic;
  }

  /* Segmented control */
  .seg {
    display: flex;
    gap: 4px;
    padding: 4px;
    background: oklch(0 0 0 / 0.25);
    border-radius: 8px;
  }
  .seg button {
    flex: 1;
    padding: 6px 0;
    background: transparent;
    border: none;
    border-radius: 5px;
    color: var(--fg-2);
    font-family: inherit;
    font-size: 11.5px;
    font-weight: 500;
    cursor: pointer;
    transition: all 140ms var(--ease-out);
  }
  .seg button:hover { color: var(--fg-1); }
  .seg button.on {
    background: var(--bg-3);
    color: var(--fg-0);
    box-shadow: var(--inner-top);
  }

  /* Usage strip */
  .usage {
    padding: 8px 12px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }
  .usage-label {
    font-size: 11px;
    color: var(--fg-2);
  }
  .usage-value {
    font-size: 11px;
    color: var(--fg-1);
    font-variant-numeric: tabular-nums;
  }

  /* Action list */
  .actions {
    padding: 4px;
    display: flex;
    flex-direction: column;
  }
  .action {
    display: flex;
    align-items: center;
    justify-content: space-between;
    width: 100%;
    padding: 7px 10px;
    background: transparent;
    border: none;
    border-radius: var(--r-sm);
    color: var(--fg-1);
    font-family: inherit;
    font-size: 12.5px;
    cursor: pointer;
    text-align: left;
    transition: background 120ms var(--ease-out), color 120ms var(--ease-out);
  }
  .action:hover {
    background: oklch(1 0 0 / 0.04);
    color: var(--fg-0);
  }
  .action.danger:hover {
    background: oklch(0.70 0.22 25 / 0.15);
    color: var(--danger);
  }
</style>
