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
//! atomically; an entry that does not read back is translated again.
//!
//! The entry is our own encoding of [`HostShader`]: a field added to it
//! must be added to `encode` and `decode` too (entries of older builds
//! are ignored anyway).
//!
//! With `LARP_SHADER_CACHE_VFS` on (the default) the entries live in a `.pak`
//! VFS cache beside the directory one ([`VFS`]) instead of being written as
//! files: the `.pak` is read first, the directory cache is only read to
//! migrate what it already holds, and new translations are written to the
//! `.pak` alone ([`vfs_key`], [`cached`]).

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use larp_pipeline::vfs_writer::VfsError;
use larp_pipeline::{
    Cache, CacheKey, Converter, ShaderFeatures, VfsShaderCache, cache_key, compute_compiler_stamp,
};
use larp_shader::emit::{HostShader, StaticSampler, Strips, UserData};
use larp_shader::resource::RootIndexedView;
use larp_shader::{HwStage, RootType};

static CACHE: OnceLock<Cache> = OnceLock::new();
/// The `.pak` cache beside the directory one (`LARP_SHADER_CACHE_VFS`, on
/// by default).
static VFS: OnceLock<VfsShaderCache> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);

/// The switch that keeps translations in the `.pak` VFS cache: on by
/// default, and the directory cache alone is used when it is set to
/// `0`/`off`/`false`/`no` (or when the `.pak` cannot be opened).
const VFS_SWITCH: &str = "LARP_SHADER_CACHE_VFS";

/// Whether `value` asks for the VFS cache: on unless it is one of the
/// disabling words ("0", "off", "false", "no"), case-insensitively and
/// around spaces. Unset or empty keeps the default (on), so the `.pak` is
/// the store and the directory cache the opt-out.
fn vfs_enabled_value(value: Option<&str>) -> bool {
    let Some(value) = value else {
        return true;
    };
    let value = value.trim();
    !["0", "off", "false", "no"]
        .iter()
        .any(|word| value.eq_ignore_ascii_case(word))
}

/// Whether `LARP_SHADER_CACHE_VFS` asks for the VFS cache.
fn vfs_enabled() -> bool {
    let value = std::env::var(VFS_SWITCH).ok();
    vfs_enabled_value(value.as_deref())
}

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    // A second call (another subsystem opening the same cache) must not try
    // to take the writer lock again: the first VFS already owns it.
    if vfs_enabled() && VFS.get().is_none() {
        match VfsShaderCache::open(dir.join("cache.pak")) {
            Ok(vfs) => {
                let _ = VFS.set(vfs);
            }
            Err(VfsError::Busy { .. }) => tracing::info!(
                "shader cache: the VFS cache is held by another process, keeping the directory cache"
            ),
            Err(e) => tracing::warn!(
                error = %e,
                "shader cache: the VFS cache cannot be opened, keeping only the directory cache"
            ),
        }
    }
    match Cache::open(dir) {
        Ok(cache) => {
            let _ = CACHE.set(cache);
        }
        Err(e) => tracing::warn!(error = %e, "shader cache: cannot be opened, every shader is translated afresh"),
    }
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed))
}

/// Flushes the VFS shader cache, if it is open.
///
/// The writer batches translations, and the cache lives in a static that is
/// never dropped: a process that exits right after a burst (a
/// `prepare-shaders` run) would leave the last batch behind without this.
pub fn flush_shader_cache() {
    if let Some(vfs) = VFS.get() {
        if let Err(e) = vfs.flush() {
            tracing::debug!(error = %e, "shader cache: cannot flush the VFS cache");
        }
        if crate::pipeline::blobs::prune_wanted()
            && let Ok(Some(outcome)) = vfs.prune_stale()
        {
            tracing::info!(
                kept = outcome.entries_kept,
                before = outcome.bytes_before,
                after = outcome.bytes_after,
                "shader cache: pruned the entries this build cannot serve"
            );
        }
    }
}

/// Probes the host D3D12 device so view-heap limits and host wave width
/// match `larp run` before offline cache warming (`prepare-shaders`).
pub fn prepare_host_for_cache() {
    let _ = crate::host::host();
    crate::descriptor::host::probe_view_limit();
}

/// Translates `container` through the disk shader cache using the exact same
/// cache key as `larp run`.
pub fn warm_container(container: &[u8]) -> Result<HostShader, String> {
    host_shader(container)
}

/// Shaders found in the disk cache and newly translated during this process.
pub fn stats() -> (u64, u64) {
    counts()
}

