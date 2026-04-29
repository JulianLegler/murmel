<script lang="ts">
  import { onMount } from "svelte";
  import { api, type HistoryEntry } from "$lib/api";

  let entries = $state<HistoryEntry[]>([]);
  let copiedKey = $state<string | null>(null);

  async function load() {
    entries = await api.getHistory();
  }

  onMount(load);

  async function copyText(id: string, variant: "final" | "raw", text: string) {
    try {
      await navigator.clipboard.writeText(text);
    } catch (e) {
      console.warn("[history] clipboard write failed, falling back", e);
      if (variant === "final") {
        await api.copyHistoryEntry(id);
      }
    }
    const key = `${id}:${variant}`;
    copiedKey = key;
    setTimeout(() => {
      if (copiedKey === key) copiedKey = null;
    }, 1200);
  }

  async function remove(id: string) {
    await api.deleteHistoryEntry(id);
    await load();
  }

  async function clearAll() {
    if (!confirm("Delete all history entries?")) return;
    await api.clearHistory();
    await load();
  }

  function formatTime(unix: number): string {
    const d = new Date(unix * 1000);
    return d.toLocaleString();
  }

  function formatCost(usd: number): string {
    if (usd === 0) return "$0";
    if (usd < 0.001) return "<$0.001";
    return `$${usd.toFixed(4)}`;
  }

  function formatDuration(secs: number): string {
    if (secs < 1) return `${Math.round(secs * 1000)}ms`;
    if (secs < 60) return `${secs.toFixed(1)}s`;
    return `${Math.floor(secs / 60)}m ${Math.round(secs % 60)}s`;
  }

  function entryTotal(e: HistoryEntry): number {
    return e.stt_cost_usd + (e.refine_cost_usd ?? 0);
  }

  const totalCost = $derived(
    entries.reduce((acc, e) => acc + entryTotal(e), 0)
  );

  function tooltipFor(e: HistoryEntry): string {
    const parts: string[] = [];
    const sttLabel = e.stt_model ?? "Whisper";
    parts.push(
      `${sttLabel}: ${formatDuration(e.audio_seconds)} → ${formatCost(e.stt_cost_usd)}`
    );
    if (e.refine_model) {
      const tokens =
        e.refine_input_tokens != null && e.refine_output_tokens != null
          ? ` (${e.refine_input_tokens} in / ${e.refine_output_tokens} out)`
          : "";
      const cost =
        e.refine_cost_usd != null ? formatCost(e.refine_cost_usd) : "?";
      parts.push(`Refine ${e.refine_model}${tokens} → ${cost}`);
    }
    if (e.bytes_sent > 0 || e.bytes_received > 0) {
      parts.push(
        `Network: ${formatBytes(e.bytes_sent)} sent / ${formatBytes(e.bytes_received)} received`
      );
    }
    return parts.join("\n");
  }

  function formatBytes(b: number): string {
    if (b < 1024) return `${b} B`;
    if (b < 1024 * 1024) return `${(b / 1024).toFixed(1)} KB`;
    return `${(b / 1024 / 1024).toFixed(2)} MB`;
  }
</script>

<div class="header">
  <p>
    Last {entries.length} dictations. Stored locally only.
    {#if totalCost > 0}
      <span class="total">Total: {formatCost(totalCost)}</span>
    {/if}
  </p>
  <button onclick={load}>Refresh</button>
  {#if entries.length > 0}
    <button class="danger" onclick={clearAll}>Clear all</button>
  {/if}
</div>

{#if entries.length === 0}
  <p class="empty">No dictations yet.</p>
{:else}
  <ul class="list">
    {#each entries as e (e.id)}
      <li class="entry">
        <div class="meta">
          <span class="ts">{formatTime(e.timestamp)}</span>
          {#if e.preset_name}<span class="preset">{e.preset_name}</span>{/if}
          {#if e.audio_seconds > 0}
            <span class="duration">{formatDuration(e.audio_seconds)}</span>
          {/if}
          {#if e.bytes_sent > 0}
            <span class="bytes" title="Bytes sent / received">
              ↑{formatBytes(e.bytes_sent)} ↓{formatBytes(e.bytes_received)}
            </span>
          {/if}
          <span class="cost" title={tooltipFor(e)}>{formatCost(entryTotal(e))}</span>
        </div>
        <div class="block">
          <div class="block-head">
            <span class="label">Final</span>
            <button class="copy-btn" onclick={() => copyText(e.id, "final", e.final_text)}>
              {copiedKey === `${e.id}:final` ? "Copied!" : "Copy"}
            </button>
          </div>
          <div class="text">{e.final_text}</div>
        </div>
        {#if e.raw}
          <div class="block">
            <div class="block-head">
              <span class="label">
                Raw transcript{e.raw === e.final_text ? " (same as final)" : ""}
              </span>
              <button class="copy-btn" onclick={() => copyText(e.id, "raw", e.raw)}>
                {copiedKey === `${e.id}:raw` ? "Copied!" : "Copy"}
              </button>
            </div>
            <div class="raw">{e.raw}</div>
          </div>
        {/if}
        <div class="actions">
          <button class="danger" onclick={() => remove(e.id)}>Delete</button>
        </div>
      </li>
    {/each}
  </ul>
{/if}

<style>
  .header {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 8px 0;
  }
  .header p {
    flex: 1;
    margin: 0;
    color: #666;
    font-size: 13px;
  }
  .empty {
    color: #888;
    text-align: center;
    padding: 32px;
  }
  .list {
    list-style: none;
    padding: 0;
    margin: 0;
  }
  .entry {
    border: 1px solid #e0e0e0;
    border-radius: 8px;
    padding: 10px 12px;
    margin: 8px 0;
    background: #fafafa;
  }
  .meta {
    display: flex;
    gap: 8px;
    font-size: 11px;
    color: #888;
    margin-bottom: 6px;
  }
  .preset {
    background: #e8e8e8;
    padding: 1px 6px;
    border-radius: 999px;
  }
  .duration {
    color: #666;
  }
  .bytes {
    color: #666;
    font-variant-numeric: tabular-nums;
    cursor: help;
  }
  .cost {
    margin-left: auto;
    background: #f0f7ff;
    color: #2266aa;
    padding: 1px 8px;
    border-radius: 999px;
    font-variant-numeric: tabular-nums;
    cursor: help;
  }
  .total {
    margin-left: 12px;
    background: #f0f7ff;
    color: #2266aa;
    padding: 1px 8px;
    border-radius: 999px;
    font-variant-numeric: tabular-nums;
  }
  .block {
    margin-top: 6px;
  }
  .block-head {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 2px;
  }
  .label {
    font-size: 11px;
    color: #888;
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }
  .copy-btn {
    margin-left: auto;
    padding: 2px 8px;
    font-size: 11px;
  }
  .text {
    font-size: 13px;
    white-space: pre-wrap;
    word-break: break-word;
  }
  .raw {
    color: #555;
    font-style: italic;
    white-space: pre-wrap;
    word-break: break-word;
    font-size: 12px;
  }
  .actions {
    margin-top: 6px;
    display: flex;
    gap: 6px;
  }
  button {
    padding: 4px 10px;
    border: 1px solid #ccc;
    background: white;
    border-radius: 4px;
    cursor: pointer;
    font-size: 12px;
  }
  button:hover {
    background: #f0f0f0;
  }
  button.danger {
    color: #c33;
    border-color: #d99;
  }
  button.danger:hover {
    background: #fdd;
  }
</style>
