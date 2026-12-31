use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::postings::{BITMAP, Postings, bitmap_bytes};
use super::{
    BLOCK, BUCKETS, DIRECTORY, EARLY, LATE, MAX_BUCKET, MAX_QUERY, MAX_SOURCE, PREFIX, identity,
    key,
};
use crate::error::{SearchResult, check_limit};
use crate::primitives::usize_to_u64;
use crate::search::write_varuint;
use crate::{Checksum, QztError, QztFileReader, ReadAt, SearchError};

// The high seven bits route to scratch files. Limit both skew and total spill.
const SHARDS: usize = 128;
const PER_SHARD: usize = BUCKETS / SHARDS;
const MAX_RECORDS: usize = 8 * 1024 * 1024;
const MAX_SCRATCH: u64 = 8 << 30;
type Record = [u8; 12];
const BATCH: usize = (64 * 1024) / size_of::<Record>();

/// Completed disk QZI build, counting unique (trigram, block) postings.
#[derive(Debug, Clone, Copy, Default)]
pub struct DiskQziStats {
    /// Number of distinct trigrams.
    pub terms: u64,
    /// Total number of posting IDs.
    pub postings: u64,
    /// Final sidecar length in bytes.
    pub index_bytes: u64,
    /// Total spill bytes, excluding the final sidecar and filesystem overhead.
    pub scratch_bytes: u64,
}

// Result::map_err passes the owned I/O error.
#[allow(clippy::needless_pass_by_value)]
fn io(error: std::io::Error) -> SearchError {
    SearchError::Sidecar(QztError::Io(error.kind()))
}

struct Shard {
    file: File,
    pending: Vec<Record>,
    count: usize,
    digest: blake3::Hasher,
}

impl Shard {
    fn new(parent: &Path) -> SearchResult<Self> {
        Ok(Self {
            file: tempfile::tempfile_in(parent).map_err(io)?,
            pending: Vec::with_capacity(BATCH),
            count: 0,
            digest: blake3::Hasher::new(),
        })
    }

    // Hash the exact bytes written, once per batch instead of per posting.
    fn flush(&mut self) -> SearchResult<()> {
        let bytes = self.pending.as_flattened();
        self.file.write_all(bytes).map_err(io)?;
        self.digest.update(bytes);
        self.pending.clear();
        Ok(())
    }

    fn sorted(mut self) -> SearchResult<Vec<Record>> {
        self.flush()?;
        self.file.rewind().map_err(io)?;
        let mut records = vec![[0; 12]; self.count];
        self.file
            .read_exact(records.as_flattened_mut())
            .map_err(io)?;
        if blake3::hash(records.as_flattened()) != self.digest.finalize() {
            return Err(SearchError::Sidecar(QztError::ContainerCorrupt));
        }
        // Blocks spill in increasing order, once per key per block. A stable
        // key-only sort keeps IDs ordered without comparing the posting bytes.
        records.sort_by(|a, b| a[..8].cmp(&b[..8]));
        Ok(records)
    }
}

fn spill(
    keys: &mut Vec<u64>,
    edges: &mut Vec<(u64, u32)>,
    block: u32,
    shards: &mut [Shard],
    stats: &mut DiskQziStats,
) -> SearchResult<()> {
    keys.sort_unstable();
    keys.dedup();
    stats.postings += usize_to_u64(keys.len())?;
    stats.scratch_bytes = stats.postings * 12;
    check_limit(
        "index_build",
        "scratch_bytes",
        MAX_SCRATCH,
        stats.scratch_bytes,
    )?;
    // At most 512 edge starts. Merge them in key order, including keys
    // occurring on both edges, without hashing every interior posting.
    edges.sort_unstable();
    let mut flags = edges.drain(..).peekable();
    for k in keys.drain(..) {
        let mut record = [0; 12];
        record[..8].copy_from_slice(&k.to_be_bytes());
        let mut posting = block << 2;
        while let Some((_, flag)) = flags.next_if(|&(key, _)| key == k) {
            posting |= flag;
        }
        record[8..].copy_from_slice(&posting.to_be_bytes());
        let shard = &mut shards[usize::from(record[0] >> 1)];
        shard.count += 1;
        check_limit(
            "index_build",
            "shard_records",
            usize_to_u64(MAX_RECORDS)?,
            usize_to_u64(shard.count)?,
        )?;
        shard.pending.push(record);
        if shard.pending.len() == BATCH {
            shard.flush()?;
        }
    }
    debug_assert!(flags.next().is_none());
    Ok(())
}

