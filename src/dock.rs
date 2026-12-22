//! The dock: items (pinned + running), layout, magnification, animation, input and drawing.
use std::collections::HashSet;
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::backdrop::Backdrop;
use crate::config::Config;
use crate::gfx::{rect, rgba, Font, Gfx, Rect};
use crate::running;
use crate::shell::{self, Icon, Info};

const GAP_B: f32 = 8.0; // space between the dock and the screen bottom (DIPs)
const TRAY_GAP: f32 = 6.0; // space between the ^, battery and clock pills (DIPs)
const BOUNCE: f32 = 1.0; // launch bounce length in seconds (two hops)
const WHITE: crate::gfx::Color = rgba(1.0, 1.0, 1.0, 0.95);

/// Slightly under-damped spring: quick to follow, with a hint of overshoot.
#[derive(Default)]
struct Spring {
    x: f32,
    v: f32,
}
impl Spring {
    fn at(x: f32) -> Self {
        Self { x, v: 0.0 }
    }
    /// Advances toward `target`; returns true while still moving.
    fn step(&mut self, target: f32, dt: f32) -> bool {
        const K: f32 = 520.0;
        const C: f32 = 37.0;
        let mut t = dt;
        while t > 0.0 {
            let h = t.min(1.0 / 240.0);
            self.v += (K * (target - self.x) - C * self.v) * h;
            self.x += self.v * h;
            t -= h;
        }
        if (target - self.x).abs() < 0.0005 && self.v.abs() < 0.005 {
            self.x = target;
            self.v = 0.0;
            false
        } else {
            true
        }
    }
}

struct Item {
    path: String, // what we launch, and what dock.toml stores for pinned apps
    key: String,  // icon cache key
    name: String,
    ids: Vec<String>,
    icon: Icon,
    pinned: bool,
    windows: Vec<HWND>, // front-most first
    order: Vec<HWND>,   // the same windows in the order they opened: one pill each, in this order
    unread: u32,        // count on the badge, 0 for none
    bounce: f32,
}
impl Item {
    fn new(path: String, info: Info, pinned: bool) -> Self {
        Item { key: path.to_lowercase(), path, name: info.name, ids: info.ids, icon: info.icon, pinned, windows: Vec::new(), order: Vec::new(), unread: 0, bounce: 0.0 }
    }

