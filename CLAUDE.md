# rust-dock

macOS-style dock for Windows, written in Rust with the `windows` crate (Direct2D on DirectComposition).

## Build
- On Windows use the MSVC toolchain: `rustup default stable-msvc` (needs Visual Studio Build Tools with "Desktop development with C++").
- Do not use the GNU toolchain on Windows: the windows crate needs dlltool, which it lacks.
- Run: `cargo run --release`. The exe is at `target\release\rust-dock.exe`.
- `dock.toml` holds settings and pinned apps; it is read from next to the exe, else the current folder.

## Notes
- The real taskbar is hidden while the dock runs and restored on exit (src/taskbar.rs). Quit with Ctrl+Alt+Q.
- See README.md for what each file does.
