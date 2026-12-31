//! Gives the Windows program its icon.

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/icon.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("../../packaging/icon.ico")
        .set("ProductName", "Color Tune")
        .set("FileDescription", "Color Tune")
        .compile()
        .expect("could not add the icon");
}
