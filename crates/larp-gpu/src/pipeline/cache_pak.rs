//! The owner `.pak` of the loose pipeline-cache structures.
//!
//! `created-pipelines.bin`, `created-shaders.bin`, the quad and drawn hint
//! lists and the warm manifests used to be separate loose files beside the
//! pipelines' blobs. They now live in one VODKAPAK container,
//! `<pipeline cache dir>/cache.pak`, written and read through
//! `larp_pipeline`'s VFS ([`VfsStore`]): every entry is LZ4-compressed when
//! that shrinks it and carries a CRC32 of its payload, and the file is
//! compacted when enough of it is dead space.
//!
//! The VFS keys entries by one `u64` and keeps two opaque `u64` metadata
//! words per entry, so:
//!
//! - the kind of a structure (a created record, a shader container, an
//!   index, a text list, a manifest, an import marker) is part of the key:
//!   [`key`] folds the kind and the entry's full identity into 64 bits with
//!   a BLAKE3 prefix;
//! - the full identity is kept in the entry's two metadata words
//!   ([`meta`]) wherever it is 16 bytes, and compared on every read: a fold
//!   collision is a miss, never another record;
//! - the warm manifest's 32-byte identity does not fit in the metadata, so
//!   it stays inside its payload and is verified there when it is loaded.
//!
//! The old loose files are imported once on the first open of the `.pak`
//! ([`store`]), by the structures that read them: each record is verified
//! exactly as its reader would, a corrupt one is counted and skipped, and
//! the files themselves are never modified, renamed or removed.
//!
//! One writer owns a `.pak` at a time. When another instance of the game
//! holds it, [`store`] returns `None`: the structures then read the loose
//! files as before and keep nothing new this run.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, Once, OnceLock};

use larp_pipeline::VfsStore;
use larp_pipeline::pak_format::{KIND_PIPELINE, PakEntry};
use larp_pipeline::vfs_writer::VfsError;

/// The owner `.pak` beside the loose files.
pub(super) const PAK: &str = "cache.pak";

/// What an entry of the owner `.pak` holds. Part of its key, so entries of
/// different structures can share the file without ever evicting each other
/// on purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// One creation record of `created-pipelines.bin`'s format.
    Created,
    /// The ordered identities of the creation records in the `.pak`.
    CreatedIndex,
    /// One shader container of `created-shaders.bin`'s format.
    Shader,
    /// The identities of the shader containers in the `.pak`.
    ShaderIndex,
    /// The validated keys of `quad-pipelines.txt`.
    Quad,
    /// The validated keys of `drawn-pipelines.txt`.
    Drawn,
    /// One warm manifest of a 32-byte identity.
    Manifest,
    /// How far a legacy file was imported ([`marker_matches`]).
    Marker,
}

/// The VFS key of `identity` in `kind`: the first word of a BLAKE3 over the
/// kind and the identity. The identity itself is verified on read.
pub(super) fn key(kind: Kind, identity: &[u8]) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&[kind as u8]);
    hasher.update(identity);
    let digest = hasher.finalize();
    u64::from_le_bytes(digest.as_bytes()[..8].try_into().expect("eight bytes"))
}

/// A VFS error as the `io::Error` the loose-file callers returned.
pub(super) fn as_io(e: VfsError) -> std::io::Error {
    match e {
        VfsError::Io(e) => e,
        other => std::io::Error::other(other.to_string()),
    }
}

/// The two metadata words a 16-byte identity is stored in.
pub(super) fn meta(identity: &[u8; 16]) -> [u64; 2] {
    let (head, tail) = identity.split_at(8);
    [
        u64::from_le_bytes(head.try_into().expect("eight bytes")),
        u64::from_le_bytes(tail.try_into().expect("eight bytes")),
    ]
}

/// `N` bytes of 32 or 64 lower-case hex digits; `None` for anything else.
pub(super) fn hex_bytes<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digits = text.as_bytes();
    if digits.len() != N * 2 {
        return None;
    }
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut bytes = [0u8; N];
    for (byte, pair) in bytes.iter_mut().zip(digits.chunks_exact(2)) {
        *byte = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Some(bytes)
}

