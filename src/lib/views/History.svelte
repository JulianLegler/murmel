<script lang="ts">
  import { onMount } from "svelte";
  import { api, type HistoryEntry } from "$lib/api";

  let entries = $state<HistoryEntry[]>([]);
  let copiedId = $state<string | null>(null);

  async function load() {
    entries = await api.getHistory();
  }

  onMount(load);

  async function copy(id: string) {
    await api.copyHistoryEntry(id);
    copiedId = id;
    setTimeout(() => {
      if (copiedId === id) copiedId = null;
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

  function preview(text: string, max = 200): string {
    if (text.length <= max) return text;
    return text.slice(0, max) + "…";
  }
</script>

<div class="header">
  <p>Last {entries.length} dictations. Stored locally only.</p>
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
        </div>
        <div class="text">{preview(e.final_text)}</div>
        {#if e.raw !== e.final_text}
          <details>
            <summary>raw transcript</summary>
            <div class="raw">{preview(e.raw)}</div>
          </details>
        {/if}
        <div class="actions">
          <button onclick={() => copy(e.id)}>
            {copiedId === e.id ? "Copied!" : "Copy"}
          </button>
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
  .text {
    font-size: 13px;
    white-space: pre-wrap;
    word-break: break-word;
  }
  details {
    margin-top: 6px;
    font-size: 12px;
  }
  summary {
    cursor: pointer;
    color: #888;
  }
  .raw {
    margin-top: 4px;
    color: #555;
    font-style: italic;
    white-space: pre-wrap;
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