/// What identifies this translator: the BLAKE3 of its sources
/// (`larp_shader::sources`: the rules by hash are not among them, each
/// program's key takes its own, [`cached`]), of this file (the entries' encoding), of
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
        // And whether the host is NVIDIA's, whose graphics stages read user
        // data at rows the driver cannot know (`larp_shader::emit::USER_ZERO`).
        hash.update(&[u8::from(larp_shader::emit::host_nvidia())]);
        // And whether it is Intel's, whose profile changes the translated
        // code (exact half narrowing, finite output guards): a suffix only
        // when it is on, so every other card's key is byte for byte what it
        // was before the profile existed.
        if larp_shader::emit::host_intel() {
            hash.update(b"intel");
            hash.update(&[u8::from(larp_shader::emit::intel_compat())]);
            // And the adapter's own identity (device, driver, capabilities,
            // workarounds): Intel blobs never mix with other drivers' or
            // other Arc models'. Nothing off Intel.
            crate::cardvendor::feed_cache_identity(&mut hash);
        }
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
/// there is one. Instrumented, so the VFS cache knows which features it used.
pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| {
        larp_shader::translate_instrumented(c)
            .map(|(blob, features, stamp)| (blob.host, features, stamp))
            .map_err(|e| e.to_string())
    };
    translation(container, "shader.dxil", translate)
}

/// The quad mask variant of a pixel program's translation
/// (`larp_shader::emit::translate_quad_masked`), from the cache when there
/// is one: an entry of its own, beside the program's translation.
pub(crate) fn host_shader_quad_masked(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| {
        larp_shader::emit::translate_quad_masked_instrumented(c)
            .map(|(blob, features, stamp)| (blob.host, features, stamp))
            .map_err(|e| e.to_string())
    };
    translation(container, "shader-quad-mask.dxil", translate)
}

fn translation(
    container: &[u8],
    id: &'static str,
    translate: impl Fn(&[u8]) -> Result<(HostShader, ShaderFeatures, u64), String> + Send + Sync,
) -> Result<HostShader, String> {
    // The screen effects left out of this program ([`postfx_strips`]): set around the
    // translation itself, so every way to it (a cache miss, the retry of an entry that does
    // not read back, no cache) on whatever thread asks for it (a pipeline worker, the prewarm
    // of earlier runs' pipelines, a title thread) translates with them; and part of the key
    // of this program's entry alone ([`postfx_key`]).
    let strips = postfx_strips(container);
    let translate = |c: &[u8]| larp_shader::emit::with_postfx_strips(strips, || translate(c));
    let out = match CACHE.get() {
        Some(cache) => cached(
            cache,
            id,
            build(),
            larp_shader::emit::host_uses_wave32(),
            larp_shader::emit::differs_by_diagnostics(container),
            &postfx_key(larp_shader::emit::rules_for(container), strips),
            container,
            translate,
        ),
        None => translate(container).map(|(shader, _, _)| shader),
    };
    if strips.any() {
        stripped(container, id, strips, &out);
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

/// The converter's version, part of the VFS cache's translator identity
/// ([`vfs_key`]): version 1 did not distinguish translations made for
/// 32-lane hosts.
const TRANSLATOR_VERSION: u32 = 2;

/// The cache entry's converter: the build, host wave mode, diagnostics mark,
/// rules and container in ([`KEYED`] bytes before the container), the encoded
/// translation out. `ran` tells a miss from a hit; `instrumented` keeps what
/// the translation used, for the VFS cache's entry.
struct Translate<F> {
    /// The converter's name: the translation or its quad mask variant.
    id: &'static str,
    translate: F,
    ran: AtomicBool,
    /// The feature mask and compiler stamp of the translation `convert` made.
    instrumented: Mutex<Option<(u64, u64)>>,
}

impl<F> Translate<F> {
    /// The feature mask and compiler stamp to file a translation under in the
    /// VFS cache: the instrumented ones when this call translated it. A hit
    /// of the directory cache did not translate it, and its entry does not
    /// say which modules made it, so it is filed under every feature
    /// ([`ShaderFeatures::all`]) with that set's stamp: any build may serve it
    /// and a version bump of any module invalidates it, which costs a
    /// retranslation, never a wrong shader.
    fn stored_features(&self, ran: bool) -> (ShaderFeatures, u64) {
        if ran
            && let Some((mask, stamp)) = *self
                .instrumented
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        {
            return (ShaderFeatures::from_bits_retain(mask), stamp);
        }
        let all = ShaderFeatures::all();
        (all, compute_compiler_stamp(all))
    }
}

impl<F: Fn(&[u8]) -> Result<(HostShader, ShaderFeatures, u64), String> + Send + Sync> Converter
    for Translate<F>
{
    fn id(&self) -> &'static str {
        self.id
    }
    fn version(&self) -> u32 {
        TRANSLATOR_VERSION
    }
    fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.ran.store(true, Ordering::Relaxed);
        let (shader, features, stamp) =
            (self.translate)(&input[KEYED..]).map_err(anyhow::Error::msg)?;
        *self
            .instrumented
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((features.bits(), stamp));
        let _zone = larp_tracy::zone!("shader cache: encode");
        Ok(encode(&shader))
    }
}

