//! Every pipeline the title creates, kept on disk as the title described
//! it with the containers of its shaders, so that the next start can make
//! the host pipeline of each before the title creates it (`make::listed`).
//!
//! The title creates its whole set while it loads, the same in every run:
//! some 60,000 in its first seconds, before its menu (54,474 vertex and
//! pixel pipelines, its 2,682 compute, 2,829 with a mesh stage), and some
//! 23,500 after the start is pressed, about 23 s before its world's first
//! frame (21,984 of them with a mesh stage: the world's materials); tens
//! more in minutes of play. It never says which of
//! them a place in the world draws with: its own are precompiled, so it
//! creates every permutation and binds what it needs. Compiled anew the
//! second batch takes minutes (3.5 of them on 32 threads) and
//! the title gives it 23 seconds; with this list they are compiled while
//! the menu shows.
//!
//! A record is one creation: its shaders by stage and container hash, then
//! the subobjects of its stream that the graphics state reads
//! (`GraphicsState::read`), as the title passed them, with an input
//! layout's elements and names written out in place of its pointers. A
//! record replayed goes through the same reading as the title's call, so
//! the list outlives a change to how those subobjects are read, and a
//! change to the translator. A subobject type the reading newly takes is
//! not in the records written before: the runs after such a change list
//! those creations again, and the owner `.pak` is then to be deleted for a
//! run to write anew.
//!
//! The structures live in one VODKAPAK file, `<cache dir>/cache.pak`, read
//! and written through the VFS ([`cache_pak`]): one entry per creation
//! under its folded key (the full key in the entry's metadata, verified on
//! read), one per shader container under its BLAKE3 prefix (verified
//! again), the quad and drawn hints as one key set each, and an index of
//! the entries' order. The loose files of the earlier layout ([`FILE`],
//! [`SHADERS_FILE`], [`QUADS_FILE`], [`DRAWN_FILE`]) are imported on the
//! first open, a record at a time and never modified: a torn or rejected
//! record ends the reading exactly as it ended the save index.
//! Creating threads only put their record aside ([`note`]); whoever saves
//! ([`save`]: the blobs' writer, and the end) appends what the `.pak`
//! lacks; creations are told apart by the key a title pipeline has across
//! runs (`make::key_of`: the title's bytes can differ in their padding).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, Weak};

use larp_pipeline::VfsStore;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::core::PCSTR;

use super::Shader;
use super::cache_pak::{self, Kind, as_io};
use super::host::GraphicsState;

const FILE: &str = "created-pipelines.bin";
const TAG: &[u8; 8] = b"VICPSOS1";
/// The containers of the listed creations' shaders, each behind its length.
const SHADERS_FILE: &str = "created-shaders.bin";
const SHADERS_TAG: &[u8; 8] = b"VICPSHD1";
/// The keys of the pipelines a draw asked a quad mask variant of, a line each.
const QUADS_FILE: &str = "quad-pipelines.txt";
/// The keys of the pipelines actually drawn in earlier runs, a line each, so
/// the next launch preloads them into RAM during startup (`make::listed`).
const DRAWN_FILE: &str = "drawn-pipelines.txt";

/// The stages a record names, by their number in it.
const STAGES: [&str; 8] = ["vertex", "pixel", "domain", "hull", "geometry", "compute", "amplification", "mesh"];

/// The input layout's subobject type: the one whose data is pointers.
const INPUT_LAYOUT: u32 = 12;

/// One creation, taken down while the title's description is read.
pub(crate) struct Record {
    /// Per shader: its stage's number, then its container hash.
    shaders: Vec<u8>,
    count: u8,
    /// The subobjects of a stream, each as its type, its length and its
    /// data; `None` for a description that is no stream.
    state: Option<Vec<u8>>,
}

impl Record {
    pub(crate) fn new(stream: bool) -> Record {
        Record { shaders: Vec::new(), count: 0, state: stream.then(Vec::new) }
    }

    pub(crate) fn shader(&mut self, s: &Shader) {
        let (Some(stage), Ok(hash)) = (STAGES.iter().position(|&n| n == s.stage), u64::from_str_radix(&s.hash, 16))
        else {
            return;
        };
        self.shaders.push(stage as u8);
        self.shaders.extend_from_slice(&hash.to_le_bytes());
        self.count += 1;
    }

    /// Takes down a subobject the graphics state read.
    ///
    /// # Safety
    /// `at` points at a whole subobject of type `kind`, `size` bytes long.
    pub(crate) unsafe fn subobject(&mut self, kind: u32, at: *const u8, size: usize) {
        let Some(state) = &mut self.state else { return };
        let mut data = Vec::new();
        if kind == INPUT_LAYOUT {
            // SAFETY: an input layout's description lies at +8; its
            // elements and their names are the title's, alive for the call.
            unsafe {
                let layout = at.add(8).cast::<D3D12_INPUT_LAYOUT_DESC>().read_unaligned();
                if layout.pInputElementDescs.is_null() {
                    return;
                }
                let elements = std::slice::from_raw_parts(layout.pInputElementDescs, layout.NumElements as usize);
                data.extend_from_slice(&layout.NumElements.to_le_bytes());
                for e in elements {
                    let name = CStr::from_ptr(e.SemanticName.0.cast()).to_bytes();
                    data.extend_from_slice(&(name.len() as u32).to_le_bytes());
                    data.extend_from_slice(name);
                    for field in [
                        e.SemanticIndex,
                        e.Format.0 as u32,
                        e.InputSlot,
                        e.AlignedByteOffset,
                        e.InputSlotClass.0 as u32,
                        e.InstanceDataStepRate,
                    ] {
                        data.extend_from_slice(&field.to_le_bytes());
                    }
                }
            }
        } else {
            // SAFETY: the caller's subobject; its data begins at +4.
            data.extend_from_slice(unsafe { std::slice::from_raw_parts(at.add(4), size.saturating_sub(4)) });
        }
        state.extend_from_slice(&kind.to_le_bytes());
        state.extend_from_slice(&(data.len() as u32).to_le_bytes());
        state.extend_from_slice(&data);
    }

    fn body(&self) -> Vec<u8> {
        let mut body = vec![self.count];
        body.extend_from_slice(&self.shaders);
        body.push(u8::from(self.state.is_some()));
        body.extend_from_slice(self.state.as_deref().unwrap_or_default());
        body
    }
}

/// This run's creations: their keys and their shaders' hashes, and what
/// of them is not looked up in the files yet (records by key, containers
/// by hash); and the pipelines a draw asked a quad mask variant of.
#[derive(Default)]
struct Noted {
    keys: HashSet<String>,
    fresh: Vec<(String, Vec<u8>)>,
    shaders: HashSet<String>,
    // The shared shader already owns its immutable container until the end of the run.
    fresh_shaders: Vec<Arc<Shader>>,
    quads: HashSet<String>,
    fresh_quads: Vec<String>,
    drawn: HashSet<String>,
    fresh_drawn: Vec<String>,
}

static NOTED: Mutex<Option<Noted>> = Mutex::new(None);

/// The title created the pipeline with `key`, described by `record`, of
/// `shaders`: put aside for the next save, with the containers of its
/// shaders, if this run has not seen the key. Nothing is kept without a
/// cache folder.
pub(crate) fn note(key: &str, record: &Record, shaders: &[Arc<Shader>]) {
    if super::blobs::dir().is_none() {
        return;
    }
    let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    let noted = noted.get_or_insert_with(Noted::default);
    if noted.keys.insert(key.to_owned()) {
        noted.fresh.push((key.to_owned(), record.body()));
        for s in shaders {
            if noted.shaders.insert(s.hash.clone()) {
                noted.fresh_shaders.push(Arc::clone(s));
            }
        }
    }
}

/// A draw asked for the quad mask variant of the pipeline with `key`.
pub(crate) fn note_quad(key: &str) {
    if super::blobs::dir().is_none() {
        return;
    }
    let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    let noted = noted.get_or_insert_with(Noted::default);
    if noted.quads.insert(key.to_owned()) {
        noted.fresh_quads.push(key.to_owned());
    }
}

/// A draw actually bound the graphics pipeline with `key`, so future runs
/// preload its host PSO into RAM during startup.
pub(crate) fn note_drawn(key: &str) {
    if super::blobs::dir().is_none() {
        return;
    }
    let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    let noted = noted.get_or_insert_with(Noted::default);
    if noted.drawn.insert(key.to_owned()) {
        noted.fresh_drawn.push(key.to_owned());
    }
}

/// Whether anything waits for a save.
pub(crate) fn waiting() -> bool {
    NOTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|n| {
            !n.fresh.is_empty()
                || !n.fresh_shaders.is_empty()
                || !n.fresh_quads.is_empty()
                || !n.fresh_drawn.is_empty()
        })
}

/// The owner `.pak`'s entry names for the creation and shader indexes.
const CREATED_INDEX: &[u8] = b"created-pipelines";
const SHADER_INDEX: &[u8] = b"created-shaders";
/// Its entry names for the quad and drawn key sets.
const QUADS_SET: &[u8] = b"quad-pipelines";
const DRAWN_SET: &[u8] = b"drawn-pipelines";

/// How many entries an import queues before it flushes, bounding the
/// writer's pending payloads.
const IMPORT_CHECKPOINT: usize = 4096;

/// The files as the saves of this run know them: the keys of the list's
/// records, the hashes of the stored containers, the pipelines with a quad
/// mask variant or drawn, and the payloads of their indexes.
struct Disk {
    keys: HashSet<String>,
    created_index: Vec<u8>,
    shaders: HashSet<[u8; 16]>,
    shader_index: Vec<u8>,
    quads: HashSet<String>,
    quads_text: Vec<u8>,
    drawn: HashSet<String>,
    drawn_text: Vec<u8>,
}

static DISK: Mutex<Option<Disk>> = Mutex::new(None);

const IO_BUFFER: usize = 1024 * 1024;

