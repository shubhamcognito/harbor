//! The dock's right-click menu: a frosted panel drawn like the dock, with a big red Close button at
//! the bottom, closest to the pointer, so closing an app is one easy click.
//!
//! Like a Windows menu it runs its own message loop until something is picked or it's dismissed
//! (Esc, a click anywhere else, or switching to another window).
use std::cell::Cell;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::backdrop::Backdrop;
use crate::gfx::{rect, rgba, Font, Gfx, Rect};

const WM_MOUSELEAVE: u32 = 0x02A3; // not exported by the windows crate

/// One row of the menu.
pub struct Entry {
    pub id: u32,
    pub text: String,
    pub checked: bool,
}

impl Entry {
    pub fn new(id: u32, text: &str) -> Self {
        Self { id, text: text.into(), checked: false }
    }
    pub fn checked(id: u32, text: &str, on: bool) -> Self {
        Self { id, text: text.into(), checked: on }
    }
}

pub struct Spec {
    /// Shown small at the top, e.g. the app's name.
    pub title: Option<String>,
    /// Rows from top to bottom; `None` is a separator line.
    pub rows: Vec<Option<Entry>>,
    /// The red button at the bottom: (command id, label).
    pub close: Option<(u32, String)>,
}

// Sizes in DIPs.
const W: f32 = 236.0;
const PAD: f32 = 6.0;
const TITLE_H: f32 = 28.0;
const ROW_H: f32 = 32.0;
const SEP_H: f32 = 9.0;
const BUTTON_H: f32 = 44.0;
const RADIUS: f32 = 12.0;

enum Part {
    Row(usize, Rect),
    Sep(Rect),
    Close(Rect),
}

fn parts(spec: &Spec) -> (Vec<Part>, f32) {
    let mut out = Vec::new();
    let mut y = PAD + if spec.title.is_some() { TITLE_H } else { 0.0 };
    for (i, r) in spec.rows.iter().enumerate() {
        let h = if r.is_some() { ROW_H } else { SEP_H };
        let b = rect(PAD, y, W - PAD, y + h);
        out.push(if r.is_some() { Part::Row(i, b) } else { Part::Sep(b) });
        y += h;
    }
    if spec.close.is_some() {
        y += PAD;
        out.push(Part::Close(rect(PAD + 2.0, y, W - PAD - 2.0, y + BUTTON_H)));
        y += BUTTON_H + 2.0;
    }
    (out, y + PAD)
}

/// What can be clicked, in order from top to bottom: Some(row index) or None for the Close button.
fn targets(spec: &Spec, parts: &[Part]) -> Vec<(Option<usize>, Rect)> {
    parts
        .iter()
        .filter_map(|p| match p {
            Part::Row(i, r) if spec.rows[*i].is_some() => Some((Some(*i), *r)),
            Part::Close(r) => Some((None, *r)),
            _ => None,
        })
        .collect()
}

thread_local! {
    static DISMISSED: Cell<bool> = const { Cell::new(false) };
}

extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        // Another window became active: close, like a Windows menu does.
        WM_ACTIVATE if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE => DISMISSED.with(|d| d.set(true)),
        WM_DPICHANGED => return LRESULT(0),
        _ => {}
    }
    unsafe { DefWindowProcW(h, m, wp, lp) }
}

