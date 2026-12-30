//! Puts the icons into the program. The numbers match those in the tray code.

fn main() -> std::io::Result<()> {
    println!("cargo::rerun-if-changed=assets");
    winresource::WindowsResource::new()
        .set_icon_with_id("assets/recording.ico", "1")
        .set_icon_with_id("assets/paused.ico", "2")
        .set("ProductName", "Slipstream")
        .set("FileDescription", "Slipstream")
        .compile()
}
