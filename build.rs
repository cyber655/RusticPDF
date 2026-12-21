//! Gives the .exe its icon. On macOS, `bundle-macos.sh` does that for the app.

fn main() {
    println!("cargo::rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .compile()
        .expect("the icon can be put into the .exe");
}