/// The entry of `kind`/`identity` with `meta`; a read error is a miss, as a
/// missing file was.
fn entry(store: &VfsStore, kind: Kind, identity: &[u8], meta: [u64; 2]) -> Option<Vec<u8>> {
    match cache_pak::read(store, kind, identity, meta) {
        Ok(found) => found,
        Err(e) => {
            tracing::warn!(error = %e, "pipeline cache: an entry is not read");
            None
        }
    }
}

/// [`entry`] reusing `out`'s allocation across records.
fn entry_into(
    store: &VfsStore,
    kind: Kind,
    identity: &[u8],
    meta: [u64; 2],
    out: &mut Vec<u8>,
) -> bool {
    match cache_pak::read_into(store, kind, identity, meta, out) {
        Ok(found) => found,
        Err(e) => {
            tracing::warn!(error = %e, "pipeline cache: an entry is not read");
            out.clear();
            false
        }
    }
}

fn index_identities(payload: &[u8]) -> impl DoubleEndedIterator<Item = [u8; 16]> + '_ {
    payload.chunks_exact(16).map(|bytes| bytes.try_into().expect("sixteen bytes"))
}

fn index_keys(payload: &[u8]) -> HashSet<String> {
    index_identities(payload).map(|identity| cache_pak::to_hex(&identity)).collect()
}

/// The identities of `payload` in file order, keeping only the last record of
/// each: the newest record of a key wins, wherever it is.
fn last_records(payload: &[u8]) -> Vec<[u8; 16]> {
    let mut seen = HashSet::new();
    let mut kept = Vec::new();
    for identity in index_identities(payload).rev() {
        if seen.insert(identity) {
            kept.push(identity);
        }
    }
    kept.reverse();
    kept
}

fn load_disk(store: &VfsStore) -> io::Result<Disk> {
    let created_index = cache_pak::read(store, Kind::CreatedIndex, CREATED_INDEX, [0; 2])
        .map_err(as_io)?
        .unwrap_or_default();
    let shader_index =
        cache_pak::read(store, Kind::ShaderIndex, SHADER_INDEX, [0; 2]).map_err(as_io)?.unwrap_or_default();
    let quads_text = cache_pak::read(store, Kind::Quad, QUADS_SET, [0; 2]).map_err(as_io)?.unwrap_or_default();
    let drawn_text = cache_pak::read(store, Kind::Drawn, DRAWN_SET, [0; 2]).map_err(as_io)?.unwrap_or_default();
    Ok(Disk {
        keys: index_keys(&created_index),
        created_index,
        shaders: index_identities(&shader_index).collect(),
        shader_index,
        quads: read_key_lines(quads_text.as_slice()),
        quads_text,
        drawn: read_key_lines(drawn_text.as_slice()),
        drawn_text,
    })
}

/// What an import of one loose structure found.
#[derive(Default)]
struct Imported {
    /// Put in the `.pak` now.
    imported: u64,
    /// Already there (an earlier import or a write since).
    present: u64,
    /// Damaged records or lines, left alone.
    corrupt: u64,
    /// Not read, or the writer would not take them.
    failed: u64,
}

impl Imported {
    fn say(&self, structure: &str) {
        if self.imported + self.present + self.corrupt + self.failed == 0 {
            return;
        }
        tracing::info!(
            structure,
            imported = self.imported,
            already = self.present,
            corrupt = self.corrupt,
            failed = self.failed,
            "pipeline cache: the loose entries are imported into the owner .pak (the loose files stay)"
        );
    }
}

/// Imports the loose creation list, shader containers and quad/drawn hints
/// into the owner `.pak`, once per file state ([`cache_pak::marker_matches`]).
/// The loose files are only read: never modified, renamed or removed.
pub(super) fn import_legacy(store: &VfsStore) {
    let Some(dir) = super::blobs::dir() else { return };
    import_legacy_from(store, dir);
}

/// [`import_legacy`] for an explicit folder, as the tests drive it.
fn import_legacy_from(store: &VfsStore, dir: &Path) {
    // The writer's flush drops queued entries it finds published by
    // metadata alone: no other structure may write between a batch and its
    // flush (`cache_pak::lock`).
    let _commit = cache_pak::lock();
    import_created(store, dir);
    import_containers(store, dir);
    import_keys(store, &dir.join(QUADS_FILE), Kind::Quad, QUADS_SET);
    import_keys(store, &dir.join(DRAWN_FILE), Kind::Drawn, DRAWN_SET);
    // Persist the last entries and markers, and settle the queued copies.
    if let Err(e) = store.flush() {
        tracing::warn!(error = %e, "pipeline cache: the imported entries are not flushed");
    }
}

fn import_created(store: &VfsStore, dir: &Path) {
    let path = dir.join(FILE);
    let Some(stamp) = cache_pak::file_stamp(&path) else { return };
    if cache_pak::marker_matches(store, FILE.as_bytes(), stamp) {
        return;
    }
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "pipeline creations: the loose list is not read");
            return;
        }
    };
    let mut found = Imported::default();
    let mut index = entry(store, Kind::CreatedIndex, CREATED_INDEX, [0; 2]).unwrap_or_default();
    let mut present: HashSet<[u8; 16]> = index_identities(&index).collect();
    let mut added = Vec::new();
    let mut since_checkpoint = 0usize;
    let mut stopped = false;
    let read = read_records(BufReader::with_capacity(IO_BUFFER, file), TAG, |body| {
        let Some(key) = indexed_key(body) else {
            found.corrupt += 1;
            return false;
        };
        let Some(identity) = cache_pak::hex16(&key) else {
            found.corrupt += 1;
            return false;
        };
        let meta = cache_pak::meta(&identity);
        if present.contains(&identity) || cache_pak::occupied(store, Kind::Created, &identity, meta) {
            found.present += 1;
            return true;
        }
        match cache_pak::write(store, Kind::Created, &identity, meta, std::mem::take(body)) {
            Ok(()) => {
                found.imported += 1;
                present.insert(identity);
                added.extend_from_slice(&identity);
                since_checkpoint += 1;
                if since_checkpoint == IMPORT_CHECKPOINT {
                    since_checkpoint = 0;
                    if let Err(e) = store.flush() {
                        tracing::warn!(error = %e, "pipeline creations: the import is not written");
                        stopped = true;
                        return false;
                    }
                }
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "pipeline creations: an entry is not written");
                stopped = true;
                false
            }
        }
    });
    if let Err(e) = read {
        tracing::warn!(error = %e, path = %path.display(), "pipeline creations: the loose list is not read");
        return;
    }
    if !added.is_empty() {
        index.extend_from_slice(&added);
        if let Err(e) = cache_pak::write(store, Kind::CreatedIndex, CREATED_INDEX, [0; 2], index) {
            tracing::warn!(error = %e, "pipeline creations: the index is not written");
            return;
        }
    }
    // The reading stopped at a torn or rejected record, exactly as the save
    // index did; the marker keeps the next open from scanning it again.
    if !stopped && let Err(e) = cache_pak::set_marker(store, FILE.as_bytes(), stamp) {
        tracing::warn!(error = %e, "pipeline creations: the import marker is not written");
    }
    found.say(FILE);
}

fn import_containers(store: &VfsStore, dir: &Path) {
    let path = dir.join(SHADERS_FILE);
    let Some(stamp) = cache_pak::file_stamp(&path) else { return };
    if cache_pak::marker_matches(store, SHADERS_FILE.as_bytes(), stamp) {
        return;
    }
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "pipeline shaders: the loose list is not read");
            return;
        }
    };
    let mut found = Imported::default();
    let mut index = entry(store, Kind::ShaderIndex, SHADER_INDEX, [0; 2]).unwrap_or_default();
    let mut present: HashSet<[u8; 16]> = index_identities(&index).collect();
    let mut added = Vec::new();
    let mut since_checkpoint = 0usize;
    let mut stopped = false;
    let read = read_records(BufReader::with_capacity(IO_BUFFER, file), SHADERS_TAG, |body| {
        let identity = shader_identity(body);
        let meta = cache_pak::meta(&identity);
        if present.contains(&identity) || cache_pak::occupied(store, Kind::Shader, &identity, meta) {
            found.present += 1;
            return true;
        }
        match cache_pak::write(store, Kind::Shader, &identity, meta, std::mem::take(body)) {
            Ok(()) => {
                found.imported += 1;
                present.insert(identity);
                added.extend_from_slice(&identity);
                since_checkpoint += 1;
                if since_checkpoint == IMPORT_CHECKPOINT {
                    since_checkpoint = 0;
                    if let Err(e) = store.flush() {
                        tracing::warn!(error = %e, "pipeline shaders: the import is not written");
                        stopped = true;
                        return false;
                    }
                }
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "pipeline shaders: an entry is not written");
                stopped = true;
                false
            }
        }
    });
    if let Err(e) = read {
        tracing::warn!(error = %e, path = %path.display(), "pipeline shaders: the loose list is not read");
        return;
    }
    if !added.is_empty() {
        index.extend_from_slice(&added);
        if let Err(e) = cache_pak::write(store, Kind::ShaderIndex, SHADER_INDEX, [0; 2], index) {
            tracing::warn!(error = %e, "pipeline shaders: the index is not written");
            return;
        }
    }
    if !stopped && let Err(e) = cache_pak::set_marker(store, SHADERS_FILE.as_bytes(), stamp) {
        tracing::warn!(error = %e, "pipeline shaders: the import marker is not written");
    }
    found.say(SHADERS_FILE);
}

fn import_keys(store: &VfsStore, path: &Path, kind: Kind, identity: &[u8]) {
    let Ok(file) = std::fs::File::open(path) else { return };
    let (keys, skipped) = read_key_lines_counted(BufReader::with_capacity(IO_BUFFER, file));
    if skipped > 0 {
        tracing::info!(
            skipped,
            path = %path.display(),
            "pipeline cache: lines that are not a 32-hex key are skipped"
        );
    }
    if keys.is_empty() {
        return;
    }
    let text = entry(store, kind, identity, [0; 2]).unwrap_or_default();
    let mut present = read_key_lines(text.as_slice());
    let before = present.len();
    present.extend(keys);
    if present.len() == before {
        return;
    }
    let mut sorted: Vec<_> = present.into_iter().collect();
    sorted.sort_unstable();
    let text = text_with_keys(Vec::new(), &sorted);
    if let Err(e) = cache_pak::write(store, kind, identity, [0; 2], text) {
        tracing::warn!(error = %e, path = %path.display(), "pipeline cache: the key list is not written");
    }
}


