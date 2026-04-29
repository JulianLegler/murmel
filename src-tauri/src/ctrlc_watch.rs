//! Detects "Ctrl+C twice within 500 ms" via a Win32 low-level keyboard hook.
//!
//! The first Ctrl+C is always passed through (the foreground app performs the
//! native copy). The second Ctrl+C, if it lands inside the window, fires a
//! `DoubleTap` event. Self-injected keystrokes (LLKHF_INJECTED) are ignored,
//! and the hook is suspended while the dictation hotkey is held (passed in
//! via `recording_flag`).
//!
//! Hook callback timing: kept under a few microseconds — only timestamp
//! comparisons, atomic loads, and a non-blocking channel send. Anything
//! heavier (clipboard read, Tauri event emit) happens in the consumer task
//! that drains the receiver.

#[derive(Debug, Clone, Copy)]
pub enum CtrlCEvent {
    DoubleTap,
}

#[cfg(windows)]
pub use windows_impl::CtrlCWatch;

#[cfg(not(windows))]
pub struct CtrlCWatch;

#[cfg(not(windows))]
impl CtrlCWatch {
    pub fn start(
        _tx: tokio::sync::mpsc::UnboundedSender<CtrlCEvent>,
        _recording_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> std::io::Result<Self> {
        Ok(Self)
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::CtrlCEvent;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use tokio::sync::mpsc::UnboundedSender;
    use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_C, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW,
        SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
        KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_QUIT,
        WM_SYSKEYDOWN,
    };

    const DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(500);
    const REPEAT_FILTER: Duration = Duration::from_millis(30);

    struct HookState {
        tx: UnboundedSender<CtrlCEvent>,
        recording_flag: Arc<AtomicBool>,
        last_ctrlc_at: Option<Instant>,
        last_c_at: Option<Instant>,
    }

    static HOOK_STATE: OnceLock<Mutex<HookState>> = OnceLock::new();

    pub struct CtrlCWatch {
        thread_id: Arc<AtomicU32>,
        join: Option<JoinHandle<()>>,
    }

    impl CtrlCWatch {
        pub fn start(
            tx: UnboundedSender<CtrlCEvent>,
            recording_flag: Arc<AtomicBool>,
        ) -> std::io::Result<Self> {
            // Install the shared state. Calling start() while another watcher is
            // still alive would replace the state mid-flight (the old hook thread
            // would observe the new tx). Callers MUST drop any prior CtrlCWatch
            // before calling start() again. We do not enforce this invariant in
            // code (single-watcher use is the only supported pattern in lib.rs).
            let new_state = HookState {
                tx,
                recording_flag,
                last_ctrlc_at: None,
                last_c_at: None,
            };
            match HOOK_STATE.get() {
                Some(lock) => *lock.lock().unwrap() = new_state,
                None => {
                    let _ = HOOK_STATE.set(Mutex::new(new_state));
                }
            }

            let thread_id = Arc::new(AtomicU32::new(0));
            let thread_id_for_thread = thread_id.clone();
            let ready = std::sync::Arc::new(std::sync::Barrier::new(2));
            let ready_for_thread = ready.clone();
            let join = std::thread::Builder::new()
                .name("ctrlc-watch".into())
                .spawn(move || {
                    // SAFETY: SetWindowsHookExW + GetMessageW + UnhookWindowsHookEx must run on the
                    // same thread; this thread owns the hook for its full lifetime.
                    unsafe {
                        let h_module = match GetModuleHandleW(None) {
                            Ok(h) => h,
                            Err(e) => {
                                tracing::warn!(error = ?e, "ctrlc_watch: GetModuleHandleW failed");
                                ready_for_thread.wait();
                                return;
                            }
                        };
                        let hook = match SetWindowsHookExW(
                            WH_KEYBOARD_LL,
                            Some(hook_proc),
                            HINSTANCE(h_module.0),
                            0,
                        ) {
                            Ok(h) => h,
                            Err(e) => {
                                tracing::warn!(error = ?e, "ctrlc_watch: SetWindowsHookExW failed");
                                ready_for_thread.wait();
                                return;
                            }
                        };
                        thread_id_for_thread
                            .store(get_current_thread_id(), Ordering::Release);
                        ready_for_thread.wait();

                        let mut msg = MSG::default();
                        loop {
                            let r = GetMessageW(&mut msg, None, 0, 0);
                            if r.0 <= 0 {
                                break;
                            }
                            let _ = TranslateMessage(&msg);
                            let _ = DispatchMessageW(&msg);
                        }
                        let _ = UnhookWindowsHookEx(hook);
                    }
                })?;
            ready.wait();
            Ok(Self {
                thread_id,
                join: Some(join),
            })
        }
    }

    impl Drop for CtrlCWatch {
        fn drop(&mut self) {
            let tid = self.thread_id.load(Ordering::Acquire);
            if tid != 0 {
                // SAFETY: tid was written by the hook thread before it entered GetMessageW
                // (synchronised via the start() barrier). WM_QUIT touches no window handles.
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }

    fn get_current_thread_id() -> u32 {
        // SAFETY: GetCurrentThreadId is FFI-safe; reads thread-local state and never fails.
        unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }
    }

    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code < 0 {
            return CallNextHookEx(None, code, wparam, lparam);
        }
        // SAFETY: For WH_KEYBOARD_LL, lparam is always a valid pointer to a KBDLLHOOKSTRUCT
        // for the duration of this callback, per MSDN.
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let injected = (info.flags.0 & LLKHF_INJECTED.0) != 0;
        let msg = wparam.0 as u32;
        let is_keydown = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;

        if injected || !is_keydown || info.vkCode != VK_C.0 as u32 {
            return CallNextHookEx(None, code, wparam, lparam);
        }
        let down = |vk: u16| (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0;
        let ctrl = down(VK_CONTROL.0);
        let shift = down(VK_SHIFT.0);
        let menu = down(VK_MENU.0);
        let lwin = down(VK_LWIN.0);
        let rwin = down(VK_RWIN.0);
        if !ctrl || shift || menu || lwin || rwin {
            return CallNextHookEx(None, code, wparam, lparam);
        }
        if let Some(state_lock) = HOOK_STATE.get() {
            // try_lock to stay non-blocking — the OS enforces a 300 ms timeout on
            // this callback. The only contention point is start() updating
            // HOOK_STATE, which takes microseconds. A skipped keystroke just means
            // the user gets one normal Ctrl+C without the watcher noticing.
            if let Ok(mut state) = state_lock.try_lock() {
                let now = Instant::now();
                if let Some(last_c) = state.last_c_at {
                    if now.duration_since(last_c) < REPEAT_FILTER {
                        return CallNextHookEx(None, code, wparam, lparam);
                    }
                }
                state.last_c_at = Some(now);
                let suspended = state.recording_flag.load(Ordering::Acquire);
                if !suspended {
                    if let Some(prev) = state.last_ctrlc_at {
                        if now.duration_since(prev) <= DOUBLE_TAP_WINDOW {
                            let _ = state.tx.send(CtrlCEvent::DoubleTap);
                            // Reset so a third tap within the window starts a new "first tap"
                            // instead of immediately firing again.
                            state.last_ctrlc_at = None;
                            return CallNextHookEx(None, code, wparam, lparam);
                        }
                    }
                    state.last_ctrlc_at = Some(now);
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}
