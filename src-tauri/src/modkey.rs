//! Global hotkeys via a Win32 low-level keyboard hook, for the two cases
//! `RegisterHotKey` cannot serve: modifier-only combos (e.g. `Ctrl + Win`)
//! and shared combos that other apps must still receive (see below).
//!
//! `global_hotkey` — and the `RegisterHotKey` API underneath it — always
//! require a non-modifier key, so a binding like "Ctrl + Win" simply cannot be
//! expressed there. This module watches the raw key stream instead and emits
//! the same [`HotkeyEvent`]s the dispatcher does, so `pipeline` can't tell the
//! two sources apart.
//!
//! The hook is **passive**: it always calls the next hook and never swallows a
//! key, so Windows' own `Ctrl+Win+D` / `Ctrl+Win+←` shortcuts keep working.
//!
//! ## Poisoning
//!
//! A bare modifier combo is ambiguous — `Ctrl+Win` is also the prefix of
//! `Ctrl+Win+D`. To disambiguate, the combo is *poisoned* as soon as any
//! non-modifier key goes down while modifiers are held, and stays poisoned
//! until every modifier is released. A poisoned combo never fires.
//!
//! In toggle mode (`toggle_on_release`) the `Pressed` event is therefore
//! deferred until the combo is released cleanly, which makes `Ctrl+Win+D`
//! completely invisible to Murmel. In push-to-talk mode the event has to fire
//! on the way down (there'd be nothing to hold otherwise), so a poisoned combo
//! is reported as an immediate `Released`.
//!
//! ## Shared combos
//!
//! `RegisterHotKey` is exclusive: Windows swallows the combo, so no other app
//! sees it (a Discord keybind on the same keys stops working). A combo with a
//! main key registered here via [`register_combo`] is only observed. It fires
//! `Pressed` when the main key goes down while exactly the bound modifiers
//! are held (modifiers first, the same rule `RegisterHotKey` applies) and
//! `Released` as soon as the main key or any bound modifier goes up. The
//! price is that the focused app receives the keys too.

use crate::hotkey::HotkeyEvent;
use tokio::sync::mpsc;

pub const CTRL: u8 = 1 << 0;
pub const SHIFT: u8 = 1 << 1;
pub const ALT: u8 = 1 << 2;
pub const WIN: u8 = 1 << 3;

/// Maps the settings-level modifier names onto a bit mask.
pub fn parse_mask(mods: &[String]) -> anyhow::Result<u8> {
    let mut m = 0u8;
    for s in mods {
        m |= match s.as_str() {
            "Ctrl" => CTRL,
            "Shift" => SHIFT,
            "Alt" => ALT,
            "Super" | "Win" => WIN,
            other => anyhow::bail!("unknown modifier: {other}"),
        };
    }
    if m == 0 {
        anyhow::bail!("modifier-only hotkey needs at least one modifier");
    }
    Ok(m)
}

/// Modifier mask for a combo with a main key. Unlike [`parse_mask`] an empty
/// set is fine here: a function key can stand alone.
fn parse_combo_mask(mods: &[String]) -> anyhow::Result<u8> {
    if mods.is_empty() {
        Ok(0)
    } else {
        parse_mask(mods)
    }
}

/// Win32 virtual-key code for a settings-level key name. Covers the same
/// names as `hotkey::parse_code`.
fn vk_for_key(key: &str) -> anyhow::Result<u32> {
    let canon = crate::hotkey::canonical_key(key);
    Ok(match canon.as_str() {
        "Space" => 0x20,
        "Escape" => 0x1B,
        "Tab" => 0x09,
        "Enter" => 0x0D,
        "Backspace" => 0x08,
        "Delete" => 0x2E,
        "Insert" => 0x2D,
        "Home" => 0x24,
        "End" => 0x23,
        "PageUp" => 0x21,
        "PageDown" => 0x22,
        "ArrowLeft" => 0x25,
        "ArrowUp" => 0x26,
        "ArrowRight" => 0x27,
        "ArrowDown" => 0x28,
        s if s.len() >= 2 && s.starts_with('F') && s[1..].parse::<u32>().is_ok() => {
            let n: u32 = s[1..].parse().unwrap_or(0);
            if !(1..=12).contains(&n) {
                anyhow::bail!("unknown key: {key}");
            }
            0x70 + (n - 1) // VK_F1..VK_F12
        }
        s if s.len() == 1 => {
            let c = s.chars().next().unwrap().to_ascii_uppercase();
            if c.is_ascii_digit() || c.is_ascii_uppercase() {
                c as u32 // VK codes for 0-9 and A-Z equal their ASCII codes
            } else {
                anyhow::bail!("unknown key: {key}");
            }
        }
        _ => anyhow::bail!("unknown key: {key}"),
    })
}

