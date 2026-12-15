//! The taskbar's hidden-icons flyout (the ^ next to the clock), opened from the dock.
//!
//! The flyout belongs to Explorer's taskbar, so the dock presses the taskbar's own ^ button through
//! UI Automation, then moves the flyout above the dock's button. While the taskbar is hidden its buttons
//! can't be looked up, but a button found while it was showing still works: grab it before hiding the
//! taskbar, and if it goes stale (Explorer restarted), show the taskbar for a moment to find it again.
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::taskbar;

pub const PLACE_TIMER: usize = 5;

thread_local! {
    static BUTTON: RefCell<Option<IUIAutomationInvokePattern>> = const { RefCell::new(None) };
    /// Where to put the flyout once it shows: centre x and top y of the dock's ^ (screen pixels), and tries left.
    static PENDING: Cell<Option<(i32, i32, u32)>> = const { Cell::new(None) };
}

/// The taskbar's ^ button. Its accessible name is localized ("Show Hidden Icons" in English), so prefer
/// a name that says hidden, else take the first plain tray button, which is where the ^ sits.
fn find_button() -> Option<IUIAutomationInvokePattern> {
    unsafe {
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let tray = FindWindowW(w!("Shell_TrayWnd"), None).ok()?;
        let root = uia.ElementFromHandle(tray).ok()?;
        let cond = uia.CreatePropertyCondition(UIA_ClassNamePropertyId, &VARIANT::from("SystemTray.NormalButton")).ok()?;
        let all = root.FindAll(TreeScope_Descendants, &cond).ok()?;
        let n = all.Length().ok()?;
        let mut pick = None;
        for i in 0..n {
            let Ok(el) = all.GetElement(i) else { continue };
            let name = el.CurrentName().map(|b| b.to_string().to_lowercase()).unwrap_or_default();
            if name.contains("hidden") {
                pick = Some(el);
                break;
            }
            if pick.is_none() {
                pick = Some(el);
            }
        }
        pick?.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).ok()
    }
}

/// Finds the taskbar's ^ while the taskbar is showing. Call before hiding it.
pub fn grab() {
    BUTTON.set(find_button());
}

/// Lets go of the taskbar's ^. Call before the dock's thread ends: released any later (while the process
/// shuts down), UI Automation waits on threads that are already gone and the dock never exits.
pub fn release() {
    BUTTON.set(None);
}

fn press() -> bool {
    BUTTON.with(|b| b.borrow().as_ref().is_some_and(|p| unsafe { p.Invoke() }.is_ok()))
}

fn flyout() -> Option<HWND> {
    unsafe { FindWindowW(w!("TopLevelWindowForOverflowXamlIsland"), None).ok() }
}

pub fn flyout_visible() -> bool {
    flyout().is_some_and(|h| unsafe { IsWindowVisible(h) }.as_bool())
}

/// Opens the flyout above (`x`, `top`), or closes it if it's open. Returns true when it's opening;
/// then call `place()` on `PLACE_TIMER` until it returns true.
pub fn toggle(x: i32, top: i32) -> bool {
    let opening = !flyout_visible();
    if !press() {
        // Not grabbed yet, or stale after an Explorer restart: show the taskbar for a moment to find it.
        let found = taskbar::peek(|| {
            let start = Instant::now();
            loop {
                if let Some(b) = find_button() {
                    break Some(b);
                }
                if start.elapsed() > Duration::from_millis(1500) {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        BUTTON.set(found);
        if !press() {
            return false;
        }
    }
    if opening {
        PENDING.set(Some((x, top, 60)));
    }
    opening
}

/// Moves the flyout above the dock's ^ once it has appeared. True when there's nothing left to do.
pub fn place() -> bool {
    let Some((x, top, tries)) = PENDING.get() else { return true };
    let Some(h) = flyout().filter(|&h| unsafe { IsWindowVisible(h) }.as_bool()) else {
        if tries == 0 {
            PENDING.set(None);
            return true;
        }
        PENDING.set(Some((x, top, tries - 1)));
        return false;
    };
    PENDING.set(None);
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        let (w, ht) = (r.right - r.left, r.bottom - r.top);
        let mon = MonitorFromPoint(POINT { x, y: top }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let m = mi.rcMonitor;
        let gap = 8 * windows::Win32::UI::HiDpi::GetDpiForWindow(h).max(96) as i32 / 96;
        let left = (x - w / 2).clamp(m.left + gap, (m.right - w - gap).max(m.left + gap));
        let y = (top - ht - gap).max(m.top);
        let _ = SetWindowPos(h, None, left, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
    true
}
