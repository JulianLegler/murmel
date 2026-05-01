# Overlay Idle-Minimize Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Shrink the overlay pill to a small circle after a configurable idle period, expand it back on hover or any pipeline activity. The Tauri window must shrink with the visible pill so click-through behaves correctly — only the small circle blocks clicks.

**Architecture:** Pure UI state in the Svelte overlay (`minimized = $state(false)`, central `$effect` arms/cancels the idle timer). CSS class `.pill.minimized` collapses padding/gap and hides children via `display: none`. Backend changes are minimal: a new persisted `idle_minimize_timeout_ms` setting and lowering the `set_overlay_width` clamp's lower bound so the window can actually shrink.

**Tech Stack:** Rust + Tauri 2 backend, SvelteKit + Svelte 5 runes frontend.

**Spec:** `docs/superpowers/specs/2026-05-01-overlay-idle-minimize-design.md`

**Conventions used in this plan:**
- All commands run from repo root unless stated.
- Backend lives in `src-tauri/`, frontend in `src/`.
- Backend test command: `cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=1`.
- Backend compile-check: `cargo check --manifest-path src-tauri/Cargo.toml`.
- Frontend type-check: `npm run check`.
- Logs land at `%APPDATA%\whisper\logs\whisper.log`.
- All committed code uses Conventional Commits: `feat:`, `test:`, `fix:`, `docs:`.
- Per project convention: each task ends with its own commit; no batching.

---

## Task 1: Add `idle_minimize_timeout_ms` setting (backend)

Add the persisted field with a serde default so existing `config.json` files keep working.

**Files:**
- Modify: `src-tauri/src/settings.rs:39-86, 135-168`

- [ ] **Step 1: Add the field to `Settings` and a serde default helper**

In `src-tauri/src/settings.rs`, add the field to the struct (right after `context_capture_enabled`) and a default function below `default_context_capture_enabled`:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub version: u32,
    pub hotkey: HotkeyBinding,
    pub audio_device: Option<String>,
    pub language: String,
    pub stt_model: String,
    pub refine_model: String,
    pub active_preset_id: Option<String>,
    pub overlay_enabled: bool,
    pub start_beep: bool,
    pub end_beep: bool,
    pub auto_start: bool,
    pub verbose_logging: bool,
    #[serde(default)]
    pub paste_mode: PasteMode,
    #[serde(default = "default_context_capture_enabled")]
    pub context_capture_enabled: bool,
    #[serde(default = "default_idle_minimize_timeout_ms")]
    pub idle_minimize_timeout_ms: u64,
    pub presets: crate::presets::PresetStore,
}

fn default_context_capture_enabled() -> bool {
    true
}

fn default_idle_minimize_timeout_ms() -> u64 {
    3000
}
```

In `impl Default for Settings`, add `idle_minimize_timeout_ms: 3000,` to the struct literal (right after `context_capture_enabled: true,`).

- [ ] **Step 2: Add a unit test that the field defaults when missing from JSON**

Append to the `#[cfg(test)] mod tests` block in `src-tauri/src/settings.rs`:

```rust
    #[test]
    fn idle_minimize_timeout_defaults_when_missing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        // Minimal config without the new field — must still load.
        let raw = serde_json::json!({
            "version": CURRENT_VERSION,
            "hotkey": { "modifiers": ["Ctrl"], "key": "Space" },
            "audio_device": null,
            "language": "auto",
            "stt_model": "whisper-1",
            "refine_model": "openai/gpt-4o-mini",
            "active_preset_id": null,
            "overlay_enabled": true,
            "start_beep": true,
            "end_beep": true,
            "auto_start": false,
            "verbose_logging": false,
            "paste_mode": "clipboard",
            "context_capture_enabled": true,
            "presets": { "presets": [], "active_id": null }
        });
        std::fs::write(&path, raw.to_string()).unwrap();
        let s = Settings::load(&path).unwrap();
        assert_eq!(s.idle_minimize_timeout_ms, 3000);
    }

    #[test]
    fn idle_minimize_timeout_round_trips() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut s = Settings::default();
        s.idle_minimize_timeout_ms = 1500;
        s.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.idle_minimize_timeout_ms, 1500);
    }
```