fn remember(k: u64, block: u32, recent: &mut [(u64, u32)], keys: &mut Vec<u64>) {
    let [hi, lo, ..] = k.to_be_bytes();
    let slot = &mut recent[super::bucket(hi, lo)];
    if *slot != (k, block) {
        *slot = (k, block);
        keys.push(k);
    }
}

// The two preceding bytes are included in the ASCII check. A non-ASCII
// predecessor or a chunk boundary must go through the scalar carry below.
const LANES: usize = 16;
fn ascii_keys(bytes: &[u8; LANES + 2]) -> [u64; LANES] {
    std::array::from_fn(|i| {
        key(
            char::from(bytes[i]),
            char::from(bytes[i + 1]),
            char::from(bytes[i + 2]),
        )
    })
}

fn partition<R: ReadAt>(
    reader: &QztFileReader<R>,
    shards: &mut [Shard],
    stats: &mut DiskQziStats,
) -> SearchResult<()> {
    let mut digest = blake3::Hasher::new();
    let mut keys = Vec::new();
    let mut edges = Vec::new();
    // A hit proves this exact key was already queued in the current block.
    // Collisions can only add duplicates, removed by the bounded block sort.
    let mut recent = vec![(0_u64, u32::MAX); BUCKETS];
    // Carry two scalars across both chunk and block boundaries. Attribute
    // each trigram to its first byte, even when the third scalar is elsewhere.
    let mut previous = [(0_u64, '\0'); 2];
    let mut seen = 0;
    let mut block = 0_u32;
    for entry in &reader.skeleton_details().chunk_entries {
        let bytes = reader.decode_entry(entry)?;
        digest.update(&bytes);
        let text = std::str::from_utf8(&bytes).map_err(|_| QztError::InvalidUtf8)?;
        let mut cursor = 0;
        while cursor < bytes.len() {
            let at = entry.logical_offset + usize_to_u64(cursor)?;
            // Only batch starts strictly inside one block. Its first 256
            // starts always pass through the block transition and flag logic.
            if bytes[cursor].is_ascii()
                && cursor >= 2
                && (MAX_QUERY + 2..=BLOCK - MAX_QUERY - LANES as u64).contains(&(at % BLOCK))
            {
                if let Some(group) = bytes[cursor - 2..]
                    .first_chunk::<{ LANES + 2 }>()
                    .filter(|g| g.is_ascii())
                {
                    for k in ascii_keys(group) {
                        remember(k, block, &mut recent, &mut keys);
                    }
                    let end = at + LANES as u64;
                    previous = [
                        (end - 2, char::from(group[LANES])),
                        (end - 1, char::from(group[LANES + 1])),
                    ];
                    cursor += LANES;
                    continue;
                }
            }
            let c = text[cursor..].chars().next().ok_or(QztError::InvalidUtf8)?;
            cursor += c.len_utf8();
            let [(start, a), (_, b)] = previous;
            previous = [previous[1], (at, c)];
            if seen < 2 {
                seen += 1;
                continue;
            }
            if start / BLOCK != u64::from(block) {
                spill(&mut keys, &mut edges, block, shards, stats)?;
                block =
                    u32::try_from(start / BLOCK).map_err(|_| QztError::ResourceLimitExceeded)?;
            }
            let k = key(a, b, c);
            remember(k, block, &mut recent, &mut keys);
            // A repeated key can acquire a new edge flag even on a cache hit.
            let offset = start % BLOCK;
            if offset < MAX_QUERY {
                edges.push((k, EARLY));
            } else if offset >= BLOCK - MAX_QUERY {
                edges.push((k, LATE));
            }
        }
    }
    if Checksum::from_hasher(&digest) != reader.skeleton_details().metadata.original_checksum {
        return Err(QztError::UncompressedChunkChecksumMismatch.into());
    }
    spill(&mut keys, &mut edges, block, shards, stats)
}

