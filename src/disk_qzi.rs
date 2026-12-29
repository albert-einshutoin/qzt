//! Fixed-block disk QZI. No legacy decoder or container handle is retained.

mod build;
pub use build::{DiskQziStats, build_disk_qzi};

use crate::error::{SearchResult, check_limit};
use crate::primitives::{read_u32_le, read_u64_le, u64_to_usize, usize_to_u64};
use crate::reader::ChunkDecodeCache;
use crate::search::{chunk_span_for_range, decode_delta_varint_u64_with_limit};
use crate::{QztError, QztFileReader, ReadAt, SearchError, SearchHit};
use std::collections::BTreeSet;
use std::path::Path;

const MAGIC: &[u8; 8] = b"QZIDSK01";
const BLOCK: u64 = 65536;
const MAX_QUERY: u64 = 256;
const EARLY: u32 = 1;
const LATE: u32 = 2;
const MAX_IDS: u64 = 10_000_000;
const MAX_SOURCE: u64 = 64 << 30;
const MAX_BUCKET: usize = 4 << 20;
const BUCKETS: usize = 1 << 14;
const DIRECTORY: usize = 64 + BUCKETS * 40;
const PREFIX: usize = DIRECTORY + 32;
const CORRUPT: SearchError = SearchError::Sidecar(QztError::ContainerCorrupt);

// Three 21-bit scalars and an odd multiplier give a collision-free permutation.
// The high bits distribute common ASCII prefixes among disk buckets.
fn key(a: char, b: char, c: char) -> u64 {
    ((u64::from(a) << 42) | (u64::from(b) << 21) | u64::from(c)).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

fn bucket(a: u8, b: u8) -> usize {
    usize::from(u16::from_be_bytes([a, b]) >> 2)
}

fn identity<R: ReadAt>(reader: &QztFileReader<R>) -> crate::Result<Vec<u8>> {
    let info = reader.info();
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&info.original_size.to_le_bytes());
    bytes.extend_from_slice(&info.container_id);
    bytes.extend_from_slice(&reader.footer_checksum()?.value);
    Ok(bytes)
}

/// Sorted unique 64 KiB logical block IDs containing starts of one trigram
/// according to the index. Neither occurrences nor coverage are verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnverifiedPostings {
    /// Zero-based block IDs. A trigram may extend beyond its starting block.
    pub block_ids: Vec<u64>,
}

/// Unverified candidate window in original bytes. Neighboring windows may
/// overlap to cover matches spanning a block boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnverifiedRange {
    /// Start of the block that owns potential match starts.
    pub logical_offset: u64,
    /// Bytes to inspect, including the clipped query-length-minus-one suffix.
    pub byte_length: u64,
}

/// Disk-backed Unicode trigram QZI, distinct from QZI v1/v2. Opening reads
/// only the fixed directory. Each lookup checks the selected bucket's digest.
/// Digest checks do not attest index completeness or external provenance.
pub struct DiskQzi<R> {
    source: R,
    directory: Vec<u8>,
    size: u64,
}

#[cfg(any(unix, windows))]
impl DiskQzi<crate::sidecar::SidecarFile> {
    /// Opens a disk QZI file against already-open QZT metadata.
    ///
    /// # Errors
    ///
    /// Fails on I/O errors or any error from [`Self::open_read_at`].
    pub fn open_path<C: ReadAt>(
        path: impl AsRef<Path>,
        reader: &QztFileReader<C>,
    ) -> SearchResult<Self> {
        let (file, len) = crate::io::open_file_with_len(path)
            .map_err(|e| SearchError::Sidecar(QztError::Io(e.kind())))?;
        #[cfg(windows)]
        let file = std::sync::Mutex::new(file);
        Self::open_read_at(file, len, reader)
    }
}

fn read<R: ReadAt>(source: &R, offset: u64, buf: &mut [u8]) -> SearchResult<()> {
    source
        .read_exact_at(offset, buf)
        .map_err(|e| SearchError::Sidecar(QztError::Io(e.kind())))
}

fn check_binding<C: ReadAt>(directory: &[u8], reader: &QztFileReader<C>) -> SearchResult<()> {
    if directory[..64] != identity(reader)? {
        return Err(SearchError::SidecarMismatch(QztError::ContainerCorrupt));
    }
    Ok(())
}

impl<R: ReadAt> DiskQzi<R> {
    /// Number of original bytes per posting block.
    pub const BLOCK_BYTES: u64 = BLOCK;

