//! Xbox Series shaders to host shaders.
//!
//! An Xbox Series shader is a standard DXBC container ([`dxbc`]). Its `DXIL`
//! part ([`dxil`]) may carry Xbox additions around the LLVM bitcode: an
//! `XDAT` table before it indexing blobs after it, among them `xbop`
//! (compiler options) and the zlib-compressed GFX10 code. The bitcode may use
//! console-only intrinsics, so the GFX10 code is translated in general.

use std::cell::Cell;

use xxhash_rust::xxh3::{Xxh3, xxh3_64};

pub mod bvh;
pub mod dxbc;
pub mod dxil;
pub mod emit;
pub mod gfx10;
pub mod io;
pub mod ir;
pub mod native;
pub mod resource;
pub mod spill;
pub mod structure;

pub use dxbc::{Container, FourCC, Part};
pub use dxil::{DxilProgram, ShaderKind, XboxExtras};
pub use native::{
    HwStage, NativeProgram, ResourceType, RootParam, RootType, UsedResource, native_programs,
};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ShaderError {
    #[error("not a DXBC container")]
    NotDxbc,
    #[error("malformed shader: {0}")]
    Malformed(&'static str),
    #[error("GFX10 code at {offset:#x}: {reason}")]
    Isa { offset: usize, reason: &'static str },
    /// Valid code the translator cannot handle yet: an opcode name or a construct.
    #[error("GFX10 code at {offset:#x}: {what} is not supported")]
    Unsupported { offset: usize, what: &'static str },
}

bitflags::bitflags! {
    /// The parts of the translator a translation used, one bit each: what
    /// [`compute_compiler_stamp`] versions a translation by. Each names the
    /// module whose [`MOD_VERSION_HASH`] it maps to ([`feature_version`]).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct ShaderFeatures: u64 {
        /// The GFX10 base: decoding and instruction semantics, which every
        /// other module translates from (`gfx10`).
        const GFX10_BASE = 1 << 0;
        /// IR construction and optimization ([`ir`]).
        const IR_OPT = 1 << 1;
        /// The spilled user-data table of a compute program ([`spill`]).
        const SPILL_MEM = 1 << 2;
        /// Ray-tracing structure handling ([`bvh`]).
        const BVH_RAYTRACING = 1 << 3;
        /// DXIL program parsing ([`dxil`]).
        const DXIL_EMIT = 1 << 4;
        /// DXBC container parsing ([`dxbc`]).
        const DXBC_EMIT = 1 << 5;
        /// Resource tracking ([`resource`]).
        const RESOURCE_BIND = 1 << 6;
    }
}

/// Translation version of the GFX10 base ([`ShaderFeatures::GFX10_BASE`]):
/// bump it whenever a change to the decoding or instruction semantics
/// changes what the other modules translate from, so
/// [`compute_compiler_stamp`] stops matching translations kept under the
/// old version.
pub const MOD_VERSION_HASH: u64 = 0x6a09_e667_f3bc_c908;

/// Every feature with the version of its module, in the fixed order
/// [`compute_compiler_stamp`] hashes them (the order of the bits).
const MODULE_VERSIONS: [(ShaderFeatures, u64); 7] = [
    (ShaderFeatures::GFX10_BASE, MOD_VERSION_HASH),
    (ShaderFeatures::IR_OPT, ir::MOD_VERSION_HASH),
    (ShaderFeatures::SPILL_MEM, spill::MOD_VERSION_HASH),
    (ShaderFeatures::BVH_RAYTRACING, bvh::MOD_VERSION_HASH),
    (ShaderFeatures::DXIL_EMIT, dxil::MOD_VERSION_HASH),
    (ShaderFeatures::DXBC_EMIT, dxbc::MOD_VERSION_HASH),
    (ShaderFeatures::RESOURCE_BIND, resource::MOD_VERSION_HASH),
];

std::thread_local! {
    /// The features noted on this thread since the last [`reset_features`]:
    /// one translation at a time ([`translate_instrumented`]).
    static COLLECTED: Cell<ShaderFeatures> = Cell::new(ShaderFeatures::empty());
}

/// Notes that this thread's translation used `feature`.
pub fn note_feature(feature: ShaderFeatures) {
    COLLECTED.with(|c| c.set(c.get() | feature));
}

/// The features noted on this thread since the last [`reset_features`].
pub fn collected_features() -> ShaderFeatures {
    COLLECTED.with(Cell::get)
}

/// Forgets the features noted on this thread.
pub fn reset_features() {
    COLLECTED.with(|c| c.set(ShaderFeatures::empty()));
}

/// Notes a feature for as long as it lives and, on drop, puts the
/// accumulator back as it found it: an early return or a panic inside the
/// scope leaves nothing noted.
pub struct FeatureGuard {
    previous: ShaderFeatures,
}

impl FeatureGuard {
    /// Notes `feature` until this guard drops.
    pub fn new(feature: ShaderFeatures) -> Self {
        let previous = collected_features();
        note_feature(feature);
        Self { previous }
    }
}

impl Drop for FeatureGuard {
    fn drop(&mut self) {
        COLLECTED.with(|c| c.set(self.previous));
    }
}

/// The version of the module(s) `feature` names: a single feature's
/// [`MOD_VERSION_HASH`], several features' hashes folded in
/// [`MODULE_VERSIONS`] order (the fold [`compute_compiler_stamp`] makes),
/// and 0 for none. Unknown bits name no module and are ignored.
pub fn feature_version(feature: ShaderFeatures) -> u64 {
    if feature.is_empty() {
        return 0;
    }
    if feature.bits().count_ones() == 1 {
        return MODULE_VERSIONS
            .iter()
            .find(|(f, _)| feature.contains(*f))
            .map_or(0, |&(_, version)| version);
    }
    let mut hashes = Xxh3::new();
    for (f, version) in MODULE_VERSIONS {
        if feature.contains(f) {
            hashes.update(&version.to_le_bytes());
        }
    }
    hashes.digest()
}

/// The version of a translation by the features it used: XXH3 over the
/// little-endian [`MOD_VERSION_HASH`] of each active feature, in
/// [`MODULE_VERSIONS`] order (and nothing else). A kept translation matches
/// when its stamp and source hash do.
pub fn compute_compiler_stamp(features: ShaderFeatures) -> u64 {
    compute_compiler_stamp_with_override(features, None)
}

/// [`compute_compiler_stamp`] with one feature's version replaced: QA
/// simulates a module change without editing its [`MOD_VERSION_HASH`]. The
/// override applies to every feature of the set that is active; an
/// inactive one hashes nothing either way.
pub fn compute_compiler_stamp_with_override(
    features: ShaderFeatures,
    override_hash: Option<(ShaderFeatures, u64)>,
) -> u64 {
    let mut hashes = Xxh3::new();
    for (feature, version) in MODULE_VERSIONS {
        if !features.contains(feature) {
            continue;
        }
        let version = match override_hash {
            Some((overridden, hash)) if overridden.contains(feature) => hash,
            _ => version,
        };
        hashes.update(&version.to_le_bytes());
    }
    hashes.digest()
}

/// A translated shader and the hash of the container it came from: what a
/// shader cache stores, keyed by the source and [`compute_compiler_stamp`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledShaderBlob {
    pub host: emit::HostShader,
    pub container_hash: u64,
}

/// [`emit::translate`] with the features it used recorded: resets the
/// accumulator, notes [`ShaderFeatures::GFX10_BASE`] (the wrapper is the
/// base every module runs under), translates, and returns the blob, the
/// features and their stamp ([`compute_compiler_stamp`]). The accumulator
/// is read and reset whether the translation succeeds or fails.
pub fn translate_instrumented(
    container: &[u8],
) -> Result<(CompiledShaderBlob, ShaderFeatures, u64), ShaderError> {
    reset_features();
    let guard = FeatureGuard::new(ShaderFeatures::GFX10_BASE);
    let translated = emit::translate(container);
    let features = collected_features();
    drop(guard);
    let host = translated?;
    Ok((
        CompiledShaderBlob {
            host,
            container_hash: xxh3_64(container),
        },
        features,
        compute_compiler_stamp(features),
    ))
}

/// The translator's own sources, by which translations kept on disk tell
/// whether this translator made them (`larp-gpu` `shader_cache`): a
/// rebuild that changed no file here keeps them (the fork larp-amd,
/// 4436f8f1). Every source file of the crate but the data files of the
/// rules by hash (`emit/by_hash/*.rs` and `emit/sites/table.rs`, the
/// tables read by the code of `emit::by_hash` and `emit::sites`): each
/// translation is kept by what of them applies to its program instead
/// ([`emit::rules_for`]).
pub fn sources() -> &'static [&'static str] {
    &[
        include_str!("bvh.rs"),
        include_str!("dxbc.rs"),
        include_str!("dxil.rs"),
        include_str!("emit/alike.rs"),
        include_str!("emit/bitcode.rs"),
        include_str!("emit/bitcode/opt.rs"),
        include_str!("emit/bitcode/pairs.rs"),
        include_str!("emit/by_hash.rs"),
        include_str!("emit/container.rs"),
        include_str!("emit/counted.rs"),
        include_str!("emit/f16native.rs"),
        include_str!("emit/halves.rs"),
        include_str!("emit/host.rs"),
        include_str!("emit/interphigh.rs"),
        include_str!("emit/intersect.rs"),
        include_str!("emit/lower.rs"),
        include_str!("emit/made.rs"),
        include_str!("emit/meshcounts.rs"),
        include_str!("emit/meshexact.rs"),
        include_str!("emit/mod.rs"),
        include_str!("emit/own_bits.rs"),
        include_str!("emit/postfx.rs"),
        include_str!("emit/rect.rs"),
        include_str!("emit/rayquery.rs"),
        include_str!("emit/sampler.rs"),
        include_str!("emit/shader.rs"),
        include_str!("emit/sites.rs"),
        include_str!("emit/threading.rs"),
        include_str!("emit/validator.rs"),
        include_str!("emit/wave.rs"),
        include_str!("gfx10/fields.rs"),
        include_str!("gfx10/mod.rs"),
        include_str!("gfx10/opcodes.rs"),
        include_str!("gfx10/sp3.rs"),
        include_str!("io.rs"),
        include_str!("ir.rs"),
        include_str!("lib.rs"),
        include_str!("native.rs"),
        include_str!("resource.rs"),
        include_str!("spill.rs"),
        include_str!("structure.rs"),
    ]
}

/// The switches the translation of a shader reads (`LARP_...`): part of
/// what a kept translation was made with. The screen effect options
/// (`LARP_DEPTH_OF_FIELD`, `LARP_VIGNETTE`, `LARP_DARK_EDGES` and their `F10`
/// rows) are not among them: the translator reads none of them, `larp-gpu`'s
/// `shader_cache` takes them from the settings and keys only the programs they change
/// ([`emit::with_postfx_strips`]).
pub const SWITCHES: &[&str] = &[
    "LARP_CLASSIFIER_UINT",
    "LARP_F16_NATIVE",
    "LARP_INTERP_HIGH_HALF",
    "LARP_LOOP_REPORT",
    "LARP_MESH_EDGE_FLAGS",
    "LARP_MESH_EXACT",
    "LARP_SHADER_LOOP_LIMIT",
    "LARP_SHADER_OPT",
];
