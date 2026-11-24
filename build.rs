fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for lib in ["x11", "xft", "xinerama", "fontconfig", "freetype2"] {
        if let Err(err) = pkg_config::Config::new().probe(lib) {
            panic!("failed to locate required system library '{lib}' via pkg-config: {err}");
        }
    }
}
