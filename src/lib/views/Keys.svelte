<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "$lib/api";

  let openai = $state("");
  let openrouter = $state("");
  let mistral = $state("");
  let status = $state("");
  let initialOpenai = $state("");
  let initialOpenrouter = $state("");
  let initialMistral = $state("");

  onMount(async () => {
    openai = (await api.getApiKey("openai_api_key")) ?? "";
    openrouter = (await api.getApiKey("openrouter_api_key")) ?? "";
    mistral = (await api.getApiKey("mistral_api_key")) ?? "";
    initialOpenai = openai;
    initialOpenrouter = openrouter;
    initialMistral = mistral;
  });

  async function save() {
    await api.setApiKey("openai_api_key", openai);
    await api.setApiKey("openrouter_api_key", openrouter);
    await api.setApiKey("mistral_api_key", mistral);
    initialOpenai = openai;
    initialOpenrouter = openrouter;
    initialMistral = mistral;
    status = "Saved.";
    setTimeout(() => (status = ""), 1500);
  }

  const dirty = $derived(
    openai !== initialOpenai || openrouter !== initialOpenrouter || mistral !== initialMistral
  );
</script>

<p class="lede">
  Stored encrypted in your Windows Credential Manager. Audio and prompts are sent
  directly to the provider you choose — Murmel has no servers in between.
</p>