struct Route {
    mask: u8,
    /// Virtual-key code of the main key for a shared combo; `None` for a
    /// modifier-only binding.
    key: Option<u32>,
    toggle_on_release: bool,
    /// The combo is currently held and hasn't been poisoned.
    armed: bool,
    tx: mpsc::UnboundedSender<HotkeyEvent>,
}

/// Drives every registered route from the raw `(vk, is_down)` stream.
///
/// Split out from the platform glue so it can be unit-tested without a
/// keyboard hook: the tests below feed it synthetic key events.
#[derive(Default)]
struct Tracker {
    /// Per-side modifier down-state, see the `D_*` constants.
    down: u16,
    poisoned: bool,
}

const D_LCTRL: u16 = 1 << 0;
const D_RCTRL: u16 = 1 << 1;
const D_LSHIFT: u16 = 1 << 2;
const D_RSHIFT: u16 = 1 << 3;
const D_LALT: u16 = 1 << 4;
const D_RALT: u16 = 1 << 5;
const D_LWIN: u16 = 1 << 6;
const D_RWIN: u16 = 1 << 7;

fn side_bit(vk: u32) -> Option<u16> {
    Some(match vk {
        0xA2 => D_LCTRL,  // VK_LCONTROL
        0xA3 => D_RCTRL,  // VK_RCONTROL
        0x11 => D_LCTRL,  // VK_CONTROL (synthetic / side-less)
        0xA0 => D_LSHIFT, // VK_LSHIFT
        0xA1 => D_RSHIFT, // VK_RSHIFT
        0x10 => D_LSHIFT, // VK_SHIFT
        0xA4 => D_LALT,   // VK_LMENU
        0xA5 => D_RALT,   // VK_RMENU
        0x12 => D_LALT,   // VK_MENU
        0x5B => D_LWIN,   // VK_LWIN
        0x5C => D_RWIN,   // VK_RWIN
        _ => return None,
    })
}

impl Tracker {
    fn mask(&self) -> u8 {
        let mut m = 0u8;
        if self.down & (D_LCTRL | D_RCTRL) != 0 {
            m |= CTRL;
        }
        if self.down & (D_LSHIFT | D_RSHIFT) != 0 {
            m |= SHIFT;
        }
        if self.down & (D_LALT | D_RALT) != 0 {
            m |= ALT;
        }
        if self.down & (D_LWIN | D_RWIN) != 0 {
            m |= WIN;
        }
        m
    }

