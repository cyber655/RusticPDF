//! Gives the .exe its icon. On macOS, `bundle-macos.sh` does that for the app.

fn main() {
    let has_models = ["lines", "letters"].iter().all(|m| std::path::Path::new(&format!("assets/ocr/{m}.onnx")).exists());
    let script = if cfg!(windows) { "fetch-windows.ps1" } else { "./fetch-ocr.sh" };
    assert!(has_models, "The models for text in scans are missing. Run {script} first");
    println!("cargo::rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .compile()
        .expect("the icon can be put into the .exe");
}