    /// A browser's title is the page in its current tab, whose count isn't the browser's own.
    /// Installed web apps (`_crx_`, see owns) are apps like any other.
    fn is_browser(&self) -> bool {
        const EXES: [&str; 6] = ["chrome.exe", "msedge.exe", "brave.exe", "firefox.exe", "opera.exe", "vivaldi.exe"];
        !self.ids.iter().any(|i| i.contains("_crx_")) && self.ids.iter().any(|i| EXES.iter().any(|e| i.ends_with(&format!("\\{e}"))))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Hit {
    Start,
    Item(usize),
    Overflow,
    Battery,
    Clock,
    Panel,
    None,
}

/// Things to do outside the dock's borrow (they can re-enter the window procedure).
pub enum Action {
    Launch(String),
    /// Bring an app forward: its first window, or all of them if every one is minimized.
    Activate(Vec<HWND>),
    Minimize(Vec<HWND>),
    Close(Vec<HWND>),
    WinKey(VIRTUAL_KEY),
    StartMenu,
    TrayOverflow(HWND, i32, i32), // dock that asked, and where its ^ is: centre x, top y (screen pixels)
    Quit,
}

pub struct MenuInfo {
    pub key: Option<String>,
    pub name: Option<String>,
    pub pinned: bool,
    pub windows: usize,
    pub autohide: bool,
}

/// Clicks stepping through one app's windows: which windows have been in front so far, and the one the
/// last click brought forward. If something else comes to the front in between, the next click starts over.
struct Cycle {
    key: String,
    seen: Vec<HWND>,
    last: HWND,
}

struct Press {
    index: usize,
    x0: f32,
    dragging: bool,
}

struct Layout {
    panel: Rect,
    start: Rect, // Windows button, left of the app icons
    icons: Vec<Rect>,
    divider: f32,
    overflow: Rect, // ^: hidden tray icons
    battery: Rect,  // zero width when hidden
    clock: Rect,
    hot: Rect, // where the mouse counts as "on the dock"
}

fn contains(r: &Rect, x: f32, y: f32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn bounce_height(b: f32, s: f32) -> f32 {
    if b <= 0.0 {
        return 0.0;
    }
    let t = BOUNCE - b;
    s * 0.45 * (std::f32::consts::PI * t / 0.5).sin().abs() * (1.0 - t * 0.35)
}

pub struct Dock {
    hwnd: HWND,
    monitor: HMONITOR, // the screen this dock sits on (one dock per screen)
    cfg: Config,
    saved: bool, // dock.toml changed here; the other docks need to reload it
    missing: Vec<String>, // pinned entries not found on this PC; kept in dock.toml
    items: Vec<Item>,
    failed: HashSet<String>,
    gfx: Option<Gfx>,
    backdrop: Option<Backdrop>,
    dpi: f32,
    origin: (i32, i32),
    win: (f32, f32), // window size in DIPs
    mouse: Option<(f32, f32)>,
    focus_x: f32,
    inside: bool,
    tracking: bool,
    hide: Spring, // 0 = shown, 1 = hidden below the screen edge
    mag: Spring, // strength of the magnification, 0 = none, 1 = full
    hide_wait: f32,
    press: Option<Press>,
    menu_open: bool,
    cycle: Option<Cycle>, // clicking an app that's in front steps through its windows
    fullscreen: bool,
    accent: (f32, f32, f32), // Windows accent color, for the active window's pill
    clock: String, // two lines: time, date
    clock_w: f32,
    battery: Option<shell::Battery>,
    battery_text: String,
    battery_text_w: f32,
    overflow_open: Option<Instant>, // the hidden-icons flyout was opened from this dock, at this time
    region: Option<(u8, RECT)>,
    last: Instant,
    idle: bool,
    dirty: bool,
}

impl Dock {
    pub fn new(hwnd: HWND, monitor: HMONITOR, cfg: Config, backdrop: Option<Backdrop>) -> Self {
        let mut d = Dock {
            hwnd,
            monitor,
            saved: false,
            missing: Vec::new(),
            items: Vec::new(),
            failed: HashSet::new(),
            gfx: None,
            backdrop,
            dpi: 96.0,
            origin: (0, 0),
            win: (0.0, 0.0),
            mouse: None,
            focus_x: 0.0,
            inside: false,
            tracking: false,
            hide: Spring::at(if cfg.autohide { 1.0 } else { 0.0 }),
            mag: Spring::at(0.0),
            hide_wait: 0.0,
            press: None,
            menu_open: false,
            cycle: None,
            fullscreen: false,
            accent: shell::accent_color(),
            clock: String::new(),
            clock_w: 56.0,
            battery: None,
            battery_text: String::new(),
            battery_text_w: 32.0,
            overflow_open: None,
            region: None,
            last: Instant::now(),
            idle: true,
            dirty: true,
            cfg,
        };
        for p in d.cfg.apps.clone() {
            match shell::describe(&shell::expand(&p)) {
                Some(info) => d.items.push(Item::new(p, info, true)),
                None => d.missing.push(p),
            }
        }
        d.place();
        d.tick_clock();
        d.refresh();
        d
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// True once after this dock wrote dock.toml (pin, unpin, reorder, auto-hide).
    pub fn take_saved(&mut self) -> bool {
        std::mem::take(&mut self.saved)
    }

    /// Picks up dock.toml after another dock changed it: pinned apps, their order, auto-hide.
    /// Keeps icons that are already loaded, so this is cheap.
    pub fn reload(&mut self, cfg: Config) {
        let mut old = std::mem::take(&mut self.items);
        self.missing.clear();
        for p in cfg.apps.clone() {
            if let Some(i) = old.iter().position(|it| it.path == p) {
                let mut it = old.remove(i);
                it.pinned = true;
                self.items.push(it);
            } else {
                match shell::describe(&shell::expand(&p)) {
                    Some(info) => self.items.push(Item::new(p, info, true)),
                    None => self.missing.push(p),
                }
            }
        }
        // Apps that were unpinned stay while they have windows; refresh() sorts out the rest.
        for mut it in old {
            it.pinned = false;
            if !it.windows.is_empty() {
                self.items.push(it);
            }
        }
        if cfg.autohide != self.cfg.autohide {
            self.hide_wait = 0.5;
        }
        self.cfg = cfg;
        self.press = None;
        self.refresh();
    }

    /// Closes this dock's windows (screens changed, or quitting).
    pub fn destroy(self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if let Some(b) = &self.backdrop {
                let _ = DestroyWindow(b.hwnd);
            }
        }
    }

    /// Covers the bottom of this dock's screen, tall enough for magnified icons and name labels.
    pub fn place(&mut self) {
        unsafe {
            // The monitor's own scale: the window may still sit on another screen while it's being moved.
            let (mut dx, mut dy) = (0u32, 0u32);
            self.dpi = if GetDpiForMonitor(self.monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() { dx as f32 } else { GetDpiForWindow(self.hwnd) as f32 };
            let sc = self.dpi / 96.0;
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(self.monitor, &mut mi).as_bool() {
                return; // the screen went away; the display-change handler rebuilds the docks
            }
            let m = mi.rcMonitor;
            let (s, _, p) = self.metrics();
            let h_dip = GAP_B + 2.0 * p + s * self.cfg.magnification.max(1.5) + 48.0;
            let (w, h) = (m.right - m.left, (h_dip * sc).ceil() as i32);
            self.origin = (m.left, m.bottom - h);
            self.win = (w as f32 / sc, h as f32 / sc);
            if !self.inside {
                self.focus_x = self.win.0 / 2.0;
            }
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), m.left, m.bottom - h, w, h, SWP_NOACTIVATE);
            match &mut self.gfx {
                Some(g) => {
                    g.dpi = self.dpi;
                    let _ = g.resize(w as u32, h as u32);
                }
                None => self.gfx = Gfx::new(self.hwnd, w as u32, h as u32, self.dpi).ok(),
            }
        }
        self.region = None;
        self.dirty = true;
    }

    /// Re-reads open windows and matches them to pinned apps; unpinned running apps join on the right.
    pub fn refresh(&mut self) {
        let wins = running::list(self.hwnd);
        for it in &mut self.items {
            it.windows.clear();
        }
        for w in wins {
            if let Some(it) = self.items.iter_mut().find(|it| owns(it, &w)) {
                it.windows.push(w.hwnd);
                continue;
            }
            let fail_key = w.ids.first().cloned().unwrap_or_default();
            if self.failed.contains(&fail_key) {
                continue;
            }
            match running_info(&w) {
                Some((path, mut info)) => {
                    info.ids.extend(w.ids.iter().cloned());
                    let mut it = Item::new(path, info, false);
                    it.windows.push(w.hwnd);
                    self.items.push(it);
                }
                None => {
                    self.failed.insert(fail_key);
                }
            }
        }
        for it in &mut self.items {
            // Keep each window's pill in place: drop closed windows, add new ones at the end.
            let Item { windows, order, .. } = it;
            order.retain(|h| windows.contains(h));
            for &h in windows.iter().rev() {
                if !order.contains(&h) {
                    order.push(h);
                }
            }
        }
        self.items.retain(|it| it.pinned || !it.windows.is_empty());
        self.tick_badges();
        self.fullscreen = running::foreground_fullscreen(self.monitor);
        self.accent = shell::accent_color();
        if let Some(p) = &self.press {
            if p.index >= self.items.len() {
                self.press = None;
            }
        }
        self.dirty = true;
    }

    pub fn tick_clock(&mut self) {
        let s = shell::clock_text();
        if s != self.clock {
            self.clock_w = self.gfx.as_ref().map(|g| g.text_width(&s, Font::Label)).unwrap_or(56.0);
            self.clock = s;
            self.dirty = true;
        }
        self.tick_battery();
        self.tick_badges();
        // The flyout closes on its own (click elsewhere, Esc): stop holding the dock up once it's gone.
        // It takes a moment to appear after the click, so give it a second first.
        if self.overflow_open.is_some_and(|t| t.elapsed().as_secs_f32() > 1.0) && !crate::tray::flyout_visible() {
            self.set_overflow(false);
        }
    }

    /// Re-reads the battery (called every second with the clock; the call is cheap).
    pub fn tick_battery(&mut self) {
        let b = if self.cfg.show_battery { shell::battery() } else { None };
        if b == self.battery {
            return;
        }
        let text = b.map(|b| format!("{}%", b.percent)).unwrap_or_default();
        if text != self.battery_text {
            self.battery_text_w = self.gfx.as_ref().map(|g| g.text_width(&text, Font::Label)).unwrap_or(32.0);
            self.battery_text = text;
        }
        self.battery = b;
        self.dirty = true;
    }

    /// Re-reads the unread counts from window titles (every second with the clock; the calls are cheap).
    fn tick_badges(&mut self) {
        for it in &mut self.items {
            let on = self.cfg.show_badges && !it.is_browser();
            // Several windows of one app tend to show the same count, so don't add them up.
            let n = if on { it.windows.iter().map(|&h| running::unread(h)).max().unwrap_or(0) } else { 0 };
            if n != it.unread {
                it.unread = n;
                self.dirty = true;
            }
        }
    }

    /// Battery body size (without the terminal nub).
    fn battery_body(&self) -> (f32, f32) {
        let s = self.metrics().0;
        ((s * 0.42).round(), (s * 0.23).round())
    }

    /// Width of the battery button: icon + percentage, or 0 when there's no battery to show.
    fn battery_w(&self) -> f32 {
        if self.battery.is_none() {
            return 0.0;
        }
        self.battery_body().0 + 2.0 + 5.0 + self.battery_text_w + 16.0
    }

    fn metrics(&self) -> (f32, f32, f32) {
        let s = self.cfg.icon_size;
        (s, s * 0.25, s * 0.25) // icon, gap between icons, panel padding (room for the window pills below)
    }

    /// Width of the ^ button (hidden tray icons).
    fn overflow_w(&self) -> f32 {
        (self.metrics().0 * 0.7).round()
    }

    /// Scale of the clock's text: its two lines need about 40 DIPs, so they shrink with smaller icons.
    fn clock_scale(&self) -> f32 {
        (self.metrics().0 / 40.0).min(1.0)
    }

    /// Unmagnified widths of the ^, battery and clock pills; 0 for a hidden one.
    fn tray_widths(&self) -> [f32; 3] {
        let cw = if self.cfg.show_clock { (self.clock_w + 16.0) * self.clock_scale() } else { 0.0 };
        [self.overflow_w(), self.battery_w(), cw]
    }

    /// Width of the ^ + battery + clock area, the gaps between them included.
    fn tray_content_w(&self) -> f32 {
        let shown = self.tray_widths().into_iter().filter(|&w| w > 0.0);
        shown.map(|w| w + TRAY_GAP).sum::<f32>() - TRAY_GAP
    }

    /// Divider plus the ^, battery and clock.
    fn tray_w(&self) -> f32 {
        2.0 * self.metrics().1 + 1.0 + self.tray_content_w()
    }

    /// Called after the ^ was clicked: true while the flyout is open above this dock (keeps it shown).
    pub fn set_overflow(&mut self, open: bool) {
        self.overflow_open = open.then(Instant::now);
        self.dirty = true;
    }

    /// Left edge of the row (the Windows button, then the apps) when nothing is magnified.
    fn base_start(&self) -> f32 {
        let (s, g, p) = self.metrics();
        let slots = (self.items.len() + 1) as f32; // + the Windows button
        let row = slots * (s + g) - g;
        (self.win.0 - (2.0 * p + row + self.tray_w())) / 2.0 + p
    }

    fn layout(&self) -> Layout {
        let (s, g, p) = self.metrics();
        // Slot 0 is the Windows button, slot i + 1 is app i; they all magnify the same way.
        let n = self.items.len() + 1;
        let b0 = self.base_start();
        // Like the macOS dock: an icon's size depends on how far its resting centre is from the
        // pointer (a Gaussian), and everything is pushed away from the pointer by the room the icons
        // between them grew. That push levels off with distance, so while the pointer moves across
        // the middle the ends of the dock stay still and only the icons near the pointer glide; an
        // end only pulls in as the pointer nears it. `mag` eases the whole effect in and out.
        let m = self.cfg.magnification;
        let a = self.mag.x.max(0.0) * (m - 1.0).max(0.0);
        let sigma = magnify_sigma(s);
        let zoom = |d: f32| 1.0 + a * (-d * d / (2.0 * sigma * sigma)).exp();
        let size = |d: f32| s * zoom(d);
        // Integral of the growth from the pointer to resting distance d; icons fill s of every s + g.
        let reach = s / (s + g) * a * sigma * (std::f32::consts::PI / 2.0).sqrt();
        let erf_push = |d: f32| reach * erf(d / (sigma * std::f32::consts::SQRT_2));
        let fx = self.focus_x;
        let rest_div = b0 + n as f32 * (s + g);
        // The tray's pills grow like the icons, but their widths differ, so they're packed side by side
        // instead. What grew left of the pointer (`tray_left`) pushes everything left, so the pill under
        // the pointer stays under it; the rest pushes right.
        let tray_w = self.tray_widths();
        let mut tray_z = [1.0f32; 3];
        let mut tray_left = 0.0;
        let mut x = rest_div + 1.0 + g;
        for (z, &w) in tray_z.iter_mut().zip(&tray_w).filter(|(_, w)| **w > 0.0) {
            // A wide pill counts as an icon-sized spot stretched along its width: full size across its middle.
            let d = ((x + w / 2.0 - fx).abs() - ((w - s) / 2.0).max(0.0)).max(0.0);
            *z = zoom(d);
            tray_left += w * (*z - 1.0) * ((fx - x) / w).clamp(0.0, 1.0);
            x += w + TRAY_GAP;
        }
        // Only the icons on each side of the pointer push outward: with the pointer past the row's end
        // no icon there grew, so only the tray's growth moves them.
        let fix = -erf_push(rest_div - fx).min(0.0) - erf_push(b0 - fx).max(0.0) - tray_left;
        let push = |d: f32| erf_push(d) + fix;
        let slot = |k: usize| {
            let c = b0 + k as f32 * (s + g) + s / 2.0;
            let w = size(c - fx);
            (c + push(c - fx) - w / 2.0, w) // left edge, width
        };
        let slots: Vec<(f32, f32)> = (0..n).map(slot).collect();
        let r0 = slots[0].0;
        // The divider and the tray move along with the push there.
        let shift = push(rest_div - fx);
        // Magnified icons also rise a little off the shelf.
        let lift = |z: f32| if m > 1.0 { ((z - 1.0) / (m - 1.0)).clamp(0.0, 1.0) * p * 0.6 } else { 0.0 };
        let ph = s + 2.0 * p;
        let pb = self.win.1 - GAP_B + self.hide.x * (ph + GAP_B + 2.0);
        let pt = pb - ph;
        let icons: Vec<Rect> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| {
                let (x, w) = slots[i + 1];
                let bottom = pb - p - lift(w / s) - bounce_height(it.bounce, s);
                rect(x, bottom - w, x + w, bottom)
            })
            .collect();
        let w0 = slots[0].1;
        let sb = pb - p - lift(w0 / s);
        let start = rect(r0, sb - w0, r0 + w0, sb);
        // Never closer to the last icon than the usual gap.
        let last = slots[n - 1].0 + slots[n - 1].1;
        let divider = (rest_div + shift).max(last + g);
        let mut x = divider + 1.0 + g;
        let mut right = x;
        let [overflow, battery, clock] = [0, 1, 2].map(|k| {
            let (w, z) = (tray_w[k] * tray_z[k], tray_z[k]);
            if w <= 0.0 {
                return rect(right, pb - p, right, pb - p);
            }
            let bottom = pb - p - lift(z);
            let r = rect(x, bottom - s * z, x + w, bottom);
            right = r.right;
            x = right + TRAY_GAP;
            r
        });
        let panel = rect(r0.min(b0) - p, pt, right + p, pb);
        let top = icons.iter().chain([&overflow, &battery, &clock]).map(|r| r.top).fold(start.top.min(pt), f32::min);
        Layout { hot: rect(panel.left, top - 2.0, panel.right, self.win.1), panel, start, icons, divider, overflow, battery, clock }
    }

    fn hit(&self, x: f32, y: f32) -> Hit {
        let l = self.layout();
        if !contains(&l.hot, x, y) {
            return Hit::None;
        }
        let g = self.metrics().1;
        if x < l.start.right + g / 2.0 && y >= l.start.top {
            return Hit::Start;
        }
        for (i, r) in l.icons.iter().enumerate() {
            if x >= r.left - g / 2.0 && x < r.right + g / 2.0 && y >= r.top {
                return Hit::Item(i);
            }
        }
        // Each pill reaches halfway into the gaps beside it, so moving between them doesn't flicker.
        let on = |r: &Rect| x >= r.left - TRAY_GAP / 2.0 && x < r.right + TRAY_GAP / 2.0 && y >= r.top && y < r.bottom;
        if on(&l.overflow) {
            Hit::Overflow
        } else if self.battery.is_some() && on(&l.battery) {
            Hit::Battery
        } else if self.cfg.show_clock && on(&l.clock) {
            Hit::Clock
        } else {
            Hit::Panel
        }
    }

    fn pinned_count(&self) -> usize {
        self.items.iter().take_while(|it| it.pinned).count()
    }

    pub fn on_move(&mut self, x: f32, y: f32) {
        if !self.tracking {
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
            unsafe { let _ = TrackMouseEvent(&mut t); }
            self.tracking = true;
        }
        self.mouse = Some((x, y));
        let hidden = self.cfg.autohide && self.hide.x > 0.5;
        self.inside = if hidden { y >= self.win.1 - 3.0 } else { contains(&self.layout().hot, x, y) } || self.press.is_some();
        if self.inside && !hidden {
            self.focus_x = x;
        }
        // Drag a pinned icon sideways to reorder.
        if let Some((index, x0, dragging)) = self.press.as_ref().map(|p| (p.index, p.x0, p.dragging)) {
            let start = !dragging && (x - x0).abs() > 6.0 && self.items[index].pinned;
            if dragging || start {
                let l = self.layout();
                let target = (0..self.pinned_count())
                    .min_by(|&a, &b| {
                        let c = |i: usize| ((l.icons[i].left + l.icons[i].right) / 2.0 - x).abs();
                        c(a).total_cmp(&c(b))
                    })
                    .unwrap_or(index);
                if target != index {
                    let it = self.items.remove(index);
                    self.items.insert(target, it);
                }
                self.press = Some(Press { index: target, x0, dragging: true });
            }
        }
        self.dirty = true;
    }

    pub fn on_leave(&mut self) {
        self.tracking = false;
        self.mouse = None;
        if self.press.is_none() {
            self.inside = false;
        }
        self.dirty = true;
    }

    /// Returns true when the press should capture the mouse (it landed on an icon).
    pub fn on_down(&mut self, x: f32, y: f32) -> bool {
        if let Hit::Item(i) = self.hit(x, y) {
            self.press = Some(Press { index: i, x0: x, dragging: false });
            return true;
        }
        false
    }

    pub fn on_up(&mut self, x: f32, y: f32) -> Option<Action> {
        let hit = self.hit(x, y);
        self.dirty = true;
        if let Some(p) = self.press.take() {
            if p.dragging {
                self.save();
                return None;
            }
            return (hit == Hit::Item(p.index)).then(|| self.click(p.index)).flatten();
        }
        match hit {
            Hit::Start => Some(Action::StartMenu),
            Hit::Overflow => {
                // Screen position of the ^: the flyout goes centred above it.
                let l = self.layout();
                let sc = self.dpi / 96.0;
                let x = self.origin.0 + ((l.overflow.left + l.overflow.right) / 2.0 * sc).round() as i32;
                let top = self.origin.1 + (l.panel.top * sc).round() as i32;
                Some(Action::TrayOverflow(self.hwnd, x, top))
            }
            Hit::Clock => Some(Action::WinKey(VK_N)),   // notifications and calendar
            Hit::Battery => Some(Action::WinKey(VK_A)), // Quick Settings, like the taskbar's battery icon
            _ => None,
        }
    }

    /// Not running (or Shift held): launch and bounce. Not in front: bring it forward. In front: step to
    /// its next window, and once every window has been in front, minimize them all.
    fn click(&mut self, i: usize) -> Option<Action> {
        let fg = unsafe { GetForegroundWindow() };
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        let it = &mut self.items[i];
        if it.windows.is_empty() || shift {
            self.cycle = None;
            it.bounce = BOUNCE;
            return Some(Action::Launch(it.path.clone()));
        }
        if !it.windows.contains(&fg) {
            self.cycle = None;
            return Some(Action::Activate(it.windows.clone()));
        }
        // Carry on the current round only if it's this app and nothing else took the front since.
        let mut seen = match self.cycle.take() {
            Some(c) if c.key == it.key && c.last == fg => c.seen,
            _ => vec![fg],
        };
        // Go left to right along the pills from the window in front, wrapping round, so the
        // highlighted pill walks along as you click.
        let start = it.order.iter().position(|&h| h == fg).map_or(0, |p| p + 1);
        let len = it.order.len();
        match (0..len).map(|k| it.order[(start + k) % len]).find(|h| !seen.contains(h)) {
            Some(next) => {
                seen.push(next);
                self.cycle = Some(Cycle { key: it.key.clone(), seen, last: next });
                Some(Action::Activate(vec![next]))
            }
            None => Some(Action::Minimize(it.windows.clone())),
        }
    }

    pub fn menu_info(&mut self, x: f32, y: f32) -> MenuInfo {
        self.menu_open = true;
        self.press = None;
        let item = match self.hit(x, y) {
            Hit::Item(i) => self.items.get(i),
            _ => None,
        };
        MenuInfo {
            key: item.map(|it| it.key.clone()),
            name: item.map(|it| it.name.clone()),
            pinned: item.is_some_and(|it| it.pinned),
            windows: item.map_or(0, |it| it.windows.len()),
            autohide: self.cfg.autohide,
        }
    }

    /// Menu commands: 1 new window, 2 keep in dock, 3 unpin, 4 close, 5 auto-hide, 6 quit,
    /// 9 Task Manager.
    pub fn menu_command(&mut self, key: Option<String>, cmd: u32) -> Option<Action> {
        self.menu_open = false;
        self.dirty = true;
        let idx = key.and_then(|k| self.items.iter().position(|it| it.key == k));
        match (cmd, idx) {
            (1, Some(i)) => {
                self.items[i].bounce = BOUNCE;
                Some(Action::Launch(self.items[i].path.clone()))
            }
            (2, Some(i)) => {
                let mut it = self.items.remove(i);
                it.pinned = true;
                let at = self.pinned_count();
                self.items.insert(at, it);
                self.save();
                None
            }
            (3, Some(i)) => {
                let mut it = self.items.remove(i);
                it.pinned = false;
                if !it.windows.is_empty() {
                    let at = self.pinned_count();
                    self.items.insert(at, it);
                }
                self.save();
                None
            }
            (4, Some(i)) => Some(Action::Close(self.items[i].windows.clone())),
            (5, _) => {
                self.cfg.autohide = !self.cfg.autohide;
                self.hide_wait = 0.5;
                self.cfg.save();
                self.saved = true;
                None
            }
            (6, _) => Some(Action::Quit),
            (9, _) => Some(Action::Launch("%SystemRoot%\\System32\\Taskmgr.exe".into())),
            _ => None,
        }
    }

    fn save(&mut self) {
        self.cfg.apps = self.items.iter().filter(|it| it.pinned).map(|it| it.path.clone()).chain(self.missing.iter().cloned()).collect();
        self.cfg.save();
        self.saved = true;
    }

    /// One animation step. Returns true while something is still moving (keep calling every frame).
    pub fn frame(&mut self) -> bool {
        let now = Instant::now();
        let dt = if self.idle { 1.0 / 120.0 } else { (now - self.last).as_secs_f32().min(0.05) };
        self.last = now;

        // Magnification follows the pointer directly (see layout); only its strength eases in and out.
        let magnify = self.inside && self.hide.x < 0.3 && !self.fullscreen && !self.menu_open;
        let mut moving = self.mag.step(if magnify { 1.0 } else { 0.0 }, dt);
        for it in self.items.iter_mut() {
            if it.bounce > 0.0 {
                it.bounce = (it.bounce - dt).max(0.0);
                moving = true;
            }
        }

        let show = !self.fullscreen && (!self.cfg.autohide || self.inside || self.menu_open || self.press.is_some() || self.overflow_open.is_some());
        let hide_target = if show {
            self.hide_wait = 0.5;
            0.0
        } else if self.hide_wait > 0.0 && !self.fullscreen {
            self.hide_wait -= dt;
            moving = true;
            0.0
        } else {
            1.0
        };
        moving |= self.hide.step(hide_target, dt);

        self.update_region(moving);
        if moving || self.dirty {
            self.dirty = false;
            if self.render().is_err() {
                // GPU reset or driver update: rebuild the device next frame.
                self.gfx = None;
                self.place();
            }
            // Move the blur right after the frame is presented, so both change on the same screen refresh.
            self.update_backdrop();
        }
        self.idle = !moving;
        moving
    }

    /// The window covers the whole bottom strip, so clicks only land on it where the dock is.
    fn update_region(&mut self, moving: bool) {
        let sc = self.dpi / 96.0;
        let px = |v: f32| (v * sc).round() as i32;
        let want: (u8, RECT) = if self.inside || moving || self.menu_open || self.press.is_some() {
            (0, RECT::default())
        } else if self.fullscreen {
            (3, RECT::default())
        } else {
            let l = self.layout();
            if self.cfg.autohide && self.hide.x > 0.5 {
                (1, RECT { left: px(l.panel.left), top: px(self.win.1) - 2, right: px(l.panel.right), bottom: px(self.win.1) })
            } else {
                (2, RECT { left: px(l.panel.left), top: px(l.panel.top), right: px(l.panel.right) + 1, bottom: px(l.panel.bottom) + 1 })
            }
        };
        if self.region == Some(want) {
            return;
        }
        self.region = Some(want);
        let (s, _, p) = self.metrics();
        let r = want.1;
        unsafe {
            let rgn = match want.0 {
                0 => None,
                2 => {
                    let d = px(p + s * 0.08) * 2;
                    Some(CreateRoundRectRgn(r.left, r.top, r.right, r.bottom, d, d))
                }
                3 => Some(CreateRectRgn(0, 0, 0, 0)),
                _ => Some(CreateRectRgn(r.left, r.top, r.right, r.bottom)),
            };
            SetWindowRgn(self.hwnd, rgn, true);
        }
    }

    /// The blur is a separate window that's moved right after each frame is presented, so it also slides in
    /// and out with the dock (switching it off mid-slide made the panel jump from dark to frosted). It's
    /// off only once the dock is all the way out of sight, or behind a fullscreen app.
    fn blur_on(&self) -> bool {
        self.backdrop.is_some() && !self.fullscreen && self.hide.x < 0.995
    }

    fn update_backdrop(&mut self) {
        if self.backdrop.is_none() {
            return;
        }
        let l = self.layout();
        let (s, _, p) = self.metrics();
        let sc = self.dpi / 96.0;
        let px = |v: f32| (v * sc).round() as i32;
        let r = RECT {
            left: self.origin.0 + px(l.panel.left),
            top: self.origin.1 + px(l.panel.top),
            right: self.origin.0 + px(l.panel.right),
            bottom: self.origin.1 + px(l.panel.bottom),
        };
        let visible = self.blur_on();
        if let Some(b) = &mut self.backdrop {
            b.set(r, px(p + s * 0.08), sc, visible);
        }
    }

    fn render(&mut self) -> windows::core::Result<()> {
        let l = self.layout();
        let (s, _, p) = self.metrics();
        let hover = match self.mouse {
            Some((x, y)) if self.inside && !self.menu_open => self.hit(x, y),
            _ => Hit::None,
        };
        let dragging = self.press.as_ref().filter(|p| p.dragging).map(|p| p.index);
        let blur = self.blur_on();
        let (body_w, body_h) = self.battery_body();
        let tray_w = self.tray_widths();
        let clock_scale = self.clock_scale();
        let tray = self.tray_w() > 0.0;
        let accent = self.accent;
        let fg = unsafe { GetForegroundWindow() };
        let Some(g) = self.gfx.as_mut() else { return Ok(()) };
        for it in &self.items {
            g.ensure_icon(&it.key, &it.icon)?;
        }

        g.begin()?;
        let radius = p + s * 0.08;
        draw_panel(g, l.panel, radius, blur);

        draw_start_logo(g, l.start);

        for (i, (it, r)) in self.items.iter().zip(&l.icons).enumerate() {
            g.icon(&it.key, *r, if dragging == Some(i) { 0.6 } else { 1.0 });
            if it.unread > 0 && dragging != Some(i) {
                draw_badge(g, *r, it.unread);
            }
            // One pill per open window, at most 3, centred under the icon, each window keeping its place.
            // The window in front gets a wider pill in the accent color; past the third, the last pill stands for it.
            let n = it.order.len().min(3);
            if n > 0 {
                let active = it.order.iter().position(|&h| h == fg).map(|k| k.min(n - 1));
                let (pill_w, active_w, h, gap) = (6.0, 16.0, 3.0, 3.0);
                let width = |k: usize| if active == Some(k) { active_w } else { pill_w };
                let total: f32 = (0..n).map(width).sum::<f32>() + gap * (n - 1) as f32;
                let cy = l.panel.bottom - p * 0.45;
                let mut x = (r.left + r.right) / 2.0 - total / 2.0;
                for k in 0..n {
                    let c = if active == Some(k) { rgba(accent.0, accent.1, accent.2, 1.0) } else { rgba(1.0, 1.0, 1.0, 0.7) };
                    g.fill_round(rect(x, cy - h / 2.0, x + width(k), cy + h / 2.0), h / 2.0, c);
                    x += width(k) + gap;
                }
            }
        }

        if tray {
            g.line(l.divider, l.panel.top + p, l.divider, l.panel.bottom - p, rgba(1.0, 1.0, 1.0, 0.22), 1.0);
        }
        // The ^, battery and clock each sit on a dark pill: the blurred panel is nearly clear, so white text
        // would vanish over a white window. A pill is drawn at its normal size and scaled as a whole.
        let pill = |r: Rect, w: f32| {
            let z = (r.right - r.left) / w;
            // Whole DIPs at normal size keep the battery's thin outline sharp.
            let (x, y) = if z < 1.001 { (r.left.round(), r.top.round()) } else { (r.left, r.top) };
            g.set_transform(z, x, y);
            let local = rect(0.0, 0.0, w, s);
            g.fill_round(local, s * 0.22, rgba(0.08, 0.08, 0.10, 0.60));
            (local, z, x, y)
        };
        let (r, ..) = pill(l.overflow, tray_w[0]);
        draw_chevron(g, r, self.overflow_open.is_some());
        if let Some(b) = self.battery {
            let (r, ..) = pill(l.battery, tray_w[1]);
            draw_battery(g, r, b, &self.battery_text, self.battery_text_w, body_w, body_h);
        }
        if self.cfg.show_clock {
            let (r, z, x, y) = pill(l.clock, tray_w[2]);
            g.set_transform(z * clock_scale, x, y);
            g.text(&self.clock, rect(0.0, 0.0, r.right / clock_scale, r.bottom / clock_scale), Font::Label, WHITE);
        }
        g.set_transform(1.0, 0.0, 0.0);

        // App name above the hovered icon; battery details above the battery.
        let tip = match (hover, dragging) {
            (Hit::Start, None) => Some(("Start".to_string(), l.start)),
            (Hit::Overflow, None) if self.overflow_open.is_none() => Some(("Show hidden icons".to_string(), l.overflow)),
            (Hit::Item(i), None) => Some((self.items[i].name.clone(), l.icons[i])),
            (Hit::Battery, None) => self.battery.map(|b| {
                let state = if b.charging && b.percent >= 100 { "Fully charged" } else if b.charging { "Charging" } else { "On battery" };
                let saver = if b.saver { " · Energy saver on" } else { "" };
                (format!("Battery {}% · {state}{saver}", b.percent), l.battery)
            }),
            _ => None,
        };
        if let Some((name, r)) = tip {
            let name = &name;
            let w = g.text_width(name, Font::Label) + 20.0;
            let cx = ((r.left + r.right) / 2.0).clamp(w / 2.0 + 4.0, self.win.0 - w / 2.0 - 4.0);
            let label = rect(cx - w / 2.0, r.top - 34.0, cx + w / 2.0, r.top - 8.0);
            g.fill_round(label, 7.0, rgba(0.1, 0.1, 0.12, 0.88));
            g.text(name, label, Font::Label, WHITE);
        }
        g.end()
    }
}

/// Unread count on an icon's top right corner, growing with the icon. Past 9 it says 9+, like the taskbar's.
fn draw_badge(g: &Gfx, icon: Rect, n: u32) {
    let text = if n > 9 { "9+".to_string() } else { n.to_string() };
    let z = (icon.right - icon.left) / 48.0; // drawn for a 48 DIP icon
    let (w, h) = (if n > 9 { 24.0 } else { 18.0 }, 18.0);
    let (x, y) = (icon.right - (w - 4.0) * z, icon.top - 4.0 * z);
    g.set_transform(z, x, y);
    g.fill_round(rect(0.0, 0.0, w, h), h / 2.0, rgba(0.88, 0.11, 0.28, 1.0));
    let k = 0.82; // the button font, a little smaller
    g.set_transform(z * k, x, y);
    g.text(&text, rect(0.0, 0.0, w / k, h / k), Font::Button, rgba(1.0, 1.0, 1.0, 1.0));
    g.set_transform(1.0, 0.0, 0.0);
}

/// Windows logo: four blue tiles, lighter at the top, centred in the Start button.
fn draw_start_logo(g: &Gfx, r: Rect) {
    let size = ((r.right - r.left) * 0.8).round(); // about as much of the square as an app icon's artwork
    let gap = (size * 0.06).max(1.5);
    let tile = (size - gap) / 2.0;
    let x0 = ((r.left + r.right) / 2.0 - size / 2.0).round();
    let y0 = ((r.top + r.bottom) / 2.0 - size / 2.0).round();
    let top = rgba(0.33, 0.72, 1.0, 1.0);
    let bottom = rgba(0.0, 0.5, 0.93, 1.0);
    for (col, row) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
        let x = x0 + col * (tile + gap);
        let y = y0 + row * (tile + gap);
        g.fill_round(rect(x, y, x + tile, y + tile), 2.5, if row == 0.0 { top } else { bottom });
    }
}

