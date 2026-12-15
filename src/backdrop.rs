//! Optional blurred background: a second window behind the dock panel with Windows' blur-behind effect.
//! It owns the dock window, which keeps the dock drawn on top of it.
use windows::core::{s, w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::*;

#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    color: u32,
    anim: u32,
}
#[repr(C)]
struct CompositionData {
    attr: u32,
    data: *mut core::ffi::c_void,
    size: usize,
}
type SetWca = unsafe extern "system" fn(HWND, *mut CompositionData) -> BOOL;

const ACCENT_ENABLE_BLURBEHIND: u32 = 3;
const WCA_ACCENT_POLICY: u32 = 19;

pub struct Backdrop {
    pub hwnd: HWND,
    last: Option<(RECT, i32)>,
    shown: bool,
    dwm_round: bool, // Windows 11 rounds the corners (and so clips the blur) itself
}

extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Moving onto a screen with another scale: Windows' default would resize the window by the scale ratio,
    // which leaves a mismatched rectangle behind the dock. The dock sizes it in pixels itself.
    if m == WM_DPICHANGED {
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(h, m, wp, lp) }
}

impl Backdrop {
    pub fn new(instance: HINSTANCE) -> Option<Self> {
        unsafe {
            let class = w!("RustDockBackdrop");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(proc),
                hInstance: instance,
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0), // black = see-through under blur
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
                class,
                w!(""),
                WS_POPUP,
                0, 0, 1, 1,
                None, None, Some(instance), None,
            )
            .ok()?;
            let f = GetProcAddress(GetModuleHandleW(w!("user32.dll")).ok()?, s!("SetWindowCompositionAttribute"))?;
            let f: SetWca = std::mem::transmute(f);
            let mut accent = AccentPolicy { state: ACCENT_ENABLE_BLURBEHIND, flags: 0, color: 0, anim: 0 };
            let mut data = CompositionData { attr: WCA_ACCENT_POLICY, data: &mut accent as *mut _ as *mut _, size: std::mem::size_of::<AccentPolicy>() };
            let _ = f(hwnd, &mut data);
            // Windows 11 draws the blur over the window's whole rectangle and ignores a window region, which
            // leaves square corners poking out behind the dock. Its own corner rounding does clip the blur.
            let pref = DWMWCP_ROUND;
            let dwm_round = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const _ as *const _, std::mem::size_of_val(&pref) as u32).is_ok();
            // With rounding comes a 1 px system border, which would show as a second outline inside the dock's.
            let none: u32 = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &none as *const _ as *const _, 4);
            Some(Self { hwnd, last: None, shown: false, dwm_round })
        }
    }

    /// Moves the blur to `r` (screen pixels, the dock panel) with corners of `radius` pixels, or hides it.
    /// `scale` is the screen's scale (1.0 = 100%).
    pub fn set(&mut self, r: RECT, radius: i32, scale: f32, visible: bool) {
        unsafe {
            if !visible {
                if self.shown {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                    self.shown = false;
                }
                return;
            }
            if self.shown && self.last == Some((r, radius)) {
                return;
            }
            let mut b = r;
            if self.dwm_round {
                // Windows rounds by 8 px (at 100%), less than the dock's corners: pull the blur in just enough that
                // its corners stay inside the dock's curve. Corner centres (R - d - r) apart on both axes must
                // satisfy sqrt(2) * (R - d - r) + r <= R, so d >= (R - r) * (1 - 1/sqrt(2)).
                let sys = 8.0 * scale;
                let d = ((radius as f32 - sys).max(0.0) * (1.0 - std::f32::consts::FRAC_1_SQRT_2)).ceil() as i32 + 1;
                b = RECT { left: r.left + d, top: r.top + d, right: r.right - d, bottom: r.bottom - d };
            }
            let (w, h) = (b.right - b.left, b.bottom - b.top);
            let _ = SetWindowPos(self.hwnd, None, b.left, b.top, w, h, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW);
            if !self.dwm_round {
                // Windows 10: no system rounding, but it does clip the blur to a window region.
                SetWindowRgn(self.hwnd, Some(CreateRoundRectRgn(0, 0, w + 1, h + 1, radius * 2, radius * 2)), true);
            }
            self.last = Some((r, radius));
            self.shown = true;
        }
    }
}
