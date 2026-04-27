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

  const BAR_COUNT = 14;
  let status = $state("Ready");
  let level = $state(0);
  let visible = $state(true);
  let recording = $state(false);
  let history = $state<number[]>(new Array(BAR_COUNT).fill(0));

  function pushLevel(v: number) {
    // Light compression so quiet speech shows clearly without clipping shouts.
    const scaled = Math.min(1, Math.pow(v, 0.6) * 2.2);
    history = [...history.slice(1), scaled];
  }

  function resetHistory() {
    history = new Array(BAR_COUNT).fill(0);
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

  onMount(async () => {
    console.log("[overlay] mount, registering pipeline listener");
    unlisten = await listen<Ev>("pipeline", (e) => {
      console.log("[overlay] pipeline event", e.payload);
      const p = e.payload;
      switch (p.kind) {
        case "recording":
          if (!recording) {
            show("Recording…");
            recording = true;
            resetHistory();
          }
          level = p.level;
          pushLevel(p.level);
          break;
        case "transcribing":
          recording = false;
          resetHistory();
          show("Transcribing…");
          break;
        case "refining":
          show("Refining…");
          break;
        case "done":
          recording = false;
          resetHistory();
          show("Done", 600);
          break;
        case "cancelled":
          recording = false;
          resetHistory();
          show("Cancelled", 1200);
          break;
        case "error":
          recording = false;
          resetHistory();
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
  <div class="pill" class:recording>
    <div class="dot"></div>
    <span class="status">{status}</span>
    {#if recording}
      <div class="wave">
        {#each history as h, i (i)}
          <div class="bar" style="height: {Math.max(8, h * 100)}%"></div>
        {/each}
      </div>
    {/if}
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
</style>
