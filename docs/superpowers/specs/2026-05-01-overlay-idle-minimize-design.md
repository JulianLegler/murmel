# Overlay Idle-Minimize — Design Spec

**Date:** 2026-05-01
**Status:** Draft v1, awaiting user review

## Overview

When the overlay pill has been sitting in its `Ready` state for a configurable timeout, it shrinks to a small circle so it occupies less screen space. Hovering the circle expands it back to the full pill instantly. Any pipeline activity (recording, transcribing, refining, selection, error flash) cancels the minimize and re-expands.

**Crucially:** the underlying Tauri window must shrink with the visible pill so that the click-blocking region only covers the small circle — everything else stays click-through. CSS-only shrinking would leave a 340 px × 50 px invisible block at the bottom of the screen.

**Non-goals:** Always-mini mode (start app already minimized), animation between mini and full beyond CSS transitions, hiding the pill entirely.

## User-Facing Behavior

### Trigger

- Pill enters minimized state when **all** of the following hold continuously for `idle_minimize_timeout_ms` ms:
  - `status === "Ready"` (no recording / transcribing / refining / done-flash / cancelled-flash / error-flash / selection hint)
  - `phase === "idle"` (no progress bar running)
  - Preset dropdown menu is closed (`!menuOpen`)
  - Mouse is not currently over the pill element
- Setting `idle_minimize_timeout_ms == 0` disables the feature; the pill stays full-size always.

### Visual

