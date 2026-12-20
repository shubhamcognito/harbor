//! Puts the app icon and version details into harbor.exe (shown in Explorer, the Start menu and Task Manager).
fn main() {
    println!("cargo:rerun-if-changed=assets/harbor.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/harbor.ico");
        res.set("ProductName", "Harbor");
        res.set("FileDescription", "Harbor");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the icon: {e}");
        }
    }
}