    /// Feed one raw key transition and emit whatever it triggers.
    fn feed(&mut self, vk: u32, is_down: bool, routes: &mut Vec<Route>) {
        match side_bit(vk) {
            Some(bit) => {
                if is_down {
                    self.down |= bit;
                } else {
                    self.down &= !bit;
                }
            }
            // A real key joined the party — this is a shortcut, not a bare
            // modifier tap.
            None => {
                if is_down {
                    self.poisoned = true;
                }
            }
        }

        let mask = self.mask();
        if mask == 0 {
            self.poisoned = false;
        }

        routes.retain(|r| !r.tx.is_closed());
        for r in routes.iter_mut() {
            if let Some(key) = r.key {
                // Shared combo with a main key. Key auto-repeat arrives as
                // further key-down events and is ignored while armed.
                if !r.armed {
                    if vk == key && is_down && mask == r.mask {
                        r.armed = true;
                        let _ = r.tx.send(HotkeyEvent::Pressed);
                    }
                } else if (vk == key && !is_down) || mask != r.mask {
                    r.armed = false;
                    let _ = r.tx.send(HotkeyEvent::Released);
                }
                continue;
            }
            // Exact match: a `Ctrl+Win` binding must not fire on
            // `Ctrl+Shift+Win`.
            let matched = mask == r.mask && !self.poisoned;
            if matched && !r.armed {
                r.armed = true;
                if !r.toggle_on_release {
                    let _ = r.tx.send(HotkeyEvent::Pressed);
                }
            } else if !matched && r.armed {
                r.armed = false;
                if r.toggle_on_release {
                    if !self.poisoned {
                        let _ = r.tx.send(HotkeyEvent::Pressed);
                    }
                } else {
                    let _ = r.tx.send(HotkeyEvent::Released);
                }
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::{Mutex, OnceLock};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, SetWindowsHookExW, HC_ACTION, KBDLLHOOKSTRUCT, MSG,
        WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    static ROUTES: OnceLock<Mutex<Vec<Route>>> = OnceLock::new();
    /// Set before the hook is installed, so the callback can stay tiny — a
    /// low-level hook that takes too long is silently evicted by Windows.
    static RAW_TX: OnceLock<mpsc::UnboundedSender<(u32, bool)>> = OnceLock::new();
    static STARTED: OnceLock<()> = OnceLock::new();

    fn routes() -> &'static Mutex<Vec<Route>> {
        ROUTES.get_or_init(|| Mutex::new(Vec::new()))
    }

    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            let msg = wparam.0 as u32;
            let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            if is_down || is_up {
                let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
                if let Some(tx) = RAW_TX.get() {
                    let _ = tx.send((info.vkCode, is_down));
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    /// Installs the hook (once) and spawns the state-tracking worker.
    fn ensure_started() {
        if STARTED.get().is_some() {
            return;
        }
        let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<(u32, bool)>();
        if RAW_TX.set(raw_tx).is_err() {
            return;
        }
        let _ = STARTED.set(());

        // Worker: owns the state machine, so the hook callback stays trivial.
        std::thread::spawn(move || {
            let mut tracker = Tracker::default();
            while let Some((vk, is_down)) = raw_rx.blocking_recv() {
                let mut guard = match routes().lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                tracker.feed(vk, is_down, &mut guard);
            }
        });

        // Hook thread: a low-level keyboard hook only receives events on a
        // thread that pumps messages, so this thread does nothing else.
        std::thread::spawn(|| unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            match SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(hook_proc),
                HINSTANCE(hinst.0),
                0,
            ) {
                Ok(_) => tracing::info!("low-level keyboard hook installed"),
                Err(e) => {
                    tracing::error!(error = %e, "WH_KEYBOARD_LL install failed");
                    return;
                }
            }
            let mut msg = MSG::default();
            // Never posts anything to itself; this just keeps the thread
            // pumping so Windows keeps delivering to the hook.
            while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {}
        });
    }

    pub fn register(
        mods: &[String],
        toggle_on_release: bool,
    ) -> anyhow::Result<mpsc::UnboundedReceiver<HotkeyEvent>> {
        let mask = parse_mask(mods)?;
        ensure_started();
        let (tx, rx) = mpsc::unbounded_channel();
        let mut guard = match routes().lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.push(Route {
            mask,
            key: None,
            toggle_on_release,
            armed: false,
            tx,
        });
        tracing::info!(
            modifiers = ?mods,
            toggle_on_release,
            "modifier-only hotkey registered"
        );
        Ok(rx)
    }

    pub fn register_combo(
        mods: &[String],
        key: &str,
    ) -> anyhow::Result<mpsc::UnboundedReceiver<HotkeyEvent>> {
        let mask = parse_combo_mask(mods)?;
        let vk = vk_for_key(key)?;
        ensure_started();
        let (tx, rx) = mpsc::unbounded_channel();
        let mut guard = match routes().lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.push(Route {
            mask,
            key: Some(vk),
            toggle_on_release: false,
            armed: false,
            tx,
        });
        tracing::info!(modifiers = ?mods, key, "shared hotkey registered");
        Ok(rx)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn register(
        _mods: &[String],
        _toggle_on_release: bool,
    ) -> anyhow::Result<mpsc::UnboundedReceiver<HotkeyEvent>> {
        anyhow::bail!("modifier-only hotkeys are Windows-only")
    }

    pub fn register_combo(
        _mods: &[String],
        _key: &str,
    ) -> anyhow::Result<mpsc::UnboundedReceiver<HotkeyEvent>> {
        anyhow::bail!("shared hotkeys are Windows-only")
    }
}

pub use imp::{register, register_combo};

#[cfg(test)]
mod tests {
    use super::*;

    const VK_LCTRL: u32 = 0xA2;
    const VK_LWIN: u32 = 0x5B;
    const VK_LSHIFT: u32 = 0xA0;
    const VK_D: u32 = 0x44;

    fn route(mask: u8, toggle_on_release: bool) -> (Route, mpsc::UnboundedReceiver<HotkeyEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Route {
                mask,
                key: None,
                toggle_on_release,
                armed: false,
                tx,
            },
            rx,
        )
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<HotkeyEvent>) -> Vec<&'static str> {
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(match ev {
                HotkeyEvent::Pressed => "down",
                HotkeyEvent::Released => "up",
            });
        }
        out
    }

