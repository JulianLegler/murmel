<script lang="ts">
  import { api } from "$lib/api";

  let { ondone }: { ondone: () => void } = $props();
  let openai = $state("");
  let openrouter = $state("");
  let saving = $state(false);

  async function finish() {
    saving = true;
    await api.setApiKey("openai_api_key", openai);
    if (openrouter) await api.setApiKey("openrouter_api_key", openrouter);
    saving = false;
    ondone();
  }
</script>

<div class="frame">
  <!-- Ambient violet + cyan bloom -->
  <div class="aurora top-left" aria-hidden="true"></div>
  <div class="aurora bottom-right" aria-hidden="true"></div>

  <div class="content">
    <div class="brand">
      <div class="logo" aria-hidden="true">
        <span></span><span></span><span></span>
      </div>
      <span class="wordmark">Whisper</span>
    </div>

    <h1 class="headline">
      Speak. Anywhere.<br />
      <span class="grad">Type at the speed of thought.</span>
    </h1>

    <p class="lede">
      Whisper turns your voice into clean, ready-to-paste text in any Windows app.
      Hold the hotkey, talk, release — your words land where the cursor is.
    </p>

    <section class="card">
      <header class="provider-row">
        <div class="provider-name">OpenAI</div>
        <span class="badge accent">Required</span>
        <a class="link" href="https://platform.openai.com/api-keys" target="_blank" rel="noreferrer">
          Get a key
          <svg width="11" height="11" viewBox="0 0 16 16" fill="none" aria-hidden="true">
            <path d="M6 3H3V13H13V10M9 3H13V7M13 3L7 9" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
          </svg>
        </a>
      </header>
      <input
        class="key-input"
        type="password"
        bind:value={openai}
        placeholder="sk-…"
        autocomplete="off"
        spellcheck="false"
      />
    </section>

    <section class="card">
      <header class="provider-row">
        <div class="provider-name">OpenRouter</div>
        <span class="badge">Optional</span>
        <a class="link" href="https://openrouter.ai/keys" target="_blank" rel="noreferrer">
          Get a key
          <svg width="11" height="11" viewBox="0 0 16 16" fill="none" aria-hidden="true">
            <path d="M6 3H3V13H13V10M9 3H13V7M13 3L7 9" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
          </svg>
        </a>
      </header>
      <input
        class="key-input"
        type="password"
        bind:value={openrouter}
        placeholder="sk-or-…"
        autocomplete="off"
        spellcheck="false"
      />
      <div class="card-hint">Unlocks Claude, Gemini, and other models for the refine step.</div>
    </section>

    <div class="hint-row">
      <span>Default hotkey is</span>
      <span class="kbd">Ctrl</span>
      <span class="plus">+</span>
      <span class="kbd">Space</span>
      <span class="muted">— change it later in General settings.</span>
    </div>

    <div class="actions">
      <button class="btn primary" disabled={!openai || saving} onclick={finish}>
        {saving ? "Saving…" : "Get started"}
      </button>
    </div>
  </div>
</div>