/// The save index leaves the record buffer in place for the next read.
#[cfg(test)]
fn index_records(
    input: impl Read,
    tag: &[u8; 8],
    key: fn(&[u8]) -> Option<String>,
) -> io::Result<(HashSet<String>, u64)> {
    let mut keys = HashSet::new();
    let whole = read_records(input, tag, |body| {
        let Some(key) = key(body) else { return false };
        keys.insert(key);
        true
    })?;
    Ok((keys, whole))
}

/// Only a short read ending in Ok(0) is a torn tail. Propagate actual
/// errors (even UnexpectedEof) so a failed save scan cannot truncate the file.
fn read_field(input: &mut impl Read, mut field: &mut [u8]) -> io::Result<bool> {
    while !field.is_empty() {
        match input.read(field) {
            Ok(0) => return Ok(false),
            Ok(n) => field = &mut field[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// Stop before the first incomplete or rejected record. Both indexes need
/// only one copy of consecutive empty records, but every length counts.
fn read_records(
    mut input: impl Read,
    tag: &[u8; 8],
    mut accept: impl FnMut(&mut Vec<u8>) -> bool,
) -> io::Result<u64> {
    let mut header = [0; 8];
    if !read_field(&mut input, &mut header)? || &header != tag {
        return Ok(0);
    }
    let mut whole = tag.len() as u64;
    let mut body = Vec::new();
    let mut previous_empty = false;
    let mut len = [0; 4];
    while read_field(&mut input, &mut len)? {
        let len = u32::from_le_bytes(len) as usize;
        if len == 0 && previous_empty {
            whole += 4;
            continue;
        }
        previous_empty = len == 0;
        body.clear();
        // A torn length can claim up to 4 GiB. Grow large records only as
        // bytes arrive, reserving a complete buffer only for small records.
        if body.capacity() == 0 && len <= IO_BUFFER {
            body.try_reserve_exact(len).map_err(io::Error::other)?;
        }
        if input.by_ref().take(len as u64).read_to_end(&mut body)? != len || !accept(&mut body) {
            break;
        }
        whole += 4 + len as u64;
    }
    Ok(whole)
}

fn read_keys(path: &Path) -> HashSet<String> {
    let Ok(file) = std::fs::File::open(path) else { return HashSet::new() };
    read_key_lines(BufReader::new(file))
}

// Adapted from hodenbaer #1521 (dd6bfd84), following HailLucifer666 #1090.
fn read_key_lines(reader: impl BufRead) -> HashSet<String> {
    read_key_lines_counted(reader).0
}

/// [`read_key_lines`], with how many lines were not a 32-hex-digit key.
fn read_key_lines_counted(mut reader: impl BufRead) -> (HashSet<String>, u64) {
    // Both files contain the 32 lowercase hex digits of key_of or quad_key.
    // A corrupt line must neither end the scan at an invalid UTF-8 byte nor
    // grow the line buffer indefinitely. Accept LF, CRLF and a whole final
    // key without a terminator. Stop on a real read error.
    const MAX_LINE: usize = 32 + 2 + 1; // key, CRLF, and one byte to detect an overlong line
    let mut keys = HashSet::new();
    let mut skipped = 0u64;
    let mut buf = Vec::with_capacity(MAX_LINE);
    loop {
        buf.clear();
        match (&mut reader).take(MAX_LINE as u64).read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(MAX_LINE) => {
                skipped += 1;
                if !buf.ends_with(b"\n") && reader.skip_until(b'\n').is_err() {
                    break;
                }
                continue;
            }
            Ok(_) => {}
        }
        let line = buf.strip_suffix(b"\r\n").or_else(|| buf.strip_suffix(b"\n")).unwrap_or(&buf);
        if line.len() == 32 && line.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            let key = std::str::from_utf8(line).expect("ASCII hex");
            if !keys.contains(key) {
                keys.insert(key.to_owned());
            }
        } else {
            skipped += 1;
        }
    }
    (keys, skipped)
}

/// The 16-byte identity of a shader container: the first 16 bytes of its
/// BLAKE3, held by the shader index and the entry's metadata.
fn shader_identity(container: &[u8]) -> [u8; 16] {
    blake3::hash(container).as_bytes()[..16].try_into().expect("sixteen bytes")
}

fn text_with_keys(mut text: Vec<u8>, keys: &[String]) -> Vec<u8> {
    for key in keys {
        text.extend_from_slice(key.as_bytes());
        text.push(b'\n');
    }
    text
}

/// Appends what was put aside and the `.pak` lacks: the containers first,
/// so that the list names no shader the store has not. How many creations it
/// wrote and how many the list holds then; `None` with no cache folder, an
/// owner `.pak` another instance holds, or nothing put aside. What a failed
/// write leaves unwritten is put aside again.
pub(crate) fn save() -> Option<std::io::Result<(usize, usize)>> {
    let store = super::cache_pak::store()?;
    // Held over the writes: one save at a time.
    let mut disk = DISK.lock().unwrap_or_else(|e| e.into_inner());
    let disk = match disk.as_mut() {
        Some(disk) => disk,
        None if !waiting() => return None,
        // A metadata checkpoint can beat the first blob writer, and some
        // drivers never return a blob. The history needs its own directory.
        None => match load_disk(store) {
            Ok(index) => disk.insert(index),
            Err(e) => return Some(Err(e)),
        },
    };
    let (fresh, fresh_shaders, fresh_quads, fresh_drawn) = {
        let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
        let noted = noted.as_mut()?;
        (
            std::mem::take(&mut noted.fresh),
            std::mem::take(&mut noted.fresh_shaders),
            std::mem::take(&mut noted.fresh_quads),
            std::mem::take(&mut noted.fresh_drawn),
        )
    };
    if fresh.is_empty() && fresh_shaders.is_empty() && fresh_quads.is_empty() && fresh_drawn.is_empty() {
        return None;
    }
    let new_shaders: Vec<_> =
        fresh_shaders.into_iter().filter(|s| !disk.shaders.contains(&shader_identity(&s.container))).collect();
    let new: Vec<_> = fresh.into_iter().filter(|(key, _)| !disk.keys.contains(key)).collect();
    let new_quads: Vec<_> = fresh_quads.into_iter().filter(|key| !disk.quads.contains(key)).collect();
    let new_drawn: Vec<_> = fresh_drawn.into_iter().filter(|key| !disk.drawn.contains(key)).collect();
    let put_back = |new_shaders: Vec<Arc<Shader>>,
                    new: Vec<(String, Vec<u8>)>,
                    new_quads: Vec<String>,
                    new_drawn: Vec<String>| {
        if let Some(noted) = NOTED.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            noted.fresh_shaders.extend(new_shaders);
            noted.fresh.extend(new);
            noted.fresh_quads.extend(new_quads);
            noted.fresh_drawn.extend(new_drawn);
        }
    };
    // The writer's flush drops queued entries it finds published by
    // metadata alone: no other structure may write between a batch and its
    // flush (`cache_pak::lock`).
    let _commit = super::cache_pak::lock();
    if !new_shaders.is_empty() {
        let mut index = disk.shader_index.clone();
        let mut failed = None;
        for shader in &new_shaders {
            let identity = shader_identity(&shader.container);
            let meta = cache_pak::meta(&identity);
            match cache_pak::write(store, Kind::Shader, &identity, meta, shader.container.clone()) {
                Ok(()) => index.extend_from_slice(&identity),
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        if failed.is_none()
            && let Err(e) = cache_pak::write(store, Kind::ShaderIndex, SHADER_INDEX, [0; 2], index.clone())
        {
            failed = Some(e);
        }
        if let Some(e) = failed {
            put_back(new_shaders, new, new_quads, new_drawn);
            return Some(Err(as_io(e)));
        }
        disk.shader_index = index;
        disk.shaders.extend(new_shaders.iter().map(|shader| shader_identity(&shader.container)));
    }
    let count = new.len();
    if !new.is_empty() {
        let mut index = disk.created_index.clone();
        let mut failed = None;
        for (key, body) in &new {
            let Some(identity) = cache_pak::hex16(key) else { continue };
            let meta = cache_pak::meta(&identity);
            match cache_pak::write(store, Kind::Created, &identity, meta, body.clone()) {
                Ok(()) => index.extend_from_slice(&identity),
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        if failed.is_none()
            && let Err(e) = cache_pak::write(store, Kind::CreatedIndex, CREATED_INDEX, [0; 2], index.clone())
        {
            failed = Some(e);
        }
        if let Some(e) = failed {
            put_back(Vec::new(), new, new_quads, new_drawn);
            return Some(Err(as_io(e)));
        }
        disk.created_index = index;
        disk.keys.extend(new.into_iter().map(|(key, _)| key));
    }
    if !new_quads.is_empty() {
        let text = text_with_keys(disk.quads_text.clone(), &new_quads);
        match cache_pak::write(store, Kind::Quad, QUADS_SET, [0; 2], text.clone()) {
            Ok(()) => {
                disk.quads_text = text;
                disk.quads.extend(new_quads);
            }
            Err(e) => {
                put_back(Vec::new(), Vec::new(), new_quads, new_drawn);
                return Some(Err(as_io(e)));
            }
        }
    }
    if !new_drawn.is_empty() {
        let text = text_with_keys(disk.drawn_text.clone(), &new_drawn);
        match cache_pak::write(store, Kind::Drawn, DRAWN_SET, [0; 2], text.clone()) {
            Ok(()) => {
                disk.drawn_text = text;
                disk.drawn.extend(new_drawn);
            }
            Err(e) => {
                put_back(Vec::new(), Vec::new(), Vec::new(), new_drawn);
                return Some(Err(as_io(e)));
            }
        }
    }
    if let Err(e) = store.flush() {
        return Some(Err(as_io(e)));
    }
    Some(Ok((count, disk.keys.len())))
}

// Bound both the payload and the number of records awaiting hashing.
// Duplicate containers can be released between batches, even in a long file.
const BATCH_BYTES: usize = 16 * IO_BUFFER;
const BATCH_RECORDS: usize = 4096;

fn parse_shaders(
    input: impl Read,
    needed: Option<&HashSet<&str>>,
) -> io::Result<(HashMap<String, StoredShader>, u64)> {
    let mut stored = HashMap::new();
    let mut batch = Vec::new();
    let mut bytes = 0;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    let whole = read_records(input, SHADERS_TAG, |body| {
        // Do not pin spare capacity from incremental growth in a shared shader.
        body.shrink_to_fit();
        bytes += body.len();
        batch.push(std::mem::take(body));
        if batch.len() == BATCH_RECORDS || bytes >= BATCH_BYTES {
            index_shader_batch(&mut stored, &mut batch, bytes, threads, needed);
            bytes = 0;
        }
        true
    })?;
    index_shader_batch(&mut stored, &mut batch, bytes, threads, needed);
    Ok((stored, whole))
}

/// Hash large batches in parallel, then insert in file order. A repeated
/// short key must always select the last complete record, even across batches.
fn index_shader_batch(
    stored: &mut HashMap<String, StoredShader>,
    batch: &mut Vec<Vec<u8>>,
    bytes: usize,
    max_threads: usize,
    needed: Option<&HashSet<&str>>,
) {
    let mut insert = |hash: blake3::Hash, container| {
        let hex = hash.to_hex();
        let key = &hex[..16];
        if needed.is_none_or(|keys| keys.contains(key)) {
            stored.insert(key.to_owned(), StoredShader::Bytes(hash, container));
        }
    };
    let threads = max_threads.min(batch.len() / 64);
    if threads <= 1 || bytes < 256 * 1024 {
        for container in batch.drain(..) {
            insert(blake3::hash(&container), container);
        }
        return;
    }

    let chunk_size = (batch.len() / (threads * 4)).clamp(16, 256);
    let mut hashes: Vec<Vec<blake3::Hash>> = vec![Vec::new(); batch.len().div_ceil(chunk_size)];
    let work = Mutex::new(batch.chunks(chunk_size).zip(&mut hashes));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let Some((chunk, output)) = work.lock().unwrap_or_else(|e| e.into_inner()).next() else {
                    break;
                };
                output.extend(chunk.iter().map(|container| blake3::hash(container)));
            });
        }
    });
    for (container, hash) in batch.drain(..).zip(hashes.into_iter().flatten()) {
        insert(hash, container);
    }
}