fn encode(
    records: &[Record],
    bitmap_len: usize,
    page: &mut Vec<u8>,
    terms: &mut u64,
) -> SearchResult<()> {
    page.clear();
    for list in records.chunk_by(|a, b| a[..8] == b[..8]) {
        *terms += 1;
        page.extend_from_slice(&list[0][..8]);
        let size_at = page.len();
        page.extend_from_slice(&[0; 4]);
        let ids = list
            .iter()
            .map(|r| u64::from(u32::from_be_bytes([r[8], r[9], r[10], r[11]])));
        // Each delta needs at least one byte. Only switch when the bitmap
        // wins even against that lower bound, without encoding twice.
        let tag = if list.len() > bitmap_len {
            let start = page.len();
            if start + bitmap_len > MAX_BUCKET {
                return Err(QztError::ResourceLimitExceeded.into());
            }
            page.resize(start + bitmap_len, 0);
            Postings::pack(ids).write_bitmap(&mut page[start..])?;
            BITMAP
        } else {
            let mut prior = 0;
            for id in ids {
                write_varuint(id - prior, page);
                prior = id;
                if page.len() > MAX_BUCKET {
                    return Err(QztError::ResourceLimitExceeded.into());
                }
            }
            0
        };
        let size =
            u32::try_from(page.len() - size_at - 4).map_err(|_| QztError::ResourceLimitExceeded)?;
        page[size_at..size_at + 4].copy_from_slice(&(tag | size).to_le_bytes());
    }
    Ok(())
}

// Never keep more records in flight than the existing single-shard limit.
// Large or skewed partitions can occupy the entire budget on their own.
const MAX_WORKERS: usize = 4;
const MIN_PARALLEL_POSTINGS: u64 = 1 << 20;

fn encode_shard(
    (id, shard): (usize, Shard),
    bitmap_len: usize,
    mut emit: impl FnMut(&[u8]) -> SearchResult<()>,
) -> SearchResult<u64> {
    let sorted = shard.sorted()?;
    let mut rest = sorted.as_slice();
    let mut page = Vec::new();
    let mut terms = 0;
    for bucket in id * PER_SHARD..(id + 1) * PER_SHARD {
        let n = rest.partition_point(|r| super::bucket(r[0], r[1]) == bucket);
        encode(&rest[..n], bitmap_len, &mut page, &mut terms)?;
        rest = &rest[n..];
        emit(&page)?;
    }
    Ok(terms)
}

fn write_shards(
    shards: Vec<Shard>,
    bitmap_len: usize,
    workers: usize,
    mut emit: impl FnMut(&[u8]) -> SearchResult<()>,
) -> SearchResult<u64> {
    let mut pending = shards.into_iter().enumerate().peekable();
    let mut terms = 0;
    while let Some(first) = pending.next() {
        // The caller streams the first shard. Only buffer later shards,
        // at most 16 encoded bytes per record (12-byte header + 4-byte ID).
        let mut budget = (MAX_RECORDS - first.1.count).min(MAX_RECORDS / 2);
        std::thread::scope(|scope| -> SearchResult<()> {
            let mut jobs = Vec::new();
            while jobs.len() + 1 < workers {
                let Some(next) = pending.next_if(|(_, shard)| shard.count <= budget) else {
                    break;
                };
                budget -= next.1.count;
                let job = std::thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let mut pages = Vec::with_capacity(PER_SHARD);
                        let count = encode_shard(next, bitmap_len, |page| {
                            pages.push(Box::<[u8]>::from(page));
                            Ok(())
                        })?;
                        Ok::<_, SearchError>((count, pages))
                    })
                    .map_err(io)?;
                jobs.push(job);
            }
            terms += encode_shard(first, bitmap_len, &mut emit)?;
            // File offsets and the directory digest depend on shard order.
            for job in jobs {
                let (count, pages) = job
                    .join()
                    .map_err(|_| io(std::io::Error::other("QZI worker panicked")))??;
                terms += count;
                for page in pages {
                    emit(&page)?;
                }
            }
            Ok(())
        })?;
    }
    Ok(terms)
}

