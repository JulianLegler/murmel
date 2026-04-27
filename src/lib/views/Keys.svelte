<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "$lib/api";

  let openai = $state("");
  let openrouter = $state("");
  let status = $state("");

  onMount(async () => {
    openai = (await api.getApiKey("openai_api_key")) ?? "";
    openrouter = (await api.getApiKey("openrouter_api_key")) ?? "";
  });

  async function save() {
    await api.setApiKey("openai_api_key", openai);
    await api.setApiKey("openrouter_api_key", openrouter);
    status = "Saved.";
    setTimeout(() => (status = ""), 1500);
  }
</script>

<label>OpenAI key: <input type="password" bind:value={openai} /></label>
<label>OpenRouter key (optional): <input type="password" bind:value={openrouter} /></label>
<button onclick={save}>Save</button> <span>{status}</span>
<p style="font-size:12px;color:#666">Stored in Windows Credential Manager.</p>

<style>
  label { display: block; margin: 8px 0; }
  input { width: 380px; }
</style>
