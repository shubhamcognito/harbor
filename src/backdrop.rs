//! Blurred background: a second window behind the dock panel that shows the blurred desktop.
//! It owns the dock window, which keeps the dock drawn on top of it.
//!
//! On Windows 11 the blur is drawn with Windows' composition engine (a host-backdrop brush) and clipped to
//! exactly the dock's rounded rectangle, so it fills the panel edge to edge. Where that isn't available
//! (Windows 10), it falls back to the older blur-behind effect, which Windows can only clip to its own
//! corner shape, so that blur is pulled in a little to keep its corners inside the dock's curve.
use std::cell::RefCell;
use windows::core::{s, w, Interface, BOOL};
use windows::System::DispatcherQueueController;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{CompositionRoundedRectangleGeometry, Compositor, SpriteVisual};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_USE_HOSTBACKDROPBRUSH, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_DONOTROUND, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::{CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Vector2;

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

/// The blur drawn by the composition engine: a visual filled with the blurred desktop, clipped to a rounded rectangle.
struct Comp {
    _target: DesktopWindowTarget, // keeps the visual attached to the window
    visual: SpriteVisual,
    shape: CompositionRoundedRectangleGeometry,
}

enum Kind {
    Comp(Comp),
    BlurBehind { dwm_round: bool }, // Windows 11 rounds the corners (and so clips the blur) itself
}

pub struct Backdrop {
    pub hwnd: HWND,
    kind: Kind,
    last: Option<(RECT, i32)>,
    shown: bool,
}

thread_local! {
    // One compositor for all the docks; it needs a dispatcher queue on this (the UI) thread, kept alive here.
    static COMPOSITOR: RefCell<Option<(Compositor, DispatcherQueueController)>> = const { RefCell::new(None) };
}

fn compositor() -> Option<Compositor> {
    COMPOSITOR.with_borrow_mut(|c| {
        if c.is_none() {
            let opts = DispatcherQueueOptions {
                dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE, // COM is already set up on this thread
            };
            let queue = unsafe { CreateDispatcherQueueController(opts) }.ok()?;
            *c = Some((Compositor::new().ok()?, queue));
        }
        c.as_ref().map(|(comp, _)| comp.clone())
    })
}

extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Moving onto a screen with another scale: Windows' default would resize the window by the scale ratio,
    // which leaves a mismatched rectangle behind the dock. The dock sizes it in pixels itself.
    if m == WM_DPICHANGED {
        return LRESULT(0);
    }
    // Windows only paints the blurred desktop behind windows that look active. This window never takes
    // focus (it's behind the dock), so it always tells Windows it's active.
    if m == WM_NCACTIVATE {
        return unsafe { DefWindowProcW(h, m, WPARAM(1), lp) };
    }
    unsafe { DefWindowProcW(h, m, wp, lp) }
}

unsafe fn create_window(instance: HINSTANCE, class: windows::core::PCWSTR, background: HBRUSH, ex: WINDOW_EX_STYLE) -> Option<HWND> {
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(proc),
        hInstance: instance,
        hbrBackground: background,
        lpszClassName: class,
        ..Default::default()
    };
    RegisterClassExW(&wc);
    CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT | ex,
        class,
        w!(""),
        WS_POPUP,
        0, 0, 1, 1,
        None, None, Some(instance), None,
    )
    .ok()
}

impl Backdrop {
    pub fn new(instance: HINSTANCE) -> Option<Self> {
        unsafe { Self::new_comp(instance).or_else(|| Self::new_blur_behind(instance)) }
    }

    /// Composition blur (Windows 11): a window with no pixels of its own, showing only the clipped blur visual.
    unsafe fn new_comp(instance: HINSTANCE) -> Option<Self> {
        let compositor = compositor()?;
        let hwnd = create_window(instance, w!("HarborBackdropComp"), HBRUSH::default(), WS_EX_NOREDIRECTIONBITMAP)?;
        let built = (|| -> windows::core::Result<Comp> {
            // Lets the window use the blurred desktop; Windows 10 refuses this attribute.
            let on = BOOL(1);
            DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as *const _, 4)?;
            // The clip does the rounding: no system corners or border on top of it.
            let pref = DWMWCP_DONOTROUND;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const _ as *const _, std::mem::size_of_val(&pref) as u32);
            let none: u32 = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &none as *const _ as *const _, 4);