/// Battery like the Windows taskbar's: outlined body with a terminal nub, filled to the charge level,
/// a bolt while plugged in, then the percentage. Green while charging, amber at 20% or below
/// (or with energy saver on), red at 10% or below.
/// The ^ of the hidden-icons button; flipped to v while the flyout is open.
fn draw_chevron(g: &Gfx, r: Rect, open: bool) {
    let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
    let w = ((r.right - r.left) * 0.22).max(4.0);
    let h = w * 0.55 * if open { -1.0 } else { 1.0 };
    let c = WHITE;
    g.line(cx - w, cy + h, cx, cy - h, c, 1.6);
    g.line(cx, cy - h, cx + w, cy + h, c, 1.6);
}

fn draw_battery(g: &Gfx, r: Rect, b: shell::Battery, text: &str, text_w: f32, bw: f32, bh: f32) {
    let nub = 2.0;
    let content = bw + nub + 5.0 + text_w;
    let x0 = (r.left + (r.right - r.left - content) / 2.0).round();
    let cy = ((r.top + r.bottom) / 2.0).round();
    let body = rect(x0 + 0.5, cy - bh / 2.0 + 0.5, x0 + bw - 0.5, cy + bh / 2.0 - 0.5);
    let outline = rgba(1.0, 1.0, 1.0, 0.9);
    g.stroke_round(body, 2.5, outline, 1.2);
    g.fill_round(rect(x0 + bw + 0.5, cy - bh * 0.2, x0 + bw + nub, cy + bh * 0.2), 1.0, outline);

    let fill = if b.charging {
        rgba(0.35, 0.86, 0.45, 1.0)
    } else if b.percent <= 10 {
        rgba(1.0, 0.33, 0.3, 1.0)
    } else if b.percent <= 20 || b.saver {
        rgba(1.0, 0.76, 0.2, 1.0)
    } else {
        WHITE
    };
    let inner = rect(body.left + 2.0, body.top + 2.0, body.right - 2.0, body.bottom - 2.0);
    let level = (b.percent as f32 / 100.0).clamp(0.0, 1.0);
    if level > 0.0 {
        let w = ((inner.right - inner.left) * level).max(1.5);
        g.fill_round(rect(inner.left, inner.top, inner.left + w, inner.bottom), 1.0, fill);
    }

    if b.charging {
        // Lightning bolt over the middle of the body, outlined so it reads on any fill level.
        let (cx, h) = ((body.left + body.right) / 2.0, bh + 3.0);
        let (t, bt) = (cy - h / 2.0, cy + h / 2.0);
        let u = h / 10.0;
        let bolt = [
            (cx + 1.2 * u, t),
            (cx - 2.6 * u, cy + 0.8 * u),
            (cx - 0.2 * u, cy + 0.8 * u),
            (cx - 1.2 * u, bt),
            (cx + 2.6 * u, cy - 0.8 * u),
            (cx + 0.2 * u, cy - 0.8 * u),
        ];
        g.polygon(&bolt, WHITE, Some((rgba(0.08, 0.08, 0.1, 0.9), 1.6)));
    }

    let tx = x0 + bw + nub + 5.0;
    g.text(text, rect(tx, r.top, tx + text_w, r.bottom), Font::Label, WHITE);
}

