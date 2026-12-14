//! Rust Dock: a macOS-style dock for Windows that replaces the taskbar.
//! Ctrl+Alt+Q or right-click > Quit dock exits and brings the taskbar back.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // console only in debug builds

mod backdrop;
mod config;
mod dock;
mod gfx;
mod running;
mod shell;
mod taskbar;

use std::cell::{Cell, RefCell};
use windows::core::{w, Result, BOOL, HSTRING, PCWSTR};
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

thread_local! {
    static DOCK: RefCell<Option<Dock>> = const { RefCell::new(None) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

/// Runs `f` on the dock unless it's already in use further up the stack (re-entrant messages).
fn with_dock<R>(f: impl FnOnce(&mut Dock) -> R) -> Option<R> {
    DOCK.with(|d| d.try_borrow_mut().ok().and_then(|mut d| d.as_mut().map(f)))
}

fn dips(hwnd: HWND, lp: LPARAM) -> (f32, f32) {
    let s = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
    ((lp.0 & 0xFFFF) as i16 as f32 / s, ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / s)
}

fn perform(hwnd: HWND, a: Action) {
    match a {
        Action::Launch(p) => shell::launch(&p),
        Action::Activate(h) => running::activate(h),
        Action::Minimize(v) => v.into_iter().for_each(running::minimize),
        Action::Close(v) => v.into_iter().for_each(running::close),
        Action::WinKey(vk) => shell::win_key(vk),
        Action::Quit => unsafe {
            let _ = DestroyWindow(hwnd);
        },
    }
}

fn show_menu(hwnd: HWND, x: f32, y: f32) {
    let Some(info) = with_dock(|d| d.menu_info(x, y)) else { return };
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let add = |id: usize, text: &str, flags: MENU_ITEM_FLAGS| {
            let _ = AppendMenuW(menu, flags, id, &HSTRING::from(text));
        };
        if info.key.is_some() {
            if info.windows > 0 {
                add(1, "Open new window", MF_STRING);
            }
            if info.pinned { add(3, "Remove from dock", MF_STRING) } else { add(2, "Keep in dock", MF_STRING) }
            if info.windows > 0 {
                add(4, if info.windows > 1 { "Close all windows" } else { "Close window" }, MF_STRING);
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }
        add(5, "Auto-hide dock", if info.autohide { MF_STRING | MF_CHECKED } else { MF_STRING });
        add(6, "Quit dock", MF_STRING);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd); // required so the menu closes when you click elsewhere
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_CENTERALIGN, pt.x, pt.y - 8, None, hwnd, None);
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        if let Some(Some(a)) = with_dock(|d| d.menu_command(info.key, cmd.0 as u32)) {
            perform(hwnd, a);
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize), // clicking the dock never steals focus
            WM_MOUSEMOVE => {
                let (x, y) = dips(hwnd, lp);
                with_dock(|d| d.on_move(x, y));
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                with_dock(|d| d.on_leave());
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = dips(hwnd, lp);
                if with_dock(|d| d.on_down(x, y)) == Some(true) {
                    SetCapture(hwnd);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = dips(hwnd, lp);
                let _ = ReleaseCapture();
                if let Some(Some(a)) = with_dock(|d| d.on_up(x, y)) {
                    perform(hwnd, a);
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                let (x, y) = dips(hwnd, lp);
                show_menu(hwnd, x, y);
                LRESULT(0)
            }
            WM_TIMER => {
                match wp.0 {
                    running::REFRESH_TIMER => {
                        let _ = KillTimer(Some(hwnd), running::REFRESH_TIMER);
                        with_dock(|d| d.refresh());
                    }
                    T_POLL => {
                        with_dock(|d| d.refresh());
                    }
                    T_CLOCK => {
                        with_dock(|d| d.tick_clock());
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_DPICHANGED | WM_DISPLAYCHANGE => {
                with_dock(|d| d.place());
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
                with_dock(|d| d.mark_dirty());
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
                taskbar::hide();
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

extern "system" fn on_console_ctrl(_: u32) -> BOOL {
    taskbar::restore();
    FALSE // let the default handler end the process
}

fn main() -> Result<()> {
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
        let _mutex = CreateMutexW(None, true, w!("Local\\RustDock.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
    }
    let result = run();
    taskbar::restore();
    result
}

fn run() -> Result<()> {
    unsafe {
        let cfg = config::Config::load();
        shell::set_autostart(cfg.start_with_windows);

        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("RustDock");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));

        let backdrop = if cfg.blur { backdrop::Backdrop::new(instance) } else { None };
        let hwnd = CreateWindowExW(
            // NOREDIRECTIONBITMAP: DirectComposition gives true per-pixel alpha.
            // TOOLWINDOW: not in Alt+Tab. NOACTIVATE: never takes focus. TOPMOST: above apps.
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("Rust Dock"),
            WS_POPUP,
            0, 0, 100, 100,
            backdrop.as_ref().map(|b| b.hwnd), // owned by the blur window, so it stays above it
            None,
            Some(instance),
            None,
        )?;

        DOCK.set(Some(Dock::new(hwnd, cfg, backdrop)));
        let _ = RegisterHotKey(Some(hwnd), HOTKEY_QUIT, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 'Q' as u32);
        running::watch(hwnd);
        SetTimer(Some(hwnd), T_CLOCK, 1000, None);
        SetTimer(Some(hwnd), T_POLL, 3000, None); // safety net in case a window event is missed
        taskbar::hide();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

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
            if !with_dock(|d| d.frame()).unwrap_or(false) {
                let _ = WaitMessage();
            }
        }
        DOCK.set(None);
    }
    Ok(())
}