<style>
  .frame {
    position: relative;
    width: 720px;
    max-width: 100%;
    background: var(--bg-0);
    border: 1px solid oklch(1 0 0 / 0.06);
    border-radius: var(--r-xl);
    overflow: hidden;
    box-shadow: var(--shadow-xl);
  }

  /* Aurora ambient blobs */
  .aurora {
    position: absolute;
    width: 400px;
    height: 400px;
    border-radius: 50%;
    filter: blur(40px);
    pointer-events: none;
  }
  .aurora.top-left {
    top: -120px;
    left: -80px;
    background: radial-gradient(circle, oklch(0.68 0.20 295 / 0.25), transparent 60%);
  }
  .aurora.bottom-right {
    bottom: -120px;
    right: -80px;
    background: radial-gradient(circle, oklch(0.78 0.14 210 / 0.20), transparent 60%);
  }

  .content {
    position: relative;
    padding: 36px 48px 32px;
    display: flex;
    flex-direction: column;
    gap: 16px;
  }

  /* Brand */
  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .logo {
    position: relative;
    width: 24px;
    height: 24px;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .logo span {
    position: absolute;
    border-radius: 50%;
  }
  .logo span:nth-child(1) {
    width: 7px; height: 7px;
    background: var(--grad-primary);
  }
  .logo span:nth-child(2) {
    width: 15px; height: 15px;
    border: 1px solid var(--accent-violet);
    opacity: 0.55;
  }
  .logo span:nth-child(3) {
    width: 24px; height: 24px;
    border: 1px solid var(--accent-cyan);
    opacity: 0.35;
  }
  .wordmark {
    font-family: var(--font-display);
    font-size: 16px;
    font-weight: 600;
    letter-spacing: -0.02em;
    color: var(--fg-0);
  }

  .headline {
    margin: 4px 0 0;
    font-size: 32px;
    font-weight: 600;
    line-height: 1.1;
    letter-spacing: -0.03em;
    color: var(--fg-0);
  }
  .grad {
    background: var(--grad-primary);
    background-clip: text;
    -webkit-background-clip: text;
    color: transparent;
  }

  .lede {
    margin: 0 0 4px;
    font-size: 14px;
    color: var(--fg-1);
    line-height: 1.6;
    max-width: 520px;
  }

  /* Provider cards */
  .card {
    background: var(--bg-1);
    border: 1px solid var(--line-1);
    border-radius: var(--r-lg);
    padding: 14px 16px;
    box-shadow: var(--inner-top);
  }
  .provider-row {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 10px;
  }
  .provider-name {
    font-size: 14px;
    font-weight: 600;
    color: var(--fg-0);
  }
  .link {
    margin-left: auto;
    font-size: 11px;
    color: var(--accent-cyan);
    text-decoration: none;
    display: inline-flex;
    align-items: center;
    gap: 3px;
  }
  .link:hover { text-decoration: underline; }

  .badge {
    display: inline-flex;
    align-items: center;
    font-size: 11px;
    font-weight: 500;
    padding: 2px 8px;
    border-radius: var(--r-pill);
    background: oklch(1 0 0 / 0.08);
    color: var(--fg-1);
  }
  .badge.accent {
    background: oklch(0.68 0.20 295 / 0.18);
    color: oklch(0.82 0.20 295);
  }

  .key-input {
    width: 100%;
    background: var(--bg-0);
    border: 1px solid var(--line-2);
    border-radius: var(--r-md);
    padding: 0 12px;
    height: 36px;
    color: var(--fg-0);
    font-family: var(--font-mono);
    font-size: 13px;
    letter-spacing: 0.02em;
    outline: none;
    transition: border-color 160ms, box-shadow 160ms;
  }
  .key-input:focus {
    border-color: var(--accent-violet);
    box-shadow: 0 0 0 3px oklch(0.68 0.20 295 / 0.18);
  }
  .card-hint {
    font-size: 11px;
    color: var(--fg-3);
    margin-top: 8px;
  }

  /* Hotkey hint */
  .hint-row {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    color: var(--fg-2);
    flex-wrap: wrap;
  }
  .kbd {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 22px;
    height: 22px;
    padding: 0 6px;
    font-family: var(--font-mono);
    font-size: 11px;
    font-weight: 500;
    color: var(--fg-1);
    background: var(--bg-3);
    border: 1px solid var(--line-2);
    border-radius: var(--r-sm);
    box-shadow: var(--inner-top), 0 1px 0 oklch(0 0 0 / 0.4);
  }
  .plus { color: var(--fg-3); }
  .muted { color: var(--fg-3); }

  .actions {
    display: flex;
    justify-content: flex-end;
    margin-top: 8px;
  }
  .btn {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    padding: 10px 22px;
    border: 1px solid transparent;
    border-radius: var(--r-md);
    font-family: inherit;
    font-size: 13px;
    font-weight: 600;
    letter-spacing: -0.005em;
    cursor: pointer;
    transition: all 160ms var(--ease-out);
  }
  .btn.primary {
    background: var(--grad-primary);
    color: oklch(0.16 0.02 270);
    box-shadow:
      inset 0 1px 0 oklch(1 0 0 / 0.1),
      0 4px 14px oklch(0.68 0.20 295 / 0.35);
  }
  .btn.primary:hover:not(:disabled) {
    box-shadow:
      inset 0 1px 0 oklch(1 0 0 / 0.15),
      0 6px 20px oklch(0.68 0.20 295 / 0.45);
    transform: translateY(-1px);
  }
  .btn.primary:disabled {
    opacity: 0.4;
    cursor: not-allowed;
    box-shadow: none;
    transform: none;
  }
</style>
