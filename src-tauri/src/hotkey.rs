use crate::settings::HotkeyBinding;
use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy)]
pub enum HotkeyEvent {
    Pressed,
    Released,
}

/// Owns the single `GlobalHotKeyManager` and the single dispatcher thread
/// that reads `GlobalHotKeyEvent::receiver()`. Multiple bindings each get
/// their own `mpsc::UnboundedReceiver`; the dispatcher routes incoming
/// events by hotkey id.
pub struct HotkeyDispatcher {
    mgr: GlobalHotKeyManager,
    routes: Arc<Mutex<HashMap<u32, mpsc::UnboundedSender<HotkeyEvent>>>>,
    handles: Mutex<HashMap<u32, HotKey>>,
}

impl HotkeyDispatcher {
    pub fn new() -> anyhow::Result<Self> {
        let mgr = GlobalHotKeyManager::new()?;
        let routes: Arc<Mutex<HashMap<u32, mpsc::UnboundedSender<HotkeyEvent>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let routes_for_thread = routes.clone();
        std::thread::spawn(move || {
            let receiver = GlobalHotKeyEvent::receiver();
            for ev in receiver.iter() {
                let mapped = match ev.state {
                    HotKeyState::Pressed => HotkeyEvent::Pressed,
                    HotKeyState::Released => HotkeyEvent::Released,
                };
                tracing::debug!(id = ev.id, state = ?ev.state, "hotkey event received");
                let sender = {
                    let map = routes_for_thread.lock().unwrap();
                    map.get(&ev.id).cloned()
                };
                if let Some(tx) = sender {
                    let _ = tx.send(mapped);
                } else {
                    tracing::debug!(id = ev.id, "hotkey event with no subscriber, dropping");
                }
            }
        });
        Ok(Self {
            mgr,
            routes,
            handles: Mutex::new(HashMap::new()),
        })
    }

    pub fn register(
        &self,
        binding: &HotkeyBinding,
    ) -> anyhow::Result<mpsc::UnboundedReceiver<HotkeyEvent>> {
        Ok(self.register_with_id(binding)?.1)
    }

    pub fn register_with_id(
        &self,
        binding: &HotkeyBinding,
    ) -> anyhow::Result<(u32, mpsc::UnboundedReceiver<HotkeyEvent>)> {
        let mods = parse_modifiers(&binding.modifiers)?;
        let code = parse_code(&binding.key)?;
        let modifiers_opt = if mods.is_empty() { None } else { Some(mods) };
        let hk = HotKey::new(modifiers_opt, code);
        self.mgr.register(hk)?;
        let id = hk.id();
        let (tx, rx) = mpsc::unbounded_channel();
        self.routes.lock().unwrap().insert(id, tx);
        self.handles.lock().unwrap().insert(id, hk);
        Ok((id, rx))
    }

    pub fn unregister(&self, id: u32) -> anyhow::Result<()> {
        let hk = self.handles.lock().unwrap().remove(&id);
        if let Some(hk) = hk {
            self.mgr.unregister(hk)?;
        }
        self.routes.lock().unwrap().remove(&id);
        Ok(())
    }
}

/// True when a binding has no main key — a modifier-only combo such as
/// `Ctrl + Win`. `RegisterHotKey` can't express those, so they're served by
/// [`crate::modkey`] instead of this dispatcher.
pub fn is_modifier_only(binding: &HotkeyBinding) -> bool {
    binding.key.trim().is_empty() && !binding.modifiers.is_empty()
}

fn parse_modifiers(mods: &[String]) -> anyhow::Result<Modifiers> {
    let mut m = Modifiers::empty();
    for s in mods {
        m |= match s.as_str() {
            "Ctrl" => Modifiers::CONTROL,
            "Shift" => Modifiers::SHIFT,
            "Alt" => Modifiers::ALT,
            "Super" | "Win" => Modifiers::SUPER,
            other => anyhow::bail!("unknown modifier: {other}"),
        };
    }
    Ok(m)
}