- [ ] **Step 3: Run the new tests**

Run: `cargo test --manifest-path src-tauri/Cargo.toml settings::tests -- --test-threads=1`
Expected: all tests pass, including the two new ones.

- [ ] **Step 4: Compile-check the whole backend**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: clean build, no errors.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/settings.rs
git commit -m "feat(settings): idle_minimize_timeout_ms with default 3000"
```

---

## Task 2: Lower the overlay window's minimum width

The pill needs to be able to shrink the underlying Tauri window down to ~70 px (just the dot + padding + drop-shadow margin), so click-through correctly limits the blocking area to the visible circle.

**Files:**
- Modify: `src-tauri/src/lib.rs:202-206, 268-322`

- [ ] **Step 1: Add `OVERLAY_W_MIN` constant**

In `src-tauri/src/lib.rs`, add a new constant right next to the existing overlay-size constants (around line 202-206, after `OVERLAY_W` and before `OVERLAY_W_MAX` in the source order):

```rust
const OVERLAY_W: f64 = 340.0;
const OVERLAY_W_MAX: f64 = 1200.0;
const OVERLAY_W_MIN: f64 = 40.0;
const OVERLAY_FULL_H: f64 = 240.0;
const OVERLAY_PILL_H: f64 = 50.0;
const OVERLAY_BOTTOM_GAP: f64 = 40.0;
```

- [ ] **Step 2: Change the clamp in `set_overlay_width`**

In the same file, find this line in `set_overlay_width`:

```rust
    let target_logical = width.clamp(OVERLAY_W, OVERLAY_W_MAX);
```

Change `OVERLAY_W` to `OVERLAY_W_MIN`:

```rust
    let target_logical = width.clamp(OVERLAY_W_MIN, OVERLAY_W_MAX);
```

`OVERLAY_W` (340.0) stays in use elsewhere — `reposition_overlay_to_cursor` still uses it as the initial window width at boot.

- [ ] **Step 3: Compile-check**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: clean build.

- [ ] **Step 4: Commit**

```bash
git add src-tauri/src/lib.rs
git commit -m "fix(overlay): allow window to shrink below 340px (idle-minimize prep)"
```

---

## Task 3: Frontend `Settings` type + Settings UI control

Mirror the new Rust field on the TypeScript side and add a number input to the General settings view.

**Files:**
- Modify: `src/lib/api.ts:23-39`
- Modify: `src/lib/views/General.svelte`

- [ ] **Step 1: Add the field to the `Settings` TS type**

In `src/lib/api.ts`, edit the `Settings` type to include `idle_minimize_timeout_ms`:

```ts
export type Settings = {
  version: number;
  hotkey: HotkeyBinding;
  audio_device: string | null;
  language: string;
  stt_model: string;
  refine_model: string;
  active_preset_id: string | null;
  overlay_enabled: boolean;
  start_beep: boolean;
  end_beep: boolean;
  auto_start: boolean;
  verbose_logging: boolean;
  paste_mode: PasteMode;
  context_capture_enabled: boolean;
  idle_minimize_timeout_ms: number;
  presets: PresetStore;
};
```

- [ ] **Step 2: Add the input to the General view**

In `src/lib/views/General.svelte`, append a new label below the existing `context_capture_enabled` label (before the `<style>` tag):

```svelte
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
```

- [ ] **Step 3: Type-check the frontend**

Run: `npm run check`
Expected: 0 errors. (Warnings about `<a11y…>` are pre-existing and may be ignored.)

- [ ] **Step 4: Commit**

```bash
git add src/lib/api.ts src/lib/views/General.svelte
git commit -m "feat(settings): UI control for idle-minimize timeout"
```

---

## Task 4: Overlay state + central idle effect

Add `minimized`, `pillHovered`, and the idle timer. Keep the logic centralized in one `$effect` so the rules don't drift across event handlers.

**Files:**
- Modify: `src/routes/overlay/+page.svelte`

- [ ] **Step 1: Declare the new state and helpers**

In the `<script>` block of `src/routes/overlay/+page.svelte`, add the state variables near the other `$state` declarations (e.g. right after `let stripExpanded = $state(false);`):

```ts
  let minimized = $state(false);
  let pillHovered = $state(false);
  let idleTimer: ReturnType<typeof setTimeout> | null = null;

  function clearIdleTimer() {
    if (idleTimer) {
      clearTimeout(idleTimer);
      idleTimer = null;
    }
  }

  function cancelMinimize() {
    minimized = false;
    clearIdleTimer();
  }