/// A listed shader may be used by thousands of pipelines. The listing thread
/// hands over its bytes once and caches the shared shader for this replay.
/// The short key identifies a record in this file. The shared table still
/// compares full content hashes with shaders supplied by the title.
pub(crate) enum StoredShader {
    Bytes(blake3::Hash, Vec<u8>),
    Shared(Arc<Shader>),
}

impl StoredShader {
    pub(crate) fn resolve(&mut self, stage: &'static str) -> Arc<Shader> {
        match self {
            Self::Shared(shader) => Arc::clone(shader),
            Self::Bytes(hash, bytes) => {
                let shader = super::shared_shader(stage, *hash, Cow::Owned(std::mem::take(bytes)));
                *self = Self::Shared(Arc::clone(&shader));
                shader
            }
        }
    }
}

/// The container of every shader a listed creation names, by its hash as
/// logged; empty with no cache folder or no file.
pub(crate) fn containers() -> HashMap<String, StoredShader> {
    load_containers(None)
}

/// Keep only requested containers between batches. Later records can
/// replace an earlier short hash, so a nonempty request scans to the end.
pub(crate) fn selected_containers(needed: &HashSet<&str>) -> HashMap<String, StoredShader> {
    if needed.is_empty() {
        return HashMap::new();
    }
    load_containers(Some(needed))
}

fn load_containers(needed: Option<&HashSet<&str>>) -> HashMap<String, StoredShader> {
    if let Some(store) = super::cache_pak::store() {
        return load_containers_pak(store, needed);
    }
    let Some(dir) = super::blobs::dir() else { return HashMap::new() };
    let Ok(file) = std::fs::File::open(dir.join(SHADERS_FILE)) else { return HashMap::new() };
    parse_shaders(BufReader::with_capacity(IO_BUFFER, file), needed).unwrap_or_default().0
}

/// Encodes `identity[..8]` into 16 lower-case ASCII hex digits on the stack,
/// matching `&blake3::hash(&container).to_hex()[..16]`.
fn short_hex_of_identity(identity: &[u8; 16]) -> [u8; 16] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = [0u8; 16];
    for (i, &b) in identity[..8].iter().enumerate() {
        out[i * 2] = HEX[usize::from(b >> 4)];
        out[i * 2 + 1] = HEX[usize::from(b & 0x0f)];
    }
    out
}

/// The containers the owner `.pak`'s shader index names, in bounded
/// batches: a container is verified against the identity that named it
/// before it is kept.
fn load_containers_pak(store: &VfsStore, needed: Option<&HashSet<&str>>) -> HashMap<String, StoredShader> {
    let Some(index) = entry(store, Kind::ShaderIndex, SHADER_INDEX, [0; 2]) else { return HashMap::new() };
    let mut stored = HashMap::new();
    let mut batch = Vec::new();
    let mut bytes = 0;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    for identity in index_identities(&index) {
        if let Some(keys) = needed {
            let hex = short_hex_of_identity(&identity);
            let short_key = std::str::from_utf8(&hex).expect("ASCII hex");
            if !keys.contains(short_key) {
                continue;
            }
        }
        let Some(container) = entry(store, Kind::Shader, &identity, cache_pak::meta(&identity)) else { continue };
        bytes += container.len();
        batch.push((identity, container));
        if batch.len() == BATCH_RECORDS || bytes >= BATCH_BYTES {
            index_stored_batch(&mut stored, &mut batch, bytes, threads, needed);
            bytes = 0;
        }
    }
    index_stored_batch(&mut stored, &mut batch, bytes, threads, needed);
    stored
}

/// Keeps the verified containers of a batch: a later record of a key wins,
/// and only requested ones are kept when a filter is given. Large batches
/// hash in parallel like [`index_shader_batch`], then insert in index order.
fn index_stored_batch(
    stored: &mut HashMap<String, StoredShader>,
    batch: &mut Vec<([u8; 16], Vec<u8>)>,
    bytes: usize,
    max_threads: usize,
    needed: Option<&HashSet<&str>>,
) {
    let mut insert = |identity: [u8; 16], hash: blake3::Hash, container: Vec<u8>| {
        if hash.as_bytes()[..16] != identity[..] {
            // The index named another container under this fold: a miss.
            return;
        }
        let hex = hash.to_hex();
        let key = &hex[..16];
        if needed.is_none_or(|keys| keys.contains(key)) {
            stored.insert(key.to_owned(), StoredShader::Bytes(hash, container));
        }
    };
    let threads = max_threads.min(batch.len() / 64);
    if batch.len() < 128 || threads <= 1 || bytes < 256 * 1024 {
        for (identity, container) in batch.drain(..) {
            insert(identity, blake3::hash(&container), container);
        }
        return;
    }

    let chunk_size = (batch.len() / (threads * 4)).clamp(16, 256);
    let mut hashes: Vec<Vec<blake3::Hash>> = vec![Vec::new(); batch.len().div_ceil(chunk_size)];
    let work = Mutex::new(batch.chunks(chunk_size).zip(&mut hashes));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let Some((chunk, output)) = work.lock().unwrap_or_else(|e| e.into_inner()).next() else {
                    break;
                };
                output.extend(chunk.iter().map(|(_, container)| blake3::hash(container)));
            });
        }
    });
    for ((identity, container), hash) in batch.drain(..).zip(hashes.into_iter().flatten()) {
        insert(identity, hash, container);
    }
}

#[cfg(test)]
mod replay_tests {
    use super::*;

    fn push(file: &mut Vec<u8>, bytes: &[u8]) {
        file.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        file.extend_from_slice(bytes);
    }

