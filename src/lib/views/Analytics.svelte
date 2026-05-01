<script lang="ts">
  import { onMount } from "svelte";
  import { api, type HistoryEntry } from "$lib/api";

  let entries = $state<HistoryEntry[]>([]);
  let loaded = $state(false);

  onMount(async () => {
    entries = await api.getHistory();
    loaded = true;
  });

  function startOfLocalDay(d: Date): Date {
    return new Date(d.getFullYear(), d.getMonth(), d.getDate());
  }
  function startOfMonth(d: Date): Date {
    return new Date(d.getFullYear(), d.getMonth(), 1);
  }
  function endOfMonth(d: Date): Date {
    return new Date(d.getFullYear(), d.getMonth() + 1, 0);
  }
  function entryTotal(e: HistoryEntry): number {
    return e.stt_cost_usd + (e.refine_cost_usd ?? 0);
  }

  const now = new Date();
  const monthStartUnix = $derived(startOfMonth(now).getTime() / 1000);
  const lastMonthEndUnix = $derived(monthStartUnix - 1);
  const lastMonthStartUnix = $derived(
    startOfMonth(new Date(now.getFullYear(), now.getMonth() - 1, 1)).getTime() / 1000
  );

  const monthEntries = $derived(entries.filter((e) => e.timestamp >= monthStartUnix));
  const lastMonthEntries = $derived(
    entries.filter(
      (e) => e.timestamp >= lastMonthStartUnix && e.timestamp <= lastMonthEndUnix
    )
  );

  const monthCost = $derived(
    monthEntries.reduce((acc, e) => acc + entryTotal(e), 0)
  );
  const lastMonthCost = $derived(
    lastMonthEntries.reduce((acc, e) => acc + entryTotal(e), 0)
  );

  // Forecast: month-to-date / days-elapsed * total-days-in-month. Works as
  // soon as you've been recording for at least one day.
  const forecast = $derived.by(() => {
    const day = now.getDate();
    const total = endOfMonth(now).getDate();
    if (day < 1 || monthCost <= 0) return 0;
    return (monthCost / day) * total;
  });

  const monthVsLast = $derived.by(() => {
    if (lastMonthCost === 0) return null;
    return (monthCost - lastMonthCost) / lastMonthCost;
  });

  // 30-day daily-cost series, oldest first.
  type DayStat = { date: Date; cost: number; count: number };
  const days30 = $derived.by<DayStat[]>(() => {
    const today = startOfLocalDay(now);
    const days: DayStat[] = [];
    for (let i = 29; i >= 0; i--) {
      const d = new Date(today);
      d.setDate(today.getDate() - i);
      days.push({ date: d, cost: 0, count: 0 });
    }
    for (const e of entries) {
      const d = startOfLocalDay(new Date(e.timestamp * 1000));
      const idx = days.findIndex((x) => x.date.getTime() === d.getTime());
      if (idx >= 0) {
        days[idx].cost += entryTotal(e);
        days[idx].count++;
      }
    }
    return days;
  });
  const days30MaxCost = $derived(Math.max(0.0001, ...days30.map((d) => d.cost)));

  // By-model: aggregate STT and Refine costs separately so e.g. switching
  // refine providers shows clearly. Keyed by `${role}:${name}`.
  type ModelRow = { key: string; role: "STT" | "Refine"; name: string; cost: number };
  const byModel = $derived.by<ModelRow[]>(() => {
    const map = new Map<string, ModelRow>();
    const bump = (role: "STT" | "Refine", name: string | null, cost: number) => {
      if (!name || cost <= 0) return;
      const key = `${role}:${name}`;
      const cur = map.get(key);
      if (cur) cur.cost += cost;
      else map.set(key, { key, role, name, cost });
    };
    for (const e of monthEntries) {
      bump("STT", e.stt_model, e.stt_cost_usd);
      bump("Refine", e.refine_model, e.refine_cost_usd ?? 0);
    }
    return Array.from(map.values()).sort((a, b) => b.cost - a.cost);
  });
  const byModelMax = $derived(Math.max(0.0001, ...byModel.map((m) => m.cost)));

  type PresetRow = { name: string; cost: number; count: number };
  const byPreset = $derived.by<PresetRow[]>(() => {
    const map = new Map<string, PresetRow>();
    for (const e of monthEntries) {
      const name = e.preset_name ?? "—";
      const cur = map.get(name);
      if (cur) {
        cur.cost += entryTotal(e);
        cur.count++;
      } else {
        map.set(name, { name, cost: entryTotal(e), count: 1 });
      }
    }
    return Array.from(map.values()).sort((a, b) => b.cost - a.cost);
  });
  const byPresetMax = $derived(Math.max(0.0001, ...byPreset.map((m) => m.cost)));

  function formatCost(usd: number): string {
    if (usd === 0) return "$0";
    if (usd < 0.001) return "<$0.001";
    if (usd < 1) return `$${usd.toFixed(3)}`;
    return `$${usd.toFixed(2)}`;
  }
  function dayLabel(d: Date): string {
    return d.toLocaleDateString(undefined, { month: "short", day: "numeric" });
  }
  function monthLabel(d: Date): string {
    return d.toLocaleDateString(undefined, { month: "long", year: "numeric" });
  }
  function pct(v: number): string {
    const sign = v >= 0 ? "↑" : "↓";
    return `${sign} ${Math.abs(v * 100).toFixed(1)}%`;
  }
