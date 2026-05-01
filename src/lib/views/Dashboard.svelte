<script lang="ts">
  import { onMount } from "svelte";
  import { api, type HistoryEntry } from "$lib/api";

  // Hand-typing baseline used to estimate "time saved" — average prose typing
  // hits ~200 chars/min for sustained dictation comparison. Adjust here if
  // a different baseline ever feels right; we surface the assumption in the
  // UI so the number stays honest.
  const TYPING_BASELINE_CHARS_PER_MIN = 200;

  let { onnavigate }: { onnavigate: (tab: string) => void } = $props();

  let entries = $state<HistoryEntry[]>([]);
  let loaded = $state(false);

  onMount(async () => {
    entries = await api.getHistory();
    loaded = true;
  });

  function startOfLocalDay(d: Date): Date {
    return new Date(d.getFullYear(), d.getMonth(), d.getDate());
  }

  function entryTotal(e: HistoryEntry): number {
    return e.stt_cost_usd + (e.refine_cost_usd ?? 0);
  }

  function wordCount(s: string): number {
    return s.trim() === "" ? 0 : s.trim().split(/\s+/).length;
  }

  const now = new Date();
  const todayStart = $derived(startOfLocalDay(now).getTime() / 1000);

  const todayEntries = $derived(
    entries.filter((e) => e.timestamp >= todayStart)
  );
  const todayWords = $derived(
    todayEntries.reduce((acc, e) => acc + wordCount(e.final_text), 0)
  );
  const todayCost = $derived(
    todayEntries.reduce((acc, e) => acc + entryTotal(e), 0)
  );
  const todayAudio = $derived(
    todayEntries.reduce((acc, e) => acc + e.audio_seconds, 0)
  );

  // "Time saved" = chars / typing-baseline minus actual audio time. Floor at
  // zero so a chatty dictation that took longer than typing would still
  // shows 0 instead of negative.
  const todayTimeSavedSec = $derived.by(() => {
    const chars = todayEntries.reduce((acc, e) => acc + e.final_text.length, 0);
    const typedSec = (chars / TYPING_BASELINE_CHARS_PER_MIN) * 60;
    return Math.max(0, typedSec - todayAudio);
  });

  // Average words-per-minute across all today's entries, weighted by audio
  // duration. Returns 0 if there's no audio yet.
  const todayWPM = $derived.by(() => {
    if (todayAudio < 1) return 0;
    return (todayWords / todayAudio) * 60;
  });

  // 14-day activity series — count + cost per day, oldest first.
  type DayStat = { date: Date; count: number; cost: number; words: number };
  const days14 = $derived.by<DayStat[]>(() => {
    const today = startOfLocalDay(now);
    const days: DayStat[] = [];
    for (let i = 13; i >= 0; i--) {
      const d = new Date(today);
      d.setDate(today.getDate() - i);
      days.push({ date: d, count: 0, cost: 0, words: 0 });
    }
    for (const e of entries) {
      const d = startOfLocalDay(new Date(e.timestamp * 1000));
      const idx = days.findIndex((x) => x.date.getTime() === d.getTime());
      if (idx >= 0) {
        days[idx].count++;
        days[idx].cost += entryTotal(e);
        days[idx].words += wordCount(e.final_text);
      }
    }
    return days;
  });
  const days14Max = $derived(Math.max(1, ...days14.map((d) => d.count)));

  const recent = $derived(entries.slice(0, 5));

  function formatCost(usd: number): string {
    if (usd === 0) return "$0";
    if (usd < 0.001) return "<$0.001";
    if (usd < 1) return `$${usd.toFixed(3)}`;
    return `$${usd.toFixed(2)}`;
  }
  function formatDuration(sec: number): string {
    if (sec < 60) return `${Math.round(sec)}s`;
    const m = Math.floor(sec / 60);
    const s = Math.round(sec % 60);
    if (m < 60) return `${m}m ${s.toString().padStart(2, "0")}s`;
    const h = Math.floor(m / 60);
    const mm = m % 60;
    return `${h}h ${mm.toString().padStart(2, "0")}m`;
  }
  function relativeTime(unix: number): string {
    const diff = Date.now() / 1000 - unix;
    if (diff < 60) return "just now";
    if (diff < 3600) return `${Math.floor(diff / 60)}m`;
    if (diff < 86400) return `${Math.floor(diff / 3600)}h`;
    const days = Math.floor(diff / 86400);
    if (days < 7) return `${days}d`;
    return new Date(unix * 1000).toLocaleDateString();
  }
  function dayLabel(d: Date): string {
    return d.toLocaleDateString(undefined, { month: "short", day: "numeric" });
  }

  function preview80(s: string): string {
    if (s.length <= 80) return s;
    return s.slice(0, 80).trimEnd() + "…";
  }
</script>