    fn container<'a>(stored: &'a HashMap<String, StoredShader>, bytes: &[u8]) -> &'a [u8] {
        let hash = blake3::hash(bytes);
        let StoredShader::Bytes(full, body) = &stored[&hash.to_hex()[..16]] else {
            panic!("replay should resolve shaders lazily");
        };
        assert_eq!(*full, hash);
        assert_eq!(body, bytes);
        body
    }

    #[test]
    fn replay_stops_at_every_torn_header_length_and_body() {
        let mut file = SHADERS_TAG.to_vec();
        let mut ends = vec![file.len()];
        let records = [b"first".as_slice(), b"", b"second", b"first"];
        for bytes in records {
            push(&mut file, bytes);
            ends.push(file.len());
        }
        for end in 0..=file.len() {
            let (stored, whole) = parse_shaders(&file[..end], None).unwrap();
            let complete = ends.partition_point(|&size| size <= end);
            assert_eq!(whole, ends[..complete].last().copied().unwrap_or(0) as u64);
            let bodies = &records[..complete.saturating_sub(1)];
            assert_eq!(stored.len(), bodies.len().min(3));
            for bytes in bodies {
                container(&stored, bytes);
            }
        }
        file[0] ^= 1;
        let (stored, whole) = parse_shaders(file.as_slice(), None).unwrap();
        assert!(stored.is_empty());
        assert_eq!(whole, 0);
    }

    #[test]
    fn selected_replay_keeps_only_requested_complete_containers() {
        assert!(selected_containers(&HashSet::new()).is_empty());
        let mut file = SHADERS_TAG.to_vec();
        push(&mut file, b"unused");
        push(&mut file, b"wanted");
        let complete = file.len();
        push(&mut file, b"last");
        let wanted = blake3::hash(b"wanted").to_hex();
        let last = blake3::hash(b"last").to_hex();
        let absent = blake3::hash(b"absent").to_hex();
        let needed = HashSet::from([&wanted[..16], &last[..16], &absent[..16]]);
        for end in 0..=file.len() {
            let (selected, whole) = parse_shaders(&file[..end], Some(&needed)).unwrap();
            let (_, unfiltered_whole) = parse_shaders(&file[..end], None).unwrap();
            assert_eq!(whole, unfiltered_whole);
            assert_eq!(selected.len(), usize::from(end >= complete) + usize::from(end == file.len()));
            if end >= complete {
                container(&selected, b"wanted");
            }
            if end == file.len() {
                container(&selected, b"last");
            }
        }
    }

    #[test]
    fn empty_runs_count_every_length_and_keep_their_place_in_file_order() {
        let mut file = SHADERS_TAG.to_vec();
        file.resize(file.len() + 4 * 65536, 0);
        push(&mut file, b"middle");
        push(&mut file, b"");
        push(&mut file, b"");
        let end = file.len();
        file.extend_from_slice(&[0; 3]);

        let mut seen = Vec::new();
        let whole = read_records(file.as_slice(), SHADERS_TAG, |body| {
            seen.push(std::mem::take(body));
            true
        })
        .unwrap();
        assert_eq!(whole, end as u64);
        assert_eq!(seen, [b"".as_slice(), b"middle", b""]);
        let (stored, whole) = parse_shaders(file.as_slice(), None).unwrap();
        assert_eq!(whole, end as u64);
        assert_eq!(stored.len(), 2);
        container(&stored, b"");
        container(&stored, b"middle");

        // An empty pipeline is invalid. Do not skip ahead to a later valid record.
        let mut pipelines = TAG.to_vec();
        push(&mut pipelines, b"");
        push(&mut pipelines, &Record::new(false).body());
        let (keys, saved) = index_records(pipelines.as_slice(), TAG, indexed_key).unwrap();
        assert!(keys.is_empty());
        assert_eq!(saved, TAG.len() as u64);
    }

    #[test]
    fn large_records_cross_buffers_and_read_errors_discard_partial_results() {
        struct Failed(io::ErrorKind);
        impl Read for Failed {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(self.0.into())
            }
        }

        let mut file = SHADERS_TAG.to_vec();
        for _ in 0..BATCH_RECORDS {
            push(&mut file, b"previous");
        }
        let previous = file.len();
        let bytes = vec![42; IO_BUFFER + 3];
        push(&mut file, &bytes);
        let (stored, whole) = parse_shaders(BufReader::with_capacity(31, file.as_slice()), None).unwrap();
        assert_eq!(whole, file.len() as u64);
        assert_eq!(stored.len(), 2);
        container(&stored, b"previous");
        container(&stored, &bytes);
        let hash = blake3::hash(b"previous").to_hex();
        let needed = HashSet::from([&hash[..16]]);
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::UnexpectedEof] {
            for end in [3, previous + 1, file.len() - 1, file.len()] {
                for filter in [None, Some(&needed)] {
                    let error = parse_shaders(file[..end].chain(Failed(kind)), filter).err().unwrap();
                    assert_eq!(error.kind(), kind);
                }
            }
        }
    }

    #[test]
    fn parallel_hashes_keep_the_last_buffer_for_each_key_across_batches() {
        let hash = blake3::hash(&[0; 2048]).to_hex();
        let needed = HashSet::from([&hash[..16]]);
        for (filter, count) in [(None, 128), (Some(&needed), 1)] {
            let mut stored = HashMap::new();
            for _ in 0..2 {
                let mut batch: Vec<_> = (0..257).map(|i| vec![(i % 128) as u8; 2048]).collect();
                // Equal bytes have equal hashes. Track allocations to tell which copy won.
                let last = batch.last().unwrap().as_ptr();
                index_shader_batch(&mut stored, &mut batch, 257 * 2048, 4, filter);
                assert!(batch.is_empty());
                assert_eq!(stored.len(), count);
                assert_eq!(container(&stored, &[0; 2048]).as_ptr(), last);
                for i in 1..count {
                    container(&stored, &[i as u8; 2048]);
                }
            }
        }
    }

    #[test]
    fn replay_hands_off_the_container_once_and_shares_the_result() {
        let bytes = b"stored vertex shader for replay".to_vec();
        let ptr = bytes.as_ptr();
        let mut stored = StoredShader::Bytes(blake3::hash(&bytes), bytes);

        let first = stored.resolve("vertex");
        assert_eq!(first.container.as_ptr(), ptr);
        assert!(matches!(&stored, StoredShader::Shared(shader) if Arc::ptr_eq(shader, &first)));
        let again = stored.resolve("pixel");
        assert!(Arc::ptr_eq(&again, &first));
        assert_eq!(again.stage, "vertex");

        let live = super::super::shader("vertex", b"stored vertex shader for replay");
        assert!(Arc::ptr_eq(&live, &first));
    }

    #[test]
    fn replay_reuses_a_title_shader_and_discards_the_duplicate_bytes() {
        let mut bytes = b"shader already supplied by title".to_vec();
        let live = super::super::shader("pixel", &bytes);
        let mut stored = StoredShader::Bytes(blake3::hash(&bytes), bytes.clone());
        bytes.fill(0);

        let replayed = stored.resolve("compute");
        assert_eq!(replayed.stage, "pixel");
        assert!(Arc::ptr_eq(&live, &replayed));
        assert_eq!(replayed.container, b"shader already supplied by title");
        assert!(matches!(stored, StoredShader::Shared(_)));
    }
}

/// The keys of the pipelines a draw of some run asked a quad mask variant
/// of.
pub(crate) fn quads() -> HashSet<String> {
    read_list(Kind::Quad, QUADS_SET, QUADS_FILE)
}

/// The keys of the graphics pipelines actually drawn in earlier runs.
pub(crate) fn drawn() -> HashSet<String> {
    read_list(Kind::Drawn, DRAWN_SET, DRAWN_FILE)
}

/// One key set from the owner `.pak`, or the loose list when it is not open.
fn read_list(kind: Kind, identity: &[u8], file: &str) -> HashSet<String> {
    read_list_in(super::cache_pak::store(), kind, identity, file)
}

fn read_list_in(store: Option<&VfsStore>, kind: Kind, identity: &[u8], file: &str) -> HashSet<String> {
    if let Some(store) = store {
        return entry(store, kind, identity, [0; 2])
            .map(|text| read_key_lines(text.as_slice()))
            .unwrap_or_default();
    }
    let Some(dir) = super::blobs::dir() else { return HashSet::new() };
    read_keys(&dir.join(file))
}

type Shaders = Vec<(&'static str, String)>;

/// One creation read back from the file.
pub(crate) struct Listed {
    /// Stage and container hash, as `Shader` has them.
    pub(crate) shaders: Shaders,
    /// Validated subobjects in file order. An empty stream is distinct from no stream.
    state: Option<Rc<Stream>>,
}

#[cfg(test)]
pub(super) fn replay_record(record: &Record) -> Listed {
    listed(&record.body(), &mut HashMap::new()).unwrap()
}

/// Adapted from @frizzynero's Whiskey v0.1.1. A previous draw predicts
/// alternate state only for the *entire* ordered set of graphics stages.
/// Collect families before selecting so a late draw can seed an earlier
/// creation. Borrow the names and return only bounded, distinct PSO keys.
pub(super) fn sibling_keys(list: &[Listed], drawn: &HashSet<String>, limit: usize) -> HashSet<String> {
    if limit == 0 || drawn.is_empty() {
        return HashSet::new();
    }
    let families: HashSet<_> = list.iter()
        .filter(|r| r.shaders.iter().any(|(stage, _)| *stage == "pixel") && drawn.contains(&r.key()))
        .map(|r| r.shaders.as_slice())
        .collect();
    let mut keys = HashSet::new();
    for record in list {
        if families.contains(record.shaders.as_slice()) {
            let key = record.key();
            if !drawn.contains(&key) && keys.insert(key) && keys.len() == limit {
                break;
            }
        }
    }
    keys
}

/// The reader shares byte-identical streams within one file. A pending
/// pipeline keeps the decoded state alive. The index only needs a weak
/// reference so a key lookup alone never pins a full description.
struct Stream {
    bytes: Box<[u8]>,
    decoded: std::cell::RefCell<Weak<GraphicsState>>,
}

impl Stream {
    fn new(bytes: &[u8]) -> Rc<Self> {
        Rc::new(Self { bytes: Box::from(bytes), decoded: Default::default() })
    }

    fn decode(bytes: &[u8]) -> Option<GraphicsState> {
        let mut at = Reader(bytes);
        let mut graphics = GraphicsState::default();
        while !at.0.is_empty() {
            let (kind, data) = at.subobject()?;
            if kind == INPUT_LAYOUT {
                let Some((names, elements)) = input_layout(data) else { continue };
                let layout =
                    D3D12_INPUT_LAYOUT_DESC { pInputElementDescs: elements.as_ptr(), NumElements: elements.len() as u32 };
                let mut subobject = [0u64; 3];
                subobject[0] = u64::from(kind);
                // SAFETY: the layout fits at +8 of the 24 bytes; the state
                // copies the elements and their names (`names` and
                // `elements` live until after the call).
                unsafe {
                    subobject.as_mut_ptr().cast::<u8>().add(8).cast::<D3D12_INPUT_LAYOUT_DESC>().write_unaligned(layout);
                    graphics.read(kind, subobject.as_ptr().cast());
                }
                drop(names);
            } else {
                // The type, then the data as the title had it at +4; the
                // room of the largest subobject, so a short record reads
                // zeros.
                let mut subobject = [0u8; 4 + 336];
                subobject[..4].copy_from_slice(&kind.to_le_bytes());
                let len = data.len().min(336);
                subobject[4..4 + len].copy_from_slice(&data[..len]);
                // SAFETY: a whole subobject of any type the state reads.
                unsafe { graphics.read(kind, subobject.as_ptr()) };
            }
        }
        Some(graphics)
    }
}

impl Listed {
    pub(crate) fn graphics(&self) -> Option<Arc<GraphicsState>> {
        let stream = self.state.as_ref()?;
        if let Some(state) = stream.decoded.borrow().upgrade() {
            return Some(state);
        }
        let state = Arc::new(Stream::decode(&stream.bytes)?);
        if Rc::strong_count(stream) > 1 {
            stream.decoded.replace(Arc::downgrade(&state));
        }
        Some(state)
    }

    /// The key the title pipeline has across runs (`make::key_of`).
    pub(crate) fn key(&self) -> String {
        // Decode by value so key-only scans leave no Arc allocations behind.
        let graphics = self.state.as_ref().and_then(|stream| Stream::decode(&stream.bytes));
        record_key(&self.shaders, graphics.as_ref())
    }
}

/// An input layout's names and elements from a record's data.
fn input_layout(data: &[u8]) -> Option<(Vec<CString>, Vec<D3D12_INPUT_ELEMENT_DESC>)> {
    let mut at = Reader(data);
    let count = at.u32()?;
    let mut names = Vec::new();
    let mut fields = Vec::new();
    for _ in 0..count {
        let len = at.u32()? as usize;
        names.push(CString::new(at.bytes(len)?).ok()?);
        fields.push([at.u32()?, at.u32()?, at.u32()?, at.u32()?, at.u32()?, at.u32()?]);
    }
    let elements = names
        .iter()
        .zip(fields)
        .map(|(name, f)| D3D12_INPUT_ELEMENT_DESC {
            SemanticName: PCSTR(name.as_ptr().cast()),
            SemanticIndex: f[0],
            Format: DXGI_FORMAT(f[1] as i32),
            InputSlot: f[2],
            AlignedByteOffset: f[3],
            InputSlotClass: D3D12_INPUT_CLASSIFICATION(f[4] as i32),
            InstanceDataStepRate: f[5],
        })
        .collect();
    Some((names, elements))
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(taken)
    }

    fn subobject(&mut self) -> Option<(u32, &'a [u8])> {
        let kind = self.u32()?;
        let len = self.u32()?;
        Some((kind, self.bytes(len as usize)?))
    }

    fn u8(&mut self) -> Option<u8> {
        self.bytes(1).map(|b| b[0])
    }

    fn u32(&mut self) -> Option<u32> {
        self.bytes(4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.bytes(8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes)
    }
}

/// Both readers use the same header. The remaining bytes belong to the stream.
fn header(body: &[u8]) -> Option<(Shaders, Option<&[u8]>)> {
    let mut at = Reader(body);
    let count = at.u8()?;
    let mut shaders = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let stage = *STAGES.get(usize::from(at.u8()?))?;
        shaders.push((stage, format!("{:016x}", at.u64()?)));
    }
    Some((shaders, (at.u8()? != 0).then_some(at.0)))
}

