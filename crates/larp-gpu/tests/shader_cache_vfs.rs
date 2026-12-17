//! Integration test verifying that the shader cache opens `shaders.pak`
//! read-only instead of creating loose `00..ff` shard directories when another
//! writer holds `shaders.pak.lock`.

use larp_pipeline::VfsShaderCache;

#[test]
fn locked_shader_pack_never_creates_loose_shard_directories() {
    let dir = std::env::temp_dir().join(format!(
        "vodka-shader-cache-busy-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Hold the writer lock on `shaders.pak` as another running process would.
    let owner = VfsShaderCache::open(dir.join("shaders.pak")).unwrap();
    assert!(owner.is_writable());

    // Opening the process-wide shader cache on the same directory must fall
    // back to read-only VFS mode rather than `Disk::Files`.
    larp_gpu::shader_cache::use_shader_cache(dir.clone());
    assert!(
        !larp_gpu::shader_cache_is_writable(&dir),
        "shader cache should report read-only when another writer owns shaders.pak.lock"
    );

    // No 2-hex-digit loose shard directories (`00`..`ff`) may be created.
    let subdirs: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .collect();
    assert!(
        subdirs.is_empty(),
        "expected no loose shard subdirectories under {}, found {subdirs:?}",
        dir.display()
    );

    // Flushing ignores read-only shader caches cleanly.
    larp_gpu::flush_shader_cache().unwrap();

    owner.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
