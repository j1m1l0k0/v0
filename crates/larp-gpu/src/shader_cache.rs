//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content, by the translator
//! that translated it (the BLAKE3 of its sources and settings, [`build`]),
//! and by the rules by hash that apply to the container's program
//! (`larp_shader::emit::rules_for`), so a changed translator never serves
//! an old translation, one that did not change keeps its translations
//! through a rebuild, and a rule by hash edited, added or removed translates
//! again only the programs it applies to. The screen effects the screen effect
//! options leave out of a program are part of its key too, and only of the
//! keys of the programs they change ([`postfx_key`]). Entries go through
//! `larp-pipeline`'s content-addressed cache, which writes them
//! atomically. An unreadable entry is translated again, and a failed
//! write leaves the translation usable by its caller.
//!
//! The entry is our own encoding of [`HostShader`]: a field added to it
//! must be added to `encode` and `decode` too (entries of older builds
//! are ignored anyway).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, Once, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use larp_pipeline::{Cache, CacheKey, ShaderFeatures, VfsShaderCache};
use larp_shader::emit::{HostShader, StaticSampler, Strips, UserData};
use larp_shader::resource::RootIndexedView;
use larp_shader::{HwStage, RootType};

use crate::shader_progress::{self, Stage};

static CACHE: ShaderCache = ShaderCache::new();

/// The cache on disk: the VFS pack (`LARP_VFS=1`) or the entry files it
/// has always used (the default). Both hold the same encoded entries, so
/// the rest of the module does not know which one answered.
enum Disk {
    Files(Cache),
    Pack {
        cache: VfsShaderCache,
        /// The entry files the pack imports from, as the old method wrote
        /// them. `None` when they cannot be opened: the pack still works,
        /// it just has nothing to import.
        legacy: Option<Cache>,
    },
}

struct ShaderCache {
    disk: OnceLock<Disk>,
    hits: AtomicU64,
    misses: AtomicU64,
    store_failures: AtomicU64,
    warn_open: Once,
    warn_write: Once,
}

impl ShaderCache {
    const fn new() -> Self {
        Self {
            disk: OnceLock::new(),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            store_failures: AtomicU64::new(0),
            warn_open: Once::new(),
            warn_write: Once::new(),
        }
    }

    fn open(&self, dir: PathBuf) {
        self.open_with(dir, vfs_asked());
    }

    /// [`Self::open`] for a chosen disk: the tests build both from one
    /// process (`LARP_VFS` is read once).
    fn open_with(&self, dir: PathBuf, vfs: bool) {
        // The pack is the default; `LARP_VFS=0` keeps the entry files the
        // project always had. A pack that cannot be opened falls back to
        // the files: the cache may be unavailable (read-only disk, another
        // writer), and the run must go on exactly as before.
        let opened = if vfs {
            let path = dir.join("shaders.pak");
            match VfsShaderCache::open(path.clone()) {
                Ok(cache) => {
                    tracing::info!(path = %path.display(), "shader cache: the VFS pack is in use (LARP_VFS)");
                    // The entry files stay where the old method put them:
                    // read-only, to import what the pack misses.
                    let legacy = match Cache::open(dir) {
                        Ok(legacy) => Some(legacy),
                        Err(e) => {
                            tracing::debug!(
                                error = %e,
                                "shader cache: the entry files cannot be opened, nothing is imported into the pack"
                            );
                            None
                        }
                    };
                    Ok(Disk::Pack { cache, legacy })
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        path = %path.display(),
                        "shader cache: the VFS pack cannot be opened, the entry files are used"
                    );
                    Cache::open(dir).map(Disk::Files)
                }
            }
        } else {
            Cache::open(dir).map(Disk::Files)
        };
        match opened {
            Ok(disk) => {
                let _ = self.disk.set(disk);
            }
            Err(e) => self.warn_open.call_once(|| {
                self.store_failures.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(
                    error = %e,
                    "shader cache: cannot be opened, every shader is translated afresh"
                );
            }),
        }
    }
}

/// Whether the shader cache is the VFS pack instead of the entry files:
/// the default. `LARP_VFS=0` (`off`, `false`) keeps the entry files. One
/// append-only `.pak` with a writer thread, vacuum and a mapped reader;
/// the files stay readable either way - the pack imports them on first
/// use - so the choice only changes where new entries go.
fn vfs_asked() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| match std::env::var_os("LARP_VFS") {
        None => true,
        Some(v) => {
            let v = v.to_string_lossy();
            !(v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false"))
        }
    })
}

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    CACHE.open(dir);
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (
        CACHE.hits.load(Ordering::Relaxed),
        CACHE.misses.load(Ordering::Relaxed),
    )
}

/// Failed shader publications since startup, plus one if a requested cache
/// could not be opened. Running without requesting a cache is not a failure.
pub fn store_failures() -> u64 {
    CACHE.store_failures.load(Ordering::Relaxed)
}

/// Resolve the same adapter, wave width and heap limits as Play before
/// computing any persistent shader keys, including for Fast preparation.
fn cache_hardware() -> Result<&'static crate::host::Host, &'static str> {
    let host = crate::host::offline_host()?;
    crate::descriptor::host::probe_view_limit();
    Ok(host)
}

/// Fast skips pipeline checks but still needs the hardware translation settings.
pub fn prepare_host_for_cache() -> Result<(), &'static str> {
    cache_hardware().map(|_| ())
}

// Offline preparation owns the process. Only a successful software device
// selection isolates later cache lookups. The environment alone is not
// sufficient since Fast and Play always use hardware.
static OFFLINE_WARP: OnceLock<()> = OnceLock::new();

pub(crate) fn offline_warp() -> bool {
    OFFLINE_WARP.get().is_some()
}

/// Offline pipeline compilation must use the same adapter and translation
/// settings as gameplay, including on hybrid laptops. WARP remains an
/// explicit option for offline validation only.
pub fn pipeline_host() -> Result<larp_shader::emit::host::Host, String> {
    if std::env::var_os("LARP_WARP").is_some_and(|v| v == "1") {
        let device = larp_shader::emit::host::Host::new()?;
        let _ = OFFLINE_WARP.set(());
        return Ok(device);
    }
    let host = cache_hardware()?;
    // SAFETY: the offline creator synchronously submits the supplied
    // descriptor to its own device, just like the runtime creator.
    Ok(unsafe {
        larp_shader::emit::host::Host::with_creator(
            host.device.clone(),
            crate::pipeline::host::compiler_guard::offline,
        )
    })
}

/// Translates `container` through the disk shader cache using the exact same
/// cache key as `larp run`.
pub fn warm_container(container: &[u8]) -> Result<HostShader, String> {
    let hex = blake3::hash(container).to_hex();
    if replacement_abi(container, &hex[..16], None) {
        host_shader_unpromoted(container)
    } else {
        host_shader(container)
    }
}

/// Replacement code expects the original unpromoted bindings. A stripped
/// program keeps the translated code and its ordinary ABI in both paths.
pub(crate) fn replacement_abi(container: &[u8], hash: &str, stage: Option<&str>) -> bool {
    use_replacement_abi(
        stage,
        |stage| crate::shader_replace::has(hash, stage),
        || {
            let c = larp_shader::Container::parse(container).ok()?;
            let programs = larp_shader::native_programs(c.part(larp_shader::FourCC::DXIL)?.data).ok()?;
            programs.iter().find_map(|p| crate::shader_replace::stage_name(p.stage))
        },
        || postfx_strips(container).any(),
    )
}

fn use_replacement_abi(
    stage: Option<&str>,
    has: impl Fn(&str) -> bool,
    discover: impl FnOnce() -> Option<&'static str>,
    stripped: impl FnOnce() -> bool,
) -> bool {
    // Offline discovery has no stage. Decode native programs only for
    // candidate hashes, then verify the actual stage just as gameplay does.
    let stage = stage.or_else(|| {
        if ["vertex", "pixel", "compute", "mesh"].into_iter().any(&has) {
            discover()
        } else {
            None
        }
    });
    stage.is_some_and(has) && !stripped()
}

/// Shaders found in the disk cache and newly translated during this process.
pub fn stats() -> (u64, u64) {
    counts()
}

