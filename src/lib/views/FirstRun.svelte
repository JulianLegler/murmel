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

<h2>Welcome to Whisper</h2>
<ol>
  <li>
    Paste your <a href="https://platform.openai.com/api-keys" target="_blank" rel="noreferrer">OpenAI key</a>:
    <input type="password" bind:value={openai} />
  </li>
  <li>
    Optional: <a href="https://openrouter.ai/keys" target="_blank" rel="noreferrer">OpenRouter key</a> for refinement:
    <input type="password" bind:value={openrouter} />
  </li>
  <li>Default hotkey is <code>Ctrl+Space</code>. Change it later in General settings.</li>
</ol>
<button disabled={!openai || saving} onclick={finish}>Done</button>

<style>
  input { width: 320px; }
  li { margin: 10px 0; }
</style>
