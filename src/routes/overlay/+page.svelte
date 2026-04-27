<script lang="ts">
  import { listen } from "@tauri-apps/api/event";
  import { onMount, onDestroy } from "svelte";

  type Ev =
    | { kind: "recording"; level: number }
    | { kind: "transcribing" }
    | { kind: "refining" }
    | { kind: "done" }
    | { kind: "cancelled" }
    | { kind: "error"; message: string };

  let status = $state("Ready");
  let level = $state(0);
  let visible = $state(true);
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

  onMount(async () => {
    console.log("[overlay] mount, registering pipeline listener");
    unlisten = await listen<Ev>("pipeline", (e) => {
      console.log("[overlay] pipeline event", e.payload);
      const p = e.payload;
      switch (p.kind) {
        case "recording":
          show("Recording…");
          level = p.level;
          break;
        case "transcribing":
          show("Transcribing…");
          break;
        case "refining":
          show("Refining…");
          break;
        case "done":
          show("Done", 600);
          break;
        case "cancelled":
          show("Cancelled", 1200);
          break;
        case "error":
          show(`⚠ ${p.message}`, 3000);
          break;
      }
    });
    console.log("[overlay] listener ready");
  });

  onDestroy(() => {
    if (unlisten) unlisten();
  });
</script>

{#if visible}
  <div class="pill">
    <div class="dot"></div>
    <span>{status}</span>
    <div class="bar"><div class="level" style="width: {Math.min(100, level * 200)}%"></div></div>
  </div>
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
    top: 50%;
    left: 50%;
    transform: translate(-50%, -50%);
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
  }
  .dot {
    width: 10px;
    height: 10px;
    border-radius: 50%;
    background: #f33;
  }
  .bar {
    width: 60px;
    height: 4px;
    background: #333;
    border-radius: 2px;
    overflow: hidden;
  }
  .level {
    height: 100%;
    background: #f55;
    transition: width 60ms linear;
  }
</style>
