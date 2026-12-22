[![Download Harbor](https://img.shields.io/github/v/release/shubhamcognito/harbor?label=Download&style=for-the-badge)](https://github.com/shubhamcognito/harbor/releases/latest)
# Harbor

A macOS-style dock for Windows that replaces the taskbar: sharp icons, magnification, running-app indicators, a
Start button, a battery indicator and a clock. Written in Rust, drawn on the GPU.

## Just run it

1. Put `harbor.exe` and `dock.toml` in the same folder.
2. Double-click `harbor.exe`. The taskbar hides and a dock appears at the bottom of every screen.
3. Quit with **Ctrl+Alt+Q** or right-click the dock > **Quit dock**. The taskbar comes back as it was.

Only one dock runs at a time. If the dock is force-closed (Task Manager) and the taskbar stays hidden,
start the dock again and quit it normally, or restart Windows Explorer.

## Install it

Run `HarborSetup-<version>.exe`. It installs for your Windows account only (no admin prompt) into
`%LOCALAPPDATA%\Programs\Harbor`, adds Harbor to the Start menu, and can start it when you sign in.
Uninstall it from Settings > Apps; that quits the dock first, so the taskbar comes back. The installer
isn't signed with a code-signing certificate, so Windows SmartScreen may warn about an unknown
publisher: choose **More info > Run anyway**.

To build the installer, install [Inno Setup 6](https://jrsoftware.org/isinfo.php) once
(`winget install JRSoftware.InnoSetup`), then run `.\build-installer.ps1`. It writes
`dist\HarborSetup-<version>.exe`, taking the version from `Cargo.toml`.

From the command line, `harbor.exe --quit` quits a running dock the way Ctrl+Alt+Q does, and
`harbor.exe --autostart on` (or `off`) turns starting at sign-in on or off.

## Using the dock

- **Click an app**: opens it if it isn't running, brings it forward if it is. If it's already in front, each click switches to its next window; once every window has had a turn, the next click minimizes them all.
- **Shift+click**: opens a new window of that app.
- **Right-click an app**: open new window, keep in dock or remove from dock. A big red **Close window** button sits at the bottom of the menu, right above the pointer.
- **Right-click anywhere on the dock**: open Task Manager, turn auto-hide on or off, quit the dock.
- **Drag a pinned icon sideways** to reorder. The order is saved to `dock.toml`.
- **Windows button** (left end of the dock): opens Start, like the Windows key.
- **^ button** (after the divider): hidden tray icons (OneDrive, Slack, VPN and other background apps), the same panel as the taskbar's ^. It opens above the dock on whichever screen you click; click again, or anywhere else, to close it.
- **Clock**: notifications and calendar (same as Win+N).
- **Battery**: quick settings for Wi-Fi, sound, brightness and battery (same as Win+A).
- Running apps that aren't pinned appear after your pinned apps; the pills under an icon show how many windows it has open (one per window, up to three). When one of them is the window in front, its pill is wider and in your Windows accent color.
- The dock hides itself while a fullscreen video or game is in front (only on that screen).
- Every screen gets its own dock with the same apps; pinning, reordering and auto-hide apply to all of them.
  Plugging in or removing a screen adds or removes its dock.

## Settings (`dock.toml`)

The dock looks for `dock.toml` next to the exe first, then in the folder you start it from, then in
`%APPDATA%\Harbor` (where the installed app keeps it). If there is none, it creates one there with defaults. Changes apply the next time the dock starts.

| Setting | Default | What it does |
|---|---|---|
| `icon_size` | 48 | Icon size in DIPs (24 to 128) |
| `magnification` | 1.8 | How big icons grow under the mouse; 1.0 turns it off |
| `autohide` | false | Slide the dock away until the mouse touches the bottom edge |
| `blur` | true | Blurred see-through background behind the dock |
| `show_clock` | true | Show the time and date |
| `show_battery` | true | Show the battery icon and percentage (hidden automatically on PCs without a battery) |
| `show_badges` | true | Show unread counts on app icons, for apps that put one in their window title, such as Slack (browsers are skipped) |
| `start_with_windows` | false | true adds the dock to your startup apps (your user only); false removes it |
| `apps` | Explorer, Edge, Terminal, Settings | Pinned apps, left to right |

Pinned apps can be `.exe` paths, `.lnk` shortcuts, paths with `%ENV%` variables, or Store apps written as
`shell:AppsFolder\<AppID>`. Run `Get-StartApps` in PowerShell to see every app's AppID. Use single quotes
around Windows paths so backslashes stay as they are. Apps that aren't installed are skipped.

Note: with `autohide = false`, maximized windows extend under the dock (Windows sees the full screen as free
because the taskbar is set to auto-hide). Turn on `autohide` if you want the dock out of the way.

## Build from source (Windows)

1. Install Rust from https://rustup.rs and choose the MSVC toolchain (default). This needs the
   "Desktop development with C++" workload from Visual Studio Build Tools.
2. Recreate this folder layout, for example in `C:\Users\<you>\Downloads\Dock`:

```
Dock\
├─ Cargo.toml        dependencies (windows crate 0.62) and release settings
├─ dock.toml         your settings and pinned apps
├─ README.md         this file
└─ src\
   ├─ main.rs        window, message loop, mouse input, menu, hotkey, startup and exit
   ├─ menu.rs        the frosted right-click menu with the red Close button
   ├─ dock.rs        the dock itself: items, layout, magnification, animation, drawing
   ├─ gfx.rs         GPU drawing: Direct3D 11, Direct2D, DirectWrite and DirectComposition
   ├─ backdrop.rs    the blurred background window behind the dock
   ├─ running.rs     finds open app windows, focuses/minimizes/closes them, watches for changes
   ├─ shell.rs       app names and 256px icons, launching, Win+N / Win+A, clock text, startup entry
   ├─ config.rs      reads and writes dock.toml
   ├─ taskbar.rs     hides the Windows taskbar and restores it on exit
   └─ tray.rs        opens the taskbar's hidden-icons flyout from the dock's ^ button
```

If you have `src\apps.rs` from an earlier step, delete it; `shell.rs` replaces it.

3. In that folder run:

```
cargo run --release
```

The exe is built at `target\release\harbor.exe`. Copy it next to `dock.toml` to run it without Cargo.
A debug build (`cargo run`) keeps a console window open, which is handy for seeing errors.
