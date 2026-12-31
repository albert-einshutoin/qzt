# Disk QZI for large UTF-8 sources

The Rust API in pre.11 indexes case-sensitive, overlapping Unicode
trigrams across lines and QZT chunks. Use it when a complete in-memory
dictionary and posting map would exceed the grouped builder's budget. Keep
the QZT as the source of truth. Protect the index and scratch directory like
the original text because trigrams and their locations reveal content.

```rust
use qzt::{DiskQzi, QztFileReader, build_disk_qzi};

fn search() -> Result<(), Box<dyn std::error::Error>> {
    let reader = QztFileReader::open_path("archive.qzt")?;
    // Build once in a trusted directory. The destination must be new.
    let path = "archive.disk.qzi";
    let stats = build_disk_qzi(&reader, path)?;
    let index = DiskQzi::open_path(path, &reader)?;

    let postings = index.postings("arc")?;
    let candidates = index.candidates("archive")?;
    println!("{} terms, {} start blocks, {} unverified windows",
             stats.terms, postings.block_ids.len(), candidates.len());

    let decoded = index.visit_matches(&reader, "archive", 256 << 20, |hit| {
        println!("verified at byte {}", hit.logical_offset);
    })?;
    println!("{} original bytes decoded", decoded);
    Ok(())
}
```

## Lookup contract

- Open an existing index with `open_path` or `open_read_at(source, len, &reader)`.
  Opening binds the original length, container ID and footer digest to cached
  QZT metadata. The index retains only its own reader and directory. Opening
  the QZT itself reads metadata separately.
- `postings` takes exactly three Unicode scalars. `UnverifiedPostings.block_ids`
  gives sorted, unique, zero-based 65,536-byte blocks containing trigram
  starts. There is no normalization or case folding.
- `candidates` accepts at least three scalars and at most 256 UTF-8 bytes.
  Each `UnverifiedRange` begins at the logical byte offset of a possible
  start block. Read `byte_length` bytes from there, including up to query
  length minus one extra bytes, clipped at EOF. Adjacent windows can overlap.
  A window may start or end inside a UTF-8 scalar. Handle it as bytes.
- The first trigram owns the start. Each other distinct trigram must occur
  in that block or, for a start in the final 256 bytes, in the first 256
  bytes of the next block. A query fits within two blocks. The flags record
  possible edge starts, so this test preserves cross-boundary matches while
  allowing false positives from different occurrences or ordering.
- Both lookups use index reads only. An absent key yields an empty list.
  Invalid queries, exhausted budgets and failed integrity checks return
  errors. There is no scan on error or short query.
- `visit_matches` rechecks the binding and candidates, decodes intersecting
  chunks with the reader's cache and integrity checks, and reports overlapping
  literal `SearchHit`s in byte order, once per start. The chunk span covers
  the window. Only these hits have `verified_original_bytes` provenance.
  Budget in physically decoded original bytes, including repeated decodes.
  Discard partial callback output on error. A valid digest does not establish
  provenance or completeness. An untrusted producer can omit true matches.
  Rebuild from a trusted QZT if completeness matters.

## Storage and limits

The current writer emits `QZIDSK02`. The reader accepts that magic and the
delta-only `QZIDSK01` emitted by pre.10. It checks the version before reading
the directory. Both encodings use the same candidate and verification code.
A pre.10 reader rejects the new magic. To upgrade, update readers before
rebuilding the index from the trusted QZT. Keep the old file while consumers
still need pre.10. The CLI and grouped builders continue to use
[QZI v1/v2](QZI_v0.1_Sidecar_Spec.md) and reject disk QZI. The QZT container
does not change.

Construction decodes one chunk at a time and checks the original digest.
Within a block it batches 16 overlapping trigrams when all 18 bytes are
ASCII and the starts are away from the edges. Scalar processing carries
the last two characters across batches, chunk boundaries and block edges.
It deduplicates one logical block at a time. A fixed table skips repeated
keys within a block before sorting. Bucket collisions still go through exact
deduplication, and every edge occurrence contributes its flags. The writer
batches 12-byte records into 128 temporary files and checks each partition
digest before sorting. Blocks arrive in increasing order, so a stable sort by
trigram alone preserves posting order.

For at least 1,048,576 postings the builder sorts and encodes consecutive
partitions on up to four threads including the caller, subject to available
parallelism. Smaller builds run on the caller alone. Each batch holds at
most 8,388,608 records in total (96 MiB). The caller streams its own pages
and writes the other results in partition order. Those other partitions
share a limit of 4,194,304 records, at most 64 MiB of encoded payload.
An oversized partition within the per-partition limit runs alone when
necessary. Failure to determine parallelism or start a worker fails the build.

Allow additional memory for stable sort buffers, pages and thread stacks,
129 open files per build plus reader and process overhead, and space beside
the output for both scratch and final files.
Publication uses a synced temporary file and refuses to overwrite a path.