</script>

{#if !loaded}
  <div class="loading">Loading…</div>
{:else}
  <header class="head">
    <p class="lede">{monthLabel(now)} usage and forecast.</p>
    {#if entries.length === 200}
      <span class="warn-chip" title="History keeps the most recent 200 dictations only — older months may appear lower than they actually were.">
        ⚠ 200-entry window
      </span>
    {/if}
  </header>

  <!-- Top tiles: month-to-date + forecast + last month -->
  <div class="tiles">
    <div class="tile">
      <div class="tile-label">Month-to-date</div>
      <div class="tile-value tabular">{formatCost(monthCost)}</div>
      {#if monthVsLast !== null}
        <div class="tile-sub">
          <span class="delta" class:up={monthVsLast > 0} class:down={monthVsLast < 0}>
            {pct(monthVsLast)}
          </span>
          vs. last month
        </div>
      {:else}
        <div class="tile-sub">{monthEntries.length} session{monthEntries.length === 1 ? "" : "s"}</div>
      {/if}
    </div>
    <div class="tile">
      <div class="tile-label">Forecast</div>
      <div class="tile-value tabular">{formatCost(forecast)}</div>
      <div class="tile-sub">by end of month at current rate</div>
    </div>
    <div class="tile">
      <div class="tile-label">Last month</div>
      <div class="tile-value tabular">{formatCost(lastMonthCost)}</div>
      <div class="tile-sub">{lastMonthEntries.length} session{lastMonthEntries.length === 1 ? "" : "s"}</div>
    </div>
  </div>

  <!-- 30-day spend chart -->
  <section class="card">
    <header class="card-head">
      <div>
        <div class="card-title">Daily spend</div>
        <div class="card-sub">Last 30 days · all providers combined</div>
      </div>
    </header>
    {#if days30MaxCost <= 0.0001}
      <div class="empty">No spend in the last 30 days.</div>
    {:else}
      <div class="chart">
        {#each days30 as d, i (d.date.getTime())}
          {@const isToday = i === days30.length - 1}
          {@const h = d.cost > 0 ? Math.max(6, (d.cost / days30MaxCost) * 100) : 3}
          <div
            class="day"
            title="{dayLabel(d.date)} · {formatCost(d.cost)} · {d.count} session{d.count === 1 ? "" : "s"}"
          >
            <div
              class="bar"
              class:today={isToday}
              class:empty={d.cost === 0}
              style="height: {h}%"
            ></div>
          </div>
        {/each}
      </div>
      <div class="chart-axis mono">
        <span>{dayLabel(days30[0].date)}</span>
        <span>{dayLabel(days30[days30.length - 1].date)}</span>
      </div>
    {/if}
  </section>

  <!-- By-model breakdown -->
  <section class="card">
    <header class="card-head">
      <div>
        <div class="card-title">By model</div>
        <div class="card-sub">{monthLabel(now)} · STT and refine spend per model</div>
      </div>
    </header>
    {#if byModel.length === 0}
      <div class="empty">No model spend yet this month.</div>
    {:else}
      <ul class="rows">
        {#each byModel as m (m.key)}
          <li class="row">
            <span class="role-chip" class:refine={m.role === "Refine"}>{m.role}</span>
            <span class="row-name mono">{m.name}</span>
            <div class="row-bar-wrap">
              <div
                class="row-bar"
                class:refine={m.role === "Refine"}
                style="width: {(m.cost / byModelMax) * 100}%"
              ></div>
            </div>
            <span class="row-cost tabular">{formatCost(m.cost)}</span>
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <!-- By-preset breakdown -->
  <section class="card">
    <header class="card-head">
      <div>
        <div class="card-title">By preset</div>
        <div class="card-sub">{monthLabel(now)} · spend grouped by the preset that was active</div>
      </div>
    </header>
    {#if byPreset.length === 0}
      <div class="empty">No preset spend yet this month.</div>
    {:else}
      <ul class="rows">
        {#each byPreset as p (p.name)}
          <li class="row">
            <span class="preset-dot"></span>
            <span class="row-name">{p.name}</span>
            <span class="row-count">{p.count}×</span>
            <div class="row-bar-wrap">
              <div class="row-bar" style="width: {(p.cost / byPresetMax) * 100}%"></div>
            </div>
            <span class="row-cost tabular">{formatCost(p.cost)}</span>
          </li>
        {/each}
      </ul>
    {/if}
  </section>
{/if}

<style>
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    margin-bottom: 20px;
  }
  .lede {
    margin: 0;
    color: var(--fg-2);
    font-size: 13px;
  }
  .warn-chip {
    font-size: 11px;
    padding: 3px 9px;
    border-radius: var(--r-pill);
    background: oklch(0.82 0.16 80 / 0.18);
    color: oklch(0.88 0.16 80);
    cursor: help;
    flex-shrink: 0;
  }
  .loading {
    padding: 48px 24px;
    text-align: center;
    color: var(--fg-3);
    font-size: 13px;
  }

  /* Tiles */
  .tiles {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 10px;
    margin-bottom: 16px;
  }
  .tile {
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-lg);
    padding: 14px;
    box-shadow: var(--inner-top);
  }
  .tile-label {
    font-size: 11px;
    color: var(--fg-2);
    text-transform: uppercase;
    letter-spacing: 0.06em;
    font-weight: 600;
  }
  .tile-value {
    font-size: 26px;
    font-weight: 600;
    margin-top: 6px;
    font-family: var(--font-display);
    letter-spacing: -0.02em;
    color: var(--fg-0);
  }
  .tile-sub {
    font-size: 11px;
    color: var(--fg-3);
    margin-top: 4px;
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .delta {
    font-weight: 500;
    padding: 1px 6px;
    border-radius: var(--r-pill);
    font-size: 10.5px;
    background: oklch(1 0 0 / 0.06);
    color: var(--fg-1);
  }
  .delta.up {
    background: oklch(0.70 0.22 25 / 0.18);
    color: oklch(0.82 0.22 25);
  }
  .delta.down {
    background: oklch(0.78 0.16 155 / 0.18);
    color: oklch(0.85 0.18 155);
  }

  /* Cards */
  .card {
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-lg);
    padding: 16px 18px;
    box-shadow: var(--inner-top);
    margin-bottom: 12px;
  }
  .card-head {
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
  .empty {
    padding: 14px 0;
    color: var(--fg-3);
    font-size: 12.5px;
    text-align: center;
  }

  /* Daily spend chart */
  .chart {
    display: flex;
    align-items: flex-end;
    gap: 3px;
    height: 90px;
    padding: 0 2px;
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
    border-radius: 2px;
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

  /* Breakdown rows */
  .rows {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .row {
    display: grid;
    grid-template-columns: auto auto auto 1fr auto;
    align-items: center;
    gap: 10px;
    padding: 6px 4px;
    border-radius: var(--r-sm);
    font-size: 12px;
  }
  .row:hover { background: oklch(1 0 0 / 0.02); }
  .row-name {
    color: var(--fg-1);
    font-size: 12px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .row-name.mono { font-family: var(--font-mono); font-size: 11.5px; }
  .row-count {
    font-size: 11px;
    color: var(--fg-3);
    font-variant-numeric: tabular-nums;
  }
  .role-chip {
    font-size: 10px;
    padding: 2px 7px;
    border-radius: var(--r-pill);
    background: oklch(0.78 0.14 210 / 0.18);
    color: oklch(0.85 0.14 210);
    font-weight: 500;
    letter-spacing: 0.02em;
  }
  .role-chip.refine {
    background: oklch(0.68 0.20 295 / 0.18);
    color: oklch(0.82 0.20 295);
  }
  .preset-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--grad-primary);
  }
  .row-bar-wrap {
    height: 6px;
    background: oklch(1 0 0 / 0.05);
    border-radius: var(--r-pill);
    overflow: hidden;
    min-width: 60px;
  }
  .row-bar {
    height: 100%;
    background: linear-gradient(90deg, var(--accent-cyan), oklch(0.55 0.18 230));
    border-radius: var(--r-pill);
    transition: width 240ms var(--ease-out);
  }
  .row-bar.refine {
    background: linear-gradient(90deg, var(--accent-violet), oklch(0.62 0.20 280));
  }
  .row-cost {
    font-size: 12px;
    color: var(--fg-1);
    font-variant-numeric: tabular-nums;
    min-width: 60px;
    text-align: right;
  }
</style>