    /// Opens a positioned index of exactly the declared length. Binds the source
    /// ID, size and footer digest using cached metadata. No QZT chunks are read.
    ///
    /// # Errors
    ///
    /// Rejects unsupported formats, invalid bounds, directory corruption, I/O
    /// errors and mismatched source metadata. Bucket checks are lazy.
    pub fn open_read_at<C: ReadAt>(
        source: R,
        len: u64,
        reader: &QztFileReader<C>,
    ) -> SearchResult<Self> {
        let mut directory = vec![0; PREFIX];
        if len < 8 {
            return Err(CORRUPT);
        }
        read(&source, 0, &mut directory[..8])?;
        if &directory[..8] != MAGIC {
            return Err(SearchError::Sidecar(QztError::UnsupportedVersion));
        }
        if len < usize_to_u64(PREFIX)? {
            return Err(CORRUPT);
        }
        read(&source, 8, &mut directory[8..])?;
        if blake3::hash(&directory[..DIRECTORY]).as_bytes() != &directory[DIRECTORY..] {
            return Err(CORRUPT);
        }
        check_binding(&directory, reader)?;
        let size = reader.info().original_size;
        check_limit("index_open", "source_bytes", MAX_SOURCE, size)?;
        let mut start = usize_to_u64(PREFIX)?;
        for entry in directory[64..DIRECTORY].chunks_exact(40) {
            let end = read_u64_le(&entry[..8])?;
            if end.checked_sub(start).is_none_or(|n| n > MAX_BUCKET as u64) || end > len {
                return Err(CORRUPT);
            }
            start = end;
        }
        if start != len {
            return Err(CORRUPT);
        }
        Ok(Self {
            source,
            directory,
            size,
        })
    }

    fn lookup(&self, k: u64, budget: &mut QueryBudget) -> SearchResult<Vec<u64>> {
        let bytes = k.to_be_bytes();
        let index = bucket(bytes[0], bytes[1]);
        let pos = 64 + index * 40;
        let start = if index == 0 {
            usize_to_u64(PREFIX)?
        } else {
            read_u64_le(&self.directory[pos - 40..pos - 32])?
        };
        let end = read_u64_le(&self.directory[pos..pos + 8])?;
        budget.bytes += end - start;
        check_limit("query", "index_bytes", 128 << 20, budget.bytes)?;
        let mut page = vec![0; u64_to_usize(end - start)?];
        if !page.is_empty() {
            read(&self.source, start, &mut page)?;
        }
        if blake3::hash(&page).as_bytes() != &self.directory[pos + 8..pos + 40] {
            return Err(CORRUPT);
        }
        let mut rest = page.as_slice();
        let mut last = None;
        let mut found = Vec::new();
        let blocks = self.size.div_ceil(BLOCK);
        while !rest.is_empty() {
            let (head, data) = rest.split_at_checked(12).ok_or(CORRUPT)?;
            let term = &head[..8];
            let n = read_u32_le(&head[8..])? as usize;
            if n == 0 || last.is_some_and(|prev| prev >= term) || bucket(term[0], term[1]) != index
            {
                return Err(CORRUPT);
            }
            last = Some(term);
            let (list, tail) = data.split_at_checked(n).ok_or(CORRUPT)?;
            rest = tail;
            if term == bytes {
                found = decode_delta_varint_u64_with_limit(list, blocks.min(MAX_IDS - budget.ids))
                    .map_err(SearchError::Sidecar)?;
                if found.last().is_none_or(|&id| id >> 2 >= blocks)
                    || found.windows(2).any(|w| w[0] >> 2 == w[1] >> 2)
                {
                    return Err(CORRUPT);
                }
                budget.ids += usize_to_u64(found.len())?;
            }
        }
        Ok(found)
    }

    /// Fetches one trigram's posting list using only the index.
    ///
    /// # Errors
    ///
    /// Requires exactly three Unicode scalars. Fails on I/O, integrity or
    /// posting decode errors. An absent key returns an empty list.
    pub fn postings(&self, trigram: &str) -> SearchResult<UnverifiedPostings> {
        let mut chars = trigram.chars();
        let (Some(a), Some(b), Some(c), None) =
            (chars.next(), chars.next(), chars.next(), chars.next())
        else {
            return Err(QztError::UnsupportedIndexMode("expected exactly three scalars").into());
        };
        let mut block_ids = self.lookup(key(a, b, c), &mut QueryBudget::default())?;
        for id in &mut block_ids {
            *id >>= 2;
        }
        Ok(UnverifiedPostings { block_ids })
    }