{#if !loaded}
  <div class="loading">Loading…</div>
{:else}
  <p class="lede">Quick overview of today's dictation activity.</p>

  <!-- Stat tiles -->
  <div class="tiles">
    <div class="tile">
      <div class="tile-label">Words today</div>
      <div class="tile-value tabular">{todayWords.toLocaleString()}</div>
      <div class="tile-sub">across {todayEntries.length} session{todayEntries.length === 1 ? "" : "s"}</div>
      <div class="tile-bar violet"></div>
    </div>
    <div class="tile">
      <div class="tile-label">Time saved</div>
      <div class="tile-value tabular">{formatDuration(todayTimeSavedSec)}</div>
      <div class="tile-sub">vs. typing at ~{TYPING_BASELINE_CHARS_PER_MIN} cpm</div>
      <div class="tile-bar mint"></div>
    </div>
    <div class="tile">
      <div class="tile-label">Avg. WPM</div>
      <div class="tile-value tabular">{Math.round(todayWPM)}</div>
      <div class="tile-sub">
        {todayAudio > 0 ? `${formatDuration(todayAudio)} of audio` : "no audio yet"}
      </div>
      <div class="tile-bar cyan"></div>
    </div>
    <div class="tile">
      <div class="tile-label">Cost today</div>
      <div class="tile-value tabular">{formatCost(todayCost)}</div>
      <div class="tile-sub">STT + refine combined</div>
      <div class="tile-bar pink"></div>
    </div>
  </div>

  <!-- Activity chart -->
  <section class="card chart-card">
    <header class="card-head">
      <div>
        <div class="card-title">Activity</div>
        <div class="card-sub">Last 14 days · {entries.length === 200 ? "showing latest 200 dictations" : `${entries.length} dictations on record`}</div>
      </div>
    </header>
    <div class="chart">
      {#each days14 as d, i (d.date.getTime())}
        {@const isToday = i === days14.length - 1}
        {@const h = d.count > 0 ? Math.max(8, (d.count / days14Max) * 100) : 4}
        <div
          class="day"
          title="{dayLabel(d.date)} · {d.count} session{d.count === 1 ? "" : "s"} · {formatCost(d.cost)}"
        >
          <div
            class="bar"
            class:today={isToday}
            class:empty={d.count === 0}
            style="height: {h}%"
          ></div>
        </div>
      {/each}
    </div>
    <div class="chart-axis mono">
      <span>{dayLabel(days14[0].date)}</span>
      <span>{dayLabel(days14[days14.length - 1].date)}</span>
    </div>
  </section>

  <div class="grid">
    <!-- Recent dictations -->
    <section class="card">
      <header class="card-head">
        <div>
          <div class="card-title">Recent dictations</div>
          <div class="card-sub">{recent.length === 0 ? "No dictations yet" : "Latest five"}</div>
        </div>
        <button class="link-btn" onclick={() => onnavigate("history")}>View all →</button>
      </header>
      {#if recent.length === 0}
        <div class="empty">Press your hotkey to start dictating.</div>
      {:else}
        <ul class="recent">
          {#each recent as e (e.id)}
            <li class="recent-row">
              <div class="recent-time mono">{relativeTime(e.timestamp)}</div>
              {#if e.preset_name}
                <span class="badge accent">{e.preset_name}</span>
              {/if}
              <div class="recent-text">{preview80(e.final_text || e.raw)}</div>
              <div class="recent-cost mono">{formatCost(entryTotal(e))}</div>
            </li>
          {/each}
        </ul>
      {/if}
    </section>

    <!-- Quick actions -->
    <section class="card">
      <header class="card-head">
        <div class="card-title">Quick actions</div>
      </header>
      <div class="quick">
        <button class="quick-row" onclick={() => onnavigate("presets")}>
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
            <path d="M8 2L1.5 5.5L8 9L14.5 5.5L8 2Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" />
            <path d="M1.5 10.5L8 14L14.5 10.5" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" />
          </svg>
          <span>Manage presets</span>
        </button>
        <button class="quick-row" onclick={() => onnavigate("general")}>
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
            <rect x="1.5" y="4" width="13" height="8" rx="1.5" stroke="currentColor" stroke-width="1.3" />
            <path d="M4 7H4.5M7 7H7.5M10 7H10.5M5 9.5H11" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
          </svg>
          <span>Customize hotkey</span>
        </button>
        <button class="quick-row" onclick={() => onnavigate("history")}>
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
            <circle cx="8" cy="8" r="6" stroke="currentColor" stroke-width="1.3" />
            <path d="M8 5V8L10 9.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
          </svg>
          <span>Browse history</span>
        </button>
        <button class="quick-row" onclick={() => onnavigate("keys")}>
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
            <circle cx="5" cy="11" r="3" stroke="currentColor" stroke-width="1.3" />
            <path d="M7 9L13 3M11 5L13 7M10 6L12 8" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
          </svg>
          <span>Manage API keys</span>
        </button>
      </div>
    </section>
  </div>
{/if}

<style>
  .lede {
    margin: 0 0 20px;
    color: var(--fg-2);
    font-size: 13px;
  }
  .loading {
    padding: 48px 24px;
    text-align: center;
    color: var(--fg-3);
    font-size: 13px;
  }

  /* Stat tiles */
  .tiles {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 10px;
    margin-bottom: 16px;
  }
  .tile {
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-lg);
    padding: 14px 14px 0;
    box-shadow: var(--inner-top);
    overflow: hidden;
  }
  .tile-label {
    font-size: 11px;
    color: var(--fg-2);
    text-transform: uppercase;
    letter-spacing: 0.06em;
    font-weight: 600;
  }
  .tile-value {
    font-size: 22px;
    font-weight: 600;
    margin-top: 6px;
    font-family: var(--font-display);
    letter-spacing: -0.02em;
    color: var(--fg-0);
  }
  .tile-sub {
    font-size: 11px;
    color: var(--fg-3);
    margin-top: 2px;
    line-height: 1.3;
  }
  .tile-bar {
    height: 3px;
    margin: 12px -14px 0;
    opacity: 0.6;
  }
  .tile-bar.violet {
    background: linear-gradient(90deg, var(--accent-violet), transparent);
  }
  .tile-bar.cyan {
    background: linear-gradient(90deg, var(--accent-cyan), transparent);
  }
  .tile-bar.mint {
    background: linear-gradient(90deg, var(--accent-mint), transparent);
  }
  .tile-bar.pink {
    background: linear-gradient(90deg, var(--accent-pink), transparent);
  }

  /* Cards */
  .card {
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-lg);
    padding: 16px 18px;
    box-shadow: var(--inner-top);
  }
  .card-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
    margin-bottom: 14px;
  }
  .card-title {
    font-size: 14px;
    font-weight: 600;
    color: var(--fg-0);
    letter-spacing: -0.01em;
  }
  .card-sub {
    font-size: 11px;
    color: var(--fg-2);
    margin-top: 2px;
  }
  .link-btn {
    background: none;
    border: none;
    color: var(--fg-2);
    font-family: inherit;
    font-size: 11px;
    cursor: pointer;
    padding: 0;
  }
  .link-btn:hover { color: var(--fg-0); }

  /* Activity chart */
  .chart-card { margin-bottom: 12px; }
  .chart {
    display: flex;
    align-items: flex-end;
    gap: 6px;
    height: 100px;
    padding: 0 4px;
  }
  .day {
    flex: 1;
    height: 100%;
    display: flex;
    align-items: flex-end;
  }
  .bar {
    width: 100%;
    background: linear-gradient(180deg, oklch(0.50 0.15 280), oklch(0.36 0.10 280));
    border-radius: 3px;
    opacity: 0.7;
    transition: opacity 160ms;
  }
  .bar.today {
    background: var(--grad-primary);
    box-shadow: 0 0 12px oklch(0.68 0.20 295 / 0.5);
    opacity: 1;
  }
  .bar.empty {
    background: var(--bg-3);
    opacity: 0.5;
  }
  .day:hover .bar { opacity: 1; }
  .chart-axis {
    display: flex;
    justify-content: space-between;
    margin-top: 8px;
    font-size: 10px;
    color: var(--fg-3);
  }

  /* Grid for recent + quick */
  .grid {
    display: grid;
    grid-template-columns: 1.5fr 1fr;
    gap: 12px;
    margin-top: 12px;
  }

  .recent {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .recent-row {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 0;
    border-top: 1px solid var(--line-1);
  }
  .recent-row:first-child { border-top: none; padding-top: 0; }
  .recent-time {
    font-size: 10px;
    color: var(--fg-3);
    width: 36px;
    flex-shrink: 0;
  }
  .recent-text {
    flex: 1;
    min-width: 0;
    font-size: 12.5px;
    color: var(--fg-1);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .recent-cost {
    font-size: 11px;
    color: var(--fg-2);
    flex-shrink: 0;
  }
  .empty {
    padding: 16px 0;
    text-align: center;
    color: var(--fg-3);
    font-size: 12px;
  }
  .badge {
    display: inline-flex;
    font-size: 11px;
    font-weight: 500;
    padding: 2px 8px;
    border-radius: var(--r-pill);
    background: oklch(1 0 0 / 0.06);
    color: var(--fg-1);
    flex-shrink: 0;
    max-width: 96px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .badge.accent {
    background: oklch(0.68 0.20 295 / 0.18);
    color: oklch(0.82 0.20 295);
  }

  /* Quick actions */
  .quick {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .quick-row {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 10px;
    background: transparent;
    border: 1px solid var(--line-1);
    border-radius: var(--r-md);
    color: var(--fg-1);
    font-family: inherit;
    font-size: 12.5px;
    text-align: left;
    cursor: pointer;
    transition: all 140ms var(--ease-out);
  }
  .quick-row:hover {
    background: var(--bg-3);
    color: var(--fg-0);
    border-color: var(--line-2);
  }
  .quick-row svg { color: var(--fg-2); }
  .quick-row:hover svg { color: var(--accent-violet); }
</style>
