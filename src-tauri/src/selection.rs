//! Probes the foreground OS window for the user's current text selection.
//!
//! Phase 1: trait + Windows UIAutomation implementation + Noop fallback.
//! The probe is synchronous and meant to be invoked from a blocking context
//! (e.g. `tokio::task::spawn_blocking`) on hotkey press.

use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Selection {
    pub text: String,
    pub rect: ScreenRect,
    /// Native window handle of the source app. On Windows this is the HWND
    /// returned by `GetForegroundWindow` at probe time, stored as i64 so the
    /// type is identical across platforms.
    pub source_window: i64,
}

pub trait SelectionProber: Send + Sync {
    fn probe(&self) -> Option<Selection>;
}

/// Probes selection via `Ctrl+C`: saves clipboard → sends Ctrl+C → reads new
/// clipboard contents → restores. Used as a fallback for apps that don't
/// expose UIAutomation TextPattern (VS Code, Chromium-based browsers,
/// Electron). Synchronous; runs on the caller's thread.
#[cfg(windows)]
#[allow(dead_code)]
pub fn probe_via_clipboard(
    clipboard: &mut dyn crate::inject::Clipboard,
    keystroke: &mut dyn crate::inject::Keystroke,
) -> Option<Selection> {
    use std::thread::sleep;
    use std::time::Duration;
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    // Sentinel approach: write a known marker, then send Ctrl+C. If after the
    // wait the clipboard text is still the marker, the foreground app didn't
    // copy anything (no selection or copy ignored).
    const SENTINEL: &str = "__whisper_selection_probe_sentinel__\0";

    let prev = clipboard.get_text().ok().flatten();
    if let Err(e) = clipboard.set_text(SENTINEL) {
        tracing::warn!(error = ?e, "selection (clipboard fallback): set sentinel failed");
        return None;
    }
    if let Err(e) = keystroke.copy() {
        tracing::warn!(error = ?e, "selection (clipboard fallback): Ctrl+C failed");
        if let Some(p) = prev.as_deref() { let _ = clipboard.set_text(p); }
        return None;
    }
    sleep(Duration::from_millis(120));

    let new = clipboard.get_text().ok().flatten();

    // Always restore prior clipboard contents before returning.
    if let Some(p) = prev.as_deref() {
        let _ = clipboard.set_text(p);
    } else {
        // Best-effort: leave clipboard empty rather than the sentinel.
        let _ = clipboard.set_text("");
    }

    let text = match new {
        Some(t) if t != SENTINEL && !t.trim().is_empty() => t,
        _ => {
            tracing::info!("selection (clipboard fallback): nothing copied");
            return None;
        }
    };
    let chars = text.chars().count();
    tracing::info!(chars, "selection (clipboard fallback): copied text");
    let hwnd = unsafe { GetForegroundWindow() }.0 as i64;
    Some(Selection {
        text,
        rect: ScreenRect { x: 0, y: 0, width: 0, height: 0 },
        source_window: hwnd,
    })
}

/// Treats whitespace-only selections as "no selection" so a hotkey press in
/// that state falls through to normal recording.
pub fn is_meaningful(sel: &Selection) -> bool {
    !sel.text.trim().is_empty()
}

/// Selection probe that always reports "no selection". Used on non-Windows
/// builds so the rest of the app can be exercised without platform code.
#[allow(dead_code)]
pub struct NoopSelectionProber;

impl SelectionProber for NoopSelectionProber {
    fn probe(&self) -> Option<Selection> {
        None
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::{ScreenRect, Selection, SelectionProber};
    use windows::core::Interface;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, SAFEARRAY,
    };
    use windows::Win32::System::Ole::{
        SafeArrayAccessData, SafeArrayGetUBound, SafeArrayUnaccessData,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationTextPattern, UIA_TextPatternId,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    const MAX_SELECTION_CHARS: i32 = 8192;

    pub struct WindowsSelectionProber;

    impl WindowsSelectionProber {
        pub fn new() -> Self {
            Self
        }
    }

    impl SelectionProber for WindowsSelectionProber {
        fn probe(&self) -> Option<Selection> {
            unsafe { probe_inner() }
        }
    }

    unsafe fn probe_inner() -> Option<Selection> {
        // CoInitializeEx returns S_FALSE if this thread already initialized
        // the apartment, and RPC_E_CHANGED_MODE if the apartment is STA.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

        let automation: IUIAutomation = match CoCreateInstance(
            &CUIAutomation,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            Ok(a) => a,
            Err(e) => {
                tracing::warn!(error = ?e, "selection: CoCreateInstance failed");
                return None;
            }
        };

        let fg_hwnd: HWND = GetForegroundWindow();

        let focused = match automation.GetFocusedElement() {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(error = ?e, hwnd = fg_hwnd.0 as i64, "selection: GetFocusedElement failed");
                return None;
            }
        };

        let pattern_unk = match focused.GetCurrentPattern(UIA_TextPatternId) {
            Ok(p) => p,
            Err(e) => {
                tracing::info!(error = ?e, hwnd = fg_hwnd.0 as i64, "selection: focused element has no TextPattern");
                return None;
            }
        };
        let pattern: IUIAutomationTextPattern = match pattern_unk.cast() {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(error = ?e, "selection: cast to IUIAutomationTextPattern failed");
                return None;
            }
        };

