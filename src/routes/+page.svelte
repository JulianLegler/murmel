<script lang="ts">
  import { onMount } from "svelte";
  import { api, type Settings } from "$lib/api";
  import General from "$lib/views/General.svelte";
  import Keys from "$lib/views/Keys.svelte";
  import Presets from "$lib/views/Presets.svelte";
  import History from "$lib/views/History.svelte";
  import FirstRun from "$lib/views/FirstRun.svelte";

  let tab = $state<"general" | "keys" | "presets" | "history">("general");
  let settings = $state<Settings | null>(null);
  let firstRun = $state(false);

  onMount(async () => {
    settings = await api.getSettings();
    const k = await api.getApiKey("openai_api_key");
    firstRun = !k;
  });

  async function save() {
    if (!settings) return;
    await api.saveSettings(settings);
  }
</script>

<main>
  {#if firstRun}
    <FirstRun ondone={() => (firstRun = false)} />
  {:else if settings}
    <nav>
      <button class:active={tab === "general"} onclick={() => (tab = "general")}>General</button>
      <button class:active={tab === "keys"} onclick={() => (tab = "keys")}>API Keys</button>
      <button class:active={tab === "presets"} onclick={() => (tab = "presets")}>Presets</button>
      <button class:active={tab === "history"} onclick={() => (tab = "history")}>History</button>
    </nav>
    <hr />
    {#if tab === "general"}
      <General bind:settings={settings} onchange={save} />
    {:else if tab === "keys"}
      <Keys />
    {:else if tab === "presets"}
      <Presets bind:settings={settings} onchange={save} />
    {:else}
      <History />
    {/if}
  {/if}
</main>

<style>
  main {
    font-family: system-ui;
    padding: 16px;
    max-width: 720px;
    margin: 0 auto;
    color: #222;
  }
  nav button {
    padding: 8px 14px;
    margin-right: 6px;
    border: none;
    background: #eee;
    border-radius: 6px;
    cursor: pointer;
  }
  nav button.active {
    background: #333;
    color: #fff;
  }
</style>
