//! Gives the .exe its icon and its name. On macOS, `bundle-macos.sh` does that for the app.

fn main() {
    let has_models = ["lines", "letters", "again"].iter().all(|m| std::path::Path::new(&format!("assets/ocr/{m}.onnx")).exists());
    let script = if cfg!(windows) { "fetch-windows.ps1" } else { "./fetch-ocr.sh" };
    assert!(has_models, "The models for text in scans are missing. Run {script} first");
    println!("cargo::rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        // Shown under "Open with" and in the Task Manager. Otherwise it is the name of the package, in lowercase.
        .set("FileDescription", "RusticPDF")
        .set("ProductName", "RusticPDF")
        .compile()
        .expect("the icon and the name can be put into the .exe");
}
