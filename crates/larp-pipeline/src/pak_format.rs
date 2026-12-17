//! On-disk layout of the shader cache `.pak`.
//!
//! The file is append-only during normal operation:
//!
//! ```text
//! [ entry data ][ ... ][ table of contents ][ footer ]
//! ```
//!
//! Every entry's payload lives at a 64-byte aligned [`PakEntry::data_offset`]
//! and the [`PakFooter`] at the end describes where the table of contents
//! (TOC) is and how many [`PakEntry`] records it holds. Both records are
//! `#[repr(C)]` plain-old-data, so a reader can map the file and read them in
//! place, without parsing.
//!
//! The writer appends new payloads over the previous TOC and appends a fresh
//! TOC and footer after them: the bytes of the old TOC/footer become dead
//! space, accounted in [`PakFooter::dead_bytes`], which the auto-vacuum
//! rewrites away.

use bytemuck::{Pod, Zeroable};
use thiserror::Error;
use xxhash_rust::xxh3::xxh3_64;

/// Magic of the footer: `VODKAPAK`.
pub const PAK_MAGIC: [u8; 8] = *b"VODKAPAK";

/// Version of the layout this build writes: entries carry a CRC32 of their
/// uncompressed payload in [`PakEntry::_pad`].
pub const PAK_VERSION: u32 = 2;

/// First version of the layout, still read: identical records and footer, but
/// entries carry no payload checksum (their `_pad` is all zero).
pub const PAK_VERSION_LEGACY: u32 = 1;

/// Alignment of every entry payload in the file.
pub const DATA_ALIGN: u64 = 64;

/// Entry payload stored as-is.
pub const COMPRESSION_NONE: u8 = 0;

/// Entry payload compressed with `lz4_flex` (size-prefixed frame).
pub const COMPRESSION_LZ4: u8 = 1;

/// Entry holding a translated shader.
pub const KIND_SHADER: u8 = 0;

/// Entry holding a compiled pipeline blob (the pipeline cache).
pub const KIND_PIPELINE: u8 = 1;

/// Size of a [`PakFooter`] on disk.
pub const FOOTER_SIZE: usize = std::mem::size_of::<PakFooter>();

/// Size of a [`PakEntry`] on disk.
pub const ENTRY_SIZE: usize = std::mem::size_of::<PakEntry>();

// Both are compatibility contracts with older builds and the footer search:
// a field change must be a deliberate format version, never a silent resize.
const _: () = assert!(FOOTER_SIZE == 48);
const _: () = assert!(ENTRY_SIZE == 48);

/// Errors of the `.pak` layout.
#[derive(Debug, Error)]
pub enum PakError {
    #[error("not enough bytes for {what}: need {need}, have {have}")]
    TooShort {
        what: &'static str,
        need: usize,
        have: usize,
    },
    #[error("not a VODKAPAK container (bad magic)")]
    BadMagic,
    #[error(
        "unsupported .pak version {0} (this build reads {PAK_VERSION_LEGACY} or {PAK_VERSION})"
    )]
    UnsupportedVersion(u32),
    #[error("footer checksum mismatch: stored {stored:#018x}, computed {computed:#018x}")]
    FooterChecksum { stored: u64, computed: u64 },
    #[error("pak index out of bounds: offset {offset}, size {size}, file length {file_len}")]
    IndexOutOfBounds {
        offset: u64,
        size: u64,
        file_len: u64,
    },
    #[error("toc truncated: {entry_count} entries need {need} bytes, have {have}")]
    TocTruncated {
        entry_count: u32,
        need: usize,
        have: usize,
    },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Trailer of a `.pak`, at the very end of the file.
