//! Offline conversion of the user's game data into host formats.
//!
//! Everything here runs on the user's machine, reads the user's files and
//! writes into the user's cache. Nothing produced here is ever committed:
//! derived data is still game data.
//!
//! The unit of work is a [`Converter`]: bytes in, bytes out, deterministic.
//! Results are stored in a content-addressed [`Cache`] keyed by converter
//! id, converter version and input bytes, so re-running the pipeline after
//! a game update or a converter fix only redoes what changed.

mod cache;
mod shader_features;
pub mod pak_format;
pub mod vfs_writer;

pub use cache::{
    Cache, CacheKey, VfsCacheStats, VfsShaderCache, VfsStore, cache_key, entry_is_valid,
    entry_is_valid_with_override, flush_shader_caches, shader_cache_is_writable,
};
pub use shader_features::{
    ShaderFeatures, compute_compiler_stamp, compute_compiler_stamp_with_override,
};

/// A deterministic transformation of one input into one output.
pub trait Converter: Send + Sync {
    /// Stable identifier, e.g. `"texture.detile"`. Part of the cache key.
    fn id(&self) -> &'static str;
    /// Bump whenever the output for a given input changes.
    fn version(&self) -> u32;
    fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>>;
}
