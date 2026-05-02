<script lang="ts">
  import { onDestroy, onMount } from "svelte";
  import { listen } from "@tauri-apps/api/event";
  import { api, type Settings } from "$lib/api";
  import Dashboard from "$lib/views/Dashboard.svelte";
  import General from "$lib/views/General.svelte";
  import Keys from "$lib/views/Keys.svelte";
  import Presets from "$lib/views/Presets.svelte";
  import AppRules from "$lib/views/AppRules.svelte";
  import History from "$lib/views/History.svelte";
  import Analytics from "$lib/views/Analytics.svelte";
  import FirstRun from "$lib/views/FirstRun.svelte";

  type Tab =
    | "dashboard"
    | "general"
    | "keys"
    | "presets"
    | "app-rules"
    | "history"
    | "analytics";

  let tab = $state<Tab>("dashboard");
  let settings = $state<Settings | null>(null);
  let firstRun = $state(false);
  let unlistenTrayOpen: (() => void) | null = null;

  onMount(async () => {
    settings = await api.getSettings();
    const k = await api.getApiKey("openai_api_key");
    firstRun = !k;
    unlistenTrayOpen = await listen<Tab>("tray_open_settings", (e) => {
      tab = e.payload;
    });
  });

  onDestroy(() => {
    if (unlistenTrayOpen) unlistenTrayOpen();
  });

  async function save() {
    if (!settings) return;
    await api.saveSettings(settings);
  }

  type NavItem = { id: Tab; label: string; icon: string };
  const navItems: NavItem[] = [
    { id: "dashboard", label: "Dashboard", icon: "home" },
    { id: "general", label: "General", icon: "settings" },
    { id: "keys", label: "API Keys", icon: "key" },
    { id: "presets", label: "Presets", icon: "layers" },
    { id: "app-rules", label: "App Rules", icon: "apps" },
    { id: "history", label: "History", icon: "history" },
    { id: "analytics", label: "Usage & cost", icon: "chart" },
  ];

  const tabTitles: Record<Tab, string> = {
    dashboard: "Dashboard",
    general: "General",
    keys: "API Keys",
    presets: "Presets",
    "app-rules": "App Rules",
    history: "History",
    analytics: "Usage & cost",
  };
</script>