fn record_key(shaders: &[(&str, String)], graphics: Option<&GraphicsState>) -> String {
    super::make::key_of(shaders.iter().map(|(stage, hash)| (*stage, hash.as_str())), graphics)
}

/// The save index reuses the record buffer. Decode directly from that borrow.
fn indexed_key(body: &[u8]) -> Option<String> {
    let (shaders, bytes) = header(body)?;
    let graphics = match bytes {
        Some(bytes) => Some(Stream::decode(bytes)?),
        None => None,
    };
    Some(record_key(&shaders, graphics.as_ref()))
}

fn listed(body: &[u8], streams: &mut HashMap<[u8; 16], Rc<Stream>>) -> Option<Listed> {
    let (shaders, bytes) = header(body)?;
    let state = if let Some(bytes) = bytes {
        // Validate before interning so replay stops at the same record as the save index.
        let mut at = Reader(bytes);
        while !at.0.is_empty() {
            at.subobject()?;
        }
        Some(intern_stream(streams, bytes))
    } else {
        None
    };
    Some(Listed { shaders, state })
}

/// The one shared stream of these bytes: records of the same stream (many
/// creations share one graphics state) hold one copy. A BLAKE3 prefix names
/// the candidate; the bytes are compared before it is shared, so a prefix
/// collision only costs a copy.
fn intern_stream(streams: &mut HashMap<[u8; 16], Rc<Stream>>, bytes: &[u8]) -> Rc<Stream> {
    let digest = blake3::hash(bytes);
    let identity: [u8; 16] = digest.as_bytes()[..16].try_into().expect("sixteen bytes");
    if let Some(stream) = streams.get(&identity)
        && stream.bytes.as_ref() == bytes
    {
        return Rc::clone(stream);
    }
    let stream = Stream::new(bytes);
    streams.insert(identity, Rc::clone(&stream));
    stream
}

/// The records of a file's bytes, and the length up to the last whole one
/// (0 for a file of another tag, or none).
fn parse(bytes: &[u8]) -> (Vec<Listed>, u64) {
    // Borrow the keys from the input. Only complete stream bytes survive parsing.
    let mut streams = HashMap::new();
    let mut records = Vec::new();
    if !bytes.starts_with(TAG) {
        return (records, 0);
    }
    let mut at = Reader(&bytes[TAG.len()..]);
    let mut whole = TAG.len();
    while let Some(record) = at.u32().and_then(|len| Some((len, at.bytes(len as usize)?))).and_then(|(len, body)| {
        listed(body, &mut streams).map(|l| (len, l))
    }) {
        whole += 4 + record.0 as usize;
        records.push(record.1);
    }
    (records, whole as u64)
}

#[cfg(test)]
mod stream_tests {
    use super::*;

    fn push(file: &mut Vec<u8>, shader: u64, state: Option<&[u8]>) {
        let mut record = Record::new(state.is_some());
        record.count = 1;
        record.shaders.push(0);
        record.shaders.extend_from_slice(&shader.to_le_bytes());
        record.state = state.map(<[u8]>::to_vec);
        let body = record.body();
        file.extend_from_slice(&(body.len() as u32).to_le_bytes());
        file.extend_from_slice(&body);
    }