```

- [ ] **Step 2: Add the central idle `$effect`**

In the same file, after the existing `$effect` blocks (around the bottom of the `<script>` section, just before `const activeName = $derived(...)`), add:

```ts
  // Central idle-minimize controller. Re-runs whenever any input to the
  // "is the pill idle?" decision changes. One place to reason about, no
  // scattered timer logic in event handlers.
  $effect(() => {
    const timeout = settingsRef?.idle_minimize_timeout_ms ?? 0;

    // Feature off: cancel any pending shrink and force expanded.
    if (timeout <= 0) {
      cancelMinimize();
      return;
    }

    const idle =
      status === "Ready" &&
      phase === "idle" &&
      !menuOpen &&
      !recording &&
      !pillHovered;

    clearIdleTimer();
    if (idle) {
      idleTimer = setTimeout(() => {
        minimized = true;
        idleTimer = null;
      }, timeout);
    } else {
      // Any non-idle condition cancels the shrink. Won't auto-expand if
      // already minimized — that's onmouseenter's job, or the pill is
      // about to be expanded by the activity that broke idle (which
      // sets minimized=false via its own handler when needed).
      // For pipeline events: the switch in the listener also calls
      // cancelMinimize() to restore visibility immediately.
    }
  });
```

- [ ] **Step 3: Wire `cancelMinimize()` into the pipeline event handler**

In the `listen<Ev>("pipeline", …)` callback (the `switch (p.kind)` block), call `cancelMinimize()` at the top of every case **except** the no-op fallthroughs. The simplest way: add it once at the top of the switch, before the cases, so every event triggers expand:

Find this block near line 233:

```ts
    unlisten = await listen<Ev>("pipeline", (e) => {
      console.log("[overlay] pipeline event", e.payload);
      const p = e.payload;
      switch (p.kind) {
```

Add `cancelMinimize();` before the switch:

```ts
    unlisten = await listen<Ev>("pipeline", (e) => {
      console.log("[overlay] pipeline event", e.payload);
      const p = e.payload;
      cancelMinimize();
      switch (p.kind) {
```

Do the same in the `selection_state` listener (`unlistenSelection = await listen<number>("selection_state", …)` around line 190): add `cancelMinimize();` as the first line of the callback body, before reading the payload.

And in the `context_captured` listener (around line 214): add `cancelMinimize();` as the first line of the callback body.

- [ ] **Step 4: Run `onDestroy` cleanup**

Find the `onDestroy(() => { … })` block (around line 291) and add the idle-timer cleanup before the closing `});`:

```ts
    clearIdleTimer();
```

(Add it next to the existing `clearCollapseTimer();` call.)

- [ ] **Step 5: Type-check**

Run: `npm run check`
Expected: 0 errors.

- [ ] **Step 6: Commit**

```bash
git add src/routes/overlay/+page.svelte
git commit -m "feat(overlay): idle minimize state + central effect"
```

---

## Task 5: Pill markup (`class:minimized`, hover handlers)

Wire the new state into the rendered `<div class="pill">` so the browser actually applies the class.

**Files:**
- Modify: `src/routes/overlay/+page.svelte:348-396`

- [ ] **Step 1: Update the pill element**

Find this line (around line 349):

```svelte
  <div class="pill" class:recording bind:this={pillEl}>
```

Replace it with:

```svelte
  <div
    class="pill"
    class:recording
    class:minimized
    bind:this={pillEl}
    onmouseenter={() => { pillHovered = true; cancelMinimize(); }}
    onmouseleave={() => { pillHovered = false; }}
  >
```

The `onmouseleave` does NOT re-arm the timer directly — the central `$effect` re-runs because `pillHovered` changed and arms it itself. This is the whole point of centralizing the logic.

- [ ] **Step 2: Type-check**

Run: `npm run check`
Expected: 0 errors.

- [ ] **Step 3: Commit**

```bash
git add src/routes/overlay/+page.svelte
git commit -m "feat(overlay): apply minimized class on idle, expand on hover"
```

---

## Task 6: CSS for the minimized pill

Hide all children except the dot and collapse padding/gap with smooth transitions.

**Files:**
- Modify: `src/routes/overlay/+page.svelte` (the `<style>` block, around line 431-447)

- [ ] **Step 1: Add transition to the base `.pill` rule**

Find the existing `.pill` rule (around line 431). Append a `transition` property to it:

```css
  .pill {
    position: fixed;
    bottom: 14px;
    left: 50%;
    transform: translateX(-50%);
    background: rgba(20, 20, 20, 0.9);
    color: #fff;
    padding: 8px 16px;
    border-radius: 999px;
    font-family: -apple-system, system-ui, sans-serif;
    font-size: 13px;
    backdrop-filter: blur(8px);
    display: flex;
    align-items: center;
    gap: 10px;
    box-shadow: 0 2px 12px rgba(0, 0, 0, 0.3);
    transition: padding 200ms ease, gap 200ms ease;
  }
```

- [ ] **Step 2: Add the `.minimized` rules**

Append the following rules at the end of the `<style>` block (after the existing `.strip-text` rule, before the closing `</style>`):

```css
  .pill.minimized {
    padding: 6px;
    gap: 0;
  }
  .pill.minimized .status,
  .pill.minimized .wave,
  .pill.minimized .progress,
  .pill.minimized .hint,
  .pill.minimized .mode-btn,
  .pill.minimized .preset-wrap {
    display: none;
  }
```

- [ ] **Step 3: Type-check the frontend (catches Svelte/CSS parse errors)**

Run: `npm run check`
Expected: 0 errors.

- [ ] **Step 4: Commit**

```bash
git add src/routes/overlay/+page.svelte
git commit -m "feat(overlay): CSS for minimized pill"
```

---

## Task 7: Include context-strip width in ResizeObserver

When the context strip is showing (even as the 28 px collapsed icon), the window must be at least as wide as the strip; otherwise it clips out of the window once the pill has minimized.

**Files:**
- Modify: `src/routes/overlay/+page.svelte:315-325`

- [ ] **Step 1: Add a ref for the context-strip element**

In the `<script>` block, add a new state variable next to the other element refs (e.g. right after `let menuEl = $state<HTMLDivElement | null>(null);`):

```ts
  let stripEl = $state<HTMLButtonElement | null>(null);
```

- [ ] **Step 2: Bind the strip element in the markup**

Find the `<button … class="context-strip" …>` opening tag (around line 398). Add `bind:this={stripEl}` to its attributes:

```svelte
  {#if contextPreview}
    <button
      type="button"
      class="context-strip"
      class:expanded={stripExpanded}
      class:warn={activePresetIsLive}
      bind:this={stripEl}
      aria-label={...}
      ...
    >
```

(Keep all other existing attributes unchanged.)

- [ ] **Step 3: Update the ResizeObserver effect to track the strip too**

Find the `$effect(() => { … resizeObserver = new ResizeObserver(…) … });` block (around line 315). Replace its body with:

```ts
  $effect(() => {
    if (!pillEl) return;
    if (resizeObserver) resizeObserver.disconnect();
    resizeObserver = new ResizeObserver(() => {
      const pillW = pillEl?.offsetWidth ?? 0;
      const menuW = menuEl?.offsetWidth ?? 0;
      const stripW = stripEl?.offsetWidth ?? 0;
      reportWidth(Math.max(pillW, menuW, stripW));
    });
    resizeObserver.observe(pillEl);
    if (menuEl) resizeObserver.observe(menuEl);
    if (stripEl) resizeObserver.observe(stripEl);
  });
```

The effect re-runs when `menuEl` or `stripEl` changes (Svelte tracks the read of `$state` refs), so the observer always reflects the currently-mounted elements.

- [ ] **Step 4: Type-check**

Run: `npm run check`
Expected: 0 errors.

- [ ] **Step 5: Commit**

```bash
git add src/routes/overlay/+page.svelte
git commit -m "feat(overlay): include context-strip in ResizeObserver width"
```

---

## Task 8: Manual smoke test

The behavior is best verified by running the app and watching it. Backend tests already cover the persisted setting; the rest is UI timing and click-through that don't unit-test cleanly.

**Files:** none modified.

- [ ] **Step 1: Start the dev build**

Run: `npm run tauri dev`
Wait for the overlay to appear at the bottom of the screen.

- [ ] **Step 2: Verify default behavior (3 s timeout)**

Wait 3 seconds without interacting. Expected: text content fades out over ~140 ms, then the pill smoothly collapses horizontally to a small dark circle (~22 px) over ~240 ms with an 80 ms delay. The dot does a subtle scale "tuck" (1 → 1.12 → 1) as the pill closes around it. The whole sequence should feel smooth, not poppy. Tauri window's outer width visibly shrinks in step.

- [ ] **Step 3: Verify click-through outside the circle**

Open a text editor (e.g. Notepad) so it covers the lower portion of the screen near the overlay. Click in the area where the FULL pill used to be, but outside the small circle. Expected: the click reaches Notepad (caret moves there), not the overlay.

- [ ] **Step 4: Verify hover expansion**

Move the mouse over the small circle. Expected: the pill grows horizontally from the circle to full width over ~240 ms; text content fades in late (around the 100–240 ms mark) so it appears as the pill makes room. No popping.

- [ ] **Step 5: Verify re-shrink after hover leaves**

Move the mouse away from the pill. After ~3 s, expected: the pill shrinks again.

- [ ] **Step 6: Verify hotkey expands immediately**

While the pill is minimized, press the dictation hotkey (Ctrl+Space by default). Expected: the pill expands and shows the recording UI, no perceptible lag from the minimized state.

- [ ] **Step 7: Verify menu open prevents shrink**

Hover the pill, click the preset dropdown to open the menu. Move the mouse away from the pill (but keep it off the menu too). Wait 4 s. Expected: the pill stays full-size because `menuOpen` is part of the idle conditions. Click outside to close the menu, then wait 3 s — the pill should shrink.

- [ ] **Step 8: Verify timeout=0 disables the feature**

Open the Settings window (tray icon → Settings). Set "Pille minimieren nach (ms)" to `0`, save. Wait 5 s. Expected: the pill stays full-size indefinitely.

- [ ] **Step 9: Verify a custom timeout (1000 ms)**

Change the setting to `1000`, save. Wait. Expected: after ~1 s, the pill minimizes.

- [ ] **Step 10: Verify context-strip + minimized pill coexist**

Restore the timeout to 3000 ms. Select some text in another app, press Ctrl+C twice quickly (this captures context, see context-capture feature). The strip should appear. Wait until the pill minimizes again. Expected: the strip is still visible (collapsed to its 28 px icon variant) above the small pill circle. Neither is clipped out of the window.

- [ ] **Step 11: Final commit (none expected — no code change)**

If everything passes, no further commit. If a step revealed a bug, file a fix in a follow-up commit named `fix(overlay): <description>`.

---

## Self-review checklist (already performed)

- **Spec coverage:**
  - Setting field + default → Task 1
  - Lower window-width clamp → Task 2
  - Frontend type + UI control → Task 3
  - State + central idle effect → Task 4
  - Pill markup with class + hover → Task 5
  - CSS for minimized state → Task 6
  - Strip width tracked by ResizeObserver → Task 7
  - All edge cases (menu open, timeout=0 mid-minimized, context strip coexistence, hotkey expand) → Task 8 manual smoke

- **Placeholder scan:** No "TBD"/"TODO"/"similar to". All code blocks are concrete.

- **Type/name consistency:** `idle_minimize_timeout_ms` (Rust snake_case + TS field), `minimized`, `pillHovered`, `idleTimer`, `clearIdleTimer`, `cancelMinimize`, `OVERLAY_W_MIN` — used consistently across tasks.
