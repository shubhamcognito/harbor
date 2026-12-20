//! Harbor: a macOS-style dock for Windows that replaces the taskbar, one dock on every screen.
//! Ctrl+Alt+Q or right-click > Quit dock exits and brings the taskbar back.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // console only in debug builds

mod backdrop;
mod config;
mod dock;
mod gfx;
mod running;
mod shell;
mod taskbar;
mod menu;
mod tray;

use std::cell::{Cell, RefCell};
use windows::core::{w, Result, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use dock::{Action, Dock};

const HOTKEY_QUIT: i32 = 1;
const T_CLOCK: usize = 2;
const WM_MOUSELEAVE: u32 = 0x02A3;
const T_POLL: usize = 3;
const T_SCREENS: usize = 4;
const DOCK_CLASS: PCWSTR = w!("Harbor");
const HOST_CLASS: PCWSTR = w!("HarborHost");

thread_local! {
    /// One dock per screen.
    static DOCKS: RefCell<Vec<Dock>> = const { RefCell::new(Vec::new()) };
    /// Hidden window that owns the timers, the quit hotkey and screen-change messages, so docks can come and go.
    static HOST: Cell<isize> = const { Cell::new(0) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    /// Mouse messages that arrived while the docks were busy: (window, message, wparam, lparam).
    static DEFERRED: RefCell<Vec<(isize, u32, usize, isize)>> = const { RefCell::new(Vec::new()) };
}

fn host() -> HWND {
    HWND(HOST.get() as *mut _)
}

/// Runs `f` on the dock that owns `hwnd`, unless the docks are already in use further up the stack
/// (re-entrant messages).
fn with_dock<R>(hwnd: HWND, f: impl FnOnce(&mut Dock) -> R) -> Option<R> {
    DOCKS.with(|d| d.try_borrow_mut().ok().and_then(|mut v| v.iter_mut().find(|d| d.hwnd() == hwnd).map(f)))
}

/// True while a dock is busy further up the stack. Shell calls made while refreshing (app icons, window
/// properties) can pump messages, so mouse input may arrive then; it's put aside instead of being lost.
fn docks_busy() -> bool {
    DOCKS.with(|d| d.try_borrow_mut().is_err())
}

/// Hands the mouse messages put aside while the docks were busy back to the queue.
/// Returns true if there were any.
fn repost_deferred() -> bool {
    let msgs = DEFERRED.take();
    for &(h, m, wp, lp) in &msgs {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), m, WPARAM(wp), LPARAM(lp));
        }
    }
    !msgs.is_empty()
}

fn with_all(mut f: impl FnMut(&mut Dock)) {
    DOCKS.with(|d| {
        if let Ok(mut v) = d.try_borrow_mut() {
            v.iter_mut().for_each(&mut f);
        }
    });
}

/// After one dock wrote dock.toml (pin, unpin, reorder, auto-hide), the docks on the other screens load it too.
fn sync_settings(from: HWND) {
    if with_dock(from, |d| d.take_saved()) == Some(true) {
        with_all(|d| {
            if d.hwnd() != from {
                d.reload(config::Config::load());
            }
        });
    }
}

fn dips(hwnd: HWND, lp: LPARAM) -> (f32, f32) {
    let s = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
    ((lp.0 & 0xFFFF) as i16 as f32 / s, ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / s)
}

fn perform(a: Action) {
    match a {
        Action::Launch(p) => shell::launch(&p),
        Action::Activate(v) => running::activate_app(&v),
        Action::Minimize(v) => v.into_iter().for_each(running::minimize),
        Action::Close(v) => v.into_iter().for_each(running::close),
        Action::WinKey(vk) => shell::win_key(vk),
        Action::StartMenu => shell::start_menu(),
        Action::TrayOverflow(from, x, top) => {
            let open = tray::toggle(x, top);
            with_all(|d| d.set_overflow(open && d.hwnd() == from));
            if open {
                unsafe { SetTimer(Some(host()), tray::PLACE_TIMER, 15, None) };
            }
        }
        Action::Quit => unsafe {
            let _ = DestroyWindow(host());
        },
    }
}

