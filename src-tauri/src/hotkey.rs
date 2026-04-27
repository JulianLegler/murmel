use crate::settings::HotkeyBinding;
use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy)]
pub enum HotkeyEvent {
    Pressed,
    Released,
}

pub struct HotkeyService {
    _mgr: GlobalHotKeyManager,
    _hk: HotKey,
}

impl HotkeyService {
    pub fn start(
        binding: &HotkeyBinding,
        tx: mpsc::UnboundedSender<HotkeyEvent>,
    ) -> anyhow::Result<Self> {
        let mgr = GlobalHotKeyManager::new()?;
        let mods = parse_modifiers(&binding.modifiers)?;
        let code = parse_code(&binding.key)?;
        let hk = HotKey::new(Some(mods), code);
        mgr.register(hk)?;
        let id = hk.id();
        std::thread::spawn(move || {
            let receiver = GlobalHotKeyEvent::receiver();
            for ev in receiver.iter() {
                if ev.id == id {
                    tracing::info!(state = ?ev.state, "hotkey event");
                    let mapped = match ev.state {
                        HotKeyState::Pressed => HotkeyEvent::Pressed,
                        HotKeyState::Released => HotkeyEvent::Released,
                    };
                    if tx.send(mapped).is_err() {
                        break;
                    }
                }
            }
        });
        Ok(Self {
            _mgr: mgr,
            _hk: hk,
        })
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