/// Builds a Unicode trigram disk QZI next to the requested destination.
/// Requires a trusted writable directory. Never replaces an existing path.
/// Uses 128 temporary partitions and a separate file for atomic publication.
///
/// # Errors
///
/// Fails on source integrity/UTF-8 errors, I/O or worker startup errors, or budget exhaustion
/// (64 GiB source, 8 GiB spill, 8 Mi records per partition, 4 MiB per bucket).
/// No partial index is published on build failure.
pub fn build_disk_qzi<R: ReadAt>(
    reader: &QztFileReader<R>,
    path: impl AsRef<Path>,
) -> std::result::Result<DiskQziStats, SearchError> {
    let path = path.as_ref();
    if path.try_exists().map_err(io)? {
        return Err(io(std::io::ErrorKind::AlreadyExists.into()));
    }
    check_limit(
        "index_build",
        "source_bytes",
        MAX_SOURCE,
        reader.info().original_size,
    )?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut out = tempfile::NamedTempFile::new_in(parent).map_err(io)?;
    let mut shards = (0..SHARDS)
        .map(|_| Shard::new(parent))
        .collect::<SearchResult<Vec<_>>>()?;
    let mut stats = DiskQziStats::default();
    partition(reader, &mut shards, &mut stats)?;
    let mut header = identity(reader)?;
    stats.index_bytes = usize_to_u64(PREFIX)?;
    out.seek(SeekFrom::Start(stats.index_bytes)).map_err(io)?;
    let bitmap_len = bitmap_bytes(reader.info().original_size.div_ceil(BLOCK))?;
    let workers = if stats.postings >= MIN_PARALLEL_POSTINGS {
        std::thread::available_parallelism()
            .map_err(io)?
            .get()
            .min(MAX_WORKERS)
    } else {
        1
    };
    stats.terms = write_shards(shards, bitmap_len, workers, |page| {
        out.write_all(page).map_err(io)?;
        stats.index_bytes += usize_to_u64(page.len())?;
        header.extend_from_slice(&stats.index_bytes.to_le_bytes());
        header.extend_from_slice(blake3::hash(page).as_bytes());
        Ok(())
    })?;
    debug_assert_eq!(header.len(), DIRECTORY);
    let digest = blake3::hash(&header);
    out.rewind().map_err(io)?;
    out.write_all(&header).map_err(io)?;
    out.write_all(digest.as_bytes()).map_err(io)?;
    out.as_file().sync_all().map_err(io)?;
    out.persist_noclobber(path).map_err(|e| io(e.error))?;
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_lanes_match_scalar_keys() {
        for seed in 0_u8..=127 {
            let mut n = seed;
            let bytes = std::array::from_fn(|_| {
                n = n.wrapping_mul(37).wrapping_add(11) & 127;
                n
            });
            for (k, w) in ascii_keys(&bytes).into_iter().zip(bytes.windows(3)) {
                assert_eq!(k, key(w[0].into(), w[1].into(), w[2].into()));
            }
        }
    }

    #[test]
    fn workers_preserve_bucket_order_and_propagate_errors() {
        let dir = tempfile::tempdir().unwrap();
        let make_shards = || {
            let mut shards: Vec<_> = (0..5).map(|_| Shard::new(dir.path()).unwrap()).collect();
            // Mix empty pages, bitmaps and delta lists across two batches.
            for block in 0..32 {
                let mut keys = vec![0, 1 << 57, 3 << 57, 4 << 57];
                if block == 0 {
                    keys.push(1 << 56);
                    keys.push((3 << 57) + 1);
                }
                spill(
                    &mut keys,
                    &mut Vec::new(),
                    block,
                    &mut shards,
                    &mut DiskQziStats::default(),
                )
                .unwrap();
            }
            shards
        };
        let encode_pages = |workers| {
            let mut pages = Vec::new();
            let terms = write_shards(make_shards(), bitmap_bytes(32).unwrap(), workers, |page| {
                pages.push(page.to_vec());
                Ok(())
            })
            .unwrap();
            assert_eq!(terms, 6);
            assert_eq!(pages.len(), 5 * PER_SHARD);
            pages
        };
        assert_eq!(encode_pages(1), encode_pages(4));

        let mut shards = make_shards();
        shards[1].digest.update(b"corrupt");
        assert!(matches!(
            write_shards(shards, 24, 4, |_| Ok(())),
            Err(SearchError::Sidecar(QztError::ContainerCorrupt))
        ));
        assert!(matches!(
            write_shards(make_shards(), 24, 4, |_| Err(io(
                std::io::ErrorKind::WriteZero.into()
            ))),
            Err(SearchError::Sidecar(QztError::Io(
                std::io::ErrorKind::WriteZero
            )))
        ));
    }

    #[test]
    fn spill_checks_both_full_and_partial_batches() {
        let dir = tempfile::tempdir().unwrap();
        for corrupt in [false, true] {
            // These keys all route to shard zero. Leave one record pending.
            let mut shard = Shard::new(dir.path()).unwrap();
            let mut keys = (0..=BATCH as u64).collect();
            spill(
                &mut keys,
                &mut Vec::new(),
                0,
                std::slice::from_mut(&mut shard),
                &mut DiskQziStats::default(),
            )
            .unwrap();
            assert_eq!(shard.pending.len(), 1);
            if corrupt {
                shard.file.rewind().unwrap();
                shard.file.write_all(&[1]).unwrap();
                shard.file.seek(SeekFrom::End(0)).unwrap();
                assert!(matches!(
                    shard.sorted(),
                    Err(SearchError::Sidecar(QztError::ContainerCorrupt))
                ));
            } else {
                assert_eq!(shard.sorted().unwrap().len(), BATCH + 1);
            }
        }
    }
}
