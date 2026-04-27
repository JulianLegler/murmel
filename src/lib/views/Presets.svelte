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

<button onclick={add}>+ New preset</button>
{#each settings.presets.presets as p (p.id)}
  <fieldset>
    <legend>
      <input bind:value={p.name} onchange={onchange} />
      <label>
        <input
          type="radio"
          name="active"
          checked={settings.presets.active_id === p.id}
          onchange={() => setActive(p.id)}
        /> active
      </label>
      <button onclick={() => remove(p.id)} style="float:right">Delete</button>
    </legend>
    <label><input type="checkbox" bind:checked={p.skip_refine} onchange={onchange} /> Raw (skip refine)</label>
    <textarea rows="4" bind:value={p.system_prompt} onchange={onchange} placeholder="System prompt"></textarea>
    <label>
      Model override:
      <input bind:value={p.model_override} onchange={onchange} placeholder="(default)" />
    </label>
  </fieldset>
{/each}

<style>
  fieldset { margin: 12px 0; padding: 8px; }
  textarea { width: 100%; }
  label { display: inline-block; margin: 4px 0; }
</style>