/// The key's bytes before the container: the build, the host wave mode, the
/// diagnostics mark and the rules.
const KEYED: usize = 32 + 1 + 1 + 32;

/// The first eight bytes of `hash` as a little-endian word.
fn digest_word(hash: &blake3::Hash) -> u64 {
    u64::from_le_bytes(
        hash.as_bytes()[..8]
            .try_into()
            .expect("a BLAKE3 digest is 32 bytes"),
    )
}

/// The VFS cache key of one translation: [`cache_key`] of the content
/// (`input`, the exact bytes the directory cache keys on) and of the
/// translator's identity (the converter's `id` and [`TRANSLATOR_VERSION`]),
/// with no screen-effect part of its own: the rules in `input` already carry
/// the strips ([`postfx_key`]).
fn vfs_key(id: &str, input: &[u8]) -> u64 {
    let content = digest_word(&blake3::hash(input));
    let mut translator = blake3::Hasher::new();
    translator.update(id.as_bytes());
    translator.update(&TRANSLATOR_VERSION.to_le_bytes());
    let translator = digest_word(&translator.finalize());
    cache_key(content, translator, 0)
}

/// `diagnostics`: whether this build's translation of the container is one a
/// build without the diagnostics feature does not make
/// (`larp_shader::emit::differs_by_diagnostics`). Only those entries are
/// kept apart: every other translation is the same in both builds, which
/// share them. `rules`: the digest of the rules by hash that apply to the
/// container's program (`larp_shader::emit::rules_for`).
fn cached(
    cache: &Cache,
    id: &'static str,
    build: &[u8; 32],
    wave32: bool,
    diagnostics: bool,
    rules: &[u8; 32],
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<(HostShader, ShaderFeatures, u64), String> + Send + Sync,
) -> Result<HostShader, String> {
    let input = [&build[..], &[u8::from(wave32)], &[u8::from(diagnostics)], &rules[..], container].concat();
    debug_assert_eq!(input.len(), KEYED + container.len());
    let key = vfs_key(id, &input);
    let converter = Translate {
        id,
        translate,
        ran: AtomicBool::new(false),
        instrumented: Mutex::new(None),
    };
    // With the VFS cache open the `.pak` is the only place a translation is
    // written: the directory cache is read once more to migrate what it
    // already holds, never filled again.
    if let Some(vfs) = VFS.get() {
        match vfs.get(key, ShaderFeatures::all()) {
            Ok(Some(bytes)) => {
                if let Some(shader) = decode(&bytes) {
                    HITS.fetch_add(1, Ordering::Relaxed);
                    tracing::trace!(key, "shader cache: from the VFS cache");
                    return Ok(shader);
                }
                tracing::debug!(key, "shader cache: VFS entry unreadable, translating again");
            }
            Ok(None) => {}
            Err(e) => tracing::debug!(
                error = %e,
                "shader cache: VFS lookup failed, translating again"
            ),
        }
        // Migration read of the directory cache: a hit is copied into the
        // `.pak` with the same encoded bytes, and nothing is written beside it.
        let path = cache.path_for(&CacheKey::new(&converter, &input));
        if let Some(bytes) = std::fs::read(&path).ok()
            && let Some(shader) = decode(&bytes)
        {
            HITS.fetch_add(1, Ordering::Relaxed);
            tracing::trace!(
                path = %path.display(),
                "shader cache: from the directory cache, migrating to the VFS cache"
            );
            let (features, stamp) = converter.stored_features(false);
            insert_into_vfs(vfs, key, features, stamp, bytes);
            return Ok(shader);
        }
        let (shader, features, stamp) = (converter.translate)(container)?;
        insert_into_vfs(vfs, key, features, stamp, encode(&shader));
        MISSES.fetch_add(1, Ordering::Relaxed);
        return Ok(shader);
    }
    for _ in 0..2 {
        let path = cache
            .get_or_convert(&converter, &input)
            .map_err(|e| format!("{e:#}"))?;
        let bytes = {
            let _zone = larp_tracy::zone!("shader cache: read");
            std::fs::read(&path).ok()
        };
        let read = bytes.as_deref().and_then(decode);
        if let Some(shader) = read {
            let ran = converter.ran.load(Ordering::Relaxed);
            let (counter, what) = if ran {
                (&MISSES, "translated and cached")
            } else {
                (&HITS, "from the cache")
            };
            counter.fetch_add(1, Ordering::Relaxed);
            tracing::trace!(path = %path.display(), "shader cache: {what}");
            return Ok(shader);
        }
        tracing::debug!(path = %path.display(), "shader cache: entry unreadable, translated again");
        let _ = std::fs::remove_file(&path);
    }
    MISSES.fetch_add(1, Ordering::Relaxed);
    (converter.translate)(container).map(|(shader, _, _)| shader)
}

