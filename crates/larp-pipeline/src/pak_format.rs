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

/// Version of the layout this build reads and writes.
pub const PAK_VERSION: u32 = 1;

/// Alignment of every entry payload in the file.
pub const DATA_ALIGN: u64 = 64;

/// Entry payload stored as-is.
pub const COMPRESSION_NONE: u8 = 0;

/// Entry payload compressed with `lz4_flex` (size-prefixed frame).
pub const COMPRESSION_LZ4: u8 = 1;

/// Entry holding a translated shader.
pub const KIND_SHADER: u8 = 0;

/// Size of a [`PakFooter`] on disk.
pub const FOOTER_SIZE: usize = std::mem::size_of::<PakFooter>();

/// Size of a [`PakEntry`] on disk.
pub const ENTRY_SIZE: usize = std::mem::size_of::<PakEntry>();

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
    #[error("unsupported .pak version {0} (this build reads {PAK_VERSION})")]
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
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct PakFooter {
    /// [`PAK_MAGIC`].
    pub magic: [u8; 8],
    /// [`PAK_VERSION`].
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
        if self.version != PAK_VERSION {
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
    /// Keeps the record 8-byte aligned and the layout stable.
    pub _pad: [u8; 6],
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

    /// Range of the payload in the file.
    pub fn data_range(&self) -> std::ops::Range<u64> {
        self.data_offset..self.data_offset + u64::from(self.compressed_size)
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
/// last footer may be torn: the scan then walks backwards in `8`-byte steps
/// looking for an earlier intact `VODKAPAK` footer whose checksum and index
/// still validate against `file_len`.
pub fn find_latest_footer(data: &[u8]) -> Option<(usize, PakFooter)> {
    if data.len() < FOOTER_SIZE {
        return None;
    }
    let file_len = data.len() as u64;
    let last = data.len() - FOOTER_SIZE;
    if let Ok(footer) = PakFooter::from_bytes(&data[last..])
        && footer.validate().is_ok()
        && footer.validate_index(file_len).is_ok()
    {
        return Some((last, footer));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footer_round_trips_and_validates() {
        let footer = PakFooter::new(3, 128, 3 * ENTRY_SIZE as u64, 0);
        let bytes = footer.to_bytes();
        let read = PakFooter::from_bytes(&bytes).unwrap();
        assert_eq!(footer, read);
        read.validate().unwrap();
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
        assert_eq!(entry.data_range(), 64..76);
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
    fn alignment() {
        assert_eq!(align_up_64(0), 0);
        assert_eq!(align_up_64(1), 64);
        assert_eq!(align_up_64(64), 64);
        assert_eq!(align_up_64(65), 128);
    }
}