fn show_menu(hwnd: HWND, x: f32, y: f32) {
    let Some(info) = with_dock(hwnd, |d| d.menu_info(x, y)) else { return };
    use menu::Entry;
    let mut rows = Vec::new();
    if info.key.is_some() {
        if info.windows > 0 {
            rows.push(Some(Entry::new(1, "Open new window")));
        }
        rows.push(Some(if info.pinned { Entry::new(3, "Remove from dock") } else { Entry::new(2, "Keep in dock") }));
        rows.push(None);
    }
    rows.push(Some(Entry::new(9, "Task Manager")));
    rows.push(Some(Entry::checked(5, "Auto-hide dock", info.autohide)));
    rows.push(Some(Entry::new(6, "Quit dock")));
    // The red button sits at the bottom, right above the pointer.
    let close = (info.windows > 0).then(|| (4, if info.windows > 1 { format!("Close all {} windows", info.windows) } else { "Close window".to_string() }));
    let title = info.name.clone().map(|n| { let mut c = n.chars(); c.next().map_or(n.clone(), |f| f.to_uppercase().chain(c).collect()) });
    let spec = menu::Spec { title: Some(title.unwrap_or_else(|| "Dock".into())), rows, close };
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let cmd = menu::run(hwnd, pt, &spec).unwrap_or(0);
    let action = with_dock(hwnd, |d| d.menu_command(info.key, cmd)).flatten();
    sync_settings(hwnd);
    if let Some(a) = action {
        perform(a);
    }
}