/// Files one payload in the VFS cache, best effort: a stopped writer or a
/// failed write must not fail the translation that produced it.
fn insert_into_vfs(
    vfs: &VfsShaderCache,
    key: u64,
    features: ShaderFeatures,
    stamp: u64,
    bytes: Vec<u8>,
) {
    if let Err(e) = vfs.insert_with_stamp(key, features, stamp, bytes) {
        tracing::debug!(error = %e, "shader cache: cannot add the entry to the VFS cache");
        return;
    }
    // The pending map keeps a copy of every payload until the writer's TOC is
    // remapped; settle it once it grows, or a long `prepare-shaders` run would
    // hold the whole cache in memory.
    const PENDING_LIMIT: usize = 4096;
    if vfs.stats().pending > PENDING_LIMIT
        && let Err(e) = vfs.settle()
    {
        tracing::debug!(error = %e, "shader cache: cannot settle the VFS pending entries");
    }
}

const MAGIC: &[u8; 4] = b"VSH1";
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

/// Little-endian words and length-prefixed lists.
fn encode(s: &HostShader) -> Vec<u8> {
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
    out
}

fn decode(bytes: &[u8]) -> Option<HostShader> {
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
    let mut r = Reader(bytes);
    if r.take(4)? != MAGIC {
        return None;
    }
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_vfs_switch_reads_its_words() {
        for on in [
            None,
            Some(""),
            Some(" "),
            Some("1"),
            Some("on"),
            Some("true"),
            Some("yes"),
            Some("ON"),
            Some("True"),
            Some("YES"),
            Some(" on "),
            Some("2"),
            Some("maybe"),
        ] {
            assert!(vfs_enabled_value(on), "{on:?} keeps the VFS cache on");
        }
        for off in [
            Some("0"),
            Some("off"),
            Some("false"),
            Some("no"),
            Some("OFF"),
            Some("False"),
            Some("No"),
            Some(" no "),
        ] {
            assert!(!vfs_enabled_value(off), "{off:?} turns the VFS cache off");
        }
    }

    #[test]
    fn the_vfs_key_is_the_content_and_the_translator() {
        let input = b"[build|wave32|diagnostics|rules|container]";
        let key = vfs_key("shader.dxil", input);
        // Deterministic.
        assert_eq!(key, vfs_key("shader.dxil", input));
        // Sensitive to the input...
        assert_ne!(key, vfs_key("shader.dxil", b"[build|wave32|diagnostics|rules|container2]"));
        assert_ne!(vfs_key("shader.dxil", b"a"), vfs_key("shader.dxil", b"b"));
        // ...and to the converter's identity.
        assert_ne!(key, vfs_key("shader-quad-mask.dxil", input));
    }

    fn empty_shader() -> HostShader {
        HostShader {
            stage: HwStage::Cs,
            dxil: Vec::new(),
            user_data: Vec::new(),
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: Vec::new(),
            root_srvs: Vec::new(),
            root_uavs: Vec::new(),
            root_indexed_views: Vec::new(),
            half_views: Vec::new(),
            half_accesses: 0,
            lds_meetings: [0, 0],
            constant_reads: Vec::new(),
            slot_views: Vec::new(),
        }
    }

    #[test]
    fn the_converter_reads_the_container_after_the_keyed_part() {
        let seen = Mutex::new(Vec::new());
        let converter = Translate {
            id: "test.dxil",
            translate: |input: &[u8]| -> Result<(HostShader, ShaderFeatures, u64), String> {
                seen.lock().unwrap().extend_from_slice(input);
                let features = ShaderFeatures::GFX10_BASE | ShaderFeatures::IR_OPT;
                Ok((empty_shader(), features, 0x1234))
            },
            ran: AtomicBool::new(false),
            instrumented: Mutex::new(None),
        };
        let input: Vec<u8> = (0..KEYED as u8).chain([9, 8, 7]).collect();
        let encoded = converter.convert(&input).unwrap();
        // The key part is skipped, the container reaches the translator.
        assert_eq!(*seen.lock().unwrap(), [9, 8, 7]);
        assert!(converter.ran.load(Ordering::Relaxed));
        let features = ShaderFeatures::GFX10_BASE | ShaderFeatures::IR_OPT;
        assert_eq!(
            *converter.instrumented.lock().unwrap(),
            Some((features.bits(), 0x1234))
        );
        assert_eq!(decode(&encoded), Some(empty_shader()));
    }
}
