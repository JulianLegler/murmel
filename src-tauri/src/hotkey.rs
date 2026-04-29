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
    Ok(match key {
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
        other => anyhow::bail!("unsupported key: {other}"),
    })
}
