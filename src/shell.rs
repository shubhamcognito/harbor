//! Shell helpers: app names, ids and 256px icons, launching, Win+key shortcuts, clock text, autostart.
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, DATE_SHORTDATE, TIME_NOSECONDS};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::EnhancedStorage::{PKEY_AppUserModel_ID, PKEY_Link_TargetParsingPath};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub struct Icon {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>, // premultiplied alpha, top-down rows
}

pub struct Info {
    pub name: String,
    pub icon: Icon,
    pub ids: Vec<String>, // lowercase paths and AppUserModelIDs used to match running windows
}

/// Name, matching ids and icon for an .exe, .lnk or shell:AppsFolder\<AppID> path.
pub fn describe(path: &str) -> Option<Info> {
    unsafe {
        let item: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let mut name = item.GetDisplayName(SIGDN_NORMALDISPLAY).map(|p| take(p)).unwrap_or_default();
        if name.to_lowercase().ends_with(".exe") {
            name.truncate(name.len() - 4);
        }
        let mut ids = vec![path.to_lowercase()];
        if let Some(i) = path.to_lowercase().find("appsfolder\\") {
            ids.push(path[i + 11..].to_lowercase());
        }
        for key in [&PKEY_Link_TargetParsingPath, &PKEY_AppUserModel_ID] {
            if let Ok(p) = item.GetString(key) {
                let s = take(p);
                if !s.is_empty() {
                    ids.push(s.to_lowercase());
                }
            }
        }
        let factory: IShellItemImageFactory = windows::core::Interface::cast(&item).ok()?;
        let hbm = factory.GetImage(SIZE { cx: 256, cy: 256 }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK).ok()?;
        let icon = to_bgra(hbm);
        let _ = DeleteObject(hbm.into());
        Some(Info { name, icon: icon?, ids })
    }
}

unsafe fn take(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

pub fn launch(path: &str) {
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(expand(path)), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

pub fn expand(s: &str) -> String {
    let mut buf = vec![0u16; 2048];
    let n = unsafe { ExpandEnvironmentStringsW(&HSTRING::from(s), Some(&mut buf)) } as usize;
    if n == 0 || n > buf.len() {
        return s.to_string();
    }
    String::from_utf16_lossy(&buf[..n - 1])
}

/// Presses Win+<key>, e.g. Win+N (notifications) or Win+A (quick settings).
pub fn win_key(vk: VIRTUAL_KEY) {
    let key = |k: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, ..Default::default() } },
    };
    let inputs = [key(VK_LWIN, false), key(vk, false), key(vk, true), key(VK_LWIN, true)];
    unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
}

/// Opens (or closes) the Start menu, like pressing the Windows key on its own.
pub fn start_menu() {
    let key = |up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_LWIN, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, ..Default::default() } },
    };
    unsafe { SendInput(&[key(false), key(true)], std::mem::size_of::<INPUT>() as i32) };
}

/// The time, and the short date on a second line, both in the user's Windows format like the taskbar's.
pub fn clock_text() -> String {
    let (mut time, mut date) = ([0u16; 64], [0u16; 64]);
    let (t, d) = unsafe {
        (
            GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, None, PCWSTR::null(), Some(&mut time)),
            GetDateFormatEx(PCWSTR::null(), DATE_SHORTDATE, None, PCWSTR::null(), Some(&mut date), PCWSTR::null()),
        )
    };
    // The lengths count the closing zero.
    let text = |buf: &[u16], n: i32| String::from_utf16_lossy(&buf[..(n - 1).max(0) as usize]);
    format!("{}\n{}", text(&time, t), text(&date, d))
}

#[derive(Clone, Copy, PartialEq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool, // plugged in (Windows shows the charging bolt whenever on AC)
    pub saver: bool,    // energy saver is on
}

/// Battery state, or None on a PC without a battery (or when Windows can't tell).
pub fn battery() -> Option<Battery> {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut st = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut st).ok()? };
    // 128 = no system battery, 255 = unknown status; 255 percent = unknown.
    if st.BatteryFlag & 128 != 0 || st.BatteryFlag == 255 || st.BatteryLifePercent > 100 {
        return None;
    }
    Some(Battery { percent: st.BatteryLifePercent, charging: st.ACLineStatus == 1, saver: st.SystemStatusFlag == 1 })
}

/// The Windows accent color as (r, g, b) in 0..1, the one the taskbar uses for the active app.
/// Falls back to the default Windows blue if it can't be read.
pub fn accent_color() -> (f32, f32, f32) {
    let mut v = 0u32;
    let mut size = 4u32;
    let ok = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor"), RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as *mut _), Some(&mut size))
    };
    if ok.is_err() {
        return (0.0, 0.47, 0.83);
    }
    let c = |shift: u32| ((v >> shift) & 0xff) as f32 / 255.0;
    (c(0), c(8), c(16)) // stored as 0xAABBGGRR
}

/// Adds or removes the dock from HKCU\...\Run (your own startup apps, no admin needed).
pub fn set_autostart(on: bool) {
    let key = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    unsafe {
        if on {
            let Ok(exe) = std::env::current_exe() else { return };
            let wide: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().chain(Some(0)).collect();
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, key, w!("Harbor"), REG_SZ.0, Some(wide.as_ptr() as *const _), (wide.len() * 2) as u32);
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, key, w!("Harbor"));
        }
        // The entry the dock used before it was renamed Harbor.
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, key, w!("RustDock"));
    }
}

unsafe fn to_bgra(hbm: HBITMAP) -> Option<Icon> {
    let mut bm = BITMAP::default();
    if GetObjectW(hbm.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut px = vec![0u8; (w * h * 4) as usize];
    let hdc = GetDC(None);
    let lines = GetDIBits(hdc, hbm, 0, h as u32, Some(px.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
    ReleaseDC(None, hdc);
    if lines == 0 {
        return None;
    }
    // The shell can hand back no alpha, straight alpha or premultiplied alpha. Normalize to premultiplied.
    if px.chunks_exact(4).all(|p| p[3] == 0) {
        px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
    } else if px.chunks_exact(4).any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]) {
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            for c in &mut p[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
    }
    Some(Icon { w: w as u32, h: h as u32, bgra: px })
}