/// 32 lower-case hex digits as 16 bytes; `None` for anything else.
pub(super) fn hex16(text: &str) -> Option<[u8; 16]> {
    hex_bytes(text)
}

/// The 32 lower-case hex digits of a 16-byte identity.
pub(super) fn to_hex(bytes: &[u8; 16]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(32), |mut text, b| {
        let _ = write!(text, "{b:02x}");
        text
    })
}

/// The metadata words an entry was written with.
pub(super) fn entry_meta(entry: &PakEntry) -> [u64; 2] {
    [entry.feature_mask, entry.compiler_stamp]
}

/// Whether the `.pak` holds `kind`/`identity` with exactly `meta`, queued or
/// mapped.
pub(super) fn occupied(store: &VfsStore, kind: Kind, identity: &[u8], meta: [u64; 2]) -> bool {
    let key = key(kind, identity);
    store.pending(key).is_some_and(|(stored, _)| stored == meta)
        || store.entry(key).is_some_and(|entry| entry_meta(&entry) == meta)
}

/// Reads the payload of `kind`/`identity`, only when its metadata is `meta`.
///
/// A record under another metadata (a fold collision) or a damaged one is a
/// miss: `Ok(None)`, never another structure's bytes. The VFS verifies the
/// entry's CRC32 after decompression.
pub(super) fn read(
    store: &VfsStore,
    kind: Kind,
    identity: &[u8],
    meta: [u64; 2],
) -> Result<Option<Vec<u8>>, VfsError> {
    let key = key(kind, identity);
    // A vacuum may rename a fresh file over the mapped one between the lookup
    // and the read: `VfsStore::read` reports that as a miss, so retry once
    // after the remap `prepare` makes.
    for _ in 0..2 {
        store.prepare()?;
        if let Some((stored, payload)) = store.pending(key) {
            return Ok((stored == meta).then_some(payload));
        }
        let Some(entry) = store.entry(key) else { return Ok(None) };
        if entry_meta(&entry) != meta {
            return Ok(None);
        }
        if let Some(payload) = store.read(key, &entry)? {
            return Ok(Some(payload));
        }
    }
    Ok(None)
}

/// [`read`] decompressing into `out`, reusing its allocation across reads.
pub(super) fn read_into(
    store: &VfsStore,
    kind: Kind,
    identity: &[u8],
    meta: [u64; 2],
    out: &mut Vec<u8>,
) -> Result<bool, VfsError> {
    out.clear();
    let key = key(kind, identity);
    for _ in 0..2 {
        store.prepare()?;
        if let Some((stored, payload)) = store.pending(key) {
            if stored == meta {
                out.clear();
                out.extend_from_slice(&payload);
                return Ok(true);
            }
            return Ok(false);
        }
        let Some(entry) = store.entry(key) else { return Ok(false) };
        if entry_meta(&entry) != meta {
            return Ok(false);
        }
        if store.read_into(key, &entry, out)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Queues `payload` as the newest record of `kind`/`identity`. The writer
/// compresses it, checksums it and appends it; [`VfsWriter::write`] applies
/// the writer's byte-budget backpressure.
pub(super) fn write(
    store: &VfsStore,
    kind: Kind,
    identity: &[u8],
    meta: [u64; 2],
    payload: Vec<u8>,
) -> Result<(), VfsError> {
    store.insert(key(kind, identity), KIND_PIPELINE, meta, payload)
}

/// A file's length and modification time (nanoseconds since the epoch), for
/// a marker: `None` when it is missing or unreadable.
pub(super) fn file_stamp(path: &Path) -> Option<(u64, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let modified = metadata.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos() as u64;
    Some((metadata.len(), modified))
}

/// Whether the legacy file `name` was already imported at `stamp`.
pub(super) fn marker_matches(store: &VfsStore, name: &[u8], stamp: (u64, u64)) -> bool {
    occupied(store, Kind::Marker, name, [stamp.0, stamp.1])
}

/// Records that the legacy file `name` was imported at `stamp`.
pub(super) fn set_marker(store: &VfsStore, name: &[u8], stamp: (u64, u64)) -> Result<(), VfsError> {
    write(store, Kind::Marker, name, [stamp.0, stamp.1], Vec::new())
}

/// The store of this pipeline cache folder, opened on first use.
///
/// `None` when no cache folder is configured or another instance owns the
/// `.pak`: callers then keep the loose files' behavior. The first open in
/// the process imports the loose files ([`import_legacy`]).
pub(super) fn store() -> Option<&'static VfsStore> {
    static STORE: OnceLock<Option<VfsStore>> = OnceLock::new();
    static IMPORT: Once = Once::new();
    let store = STORE
        .get_or_init(|| {
            let dir = super::blobs::dir()?;
            let path = dir.join(PAK);
            match VfsStore::open(&path) {
                Ok(store) => Some(store),
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        path = %path.display(),
                        "pipeline cache: the owner .pak is not opened, the loose files stay as they are \
                         and nothing new is kept this run"
                    );
                    None
                }
            }
        })
        .as_ref()?;
    IMPORT.call_once(|| import_legacy(store));
    Some(store)
}

