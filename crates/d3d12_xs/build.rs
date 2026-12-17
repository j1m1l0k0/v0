use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let def_path = manifest_dir.join("exports.def");
    println!("cargo:rerun-if-changed={}", def_path.display());

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        match env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => {
                println!("cargo:rustc-cdylib-link-arg=/DEF:{}", def_path.display());
            }
            Ok("gnu") => {
                println!("cargo:rustc-cdylib-link-arg={}", def_path.display());
            }
            _ => {}
        }
    }
}