/// What identifies this translator: the BLAKE3 of its sources
/// (`larp_shader::sources`: the rules by hash are not among them, each
/// program's key takes its own, [`translation_key`]), of this file (the entries' encoding), of
/// the package version, and of the translation settings it runs with (the loop limit, the view heap's null slot and the
/// end of the title's slots there, the clean-up passes, and every
/// `LARP_` switch a translation reads, `larp_shader::SWITCHES`).
/// Feeds a Rust source file into `hash` with comments (`//...`, `/*...*/`) and
/// inconsequential whitespace stripped so comment-only edits never invalidate
/// the translated shader cache.
fn hash_source_normalized(hash: &mut blake3::Hasher, source: &str) {
    let bytes = source.as_bytes();
    let mut norm = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_str = false;
    let mut in_char = false;
    let mut block_depth = 0usize;
    let mut last_ws = true;
    while i < bytes.len() {
        let b = bytes[i];
        if block_depth > 0 {
            if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                block_depth += 1;
                i += 2;
            } else if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                block_depth -= 1;
                i += 2;
                if block_depth == 0 && !last_ws {
                    norm.push(b' ');
                    last_ws = true;
                }
            } else {
                i += 1;
            }
            continue;
        }
        if in_str {
            norm.push(b);
            if b == b'\\' && i + 1 < bytes.len() {
                norm.push(bytes[i + 1]);
                i += 2;
                continue;
            }
            if b == b'"' {
                in_str = false;
            }
            last_ws = false;
            i += 1;
            continue;
        }
        if in_char {
            norm.push(b);
            if b == b'\\' && i + 1 < bytes.len() {
                norm.push(bytes[i + 1]);
                i += 2;
                continue;
            }
            if b == b'\'' {
                in_char = false;
            }
            last_ws = false;
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            block_depth = 1;
            i += 2;
            continue;
        }
        if b.is_ascii_whitespace() {
            if !last_ws {
                norm.push(b' ');
                last_ws = true;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
        } else if b == b'\'' && i + 2 < bytes.len() && (bytes[i + 1] == b'\\' || bytes[i + 2] == b'\'') {
            in_char = true;
        }
        norm.push(b);
        last_ws = false;
        i += 1;
    }
    while norm.last() == Some(&b' ') {
        norm.pop();
    }
    hash.update(&(norm.len() as u64).to_le_bytes());
    hash.update(&norm);
}

// Shared by the translation cache and the warm pipeline manifest.
// Include the *effective* kill policy, which varies by Radeon generation
// even when the environment is identical (vodka-rdna 48f5910).
pub(crate) fn hash_amd_settings(hash: &mut blake3::Hasher) {
    if larp_shader::emit::host_is_amd() {
        hash.update(b"amd");
        // RDNA 2 needs per-lane descriptor indices in one additional program,
        // even if a kill-policy override makes both generations look identical.
        hash.update(&[larp_shader::emit::host_is_rdna2() as u8]);
        if let Some(value) = larp_shader::emit::kills_go_on_key() {
            hash.update(b"LARP_KILLS_GO_ON=");
            hash.update(value.as_bytes());
            hash.update(&[0]);
        }
    }
    hash_gpu_profile_settings(hash);
}

/// Hashes centralized hardware capability policy and physical wave limits into
/// both the translated shader cache and the warm pipeline manifest. Only emits
/// extra bytes when an Intel or wave-16 capability profile is active so
/// existing non-Intel cache keys stay deterministic.
pub(crate) fn hash_gpu_profile_settings(hash: &mut blake3::Hasher) {
    let caps = larp_shader::host_capabilities();
    let waves = larp_shader::host_wave_capabilities();
    let wave16 = larp_shader::emit::host_wave16_cache_bytes();
    if caps.intel || waves.supports_wave16() || wave16.is_some() {
        hash.update(b"gpu_caps_v2:");
        hash.update(&caps.to_cache_bytes());
        if let Some(id) = larp_shader::host_identity() {
            hash.update(&id.vendor_id.to_le_bytes());
            hash.update(&id.device_id.to_le_bytes());
        }
        hash.update(&waves.min_lanes.to_le_bytes());
        hash.update(&waves.max_lanes.to_le_bytes());
        hash.update(&waves.selected_lanes.to_le_bytes());
        match wave16.as_deref() {
            Some(bytes) => {
                hash.update(&[1]);
                hash.update(&(bytes.len() as u64).to_le_bytes());
                hash.update(bytes);
            }
            None => {
                hash.update(&[0]);
            }
        }
    }
}

fn build() -> &'static [u8; 32] {
    static BUILD: OnceLock<[u8; 32]> = OnceLock::new();
    BUILD.get_or_init(|| {
        let limit = larp_shader::emit::loop_limit();
        if limit != larp_shader::emit::DEFAULT_LOOP_LIMIT {
            tracing::info!(
                limit,
                "LARP_SHADER_LOOP_LIMIT: translated loops stop sooner"
            );
        }
        let mut hash = blake3::Hasher::new();
        for source in larp_shader::sources().iter().copied().chain([include_str!("shader_cache.rs")]) {
            hash_source_normalized(&mut hash, source);
        }
        hash.update(&limit.to_le_bytes());
        // So are the view heap's null slot (it differs by host GPU) and the
        // null slot that ends the title's slots there (it follows from the
        // host's own regions, `descriptor/host.rs`): a translation cached
        // with another clamp must not be served.
        crate::descriptor::host::probe_view_limit();
        hash.update(&larp_shader::emit::view_heap_limit().to_le_bytes());
        hash.update(&larp_shader::emit::view_title_limit().to_le_bytes());
        // And whether the host runs waves of 32 (wave64 programs are made
        // for them then) plus its reported max wave size for wave-bound folds:
        // known once the host is made, as it is now.
        hash.update(&[u8::from(larp_shader::emit::host_uses_wave32())]);
        hash.update(&larp_shader::emit::host_max_wave().to_le_bytes());
        hash.update(&larp_shader::emit::host_float_bits().to_le_bytes());
        hash_amd_settings(&mut hash);
        // And whether the host is NVIDIA's, whose graphics stages read user
        // data at rows the driver cannot know (`larp_shader::emit::USER_ZERO`).
        hash.update(&[u8::from(larp_shader::emit::host_nvidia())]);
        // So are the switches a translation reads: without them here a
        // run with a translator switch set is served the translations an
        // earlier run of the same executable cached with the switch unset.
        for name in larp_shader::SWITCHES {
            hash.update(name.as_bytes());
            hash.update(b"=");
            if let Some(value) = std::env::var_os(name) {
                hash.update(value.as_encoded_bytes());
            }
            hash.update(&[0]);
        }
        // And which clean-up passes ran over the translated code.
        hash.update(&larp_shader::emit::shader_opt().to_le_bytes());
        *hash.finalize().as_bytes()
    })
}

/// The translation of a console shader container, from the cache when
/// there is one.
pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| larp_shader::emit::translate(c).map_err(|e| e.to_string());
    translation(container, Variant::Base, translate)
}

/// Stock-interface translation (`LARP_PROMOTE_CBVS`, `LARP_PROMOTE_SRVS`, and
/// `LARP_PACKED_SHIFTS` disabled) cached separately for hand-written HLSL
/// replacements and 64-DWORD root-signature fallback pipelines.
pub(crate) fn host_shader_unpromoted(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| {
        larp_shader::emit::with_promote_cbvs_disabled(|| larp_shader::emit::translate(c))
            .map_err(|e| e.to_string())
    };
    translation(container, Variant::BaseUnpromoted, translate)
}

/// The quad mask variant of a pixel program's translation
/// (`larp_shader::emit::translate_quad_masked`), from the cache when there
/// is one: an entry of its own, beside the program's translation.
pub(crate) fn host_shader_quad_masked(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| larp_shader::emit::translate_quad_masked(c).map_err(|e| e.to_string());
    translation(container, Variant::Quad, translate)
}

/// Retain the per-pixel coverage test even when promotions were the
/// reason the masked graphics pipeline exceeded the device root limit.
/// Never share cache entries with the normal or promoted mask variants.
pub(crate) fn host_shader_quad_unpromoted(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| {
        larp_shader::emit::with_promote_cbvs_disabled(|| larp_shader::emit::translate_quad_masked(c))
            .map_err(|e| e.to_string())
    };
    translation(container, Variant::QuadUnpromoted, translate)
}

#[derive(Clone, Copy)]
enum Variant {
    Base,
    Quad,
    BaseUnpromoted,
    QuadUnpromoted,
}

fn variant_id(variant: Variant) -> &'static str {
    match variant {
        Variant::Base => "shader.dxil",
        Variant::Quad => "shader-quad-mask.dxil",
        Variant::BaseUnpromoted => "shader-replace-base.dxil",
        Variant::QuadUnpromoted => "shader-quad-mask-lean.dxil",
    }
}

fn translation_key(container: &[u8], variant: Variant, strips: Strips) -> CacheKey {
    cache_key(
        variant_id(variant),
        build(),
        larp_shader::emit::host_uses_wave32(),
        larp_shader::emit::differs_by_diagnostics(container),
        &postfx_key(larp_shader::emit::rules_for(container), strips),
        container,
    )
}

/// Probe persistence before shedding DXIL. A miss must never translate,
/// repair an entry or contribute to gameplay hit/miss counts.
pub(crate) fn cached_dxil(container: &[u8], quad: bool) -> Option<Vec<u8>> {
    cached_dxil_variant(container, quad, false)
}

/// Variant-aware persistence probe (promoted vs unpromoted fallback).
pub(crate) fn cached_dxil_variant(container: &[u8], quad: bool, unpromoted: bool) -> Option<Vec<u8>> {
    let variant = match (quad, unpromoted) {
        (false, false) => Variant::Base,
        (true, false) => Variant::Quad,
        (false, true) => Variant::BaseUnpromoted,
        (true, true) => Variant::QuadUnpromoted,
    };
    CACHE.cached_dxil(|| translation_key(container, variant, postfx_strips(container)))
}