            let interop: ICompositorDesktopInterop = compositor.cast()?;
            let target = interop.CreateDesktopWindowTarget(hwnd, false)?;
            let visual = compositor.CreateSpriteVisual()?;
            visual.SetBrush(&compositor.CreateHostBackdropBrush()?)?;
            let shape = compositor.CreateRoundedRectangleGeometry()?;
            visual.SetClip(&compositor.CreateGeometricClipWithGeometry(&shape)?)?;
            target.SetRoot(&visual)?;
            Ok(Comp { _target: target, visual, shape })
        })();
        match built {
            Ok(comp) => {
                let _ = SendMessageW(hwnd, WM_NCACTIVATE, Some(WPARAM(1)), Some(LPARAM(0)));
                Some(Self { hwnd, kind: Kind::Comp(comp), last: None, shown: false })
            }
            Err(_) => {
                let _ = DestroyWindow(hwnd);
                None
            }
        }
    }

    /// Older blur-behind effect (Windows 10, or when the composition blur can't be set up).
    unsafe fn new_blur_behind(instance: HINSTANCE) -> Option<Self> {
        // Black = see-through under the blur.
        let hwnd = create_window(instance, w!("HarborBackdrop"), HBRUSH(GetStockObject(BLACK_BRUSH).0), WINDOW_EX_STYLE(0))?;
        let f = GetProcAddress(GetModuleHandleW(w!("user32.dll")).ok()?, s!("SetWindowCompositionAttribute"))?;
        let f: SetWca = std::mem::transmute(f);
        let mut accent = AccentPolicy { state: ACCENT_ENABLE_BLURBEHIND, flags: 0, color: 0, anim: 0 };
        let mut data = CompositionData { attr: WCA_ACCENT_POLICY, data: &mut accent as *mut _ as *mut _, size: std::mem::size_of::<AccentPolicy>() };
        let _ = f(hwnd, &mut data);
        // Windows 11 draws this blur over the window's whole rectangle and ignores a window region, which
        // leaves square corners poking out behind the dock. Its own corner rounding does clip the blur.
        let pref = DWMWCP_ROUND;
        let dwm_round = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const _ as *const _, std::mem::size_of_val(&pref) as u32).is_ok();
        // With rounding comes a 1 px system border, which would show as a second outline inside the dock's.
        let none: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &none as *const _ as *const _, 4);
        Some(Self { hwnd, kind: Kind::BlurBehind { dwm_round }, last: None, shown: false })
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
            let b = match &self.kind {
                Kind::Comp(c) => {
                    // Exactly the panel: the clip gives it the dock's own corners.
                    let size = Vector2 { X: (r.right - r.left) as f32, Y: (r.bottom - r.top) as f32 };
                    let _ = c.visual.SetSize(size);
                    let _ = c.shape.SetSize(size);
                    let _ = c.shape.SetCornerRadius(Vector2 { X: radius as f32, Y: radius as f32 });
                    r
                }
                Kind::BlurBehind { dwm_round: true } => {
                    // Windows rounds by 8 px (at 100%), less than the dock's corners: pull the blur in just enough that
                    // its corners stay inside the dock's curve. Corner centres (R - d - r) apart on both axes must
                    // satisfy sqrt(2) * (R - d - r) + r <= R, so d >= (R - r) * (1 - 1/sqrt(2)).
                    let sys = 8.0 * scale;
                    let d = ((radius as f32 - sys).max(0.0) * (1.0 - std::f32::consts::FRAC_1_SQRT_2)).ceil() as i32 + 1;
                    RECT { left: r.left + d, top: r.top + d, right: r.right - d, bottom: r.bottom - d }
                }
                Kind::BlurBehind { dwm_round: false } => r,
            };
            let (w, h) = (b.right - b.left, b.bottom - b.top);
            let _ = SetWindowPos(self.hwnd, None, b.left, b.top, w, h, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW);
            if let Kind::BlurBehind { dwm_round: false } = self.kind {
                // Windows 10: no system rounding, but it does clip the blur to a window region.
                SetWindowRgn(self.hwnd, Some(CreateRoundRectRgn(0, 0, w + 1, h + 1, radius * 2, radius * 2)), true);
            }
            self.last = Some((r, radius));
            self.shown = true;
        }
    }
}