<section class="card">
  <header class="card-row">
    <div class="meta">
      <div class="title-row">
        <span class="provider">OpenAI</span>
        {#if openai}
          <span class="badge success">Connected</span>
        {:else}
          <span class="badge">Not connected</span>
        {/if}
      </div>
      <div class="desc">Required — Murmel uses this for transcription with OpenAI models, read-aloud, and (without OpenRouter) for refinement.</div>
      <div class="link-row">
        <span>Get your key at</span>
        <a href="https://platform.openai.com/api-keys" target="_blank" rel="noreferrer">
          platform.openai.com/api-keys
          <svg width="11" height="11" viewBox="0 0 16 16" fill="none" aria-hidden="true">
            <path d="M6 3H3V13H13V10M9 3H13V7M13 3L7 9" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
          </svg>
        </a>
      </div>
    </div>
  </header>
  <div class="key-row">
    <input
      class="input"
      type="password"
      bind:value={openai}
      placeholder="sk-…"
      autocomplete="off"
      spellcheck="false"
    />
  </div>
</section>

<section class="card">
  <header class="card-row">
    <div class="meta">
      <div class="title-row">
        <span class="provider">OpenRouter</span>
        {#if openrouter}
          <span class="badge success">Connected</span>
        {:else}
          <span class="badge">Optional</span>
        {/if}
      </div>
      <div class="desc">Optional — gives access to Claude, Gemini, and other models for the refine step.</div>
      <div class="link-row">
        <span>Get your key at</span>
        <a href="https://openrouter.ai/keys" target="_blank" rel="noreferrer">
          openrouter.ai/keys
          <svg width="11" height="11" viewBox="0 0 16 16" fill="none" aria-hidden="true">
            <path d="M6 3H3V13H13V10M9 3H13V7M13 3L7 9" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
          </svg>
        </a>
      </div>
    </div>
  </header>
  <div class="key-row">
    <input
      class="input"
      type="password"
      bind:value={openrouter}
      placeholder="sk-or-…"
      autocomplete="off"
      spellcheck="false"
    />
  </div>
</section>

<section class="card">
  <header class="card-row">
    <div class="meta">
      <div class="title-row">
        <span class="provider">Mistral</span>
        {#if mistral}
          <span class="badge success">Connected</span>
        {:else}
          <span class="badge">Optional</span>
        {/if}
      </div>
      <div class="desc">Optional — needed for the Voxtral speech-to-text models (pick them under General → Models).</div>
      <div class="link-row">
        <span>Get your key at</span>
        <a href="https://console.mistral.ai/api-keys" target="_blank" rel="noreferrer">
          console.mistral.ai/api-keys
          <svg width="11" height="11" viewBox="0 0 16 16" fill="none" aria-hidden="true">
            <path d="M6 3H3V13H13V10M9 3H13V7M13 3L7 9" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
          </svg>
        </a>
      </div>
    </div>
  </header>
  <div class="key-row">
    <input
      class="input"
      type="password"
      bind:value={mistral}
      placeholder="Mistral API key"
      autocomplete="off"
      spellcheck="false"
    />
  </div>
</section>

<div class="actions">
  <button class="btn primary" disabled={!dirty} onclick={save}>Save changes</button>
  <span class="status">{status}</span>
</div>

<aside class="callout">
  <div class="callout-icon" aria-hidden="true">
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
      <circle cx="8" cy="8" r="6" stroke="currentColor" stroke-width="1.3" />
      <path d="M8 7V11M8 5V5.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
    </svg>
  </div>
  <div>
    <div class="callout-title">Your data stays yours</div>
    <div class="callout-body">
      Audio goes from your machine straight to the provider. Transcripts are stored locally
      in <code>%APPDATA%\murmel\history.db</code> and never sync anywhere.
    </div>
  </div>
</aside>

<style>
  .lede {
    margin: 0 0 20px;
    color: var(--fg-2);
    font-size: 13px;
    max-width: 560px;
  }

  .card {
    margin-bottom: 12px;
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-lg);
    padding: 18px 20px;
    box-shadow: var(--inner-top);
  }
  .card-row { display: flex; }
  .meta { flex: 1; min-width: 0; }
  .title-row {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 6px;
  }
  .provider {
    font-size: 14px;
    font-weight: 600;
    color: var(--fg-0);
    letter-spacing: -0.01em;
  }
  .desc {
    font-size: 12.5px;
    color: var(--fg-2);
    line-height: 1.5;
  }
  .link-row {
    margin-top: 8px;
    font-size: 11px;
    color: var(--fg-3);
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .link-row a {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    color: var(--accent-cyan);
    text-decoration: none;
    margin-left: 2px;
  }
  .link-row a:hover { text-decoration: underline; }

  .key-row {
    margin-top: 14px;
  }
  .input {
    width: 100%;
    background: var(--bg-0);
    color: var(--fg-0);
    border: 1px solid var(--line-2);
    border-radius: var(--r-md);
    padding: 0 12px;
    height: 36px;
    font-size: 13px;
    font-family: var(--font-mono);
    letter-spacing: 0.02em;
    outline: none;
    transition: border-color 160ms, box-shadow 160ms;
  }
  .input:focus {
    border-color: var(--accent-violet);
    box-shadow: 0 0 0 3px oklch(0.68 0.20 295 / 0.18);
  }

  /* Badges */
  .badge {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 11px;
    font-weight: 500;
    padding: 2px 8px;
    border-radius: var(--r-pill);
    background: oklch(1 0 0 / 0.08);
    color: var(--fg-1);
    letter-spacing: -0.005em;
  }
  .badge.success {
    background: oklch(0.78 0.16 155 / 0.18);
    color: oklch(0.85 0.18 155);
  }

  /* Actions */
  .actions {
    display: flex;
    align-items: center;
    gap: 10px;
    margin: 20px 0;
  }
  .btn {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    padding: 8px 16px;
    border-radius: var(--r-md);
    border: 1px solid transparent;
    font-family: inherit;
    font-size: 13px;
    font-weight: 500;
    letter-spacing: -0.005em;
    cursor: pointer;
    transition: all 160ms var(--ease-out);
  }
  .btn.primary {
    background: var(--grad-primary);
    color: oklch(0.16 0 0);
    font-weight: 600;
    box-shadow:
      inset 0 1px 0 oklch(1 0 0 / 0.1),
      0 4px 12px oklch(0.68 0.20 295 / 0.3);
  }
  .btn.primary:hover:not(:disabled) {
    box-shadow:
      inset 0 1px 0 oklch(1 0 0 / 0.15),
      0 6px 16px oklch(0.68 0.20 295 / 0.4);
    transform: translateY(-1px);
  }
  .btn.primary:disabled {
    opacity: 0.4;
    cursor: not-allowed;
    box-shadow: none;
  }
  .status {
    font-size: 12px;
    color: var(--success);
  }

  /* Privacy callout — amber-tinted */
  .callout {
    display: flex;
    gap: 12px;
    align-items: flex-start;
    padding: 14px 16px;
    background: oklch(0.78 0.16 80 / 0.06);
    border: 1px solid oklch(0.78 0.16 80 / 0.22);
    border-radius: var(--r-lg);
  }
  .callout-icon {
    color: var(--warning);
    flex-shrink: 0;
    margin-top: 1px;
  }
  .callout-title {
    font-size: 13px;
    font-weight: 600;
    color: var(--fg-0);
    margin-bottom: 4px;
  }
  .callout-body {
    font-size: 12px;
    color: var(--fg-1);
    line-height: 1.5;
  }
  .callout-body code {
    font-family: var(--font-mono);
    font-size: 11px;
    background: var(--bg-3);
    padding: 1px 5px;
    border-radius: var(--r-xs);
  }
</style>