    fn subobject(kind: u32, data: &[u8]) -> Vec<u8> {
        let mut out = kind.to_le_bytes().to_vec();
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    #[test]
    #[ignore = "run alone with LARP_WARP=1 and a private LARP_TEST_COMPUTE_CONTAINER"]
    fn warp_preparation_keeps_drawn_history_without_opening_hardware() {
        use crate::shader_cache as cache;
        assert_eq!(std::env::var("LARP_WARP").as_deref(), Ok("1"));
        let bytes = std::fs::read(std::env::var_os("LARP_TEST_COMPUTE_CONTAINER").unwrap()).unwrap();
        let root = std::env::temp_dir().join(format!("larp-warp-history-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mut file = TAG.to_vec();
        push(&mut file, 1, Some(&[]));
        let list = parse(&file).0;
        std::fs::write(root.join(FILE), file).unwrap();
        std::fs::write(root.join(DRAWN_FILE), list[0].key()).unwrap();
        super::super::use_pipeline_cache(root.clone());
        cache::use_shader_cache(root.join("shaders"));
        crate::shader_replace::open().unwrap();
        let _warp = cache::pipeline_host().unwrap();
        assert!(!crate::host::hardware_host_attempted());
        let needed = super::super::drawn_shaders_to_prepare();
        assert!(needed.contains(&list[0].shaders[0].1));
        let probed_history = crate::host::hardware_host_attempted();
        let cold = cache::warm_container(&bytes).unwrap();
        assert_eq!(cold.dxil, cache::warm_container(&bytes).unwrap().dxil);
        assert_eq!(cache::stats(), (1, 1));
        std::fs::remove_dir_all(root).unwrap();
        assert!(!probed_history, "drawn manifest opened hardware");
        assert!(!crate::host::hardware_host_attempted(), "translation cache opened hardware");
    }

    #[test]
    fn sibling_selection_is_bounded_by_distinct_states_of_a_drawn_pixel_family() {
        let record = |mask: u32, stages: &[(&'static str, &str)]| Listed {
            shaders: stages.iter().map(|&(stage, hash)| (stage, hash.to_owned())).collect(),
            state: Some(Stream::new(&subobject(9, &mask.to_le_bytes()))),
        };
        let mesh = ("mesh", "0123456789abcdef");
        let pixel = ("pixel", "fedcba9876543210");
        let family = [mesh, pixel];
        let list = [
            record(1, &family),
            record(1, &family),
            record(2, &[mesh, ("pixel", "9999999999999999")]),
            record(3, &[("vertex", mesh.1), pixel]),
            record(4, &[pixel, mesh]),
            record(5, &[mesh]),
            record(6, &family),
            record(7, &[mesh]),
            record(8, &family),
        ];
        let drawn = HashSet::from([list[7].key(), list[8].key()]);
        assert!(sibling_keys(&list, &drawn, 0).is_empty());
        assert!(sibling_keys(&list, &HashSet::new(), 2).is_empty());
        assert_eq!(sibling_keys(&list, &drawn, 1), HashSet::from([list[0].key()]));
        assert_eq!(sibling_keys(&list, &drawn, 32), HashSet::from([list[0].key(), list[6].key()]));
    }

    #[test]
    fn only_identical_streams_share_live_graphics_across_shaders() {
        let mut file = TAG.to_vec();
        let mut layout = 1u32.to_le_bytes().to_vec();
        layout.extend_from_slice(&8u32.to_le_bytes());
        layout.extend_from_slice(b"POSITION");
        for field in [0u32, 28, 0, 0, 0, 0] {
            layout.extend_from_slice(&field.to_le_bytes());
        }
        let mut stream = subobject(INPUT_LAYOUT, &layout);
        stream.extend(subobject(9, &42u32.to_le_bytes()));
        push(&mut file, 1, Some(&stream));
        push(&mut file, 2, Some(&stream));
        stream.extend(subobject(9, &73u32.to_le_bytes()));
        push(&mut file, 1, Some(&stream));

        let (records, whole) = parse(&file);
        assert_eq!(whole, file.len() as u64);
        let (keys, saved) = index_records(file.as_slice(), TAG, indexed_key).unwrap();
        assert_eq!(saved, whole);
        assert_eq!(keys, records.iter().map(Listed::key).collect());
        drop(file);
        let key = records[0].key();
        let stream = records[0].state.as_ref().unwrap();
        assert!(stream.decoded.borrow().ptr_eq(&Weak::new()));
        let first = records[0].graphics().unwrap();
        assert!(first.describe().contains("POSITION"));
        assert!(Arc::ptr_eq(&first, &records[1].graphics().unwrap()));
        assert_ne!(records[0].key(), records[1].key());
        assert_ne!(records[0].key(), records[2].key());
        let weak = Arc::downgrade(&first);
        drop(first);
        assert!(weak.upgrade().is_none());
        let rebuilt = records[0].graphics().unwrap();
        let shaders = records[0].shaders.iter().map(|(stage, hash)| (*stage, hash.as_str()));
        assert_eq!(super::super::make::key_of(shaders, Some(&rebuilt)), key);
    }

    #[test]
    fn empty_stream_and_absent_stream_stay_distinct() {
        let mut file = TAG.to_vec();
        push(&mut file, 1, None);
        push(&mut file, 1, Some(&[]));
        let (records, _) = parse(&file);
        assert!(records[0].graphics().is_none());
        assert_eq!(records[1].graphics().unwrap().describe(), GraphicsState::default().describe());
        assert_ne!(records[0].key(), records[1].key());
        let (keys, saved) = index_records(file.as_slice(), TAG, indexed_key).unwrap();
        assert_eq!(saved, file.len() as u64);
        assert_eq!(keys, HashSet::from([records[0].key(), records[1].key()]));
    }

    #[test]
    fn incomplete_subobject_stops_the_file_at_the_last_whole_record() {
        let mask = subobject(9, &42u32.to_le_bytes());
        for len in 1..mask.len() {
            let mut file = TAG.to_vec();
            push(&mut file, 1, Some(&mask));
            let valid = file.len();
            push(&mut file, 2, Some(&mask[..len]));
            push(&mut file, 3, Some(&mask));
            let (records, whole) = parse(&file);
            assert_eq!((records.len(), whole), (1, valid as u64));
            let (keys, saved) = index_records(file.as_slice(), TAG, indexed_key).unwrap();
            assert_eq!(saved, whole);
            assert_eq!(keys, HashSet::from([records[0].key()]));
        }
    }
}

/// Every creation the owner `.pak` holds; the loose file when it is not
/// open; empty with no cache folder or no file.
pub(crate) fn list() -> Vec<Listed> {
    if let Some(store) = super::cache_pak::store() {
        return list_pak(store);
    }
    let Some(dir) = super::blobs::dir() else { return Vec::new() };
    parse(&std::fs::read(dir.join(FILE)).unwrap_or_default()).0
}

/// The records the creation index names, in their file order, each key once
/// (its newest record wins): never the whole file at a time.
fn list_pak(store: &VfsStore) -> Vec<Listed> {
    let Some(index) = entry(store, Kind::CreatedIndex, CREATED_INDEX, [0; 2]) else { return Vec::new() };
    let mut streams = HashMap::new();
    let ids = last_records(&index);
    let mut records = Vec::with_capacity(ids.len());
    let mut body = Vec::new();
    for identity in ids {
        if !entry_into(store, Kind::Created, &identity, cache_pak::meta(&identity), &mut body) {
            continue;
        }
        if let Some(listed) = listed(&body, &mut streams) {
            records.push(listed);
        }
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn saving_indexes_the_same_complete_shaders_as_replay() {
        for (count, len) in [(2, 8), (256, 2048)] {
            let mut bytes = SHADERS_TAG.to_vec();
            for i in 0..count {
                bytes.extend_from_slice(&(len as u32).to_le_bytes());
                bytes.extend_from_slice(&vec![i as u8; len]);
            }
            let whole = bytes.len() as u64;
            bytes.extend_from_slice(&[255, 255, 255, 255, 1, 2]);
            let (keys, saved) = index_records(bytes.as_slice(), SHADERS_TAG, |body| {
                Some(blake3::hash(body).to_hex()[..16].to_owned())
            }).unwrap();
            let (replay, read) = parse_shaders(bytes.as_slice(), None).unwrap();
            assert_eq!((saved, read), (whole, whole));
            assert_eq!((keys.len(), replay.len()), (count, count));
            for i in 0..count {
                let body = vec![i as u8; len];
                let hash = blake3::hash(&body).to_hex();
                assert!(keys.contains(&hash[..16]));
                let StoredShader::Bytes(full, container) = &replay[&hash[..16]] else {
                    panic!("parsing should leave the container unresolved");
                };
                assert_eq!(*full, blake3::hash(&body));
                assert_eq!(container, &body);
            }
        }
    }

    #[test]
    fn saving_stops_at_the_same_invalid_pipeline_as_replay() {
        let mut bytes = TAG.to_vec();
        for body in [Record::new(false).body(), vec![1, 255], Record::new(true).body()] {
            bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&body);
        }
        let (records, whole) = parse(&bytes);
        let (keys, saved) = index_records(bytes.as_slice(), TAG, indexed_key).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(keys, HashSet::from([records[0].key()]));
        assert_eq!(saved, whole);
    }

    #[test]
    fn malformed_pipeline_hints_cannot_hide_later_drawn_or_quad_keys() -> io::Result<()> {
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("larp-hints-{}-{nonce}", std::process::id()));
        let a = "0123456789abcdef0123456789abcdef";
        let b = "fedcba9876543210fedcba9876543210";
        let mut bytes = format!("{a}\r\n{a}\nshort\n{}\n", a.to_uppercase()).into_bytes();
        bytes.extend([0xff, b'\n']);
        bytes.extend(std::iter::repeat_n(b'1', 64 * 1024));
        bytes.extend_from_slice(format!("{a}\n{a}{b}\n{b}").as_bytes());
        std::fs::write(&path, &bytes)?;
        let keys = read_keys(&path);
        assert_eq!(std::fs::read(&path)?, bytes);
        std::fs::remove_file(path)?;
        assert!(keys.contains(b), "a valid final line after invalid UTF-8 was lost");
        assert_eq!(keys, HashSet::from([a.to_owned(), b.to_owned()]));
        Ok(())
    }

    #[test]
    fn hint_scan_stops_on_a_read_error_without_accepting_the_incomplete_line() {
        struct Failed;
        impl Read for Failed {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("read stopped"))
            }
        }

        let a = "0123456789abcdef0123456789abcdef";
        let b = "fedcba9876543210fedcba9876543210";
        // The error arrives after 32 bytes but before an actual delimiter or EOF.
        for suffix in [b, &"x".repeat(128)] {
            let input = format!("{a}\n{suffix}");
            let reader = BufReader::with_capacity(3, input.as_bytes().chain(Failed));
            assert_eq!(read_key_lines(reader), HashSet::from([a.to_owned()]));
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("larp-created-pak-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn open_store(root: &Path) -> VfsStore {
        VfsStore::open(root.join(cache_pak::PAK)).unwrap()
    }

    /// One creation as `save` writes it: one shader and an optional stream.
    fn creation(shader: u64, state: Option<&[u8]>) -> Vec<u8> {
        let mut record = Record::new(state.is_some());
        record.count = 1;
        record.shaders.push(0);
        record.shaders.extend_from_slice(&shader.to_le_bytes());
        record.state = state.map(<[u8]>::to_vec);
        record.body()
    }

    fn with_lengths(mut file: Vec<u8>, bodies: &[Vec<u8>]) -> Vec<u8> {
        for body in bodies {
            file.extend_from_slice(&(body.len() as u32).to_le_bytes());
            file.extend_from_slice(body);
        }
        file
    }

    fn subobject(kind: u32, data: &[u8]) -> Vec<u8> {
        let mut out = kind.to_le_bytes().to_vec();
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn the_owner_pak_serves_the_same_replay_as_the_loose_files() -> io::Result<()> {
        let root = scratch("replay");
        let stream = subobject(9, &42u32.to_le_bytes());
        let creations = [
            creation(1, Some(&stream)),
            creation(2, Some(&stream)),
            creation(3, None),
            // The same key again: its newest record must be the one replayed.
            creation(1, Some(&stream)),
        ];
        let containers: Vec<Vec<u8>> =
            vec![vec![b'v'; 4096], b"pixel container".to_vec(), vec![b'v'; 4096]];
        let file = with_lengths(TAG.to_vec(), &creations);
        let shaders = with_lengths(SHADERS_TAG.to_vec(), &containers);
        let a = "0123456789abcdef0123456789abcdef";
        let b = "fedcba9876543210fedcba9876543210";
        std::fs::write(root.join(FILE), &file)?;
        std::fs::write(root.join(SHADERS_FILE), &shaders)?;
        std::fs::write(root.join(QUADS_FILE), format!("{a}\nnot a key\n{}\n{b}", a.to_uppercase()))?;
        std::fs::write(root.join(DRAWN_FILE), format!("{b}\r\n{b}\n"))?;

        // What the loose readers see today.
        let mut expected = HashMap::new();
        for listed in parse(&file).0 {
            expected.insert(listed.key(), listed);
        }
        let expected_shaders = parse_shaders(shaders.as_slice(), None).unwrap().0;

        let store = open_store(&root);
        import_legacy_from(&store, &root);
        store.flush().unwrap();

        // Every entry is CRC32-checked, and a compressible one is LZ4-stored.
        {
            use larp_pipeline::pak_format::{COMPRESSION_LZ4, Integrity, open_toc};
            let data = std::fs::read(root.join(cache_pak::PAK))?;
            let (_, entries) = open_toc(&data).unwrap();
            assert!(
                entries.iter().all(|entry| matches!(entry.integrity(), Integrity::Checked(_))),
                "every entry carries its payload's CRC32"
            );
            assert!(
                entries.iter().any(|entry| entry.compression == COMPRESSION_LZ4),
                "a repeated container is compressed"
            );
        }

        let listed = list_pak(&store);
        assert_eq!(listed.len(), expected.len());
        for record in listed {
            let key = record.key();
            let before = &expected[&key];
            assert_eq!(record.shaders, before.shaders);
            assert_eq!(
                record.graphics().map(|graphics| graphics.describe().to_owned()),
                before.graphics().map(|graphics| graphics.describe().to_owned())
            );
        }
        let stored = load_containers_pak(&store, None);
        assert_eq!(stored.len(), expected_shaders.len());
        for (key, shader) in expected_shaders {
            let StoredShader::Bytes(hash, bytes) = shader else { panic!("the loose parse leaves it unresolved") };
            let StoredShader::Bytes(got_hash, got_bytes) = &stored[&key] else { panic!("the pak read leaves it unresolved") };
            assert_eq!(*got_hash, hash);
            assert_eq!(got_bytes, &bytes);
        }
        assert_eq!(
            read_list_in(Some(&store), Kind::Quad, QUADS_SET, QUADS_FILE),
            HashSet::from([a.to_owned(), b.to_owned()])
        );
        assert_eq!(
            read_list_in(Some(&store), Kind::Drawn, DRAWN_SET, DRAWN_FILE),
            HashSet::from([b.to_owned()])
        );
        // The loose files are only read: byte-identical, and still parse.
        assert_eq!(std::fs::read(root.join(FILE))?, file);
        assert_eq!(std::fs::read(root.join(SHADERS_FILE))?, shaders);
        assert_eq!(parse(&file).0.len(), creations.len());

        store.shutdown().unwrap();
        std::fs::remove_dir_all(root)
    }

    #[test]
    fn the_import_runs_once_per_file_state_and_only_takes_new_records() -> io::Result<()> {
        let root = scratch("import-once");
        let file = with_lengths(TAG.to_vec(), &[creation(7, None)]);
        std::fs::write(root.join(FILE), &file)?;
        let store = open_store(&root);
        import_legacy_from(&store, &root);
        store.flush().unwrap();
        let writes = store.stats().writer.entries;
        assert_eq!(list_pak(&store).len(), 1);

        // The unchanged file is marked: a second import writes nothing.
        import_legacy_from(&store, &root);
        store.flush().unwrap();
        assert_eq!(store.stats().writer.entries, writes, "the marker skips the second import");
        assert_eq!(list_pak(&store).len(), 1);

        // An old build appends to it: the changed file is scanned again and
        // only the new record is taken.
        let grown = with_lengths(file, &[creation(8, None)]);
        std::fs::write(root.join(FILE), &grown)?;
        import_legacy_from(&store, &root);
        store.flush().unwrap();
        assert_eq!(list_pak(&store).len(), 2);

        // A new open of the same `.pak` does not import it again either.
        let entries = store.stats().entries;
        store.shutdown().unwrap();
        let store = open_store(&root);
        let writes = store.stats().writer.entries;
        import_legacy_from(&store, &root);
        store.flush().unwrap();
        assert_eq!(store.stats().writer.entries, writes, "a new open does not import it again");
        assert_eq!(store.stats().entries, entries);
        assert_eq!(list_pak(&store).len(), 2);

        store.shutdown().unwrap();
        std::fs::remove_dir_all(root)
    }

    #[test]
    fn a_torn_creation_tail_stops_the_import_like_the_save_index() -> io::Result<()> {
        let root = scratch("torn");
        let first = creation(1, None);
        let second = creation(2, None);
        let later = creation(3, None);
        let mut file = with_lengths(TAG.to_vec(), &[first.clone(), second.clone()]);
        // A length no following bytes can satisfy, then a whole record: the
        // reading stops at the torn one, exactly as the save index does.
        file.extend_from_slice(&u32::MAX.to_le_bytes());
        file = with_lengths(file, std::slice::from_ref(&later));
        std::fs::write(root.join(FILE), &file)?;

        let (expected, whole) = index_records(file.as_slice(), TAG, indexed_key).unwrap();
        assert_eq!(whole, TAG.len() as u64 + 2 * (4 + first.len() as u64));
        let store = open_store(&root);
        import_legacy_from(&store, &root);
        store.flush().unwrap();
        let listed: HashSet<String> = list_pak(&store).iter().map(Listed::key).collect();
        assert_eq!(listed, expected);
        assert_eq!(listed.len(), 2, "the record after the torn one is not read");

        store.shutdown().unwrap();
        std::fs::remove_dir_all(root)
    }

    #[test]
    fn damaged_hint_lines_are_skipped_and_the_loose_files_stay() -> io::Result<()> {
        let root = scratch("hints");
        let a = "0123456789abcdef0123456789abcdef".to_owned();
        let b = "fedcba9876543210fedcba9876543210".to_owned();
        let mut bytes = format!("{a}\nshort\n{}\n", a.to_uppercase()).into_bytes();
        bytes.extend(std::iter::repeat_n(b'1', 64 * 1024));
        bytes.extend_from_slice(format!("\n{b}").as_bytes());
        std::fs::write(root.join(QUADS_FILE), &bytes)?;

        let store = open_store(&root);
        import_legacy_from(&store, &root);
        store.flush().unwrap();
        assert_eq!(
            read_list_in(Some(&store), Kind::Quad, QUADS_SET, QUADS_FILE),
            HashSet::from([a.clone(), b.clone()])
        );
        // Only read: the loose file is byte-identical, and still readable.
        assert_eq!(std::fs::read(root.join(QUADS_FILE))?, bytes);
        assert_eq!(read_keys(&root.join(QUADS_FILE)), HashSet::from([a, b]));

        // A second import finds nothing new and writes nothing.
        let writes = store.stats().writer.entries;
        import_legacy_from(&store, &root);
        store.flush().unwrap();
        assert_eq!(store.stats().writer.entries, writes);

        store.shutdown().unwrap();
        std::fs::remove_dir_all(root)
    }

    #[test]
    fn a_key_fold_mismatch_is_a_miss_never_another_record() -> io::Result<()> {
        let root = scratch("fold");
        let store = open_store(&root);
        let mine = [0x11; 16];
        let other = [0x22; 16];
        // A record of another identity under this one's key: metadata says so.
        cache_pak::write(&store, Kind::Created, &mine, cache_pak::meta(&other), b"other".to_vec()).unwrap();
        assert_eq!(entry(&store, Kind::Created, &mine, cache_pak::meta(&mine)), None);
        cache_pak::write(&store, Kind::Created, &mine, cache_pak::meta(&mine), b"mine".to_vec()).unwrap();
        assert_eq!(entry(&store, Kind::Created, &mine, cache_pak::meta(&mine)), Some(b"mine".to_vec()));

        store.shutdown().unwrap();
        std::fs::remove_dir_all(root)
    }

    #[test]
    fn selected_pak_containers_skip_reading_unneeded_shaders_and_reuse_scratch_in_list() -> io::Result<()> {
        let root = scratch("selected-pak");
        let creations: Vec<Vec<u8>> = (1..=8).map(|i| creation(i, None)).collect();
        let containers: Vec<Vec<u8>> = (0..16u8).map(|i| vec![i.wrapping_add(1); 4096]).collect();
        std::fs::write(root.join(FILE), with_lengths(TAG.to_vec(), &creations))?;
        std::fs::write(root.join(SHADERS_FILE), with_lengths(SHADERS_TAG.to_vec(), &containers))?;

        let store = open_store(&root);
        import_legacy_from(&store, &root);
        store.flush().unwrap();

        let wanted_bytes = &containers[5];
        let wanted_hash = blake3::hash(wanted_bytes);
        let wanted_hex = wanted_hash.to_hex();
        let wanted_key = &wanted_hex[..16];
        let id = shader_identity(wanted_bytes);
        assert_eq!(std::str::from_utf8(&short_hex_of_identity(&id)).unwrap(), wanted_key);

        let crc_before = store.stats().crc32_checks;
        let needed = HashSet::from([wanted_key]);
        let selected = load_containers_pak(&store, Some(&needed));
        let crc_after = store.stats().crc32_checks;
        assert_eq!(selected.len(), 1);
        // Only SHADER_INDEX and the single requested shader container are read/CRC-checked.
        assert_eq!(crc_after - crc_before, 2, "unneeded shaders must not be read or decompressed");
        let StoredShader::Bytes(hash, body) = &selected[wanted_key] else {
            panic!("expected StoredShader::Bytes");
        };
        assert_eq!(*hash, wanted_hash);
        assert_eq!(body, wanted_bytes);

        // Verify `entry_into` reuses a preallocated buffer across flushed records.
        let mut scratch_buf = Vec::with_capacity(256);
        let ptr = scratch_buf.as_ptr();
        for body in &creations {
            let key = indexed_key(body).unwrap();
            let cid = cache_pak::hex16(&key).unwrap();
            assert!(entry_into(&store, Kind::Created, &cid, cache_pak::meta(&cid), &mut scratch_buf));
            assert_eq!(&scratch_buf, body);
            assert_eq!(scratch_buf.as_ptr(), ptr);
        }

        store.shutdown().unwrap();
        std::fs::remove_dir_all(root)
    }

    #[test]
    fn parallel_stored_batch_verifies_identities_and_keeps_last_record_in_order() {
        let mut stored = HashMap::new();
        let mut batch: Vec<([u8; 16], Vec<u8>)> = (0..257)
            .map(|i| {
                let bytes = vec![(i % 128) as u8; 2048];
                (shader_identity(&bytes), bytes)
            })
            .collect();
        let last_zero_ptr = batch[256].1.as_ptr();
        // Corrupt one record's identity to verify fold-collision rejection in parallel mode.
        let forged_bytes = vec![250u8; 2048];
        batch.push(([0xff; 16], forged_bytes.clone()));
        let total_bytes: usize = batch.iter().map(|(_, b)| b.len()).sum();

        index_stored_batch(&mut stored, &mut batch, total_bytes, 4, None);
        assert!(batch.is_empty());
        assert_eq!(stored.len(), 128);
        let zero_key = &blake3::hash(&[0u8; 2048]).to_hex()[..16];
        let StoredShader::Bytes(_, kept_zero) = &stored[zero_key] else {
            panic!("expected StoredShader::Bytes");
        };
        assert_eq!(kept_zero.as_ptr(), last_zero_ptr);
        let forged_key = &blake3::hash(&forged_bytes).to_hex()[..16];
        assert!(!stored.contains_key(forged_key));
    }
}
