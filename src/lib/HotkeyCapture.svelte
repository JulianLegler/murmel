<script lang="ts">
  import { onMount } from "svelte";
  import { listen } from "@tauri-apps/api/event";
  import type { HotkeyBinding } from "$lib/api";

  let {
    binding = $bindable(),
    onchange,
    /** Only the primary binding gets live re-registration feedback. */
    status = false,
  }: { binding: HotkeyBinding; onchange: () => void; status?: boolean } = $props();

  let capturing = $state(false);
  /** Modifiers held right now, in canonical order. */
  let pending = $state<string[]>([]);
  let error = $state("");
  let liveError = $state("");

  onMount(() => {
    if (!status) return;
    const un = listen<{ ok: boolean; message: string }>("hotkey_status", (e) => {
      liveError = e.payload.ok ? "" : e.payload.message;
    });
    return () => {
      un.then((f) => f());
    };
  });

  const ORDER = ["Ctrl", "Shift", "Alt", "Win"];

  /**
   * Map a physical key onto the names the Rust side understands. We read
   * `KeyboardEvent.code` rather than `.key` so the binding is layout
   * independent — on a German keyboard `.key` for the Z key is "y".
   */
  function codeToKey(code: string): string | null {
    if (/^Key[A-Z]$/.test(code)) return code.slice(3);
    if (/^Digit[0-9]$/.test(code)) return code.slice(5);
    if (/^F([1-9]|1[0-2])$/.test(code)) return code;
    if (
      [
        "Space", "Escape", "Tab", "Enter", "Backspace", "Delete", "Insert",
        "Home", "End", "PageUp", "PageDown",
        "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight",
      ].includes(code)
    ) {
      return code;
    }
    if (code === "NumpadEnter") return "Enter";
    return null;
  }

  function isModifierCode(code: string): string | null {
    if (code === "ControlLeft" || code === "ControlRight") return "Ctrl";
    if (code === "ShiftLeft" || code === "ShiftRight") return "Shift";
    if (code === "AltLeft" || code === "AltRight") return "Alt";
    if (code === "MetaLeft" || code === "MetaRight" || code === "OSLeft" || code === "OSRight")
      return "Win";
    return null;
  }

  function modsFromEvent(e: KeyboardEvent): string[] {
    const mods: string[] = [];
    if (e.ctrlKey) mods.push("Ctrl");
    if (e.shiftKey) mods.push("Shift");
    if (e.altKey) mods.push("Alt");
    if (e.metaKey) mods.push("Win");
    return ORDER.filter((m) => mods.includes(m));
  }

  function start() {
    capturing = true;
    pending = [];
    error = "";
  }

  function stop() {
    capturing = false;
    pending = [];
  }

  function commit(modifiers: string[], key: string) {
    binding.modifiers = modifiers;
    binding.key = key;
    stop();
    onchange();
  }

  function onKeydown(e: KeyboardEvent) {
    if (!capturing) return;
    e.preventDefault();
    e.stopPropagation();

    const asModifier = isModifierCode(e.code);
    if (asModifier) {
      // Track the growing combo; `e.ctrlKey` etc. already include the key
      // currently going down.
      const mods = modsFromEvent(e);
      if (!mods.includes(asModifier)) mods.push(asModifier);
      pending = ORDER.filter((m) => mods.includes(m));
      return;
    }

    // Escape with nothing held aborts instead of binding Escape — Escape is
    // reserved as the cancel key while a recording runs.
    if (e.code === "Escape" && modsFromEvent(e).length === 0) {
      stop();
      return;
    }

    const key = codeToKey(e.code);
    if (!key) {
      error = "That key can't be used as a hotkey.";
      return;
    }
    commit(modsFromEvent(e), key);
  }

  function onKeyup(e: KeyboardEvent) {
    if (!capturing) return;
    e.preventDefault();
    e.stopPropagation();
    // Releasing a modifier while only modifiers were held commits the
    // modifier-only combo, e.g. Ctrl + Win.
    if (isModifierCode(e.code) && pending.length > 0) {
      commit([...pending], "");
    }
  }

  function clear() {
    commit([], "");
  }

  const display = $derived.by(() => {
    const parts = [...binding.modifiers];
    if (binding.key) parts.push(binding.key);
    return parts;
  });
</script>

<svelte:window on:keydown={onKeydown} on:keyup={onKeyup} />

<div class="capture">
  <button
    type="button"
    class="field"
    class:capturing
    onclick={() => (capturing ? stop() : start())}
  >
    {#if capturing}
      {#if pending.length}
        {#each pending as m, i}
          {#if i > 0}<span class="plus">+</span>{/if}
          <span class="kbd">{m}</span>
        {/each}
        <span class="hint-inline">— release to save, or add a key</span>
      {:else}
        <span class="prompt">Press your keys…</span>
      {/if}
    {:else if display.length}
      {#each display as part, i}
        {#if i > 0}<span class="plus">+</span>{/if}
        <span class="kbd">{part}</span>
      {/each}
    {:else}
      <span class="prompt">Not set — click to record</span>
    {/if}
  </button>
  {#if capturing}
    <button type="button" class="mini" onclick={stop}>Cancel</button>
  {:else}
    <button type="button" class="mini" onclick={start}>Record</button>
    {#if display.length}
      <button type="button" class="mini" onclick={clear}>Clear</button>
    {/if}
  {/if}
</div>
{#if error}
  <div class="err">{error}</div>
{:else if liveError}
  <div class="err">This hotkey could not be registered: {liveError}</div>
{/if}

<style>
  .capture {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .field {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-wrap: wrap;
    min-width: 190px;
    min-height: 32px;
    padding: 4px 8px;
    border: 1px solid var(--line-2);
    border-radius: var(--r-sm);
    background: var(--bg-2);
    color: inherit;
    font: inherit;
    cursor: pointer;
    text-align: left;
  }
  .field.capturing {
    border-color: var(--accent-violet);
    box-shadow: 0 0 0 2px oklch(0.68 0.2 295 / 0.2);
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
    white-space: nowrap;
  }
  .plus {
    opacity: 0.5;
    font-size: 11px;
  }
  .prompt {
    opacity: 0.55;
    font-size: 12px;
  }
  .hint-inline {
    opacity: 0.5;
    font-size: 11px;
    margin-left: 4px;
  }
  .mini {
    padding: 5px 10px;
    border: 1px solid var(--line-2);
    border-radius: var(--r-sm);
    background: transparent;
    color: var(--fg-2);
    font-size: 12px;
    cursor: pointer;
    transition: color 140ms, background 140ms;
  }
  .mini:hover {
    color: var(--fg-0);
    background: var(--bg-3);
  }
  .err {
    margin-top: 4px;
    font-size: 11px;
    color: var(--accent-red, #ff8f8f);
  }
</style>