fn translation(
    container: &[u8],
    variant: Variant,
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
) -> Result<HostShader, String> {
    // Use the same strips for the key and for translation on a miss,
    // including an unreadable entry, or when no cache is available.
    let strips = postfx_strips(container);
    let translate = |c: &[u8]| larp_shader::emit::with_postfx_strips(strips, || translate(c));
    let out = CACHE.cached(
        container,
        || translation_key(container, variant, strips),
        translate,
    );
    if strips.any() {
        stripped(container, variant_id(variant), strips, &out);
    }
    out
}

/// Whether each screen effect is kept, as the settings asked ([`ask_depth_of_field`],
/// [`ask_vignette`], [`ask_dark_edges`], [`ask_heat_haze`]); kept unless asked otherwise.
static KEEP_DEPTH_OF_FIELD: AtomicBool = AtomicBool::new(true);
static KEEP_VIGNETTE: AtomicBool = AtomicBool::new(true);
static KEEP_DARK_EDGES: AtomicBool = AtomicBool::new(true);
static KEEP_HEAT_HAZE: AtomicBool = AtomicBool::new(true);

/// The screen effects left out, as they were asked at the first translation ([`postfx_asked`]).
static ASKED: OnceLock<Strips> = OnceLock::new();

/// Keeps the title's depth of field (`kept`) or leaves it out of the programs that work out a
/// circle of confusion (the `F10` `depth_of_field` row, `LARP_DEPTH_OF_FIELD`). Given by
/// `larp_hle::settings` when it loads, before the title runs: read once, at the first
/// translation, so a later ask changes nothing until the next start.
pub fn ask_depth_of_field(kept: bool) {
    ask(&KEEP_DEPTH_OF_FIELD, kept, "depth_of_field", |s| s.dof);
}

/// Keeps the vignette of the title's final composite (`kept`) or leaves it out (the `F10`
/// `vignette` row, `LARP_VIGNETTE`); as [`ask_depth_of_field`].
pub fn ask_vignette(kept: bool) {
    ask(&KEEP_VIGNETTE, kept, "vignette", |s| s.vignette);
}

/// Keeps the screen gradient behind the dark screen edges (`kept`) or leaves it out of the
/// composite and of the local-exposure grid together (the `F10` `dark_edges` row,
/// `LARP_DARK_EDGES`); as [`ask_depth_of_field`].
pub fn ask_dark_edges(kept: bool) {
    ask(&KEEP_DARK_EDGES, kept, "dark_edges", |s| s.gradient);
}

/// Keeps the heat-haze shimmer distortion (`kept`) or takes the built-in zero-heat-haze skip
/// path in `PS_EarlyComposite_HeatHaze_*` and `CS_*ApplyDiffusionInScattering_HeatHaze` (the
/// `F10` `heat_haze` row, `LARP_HEAT_HAZE`); as [`ask_depth_of_field`].
pub fn ask_heat_haze(kept: bool) {
    ask(&KEEP_HEAT_HAZE, kept, "heat_haze", |s| s.heat_haze);
}

fn ask(keep: &AtomicBool, kept: bool, row: &str, left_out: fn(Strips) -> bool) {
    keep.store(kept, Ordering::Relaxed);
    if let Some(&asked) = ASKED.get()
        && left_out(asked) == kept
    {
        tracing::warn!(
            row,
            kept,
            "screen effects: asked after the first translation, it takes effect at the next start"
        );
    }
}

/// The strips for the screen effects kept or not.
fn strips_of(depth_of_field: bool, vignette: bool, dark_edges: bool, heat_haze: bool) -> Strips {
    Strips {
        vignette: !vignette,
        gradient: !dark_edges,
        dof: !depth_of_field,
        heat_haze: !heat_haze,
    }
}

/// The screen effects left out, read once at the first translation (the settings ask before
/// the title runs, [`ask_depth_of_field`]) and said then when any is. Ported from Darner's
/// `darner-gpu` `shader_cache` (GPL-3.0-or-later, release v2026.12.04.01). The translator reads
/// none of them, so they are not in `larp_shader::SWITCHES`: only the programs they change get
/// keys of their own ([`postfx_key`]).
pub(crate) fn postfx_asked() -> Strips {
    *ASKED.get_or_init(|| {
        let asked = strips_of(
            KEEP_DEPTH_OF_FIELD.load(Ordering::Relaxed),
            KEEP_VIGNETTE.load(Ordering::Relaxed),
            KEEP_DARK_EDGES.load(Ordering::Relaxed),
            KEEP_HEAT_HAZE.load(Ordering::Relaxed),
        );
        if asked.any() {
            tracing::info!(
                depth_of_field = !asked.dof,
                vignette = !asked.vignette,
                dark_edges = !asked.gradient,
                heat_haze = !asked.heat_haze,
                "screen effects left out (F10 depth_of_field / vignette / dark_edges / heat_haze, \
                 LARP_DEPTH_OF_FIELD / LARP_VIGNETTE / LARP_DARK_EDGES / LARP_HEAT_HAZE = 0): \
                 the programs they change are translated without them"
            );
        }
        asked
    })
}

/// Which of the screen effects asked to be left out ([`postfx_asked`]) change the program of
/// `container` (`larp_shader::emit::postfx_strips_for`: only a program of exactly the shape
/// looked for); none when none is asked, without a look at the container.
pub(crate) fn postfx_strips(container: &[u8]) -> Strips {
    let asked = postfx_asked();
    if !asked.any() {
        return Strips::default();
    }
    larp_shader::emit::postfx_strips_for(container, asked)
}