/// Whether a window belongs to a dock item. Browser web apps (Chrome, Edge or Brave "installed" sites
/// such as YouTube) run from the browser's exe but have their own AppUserModelID (`Chrome._crx_<id>`),
/// so, like the taskbar, they match only by that id: never the browser's icon by exe path, nor the
/// other way round.
fn owns(it: &Item, w: &running::Win) -> bool {
    let web = |s: &str| s.contains("_crx_");
    if let Some(a) = &w.aumid {
        if it.ids.contains(&a.to_lowercase()) {
            return true;
        }
        if web(&a.to_lowercase()) {
            return false;
        }
    }
    if it.ids.iter().any(|i| web(i)) {
        return false;
    }
    w.ids.iter().any(|id| it.ids.contains(id))
}

/// Launch path and icon for a running app that isn't pinned: its Start menu entry if it has one, else its exe.
fn running_info(w: &running::Win) -> Option<(String, Info)> {
    if let Some(a) = &w.aumid {
        let p = format!("shell:AppsFolder\\{a}");
        if let Some(i) = shell::describe(&p) {
            return Some((p, i));
        }
    }
    let exe = w.exe.clone()?;
    if exe.to_lowercase().ends_with("applicationframehost.exe") {
        return None;
    }
    shell::describe(&exe).map(|i| (exe, i))
}

