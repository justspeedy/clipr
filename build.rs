include!("src/icon.rs");

fn main() {
    println!("cargo:rerun-if-changed=assets/clipr.ico");
    println!("cargo:rerun-if-changed=assets/icon-B.svg");
    println!("cargo:rerun-if-changed=src/icon.rs");
    let ico_path = std::path::Path::new("assets/clipr.ico");
    if !ico_path.exists() {
        std::fs::create_dir_all("assets").ok();
        std::fs::write(ico_path, ico(&[16, 32, 48, 64, 256])).expect("write assets/clipr.ico");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        if std::env::var_os("RC_PATH").is_none()
            && std::path::Path::new("/usr/bin/llvm-rc").exists()
        {
            // Host llvm-rc is enough for cargo-xwin MSVC resource embedding.
            unsafe { std::env::set_var("RC_PATH", "/usr/bin/llvm-rc") };
        }
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/clipr.ico");
        if let Err(e) = res.compile() {
            println!("cargo:warning=windows icon resource skipped: {e}");
        }
    }
}
