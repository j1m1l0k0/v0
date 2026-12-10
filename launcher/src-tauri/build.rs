fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    // Release identity checked by scripts/build-release.ps1 (see apps/larp/build.rs).
    println!("cargo:rerun-if-env-changed=VODKA_BUILD_ID");
    let id = std::env::var("VODKA_BUILD_ID").ok().filter(|v| !v.is_empty());
    println!("cargo:rustc-env=VODKA_BUILD_ID={}", id.as_deref().unwrap_or("dev"));
    tauri_build::build();
}
