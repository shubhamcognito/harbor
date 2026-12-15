//! Optional blurred background: a second window behind the dock panel with Windows' blur-behind effect.
//! It owns the dock window, which keeps the dock drawn on top of it.
use windows::core::{s, w, BOOL};
use windows::Win32::Foundation::*;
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
            Some(Self { hwnd, last: None, shown: false })
        }
    }

    /// Moves the blur to `r` (screen pixels) with rounded corners, or hides it.
    pub fn set(&mut self, r: RECT, radius: i32, visible: bool) {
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
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let _ = SetWindowPos(self.hwnd, None, r.left, r.top, w, h, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW);
            SetWindowRgn(self.hwnd, Some(CreateRoundRectRgn(0, 0, w + 1, h + 1, radius * 2, radius * 2)), true);
            self.last = Some((r, radius));
            self.shown = true;
        }
    }
}