- Minimized pill: a single dark circle (~22 px outer diameter, sized to fit the existing `.dot` plus the pill's own padding/border-radius).
- The `.dot` inside keeps its existing semantics: grey when ready, no recording-pulse animation. A subtle one-shot scale "tuck" (1 → 1.12 → 1, 320 ms ease-out) plays when the pill enters the minimized state — gives the impression the dot absorbs the content rather than the content disappearing under it.
- All status content (`status`, `mode-btn`, `preset-wrap`, `wave`, `progress`, `hint`) lives inside a `.content` wrapper next to the `.dot`. The wrapper is the animation target.

### Animation timing

The pill grows/shrinks horizontally from its center with content cross-fading. Two transitions run in parallel with different delays so opening and closing feel different but both smooth.

**Going to minimized** (idle timeout fires):
- `.content` opacity: `1 → 0` over 140 ms (no delay) — text fades first.
- `.content` max-width: `<full> → 0` over 240 ms with 80 ms delay — pill collapses while/after fade.
- `.pill` padding/gap: animate to mini state in parallel with max-width.

**Going to expanded** (hover or activity):
- `.pill` padding/gap and `.content` max-width animate from mini to full over 240 ms (no delay) — pill grows first.
- `.content` opacity: `0 → 1` over 140 ms with 100 ms delay — content fades in late, after width has made room.

Easing: `cubic-bezier(0.4, 0, 0.2, 1)` (Material standard) on every transition.

The `.content` wrapper has `overflow: hidden` so its children are clipped during the width animation rather than wrapping or overflowing. `flex` layout inside the wrapper keeps the items in their original order with the existing `gap: 10px`.

### Window resize during animation

The Tauri window's outer width is driven by the existing `ResizeObserver` → `set_overlay_width` pipeline. During the CSS animation the wrapper's width changes each frame; ResizeObserver fires per layout pass; the Rust-side `SetWindowPos` call resizes the window in step. No Rust-side animation logic needed.

Click-through follows the window, so it naturally tracks the visible pill throughout the animation.

### Re-expansion

- **Mouse enters pill** (`onmouseenter`): instantly `minimized = false`, idle timer cancelled. Stays expanded as long as the mouse is over the pill.
- **Mouse leaves pill** (`onmouseleave`): if currently idle (Ready / phase idle / no menu), restart the idle timer.
- **Any pipeline activity** (recording, transcribing, refining, selection_detected, done flash, cancelled flash, error flash, context_consumed): `minimized = false`, idle timer cancelled. The timer re-arms only after status returns to Ready.
- **Menu opened or context-strip showing:** these set `setOverlayExpanded(true)` already; minimize logic also treats them as "not idle" so the pill cannot shrink while the user is interacting with these elements.

### Click-Through Correctness

When minimized, the Tauri window's outer width must shrink to roughly the pill's width (≈ pill diameter + drop-shadow padding ≈ 70 px). The existing cursor-passthrough thread treats the bottom `OVERLAY_PILL_H = 50 px` band of full window width as click-blocking; once the window is 70 px wide, that band is also 70 px wide → only the circle blocks clicks, the rest of the screen remains pass-through.

## Module Changes

### Backend (`src-tauri/src/`)

#### `lib.rs`

- New constant `OVERLAY_W_MIN: f64 = 40.0` representing the smallest logical-pixel width the overlay window may shrink to. (Generous enough to fit a 22 px circle plus padding; tight enough that there's no surplus invisible blocker.)
- `set_overlay_width` changes its clamp from `width.clamp(OVERLAY_W, OVERLAY_W_MAX)` to `width.clamp(OVERLAY_W_MIN, OVERLAY_W_MAX)`.
- No other changes — the cursor-passthrough thread keeps using `OVERLAY_PILL_H = 50` for the active band height; horizontally it already uses the live window outer size.

#### `settings.rs`

- New field on `Settings`:
  ```rust
  #[serde(default = "default_idle_minimize_timeout_ms")]
  pub idle_minimize_timeout_ms: u64,
  ```
- New helper:
  ```rust
  fn default_idle_minimize_timeout_ms() -> u64 { 3000 }
  ```
- `Default for Settings` initializes the field to `3000`.
- Existing `config.json` files without the field load successfully (serde default).

### Frontend

#### `src/lib/api.ts`

- Add `idle_minimize_timeout_ms: number` to the `Settings` TypeScript type.

#### `src/routes/overlay/+page.svelte`

- New state:
  ```ts
  let minimized = $state(false);
  let idleTimer: ReturnType<typeof setTimeout> | null = null;
  let pillHovered = $state(false);
  ```
- New helpers:
  - `clearIdleTimer()` — clears `idleTimer`.
  - `armIdleTimer()` — clears existing, then if `settingsRef?.idle_minimize_timeout_ms > 0` AND idle conditions hold, sets a new timeout that flips `minimized = true`.
  - `cancelMinimize()` — sets `minimized = false`, calls `clearIdleTimer()`. Used by all activity events.
- `$effect` watching `(status, phase, menuOpen, recording, contextPreview, pillHovered, settingsRef?.idle_minimize_timeout_ms)`: re-evaluate idle and arm/clear timer accordingly. (One central place, avoids scattered timer logic in every event handler.)
- Pill markup: `class:minimized={minimized}` + `onmouseenter={() => { pillHovered = true; cancelMinimize(); }}` + `onmouseleave={() => { pillHovered = false; }}`.
- ResizeObserver: also observe the context-strip element when present, so the reported width covers `max(pill, menu, strip)`. Without this, a context strip alongside a minimized pill would clip out of the window. Implemented by re-creating the observer in a `$effect` keyed on `contextPreview` (similar to the existing menu-element pattern).

#### CSS additions in `+page.svelte`

```css
.pill.minimized {
  padding: 6px;
  gap: 0;
  transition: padding 200ms ease, gap 200ms ease;
}
.pill.minimized .status,
.pill.minimized .wave,
.pill.minimized .progress,
.pill.minimized .hint,
.pill.minimized .mode-btn,
.pill.minimized .preset-wrap {
  display: none;
}
.pill {
  transition: padding 200ms ease, gap 200ms ease;
}
```

#### Settings UI (`src/routes/+page.svelte`)

- One new control near the existing context-capture toggle: a labelled number input "Pille minimieren nach (ms)" bound to `settings.idle_minimize_timeout_ms`. Helper text: "0 = aus".
- No separate boolean toggle — `0` already means disabled; one input is simpler than toggle + slider.

## Data Flow

1. App boot → settings load → `idle_minimize_timeout_ms = 3000`.
2. Overlay mounts → `loadPresets()` populates `settingsRef` → `$effect` arms the idle timer because status starts at "Ready" with no menu open and no hover.
3. After 3 s with no activity, timer fires → `minimized = true` → CSS class flips → pill children hide → ResizeObserver fires → frontend reports new width (~70 px) → `set_overlay_width(70)` → window shrinks → cursor-passthrough thread's per-frame computation of the active band naturally narrows to ~70 px.
4. User moves mouse over the small circle → `onmouseenter` → `minimized = false` → CSS expands → ResizeObserver fires → window grows back.
5. User triggers any hotkey → `pipeline` event arrives → `cancelMinimize()` → pill is full-size by the time recording UI appears.

## Edge Cases

- **Pipeline event arrives while pill is minimized:** the event handler calls `cancelMinimize()` first thing. There's no measurable lag because CSS transitions are async; the user sees the pill expand and the recording UI appear together.
- **`idle_minimize_timeout_ms` changed in settings while overlay is open:** the `$effect` re-runs (it depends on `settingsRef`), arming or cancelling the timer to match the new value. No app restart required.
- **Setting set to 0 while pill is currently minimized:** `$effect` re-runs, `armIdleTimer` no-ops, but `minimized` is still true. Add explicit branch: if `idle_minimize_timeout_ms == 0`, also call `cancelMinimize()`.
- **Pill is mini and the dropdown menu is somehow opened (e.g. keyboard, future feature):** `menuOpen = true` triggers `cancelMinimize()` via the central effect, pill expands, then dropdown extends from the now-full pill. Currently the menu can only be opened by clicking `.preset-btn` which is `display:none` while minimized, so this is theoretical — but the central effect handles it for free.
- **Done/Cancelled/Error flashes (600–3000 ms):** during the flash, `status !== "Ready"`, so timer doesn't run. After the flash, `show("Ready")` from the auto-hide timeout puts status back to "Ready", `$effect` re-runs, timer re-arms.
- **Context strip auto-collapsed to 28 px icon:** strip stays floating above the (possibly mini) pill. ResizeObserver including the strip ensures the window is at least ~28 px wide → fits both pill and strip.

## Testing

- **Unit:** `settings.rs` round-trip test that `idle_minimize_timeout_ms` defaults to `3000` when the field is missing in the loaded JSON, and that user-set values persist.
- **Manual smoke (`npm run tauri dev`):**
  1. Start app, wait 3 s → pill should shrink to a small circle, lower bottom-center area outside the circle should become click-through (verify by clicking through to a window underneath).
  2. Hover the circle → pill expands instantly.
  3. Move mouse away → pill shrinks again after 3 s.
  4. Trigger hotkey → pill expands and shows Recording UI immediately.
  5. Open settings, set `idle_minimize_timeout_ms = 0` → save → wait 5 s, pill stays full-size.
  6. Set to 1000, save → after 1 s pill minimizes.
  7. With context-strip showing (Ctrl+C twice on selected text): strip collapses to icon, pill minimizes; both still visible, neither clipped.
  8. With dropdown menu open: pill never minimizes regardless of idle time.

No backend unit tests beyond the settings round-trip; the rest is pure UI behavior best verified manually.