/// Width of the magnification's Gaussian falloff for an icon size.
fn magnify_sigma(icon: f32) -> f32 {
    icon * 1.15
}

/// Error function (Abramowitz & Stegun 7.1.26, error under 1.5e-7).
fn erf(x: f32) -> f32 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
    let y = 1.0 - (((((1.061_405_4 * t - 1.453_152_0) * t) + 1.421_413_7) * t - 0.284_496_7) * t + 0.254_829_6) * t * (-x * x).exp();
    y.copysign(x)
}

/// The dock's background: a light, clear tint over the blurred desktop, so more of it shows through.
fn draw_panel(g: &Gfx, r: Rect, radius: f32, blur: bool) {
    let edge = rect(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5);
    if blur {
        g.fill_round(r, radius, rgba(0.10, 0.10, 0.12, 0.10));
        g.fill_round_gradient(r, radius, (r.left, r.top), (r.left, r.bottom), &[(0.0, rgba(1.0, 1.0, 1.0, 0.12)), (1.0, rgba(1.0, 1.0, 1.0, 0.04))]);
    } else {
        // No blur behind (blur = false, or a fullscreen app in front): a denser panel keeps the icons readable.
        g.fill_round(r, radius, rgba(0.16, 0.16, 0.18, 0.72));
    }
    g.stroke_round(edge, radius, rgba(1.0, 1.0, 1.0, 0.28), 1.0);
}
