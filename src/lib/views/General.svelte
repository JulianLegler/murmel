<script lang="ts">
  import { onMount } from "svelte";
  import { api, type Settings } from "$lib/api";

  let { settings = $bindable(), onchange }: { settings: Settings; onchange: () => void } = $props();
  let devices = $state<string[]>([]);

  onMount(async () => {
    devices = await api.listAudioDevices();
  });
</script>

<label>
  Hotkey: Ctrl +
  <input bind:value={settings.hotkey.key} onchange={onchange} maxlength="10" />
</label>
<label>
  Audio device:
  <select bind:value={settings.audio_device} onchange={onchange}>
    <option value={null}>System default</option>
    {#each devices as d}<option value={d}>{d}</option>{/each}
  </select>
</label>
<label>
  Language:
  <select bind:value={settings.language} onchange={onchange}>
    <option value="auto">Auto</option>
    <option value="de">Deutsch</option>
    <option value="en">English</option>
  </select>
</label>
<label>STT model: <input bind:value={settings.stt_model} onchange={onchange} /></label>
<label>Refine model: <input bind:value={settings.refine_model} onchange={onchange} /></label>
<label>
  Paste mode:
  <select bind:value={settings.paste_mode} onchange={onchange}>
    <option value="clipboard">Clipboard — full text, pasted at end</option>
    <option value="streaming">Streaming — typed as the LLM refines</option>
    <option value="live">Live — typed while you're still speaking (Realtime API)</option>
  </select>
</label>
<label><input type="checkbox" bind:checked={settings.overlay_enabled} onchange={onchange} /> Overlay</label>
<label><input type="checkbox" bind:checked={settings.start_beep} onchange={onchange} /> Start beep</label>
<label><input type="checkbox" bind:checked={settings.end_beep} onchange={onchange} /> End beep</label>
<label><input type="checkbox" bind:checked={settings.auto_start} onchange={onchange} /> Start with Windows</label>
<label>
  <input type="checkbox" bind:checked={settings.start_hidden} onchange={onchange} />
  Settings-Fenster beim Start ausblenden
  <span class="hint">— per Tray-Icon wieder anzeigen</span>
</label>
<label><input type="checkbox" bind:checked={settings.verbose_logging} onchange={onchange} /> Verbose logging</label>
<label>
  <input type="checkbox" bind:checked={settings.context_capture_enabled} onchange={onchange} />
  Kontext per Doppel-Ctrl+C erfassen
  <span class="hint">— Änderung wirkt erst nach App-Neustart</span>
</label>
<label>
  Pille minimieren nach (ms):
  <input
    type="number"
    min="0"
    step="500"
    bind:value={settings.idle_minimize_timeout_ms}
    onchange={onchange}
  />
  <span class="hint">— 0 = aus</span>
</label>

<style>
  label { display: block; margin: 8px 0; }
  .hint { color: #888; font-size: 12px; }
</style>
