fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .set("ProductName", "Packover")
        .set("FileDescription", "Packover")
        .set("LegalCopyright", "Copyright (c) 2026 cha-afk, MIT License")
        .compile()
        .expect("add the Windows icon");
}
