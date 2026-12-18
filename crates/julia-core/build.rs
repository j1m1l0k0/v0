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
                link_static_mingw_stdcpp();
            }
            _ => {}
        }
    }
}

/// Ensures `julia_core.dll` built with `x86_64-pc-windows-gnu` statically links
/// `libstdc++.a` (pulled in by `larp-gpu`'s C++ D3D12MA allocator) so standalone
/// game directories do not require `libstdc++-6.dll` on `PATH`.
fn link_static_mingw_stdcpp() {
    let Ok(out_dir) = env::var("OUT_DIR").map(PathBuf::from) else {
        return;
    };
    let cxx = env::var("CXX").unwrap_or_else(|_| "x86_64-w64-mingw32-g++".to_string());
    let output = std::process::Command::new(&cxx)
        .arg("-print-file-name=libstdc++.a")
        .output()
        .or_else(|_| {
            std::process::Command::new("g++")
                .arg("-print-file-name=libstdc++.a")
                .output()
        });
    let Ok(output) = output else {
        return;
    };
    if !output.status.success() {
        return;
    }
    let archive = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    if archive.is_file() {
        let staged = out_dir.join("libstdc++.a");
        if std::fs::copy(&archive, &staged).is_ok() {
            println!("cargo:rustc-link-search=native={}", out_dir.display());
        }
    }
}
