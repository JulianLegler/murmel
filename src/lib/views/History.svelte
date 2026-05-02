<script lang="ts">
  import { onMount } from "svelte";
  import { api, type HistoryEntry } from "$lib/api";

  let entries = $state<HistoryEntry[]>([]);
  let copiedKey = $state<string | null>(null);
  let expandedId = $state<string | null>(null);
  let query = $state("");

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
    if (expandedId === id) expandedId = null;
    await load();
  }

  async function clearAll() {
    if (!confirm("Delete all history entries?")) return;
    await api.clearHistory();
    expandedId = null;
    await load();
  }

  function toggle(id: string) {
    expandedId = expandedId === id ? null : id;
  }

  function formatTime(unix: number): string {
    const d = new Date(unix * 1000);
    return d.toLocaleString();
  }

  function relativeTime(unix: number): string {
    const diff = Date.now() / 1000 - unix;
    if (diff < 60) return "just now";
    if (diff < 3600) return `${Math.floor(diff / 60)}m ago`;
    if (diff < 86400) return `${Math.floor(diff / 3600)}h ago`;
    const days = Math.floor(diff / 86400);
    if (days < 7) return `${days}d ago`;
    return new Date(unix * 1000).toLocaleDateString();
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

  function formatBytes(b: number): string {
    if (b < 1024) return `${b} B`;
    if (b < 1024 * 1024) return `${(b / 1024).toFixed(1)} KB`;
    return `${(b / 1024 / 1024).toFixed(2)} MB`;
  }

  function formatMs(ms: number): string {
    if (ms < 1000) return `${ms} ms`;
    return `${(ms / 1000).toFixed(2)} s`;
  }

  type Stage = { key: string; label: string; ms: number; color: string };

  // Recording usually dwarfs every other stage and would crush the bar
  // segments to a sliver. We still surface its ms in the breakdown grid
  // (see the Recording row below), just not in the visual timeline.
  function timelineStages(t: HistoryEntry["timings"]): Stage[] {
    const out: Stage[] = [];
    if (t.preprocess_ms != null) out.push({ key: "prep", label: "Preprocess", ms: t.preprocess_ms, color: "oklch(0.55 0.05 270)" });
    if (t.stt_ms != null)        out.push({ key: "stt",  label: "STT",        ms: t.stt_ms,        color: "var(--accent-violet)" });
    if (t.refine_ms != null)     out.push({ key: "ref",  label: "Refine",     ms: t.refine_ms,     color: "oklch(0.72 0.16 200)" });
    if (t.paste_ms != null)      out.push({ key: "paste",label: "Paste",      ms: t.paste_ms,      color: "oklch(0.78 0.16 155)" });
    if (t.finalize_ms != null)   out.push({ key: "fin",  label: "Finalize",   ms: t.finalize_ms,   color: "oklch(0.78 0.16 80)" });
    return out;
  }

  function hasAnyTimings(t: HistoryEntry["timings"]): boolean {
    return Object.values(t).some((v) => v != null);
  }

  function entryTotal(e: HistoryEntry): number {
    return e.stt_cost_usd + (e.refine_cost_usd ?? 0) + (e.tts_cost_usd ?? 0);
  }

  function preview(e: HistoryEntry): string {
    return e.final_text || e.raw || "(empty)";
  }

  const totalCost = $derived(
    entries.reduce((acc, e) => acc + entryTotal(e), 0)
  );
  const totalDuration = $derived(
    entries.reduce((acc, e) => acc + e.audio_seconds, 0)
  );
  const wordCount = $derived(
    entries.reduce((acc, e) => acc + e.final_text.split(/\s+/).filter(Boolean).length, 0)
  );

  const filteredEntries = $derived(
    query.trim() === ""
      ? entries
      : entries.filter((e) => {
          const q = query.toLowerCase();
          return (
            e.final_text.toLowerCase().includes(q) ||
            e.raw.toLowerCase().includes(q) ||
            (e.preset_name?.toLowerCase().includes(q) ?? false) ||
            (e.app_rule_name?.toLowerCase().includes(q) ?? false)
          );
        })
  );
</script>

<header class="head">
  <div>
    <p class="lede">Last {entries.length} dictations · stored locally only.</p>
  </div>
  <div class="head-actions">
    <button class="btn ghost" onclick={load} title="Refresh">
      <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
        <path d="M14 8C14 11.3 11.3 14 8 14C4.7 14 2 11.3 2 8C2 4.7 4.7 2 8 2C10 2 11.7 3 12.8 4.5M13 2V5H10" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" />
      </svg>
      Refresh
    </button>
    {#if entries.length > 0}
      <button class="btn ghost danger" onclick={clearAll}>
        <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
          <path d="M2.5 4H13.5M6 4V2.5C6 2.2 6.2 2 6.5 2H9.5C9.8 2 10 2.2 10 2.5V4M3.5 4L4 13C4 13.5 4.5 14 5 14H11C11.5 14 12 13.5 12 13L12.5 4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
        </svg>
        Clear all
      </button>
    {/if}
  </div>
</header>

{#if entries.length > 0}
  <div class="stats">
    <div class="stat">
      <div class="stat-label">Sessions</div>
      <div class="stat-value tabular">{entries.length}</div>
    </div>
    <div class="stat">
      <div class="stat-label">Words</div>
      <div class="stat-value tabular">{wordCount.toLocaleString()}</div>
    </div>
    <div class="stat">
      <div class="stat-label">Time</div>
      <div class="stat-value tabular">{formatDuration(totalDuration)}</div>
    </div>
    <div class="stat">
      <div class="stat-label">Cost</div>
      <div class="stat-value tabular accent">{formatCost(totalCost)}</div>
    </div>
  </div>

  <div class="search">
    <span class="search-icon" aria-hidden="true">
      <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
        <circle cx="7" cy="7" r="4.5" stroke="currentColor" stroke-width="1.3" />
        <path d="M11 11L14 14" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
      </svg>
    </span>
    <input
      type="text"
      placeholder="Search transcripts…"
      bind:value={query}
    />
  </div>
{/if}

{#if entries.length === 0}
  <div class="empty">No dictations yet.</div>
{:else if filteredEntries.length === 0}
  <div class="empty">No matches for “{query}”.</div>
{:else}
  <ul class="list">
    {#each filteredEntries as e (e.id)}
      {@const isOpen = expandedId === e.id}
      <li class="entry" class:open={isOpen}>
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div class="row" onclick={() => toggle(e.id)}>
          {#if e.preset_name}
            <span class="badge accent">{e.preset_name}</span>
          {/if}
          {#if e.app_rule_name}
            <span class="badge rule" title="App rule that biased the transcription">⊞ {e.app_rule_name}</span>
          {/if}
          <div class="preview" class:wrap={isOpen}>{preview(e)}</div>
          {#if e.audio_seconds > 0}
            <span class="meta-cell mono">{formatDuration(e.audio_seconds)}</span>
          {/if}
          <span class="meta-cell tabular cost">{formatCost(entryTotal(e))}</span>
          <span class="meta-cell relative">{relativeTime(e.timestamp)}</span>
          <span class="caret" class:open={isOpen} aria-hidden="true">
            <svg width="10" height="10" viewBox="0 0 8 8">
              <path d="M 1 3 L 4 6 L 7 3" stroke="currentColor" stroke-width="1.4" fill="none" stroke-linecap="round" />
            </svg>
          </span>
        </div>

        {#if isOpen}
          <div class="details">
            <div class="badges">
              <span class="badge">{formatTime(e.timestamp)}</span>
              {#if e.stt_model}<span class="badge">{e.stt_model}</span>{/if}
              {#if e.refine_model}<span class="badge">{e.refine_model}</span>{/if}
              {#if e.bytes_sent > 0}
                <span class="badge">↑ {formatBytes(e.bytes_sent)} · ↓ {formatBytes(e.bytes_received)}</span>
              {/if}
              <span class="badge">
                {#if e.kind === "tts"}
                  TTS {e.tts_chars ?? 0} chars · {formatCost(e.tts_cost_usd ?? 0)}
                {:else}
                  STT {formatCost(e.stt_cost_usd)}{#if e.refine_cost_usd != null} · Refine {formatCost(e.refine_cost_usd)}{/if}
                {/if}
              </span>
              {#if e.refine_input_tokens != null && e.refine_output_tokens != null}
                <span class="badge">{e.refine_input_tokens} in · {e.refine_output_tokens} out</span>
              {/if}
            </div>

            {#if hasAnyTimings(e.timings)}
              {@const stages = timelineStages(e.timings)}
              {@const stageTotal = stages.reduce((s, x) => s + x.ms, 0)}
              <section class="block perf">
                <div class="block-head">
                  <span class="block-label">Performance</span>
                  {#if e.timings.total_ms != null}
                    <span class="perf-total">end-to-end {formatMs(e.timings.total_ms)}</span>
                  {/if}
                </div>
                {#if stages.length > 0 && stageTotal > 0}
                  <div class="timeline" role="img" aria-label="Stage durations">
                    {#each stages as s (s.key)}
                      <span
                        class="timeline-seg"
                        title={`${s.label}: ${formatMs(s.ms)}`}
                        style="flex: {s.ms} 0 0; background: {s.color};"
                      ></span>
                    {/each}
                  </div>
                {/if}
                <div class="perf-grid">
                  {#if e.timings.recording_ms != null}
                    <div class="perf-row">
                      <span class="perf-dot ghost"></span>
                      <span class="perf-label">Recording</span>
                      <span class="perf-ms tabular">{formatMs(e.timings.recording_ms)}</span>
                    </div>
                  {/if}
                  {#each stages as s (s.key)}
                    <div class="perf-row">
                      <span class="perf-dot" style="background: {s.color};"></span>
                      <span class="perf-label">{s.label}</span>
                      <span class="perf-ms tabular">{formatMs(s.ms)}</span>
                    </div>
                  {/each}
                  {#if e.timings.ws_connect_ms != null}
                    <div class="perf-row">
                      <span class="perf-dot ghost"></span>
                      <span class="perf-label">WS connect</span>
                      <span class="perf-ms tabular">{formatMs(e.timings.ws_connect_ms)}</span>
                    </div>
                  {/if}
                  {#if e.timings.time_to_first_delta_ms != null}
                    <div class="perf-row">
                      <span class="perf-dot ghost"></span>
                      <span class="perf-label">First delta</span>
                      <span class="perf-ms tabular">{formatMs(e.timings.time_to_first_delta_ms)}</span>
                    </div>
                  {/if}
                </div>
              </section>
            {/if}

            {#if e.raw && e.raw !== e.final_text}
              <section class="block">
                <div class="block-head">
                  <span class="block-label">Raw transcript</span>
                  <button
                    class="btn ghost sm"
                    onclick={(ev) => { ev.stopPropagation(); copyText(e.id, "raw", e.raw); }}
                  >
                    {copiedKey === `${e.id}:raw` ? "Copied!" : "Copy"}
                  </button>
                </div>
                <div class="text raw">{e.raw}</div>
              </section>
            {/if}

            <section class="block">
              <div class="block-head">
                <span class="block-label">
                  {e.raw === e.final_text || !e.raw ? "Transcript" : "Refined"}
                </span>
                <div class="block-actions">
                  <button
                    class="btn ghost sm"
                    onclick={(ev) => { ev.stopPropagation(); copyText(e.id, "final", e.final_text); }}
                  >
                    {copiedKey === `${e.id}:final` ? "Copied!" : "Copy"}
                  </button>
                  <button
                    class="btn ghost sm danger"
                    onclick={(ev) => { ev.stopPropagation(); remove(e.id); }}
                  >Delete</button>
                </div>
              </div>
              <div class="text">{e.final_text}</div>
            </section>
          </div>
        {/if}
      </li>
    {/each}
  </ul>
{/if}

<style>
  .head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 16px;
    margin-bottom: 16px;
  }
  .lede {
    margin: 0;
    color: var(--fg-2);
    font-size: 13px;
  }

  .head-actions {
    display: flex;
    gap: 6px;
    flex-shrink: 0;
  }

  /* Buttons */
  .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 6px 12px;
    border: 1px solid transparent;
    background: transparent;
    color: var(--fg-1);
    border-radius: var(--r-md);
    font-family: inherit;
    font-size: 12px;
    font-weight: 500;
    cursor: pointer;
    transition: all 160ms var(--ease-out);
    white-space: nowrap;
  }
  .btn.sm {
    padding: 3px 9px;
    font-size: 11px;
    border-radius: var(--r-sm);
  }
  .btn.ghost:hover {
    background: var(--bg-3);
    color: var(--fg-0);
  }
  .btn.danger { color: var(--danger); }
  .btn.danger:hover {
    background: oklch(0.70 0.22 25 / 0.15);
    border-color: oklch(0.70 0.22 25 / 0.4);
  }

  /* Stats strip */
  .stats {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 8px;
    margin-bottom: 16px;
  }
  .stat {
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-lg);
    padding: 10px 12px;
    box-shadow: var(--inner-top);
  }
  .stat-label {
    font-size: 10px;
    color: var(--fg-3);
    text-transform: uppercase;
    letter-spacing: 0.06em;
    font-weight: 600;
  }
  .stat-value {
    font-size: 18px;
    font-weight: 600;
    margin-top: 4px;
    color: var(--fg-0);
    font-family: var(--font-display);
    letter-spacing: -0.01em;
  }
  .stat-value.accent { color: oklch(0.85 0.16 200); }

  /* Search */
  .search {
    position: relative;
    margin-bottom: 12px;
  }
  .search-icon {
    position: absolute;
    left: 12px;
    top: 50%;
    transform: translateY(-50%);
    color: var(--fg-3);
    display: flex;
  }
  .search input {
    width: 100%;
    height: 36px;
    padding: 0 12px 0 34px;
    background: var(--bg-0);
    border: 1px solid var(--line-2);
    border-radius: var(--r-md);
    color: var(--fg-0);
    font-family: inherit;
    font-size: 13px;
    outline: none;
    transition: border-color 160ms, box-shadow 160ms;
  }
  .search input:focus {
    border-color: var(--accent-violet);
    box-shadow: 0 0 0 3px oklch(0.68 0.20 295 / 0.18);
  }

  .empty {
    padding: 48px 24px;
    text-align: center;
    color: var(--fg-3);
    background: var(--bg-1);
    border: 1px dashed var(--line-2);
    border-radius: var(--r-lg);
    font-size: 13px;
  }

  /* List */
  .list {
    list-style: none;
    padding: 0;
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .entry {
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-lg);
    overflow: hidden;
    box-shadow: var(--inner-top);
    transition: border-color 200ms var(--ease-out), background 200ms var(--ease-out);
  }
  .entry.open {
    border-color: var(--line-2);
  }

  .row {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 14px;
    cursor: pointer;
    transition: background 140ms var(--ease-out);
  }
  .row:hover { background: var(--bg-2); }
  .entry.open .row { background: var(--bg-2); }

  .preview {
    flex: 1;
    min-width: 0;
    font-size: 12.5px;
    color: var(--fg-0);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .preview.wrap {
    white-space: normal;
    color: var(--fg-1);
  }

  .meta-cell {
    font-size: 11px;
    color: var(--fg-3);
    flex-shrink: 0;
  }
  .meta-cell.mono { font-family: var(--font-mono); }
  .meta-cell.cost { color: var(--fg-2); }
  .meta-cell.relative {
    min-width: 70px;
    text-align: right;
  }

  .caret {
    color: var(--fg-3);
    display: flex;
    transition: transform 160ms var(--ease-out);
  }
  .caret.open { transform: rotate(180deg); }

  /* Badges */
  .badge {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 10.5px;
    font-weight: 500;
    padding: 2px 8px;
    border-radius: var(--r-pill);
    background: oklch(1 0 0 / 0.06);
    color: var(--fg-2);
    white-space: nowrap;
    flex-shrink: 0;
  }
  .badge.accent {
    background: oklch(0.68 0.20 295 / 0.18);
    color: oklch(0.82 0.20 295);
  }

  .badge.rule {
    background: oklch(0.78 0.16 80 / 0.18);
    color: oklch(0.85 0.18 80);
  }

  /* Performance / timings panel */
  .perf .block-head { align-items: baseline; }
  .perf-total {
    font-size: 11.5px;
    color: var(--fg-3);
    font-variant-numeric: tabular-nums;
  }
  .timeline {
    display: flex;
    width: 100%;
    height: 8px;
    border-radius: var(--r-pill);
    overflow: hidden;
    background: var(--bg-3);
    margin-top: 4px;
  }
  .timeline-seg { display: block; }
  .timeline-seg:hover { filter: brightness(1.2); }
  .perf-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(160px, 1fr));
    gap: 4px 16px;
    margin-top: 8px;
  }
  .perf-row {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 11.5px;
    color: var(--fg-1);
  }
  .perf-dot {
    width: 8px;
    height: 8px;
    border-radius: 2px;
    flex-shrink: 0;
  }
  .perf-dot.ghost {
    background: transparent;
    border: 1px dashed var(--fg-3);
  }
  .perf-label { flex: 1; min-width: 0; color: var(--fg-2); }
  .perf-ms { color: var(--fg-1); font-variant-numeric: tabular-nums; }

  /* Expanded details */
  .details {
    padding: 14px 16px 16px;
    border-top: 1px solid var(--line-1);
    background: oklch(0.14 0.02 270);
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .badges {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .block { display: flex; flex-direction: column; gap: 6px; }
  .block-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .block-label {
    font-size: 10px;
    color: var(--fg-3);
    text-transform: uppercase;
    letter-spacing: 0.06em;
    font-weight: 600;
  }
  .block-actions {
    display: flex;
    gap: 4px;
  }
  .text {
    font-size: 13px;
    color: var(--fg-0);
    line-height: 1.6;
    white-space: pre-wrap;
    word-break: break-word;
  }
  .text.raw {
    font-size: 12px;
    color: var(--fg-2);
    font-style: italic;
  }
</style>