///
/// The VFS design notes (`docs/VFS.md`) sketched a 52-byte footer with a
/// `u64` entry count; this implementation keeps the established 48-byte
/// footer with a `u32` count, and version 2 only adds the per-entry payload
/// CRC, so old files and records stay readable. This is the resolved
/// discrepancy, recorded here so nobody re-opens it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct PakFooter {
    /// [`PAK_MAGIC`].
    pub magic: [u8; 8],
    /// Layout version: [`PAK_VERSION`] or [`PAK_VERSION_LEGACY`].
    pub version: u32,
    /// Number of [`PakEntry`] records in the TOC.
    pub entry_count: u32,
    /// File offset of the TOC.
    pub index_offset: u64,
    /// Size of the TOC in bytes (`entry_count * ENTRY_SIZE`).
    pub index_size: u64,
    /// Bytes of the file no live entry refers to (auto-vacuum trigger).
    pub dead_bytes: u64,
    /// [`Self::computed_checksum`] at the time the footer was written.
    pub footer_checksum: u64,
}

impl PakFooter {
    /// A footer for `entry_count` entries at `index_offset`, with its
    /// checksum computed.
    pub fn new(entry_count: u32, index_offset: u64, index_size: u64, dead_bytes: u64) -> Self {
        let mut footer = PakFooter {
            magic: PAK_MAGIC,
            version: PAK_VERSION,
            entry_count,
            index_offset,
            index_size,
            dead_bytes,
            footer_checksum: 0,
        };
        footer.footer_checksum = footer.computed_checksum();
        footer
    }

    /// XXH3 of every field but `footer_checksum`, in layout order.
    pub fn computed_checksum(&self) -> u64 {
        let mut buf = [0u8; FOOTER_SIZE - 8];
        buf[0..8].copy_from_slice(&self.magic);
        buf[8..12].copy_from_slice(&self.version.to_le_bytes());
        buf[12..16].copy_from_slice(&self.entry_count.to_le_bytes());
        buf[16..24].copy_from_slice(&self.index_offset.to_le_bytes());
        buf[24..32].copy_from_slice(&self.index_size.to_le_bytes());
        buf[32..40].copy_from_slice(&self.dead_bytes.to_le_bytes());
        xxh3_64(&buf)
    }

    /// Checks magic, version and checksum.
    pub fn validate(&self) -> Result<(), PakError> {
        if self.magic != PAK_MAGIC {
            return Err(PakError::BadMagic);
        }
        // Version 1 is still read: its records and footer are identical, only
        // the per-entry CRC is missing. Anything else is from another build.
        if self.version != PAK_VERSION && self.version != PAK_VERSION_LEGACY {
            return Err(PakError::UnsupportedVersion(self.version));
        }
        let computed = self.computed_checksum();
        if computed != self.footer_checksum {
            return Err(PakError::FooterChecksum {
                stored: self.footer_checksum,
                computed,
            });
        }
        Ok(())
    }

    /// Checks that the TOC lies inside a file of `file_len` bytes.
    pub fn validate_index(&self, file_len: u64) -> Result<(), PakError> {
        let end = self.index_offset.saturating_add(self.index_size);
        if end > file_len {
            return Err(PakError::IndexOutOfBounds {
                offset: self.index_offset,
                size: self.index_size,
                file_len,
            });
        }
        Ok(())
    }

    /// The footer as bytes, ready to append.
    pub fn to_bytes(&self) -> [u8; FOOTER_SIZE] {
        let mut out = [0u8; FOOTER_SIZE];
        out.copy_from_slice(bytemuck::bytes_of(self));
        out
    }

    /// Reads a footer from `bytes` (may be unaligned).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PakError> {
        if bytes.len() < FOOTER_SIZE {
            return Err(PakError::TooShort {
                what: "pak footer",
                need: FOOTER_SIZE,
                have: bytes.len(),
            });
        }
        Ok(bytemuck::pod_read_unaligned::<PakFooter>(
            &bytes[..FOOTER_SIZE],
        ))
    }

    /// Whether `dead_bytes` is more than a quarter of a file of `file_len`.
    pub fn vacuum_needed(&self, file_len: u64) -> bool {
        self.dead_bytes > file_len / 4
    }
}

