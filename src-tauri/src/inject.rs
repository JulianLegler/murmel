pub trait Clipboard: Send + Sync {
    fn get_text(&mut self) -> anyhow::Result<Option<String>>;
    fn set_text(&mut self, s: &str) -> anyhow::Result<()>;
}

pub struct ArboardClipboard(arboard::Clipboard);
impl ArboardClipboard {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self(arboard::Clipboard::new()?))
    }
}
impl Clipboard for ArboardClipboard {
    fn get_text(&mut self) -> anyhow::Result<Option<String>> {
        match self.0.get_text() {
            Ok(s) => Ok(Some(s)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn set_text(&mut self, s: &str) -> anyhow::Result<()> {
        self.0.set_text(s.to_string())?;
        Ok(())
    }
}

pub trait Keystroke: Send + Sync {
    fn paste(&mut self) -> anyhow::Result<()>;
    fn copy(&mut self) -> anyhow::Result<()>;
    fn type_text(&mut self, text: &str) -> anyhow::Result<()>;
}

pub struct EnigoKeystroke(enigo::Enigo);
impl EnigoKeystroke {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self(enigo::Enigo::new(&enigo::Settings::default())?))
    }
}
impl Keystroke for EnigoKeystroke {
    fn paste(&mut self) -> anyhow::Result<()> {
        use enigo::{
            Direction::{Press, Release},
            Key, Keyboard,
        };
        self.0.key(Key::Control, Press)?;
        self.0.key(Key::Unicode('v'), Press)?;
        self.0.key(Key::Unicode('v'), Release)?;
        self.0.key(Key::Control, Release)?;
        Ok(())
    }
    fn copy(&mut self) -> anyhow::Result<()> {
        use enigo::{
            Direction::{Press, Release},
            Key, Keyboard,
        };
        self.0.key(Key::Control, Press)?;
        self.0.key(Key::Unicode('c'), Press)?;
        self.0.key(Key::Unicode('c'), Release)?;
        self.0.key(Key::Control, Release)?;
        Ok(())
    }
    fn type_text(&mut self, text: &str) -> anyhow::Result<()> {
        use enigo::Keyboard;
        self.0.text(text)?;
        Ok(())
    }
}

/// True while the user physically holds Ctrl, Shift, Alt or a Windows key.
/// Text typed via `SendInput` in that state is combined with the held
/// modifier by the target app: Chromium/Electron editors drop the characters
/// or run shortcuts instead. Push-to-talk with a hotkey like Ctrl+Space holds
/// such a modifier for the whole recording.
#[cfg(windows)]
pub fn modifiers_held() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    let down = |vk: u16| unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 };
    down(VK_CONTROL.0) || down(VK_SHIFT.0) || down(VK_MENU.0) || down(VK_LWIN.0) || down(VK_RWIN.0)
}

#[cfg(not(windows))]
pub fn modifiers_held() -> bool {
    false
}

/// Wait (up to `max`) until no modifier key is held, so typed text is not
/// turned into shortcuts. Returns false if the modifiers were still down.
pub async fn wait_modifiers_released(max: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + max;
    while modifiers_held() {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    true
}

pub async fn inject(
    text: &str,
    cb: &mut dyn Clipboard,
    ks: &mut dyn Keystroke,
) -> anyhow::Result<()> {
    let prev = cb.get_text().ok().flatten();
    cb.set_text(text)?;
    if let Err(e) = ks.paste() {
        tracing::warn!(error = ?e, "keystroke paste failed");
    }
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    if let Some(prev) = prev {
        if let Err(e) = cb.set_text(&prev) {
            tracing::warn!(error = ?e, "clipboard restore failed");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeCb {
        text: Option<String>,
        history: Vec<Option<String>>,
    }
    impl Clipboard for FakeCb {
        fn get_text(&mut self) -> anyhow::Result<Option<String>> {
            Ok(self.text.clone())
        }
        fn set_text(&mut self, s: &str) -> anyhow::Result<()> {
            self.text = Some(s.into());
            self.history.push(self.text.clone());
            Ok(())
        }
    }
    #[derive(Default)]
    struct FakeKs {
        paste_count: u32,
    }
    impl Keystroke for FakeKs {
        fn paste(&mut self) -> anyhow::Result<()> {
            self.paste_count += 1;
            Ok(())
        }
        fn copy(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn type_text(&mut self, _text: &str) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn inject_sets_then_restores_clipboard() {
        let mut cb = FakeCb {
            text: Some("OLD".into()),
            history: vec![],
        };
        let mut ks = FakeKs::default();
        inject("NEW", &mut cb, &mut ks).await.unwrap();
        assert_eq!(ks.paste_count, 1);
        assert_eq!(cb.text.as_deref(), Some("OLD"));
        assert!(cb.history.iter().any(|s| s.as_deref() == Some("NEW")));
    }

    #[tokio::test]
    async fn inject_with_no_prior_clipboard_leaves_text() {
        let mut cb = FakeCb {
            text: None,
            history: vec![],
        };
        let mut ks = FakeKs::default();
        inject("HELLO", &mut cb, &mut ks).await.unwrap();
        assert_eq!(cb.text.as_deref(), Some("HELLO"));
    }
}