/// Shows the menu above `at` (screen pixels) and returns the picked command id, or None.
pub fn run(owner: HWND, at: POINT, spec: &Spec) -> Option<u32> {
    unsafe {
        let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()?.into();
        let class = w!("HarborMenu");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let dpi = GetDpiForWindow(owner).max(96) as f32;
        let sc = dpi / 96.0;
        let (parts, h) = parts(spec);
        let (wpx, hpx) = ((W * sc).round() as i32, (h * sc).round() as i32);
        // Centred above the pointer, kept on its screen.
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut mi);
        let m = mi.rcMonitor;
        let gap = (8.0 * sc) as i32;
        let x = (at.x - wpx / 2).clamp(m.left + gap, (m.right - wpx - gap).max(m.left));
        let y = (at.y - gap - hpx).max(m.top + gap);
        let place = RECT { left: x, top: y, right: x + wpx, bottom: y + hpx };

        // The blur behind it, the same as the dock's; the menu is owned by it so it stays on top.
        let mut backdrop = Backdrop::new(instance);
        if let Some(b) = &mut backdrop {
            b.set(place, (RADIUS * sc).round() as i32, sc, true);
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP,
            class,
            w!(""),
            WS_POPUP,
            x, y, wpx, hpx,
            Some(backdrop.as_ref().map_or(owner, |b| b.hwnd)),
            None,
            Some(instance),
            None,
        )
        .ok()?;
        let close = |hwnd: HWND, backdrop: Option<Backdrop>| {
            let _ = DestroyWindow(hwnd);
            if let Some(b) = backdrop {
                let _ = DestroyWindow(b.hwnd);
            }
        };
        let Ok(mut gfx) = Gfx::new(hwnd, wpx as u32, hpx as u32, dpi) else {
            close(hwnd, backdrop);
            return None;
        };
        let targets = targets(spec, &parts);
        let mut hover: Option<usize> = None; // index into targets
        let _ = draw(&mut gfx, spec, &parts, &targets, hover, h);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd); // so Esc works and switching windows closes it
        DISMISSED.with(|d| d.set(false));

        let hit = |lp: LPARAM| {
            let (mx, my) = ((lp.0 & 0xFFFF) as i16 as f32 / sc, ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / sc);
            targets.iter().position(|(_, r)| mx >= r.left && mx < r.right && my >= r.top && my < r.bottom)
        };
        let pick = |t: usize| match targets[t].0 {
            Some(i) => spec.rows[i].as_ref().map(|e| e.id),
            None => spec.close.as_ref().map(|c| c.0),
        };
        let mut tracking = false;
        let mut result = None;
        let mut msg = MSG::default();
        loop {
            if DISMISSED.with(|d| d.get()) {
                break;
            }
            match GetMessageW(&mut msg, None, 0, 0).0 {
                0 => {
                    PostQuitMessage(msg.wParam.0 as i32); // let the main loop see the quit too
                    break;
                }
                -1 => break,
                _ => {}
            }
            let mine = msg.hwnd == hwnd;
            let before = hover;
            let mut swallow = false;
            match msg.message {
                WM_MOUSEMOVE if mine => {
                    if !tracking {
                        let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                        let _ = TrackMouseEvent(&mut t);
                        tracking = true;
                    }
                    hover = hit(msg.lParam);
                }
                WM_MOUSELEAVE if mine => {
                    tracking = false;
                    hover = None;
                }
                WM_LBUTTONUP if mine => {
                    if let Some(t) = hit(msg.lParam) {
                        result = pick(t);
                        break;
                    }
                }
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN if !mine => break, // clicked elsewhere (a dock)
                WM_KEYDOWN | WM_SYSKEYDOWN => {
                    let n = targets.len();
                    match VIRTUAL_KEY(msg.wParam.0 as u16) {
                        VK_ESCAPE => break,
                        VK_UP => hover = Some(hover.map_or(n - 1, |h| (h + n - 1) % n)),
                        VK_DOWN => hover = Some(hover.map_or(0, |h| (h + 1) % n)),
                        VK_RETURN | VK_SPACE => {
                            if let Some(t) = hover {
                                result = pick(t);
                                break;
                            }
                        }
                        _ => {}
                    }
                    swallow = true;
                }
                _ => {}
            }
            if hover != before {
                let _ = draw(&mut gfx, spec, &parts, &targets, hover, h);
            }
            if !swallow {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        drop(gfx);
        close(hwnd, backdrop);
        result
    }
}

fn draw(g: &mut Gfx, spec: &Spec, parts: &[Part], targets: &[(Option<usize>, Rect)], hover: Option<usize>, h: f32) -> windows::core::Result<()> {
    let white = |a: f32| rgba(1.0, 1.0, 1.0, a);
    let hovered = |r: &Rect| hover.is_some_and(|t| targets[t].1.top == r.top);
    g.begin()?;
    // Frosted panel, a little denser than the dock so the text reads over anything.
    let panel = rect(0.0, 0.0, W, h);
    g.fill_round(panel, RADIUS, rgba(0.12, 0.12, 0.14, 0.55));
    g.fill_round_gradient(panel, RADIUS, (0.0, 0.0), (0.0, h), &[(0.0, white(0.10)), (1.0, white(0.03))]);
    g.stroke_round(rect(0.5, 0.5, W - 0.5, h - 0.5), RADIUS, white(0.22), 1.0);
    if let Some(t) = &spec.title {
        g.text(t, rect(PAD + 12.0, PAD, W - PAD - 8.0, PAD + TITLE_H), Font::MenuTitle, white(0.55));
    }
    for p in parts {
        match p {
            Part::Row(i, r) => {
                let Some(e) = &spec.rows[*i] else { continue };
                if hovered(r) {
                    g.fill_round(*r, 7.0, white(0.16));
                }
                if e.checked {
                    let (cx, cy) = (r.left + 15.0, (r.top + r.bottom) / 2.0);
                    g.line(cx - 4.5, cy, cx - 1.5, cy + 3.5, white(0.95), 1.6);
                    g.line(cx - 1.5, cy + 3.5, cx + 4.5, cy - 4.0, white(0.95), 1.6);
                }
                g.text(&e.text, rect(r.left + 30.0, r.top, r.right - 8.0, r.bottom), Font::Menu, white(0.95));
            }
            Part::Sep(r) => {
                let y = (r.top + r.bottom) / 2.0;
                g.line(r.left + 10.0, y, r.right - 10.0, y, white(0.14), 1.0);
            }
            Part::Close(r) => {
                let Some((_, label)) = &spec.close else { continue };
                let red = if hovered(r) { rgba(0.93, 0.26, 0.24, 1.0) } else { rgba(0.82, 0.19, 0.18, 0.95) };
                g.fill_round(*r, 10.0, red);
                g.stroke_round(rect(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5), 10.0, white(0.25), 1.0);
                // An × before the label, the two centred together.
                let tw = g.text_width(label, Font::Button);
                let x0 = (r.left + r.right) / 2.0 - (tw + 22.0) / 2.0;
                let (cx, cy, k) = (x0 + 6.0, (r.top + r.bottom) / 2.0, 5.0);
                g.line(cx - k, cy - k, cx + k, cy + k, white(1.0), 2.0);
                g.line(cx - k, cy + k, cx + k, cy - k, white(1.0), 2.0);
                g.text(label, rect(x0 + 22.0, r.top, x0 + 22.0 + tw + 2.0, r.bottom), Font::Button, white(1.0));
            }
        }
    }
    g.end()
}