/// One file in the `.pak`'s table of contents.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct PakEntry {
    /// Content key (the shader source hash).
    pub key: u64,
    /// Compiler stamp of the translation stored here.
    pub compiler_stamp: u64,
    /// `ShaderFeatures` bits the translation used, as `u64`.
    pub feature_mask: u64,
    /// 64-byte aligned offset of the payload.
    pub data_offset: u64,
    /// Bytes stored at `data_offset`.
    pub compressed_size: u32,
    /// Bytes after decompression.
    pub uncompressed_size: u32,
    /// [`COMPRESSION_NONE`] or [`COMPRESSION_LZ4`].
    pub compression: u8,
    /// [`KIND_SHADER`] today.
    pub kind: u8,
    /// Integrity slot, keeping the record 8-byte aligned:
    /// `_pad[0..4]` is the CRC32 of the uncompressed payload
    /// (little-endian) when `_pad[4]` is 1 and `_pad[5]` is 0, `_pad[4]` is 0
    /// for a legacy entry written without a checksum, and `_pad[5]` is
    /// reserved. [`PakEntry::integrity`] reads it: any other combination is
    /// a damaged record, never a legacy one.
    pub _pad: [u8; 6],
}

/// What the integrity slot of a [`PakEntry`] says about its payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Integrity {
    /// Written before [`PAK_VERSION`] 2: no checksum, served unchecked.
    Legacy,
    /// The CRC32 of the uncompressed payload, to verify after decompression.
    Checked(u32),
    /// Neither a legacy nor a protected record: a flag byte is damaged, so
    /// the entry must not be served at all.
    Corrupt,
}

/// CRC32 (the IEEE polynomial, as zlib uses) of `bytes`: the checksum
/// [`PakEntry::set_crc32`] stores.
pub fn payload_crc32(bytes: &[u8]) -> u32 {
    zlib_rs::crc32::crc32(0, bytes)
}

impl PakEntry {
    /// The entry as bytes.
    pub fn to_bytes(&self) -> [u8; ENTRY_SIZE] {
        let mut out = [0u8; ENTRY_SIZE];
        out.copy_from_slice(bytemuck::bytes_of(self));
        out
    }

    /// Reads an entry from `bytes` (may be unaligned).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PakError> {
        if bytes.len() < ENTRY_SIZE {
            return Err(PakError::TooShort {
                what: "pak entry",
                need: ENTRY_SIZE,
                have: bytes.len(),
            });
        }
        Ok(bytemuck::pod_read_unaligned::<PakEntry>(&bytes[..ENTRY_SIZE]))
    }

    /// Range of the payload in the file, or `None` when the record's offset
    /// and size overflow a `u64` (a corrupt record).
    pub fn data_range(&self) -> Option<std::ops::Range<u64>> {
        let end = self
            .data_offset
            .checked_add(u64::from(self.compressed_size))?;
        Some(self.data_offset..end)
    }

    /// Checks that the payload lies inside a file of `file_len` bytes.
    pub fn validate_data(&self, file_len: u64) -> Result<(), PakError> {
        let end = self
            .data_offset
            .checked_add(u64::from(self.compressed_size));
        match end {
            Some(end) if end <= file_len => Ok(()),
            _ => Err(PakError::IndexOutOfBounds {
                offset: self.data_offset,
                size: u64::from(self.compressed_size),
                file_len,
            }),
        }
    }

    /// The integrity state of this entry.
    ///
    /// The checksum covers the *uncompressed* bytes and is verified after
    /// decompression: one 32-bit field then protects the stored bytes, the
    /// index that points at them and the decompressor's output at once.
    /// Legacy entries (`_pad[4] == 0 && _pad[5] == 0`, written before
    /// [`PAK_VERSION`] 2) are served unchecked, so a pak mixing both kinds
    /// stays correct. Anything else is [`Integrity::Corrupt`]: a damaged flag
    /// byte must never silently downgrade a protected entry to a legacy one.
    pub fn integrity(&self) -> Integrity {
        match (self._pad[4], self._pad[5]) {
            (0, 0) => Integrity::Legacy,
            (1, 0) => Integrity::Checked(u32::from_le_bytes(
                self._pad[0..4].try_into().expect("four bytes"),
            )),
            _ => Integrity::Corrupt,
        }
    }

    /// Stores the CRC32 of the uncompressed payload and marks the entry as
    /// protected (`_pad[4] = 1`).
    pub fn set_crc32(&mut self, crc: u32) {
        self._pad[0..4].copy_from_slice(&crc.to_le_bytes());
        self._pad[4] = 1;
        self._pad[5] = 0;
    }
}