fn parse_code(key: &str) -> anyhow::Result<Code> {
    // Case- and whitespace-insensitive: config files predating the recorder
    // widget were hand-edited, so "SPACE" and "space" have to work as well as
    // "Space". Matching is done against a canonical form.
    let canon = canonical_key(key);
    Ok(match canon.as_str() {
        "Space" => Code::Space,
        "Escape" => Code::Escape,
        "F1" => Code::F1,
        "F2" => Code::F2,
        "F3" => Code::F3,
        "F4" => Code::F4,
        "F5" => Code::F5,
        "F6" => Code::F6,
        "F7" => Code::F7,
        "F8" => Code::F8,
        "F9" => Code::F9,
        "F10" => Code::F10,
        "F11" => Code::F11,
        "F12" => Code::F12,
        // Everything below is reachable from the settings "record hotkey"
        // field, which emits layout-independent names taken from
        // `KeyboardEvent.code`.
        "0" => Code::Digit0,
        "1" => Code::Digit1,
        "2" => Code::Digit2,
        "3" => Code::Digit3,
        "4" => Code::Digit4,
        "5" => Code::Digit5,
        "6" => Code::Digit6,
        "7" => Code::Digit7,
        "8" => Code::Digit8,
        "9" => Code::Digit9,
        "ArrowUp" => Code::ArrowUp,
        "ArrowDown" => Code::ArrowDown,
        "ArrowLeft" => Code::ArrowLeft,
        "ArrowRight" => Code::ArrowRight,
        "Tab" => Code::Tab,
        "Enter" => Code::Enter,
        "Backspace" => Code::Backspace,
        "Delete" => Code::Delete,
        "Insert" => Code::Insert,
        "Home" => Code::Home,
        "End" => Code::End,
        "PageUp" => Code::PageUp,
        "PageDown" => Code::PageDown,
        s if s.len() == 1 => {
            let c = s.chars().next().unwrap().to_ascii_uppercase();
            match c {
                'A' => Code::KeyA,
                'B' => Code::KeyB,
                'C' => Code::KeyC,
                'D' => Code::KeyD,
                'E' => Code::KeyE,
                'F' => Code::KeyF,
                'G' => Code::KeyG,
                'H' => Code::KeyH,
                'I' => Code::KeyI,
                'J' => Code::KeyJ,
                'K' => Code::KeyK,
                'L' => Code::KeyL,
                'M' => Code::KeyM,
                'N' => Code::KeyN,
                'O' => Code::KeyO,
                'P' => Code::KeyP,
                'Q' => Code::KeyQ,
                'R' => Code::KeyR,
                'S' => Code::KeyS,
                'T' => Code::KeyT,
                'U' => Code::KeyU,
                'V' => Code::KeyV,
                'W' => Code::KeyW,
                'X' => Code::KeyX,
                'Y' => Code::KeyY,
                'Z' => Code::KeyZ,
                _ => anyhow::bail!("unsupported key: {s}"),
            }
        }
        _ => anyhow::bail!("unsupported key: {key}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(mods: &[&str], key: &str) -> HotkeyBinding {
        HotkeyBinding {
            modifiers: mods.iter().map(|s| s.to_string()).collect(),
            key: key.into(),
        }
    }

    #[test]
    fn key_names_are_case_and_whitespace_insensitive() {
        // A config carrying "SPACE" used to fail registration outright and
        // leave the app with no working hotkey.
        for spelling in ["Space", "SPACE", "space", " Space "] {
            assert!(parse_code(spelling).is_ok(), "{spelling} should parse");
        }
        assert!(parse_code("f5").is_ok());
        assert!(parse_code("PAGEUP").is_ok());
        assert!(parse_code("arrowleft").is_ok());
    }

    #[test]
    fn letters_and_digits_parse_in_either_case() {
        assert!(parse_code("a").is_ok());
        assert!(parse_code("Z").is_ok());
        assert!(parse_code("7").is_ok());
    }

    #[test]
    fn genuinely_unknown_keys_still_error() {
        assert!(parse_code("Fnord").is_err());
        assert!(parse_code("").is_err());
    }

    #[test]
    fn modifier_only_detection() {
        assert!(is_modifier_only(&binding(&["Ctrl", "Win"], "")));
        assert!(is_modifier_only(&binding(&["Ctrl"], "   ")));
        assert!(!is_modifier_only(&binding(&["Ctrl"], "Space")));
        // No modifiers and no key is not a usable binding either way.
        assert!(!is_modifier_only(&binding(&[], "")));
    }

    #[test]
    fn modifier_names_accept_win_and_super() {
        assert!(parse_modifiers(&["Win".into()]).is_ok());
        assert!(parse_modifiers(&["Super".into()]).is_ok());
        assert!(parse_modifiers(&["Nope".into()]).is_err());
    }
}

/// Normalises a key name to the CamelCase spelling the match arms use, so
/// case and stray whitespace can't turn a valid binding into a startup
/// warning and a dead hotkey.
pub(crate) fn canonical_key(key: &str) -> String {
    let k = key.trim();
    let lower = k.to_ascii_lowercase();
    for name in [
        "Space", "Escape", "Tab", "Enter", "Backspace", "Delete", "Insert", "Home", "End",
        "PageUp", "PageDown", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "F1", "F2", "F3",
        "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
    ] {
        if lower == name.to_ascii_lowercase() {
            return name.to_string();
        }
    }
    k.to_string()
}
