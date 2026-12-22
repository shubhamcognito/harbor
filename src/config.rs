//! dock.toml: settings and pinned apps. Looked up next to the exe, then in the current folder.
use std::path::PathBuf;

pub struct Config {
    pub icon_size: f32,
    pub magnification: f32,
    pub autohide: bool,
    pub blur: bool,
    pub show_clock: bool,
    pub show_battery: bool,
    pub show_badges: bool,
    pub start_with_windows: bool,
    pub apps: Vec<String>,
    path: PathBuf,
}

const DEFAULT_APPS: &[&str] = &[
    r"C:\Windows\explorer.exe",
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
];

impl Config {
    pub fn load() -> Self {
        // A dock.toml next to the exe (or in the current folder) wins, so a copied folder runs on its own.
        // Otherwise, as when installed, settings live in %APPDATA%\Harbor, which is always writable.
        let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())).unwrap_or_default();
        let user = std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Harbor").join("dock.toml"));
        let candidates: Vec<PathBuf> = [Some(exe_dir.join("dock.toml")), Some(PathBuf::from("dock.toml")), user.clone()].into_iter().flatten().collect();
        let found = candidates.iter().find(|p| p.exists()).cloned();
        let default_path = user.unwrap_or_else(|| candidates[0].clone());
        let mut c = Config {
            icon_size: 48.0,
            magnification: 1.8,
            autohide: false,
            blur: true,
            show_clock: true,
            show_battery: true,
            show_badges: true,
            start_with_windows: false,
            apps: Vec::new(),
            path: found.clone().unwrap_or(default_path),
        };
        match found.and_then(|p| std::fs::read_to_string(p).ok()) {
            Some(src) => c.parse(&src),
            None => {
                c.apps = DEFAULT_APPS.iter().map(|s| s.to_string()).collect();
                c.save();
            }
        }
        c
    }

    fn parse(&mut self, src: &str) {
        let mut in_apps = false;
        for line in src.lines() {
            let (code, strings) = scan(line);
            if in_apps {
                self.apps.extend(strings);
                in_apps = !code.contains(']');
                continue;
            }
            let Some((key, val)) = code.split_once('=') else { continue };
            let (key, val) = (key.trim(), val.trim());
            let num = val.parse::<f32>().ok();
            let on = val == "true";
            match key {
                "icon_size" => self.icon_size = num.unwrap_or(48.0).clamp(24.0, 128.0),
                "magnification" => self.magnification = num.unwrap_or(1.8).clamp(1.0, 3.0),
                "autohide" => self.autohide = on,
                "blur" => self.blur = on,
                "show_clock" => self.show_clock = on,
                "show_battery" => self.show_battery = on,
                "show_badges" => self.show_badges = on,
                "start_with_windows" => self.start_with_windows = on,
                "apps" => {
                    self.apps.extend(strings);
                    in_apps = !code.contains(']');
                }
                _ => {}
            }
        }
    }

    pub fn save(&self) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let quote = |s: &String| if s.contains('\'') { format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")) } else { format!("'{s}'") };
        let apps: String = self.apps.iter().map(|a| format!("  {},\n", quote(a))).collect();
        let text = format!(
            "# Harbor settings. Changes apply the next time the dock starts.\n\
             icon_size = {}            # icon size in DIPs (24 to 128)\n\
             magnification = {}        # how big icons grow under the mouse; 1.0 turns it off\n\
             autohide = {}             # slide the dock away until the mouse reaches the bottom edge\n\
             blur = {}                 # blurred see-through background\n\
             show_clock = {}\n\
             show_battery = {}         # battery icon and percentage (hidden on PCs without a battery)\n\
             show_badges = {}          # unread counts on app icons, for apps that show one in their window title\n\
             start_with_windows = {}   # true adds the dock to your startup apps; false removes it\n\n\
             # Pinned apps, left to right. Single quotes keep backslashes as they are.\n\
             # Works with .exe, .lnk, %ENV% variables and Store apps (shell:AppsFolder\\<AppID>;\n\
             # run Get-StartApps in PowerShell to list the IDs). Apps that aren't installed are skipped.\n\
             apps = [\n{}]\n",
            self.icon_size, self.magnification, self.autohide, self.blur, self.show_clock, self.show_battery, self.show_badges, self.start_with_windows, apps
        );
        let _ = std::fs::write(&self.path, text);
    }
}

/// Splits a line into the code outside quotes (up to a # comment) and the quoted strings in it.
fn scan(line: &str) -> (String, Vec<String>) {
    let (mut code, mut strings) = (String::new(), Vec::new());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '#' => break,
            '\'' => strings.push(chars.by_ref().take_while(|&c| c != '\'').collect()),
            '"' => {
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => s.extend(chars.next()),
                        c => s.push(c),
                    }
                }
                strings.push(s);
            }
            c => code.push(c),
        }
    }
    (code, strings)
}
