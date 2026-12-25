<script lang="ts">
  import { onDestroy, onMount } from "svelte";
  import { api, type Settings, type AppRule } from "$lib/api";

  let { settings = $bindable(), onchange }: { settings: Settings; onchange: () => void } = $props();

  let pickCountdown = $state<Record<string, number>>({});
  let currentExe = $state<string | null>(null);
  let pollHandle: ReturnType<typeof setInterval> | null = null;

  onMount(() => {
    const tick = async () => {
      try {
        currentExe = await api.foregroundExe();
      } catch {
        currentExe = null;
      }
    };
    tick();
    pollHandle = setInterval(tick, 500);
  });

  onDestroy(() => {
    if (pollHandle !== null) clearInterval(pollHandle);
  });

  function ruleMatchesCurrent(rule: AppRule): boolean {
    if (rule.is_default) return false;
    const want = (rule.exe ?? "").trim().toLowerCase();
    const got = (currentExe ?? "").toLowerCase();
    return !!want && !!got && want === got;
  }

  let activeRule = $derived(
    settings.app_rules.rules.find((r) => ruleMatchesCurrent(r)) ?? null,
  );

  function add() {
    const r: AppRule = {
      id: crypto.randomUUID(),
      name: "New rule",
      exe: "",
      glossary: "",
      language: null,
      is_default: false,
    };
    settings.app_rules.rules = [...settings.app_rules.rules, r];
    onchange();
  }

  function remove(id: string) {
    settings.app_rules.rules = settings.app_rules.rules.filter((r) => r.id !== id);
    onchange();
  }

  function setMode(rule: AppRule, mode: "default" | "exe") {
    if (mode === "default") {
      for (const r of settings.app_rules.rules) r.is_default = r.id === rule.id;
      rule.exe = null;
    } else {
      rule.is_default = false;
      if (rule.exe === null) rule.exe = "";
    }
    onchange();
  }

  async function pickExe(rule: AppRule) {
    let remaining = 3;
    pickCountdown[rule.id] = remaining;
    const tick = setInterval(() => {
      remaining -= 1;
      if (remaining <= 0) {
        clearInterval(tick);
        pickCountdown[rule.id] = 0;
      } else {
        pickCountdown[rule.id] = remaining;
      }
    }, 1000);
    await new Promise((r) => setTimeout(r, 3000));
    clearInterval(tick);
    delete pickCountdown[rule.id];
    pickCountdown = { ...pickCountdown };
    const exe = await api.foregroundExe();
    if (exe) {
      rule.exe = exe;
      onchange();
    }
  }

  function isDuplicateExe(rule: AppRule): boolean {
    if (rule.is_default) return false;
    const target = (rule.exe ?? "").trim().toLowerCase();
    if (!target) return false;
    return settings.app_rules.rules.some(
      (r) =>
        r.id !== rule.id &&
        !r.is_default &&
        (r.exe ?? "").trim().toLowerCase() === target,
    );
  }
</script>

<header class="head">
  <p class="lede">
    App rules auto-apply a Whisper glossary and language when the matching app is in focus.
    Whisper recognises terms better when the glossary is written as a natural sentence
    (e.g. <em>"Häufig erwähnte Namen sind Tom Schöninger und Anna Müller."</em>).
    The active preset is unaffected.
  </p>
  <button class="btn primary" onclick={add}>
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true">
      <path d="M8 3V13M3 8H13" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" />
    </svg>
    Add rule
  </button>
</header>

