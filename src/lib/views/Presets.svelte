<script lang="ts">
  import type { Settings, Preset } from "$lib/api";

  let { settings = $bindable(), onchange }: { settings: Settings; onchange: () => void } = $props();

  function add() {
    const p: Preset = {
      id: crypto.randomUUID(),
      name: "New",
      system_prompt: "",
      model_override: null,
      skip_refine: false,
    };
    settings.presets.presets = [...settings.presets.presets, p];
    onchange();
  }

  function remove(id: string) {
    settings.presets.presets = settings.presets.presets.filter((p) => p.id !== id);
    if (settings.presets.active_id === id) settings.presets.active_id = null;
    onchange();
  }

  function setActive(id: string) {
    settings.presets.active_id = id;
    onchange();
  }
</script>

<header class="head">
  <p class="lede">
    Presets define the system prompt that refines each transcription. The active preset is
    used for every dictation; switch between them from the overlay pill.
  </p>
  <button class="btn primary" onclick={add}>
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true">
      <path d="M8 3V13M3 8H13" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" />
    </svg>
    New preset
  </button>
</header>

{#if settings.presets.presets.length === 0}
  <div class="empty">No presets yet — add one to start refining transcripts.</div>
{:else}
  <div class="grid">
    {#each settings.presets.presets as p (p.id)}
      {@const isActive = settings.presets.active_id === p.id}
      <article class="preset" class:active={isActive}>
        <header class="preset-head">
          <input
            class="name-input"
            bind:value={p.name}
            onchange={onchange}
            placeholder="Preset name"
          />
          <div class="head-actions">
            {#if isActive}
              <span class="active-badge">
                <span class="dot"></span> Active
              </span>
            {:else}
              <button class="chip" onclick={() => setActive(p.id)}>Set active</button>
            {/if}
            <button class="icon-btn danger" title="Delete preset" onclick={() => remove(p.id)} aria-label="Delete preset">
              <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
                <path d="M2.5 4H13.5M6 4V2.5C6 2.2 6.2 2 6.5 2H9.5C9.8 2 10 2.2 10 2.5V4M3.5 4L4 13C4 13.5 4.5 14 5 14H11C11.5 14 12 13.5 12 13L12.5 4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
              </svg>
            </button>
          </div>
        </header>

        <label class="field">
          <span class="field-label">System prompt</span>
          <textarea
            rows="4"
            bind:value={p.system_prompt}
            onchange={onchange}
            placeholder="Sent to the LLM as the system message…"
            disabled={p.skip_refine}
          ></textarea>
        </label>

        <div class="bottom-row">
          <label class="field grow">
            <span class="field-label">Model override <span class="field-hint">— leave blank for default</span></span>
            <input
              class="text-input"
              bind:value={p.model_override}
              onchange={onchange}
              placeholder="(default)"
            />
          </label>
          <label class="raw-toggle">
            <input type="checkbox" bind:checked={p.skip_refine} onchange={onchange} />
            <span class="track"><span class="thumb"></span></span>
            <span class="raw-label">Raw <span class="raw-hint">— skip refine step</span></span>
          </label>
        </div>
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
    max-width: 480px;
    line-height: 1.5;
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
    color: oklch(0.16 0.02 270);
    font-weight: 600;
    box-shadow:
      inset 0 1px 0 oklch(1 0 0 / 0.1),
      0 4px 12px oklch(0.68 0.20 295 / 0.3);
  }
  .btn.primary:hover {
    box-shadow:
      inset 0 1px 0 oklch(1 0 0 / 0.15),
      0 6px 16px oklch(0.68 0.20 295 / 0.4);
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

  .preset {
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-lg);
    padding: 16px 18px;
    box-shadow: var(--inner-top);
    transition: border-color 200ms var(--ease-out), box-shadow 200ms var(--ease-out);
  }
  .preset.active {
    border-color: oklch(0.68 0.20 295 / 0.45);
    box-shadow:
      var(--inner-top),
      0 0 0 1px oklch(0.68 0.20 295 / 0.25),
      0 4px 18px oklch(0.68 0.20 295 / 0.12);
  }

  .preset-head {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 14px;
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

  .chip {
    background: var(--bg-3);
    color: var(--fg-1);
    border: 1px solid var(--line-2);
    border-radius: var(--r-md);
    padding: 5px 10px;
    font-size: 12px;
    font-family: inherit;
    cursor: pointer;
    transition: all 160ms var(--ease-out);
  }
  .chip:hover {
    background: oklch(0.68 0.20 295 / 0.18);
    color: var(--fg-0);
    border-color: oklch(0.68 0.20 295 / 0.4);
  }

  .active-badge {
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
  .active-badge .dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--success);
    box-shadow: 0 0 6px var(--success);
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

  .field {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .field.grow { flex: 1; min-width: 0; }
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
    font-family: var(--font-mono);
    font-size: 12px;
    line-height: 1.5;
    resize: vertical;
    outline: none;
    transition: border-color 160ms, box-shadow 160ms;
  }
  textarea:focus {
    border-color: var(--accent-violet);
    box-shadow: 0 0 0 3px oklch(0.68 0.20 295 / 0.18);
  }
  textarea:disabled {
    opacity: 0.45;
    cursor: not-allowed;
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
    width: 100%;
  }
  .text-input:focus {
    border-color: var(--accent-violet);
    box-shadow: 0 0 0 3px oklch(0.68 0.20 295 / 0.18);
  }

  .bottom-row {
    display: flex;
    align-items: flex-end;
    gap: 16px;
    margin-top: 12px;
  }

  .raw-toggle {
    position: relative;
    display: inline-flex;
    align-items: center;
    gap: 10px;
    cursor: pointer;
    user-select: none;
    padding-bottom: 4px;
    flex-shrink: 0;
  }
  .raw-toggle input {
    position: absolute;
    width: 36px;
    height: 22px;
    opacity: 0;
    margin: 0;
    cursor: pointer;
  }
  .raw-toggle .track {
    position: relative;
    width: 36px;
    height: 22px;
    background: var(--bg-4);
    border: 1px solid var(--line-2);
    border-radius: var(--r-pill);
    flex-shrink: 0;
    transition: background 200ms var(--ease-out), border-color 200ms;
  }
  .raw-toggle .thumb {
    position: absolute;
    top: 2px;
    left: 2px;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: white;
    box-shadow: 0 1px 3px oklch(0 0 0 / 0.4);
    transition: left 180ms var(--ease-spring);
  }
  .raw-toggle input:checked ~ .track {
    background: var(--grad-primary);
    border-color: transparent;
  }
  .raw-toggle input:checked ~ .track .thumb { left: 17px; }
  .raw-label {
    font-size: 13px;
    color: var(--fg-1);
    font-weight: 500;
  }
  .raw-hint {
    color: var(--fg-3);
    font-weight: 400;
    font-size: 12px;
  }
</style>