        let ranges = match pattern.GetSelection() {
            Ok(r) => r,
            Err(e) => {
                tracing::info!(error = ?e, "selection: GetSelection failed");
                return None;
            }
        };
        let count = ranges.Length().ok()?;
        let element_name = focused.CurrentName().map(|b| b.to_string()).unwrap_or_default();
        let element_ctrl = focused.CurrentControlType().map(|c| c.0).unwrap_or(-1);
        let element_class = focused.CurrentClassName().map(|b| b.to_string()).unwrap_or_default();
        tracing::info!(ranges = count, name = %element_name, class = %element_class, ctrl_type = element_ctrl, "selection: focused element details");
        if count == 0 {
            tracing::info!("selection: TextPattern present but selection is empty");
            return None;
        }
        let range = ranges.GetElement(0).ok()?;

        let bstr = range.GetText(MAX_SELECTION_CHARS).ok()?;
        let bstr_len = bstr.len();
        let text = bstr.to_string();
        if text.trim().is_empty() {
            tracing::info!(bstr_len, char_count = text.chars().count(), preview = %text.escape_debug().to_string().chars().take(40).collect::<String>(), "selection: range present but text is whitespace-only");
            return None;
        }

        let rects = range.GetBoundingRectangles().ok()?;
        let rect = first_rect_from_safearray(rects).unwrap_or(ScreenRect {
            x: 0, y: 0, width: 0, height: 0,
        });

        Some(Selection {
            text,
            rect,
            source_window: fg_hwnd.0 as i64,
        })
    }

    /// `GetBoundingRectangles` returns a flat SAFEARRAY of f64 values packed
    /// as `[x, y, w, h, x, y, w, h, ...]` — one quadruple per visible line of
    /// the range. We take the first quadruple as the anchor for the icon.
    unsafe fn first_rect_from_safearray(arr: *mut SAFEARRAY) -> Option<ScreenRect> {
        if arr.is_null() {
            return None;
        }
        let arr_const: *const SAFEARRAY = arr;
        let ubound = SafeArrayGetUBound(arr_const, 1).ok()?;
        // ubound is inclusive; need at least indices 0..=3 for one rect.
        if ubound < 3 {
            return None;
        }
        let mut data: *mut f64 = std::ptr::null_mut();
        SafeArrayAccessData(arr_const, &mut data as *mut _ as *mut *mut _).ok()?;
        let x = *data;
        let y = *data.add(1);
        let w = *data.add(2);
        let h = *data.add(3);
        let _ = SafeArrayUnaccessData(arr_const);
        Some(ScreenRect {
            x: x as i32,
            y: y as i32,
            width: w as i32,
            height: h as i32,
        })
    }
}

#[cfg(windows)]
pub use windows_impl::WindowsSelectionProber;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeProber {
        results: Mutex<Vec<Option<Selection>>>,
    }

    impl FakeProber {
        fn new(results: Vec<Option<Selection>>) -> Self {
            Self {
                results: Mutex::new(results.into_iter().rev().collect()),
            }
        }
    }

    impl SelectionProber for FakeProber {
        fn probe(&self) -> Option<Selection> {
            self.results.lock().unwrap().pop().flatten()
        }
    }

    fn make(text: &str) -> Selection {
        Selection {
            text: text.into(),
            rect: ScreenRect {
                x: 10,
                y: 20,
                width: 80,
                height: 16,
            },
            source_window: 42,
        }
    }

    #[test]
    fn fake_returns_queued_results_in_order() {
        let p = FakeProber::new(vec![Some(make("hello")), None, Some(make("world"))]);
        assert_eq!(p.probe().unwrap().text, "hello");
        assert!(p.probe().is_none());
        assert_eq!(p.probe().unwrap().text, "world");
        assert!(p.probe().is_none());
    }

    #[test]
    fn noop_prober_always_returns_none() {
        let p = NoopSelectionProber;
        assert!(p.probe().is_none());
        assert!(p.probe().is_none());
    }

    #[test]
    fn is_meaningful_rejects_empty_and_whitespace() {
        assert!(!is_meaningful(&make("")));
        assert!(!is_meaningful(&make("   ")));
        assert!(!is_meaningful(&make("\t\n  ")));
    }

    #[test]
    fn is_meaningful_accepts_real_text() {
        assert!(is_meaningful(&make("a")));
        assert!(is_meaningful(&make("hello world")));
        assert!(is_meaningful(&make("  padded  ")));
    }
}
