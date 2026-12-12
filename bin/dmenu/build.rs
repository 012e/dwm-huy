fn main() {
    let target_family = std::env::var("CARGO_CFG_TARGET_FAMILY").unwrap_or_default();
    if target_family == "unix" {
        if std::env::var_os("CARGO_FEATURE_XINERAMA").is_some() {
            println!("cargo:rustc-link-lib=Xinerama");
        }
        println!("cargo:rustc-link-lib=X11");
    }
}
