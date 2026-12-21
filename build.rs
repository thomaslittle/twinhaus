//! Embeds the Twinhaus icon (resource id 1, which GPUI loads for the window)
//! and version info into the Windows executable.
fn main() {
    println!("cargo:rerun-if-changed=assets/brand/twinhaus.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/brand/twinhaus.ico");
        res.set("ProductName", "Twinhaus");
        res.set("FileDescription", "Twinhaus");
        if let Err(e) = res.compile() {
            println!("cargo:warning=icon not embedded: {e}");
        }
    }
}
