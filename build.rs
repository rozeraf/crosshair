//! Embeds the icon and version info into the Windows executable.

fn main() {
    println!("cargo:rerun-if-changed=assets/crosshair.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/crosshair.ico")
            .set("ProductName", "Crosshair")
            .set("FileDescription", "Crosshair");
        if let Err(e) = res.compile() {
            println!("cargo:warning=no icon in the executable: {e}");
        }
    }
}
