//! Hides the Windows taskbar (all monitors) and puts it back exactly as it was.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_GETSTATE, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, FindWindowW, IsWindowVisible, ShowWindow, SW_HIDE, SW_SHOW};

static ORIGINAL_STATE: AtomicUsize = AtomicUsize::new(usize::MAX);
static HIDDEN: AtomicBool = AtomicBool::new(false);

fn tray_windows() -> Vec<HWND> {
    let mut out = Vec::new();
    unsafe {
        if let Ok(h) = FindWindowW(w!("Shell_TrayWnd"), None) {
            out.push(h);
        }
        let mut after: Option<HWND> = None;
        while let Ok(h) = FindWindowExW(None, after, w!("Shell_SecondaryTrayWnd"), None) {
            out.push(h);
            after = Some(h);
        }
    }
    out
}

fn appbar(msg: u32, state: usize) -> usize {
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: tray_windows().first().copied().unwrap_or_default(),
        lParam: LPARAM(state as isize),
        ..Default::default()
    };
    unsafe { SHAppBarMessage(msg, &mut abd) }
}

/// Turn on auto-hide (so apps get the full screen) and hide every taskbar window.
pub fn hide() {
    if ORIGINAL_STATE.load(Ordering::SeqCst) == usize::MAX {
        ORIGINAL_STATE.store(appbar(ABM_GETSTATE, 0), Ordering::SeqCst);
    }
    appbar(ABM_SETSTATE, ABS_AUTOHIDE as usize);
    for h in tray_windows() {
        unsafe { let _ = ShowWindow(h, SW_HIDE); }
    }
    HIDDEN.store(true, Ordering::SeqCst);
}

/// Explorer re-shows the taskbar now and then (after turning auto-hide on, display changes, waking up).
/// Called when any window is shown: if it's a taskbar and we're hiding them, hide it again.
pub fn on_shown(h: HWND) {
    if HIDDEN.load(Ordering::SeqCst) && tray_windows().contains(&h) {
        unsafe { let _ = ShowWindow(h, SW_HIDE); }
    }
}

/// Safety net for a missed event: hides any taskbar that's visible while the dock runs.
pub fn enforce() {
    if !HIDDEN.load(Ordering::SeqCst) {
        return;
    }
    for h in tray_windows() {
        if unsafe { IsWindowVisible(h) }.as_bool() {
            unsafe { let _ = ShowWindow(h, SW_HIDE); }
        }
    }
}

/// Safe to call many times (exit, Ctrl+C, panic): only the first call does work.
pub fn restore() {
    if !HIDDEN.swap(false, Ordering::SeqCst) {
        return;
    }
    let orig = ORIGINAL_STATE.load(Ordering::SeqCst);
    if orig != usize::MAX {
        appbar(ABM_SETSTATE, orig);
    }
    for h in tray_windows() {
        unsafe { let _ = ShowWindow(h, SW_SHOW); }
    }
}
