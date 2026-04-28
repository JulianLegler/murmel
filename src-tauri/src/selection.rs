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
        // Either way, treat as best-effort: if a real failure occurs, the
        // CoCreateInstance below will surface it.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;

        let focused = automation.GetFocusedElement().ok()?;
        let pattern_unk = focused.GetCurrentPattern(UIA_TextPatternId).ok()?;
        let pattern: IUIAutomationTextPattern = pattern_unk.cast().ok()?;

        let ranges = pattern.GetSelection().ok()?;
        let count = ranges.Length().ok()?;
        if count == 0 {
            return None;
        }
        let range = ranges.GetElement(0).ok()?;

        let bstr = range.GetText(MAX_SELECTION_CHARS).ok()?;
        let text = bstr.to_string();
        if text.trim().is_empty() {
            return None;
        }

        let rects = range.GetBoundingRectangles().ok()?;
        let rect = first_rect_from_safearray(rects)?;

        let hwnd: HWND = GetForegroundWindow();
        Some(Selection {
            text,
            rect,
            source_window: hwnd.0 as i64,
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