<div class="focus-banner">
  <span class="focus-dot"></span>
  {#if currentExe}
    Currently focused: <code>{currentExe}</code>
    {#if activeRule}
      → matches rule <strong>{activeRule.name}</strong>
    {:else}
      → no rule matches (Default rule applies if set)
    {/if}
  {:else}
    Currently focused: <em>Murmel itself or none</em> — switch to another window to see live matching.
  {/if}
</div>

{#if settings.app_rules.rules.length === 0}
  <div class="empty">No rules yet — add one to bias Whisper for a specific app.</div>
{:else}
  <div class="grid">
    {#each settings.app_rules.rules as rule (rule.id)}
      {@const dupe = isDuplicateExe(rule)}
      {@const matches = ruleMatchesCurrent(rule)}
      <article class="rule" class:default={rule.is_default} class:matching={matches}>
        <header class="rule-head">
          <input
            class="name-input"
            bind:value={rule.name}
            onchange={onchange}
            placeholder="Rule name"
          />
          <div class="head-actions">
            {#if matches}
              <span class="match-badge">● focused now</span>
            {/if}
            {#if rule.is_default}
              <span class="default-badge">★ Default</span>
            {/if}
            <button
              class="icon-btn danger"
              title="Delete rule"
              aria-label="Delete rule"
              onclick={() => remove(rule.id)}
            >
              <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
                <path d="M2.5 4H13.5M6 4V2.5C6 2.2 6.2 2 6.5 2H9.5C9.8 2 10 2.2 10 2.5V4M3.5 4L4 13C4 13.5 4.5 14 5 14H11C11.5 14 12 13.5 12 13L12.5 4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
              </svg>
            </button>
          </div>
        </header>

        <div class="match-row">
          <label class="radio">
            <input
              type="radio"
              name={`mode-${rule.id}`}
              checked={rule.is_default}
              onchange={() => setMode(rule, "default")}
            />
            <span>Default rule</span>
          </label>
          <label class="radio">
            <input
              type="radio"
              name={`mode-${rule.id}`}
              checked={!rule.is_default}
              onchange={() => setMode(rule, "exe")}
            />
            <span>Match by .exe</span>
          </label>
        </div>

        {#if !rule.is_default}
          <div class="exe-row">
            <input
              class="text-input"
              bind:value={rule.exe}
              onchange={onchange}
              placeholder="e.g. Code.exe"
              class:error={dupe}
            />
            <button class="chip" onclick={() => pickExe(rule)} disabled={pickCountdown[rule.id] !== undefined}>
              {#if pickCountdown[rule.id] !== undefined}
                Reading in {pickCountdown[rule.id]}…
              {:else}
                Pick from focused window (3s)
              {/if}
            </button>
          </div>
          {#if dupe}
            <div class="error-line">Another rule already matches this .exe.</div>
          {/if}
        {/if}

        <label class="field">
          <span class="field-label">Glossary <span class="field-hint">— sent as Whisper's prompt to bias recognition; Voxtral models get its comma-separated terms</span></span>
          <textarea
            rows="4"
            bind:value={rule.glossary}
            onchange={onchange}
            placeholder="Häufig erwähnte Namen sind Tom Schöninger und Anna Müller. Wir sprechen oft über Sollumz, CodeX und .ydr-Dateien."
          ></textarea>
        </label>

        <label class="field language-field">
          <span class="field-label">Language</span>
          <select class="select" bind:value={rule.language} onchange={onchange}>
            <option value={null}>(use default — falls back to General language)</option>
            <option value="auto">Auto-detect</option>
            <option value="de">Deutsch</option>
            <option value="en">English</option>
          </select>
        </label>
      </article>
    {/each}
  </div>
{/if}

<style>
  .head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 16px;
    margin-bottom: 20px;
  }
  .lede {
    margin: 0;
    color: var(--fg-2);
    font-size: 13px;
    max-width: 560px;
    line-height: 1.5;
  }
  .lede em {
    color: var(--fg-1);
    font-style: italic;
  }

  .btn {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    padding: 8px 14px;
    border-radius: var(--r-md);
    border: 1px solid transparent;
    font-family: inherit;
    font-size: 13px;
    font-weight: 500;
    cursor: pointer;
    transition: all 160ms var(--ease-out);
    flex-shrink: 0;
    letter-spacing: -0.005em;
  }
  .btn.primary {
    background: var(--grad-primary);
    color: oklch(0.16 0 0);
    font-weight: 600;
    box-shadow:
      inset 0 1px 0 oklch(1 0 0 / 0.1),
      0 4px 12px oklch(0.68 0.20 295 / 0.3);
  }
  .btn.primary:hover {
    transform: translateY(-1px);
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

  .grid {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .rule {
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-lg);
    padding: 16px 18px;
    box-shadow: var(--inner-top);
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .rule.default {
    border-color: oklch(0.78 0.16 80 / 0.45);
    box-shadow:
      var(--inner-top),
      0 0 0 1px oklch(0.78 0.16 80 / 0.25);
  }

  .rule-head {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .name-input {
    flex: 1;
    min-width: 0;
    background: transparent;
    border: 1px solid transparent;
    border-radius: var(--r-sm);
    padding: 6px 8px;
    color: var(--fg-0);
    font-size: 15px;
    font-weight: 600;
    font-family: inherit;
    letter-spacing: -0.01em;
    outline: none;
    transition: background 160ms, border-color 160ms;
  }
  .name-input:hover { background: oklch(1 0 0 / 0.03); }
  .name-input:focus {
    background: var(--bg-0);
    border-color: var(--accent-violet);
    box-shadow: 0 0 0 3px oklch(0.68 0.20 295 / 0.18);
  }

  .head-actions {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-shrink: 0;
  }

  .default-badge {
    font-size: 11px;
    font-weight: 500;
    padding: 4px 9px;
    border-radius: var(--r-pill);
    background: oklch(0.78 0.16 80 / 0.18);
    color: oklch(0.85 0.18 80);
  }

  .icon-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 28px;
    height: 28px;
    background: transparent;
    border: 1px solid transparent;
    border-radius: var(--r-sm);
    color: var(--fg-2);
    cursor: pointer;
    transition: all 160ms var(--ease-out);
  }
  .icon-btn:hover { background: var(--bg-3); color: var(--fg-0); }
  .icon-btn.danger:hover {
    background: oklch(0.70 0.22 25 / 0.15);
    color: var(--danger);
    border-color: oklch(0.70 0.22 25 / 0.4);
  }

  .match-row {
    display: flex;
    gap: 16px;
    align-items: center;
  }
  .radio {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--fg-1);
    font-size: 12.5px;
    cursor: pointer;
  }
  .radio input { accent-color: var(--accent-violet); }

  .exe-row {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
  }

  .text-input {
    background: var(--bg-0);
    color: var(--fg-0);
    border: 1px solid var(--line-2);
    border-radius: var(--r-md);
    padding: 0 12px;
    height: 32px;
    font-size: 13px;
    font-family: var(--font-mono);
    outline: none;
    transition: border-color 160ms, box-shadow 160ms;
    flex: 1;
    min-width: 200px;
  }
  .text-input:focus {
    border-color: var(--accent-violet);
    box-shadow: 0 0 0 3px oklch(0.68 0.20 295 / 0.18);
  }
  .text-input.error {
    border-color: var(--danger);
    box-shadow: 0 0 0 3px oklch(0.70 0.22 25 / 0.18);
  }

  .chip {
    background: var(--bg-3);
    color: var(--fg-1);
    border: 1px solid var(--line-2);
    border-radius: var(--r-md);
    padding: 6px 12px;
    font-size: 12px;
    font-family: inherit;
    cursor: pointer;
    transition: all 160ms var(--ease-out);
    flex-shrink: 0;
  }
  .chip:hover:not(:disabled) {
    background: oklch(0.68 0.20 295 / 0.18);
    color: var(--fg-0);
    border-color: oklch(0.68 0.20 295 / 0.4);
  }
  .chip:disabled { opacity: 0.5; cursor: not-allowed; }

  .focus-banner {
    margin-bottom: 16px;
    padding: 10px 14px;
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-md);
    font-size: 12.5px;
    color: var(--fg-1);
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .focus-banner code {
    background: var(--bg-3);
    color: var(--fg-0);
    padding: 1px 6px;
    border-radius: var(--r-sm);
    font-family: var(--font-mono);
    font-size: 12px;
  }
  .focus-banner strong {
    color: var(--fg-0);
    font-weight: 600;
  }
  .focus-banner em { color: var(--fg-3); }
  .focus-dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--accent-violet);
    box-shadow: 0 0 8px var(--accent-violet);
    flex-shrink: 0;
    animation: pulse 1.6s ease-in-out infinite;
  }
  @keyframes pulse {
    0%, 100% { opacity: 1; }
    50% { opacity: 0.4; }
  }

  .match-badge {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 11px;
    font-weight: 500;
    padding: 4px 9px;
    border-radius: var(--r-pill);
    background: oklch(0.78 0.16 155 / 0.18);
    color: oklch(0.85 0.18 155);
  }
  .rule.matching {
    border-color: oklch(0.78 0.16 155 / 0.45);
    box-shadow:
      var(--inner-top),
      0 0 0 1px oklch(0.78 0.16 155 / 0.25);
  }

  .error-line {
    color: var(--danger);
    font-size: 12px;
    margin-top: -4px;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .field-label {
    font-size: 12px;
    color: var(--fg-1);
    font-weight: 500;
    letter-spacing: -0.005em;
  }
  .field-hint {
    color: var(--fg-3);
    font-weight: 400;
  }

  textarea {
    width: 100%;
    background: var(--bg-0);
    color: var(--fg-0);
    border: 1px solid var(--line-2);
    border-radius: var(--r-md);
    padding: 10px 12px;
    font-family: inherit;
    font-size: 12.5px;
    line-height: 1.5;
    resize: vertical;
    outline: none;
    transition: border-color 160ms, box-shadow 160ms;
  }
  textarea:focus {
    border-color: var(--accent-violet);
    box-shadow: 0 0 0 3px oklch(0.68 0.20 295 / 0.18);
  }

  .language-field { max-width: 320px; }
  .select {
    background: var(--bg-0);
    color: var(--fg-0);
    border: 1px solid var(--line-2);
    border-radius: var(--r-md);
    padding: 0 12px;
    height: 32px;
    font-size: 13px;
    font-family: inherit;
    outline: none;
  }
  .select:focus {
    border-color: var(--accent-violet);
    box-shadow: 0 0 0 3px oklch(0.68 0.20 295 / 0.18);
  }
</style>