{#if firstRun}
  <main class="firstrun-shell">
    <FirstRun ondone={() => (firstRun = false)} />
  </main>
{:else if settings}
  <main class="shell">
    <aside class="sidebar">
      <div class="brand">
        <div class="logo" aria-hidden="true">
          <span></span><span></span><span></span>
        </div>
        <span class="wordmark">Murmel</span>
      </div>
      <nav class="nav">
        {#each navItems as item (item.id)}
          <button
            class="nav-item"
            class:active={tab === item.id}
            onclick={() => (tab = item.id)}
          >
            <span class="nav-icon" aria-hidden="true">
              {#if item.icon === "home"}
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
                  <path d="M2 7L8 2L14 7V13C14 13.5 13.5 14 13 14H10V10H6V14H3C2.5 14 2 13.5 2 13V7Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" />
                </svg>
              {:else if item.icon === "settings"}
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
                  <circle cx="8" cy="8" r="2" stroke="currentColor" stroke-width="1.3" />
                  <path d="M8 1V3M8 13V15M15 8H13M3 8H1M12.95 3.05L11.5 4.5M4.5 11.5L3.05 12.95M12.95 12.95L11.5 11.5M4.5 4.5L3.05 3.05" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
                </svg>
              {:else if item.icon === "key"}
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
                  <circle cx="5" cy="11" r="3" stroke="currentColor" stroke-width="1.3" />
                  <path d="M7 9L13 3M11 5L13 7M10 6L12 8" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
                </svg>
              {:else if item.icon === "layers"}
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
                  <path d="M8 2L1.5 5.5L8 9L14.5 5.5L8 2Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" />
                  <path d="M1.5 10.5L8 14L14.5 10.5" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" />
                </svg>
              {:else if item.icon === "apps"}
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
                  <rect x="2" y="2" width="5" height="5" rx="1" stroke="currentColor" stroke-width="1.3" />
                  <rect x="9" y="2" width="5" height="5" rx="1" stroke="currentColor" stroke-width="1.3" />
                  <rect x="2" y="9" width="5" height="5" rx="1" stroke="currentColor" stroke-width="1.3" />
                  <rect x="9" y="9" width="5" height="5" rx="1" stroke="currentColor" stroke-width="1.3" />
                </svg>
              {:else if item.icon === "history"}
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
                  <circle cx="8" cy="8" r="6" stroke="currentColor" stroke-width="1.3" />
                  <path d="M8 5V8L10 9.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
                </svg>
              {:else if item.icon === "chart"}
                <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
                  <path d="M2 13V3M2 13H14M5 10V8M8 10V5M11 10V7" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
                </svg>
              {/if}
            </span>
            <span>{item.label}</span>
          </button>
        {/each}
      </nav>
    </aside>

    <section class="content">
      <header class="content-header">
        <h1>{tabTitles[tab]}</h1>
      </header>
      <div class="content-body">
        {#if tab === "dashboard"}
          <Dashboard onnavigate={(t) => (tab = t as Tab)} />
        {:else if tab === "general"}
          <General bind:settings={settings} onchange={save} />
        {:else if tab === "keys"}
          <Keys />
        {:else if tab === "presets"}
          <Presets bind:settings={settings} onchange={save} />
        {:else if tab === "app-rules"}
          <AppRules bind:settings={settings} onchange={save} />
        {:else if tab === "history"}
          <History />
        {:else}
          <Analytics />
        {/if}
      </div>
    </section>
  </main>
{/if}

<style>
  :global(html), :global(body) {
    height: 100%;
    background: var(--bg-0);
    color: var(--fg-0);
  }

  .shell {
    display: flex;
    height: 100vh;
    width: 100%;
    overflow: hidden;
  }

  /* Sidebar — slightly darker than the content surface, hairline border */
  .sidebar {
    width: 200px;
    flex-shrink: 0;
    background: oklch(0.14 0.018 270);
    border-right: 1px solid var(--line-1);
    padding: 16px 12px;
    display: flex;
    flex-direction: column;
    gap: 16px;
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 8px 8px;
  }
  /* Three concentric "ripple" arcs in the primary gradient, evoking the
     Murmel logo without pulling in an SVG file. */
  .logo {
    position: relative;
    width: 22px;
    height: 22px;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .logo span {
    position: absolute;
    border-radius: 50%;
    background: var(--grad-primary);
  }
  .logo span:nth-child(1) { width: 6px; height: 6px; }
  .logo span:nth-child(2) {
    width: 14px; height: 14px;
    background: transparent;
    border: 1px solid var(--accent-violet);
    opacity: 0.55;
  }
  .logo span:nth-child(3) {
    width: 22px; height: 22px;
    background: transparent;
    border: 1px solid var(--accent-cyan);
    opacity: 0.35;
  }
  .wordmark {
    font-family: var(--font-display);
    font-size: 15px;
    font-weight: 600;
    letter-spacing: -0.02em;
    color: var(--fg-0);
  }

  .nav {
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  .nav-item {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 7px 10px;
    border: none;
    background: transparent;
    color: var(--fg-1);
    font-family: inherit;
    font-size: 12.5px;
    font-weight: 500;
    letter-spacing: -0.005em;
    text-align: left;
    border-radius: var(--r-sm);
    cursor: pointer;
    transition: background 140ms var(--ease-out), color 140ms var(--ease-out);
  }
  .nav-item:hover {
    background: oklch(1 0 0 / 0.04);
    color: var(--fg-0);
  }
  .nav-item.active {
    background: oklch(1 0 0 / 0.06);
    color: var(--fg-0);
  }
  .nav-icon {
    width: 14px;
    height: 14px;
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--fg-2);
  }
  .nav-item.active .nav-icon {
    color: var(--accent-violet);
  }

  /* Content area */
  .content {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .content-header {
    padding: 24px 32px 16px;
    border-bottom: 1px solid var(--line-1);
    flex-shrink: 0;
  }
  .content-header h1 {
    margin: 0;
    font-size: 20px;
    font-weight: 600;
    letter-spacing: -0.02em;
    color: var(--fg-0);
  }
  .content-body {
    flex: 1;
    overflow-y: auto;
    padding: 24px 32px 32px;
  }
  .content-body :global(::-webkit-scrollbar) { width: 10px; }
  .content-body :global(::-webkit-scrollbar-track) { background: transparent; }
  .content-body :global(::-webkit-scrollbar-thumb) {
    background: oklch(1 0 0 / 0.08);
    border-radius: 5px;
  }
  .content-body :global(::-webkit-scrollbar-thumb:hover) {
    background: oklch(1 0 0 / 0.15);
  }

  /* First-run takes over the whole window */
  .firstrun-shell {
    min-height: 100vh;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 32px;
    background: var(--bg-0);
  }
</style>
