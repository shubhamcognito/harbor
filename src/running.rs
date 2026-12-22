//! Running app windows: list them like the taskbar does, focus/minimize/close, and watch for changes.
use std::cell::Cell;
use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const REFRESH_TIMER: usize = 1;

pub struct Win {
    pub hwnd: HWND,
    pub aumid: Option<String>,
    pub exe: Option<String>,
    pub ids: Vec<String>, // lowercase aumid and exe path
}

/// Top-level app windows in z-order (front first), filtered the way the taskbar filters them.
pub fn list(own: HWND) -> Vec<Win> {
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize));
    }
    all.into_iter().filter(|&h| h != own && is_app_window(h)).filter_map(describe).collect()
}

extern "system" fn collect(h: HWND, lp: LPARAM) -> BOOL {
    unsafe { (*(lp.0 as *mut Vec<HWND>)).push(h) };
    TRUE
}

fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn is_app_window(h: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() || GetWindowTextLengthW(h) == 0 {
            return false;
        }
        if GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return false;
        }
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let app = ex & WS_EX_APPWINDOW.0 != 0;
        if !app && ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0 {
            return false;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
        cloaked == 0 && !matches!(class_name(h).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
    }
}

fn describe(h: HWND) -> Option<Win> {
    let aumid = window_aumid(h);
    let exe = process_exe(h);
    // Store apps live inside ApplicationFrameHost; without an AppUserModelID we can't tell them apart.
    if aumid.is_none() && exe.as_deref().map_or(true, |e| e.to_lowercase().ends_with("applicationframehost.exe")) {
        return None;
    }
    let ids = [&aumid, &exe].into_iter().flatten().map(|s| s.to_lowercase()).collect();
    Some(Win { hwnd: h, aumid, exe, ids })
}

fn window_aumid(h: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(h).ok()?;
        let s = store.GetValue(&PKEY_AppUserModel_ID).ok()?.to_string();
        (!s.is_empty()).then_some(s)
    }
}

fn process_exe(h: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(hp, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(hp);
        ok.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// The unread count an app shows in this window's title. (Windows has no way to read taskbar badges.)
pub fn unread(h: HWND) -> u32 {
    let mut buf = [0u16; 512];
    // For another process's window this reads the title Windows keeps, so a hung app can't block it.
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    unread_in_title(&String::from_utf16_lossy(&buf[..n.max(0) as usize]))
}

/// Two styles: "(3) Chat" at the start, and Slack's "general - Team - 3 new items - Slack".
fn unread_in_title(title: &str) -> u32 {
    let count = |s: &str| s.strip_suffix('+').unwrap_or(s).parse::<u32>().ok();
    let lead = title.trim_start().strip_prefix('(').and_then(|t| t.split_once(')')).and_then(|(n, _)| count(n));
    // From the end: the channel name comes first and could say anything.
    let slack = || title.rsplit(" - ").find_map(|part| part.strip_suffix(" new items").or_else(|| part.strip_suffix(" new item")).and_then(count));
    lead.or_else(slack).unwrap_or(0)
}

/// Whether a minimized window was maximized before it was minimized (so it should come back maximized,
/// as it does from the taskbar, rather than at its normal size, which is what SW_RESTORE gives).
fn was_maximized(h: HWND) -> bool {
    let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { GetWindowPlacement(h, &mut wp).is_ok() && (wp.flags & WPF_RESTORETOMAXIMIZED) == WPF_RESTORETOMAXIMIZED }
}

/// Clicking an app in the dock: if all its windows are minimized (say, the dock just minimized
/// them), bring them all back, each as it was; otherwise bring its first window forward.
pub fn activate_app(windows: &[HWND]) {
    let Some(&first) = windows.first() else { return };
    unsafe {
        if windows.iter().all(|&h| IsIconic(h).as_bool()) {
            for &h in windows.iter().skip(1).rev() {
                let _ = ShowWindowAsync(h, if was_maximized(h) { SW_SHOWMAXIMIZED } else { SW_SHOWNOACTIVATE });
            }
        }
    }
    activate(first);
}

pub fn activate(h: HWND) {
    unsafe {
        let minimized = IsIconic(h).as_bool();
        if minimized {
            let _ = ShowWindowAsync(h, if was_maximized(h) { SW_SHOWMAXIMIZED } else { SW_RESTORE });
        }
        if !SetForegroundWindow(h).as_bool() || GetForegroundWindow() != h {
            // With `true` (the Alt+Tab switch) Windows also restores a minimized window, at its normal
            // size, which would undo the maximize above; that one only needs bringing forward.
            SwitchToThisWindow(h, !minimized);
        }
    }
}

pub fn minimize(h: HWND) {
    unsafe { let _ = ShowWindowAsync(h, SW_MINIMIZE); }
}

pub fn close(h: HWND) {
    unsafe { let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)); }
}

/// True when the foreground window is a borderless fullscreen app (video, game) on the main screen.
/// True when the app in front fills `monitor` (a video or game), so that screen's dock should get out of the way.
pub fn foreground_fullscreen(monitor: HMONITOR) -> bool {
    unsafe {
        let h = GetForegroundWindow();
        if h.is_invalid() || IsZoomed(h).as_bool() || matches!(class_name(h).as_str(), "Progman" | "WorkerW") {
            return false;
        }
        let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
        if style & WS_CAPTION.0 == WS_CAPTION.0 {
            return false;
        }
        if MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) != monitor {
            return false;
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(monitor, &mut mi).as_bool() {
            return false;
        }
        let mut r = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

thread_local! {
    static NOTIFY: Cell<isize> = const { Cell::new(0) };
}

/// Calls back (via a short timer on `hwnd`) whenever windows open, close, hide, minimize or change focus.
pub fn watch(hwnd: HWND) {
    NOTIFY.set(hwnd.0 as isize);
    let ranges = [
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
        (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
    ];
    for (a, b) in ranges {
        unsafe { SetWinEventHook(a, b, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS) };
    }
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, obj: i32, child: i32, _: u32, _: u32) {
    if obj == OBJID_WINDOW.0 && child == CHILDID_SELF as i32 {
        if event == EVENT_OBJECT_SHOW {
            crate::taskbar::on_shown(hwnd); // Windows brought the taskbar back: hide it again
        }
        // Coalesce bursts of events into one refresh 80 ms later.
        let _ = SetTimer(Some(HWND(NOTIFY.get() as *mut _)), REFRESH_TIMER, 80, None);
    }
}

#[cfg(test)]
mod tests {
    use super::unread_in_title;

    #[test]
    fn counts_in_titles() {
        for (title, n) in [
            ("! someone (DM) - Team - 1 new item - Slack", 1),
            ("* general (Channel) - Team - 12 new items - Slack", 12),
            ("someone (DM) - Team - Slack", 0),
            ("(3) WhatsApp", 3),
            ("(99+) Chat | Microsoft Teams", 99),
            ("(draft) notes.txt - Notepad", 0),
            ("report (2).pdf - Reader", 0),
            ("() x", 0),
            ("", 0),
        ] {
            assert_eq!(unread_in_title(title), n, "{title}");
        }
    }
}
