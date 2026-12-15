//! Feature mask and compiler stamp of one shader translation.
//!
//! A `.pak` entry of the shader cache records the [`ShaderFeatures`] its
//! translation used and the compiler stamp of that mask; a lookup serves it
//! only when this build supports every used feature and the stamp still
//! matches ([`crate::entry_is_valid`]).
//!
//! `larp-shader` does not expose that information in this workspace yet, so
//! this module carries the same API the fork's `larp-shader` has, with the
//! per-module versions derived from [`larp_shader::sources`]: any change to
//! the translator moves every version, which invalidates more entries than
//! needed but can never serve a stale translation. When `larp-shader` grows
//! the real per-module `MOD_VERSION_HASH`es, delete this module and re-export
//! them instead.

use std::sync::OnceLock;

use bitflags::bitflags;
use xxhash_rust::xxh3::Xxh3;

bitflags! {
    /// The parts of the translator a translation used, one bit each: what
    /// [`compute_compiler_stamp`] versions a translation by.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct ShaderFeatures: u64 {
        /// The GFX10 base: decoding and instruction semantics, which every
        /// other module translates from.
        const GFX10_BASE = 1 << 0;
        /// IR construction and optimization.
        const IR_OPT = 1 << 1;
        /// The spilled user-data table of a compute program.
        const SPILL_MEM = 1 << 2;
        /// Ray-tracing structure handling.
        const BVH_RAYTRACING = 1 << 3;
        /// DXIL program parsing.
        const DXIL_EMIT = 1 << 4;
        /// DXBC container parsing.
        const DXBC_EMIT = 1 << 5;
        /// Resource tracking.
        const RESOURCE_BIND = 1 << 6;
    }
}

/// Every feature with the version of its module, in the fixed order
/// [`compute_compiler_stamp`] hashes them (the order of the bits).
///
/// The versions are derived from the translator's sources (see the module
/// documentation), not from per-module version hashes.
fn module_versions() -> &'static [(ShaderFeatures, u64); 7] {
    static VERSIONS: OnceLock<[(ShaderFeatures, u64); 7]> = OnceLock::new();
    VERSIONS.get_or_init(|| {
        let mut sources = Xxh3::new();
        for source in larp_shader::sources() {
            sources.update(&(source.len() as u64).to_le_bytes());
            sources.update(source.as_bytes());
        }
        let translator = sources.digest();
        [
            ShaderFeatures::GFX10_BASE,
            ShaderFeatures::IR_OPT,
            ShaderFeatures::SPILL_MEM,
            ShaderFeatures::BVH_RAYTRACING,
            ShaderFeatures::DXIL_EMIT,
            ShaderFeatures::DXBC_EMIT,
            ShaderFeatures::RESOURCE_BIND,
        ]
        .map(|feature| {
            let mut hasher = Xxh3::new();
            hasher.update(&feature.bits().to_le_bytes());
            hasher.update(&translator.to_le_bytes());
            (feature, hasher.digest())
        })
    })
}

/// The version of a translation by the features it used: XXH3 over the
/// little-endian version of each active feature, in [`module_versions`]
/// order (and nothing else). A kept translation matches when its stamp and
/// source hash do.
pub fn compute_compiler_stamp(features: ShaderFeatures) -> u64 {
    compute_compiler_stamp_with_override(features, None)
}

/// [`compute_compiler_stamp`] with one feature's version replaced: QA
/// simulates a module change without editing a version hash. The override
/// applies to every feature of the set that is active; an inactive one hashes
/// nothing either way.
pub fn compute_compiler_stamp_with_override(
    features: ShaderFeatures,
    override_hash: Option<(ShaderFeatures, u64)>,
) -> u64 {
    let mut hashes = Xxh3::new();
    for (feature, version) in module_versions() {
        if !features.contains(*feature) {
            continue;
        }
        let version = match override_hash {
            Some((overridden, hash)) if overridden.contains(*feature) => hash,
            _ => *version,
        };
        hashes.update(&version.to_le_bytes());
    }
    hashes.digest()
}
