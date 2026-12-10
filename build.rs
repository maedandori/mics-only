fn main() {
    // Explicitly embed a normal-user UAC manifest for every Windows EXE.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref()==Ok("windows") &&
       std::env::var("CARGO_CFG_TARGET_ENV").as_deref()==Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:level='asInvoker' uiAccess='false'");
    }
}