| Resource | Inclusive limit |
|---|---:|
| Original bytes | 64 GiB |
| Total partition data | 8 GiB |
| Records per partition | 8,388,608 (96 MiB) |
| Encoded bucket | 4 MiB |
| Bucket bytes read per query | 128 MiB |
| Posting IDs decoded per query | 10,000,000 |

Skew and vocabulary can exhaust these limits before the source limit.
Memory also includes reader metadata, chunk buffers, scratch buffers and the
requested lists or windows. These limits do not cap process RSS.

The fixed 655,456-byte prefix contains the eight-byte magic, original size
(u64 LE), 16-byte container ID, 32-byte footer digest, 16,384 directory
entries (exclusive absolute end as u64 LE and BLAKE3 of the bucket) and
BLAKE3 of the preceding prefix bytes. Each key packs three 21-bit scalars
in order, then multiplies by `0x9e3779b97f4a7c15` modulo 2^64. The top 14
bits select a bucket. A lookup checks its digest and walks sorted key
headers, decoding only the requested list. Each header starts with a u64 BE
key and a u32 LE length field. In `QZIDSK02` the high bit of that field
selects a bitmap. The low 31 bits contain the payload length in bytes.
`QZIDSK01` requires the high bit to be clear.

- **Delta** stores unsigned delta varints starting from zero over
  `(block_id << 2) | flags`. Bits 0 and 1 mark starts in the first and
  last 256 bytes of a block respectively.
- **Bitmap** stores one 24-byte record for each group of 64 blocks, starting
  at block zero. Each record holds three little-endian u64 masks in order
  of presence, early starts and late starts. Bit 0 denotes the first block
  of the group. Unused bits in the last group must be zero. Both edge masks
  must be subsets of presence. At least one block must be present.
- The writer uses a bitmap only when the number of postings exceeds
  `24 * ceil(block_count / 64)`. Each delta costs at least one byte, so
  the selected bitmap always saves space. Each set presence bit consumes
  one ID of the query budget.

For a multi-trigram query, the reader groups block IDs into 64-bit masks.
For each later trigram, keep the first trigram's surviving starts in
`present | (first_late & (early >> 1))`, where `present` and `early` belong
to the later trigram and the shift carries across word boundaries. Enumerate
the remaining set bits in ascending order. There is no ordinal lookup or
persistent rank/select table.

## Hybrid disk QZI measurement

The layout comparison below measures #383 before the decoder optimizations
in #384. See the [pre.11 notes](releases/v0.1.0-pre.11-candidate.md) for
a separate comparison using the same hybrid index with both decoders.

On the 1,181,167,547-byte English Wikipedia input identified below,
the hybrid writer selected bitmaps
for 7,524 of 1,085,450 trigrams. Those lists contained 94,604,783 of the
164,964,722 postings. The sidecar shrank from 194,213,826 to 150,530,613
bytes (22.49%). The 1,979,576,664 spill bytes did not change. A separate
comparison of every list checked unchanged delta bytes and reconstructed
all three masks from the pre.10 deltas for bitmap lists.

The following local comparison used macOS 27.0 arm64 and Rust 1.96.0 in
release mode. The control was pre.10 at `c4644de`. We alternated the two
readers on identical probes in one process, changing which reader ran first
on each pair. Times for candidates are median / nearest-rank p95 over 100
pairs, in microseconds. Index bytes are requested bytes per call excluding
open. Verification times include candidate lookup and use the median of
six separate pairs, in milliseconds.

| Probe | pre.10 µs | Hybrid µs | Index B before → after | Verified ms before → after |
|---|---:|---:|---:|---:|
| Common | 94 / 189 | 39 / 62 | 35,317 → 18,834 | 2,695 → 2,822 |
| Rare | 2,427 / 2,983 | 624 / 1,090 | 1,216,228 → 752,077 | 9.07 → 7.36 |
| Absent | 6 / 19 | 6 / 12 | 9,926 → 9,926 | 0.006 → 0.006 |
| Block boundary | 1,786 / 2,329 | 280 / 396 | 452,747 → 246,497 | 2,306 → 2,370 |
| Chunk boundary | 1,204 / 2,334 | 340 / 1,037 | 489,627 → 306,658 | 18.73 → 19.06 |
| Across LF | 981 / 1,558 | 232 / 694 | 342,220 → 210,062 | 505.90 → 506.96 |

For all six probes the new reader returned the same posting IDs and
candidate windows from both formats as the pre.10 reader returned from
its own format. The independent streaming scan agreed on all 7,435,175
verified hits, including order and positions. Index-only operations made
zero QZT reads and decoded zero chunks. The common and block-boundary
probes still decoded all 282 chunks. Some verification medians increased.
These results support smaller indexes and faster candidate retrieval on
this corpus. They do not establish a general full-search speedup.

In four further alternating build pairs, median construction time was
36.09 s for pre.10 and 31.89 s for hybrid. Each won twice. Median peak
RSS for the build process was 104,210,432 and 104,652,800 bytes respectively.
Each rebuild reproduced the SHA-256 of its own layout. The elapsed time
varied substantially with system load.

