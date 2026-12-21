//! Foreground-window introspection. Returns the lowercase basename of the
//! .exe owning the currently focused window, or `None` if the foreground is
//! unknown / Murmel itself.

/// Cargo bin name; we filter our own .exe out so that focusing the Murmel
/// settings or overlay before pressing the hotkey is treated as "no app
/// rule" rather than matching a rule that happens to be named `whisper.exe`.
const SELF_EXE: &str = "whisper.exe";

#[cfg(windows)]
pub fn focused_exe_name() -> Option<String> {
    use windows::Win32::Foundation::{CloseHandle, HWND, MAX_PATH};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid as *mut u32));
        if pid == 0 {
            return None;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; MAX_PATH as usize];
        let mut size = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut size as *mut u32,
        );
        let _ = CloseHandle(handle);
        if res.is_err() || size == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..size as usize]);
        let basename = std::path::Path::new(&path)
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_ascii_lowercase())?;
        if basename == SELF_EXE {
            return None;
        }
        Some(basename)
    }
}

#[cfg(not(windows))]
pub fn focused_exe_name() -> Option<String> {
    None
}

/// Raw handle of the current foreground window, or `None` if there is none
/// (e.g. while the desktop switches). Used to notice that focus moved to
/// another window between the end of a dictation and the paste.
#[cfg(windows)]
pub fn foreground_hwnd() -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        None
    } else {
        Some(hwnd.0 as isize)
    }
}

#[cfg(not(windows))]
pub fn foreground_hwnd() -> Option<isize> {
    None
}