/// Rounds `value` up to the next multiple of [`DATA_ALIGN`].
pub const fn align_up_64(value: u64) -> u64 {
    value.next_multiple_of(DATA_ALIGN)
}

/// Serializes a TOC: the entries concatenated in file order.
pub fn serialize_toc(entries: &[PakEntry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(entries.len() * ENTRY_SIZE);
    for entry in entries {
        out.extend_from_slice(&entry.to_bytes());
    }
    out
}

/// Parses `entry_count` entries from a TOC of `bytes`.
pub fn parse_toc(bytes: &[u8], entry_count: u32) -> Result<Vec<PakEntry>, PakError> {
    let need = entry_count as usize * ENTRY_SIZE;
    if bytes.len() < need {
        return Err(PakError::TocTruncated {
            entry_count,
            need,
            have: bytes.len(),
        });
    }
    let mut entries = Vec::with_capacity(entry_count as usize);
    for chunk in bytes[..need].chunks_exact(ENTRY_SIZE) {
        entries.push(PakEntry::from_bytes(chunk)?);
    }
    Ok(entries)
}

/// Finds the newest valid footer in a mapped file.
///
/// The normal case is the footer at the end. After a crash mid-append the
/// last footer may be torn: the scan then walks backwards byte by byte
/// looking for an earlier intact `VODKAPAK` footer whose checksum and index
/// still validate against `file_len`.
///
/// The scan cannot step by the alignment of the footer: a TOC follows an
/// arbitrary-length compressed payload, so a footer sits at any byte offset.
pub fn find_latest_footer(data: &[u8]) -> Option<(usize, PakFooter)> {
    if data.len() < FOOTER_SIZE {
        return None;
    }
    let file_len = data.len() as u64;
    let last = data.len() - FOOTER_SIZE;
    // Fast path: an intact footer at the end.
    if let Ok(footer) = PakFooter::from_bytes(&data[last..])
        && footer.validate().is_ok()
        && footer.validate_index(file_len).is_ok()
    {
        return Some((last, footer));
    }
    // Crash path: the newest intact footer before the torn end.
    for pos in (0..last).rev() {
        if data[pos..pos + 8] != PAK_MAGIC {
            continue;
        }
        if let Ok(footer) = PakFooter::from_bytes(&data[pos..])
            && footer.validate().is_ok()
            && footer.validate_index(file_len).is_ok()
        {
            return Some((pos, footer));
        }
    }
    None
}

/// Opens the newest footer and parses its table of contents.
///
/// `data` is the whole mapped file. The returned entries are copied out of
/// the TOC (they are tiny POD records), while payloads stay in the mapping and
/// are borrowed by [`entry_payload`].
pub fn open_toc(data: &[u8]) -> Result<(PakFooter, Vec<PakEntry>), PakError> {
    let file_len = data.len() as u64;
    let Some((_, footer)) = find_latest_footer(data) else {
        return Err(if data.len() < FOOTER_SIZE {
            PakError::TooShort {
                what: "pak footer",
                need: FOOTER_SIZE,
                have: data.len(),
            }
        } else {
            PakError::BadMagic
        });
    };
    // The scan already checked these, but this read path acts on the footer
    // and re-verifies it rather than trusting the scan.
    footer.validate()?;
    footer.validate_index(file_len)?;
    let start = footer.index_offset as usize;
    let end = start
        .checked_add(footer.index_size as usize)
        .ok_or(PakError::IndexOutOfBounds {
            offset: footer.index_offset,
            size: footer.index_size,
            file_len,
        })?;
    let toc = data.get(start..end).ok_or(PakError::IndexOutOfBounds {
        offset: footer.index_offset,
        size: footer.index_size,
        file_len,
    })?;
    let entries = parse_toc(toc, footer.entry_count)?;
    Ok((footer, entries))
}

/// Indexes entries by content key. Later records win over earlier ones.
pub fn entry_map(entries: &[PakEntry]) -> std::collections::HashMap<u64, PakEntry> {
    let mut map = std::collections::HashMap::with_capacity(entries.len());
    for entry in entries {
        map.insert(entry.key, *entry);
    }
    map
}

/// Borrows the payload of `entry` out of the mapped file, without copying.
pub fn entry_payload<'a>(data: &'a [u8], entry: &PakEntry) -> Result<&'a [u8], PakError> {
    let file_len = data.len() as u64;
    entry.validate_data(file_len)?;
    let start = entry.data_offset as usize;
    let end = start + entry.compressed_size as usize;
    data.get(start..end).ok_or(PakError::IndexOutOfBounds {
        offset: entry.data_offset,
        size: u64::from(entry.compressed_size),
        file_len,
    })
}