    /// Returns unverified byte windows using only the index. The first
    /// trigram owns the start. Each remaining trigram must occur in the same
    /// or next block since the entire query is shorter than one block.
    ///
    /// # Errors
    ///
    /// Requires at least three scalars and at most 256 UTF-8 bytes. Returns
    /// errors on invalid index data, I/O or over 128 MiB bucket reads or
    /// 10 million decoded IDs. No short-query scan fallback.
    pub fn candidates(&self, query: &str) -> SearchResult<Vec<UnverifiedRange>> {
        let length = usize_to_u64(query.len())?;
        check_limit("query", "max_query_bytes", MAX_QUERY, length)?;
        let chars: Vec<_> = query.chars().collect();
        let mut terms = chars.windows(3).map(|s| key(s[0], s[1], s[2]));
        let first = terms.next().ok_or(QztError::UnsupportedIndexMode(
            "expected at least three scalars",
        ))?;
        let mut budget = QueryBudget::default();
        let mut ids = self.lookup(first, &mut budget)?;
        let mut seen = BTreeSet::from([first]);
        for term in terms {
            if ids.is_empty() {
                break;
            }
            if !seen.insert(term) {
                continue;
            }
            let other = self.lookup(term, &mut budget)?;
            let mut n = 0;
            ids.retain(|&posting| {
                let id = posting >> 2;
                while n < other.len() && other[n] >> 2 < id {
                    n += 1;
                }
                other.get(n).is_some_and(|&next| {
                    next >> 2 == id
                        || (posting & u64::from(LATE) != 0
                            && next >> 2 == id + 1
                            && next & u64::from(EARLY) != 0)
                })
            });
        }
        Ok(ids
            .into_iter()
            .filter_map(|id| {
                let start = (id >> 2) * BLOCK;
                (self.size - start >= length).then_some(UnverifiedRange {
                    logical_offset: start,
                    byte_length: (BLOCK + length - 1).min(self.size - start),
                })
            })
            .collect())
    }

    /// Visits overlapping literal matches in logical order, once per start.
    /// Only matching bytes in decoded and integrity-checked QZT chunks yield
    /// hits. This verifies individual hits, not completeness of an external index.
    /// Returns the number of physically decoded bytes, including cache misses.
    ///
    /// # Errors
    ///
    /// Returns candidate, source binding, read, or integrity errors and stops
    /// before exceeding the physical decode budget. On error any earlier
    /// callbacks represent only partial results.
    pub fn visit_matches<C: ReadAt>(
        &self,
        reader: &QztFileReader<C>,
        query: &str,
        max_decode_bytes: u64,
        mut visit: impl FnMut(SearchHit),
    ) -> SearchResult<u64> {
        check_binding(&self.directory, reader)?;
        let mut cache = ChunkDecodeCache::new();
        let entries = &reader.skeleton_details().chunk_entries;
        let needle = query.as_bytes();
        for range in self.candidates(query)? {
            let start = range.logical_offset;
            let (first, end) = chunk_span_for_range(entries, start, start + range.byte_length)?;
            if cache
                .search_limit_for_span(entries, first, end, max_decode_bytes, u64::MAX)?
                .is_some()
            {
                return Err(QztError::ResourceLimitExceeded.into());
            }
            let bytes = reader.read_range_cached(start, range.byte_length, &mut cache)?;
            // Each window contains exactly enough lookahead for the final
            // owned start, so the overlapping suffix cannot yield duplicates.
            for (i, span) in bytes.windows(needle.len()).enumerate() {
                // Three scalars guarantee at least three bytes. A fixed-width
                // prefix check avoids a variable-length comparison at every
                // offset, even when byte three falls inside a UTF-8 scalar.
                if span[..3] == needle[..3] && span[3..] == needle[3..] {
                    visit(SearchHit {
                        logical_offset: start + usize_to_u64(i)?,
                        byte_length: usize_to_u64(query.len())?,
                        chunk_start: first,
                        chunk_end: end,
                        score: None,
                        source: "verified_original_bytes",
                    });
                }
            }
        }
        Ok(cache.physical_decoded_bytes())
    }
}

#[derive(Default)]
struct QueryBudget {
    bytes: u64,
    ids: u64,
}