A separate in-memory experiment sampled every 64th bitmap in file order
(118 lists). We checked all ranks and valid selects on their presence
masks. These 18,024-bit vectors fit a single 32,768-bit superblock. A
scalar implementation of the two-level summary described in
[Kurpicz, Rigi-Luperti and Sanders, ESA 2026, §4](https://doi.org/10.4230/LIPIcs.ESA.2026.8)
used 1,024-bit blocks and 64 bytes of summary per list. Summing every ID
took a median 1.13 ms across the sample with sequential set-bit enumeration
and 24.26 ms with repeated select over prebuilt summaries (12 alternating
pairs). This tests one enumeration strategy on a specific workload.
It does not measure the authors' implementation or random ordinal lookups.

## Historical English Wikipedia measurement (QZIDSK01)

The following measurement predates the verification optimization in #381.
One local run on macOS 27.0 arm64, Rust 1.96.0, release profile. The supplied
396,150,931-byte QZT contains 1,181,167,547 original bytes in 282 chunks.

- QZT BLAKE3 `22ca3e0f1096c89693300dd8be9c3a7653331ee859a445d7b000fc70b6dadbf1`
- Original SHA-256 `a945452eb8dc4b9b0f31ebdb36786f25eb1373fd8f1f3b7cde0089c511c8309b`

On this input the pre.9 grouped builder with `--index ngram --ngram 3
--block-bytes 64KiB` requested key 262,145 against the 262,144 default.
Disk QZI built 1,085,450 terms and 164,964,722 postings in 24.954 s,
using 1,979,576,664 scratch bytes. The index occupied 194,213,826 bytes
(16.44% of the original). The build decoded 282 chunks. Peak RSS was
104,595,456 bytes for the build process and 20,643,840 bytes for the
query process including input hashing and verification. Index open took
358 µs and read 655,456 bytes in two calls.

All times below are warm median / nearest-rank p95 in **microseconds**.
Posting lookup uses the first trigram. Index I/O counts requested bytes
per call to each API via `ReadAt`, excluding open. Verification includes
candidate lookup, with the same index I/O as candidates.

| Probe | Posting µs | Posting B | Candidate µs | Candidate B (reads) | Windows | Verified µs | Chunks decoded | Hits |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Common | 60 / 63 | 35,317 | 86 / 87 | 35,317 (1) | 18,023 | 4,926,144 / 5,646,348 | 282 | 7,435,171 |
| Rare | 37 / 37 | 25,723 | 2,076 / 2,380 | 1,216,228 (46) | 1 | 7,400 / 8,066 | 1 | 1 |
| Absent | 6 / 6 | 9,926 | 6 / 6 | 9,926 (1) | 0 | 6 / 6 | 0 | 0 |
| Block boundary | 54 / 56 | 23,665 | 1,338 / 1,451 | 452,747 (18) | 2,747 | 1,685,593 / 3,122,680 | 282 | 1 |
| Chunk boundary | 23 / 23 | 21,747 | 794 / 822 | 489,627 (20) | 1 | 10,725 / 10,918 | 2 | 1 |
| Across LF | 52 / 54 | 20,382 | 684 / 708 | 342,220 (16) | 70 | 293,472 / 300,568 | 57 | 1 |

Index open and both lookup APIs made **zero QZT reads and zero chunk
decodes**. The independent scan found 7,435,175 hits. Every start appeared
in its first trigram list, every complete match fit a candidate window and
every verified offset agreed in order. The common and block-boundary probes
still required all 282 chunks for verification. Selectivity, cache state,
hardware and corpus shape affect the results.

### Reproduce from a checkout

Use tag `v0.1.0-pre.10` for the delta-only control or `v0.1.0-pre.11`
for the hybrid layout. The driver below measures each checkout separately.
Use the exact read-only input above, macOS `/usr/bin/time -l`, Python 3.12+
and a fresh report path. Set `QZT` to the input and `RESULTS` to an existing
results directory under a trusted writable run directory. Allow at least
3 GB free there. The driver deletes its temporary index and match offsets.
The JSON contains measurements, hashes and labels only.

```sh
cargo build --release --locked --features internal-testing --bin qzt --example disk_qzi
python3 -B scripts/bench-disk-qzi.py "$QZT" "$RESULTS/wikipedia-edge.json"
```

The driver checks the QZT digest before each process opens the reader.
It hashes a separate streaming `qzt export` and uses Python `bytes.find`
with overlapping starts and a 255-byte carry between 8 MiB buffers. It
samples UTF-8 around byte 123,456, block edge 65,536, chunk edge 4,193,413
and the first LF from byte 1,000, plus a common trigram and an absent literal.
It compares all offsets on the untimed verification pass. The single-thread
driver rejects any QZT read in the index-only phase and counts calls at
the chunk decoder. After one untimed pass per operation it measures 31
posting and candidate calls each and 21 verification calls with a counting
callback. Build time excludes opening and input hashing. RSS excludes
the independent scanner. No cache eviction or physical device tracing was
performed.