/// The key part of a program's rules by hash (`larp_shader::emit::rules_for`), with the screen
/// effects left out of it: `rules` unchanged when none is, so every other program keeps its
/// entry, whatever the options; else a digest of its own for each set of them, so a
/// translation is never served to a run that leaves out other effects.
fn postfx_key(rules: [u8; 32], strips: Strips) -> [u8; 32] {
    if !strips.any() {
        return rules;
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(&rules);
    hasher.update(b"postfx strips");
    hasher.update(&[
        u8::from(strips.vignette),
        u8::from(strips.gradient),
        u8::from(strips.dof),
        u8::from(strips.heat_haze),
    ]);
    *hasher.finalize().as_bytes()
}

/// Says that a program was given out with screen effects left out: a warning when it does not
/// translate without them.
fn stripped(container: &[u8], id: &'static str, strips: Strips, out: &Result<HostShader, String>) {
    let hash = blake3::hash(container).to_hex();
    let hash = &hash[..16];
    match out {
        Err(e) => tracing::warn!(
            hash,
            entry = id,
            ?strips,
            error = %e,
            "screen effects left out: the program does not translate without them"
        ),
        Ok(_) => tracing::debug!(hash, entry = id, ?strips, "screen effects left out of this program"),
    }
}

/// `diagnostics`: whether this build's translation of the container is one a
/// build without the diagnostics feature does not make
/// (`larp_shader::emit::differs_by_diagnostics`). Only those entries are
/// kept apart: every other translation is the same in both builds, which
/// share them. `rules`: the digest of the rules by hash that apply to the
/// container's program (`larp_shader::emit::rules_for`).
fn cache_key(
    id: &'static str,
    build: &[u8; 32],
    wave32: bool,
    diagnostics: bool,
    rules: &[u8; 32],
    container: &[u8],
) -> CacheKey {
    let _zone = larp_tracy::zone!("cache: look up");
    let input = [
        &build[..],
        &[u8::from(wave32)],
        &[u8::from(diagnostics)],
        &rules[..],
        container,
    ]
    .concat();
    // Version 2 distinguishes translations made for 32-lane hosts.
    CacheKey::for_version(id, 2, &input)
}

/// One entry file: the shader it decodes to and the bytes it was read from.
fn read_entry(path: &Path, key: &CacheKey) -> Option<(HostShader, Vec<u8>)> {
    let _zone = larp_tracy::zone!("shader cache: read");
    let bytes = std::fs::read(path).ok()?;
    let shader = decode(key, &bytes);
    if shader.is_none() {
        // Never unlink by name. A concurrent writer may already have
        // replaced the corrupt entry with a complete one.
        tracing::debug!(path = %path.display(), "shader cache: invalid entry");
    }
    Some((shader?, bytes))
}

fn read_shader(path: &Path, key: &CacheKey) -> Option<HostShader> {
    read_entry(path, key).map(|(shader, _)| shader)
}

thread_local! {
    /// The buffer the pack's entries are read into: `get_into` overwrites it,
    /// so repeated lookups on one thread reuse its allocation instead of
    /// asking the allocator for a fresh `Vec` each time. Its contents never
    /// outlive the lookup: `decode` copies what it keeps.
    static READ_BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// The thread's read buffer's capacity, for the reuse test.
#[cfg(test)]
fn read_buffer_capacity() -> usize {
    READ_BUFFER.with_borrow(|bytes| bytes.capacity())
}

/// One shader cache entry, in whichever cache holds it.
impl Disk {
    /// The pack's key of a translation: the entry-file key's 32 bytes
    /// folded into the three words the pack hashes, the fourth word
    /// exclusive-or'd into the first so no byte of it is dropped.
    fn pack_key(key: &CacheKey) -> u64 {
        let b = key.as_bytes();
        let word = |i: usize| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
        VfsShaderCache::cache_key(word(0) ^ word(3), word(1), word(2))
    }

    /// Where an entry lives, for the log lines.
    fn place(&self, key: &CacheKey) -> String {
        match self {
            Disk::Files(cache) => cache.path_for(key).display().to_string(),
            Disk::Pack { cache, .. } => {
                format!("{}#{:016x}", cache.path().display(), Self::pack_key(key))
            }
        }
    }

    /// The file an entry lives in: its entry file, or the pack's `.pak`.
    #[cfg(test)]
    fn path_for(&self, key: &CacheKey) -> PathBuf {
        match self {
            Disk::Files(cache) => cache.path_for(key),
            Disk::Pack { cache, .. } => cache.path().to_path_buf(),
        }
    }

    /// An entry from the pack, or - when the pack misses it, cannot read it
    /// or holds a damaged copy - from the entry files, which `import` then
    /// queues in the pack for the next run. Importing never writes the entry
    /// files themselves.
    fn read(&self, key: &CacheKey, import: bool) -> Option<HostShader> {
        match self {
            Disk::Files(cache) => read_shader(&cache.path_for(key), key),
            Disk::Pack { cache, legacy } => {
                let at = Self::pack_key(key);
                let stored = READ_BUFFER.with_borrow_mut(|bytes| {
                    match cache.get_into(at, ShaderFeatures::all(), bytes) {
                        Ok(()) => decode(key, bytes.as_slice()),
                        Err(e) => {
                            bytes.clear();
                            tracing::debug!(error = %e, "shader cache: the pack could not be read");
                            None
                        }
                    }
                });
                if let Some(shader) = stored {
                    return Some(shader);
                }
                let (shader, bytes) = read_entry(&legacy.as_ref()?.path_for(key), key)?;
                if import
                    && let Err(e) = cache.try_insert(at, ShaderFeatures::all(), bytes)
                {
                    tracing::debug!(
                        error = %e,
                        "shader cache: the entry file could not be imported into the pack"
                    );
                }
                Some(shader)
            }
        }
    }

    fn store(&self, key: &CacheKey, bytes: &[u8]) -> Result<(), String> {
        match self {
            Disk::Files(cache) => cache.store(key, bytes).map_err(|e| e.to_string()),
            Disk::Pack { cache, .. } => {
                let features = ShaderFeatures::all();
                cache
                    .insert(Self::pack_key(key), features, bytes.to_vec())
                    .map_err(|e| e.to_string())
            }
        }
    }
}

/// One translation in flight: the callers that missed the same key wait for
/// it instead of translating it again.
#[derive(Default)]
struct Flight {
    done: Mutex<bool>,
    wake: Condvar,
}

/// One cache instance (its address) and one key: two [`ShaderCache`]s in one
/// process - the tests build several - never wait for each other's flights.
type FlightKey = (usize, [u8; 32]);

fn flights() -> &'static Mutex<HashMap<FlightKey, Arc<Flight>>> {
    static FLIGHTS: OnceLock<Mutex<HashMap<FlightKey, Arc<Flight>>>> = OnceLock::new();
    FLIGHTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Which part of a flight a caller got: the first one leads it, the others
/// wait for the leader and then look the cache up again.
enum Role {
    Leader(Leader),
    Follower(Arc<Flight>),
}

/// The leader's guard of its flight: dropping it - also while a panic
/// unwinds - wakes the waiters and forgets the flight, so no waiter hangs and
/// none waits forever.
struct Leader {
    key: FlightKey,
}

impl Drop for Leader {
    fn drop(&mut self) {
        // The map lock is taken alone, never while holding a waiter's lock.
        let flight = {
            let mut flights = flights().lock().unwrap_or_else(|e| e.into_inner());
            flights.remove(&self.key)
        };
        if let Some(flight) = flight {
            let mut done = flight.done.lock().unwrap_or_else(|e| e.into_inner());
            *done = true;
            flight.wake.notify_all();
        }
    }
}

/// Joins the flight of `key` of the cache instance at `owner`: the first
/// caller leads it, the others follow.
fn join(owner: usize, key: &[u8; 32]) -> Role {
    let key = (owner, *key);
    let mut flights = flights().lock().unwrap_or_else(|e| e.into_inner());
    match flights.get(&key) {
        Some(flight) => Role::Follower(Arc::clone(flight)),
        None => {
            flights.insert(key, Arc::new(Flight::default()));
            Role::Leader(Leader { key })
        }
    }
}

/// Waits until the flight ends: no busy wait, and a leader that failed or
/// panicked wakes its waiters too (its [`Leader`] guard).
fn wait(flight: &Flight) {
    let mut done = flight.done.lock().unwrap_or_else(|e| e.into_inner());
    while !*done {
        done = flight.wake.wait(done).unwrap_or_else(|e| e.into_inner());
    }
}

/// Ends a translation's progress with its outcome.
fn settle<T>(progress: shader_progress::Translation, out: Result<T, String>) -> Result<T, String> {
    match &out {
        Ok(_) => progress.finish(),
        Err(_) => progress.fail(),
    }
    out
}

impl ShaderCache {
    fn cached_dxil(&self, key: impl FnOnce() -> CacheKey) -> Option<Vec<u8>> {
        let cache = self.disk.get()?;
        let key = key();
        // The probe only reports what is there: it never repairs an entry
        // nor imports one from the legacy files (import: false).
        cache.read(&key, false).map(|shader| shader.dxil)
    }

    /// Re-entering this for the same key and cache from the same thread (for
    /// example from inside `translate`) is not supported: the caller would
    /// wait for its own flight forever.
    fn cached(
        &self,
        container: &[u8],
        key: impl FnOnce() -> CacheKey,
        translate: impl FnOnce(&[u8]) -> Result<HostShader, String>,
    ) -> Result<HostShader, String> {
        let progress = shader_progress::begin(container.len());
        progress.stage(Stage::Lookup);
        let Some(cache) = self.disk.get() else {
            progress.stage(Stage::Translation);
            return settle(progress, translate(container));
        };
        let key = key();
        let owner = cache as *const Disk as usize;
        // Identical translations in flight at once share one: the first
        // caller translates and stores, the others wait for it and look the
        // cache up again (a leader that failed wakes them too; one of them
        // then leads). Every caller's lookup is counted.
        let mut missed = false;
        loop {
            if let Some(shader) = cache.read(&key, true) {
                // The counters are a partition of the lookups: a follower
                // that already counted its miss must not add a hit on top
                // when it reads the translation it waited for.
                if !missed {
                    progress.cache_hit();
                }
                self.hits.fetch_add(1, Ordering::Relaxed);
                tracing::trace!(at = %cache.place(&key), "shader cache: from the cache");
                progress.finish();
                return Ok(shader);
            }
            if !missed {
                missed = true;
                progress.cache_miss();
            }
            match join(owner, key.as_bytes()) {
                Role::Follower(flight) => wait(&flight),
                Role::Leader(leader) => {
                    progress.stage(Stage::Translation);
                    // Adapted from Whiskey v0.1.1 by @frizzynero (nerofrizzy), GPL-3.0-or-later.
                    // A write error must never make the runtime's OnceLock retain a failed
                    // translation, or keep offline preparation from checking the pipeline.
                    let shader = match translate(container) {
                        Ok(shader) => shader,
                        Err(e) => {
                            progress.fail();
                            return Err(e);
                        }
                    };
                    self.misses.fetch_add(1, Ordering::Relaxed);
                    progress.stage(Stage::Encode);
                    let bytes = {
                        let _zone = larp_tracy::zone!("shader cache: encode");
                        encode(&key, &shader)
                    };
                    progress.stage(Stage::Store);
                    if let Err(error) = cache.store(&key, &bytes) {
                        self.store_failures.fetch_add(1, Ordering::Relaxed);
                        self.warn_write.call_once(|| {
                            tracing::warn!(
                                at = %cache.place(&key),
                                %error,
                                "shader cache: write failed, using the translation in memory"
                            );
                        });
                    } else {
                        progress.stored(bytes.len());
                        tracing::trace!(at = %cache.place(&key), "shader cache: translated and cached");
                    }
                    drop(leader);
                    progress.finish();
                    return Ok(shader);
                }
            }
        }
    }
}

/// The cache file format's name. `VSH5`: adds promoted root/table bindings,
/// `raw_uav_shift_base`, and `packed_shifts` (with JULIA-NG's BLAKE3 entry digest);
/// older formats are ignored and translated again.
const MAGIC: &[u8; 4] = b"VSH5";
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Bind the complete entry, including its magic, to the requested conversion.
/// A valid shader copied from another variant must also fail verification.
fn entry_digest(key: &CacheKey, body: &[u8]) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    hash.update(key.as_bytes());
    hash.update(body);
    hash.finalize()
}

/// Little-endian words and length-prefixed lists followed by the digest.
fn encode(key: &CacheKey, s: &HostShader) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.half_views.len() as u32);
    for &(slot, dword) in &s.half_views {
        word(&mut out, u32::from(slot));
        word(&mut out, dword);
    }
    word(&mut out, s.half_accesses);
    for n in s.lds_meetings {
        word(&mut out, n);
    }
    word(&mut out, s.constant_reads.len() as u32);
    for &(slot, dword, end, computed) in &s.constant_reads {
        for value in [u32::from(slot), dword, end, computed] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.slot_views.len() as u32);
    for &(slot, entry) in &s.slot_views {
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
    }
    word(&mut out, s.promoted_cbvs.len() as u32);
    for &(b_reg, slot, entry) in &s.promoted_cbvs {
        word(&mut out, u32::from(b_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
    }
    word(&mut out, s.promoted_srvs.len() as u32);
    for &(t_reg, slot, entry, max_bytes) in &s.promoted_srvs {
        word(&mut out, u32::from(t_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
        word(&mut out, max_bytes);
    }
    word(&mut out, s.promoted_table_srvs.len() as u32);
    for &(t_reg, slot, entry, shape) in &s.promoted_table_srvs {
        word(&mut out, u32::from(t_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
        word(&mut out, u32::from(shape));
    }
    word(&mut out, u32::from(s.promoted_bundle));
    word(&mut out, s.promoted_samplers.len() as u32);
    for &(s_reg, slot, first, count) in &s.promoted_samplers {
        word(&mut out, u32::from(s_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, first);
        word(&mut out, u32::from(count));
    }
    word(&mut out, s.promoted_table_uavs.len() as u32);
    for &(u_reg, slot, entry, shape) in &s.promoted_table_uavs {
        word(&mut out, u32::from(u_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
        word(&mut out, u32::from(shape));
    }
    word(&mut out, u32::from(s.packed_shifts));
    word(&mut out, u32::from(s.raw_uav_shift_base));
    let digest = entry_digest(key, &out);
    out.extend_from_slice(digest.as_bytes());
    out
}

fn decode(key: &CacheKey, bytes: &[u8]) -> Option<HostShader> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let (body, digest) = bytes.split_last_chunk::<{ blake3::OUT_LEN }>()?;
    let payload = body.strip_prefix(MAGIC)?;
    if entry_digest(key, body).as_bytes() != digest {
        return None;
    }
    let mut r = Reader(payload);
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    let n = r.word()? as usize;
    let mut half_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        half_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let half_accesses = r.word()?;
    let lds_meetings = [r.word()?, r.word()?];
    let n = r.word()? as usize;
    let mut constant_reads = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        constant_reads.push((u8::try_from(r.word()?).ok()?, r.word()?, r.word()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut slot_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        slot_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut promoted_cbvs = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_cbvs.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
        ));
    }
    let n = r.word()? as usize;
    let mut promoted_srvs = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_srvs.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
            r.word()?,
        ));
    }
    let n = r.word()? as usize;
    let mut promoted_table_srvs = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_table_srvs.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
            u8::try_from(r.word()?).ok()?,
        ));
    }
    let promoted_bundle = u8::try_from(r.word()?).ok()?;
    let n = r.word()? as usize;
    let mut promoted_samplers = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_samplers.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
            u8::try_from(r.word()?).ok()?,
        ));
    }
    let n = r.word()? as usize;
    let mut promoted_table_uavs = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_table_uavs.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
            u8::try_from(r.word()?).ok()?,
        ));
    }
    let packed_shifts = r.word()? != 0;
    let raw_uav_shift_base = u8::try_from(r.word()?).ok()?;
    r.0.is_empty().then_some(HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        half_views,
        half_accesses,
        lds_meetings,
        constant_reads,
        slot_views,
        promoted_cbvs,
        promoted_srvs,
        promoted_table_srvs,
        promoted_bundle,
        promoted_samplers,
        promoted_table_uavs,
        raw_uav_shift_base,
        packed_shifts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparation_and_live_translation_choose_the_same_binding_abi() {
        for actual in ["vertex", "pixel", "compute", "mesh"] {
            for replacement in [None, Some(actual), Some("compute")] {
                for stripped in [false, true] {
                    let has = |stage: &str| replacement == Some(stage);
                    let live = use_replacement_abi(Some(actual), has, || unreachable!(), || stripped);
                    let offline = use_replacement_abi(None, has, || Some(actual), || stripped);
                    assert_eq!(live, replacement == Some(actual) && !stripped);
                    assert_eq!(offline, live);
                }
            }
        }
        assert!(!use_replacement_abi(None, |_| false, || unreachable!(), || unreachable!()));
    }

    struct Fixture {
        root: PathBuf,
        cache: ShaderCache,
        path: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("larp-shader-cache-{name}-{}", std::process::id()));
            std::fs::create_dir(&root).unwrap();
            let cache = ShaderCache::new();
            // The file disk, whatever the process-wide default is.
            cache.open_with(root.clone(), false);
            // Compute the original converter's key independently of cache_key().
            let mut input = vec![3; 32];
            input.extend([1, 0]);
            input.extend([7; 32]);
            input.extend(b"container");
            let key = CacheKey::for_version("shader.dxil", 2, &input);
            let path = cache.disk.get().unwrap().path_for(&key);
            Self { root, cache, path }
        }

        /// A fixture whose disk is the VFS pack over the legacy entry files,
        /// built directly because `LARP_VFS` is process-wide.
        fn packed(name: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("larp-shader-cache-pack-{name}-{}", std::process::id()));
            std::fs::create_dir(&root).unwrap();
            let cache = ShaderCache::new();
            let vfs = VfsShaderCache::open(root.join("shaders.pak")).unwrap();
            let legacy = Cache::open(root.clone()).unwrap();
            cache
                .disk
                .set(Disk::Pack {
                    cache: vfs,
                    legacy: Some(legacy),
                })
                .ok()
                .unwrap();
            let path = cache.disk.get().unwrap().path_for(&Self::key());
            Self { root, cache, path }
        }

        fn pack(&self) -> &VfsShaderCache {
            match self.cache.disk.get().unwrap() {
                Disk::Pack { cache, .. } => cache,
                Disk::Files(_) => panic!("expected the VFS pack"),
            }
        }

        fn legacy(&self) -> &Cache {
            match self.cache.disk.get().unwrap() {
                Disk::Pack { legacy, .. } => legacy.as_ref().expect("the legacy cache is open"),
                Disk::Files(cache) => cache,
            }
        }

        fn key() -> CacheKey {
            cache_key(variant_id(Variant::Base), &[3; 32], true, false, &[7; 32], b"container")
        }

        fn failures(&self) -> u64 {
            self.cache.store_failures.load(Ordering::Relaxed)
        }

        fn load(
            &self,
            translate: impl FnOnce() -> Result<HostShader, String>,
        ) -> Result<HostShader, String> {
            self.cache.cached(b"container", Self::key, |bytes| {
                assert_eq!(bytes, b"container");
                translate()
            })
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            // Release the pack's writer thread and mapping before deleting
            // the directory they live in (Windows refuses otherwise).
            self.cache = ShaderCache::new();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn shader() -> HostShader {
        HostShader {
            stage: HwStage::Cs,
            dxil: vec![1, 2, 3, 4],
            user_data: Vec::new(),
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: vec![2],
            root_srvs: vec![3],
            root_uavs: vec![4],
            root_indexed_views: Vec::new(),
            half_views: vec![(1, 2)],
            half_accesses: 1,
            lds_meetings: [3, 1],
            constant_reads: vec![(1, 2, 3, 4)],
            slot_views: vec![(2, 1)],
            promoted_cbvs: Vec::new(),
            promoted_srvs: Vec::new(),
            promoted_table_srvs: Vec::new(),
            promoted_bundle: 0,
            promoted_samplers: Vec::new(),
            promoted_table_uavs: Vec::new(),
            raw_uav_shift_base: 0,
            packed_shifts: false,
        }
    }

    #[test]
    fn unopened_cache_skips_probes_and_counts_only_requested_open_failure_once() {
        let fixture = Fixture::new("unavailable");
        let blocked = fixture.root.join("blocked");
        std::fs::write(&blocked, b"file").unwrap();
        let cache = ShaderCache::new();
        let no_key = || -> CacheKey { panic!("unexpected cache key computation") };
        assert_eq!(cache.cached_dxil(no_key), None);
        assert_eq!(cache.store_failures.load(Ordering::Relaxed), 0);
        cache.open(blocked.clone());
        cache.open(blocked);
        let result = cache.cached(b"container", no_key, |_| Ok(shader()));
        assert_eq!(result.unwrap(), shader());
        assert_eq!(cache.cached_dxil(no_key), None);
        assert_eq!(cache.store_failures.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn disk_probe_reads_only_the_persisted_variant_without_changing_stats() {
        let fixture = Fixture::new("probe");
        let cache = &fixture.cache;
        assert_eq!(cache.cached_dxil(Fixture::key), None);
        assert!(!fixture.path.exists());
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        assert_eq!(cache.cached_dxil(Fixture::key), Some(shader().dxil));
        let normal = variant_id(Variant::Base);
        let quad = variant_id(Variant::Quad);
        let stripped = postfx_key([7; 32], Strips { dof: true, ..Strips::default() });
        for (id, wave, diagnostics, rules) in [
            (quad, true, false, [7; 32]),
            (normal, false, false, [7; 32]),
            (normal, true, true, [7; 32]),
            (normal, true, false, [8; 32]),
            (normal, true, false, stripped),
        ] {
            let key = || cache_key(id, &[3; 32], wave, diagnostics, &rules, b"container");
            assert_eq!(cache.cached_dxil(key), None);
        }
        let quad_key = || cache_key(quad, &[3; 32], true, false, &[7; 32], b"container");
        let mut masked = shader();
        masked.dxil = vec![8, 9];
        let disk = cache.disk.get().unwrap();
        let key = quad_key();
        disk.store(&key, &encode(&key, &masked)).unwrap();
        assert_eq!(cache.cached_dxil(quad_key), Some(masked.dxil));
        assert_eq!(cache.cached_dxil(Fixture::key), Some(shader().dxil));
        // A valid DXIL prefix with truncated metadata is not a usable entry.
        let mut corrupt = encode(&Fixture::key(), &shader());
        corrupt.truncate(corrupt.len() - blake3::OUT_LEN - 1);
        let digest = entry_digest(&Fixture::key(), &corrupt);
        corrupt.extend_from_slice(digest.as_bytes());
        std::fs::write(&fixture.path, &corrupt).unwrap();
        assert_eq!(cache.cached_dxil(Fixture::key), None);
        assert_eq!(std::fs::read(&fixture.path).unwrap(), corrupt);
        assert_eq!(cache.hits.load(Ordering::Relaxed), 0);
        assert_eq!(cache.misses.load(Ordering::Relaxed), 1);
        assert_eq!(fixture.failures(), 0);
        // The gameplay path can still translate again and repair the entry.
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        assert_eq!(cache.cached_dxil(Fixture::key), Some(shader().dxil));
        assert_eq!(cache.misses.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn refused_lane_pairs_cannot_reuse_an_older_or_wave64_translation() {
        let fixture = Fixture::new("lane-pairs");
        let cache = &fixture.cache;
        // A loop barrier can require pairing even when no rule by hash applies.
        let key = |build, wave32| {
            cache_key(variant_id(Variant::Base), &[build; 32], wave32, false, &[0; 32], b"container")
        };
        let previous = || key(1, true);
        let wave64 = || key(2, false);
        let wave32 = || key(2, true);
        for existing in [previous(), wave64()] {
            cache.cached(b"container", || existing, |_| Ok(shader())).unwrap();
        }
        assert_eq!(cache.cached_dxil(wave32), None);
        let refused = cache.cached(b"container", wave32, |_| Err("lane pairs refused".into()));
        assert_eq!(refused.unwrap_err(), "lane pairs refused");
        assert_eq!(cache.cached_dxil(wave32), None);
        assert_eq!(cache.cached_dxil(wave64), Some(shader().dxil));
        assert_eq!(cache.cached_dxil(previous), Some(shader().dxil));
    }

    #[test]
    fn damaged_entries_miss_both_reads_and_rebuild_once() {
        let fixture = Fixture::new("integrity");
        let cache = &fixture.cache;
        let key = Fixture::key();
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        let clean = std::fs::read(&fixture.path).unwrap();
        let (body, digest) = clean.split_last_chunk::<{ blake3::OUT_LEN }>().unwrap();
        assert!(body.starts_with(b"VSH5"));
        let expected = blake3::hash(&[&key.as_bytes()[..], body].concat());
        assert_eq!(digest, expected.as_bytes());

        // All three changes preserve the stage, lengths and list structure.
        let dxil_start = MAGIC.len() + 8; // stage and DXIL length
        assert_eq!(&body[dxil_start..dxil_start + 4], &shader().dxil[..]);
        let last_slot_entry = body.len() - 4;
        for offset in [dxil_start, last_slot_entry, body.len()] {
            let mut damaged = clean.clone();
            damaged[offset] ^= 1;
            std::fs::write(&fixture.path, &damaged).unwrap();
            assert_eq!(cache.cached_dxil(Fixture::key), None);
            assert_eq!(std::fs::read(&fixture.path).unwrap(), damaged);
            assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
            assert_eq!(std::fs::read(&fixture.path).unwrap(), clean);
            assert_eq!(cache.cached_dxil(Fixture::key), Some(shader().dxil));
            assert_eq!(fixture.load(|| panic!("expected warm hit")).unwrap(), shader());
        }
        assert_eq!(cache.misses.load(Ordering::Relaxed), 4);
        assert_eq!(cache.hits.load(Ordering::Relaxed), 3);
        assert_eq!(fixture.failures(), 0);
    }

    #[test]
    fn valid_base_and_quad_entries_cannot_be_swapped() {
        let fixture = Fixture::new("swapped");
        let cache = &fixture.cache;
        let disk = cache.disk.get().unwrap();
        let quad = || cache_key(variant_id(Variant::Quad), &[3; 32], true, false, &[7; 32], b"container");
        let mut masked = shader();
        masked.dxil[0] ^= 1;
        let base_bytes = encode(&Fixture::key(), &shader());
        let quad_bytes = encode(&quad(), &masked);
        assert_eq!(decode(&Fixture::key(), &base_bytes), Some(shader()));
        assert_eq!(decode(&quad(), &quad_bytes), Some(masked.clone()));
        disk.store(&Fixture::key(), &quad_bytes).unwrap();
        disk.store(&quad(), &base_bytes).unwrap();
        assert_eq!(cache.cached_dxil(Fixture::key), None);
        assert_eq!(cache.cached_dxil(quad), None);
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        let rebuilt = cache.cached(b"container", quad, |_| Ok(masked.clone())).unwrap();
        assert_eq!(rebuilt, masked);
        assert_eq!(cache.cached_dxil(Fixture::key), Some(shader().dxil));
        assert_eq!(cache.cached_dxil(quad), Some(masked.dxil));
        assert_eq!(cache.misses.load(Ordering::Relaxed), 2);
        assert_eq!(cache.hits.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn truncated_and_legacy_entries_are_rejected() {
        let key = Fixture::key();
        let mut bytes = encode(&key, &shader());
        for end in 0..bytes.len() {
            assert!(decode(&key, &bytes[..end]).is_none(), "length {end}");
        }
        bytes.truncate(bytes.len() - blake3::OUT_LEN);
        bytes[..4].copy_from_slice(b"VSH1");
        assert!(decode(&key, &bytes).is_none());
        // Even a matching digest cannot make an unsupported format valid.
        let digest = entry_digest(&key, &bytes);
        bytes.extend_from_slice(digest.as_bytes());
        assert!(decode(&key, &bytes).is_none());
    }

    #[test]
    fn failed_publication_keeps_the_shader_and_retries_after_recovery() {
        let fixture = Fixture::new("blocked");
        // A regular file blocks creation of the shard even as administrator.
        let shard = fixture.path.parent().unwrap();
        std::fs::write(shard, b"blocked").unwrap();
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        assert_eq!(fixture.failures(), 1);
        assert_eq!(fixture.cache.cached_dxil(Fixture::key), None);
        assert_eq!(
            fixture.load(|| Err("validation failed".into())).unwrap_err(),
            "validation failed"
        );
        assert_eq!(std::fs::read(shard).unwrap(), b"blocked");
        assert_eq!(fixture.failures(), 1);
        std::fs::remove_file(shard).unwrap();
        // The temporary file can now be written, but rename cannot replace a directory.
        std::fs::create_dir_all(&fixture.path).unwrap();
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        assert_eq!(fixture.failures(), 2);
        assert_eq!(fixture.cache.cached_dxil(Fixture::key), None);
        std::fs::remove_dir(&fixture.path).unwrap();
        assert_eq!(std::fs::read_dir(shard).unwrap().count(), 0);
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        assert_eq!(
            std::fs::read(&fixture.path).unwrap(),
            encode(&Fixture::key(), &shader())
        );
        assert_eq!(fixture.load(|| panic!("expected a hit")).unwrap(), shader());
        assert_eq!(fixture.cache.cached_dxil(Fixture::key), Some(shader().dxil));
        assert_eq!(fixture.failures(), 2);
    }

    #[test]
    fn invalid_entries_are_replaced_only_after_translation_succeeds() {
        let fixture = Fixture::new("corrupt");
        let mut corrupt = encode(&Fixture::key(), &shader());
        corrupt.pop();
        std::fs::create_dir_all(fixture.path.parent().unwrap()).unwrap();
        std::fs::write(&fixture.path, &corrupt).unwrap();
        assert_eq!(
            fixture.load(|| Err("bad shader".into())).unwrap_err(),
            "bad shader"
        );
        assert_eq!(std::fs::read(&fixture.path).unwrap(), corrupt);
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        assert_eq!(fixture.load(|| panic!("expected repair")).unwrap(), shader());
    }

    #[test]
    fn concurrent_misses_of_one_key_translate_once_and_every_caller_gets_it() {
        // Single-flight: the callers that miss a key while another translates
        // it wait for that translation instead of making their own.
        let before = quiesce();
        let fixture = Fixture::packed("writers");
        let calls = AtomicU64::new(0);
        let entered = AtomicU64::new(0);
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    start.wait();
                    let result = fixture.cache.cached(
                        b"container",
                        || {
                            entered.fetch_add(1, Ordering::Relaxed);
                            Fixture::key()
                        },
                        |bytes| {
                            assert_eq!(bytes, b"container");
                            calls.fetch_add(1, Ordering::Relaxed);
                            // Keep the flight open until every caller has
                            // looked the key up: the others must join it.
                            let deadline =
                                std::time::Instant::now() + std::time::Duration::from_secs(10);
                            while entered.load(Ordering::Relaxed) < 8 {
                                assert!(
                                    std::time::Instant::now() < deadline,
                                    "the callers never arrived"
                                );
                                std::thread::sleep(std::time::Duration::from_millis(1));
                            }
                            // And until the last of them has joined it.
                            std::thread::sleep(std::time::Duration::from_millis(30));
                            Ok(shader())
                        },
                    );
                    assert_eq!(result.unwrap(), shader());
                });
            }
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1, "one translation per key");
        assert_eq!(fixture.load(|| panic!("expected a hit")).unwrap(), shader());

        // Eight callers, one translation: the counters partition the
        // lookups. A follower that counted its miss must not count the hit
        // it later reads, or hits + misses would exceed completed.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let after = quiesce();
            let hits = after.cache_hits - before.cache_hits;
            let misses = after.cache_misses - before.cache_misses;
            let completed = after.completed - before.completed;
            let failures = after.failures - before.failures;
            if hits + misses <= completed + failures {
                break;
            }
            // The snapshot's loads are not atomic: another test may have
            // counted a miss between them. Wait for it to finish rather than
            // reading a torn state, and fail only if the excess is permanent.
            assert!(
                std::time::Instant::now() < deadline,
                "{hits} hits + {misses} misses over {completed} completed + {failures} failures"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn a_panicking_leader_wakes_its_followers_and_one_takes_over() {
        let fixture = Arc::new(Fixture::packed("leader-panic"));
        let calls = Arc::new(AtomicU64::new(0));
        let entered = Arc::new(std::sync::Barrier::new(2));
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let leader = {
            let fixture = Arc::clone(&fixture);
            let calls = Arc::clone(&calls);
            let entered = Arc::clone(&entered);
            std::thread::spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    fixture.cache.cached(b"container", Fixture::key, |_| {
                        calls.fetch_add(1, Ordering::Relaxed);
                        entered.wait();
                        // Give the follower time to join the flight.
                        std::thread::sleep(std::time::Duration::from_millis(50));
                        panic!("translation exploded");
                    })
                }));
                assert!(outcome.is_err(), "the panic unwinds through cached");
            })
        };
        let follower = {
            let fixture = Arc::clone(&fixture);
            let calls = Arc::clone(&calls);
            let entered = Arc::clone(&entered);
            std::thread::spawn(move || {
                entered.wait();
                let result = fixture.cache.cached(b"container", Fixture::key, |_| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    Ok(shader())
                });
                done_tx.send(result).unwrap();
            })
        };
        let result = done_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the follower wakes after the leader's panic");
        assert_eq!(result.unwrap(), shader());
        leader.join().unwrap();
        follower.join().unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 2, "the follower retranslated");
    }

    #[test]
    fn a_failed_store_wakes_followers_that_translate_again() {
        let fixture = Arc::new(Fixture::new("store-failure-flight"));
        // Block the entry's publication: its shard path is a regular file.
        std::fs::write(fixture.path.parent().unwrap(), b"blocked").unwrap();
        let calls = Arc::new(AtomicU64::new(0));
        let entered = Arc::new(std::sync::Barrier::new(2));
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let leader = {
            let fixture = Arc::clone(&fixture);
            let calls = Arc::clone(&calls);
            let entered = Arc::clone(&entered);
            std::thread::spawn(move || {
                let result = fixture.cache.cached(b"container", Fixture::key, |_| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    entered.wait();
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    Ok(shader())
                });
                assert_eq!(result.unwrap(), shader());
            })
        };
        let follower = {
            let fixture = Arc::clone(&fixture);
            let calls = Arc::clone(&calls);
            let entered = Arc::clone(&entered);
            std::thread::spawn(move || {
                entered.wait();
                let result = fixture.cache.cached(b"container", Fixture::key, |_| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    Ok(shader())
                });
                done_tx.send(result).unwrap();
            })
        };
        let result = done_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("a follower never hangs on a failed store");
        assert_eq!(result.unwrap(), shader());
        leader.join().unwrap();
        follower.join().unwrap();
        assert_eq!(
            calls.load(Ordering::Relaxed),
            2,
            "the failed store left nothing to hit, so the follower translated"
        );
        assert!(fixture.failures() >= 1, "the store failure was counted");
    }

    #[test]
    fn independent_cache_instances_do_not_share_flights() {
        let first = Arc::new(Fixture::new("flight-a"));
        let second = Arc::new(Fixture::new("flight-b"));
        let entered = Arc::new(std::sync::Barrier::new(2));
        let release = Arc::new(std::sync::Barrier::new(2));
        let first_thread = {
            let first = Arc::clone(&first);
            let entered = Arc::clone(&entered);
            let release = Arc::clone(&release);
            std::thread::spawn(move || {
                first
                    .cache
                    .cached(b"container", Fixture::key, |_| {
                        entered.wait();
                        release.wait();
                        Ok(shader())
                    })
                    .unwrap()
            })
        };
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let second_thread = {
            let second = Arc::clone(&second);
            let entered = Arc::clone(&entered);
            std::thread::spawn(move || {
                entered.wait();
                let started = std::time::Instant::now();
                let result = second
                    .cache
                    .cached(b"container", Fixture::key, |_| Ok(shader()));
                done_tx.send((result, started.elapsed())).unwrap();
            })
        };
        // The first instance's flight stays open until `release`: the second
        // instance must translate without waiting for it.
        let (result, elapsed) =
            match done_rx.recv_timeout(std::time::Duration::from_secs(2)) {
                Ok(done) => done,
                Err(_) => {
                    release.wait();
                    panic!("the second cache waited for the first cache's flight");
                }
            };
        assert_eq!(result.unwrap(), shader());
        assert!(elapsed < std::time::Duration::from_secs(2));
        release.wait();
        first_thread.join().unwrap();
        second_thread.join().unwrap();
    }

    #[test]
    fn different_keys_translate_independently() {
        let fixture = Fixture::new("independent");
        let calls = AtomicU64::new(0);
        for rules in [[7u8; 32], [8u8; 32]] {
            let key = || cache_key(variant_id(Variant::Base), &[3; 32], true, false, &rules, b"container");
            let result = fixture.cache.cached(b"container", key, |_| {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(shader())
            });
            assert_eq!(result.unwrap(), shader());
            // Each key is cached on its own: asking again is a hit.
            assert_eq!(fixture.cache.cached(b"container", key, |_| panic!("expected a hit")).unwrap(), shader());
        }
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn only_a_stripped_program_gets_a_key_of_its_own() {
        let none = Strips::default();
        // Nothing left out: the key part is the rules' own, as before the strips existed.
        assert_eq!(postfx_key([7; 32], none), [7; 32]);
        assert_eq!(postfx_key([0; 32], none), [0; 32]);
        let keys = [
            postfx_key([7; 32], Strips { vignette: true, ..none }),
            postfx_key([7; 32], Strips { gradient: true, ..none }),
            postfx_key([7; 32], Strips { dof: true, ..none }),
            postfx_key([7; 32], Strips { heat_haze: true, ..none }),
            postfx_key([7; 32], Strips { vignette: true, gradient: true, ..none }),
            postfx_key([7; 32], Strips { vignette: true, gradient: true, dof: true, heat_haze: true }),
        ];
        for (n, key) in keys.iter().enumerate() {
            assert_ne!(*key, [7; 32]);
            assert!(keys[n + 1..].iter().all(|other| other != key));
        }
        // And of the rules too.
        assert_ne!(postfx_key([8; 32], Strips { vignette: true, ..none }), keys[0]);
    }

    #[test]
    fn each_effect_left_out_is_its_own_strip() {
        let none = Strips::default();
        // Every effect kept, as by default: nothing is left out.
        assert_eq!(strips_of(true, true, true, true), none);
        assert!(!strips_of(true, true, true, true).any());
        assert_eq!(strips_of(false, true, true, true), Strips { dof: true, ..none });
        assert_eq!(strips_of(true, false, true, true), Strips { vignette: true, ..none });
        assert_eq!(strips_of(true, true, false, true), Strips { gradient: true, ..none });
        assert_eq!(strips_of(true, true, true, false), Strips { heat_haze: true, ..none });
        assert_eq!(
            strips_of(false, false, false, false),
            Strips { vignette: true, gradient: true, dof: true, heat_haze: true }
        );
    }

    #[test]
    fn a_shader_with_promoted_bindings_round_trips() {
        let mut s = shader();
        s.promoted_cbvs = vec![(128, 0, 2), (129, 1, 5)];
        s.promoted_srvs = vec![(160, 0, 3, 256)];
        s.promoted_table_srvs = vec![(0, 0, 1, 2), (1, 0, 2, 11), (2, 1, 0, 2), (3, 1, 1, 7), (5, 1, 4, 2)];
        s.promoted_bundle = 3;
        s.promoted_samplers = vec![(0, 2, 1, 4), (4, 2, 8, 2)];
        s.promoted_table_uavs = vec![(0, 1, 10, 11), (1, 1, 11, 2)];
        s.raw_uav_shift_base = 1;
        s.packed_shifts = true;

        let key = Fixture::key();
        let bytes = encode(&key, &s);
        assert_eq!(&bytes[..4], b"VSH5");
        assert_eq!(decode(&key, &bytes).as_ref(), Some(&s));
        assert_eq!(s.table_srv_split().0.len(), 2);
        assert_eq!(s.bundle_range(), Some((2, 4)));
        assert_eq!(larp_shader::emit::promoted_tables_of(5, 3, 2, 2), 6);

        let plain = HostShader {
            promoted_cbvs: Vec::new(),
            promoted_srvs: Vec::new(),
            promoted_table_srvs: Vec::new(),
            promoted_bundle: 0,
            promoted_samplers: Vec::new(),
            promoted_table_uavs: Vec::new(),
            raw_uav_shift_base: 0,
            packed_shifts: false,
            ..s
        };
        assert_eq!(decode(&key, &encode(&key, &plain)).as_ref(), Some(&plain));
        assert!(!plain.has_promotions());
    }

    #[test]
    fn the_pack_key_keeps_every_byte_of_the_entry_key() {
        let one = CacheKey::for_version("shader.dxil", 2, b"one");
        let same = CacheKey::for_version("shader.dxil", 2, b"one");
        let other = CacheKey::for_version("shader.dxil", 2, b"two");
        assert_eq!(Disk::pack_key(&one), Disk::pack_key(&same));
        assert_ne!(Disk::pack_key(&one), Disk::pack_key(&other));
    }

    #[test]
    fn a_pack_entry_round_trips_through_the_writer() {
        let dir = std::env::temp_dir().join(format!("julia-shader-pack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cache = VfsShaderCache::open(dir.join("shaders.pak")).unwrap();
        let key = CacheKey::for_version("shader.dxil", 2, b"packed");
        let at = Disk::pack_key(&key);
        let features = ShaderFeatures::all();
        cache.insert(at, features, b"payload".to_vec()).unwrap();
        cache.flush().unwrap();
        assert_eq!(cache.get(at, features).unwrap().as_deref(), Some(&b"payload"[..]));
        drop(cache);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_legacy_entry_is_served_through_the_pack_and_imported() {
        let fixture = Fixture::packed("import");
        let key = Fixture::key();
        let bytes = encode(&key, &shader());
        fixture.legacy().store(&key, &bytes).unwrap();
        let legacy = fixture.legacy().path_for(&key);
        assert!(legacy.is_file());
        assert_eq!(
            fixture
                .pack()
                .get(Disk::pack_key(&key), ShaderFeatures::all())
                .unwrap(),
            None,
            "the pack starts empty"
        );
        // The pack misses: the entry file answers and queues its bytes.
        assert_eq!(
            fixture.load(|| panic!("expected the legacy entry")).unwrap(),
            shader()
        );
        fixture.pack().flush().unwrap();
        assert_eq!(
            fixture
                .pack()
                .get(Disk::pack_key(&key), ShaderFeatures::all())
                .unwrap(),
            Some(bytes),
            "the flushed pack holds the imported entry"
        );
        // Importing only ever wrote the pack, never the entry file.
        assert_eq!(std::fs::read(&legacy).unwrap(), encode(&key, &shader()));
    }

    #[test]
    fn the_probe_serves_a_legacy_entry_without_importing_it() {
        let fixture = Fixture::packed("probe-import");
        let key = Fixture::key();
        fixture.legacy().store(&key, &encode(&key, &shader())).unwrap();
        let legacy = fixture.legacy().path_for(&key);
        assert_eq!(fixture.cache.cached_dxil(Fixture::key), Some(shader().dxil));
        // Even a flush publishes nothing: the probe never wrote.
        fixture.pack().flush().unwrap();
        assert_eq!(
            fixture
                .pack()
                .get(Disk::pack_key(&key), ShaderFeatures::all())
                .unwrap(),
            None
        );
        assert_eq!(fixture.cache.hits.load(Ordering::Relaxed), 0);
        assert_eq!(fixture.cache.misses.load(Ordering::Relaxed), 0);
        assert!(legacy.is_file());
    }

    /// Waits (bounded) until no lookup is active, then reads the snapshot:
    /// the other tests of this binary translate at the same time.
    fn quiesce() -> shader_progress::Snapshot {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let snapshot = shader_progress::snapshot();
            if snapshot.active == 0 {
                return snapshot;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "lookups never went idle: {snapshot:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn progress_counts_a_lookup_from_begin_to_finish() {
        let before = shader_progress::snapshot();
        let translation = shader_progress::begin(128);
        assert!(shader_progress::snapshot().active >= 1);
        translation.stage(Stage::Lookup);
        translation.cache_miss();
        translation.stage(Stage::Translation);
        // Our guard is active, so a stage is reported whatever the others do.
        assert_ne!(shader_progress::snapshot().stage, Stage::Idle);
        translation.stage(Stage::Encode);
        translation.stored(64);
        translation.stage(Stage::Store);
        translation.finish();
        let after = quiesce();
        assert_eq!(after.active, 0);
        assert_eq!(after.stage, Stage::Idle);
        assert!(after.completed > before.completed);
        assert!(after.cache_misses > before.cache_misses);
        assert!(after.bytes_in >= before.bytes_in + 128);
        assert!(after.bytes_out >= before.bytes_out + 64);
        assert!(after.translate_nanos >= before.translate_nanos);
        // The counters only ever grow.
        for (earlier, later) in [
            (before.completed, after.completed),
            (before.cache_hits, after.cache_hits),
            (before.cache_misses, after.cache_misses),
            (before.failures, after.failures),
            (before.bytes_in, after.bytes_in),
            (before.bytes_out, after.bytes_out),
            (before.translate_nanos, after.translate_nanos),
        ] {
            assert!(earlier <= later);
        }
    }

    #[test]
    fn progress_counts_failures_and_unfinished_lookups() {
        let before = quiesce();
        // A guard dropped unfinished (an early return, a panic) is a failure.
        let translation = shader_progress::begin(16);
        translation.stage(Stage::Translation);
        drop(translation);
        // And so is one that says it failed.
        let failed = shader_progress::begin(8);
        failed.stage(Stage::Lookup);
        failed.fail();
        let after = quiesce();
        assert_eq!(after.active, 0);
        assert_eq!(after.stage, Stage::Idle);
        assert!(after.failures >= before.failures + 2);
        assert!(after.completed >= before.completed);
    }

    #[test]
    fn progress_is_consistent_after_concurrent_workers() {
        let before = quiesce();
        let workers = 8;
        let rounds = 16;
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    for _ in 0..rounds {
                        let translation = shader_progress::begin(32);
                        translation.stage(Stage::Translation);
                        translation.cache_miss();
                        translation.finish();
                        let abandoned = shader_progress::begin(8);
                        abandoned.stage(Stage::Lookup);
                        drop(abandoned);
                    }
                });
            }
        });
        let after = quiesce();
        let finished = (workers * rounds) as u64;
        assert_eq!(after.active, 0);
        assert_eq!(after.stage, Stage::Idle);
        assert!(after.completed >= before.completed + finished);
        assert!(after.failures >= before.failures + finished);
        assert!(after.bytes_in >= before.bytes_in + finished * 40);
    }

    #[test]
    fn the_pack_read_reuses_its_thread_buffer() {
        let fixture = Fixture::packed("reuse");
        let key = Fixture::key();
        let entry = encode(&key, &shader());
        fixture
            .pack()
            .insert(Disk::pack_key(&key), ShaderFeatures::all(), entry.clone())
            .unwrap();
        assert_eq!(fixture.cache.cached_dxil(Fixture::key), Some(shader().dxil));
        let first = read_buffer_capacity();
        assert!(first >= entry.len(), "the buffer holds the entry it read");

        // A larger entry grows it, and reads after it keep that capacity.
        let mut larger = shader();
        larger.dxil = vec![9; 8192];
        let other = cache_key(variant_id(Variant::Quad), &[5; 32], true, false, &[9; 32], b"container");
        let larger_entry = encode(&other, &larger);
        assert!(larger_entry.len() > entry.len());
        fixture
            .pack()
            .insert(Disk::pack_key(&other), ShaderFeatures::all(), larger_entry.clone())
            .unwrap();
        assert_eq!(fixture.cache.cached_dxil(|| other), Some(larger.dxil.clone()));
        let grown = read_buffer_capacity();
        assert!(grown >= larger_entry.len());
        assert!(grown > first);

        // Repeated reads decode the same entry every time.
        for _ in 0..3 {
            assert_eq!(fixture.cache.cached_dxil(|| other), Some(larger.dxil.clone()));
            assert!(read_buffer_capacity() >= grown);
        }
    }
}