/// Serializes the writes of every structure sharing the `.pak`.
///
/// A `VfsStore::flush` (or vacuum) refreshes the mapped table of contents and
/// then drops queued entries it finds published by metadata alone. Holding
/// this lock across a batch of writes and its flush keeps another structure's
/// newer payload of the same key from being dropped against an older record
/// with equal metadata.
pub(super) fn lock() -> MutexGuard<'static, ()> {
    static COMMIT: Mutex<()> = Mutex::new(());
    COMMIT.lock().unwrap_or_else(|e| e.into_inner())
}

/// Imports every loose structure once. Runs inside [`store`]'s one-time
/// import, with the store already open; each structure serializes its own
/// writes ([`lock`]).
fn import_legacy(store: &VfsStore) {
    super::created::import_legacy(store);
    super::manifest::import_legacy(store);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_identity_has_a_key_of_its_own_in_every_kind() {
        let identity = [0x5a; 16];
        let kinds = [
            Kind::Created,
            Kind::CreatedIndex,
            Kind::Shader,
            Kind::ShaderIndex,
            Kind::Quad,
            Kind::Drawn,
            Kind::Manifest,
            Kind::Marker,
        ];
        let keys: std::collections::HashSet<u64> = kinds.iter().map(|&kind| key(kind, &identity)).collect();
        assert_eq!(keys.len(), kinds.len(), "a kind never shares a key with another");
        assert_eq!(key(Kind::Created, &identity), key(Kind::Created, &identity), "deterministic");
        assert_ne!(key(Kind::Created, &identity), key(Kind::Created, &[0x5b; 16]));
    }

    #[test]
    fn metadata_round_trips_every_half_of_an_identity() {
        let identity = *b"0123456789abcdef";
        let words = meta(&identity);
        let mut back = [0u8; 16];
        back[..8].copy_from_slice(&words[0].to_le_bytes());
        back[8..].copy_from_slice(&words[1].to_le_bytes());
        assert_eq!(back, identity);
        assert_ne!(meta(&identity), meta(b"fedcba9876543210"));
    }

    #[test]
    fn hex_parsing_is_strict_and_round_trips() {
        let identity = [0xab; 16];
        let text = to_hex(&identity);
        let longer = format!("{text}0");
        let upper = text.to_uppercase();
        assert_eq!(text, "ab".repeat(16));
        assert_eq!(hex16(&text), Some(identity));
        for bad in ["", "ab", &text[..31], longer.as_str(), upper.as_str()] {
            assert_eq!(hex16(bad), None, "{bad:?}");
        }
        assert_eq!(hex_bytes::<32>(&"0f".repeat(32)), Some([0x0f; 32]));
    }
}