/// Messages for one dock window: mouse input and redraws.
extern "system" fn dock_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if matches!(msg, WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONUP) && docks_busy() {
        DEFERRED.with(|d| d.borrow_mut().push((hwnd.0 as isize, msg, wp.0, lp.0)));
        return LRESULT(0);
    }
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize), // clicking the dock never steals focus
            WM_MOUSEMOVE => {
                let (x, y) = dips(hwnd, lp);
                with_dock(hwnd, |d| d.on_move(x, y));
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                with_dock(hwnd, |d| d.on_leave());
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = dips(hwnd, lp);
                if with_dock(hwnd, |d| d.on_down(x, y)) == Some(true) {
                    SetCapture(hwnd);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = dips(hwnd, lp);
                let _ = ReleaseCapture();
                let action = with_dock(hwnd, |d| d.on_up(x, y)).flatten();
                sync_settings(hwnd); // dragging a pinned icon saves the new order
                if let Some(a) = action {
                    perform(a);
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                let (x, y) = dips(hwnd, lp);
                show_menu(hwnd, x, y);
                LRESULT(0)
            }
            WM_DPICHANGED | WM_DISPLAYCHANGE => {
                with_dock(hwnd, |d| d.place());
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
                with_dock(hwnd, |d| d.mark_dirty());
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Messages for the hidden host window: timers for every dock, quitting, screens and Explorer changing.
extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_TIMER => {
                match wp.0 {
                    running::REFRESH_TIMER => {
                        let _ = KillTimer(Some(hwnd), running::REFRESH_TIMER);
                        with_all(|d| d.refresh());
                    }
                    T_POLL => {
                        taskbar::enforce();
                        with_all(|d| d.refresh());
                    }
                    T_CLOCK => with_all(|d| d.tick_clock()),
                    tray::PLACE_TIMER => {
                        if tray::place() {
                            let _ = KillTimer(Some(hwnd), tray::PLACE_TIMER);
                        }
                    }
                    T_SCREENS => {
                        let _ = KillTimer(Some(hwnd), T_SCREENS);
                        build_docks();
                        taskbar::enforce();
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            // A screen was added, removed or changed resolution. These come in bursts: rebuild once things settle.
            WM_DISPLAYCHANGE => {
                SetTimer(Some(hwnd), T_SCREENS, 600, None);
                LRESULT(0)
            }
            WM_HOTKEY if wp.0 as i32 == HOTKEY_QUIT => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_QUERYENDSESSION => LRESULT(1),
            WM_ENDSESSION => {
                taskbar::restore();
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = UnregisterHotKey(Some(hwnd), HOTKEY_QUIT);
                PostQuitMessage(0);
                LRESULT(0)
            }
            // Explorer restarted: the taskbar came back, so hide it again.
            m if m != 0 && m == TASKBAR_CREATED.get() => {
                tray::grab(); // the old ^ button went away with the old taskbar
                taskbar::hide();
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn screens() -> Vec<HMONITOR> {
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        unsafe { (*(lp.0 as *mut Vec<HMONITOR>)).push(m) };
        TRUE
    }
    let mut v: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

/// (Re)creates one dock per connected screen.
fn build_docks() {
    for d in DOCKS.take() {
        d.destroy();
    }
    let instance: HINSTANCE = match unsafe { GetModuleHandleW(None) } {
        Ok(m) => m.into(),
        Err(_) => return,
    };
    let mut docks = Vec::new();
    for m in screens() {
        let cfg = config::Config::load();
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe {
            let _ = GetMonitorInfoW(m, &mut mi);
        }
        let r = mi.rcMonitor;
        let backdrop = if cfg.blur { backdrop::Backdrop::new(instance) } else { None };
        let created = unsafe {
            CreateWindowExW(
                // NOREDIRECTIONBITMAP: DirectComposition gives true per-pixel alpha.
                // TOOLWINDOW: not in Alt+Tab. NOACTIVATE: never takes focus. TOPMOST: above apps.
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                DOCK_CLASS,
                w!("Harbor"),
                WS_POPUP,
                r.left, r.bottom - 100, 100, 100, // start on its own screen, so it gets that screen's scale
                backdrop.as_ref().map(|b| b.hwnd), // owned by the blur window, so it stays above it
                None,
                Some(instance),
                None,
            )
        };
        let Ok(hwnd) = created else {
            if let Some(b) = &backdrop {
                unsafe {
                    let _ = DestroyWindow(b.hwnd);
                }
            }
            continue;
        };
        docks.push(Dock::new(hwnd, m, cfg, backdrop));
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
    DOCKS.set(docks);
}

extern "system" fn on_console_ctrl(_: u32) -> BOOL {
    taskbar::restore();
    FALSE // let the default handler end the process
}

/// Asks a running Harbor to quit, the way Ctrl+Alt+Q does (so it brings the taskbar back), and waits
/// up to 5 seconds for it to exit. Used by the uninstaller and by setup before replacing the exe.
fn quit_running() {
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        let Ok(host) = FindWindowW(HOST_CLASS, PCWSTR::null()) else { return };
        let mut pid = 0;
        GetWindowThreadProcessId(host, Some(&mut pid));
        let process = OpenProcess(PROCESS_SYNCHRONIZE, false, pid).ok();
        let _ = PostMessageW(Some(host), WM_HOTKEY, WPARAM(HOTKEY_QUIT as usize), LPARAM(0));
        if let Some(p) = process {
            WaitForSingleObject(p, 5000);
            let _ = CloseHandle(p);
        }
    }
}

fn main() -> Result<()> {
    // Command-line use, for the installer: `--quit`, and `--autostart on|off` (start at sign-in).
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--quit") => {
            quit_running();
            return Ok(());
        }
        Some("--autostart") => {
            let mut cfg = config::Config::load();
            cfg.start_with_windows = args.get(1).is_some_and(|v| v == "on");
            cfg.save();
            shell::set_autostart(cfg.start_with_windows);
            return Ok(());
        }
        _ => {}
    }
    // Put the taskbar back no matter how we exit.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        taskbar::restore();
        default_hook(info);
    }));
    unsafe {
        let _ = SetConsoleCtrlHandler(Some(on_console_ctrl), true);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); // the shell icon APIs need COM
        // One dock at a time.
        let _mutex = CreateMutexW(None, true, w!("Local\\Harbor.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
    }
    let result = run();
    taskbar::restore();
    result
}

fn register(instance: HINSTANCE, class: PCWSTR, proc: WNDPROC) -> Result<()> {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: proc,
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err(windows::core::Error::from_thread());
        }
    }
    Ok(())
}

fn run() -> Result<()> {
    unsafe {
        shell::set_autostart(config::Config::load().start_with_windows);

        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        register(instance, DOCK_CLASS, Some(dock_proc))?;
        register(instance, HOST_CLASS, Some(host_proc))?;
        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));

        // Never shown, but a real top-level window so it hears screen changes and Explorer restarts.
        let host = CreateWindowExW(WS_EX_TOOLWINDOW, HOST_CLASS, w!("Harbor host"), WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None)?;
        HOST.set(host.0 as isize);

        build_docks();
        let _ = RegisterHotKey(Some(host), HOTKEY_QUIT, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 'Q' as u32);
        running::watch(host);
        SetTimer(Some(host), T_CLOCK, 1000, None);
        SetTimer(Some(host), T_POLL, 3000, None); // safety net in case a window event is missed
        tray::grab(); // the taskbar ^ can only be looked up while the taskbar shows
        taskbar::hide();

        // Animate at the display's refresh rate while something moves; sleep otherwise.
        let mut msg = MSG::default();
        'run: loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'run;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if repost_deferred() {
                continue; // handle them now that the docks are free
            }
            let mut moving = false;
            with_all(|d| moving |= d.frame());
            if !moving {
                let _ = WaitMessage();
            }
        }
        for d in DOCKS.take() {
            d.destroy();
        }
        tray::release();
    }
    Ok(())
}
