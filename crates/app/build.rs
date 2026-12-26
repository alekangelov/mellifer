//! The icon of mellifer-app.exe.
fn main() {
    println!("cargo:rerun-if-changed=assets/mellifer.ico");
    #[cfg(windows)]
    if let Err(e) = winresource::WindowsResource::new()
        .set_icon("assets/mellifer.ico")
        .compile()
    {
        // Only the icon is missing then.
        println!("cargo:warning=no app icon: {e}");
    }
}