/// Checks that every entry's payload lies inside a file of `file_len` bytes.
pub fn validate_entries(entries: &[PakEntry], file_len: u64) -> Result<(), PakError> {
    entries.iter().try_for_each(|entry| entry.validate_data(file_len))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a valid pak image (aligned payloads, TOC, footer) and returns
    /// it with the entries it describes.
    fn build_pak(payloads: &[&[u8]]) -> (Vec<u8>, Vec<PakEntry>) {
        let mut data = Vec::new();
        let mut entries = Vec::new();
        for (i, payload) in payloads.iter().enumerate() {
            let offset = align_up_64(data.len() as u64);
            data.resize(offset as usize, 0);
            data.extend_from_slice(payload);
            entries.push(PakEntry {
                key: i as u64,
                data_offset: offset,
                compressed_size: payload.len() as u32,
                uncompressed_size: payload.len() as u32,
                ..PakEntry::default()
            });
        }
        let index_offset = data.len() as u64;
        let toc = serialize_toc(&entries);
        data.extend_from_slice(&toc);
        let footer = PakFooter::new(entries.len() as u32, index_offset, toc.len() as u64, 0);
        data.extend_from_slice(&footer.to_bytes());
        (data, entries)
    }

    /// Appends a payload, a fresh TOC and a footer over `data`, as the writer
    /// does, and returns the appended footer.
    fn append_pak(data: &mut Vec<u8>, entries: &mut Vec<PakEntry>, payload: &[u8]) -> PakFooter {
        let offset = align_up_64(data.len() as u64);
        data.resize(offset as usize, 0);
        data.extend_from_slice(payload);
        entries.push(PakEntry {
            key: entries.len() as u64,
            data_offset: offset,
            compressed_size: payload.len() as u32,
            uncompressed_size: payload.len() as u32,
            ..PakEntry::default()
        });
        let index_offset = data.len() as u64;
        let toc = serialize_toc(entries);
        data.extend_from_slice(&toc);
        let footer = PakFooter::new(entries.len() as u32, index_offset, toc.len() as u64, 0);
        data.extend_from_slice(&footer.to_bytes());
        footer
    }

    #[test]
    fn footer_round_trips_and_validates() {
        let footer = PakFooter::new(3, 0, 3 * ENTRY_SIZE as u64, 0);
        let bytes = footer.to_bytes();
        let read = PakFooter::from_bytes(&bytes).unwrap();
        assert_eq!(footer, read);
        read.validate().unwrap();

        let (pos, found) = {
            let mut data = vec![0u8; 3 * ENTRY_SIZE];
            data.extend_from_slice(&bytes);
            find_latest_footer(&data).unwrap()
        };
        assert_eq!(pos, 3 * ENTRY_SIZE);
        assert_eq!(found, footer);
    }

    #[test]
    fn a_corrupt_footer_does_not_validate() {
        let footer = PakFooter::new(1, 0, ENTRY_SIZE as u64, 0);
        let mut bytes = footer.to_bytes();
        bytes[20] ^= 0xff;
        let read = PakFooter::from_bytes(&bytes).unwrap();
        assert!(read.validate().is_err());
    }

    #[test]
    fn version_and_magic_are_checked() {
        let mut footer = PakFooter::new(1, 0, 0, 0);
        footer.version = PAK_VERSION + 1;
        footer.footer_checksum = footer.computed_checksum();
        assert!(matches!(
            footer.validate(),
            Err(PakError::UnsupportedVersion(_))
        ));

        footer.version = PAK_VERSION;
        footer.magic = *b"NOTAPAK!";
        footer.footer_checksum = footer.computed_checksum();
        assert!(matches!(footer.validate(), Err(PakError::BadMagic)));
    }

    #[test]
    fn entries_round_trip() {
        let entry = PakEntry {
            key: 7,
            compiler_stamp: 9,
            feature_mask: 0b101,
            data_offset: 64,
            compressed_size: 12,
            uncompressed_size: 40,
            compression: COMPRESSION_LZ4,
            kind: KIND_SHADER,
            _pad: [0; 6],
        };
        assert_eq!(PakEntry::from_bytes(&entry.to_bytes()).unwrap(), entry);
        assert_eq!(entry.data_range(), Some(64..76));
        entry.validate_data(76).unwrap();

        // A record whose offset and size overflow a u64 has no range (and is
        // rejected by validate_data): it must never wrap into a valid one.
        let overflowing = PakEntry {
            data_offset: u64::MAX - 4,
            compressed_size: u32::MAX,
            ..PakEntry::default()
        };
        assert_eq!(overflowing.data_range(), None);
        assert!(matches!(
            overflowing.validate_data(u64::MAX),
            Err(PakError::IndexOutOfBounds { .. })
        ));
    }

    #[test]
    fn crc32_matches_the_known_vector() {
        // The standard CRC-32 check value: "123456789" -> 0xCBF43926.
        assert_eq!(payload_crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(payload_crc32(b""), 0);
    }

    #[test]
    fn integrity_states_round_trip_and_damaged_flags_are_corrupt() {
        // A record written before version 2: the pad is all zero.
        let legacy = PakEntry::default();
        assert_eq!(
            legacy.integrity(),
            Integrity::Legacy,
            "a zero pad is a legacy entry"
        );

        let mut entry = PakEntry {
            key: 3,
            compressed_size: 5,
            ..PakEntry::default()
        };
        entry.set_crc32(0xDEAD_BEEF);
        assert_eq!(entry.integrity(), Integrity::Checked(0xDEAD_BEEF));
        assert_eq!(&entry._pad[0..4], &0xDEAD_BEEFu32.to_le_bytes());
        assert_eq!(entry._pad[4], 1, "the flag marks the CRC as present");
        assert_eq!(entry._pad[5], 0, "the reserved byte stays zero");
        // The checksum survives serialization with the rest of the record.
        let read = PakEntry::from_bytes(&entry.to_bytes()).unwrap();
        assert_eq!(read, entry);
        assert_eq!(read.integrity(), Integrity::Checked(0xDEAD_BEEF));

        // A nonzero checksum with the flag clear is still legacy: the flag
        // decides, so a stale value can never be mistaken for a checksum.
        let mut stale = entry;
        stale._pad[4] = 0;
        assert_eq!(stale.integrity(), Integrity::Legacy);

        // A flag byte that is neither 0 nor 1, or a nonzero reserved byte,
        // is a damaged record: it must not be read as legacy (unchecked).
        let mut unknown_flag = entry;
        unknown_flag._pad[4] = 2;
        assert_eq!(unknown_flag.integrity(), Integrity::Corrupt);
        let mut reserved = entry;
        reserved._pad[5] = 1;
        assert_eq!(reserved.integrity(), Integrity::Corrupt);
        let mut legacy_reserved = legacy;
        legacy_reserved._pad[5] = 7;
        assert_eq!(legacy_reserved.integrity(), Integrity::Corrupt);
    }

    #[test]
    fn legacy_and_current_footers_parse_but_unknown_versions_do_not() {
        // Version 1: the layout before the CRC field.
        let mut legacy = PakFooter::new(2, 128, 2 * ENTRY_SIZE as u64, 16);
        legacy.version = PAK_VERSION_LEGACY;
        legacy.footer_checksum = legacy.computed_checksum();
        let bytes = legacy.to_bytes();
        assert_eq!(PakFooter::from_bytes(&bytes).unwrap(), legacy);
        legacy.validate().unwrap();
        let mut image = vec![0u8; 128 + 2 * ENTRY_SIZE];
        image.extend_from_slice(&bytes);
        assert_eq!(find_latest_footer(&image).unwrap().1, legacy);

        // Version 2 round-trips and is what new footers are.
        let current = PakFooter::new(2, 128, 2 * ENTRY_SIZE as u64, 16);
        assert_eq!(current.version, PAK_VERSION);
        let read = PakFooter::from_bytes(&current.to_bytes()).unwrap();
        assert_eq!(read, current);
        read.validate().unwrap();

        // A version from another build is rejected.
        let mut future = current;
        future.version = PAK_VERSION + 1;
        future.footer_checksum = future.computed_checksum();
        assert!(matches!(
            future.validate(),
            Err(PakError::UnsupportedVersion(version)) if version == PAK_VERSION + 1
        ));
    }

    #[test]
    fn toc_round_trips() {
        let entries: Vec<_> = (0..4)
            .map(|i| PakEntry {
                key: i,
                ..PakEntry::default()
            })
            .collect();
        let toc = serialize_toc(&entries);
        assert_eq!(parse_toc(&toc, 4).unwrap(), entries);
        assert!(parse_toc(&toc, 5).is_err());
    }

    #[test]
    fn empty_toc_round_trips() {
        let toc = serialize_toc(&[]);
        assert!(toc.is_empty());
        assert!(parse_toc(&toc, 0).unwrap().is_empty());

        let footer = PakFooter::new(0, 0, 0, 0);
        let (found, entries) = open_toc(&footer.to_bytes()).unwrap();
        assert_eq!(found, footer);
        assert!(entries.is_empty());
        assert!(entry_map(&entries).is_empty());
    }

    #[test]
    fn image_round_trips_through_open_toc() {
        let (data, entries) = build_pak(&[b"alpha", b"beta"]);
        let (pos, footer) = find_latest_footer(&data).unwrap();
        assert_eq!(pos, data.len() - FOOTER_SIZE);
        assert_eq!(footer.entry_count, entries.len() as u32);

        let (opened, parsed) = open_toc(&data).unwrap();
        assert_eq!(opened, footer);
        assert_eq!(parsed, entries);
        assert_eq!(entry_payload(&data, &parsed[0]).unwrap(), b"alpha");
        assert_eq!(entry_payload(&data, &parsed[1]).unwrap(), b"beta");
        // The payload is a slice of the mapped bytes, not a copy.
        assert_eq!(
            entry_payload(&data, &parsed[1]).unwrap().as_ptr(),
            data[entries[1].data_offset as usize..].as_ptr()
        );
        validate_entries(&parsed, data.len() as u64).unwrap();
    }

    #[test]
    fn corrupt_trailing_footer_recovers_previous_footer() {
        // Payload sizes are multiples of 8 so every footer lands on an
        // 8-byte boundary, where the backwards scan looks.
        let (mut data, mut entries) = build_pak(&[b"first!!!", b"second!!"]);
        let first_pos = data.len() - FOOTER_SIZE;
        let first_footer = PakFooter::from_bytes(&data[first_pos..]).unwrap();

        let second = append_pak(&mut data, &mut entries, b"third!!!");
        assert_eq!(find_latest_footer(&data).unwrap().1, second);

        // Tear the trailing footer's checksum: recovery finds the older one.
        let last = data.len() - 1;
        data[last] ^= 0xff;
        let torn = PakFooter::from_bytes(&data[data.len() - FOOTER_SIZE..]).unwrap();
        assert!(torn.validate().is_err());

        let (pos, footer) = find_latest_footer(&data).expect("previous footer");
        assert_eq!(pos, first_pos);
        assert_eq!(footer, first_footer);

        // The recovered TOC is still the old one and opens.
        let (opened, parsed) = open_toc(&data).unwrap();
        assert_eq!(opened, first_footer);
        assert_eq!(parsed.len(), 2);
    }

    #[test]
    fn truncated_file_has_no_footer() {
        let (data, _) = build_pak(&[b"hello!!!"]);
        // Cut inside the footer.
        let truncated = &data[..data.len() - 4];
        assert!(find_latest_footer(truncated).is_none());
        assert!(open_toc(truncated).is_err());
        // Shorter than a footer.
        let short = &data[..FOOTER_SIZE - 1];
        assert!(find_latest_footer(short).is_none());
        assert!(matches!(open_toc(short), Err(PakError::TooShort { .. })));
        // Empty input.
        assert!(find_latest_footer(&[]).is_none());
        assert!(matches!(open_toc(&[]), Err(PakError::TooShort { .. })));
    }

    #[test]
    fn index_out_of_bounds_is_rejected() {
        let footer = PakFooter::new(1, 4096, ENTRY_SIZE as u64, 0);
        assert!(matches!(
            footer.validate_index(256),
            Err(PakError::IndexOutOfBounds { .. })
        ));
        assert!(footer.validate_index(4096 + ENTRY_SIZE as u64).is_ok());

        // Overflowing offset + size saturates and is rejected too.
        let huge = PakFooter::new(1, u64::MAX - 4, ENTRY_SIZE as u64, 0);
        assert!(matches!(
            huge.validate_index(1024),
            Err(PakError::IndexOutOfBounds { .. })
        ));

        let mut data = vec![0u8; 256];
        data.extend_from_slice(&footer.to_bytes());
        // The only footer points outside the file, so it is not accepted.
        assert!(find_latest_footer(&data).is_none());
        assert!(matches!(open_toc(&data), Err(PakError::BadMagic)));
    }

    #[test]
    fn entry_payload_is_bounds_checked() {
        let data = [7u8; 16];
        let good = PakEntry {
            data_offset: 8,
            compressed_size: 8,
            ..PakEntry::default()
        };
        assert_eq!(entry_payload(&data, &good).unwrap(), &[7u8; 8]);

        let past_end = PakEntry {
            data_offset: 8,
            compressed_size: 9,
            ..PakEntry::default()
        };
        assert!(matches!(
            entry_payload(&data, &past_end),
            Err(PakError::IndexOutOfBounds { .. })
        ));
        assert!(matches!(
            past_end.validate_data(data.len() as u64),
            Err(PakError::IndexOutOfBounds { .. })
        ));

        let overflowing = PakEntry {
            data_offset: u64::MAX,
            compressed_size: u32::MAX,
            ..PakEntry::default()
        };
        assert!(entry_payload(&data, &overflowing).is_err());

        assert!(validate_entries(&[good], data.len() as u64).is_ok());
        assert!(validate_entries(&[good, past_end], data.len() as u64).is_err());
    }

    #[test]
    fn entry_map_keeps_the_last_record() {
        let first = PakEntry {
            key: 1,
            compressed_size: 1,
            ..PakEntry::default()
        };
        let second = PakEntry {
            key: 1,
            compressed_size: 2,
            ..PakEntry::default()
        };
        let third = PakEntry {
            key: 2,
            ..PakEntry::default()
        };
        let map = entry_map(&[first, second, third]);
        assert_eq!(map.len(), 2);
        assert_eq!(map[&1], second);
        assert_eq!(map[&2], third);
    }

    #[test]
    fn magic_garbage_is_not_a_footer() {
        let mut data = Vec::new();
        data.extend_from_slice(&PAK_MAGIC);
        data.extend_from_slice(&[0xa5; 64]);
        assert!(find_latest_footer(&data).is_none());
        assert!(matches!(open_toc(&data), Err(PakError::BadMagic)));

        // Magic alone is too short to hold a footer.
        assert!(find_latest_footer(&PAK_MAGIC).is_none());
    }

    #[test]
    fn alignment() {
        assert_eq!(align_up_64(0), 0);
        assert_eq!(align_up_64(1), 64);
        assert_eq!(align_up_64(64), 64);
        assert_eq!(align_up_64(65), 128);
    }
}