    #[test]
    fn push_to_talk_fires_on_press_and_release() {
        let (r, mut rx) = route(CTRL | WIN, false);
        let mut routes = vec![r];
        let mut t = Tracker::default();
        t.feed(VK_LCTRL, true, &mut routes);
        assert!(drain(&mut rx).is_empty(), "Ctrl alone must not fire");
        t.feed(VK_LWIN, true, &mut routes);
        assert_eq!(drain(&mut rx), vec!["down"]);
        t.feed(VK_LWIN, false, &mut routes);
        assert_eq!(drain(&mut rx), vec!["up"]);
        t.feed(VK_LCTRL, false, &mut routes);
        assert!(drain(&mut rx).is_empty());
    }

    #[test]
    fn toggle_defers_the_press_until_a_clean_release() {
        let (r, mut rx) = route(CTRL | WIN, true);
        let mut routes = vec![r];
        let mut t = Tracker::default();
        t.feed(VK_LCTRL, true, &mut routes);
        t.feed(VK_LWIN, true, &mut routes);
        assert!(drain(&mut rx).is_empty(), "nothing until release");
        t.feed(VK_LWIN, false, &mut routes);
        assert_eq!(drain(&mut rx), vec!["down"]);
    }

    #[test]
    fn ctrl_win_d_never_reaches_a_toggle_binding() {
        let (r, mut rx) = route(CTRL | WIN, true);
        let mut routes = vec![r];
        let mut t = Tracker::default();
        t.feed(VK_LCTRL, true, &mut routes);
        t.feed(VK_LWIN, true, &mut routes);
        t.feed(VK_D, true, &mut routes);
        t.feed(VK_D, false, &mut routes);
        t.feed(VK_LWIN, false, &mut routes);
        t.feed(VK_LCTRL, false, &mut routes);
        assert!(drain(&mut rx).is_empty(), "the shortcut must stay poisoned");
    }

    #[test]
    fn poisoned_push_to_talk_combo_is_released_immediately() {
        let (r, mut rx) = route(CTRL | WIN, false);
        let mut routes = vec![r];
        let mut t = Tracker::default();
        t.feed(VK_LCTRL, true, &mut routes);
        t.feed(VK_LWIN, true, &mut routes);
        assert_eq!(drain(&mut rx), vec!["down"]);
        t.feed(VK_D, true, &mut routes);
        assert_eq!(drain(&mut rx), vec!["up"]);
    }

    #[test]
    fn superset_of_the_binding_does_not_match() {
        let (r, mut rx) = route(CTRL | WIN, true);
        let mut routes = vec![r];
        let mut t = Tracker::default();
        t.feed(VK_LSHIFT, true, &mut routes);
        t.feed(VK_LCTRL, true, &mut routes);
        t.feed(VK_LWIN, true, &mut routes);
        t.feed(VK_LWIN, false, &mut routes);
        assert!(drain(&mut rx).is_empty(), "Ctrl+Shift+Win is a different combo");
    }

    #[test]
    fn poison_clears_once_every_modifier_is_up() {
        let (r, mut rx) = route(CTRL | WIN, true);
        let mut routes = vec![r];
        let mut t = Tracker::default();
        // Poisoned round.
        t.feed(VK_LCTRL, true, &mut routes);
        t.feed(VK_LWIN, true, &mut routes);
        t.feed(VK_D, true, &mut routes);
        t.feed(VK_D, false, &mut routes);
        t.feed(VK_LWIN, false, &mut routes);
        t.feed(VK_LCTRL, false, &mut routes);
        drain(&mut rx);
        // Clean round right after must work again.
        t.feed(VK_LCTRL, true, &mut routes);
        t.feed(VK_LWIN, true, &mut routes);
        t.feed(VK_LWIN, false, &mut routes);
        assert_eq!(drain(&mut rx), vec!["down"]);
    }

    #[test]
    fn parse_mask_rejects_empty_and_unknown() {
        assert!(parse_mask(&[]).is_err());
        assert!(parse_mask(&["Nope".to_string()]).is_err());
        assert_eq!(
            parse_mask(&["Ctrl".to_string(), "Win".to_string()]).unwrap(),
            CTRL | WIN
        );
    }
}
