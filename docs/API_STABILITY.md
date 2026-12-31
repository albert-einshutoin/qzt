# QZT API Stability Policy

Date: 2026-07-19

QZT v0.1 is a technical preview. The container byte format is compatibility
sensitive; the Rust API is stabilizing through the Product Completeness Track.

## Stable Technical-Preview Surface

Prefer crate-root re-exports:

```rust
use qzt::{
    generate_validation_corpus, Checksum, CorpusKind, QztFileReader, QztReader,
    QztFileWriter, VerifyLevel, WriterBuilder, WriterOptions,
};
```

These are the intended embedding APIs for v0.1:

- `QztReader` and `QztFileReader` for in-memory and positioned reads.
- `QztFileWriter`, `WriterBuilder`, and `WriterOptions` for writing.
- `Checksum`, `VerifyLevel`, `QztError`, and `Result` for verification flows.
- validation corpus helpers used by conformance and benchmark harnesses.

In development builds after pre.8, `QztReader::read_lines_raw(first, last)` and
`QztFileReader::read_lines_raw(first, last)` return an inclusive, zero-based
range with original line endings. Reversed or out-of-bounds intervals return
`QztError::LineOutOfRange`. The CLI uses one-based inclusive line numbers.

Development builds after pre.8 also expose
`build_search_sidecar_from_file_grouped(reader, kind, options, block_bytes)`.
Zero selects the existing single-line policy. A positive value groups adjacent
whole lines for postings, with explicit QZI v2 line metadata. The existing
build functions retain their signatures and defaults. Multiline n-gram
literals can now produce verified hits. Consumers should check the report
status fields even when there are no hits.

Version 0.1.0-pre.11 writes hybrid `QZIDSK02` indexes and reads both
`QZIDSK01` and `QZIDSK02`. Update readers before rebuilding. Keep the
old disk index if you need pre.10 readers, which reject the new format.

Version 0.1.0-pre.10 introduced the [disk QZI preview](disk-qzi.md).
Use `build_disk_qzi` and `DiskQzi` for fixed-block Unicode trigrams.
`UnverifiedPostings` and `UnverifiedRange` carry candidates only.
`visit_matches` verifies individual hits against the original. The disk
format is experimental and rebuildable. Existing QZI v1/v2 APIs are unchanged.

Search callers should use `SearchOptions { field, ..SearchOptions::default() }`.
Issue #292 adds fields to public `VerifyReport`: `compressed_checksum_chunks`,
`decoded_chunks`, `original_checksum_verified`, `container_checksum_status`,
`dense_line_index_status`, and `document_index_status`. Complete struct literals
must initialize these fields; prefer consuming the `verify` result or use the
crate-root `PrefixChecksumStatus` and `IndexVerificationStatus` enums when
constructing one. Existing `checked_chunks` remains the count of structurally
validated Chunk Table entries at every level; `decoded_bytes` remains zero
except for Deep. CLI `verify` JSON keeps those keys and adds coverage fields.
Canonical attestation now identifies `qzt-attestation-v1`; versionless output
is legacy v0. Signed old bytes remain valid with their matching signature,
but a newly generated v1 output must be signed again. QZT on-disk v0.1 bytes
are unchanged.
Issue #289 adds query/posting/physical-decode fields and changes the default
`max_search_results` from unlimited to 10,000. `SearchReport::stop_reason`
distinguishes a named runtime cap from an ordinary empty result, while
`incomplete_reason` continues to describe semantic incompleteness.
Issue #291 adds `SearchReport::index_complete_declared` and
`index_coverage_verified`. The first is the raw index flag or QZI manifest
declaration; the second remains false because coverage against the whole
source is not verified. `source=verified_original_bytes` describes returned
hits only. Complete `SearchReport` struct literals need both new fields.
Search text and JSON output also gain these fields. Token hit verification now
checks whole token boundaries and same-line AND, including adjacent source
bytes outside a candidate granule when needed. QZT/QZI bytes are unchanged.
`SearchMetrics::physical_decoded_chunks` counts cache misses, including a
decompression after eviction. The `max_line_bytes` field is added to both
`TokenIndexBuildOptions` and `NgramIndexBuildOptions` (16 MiB default), and
`SidecarBuildOptions.max_line_bytes` exposes it for QZI builds.
Complete struct literals need the new fields; use struct update syntax or set
them explicitly. Larger valid queries and source lines require explicit
limits. These are Rust API changes; QZT/QZI on-disk bytes are unchanged.

### pre.7 construction budgets

`TokenIndexBuildOptions` and `NgramIndexBuildOptions` now require `limits:
IndexBuildLimits` in complete literals; use `..Default::default()` where suitable.
`RawTokenIndex::from_parts` adds an explicit `IndexBuildLimits` argument.
The custom QZI entry point is `build_search_sidecar_from_file_with_options` with
`SidecarBuildOptions { max_line_bytes, limits }`. It replaces the technical-preview
`build_search_sidecar_from_file_with_line_limit` helper; migrate the former third
argument to `SidecarBuildOptions { max_line_bytes: old_limit, ..Default::default() }`.
The default memory/file convenience functions delegate to the same custom builder.
This is a preview source break while `publish=false`, with existing repository
callers migrated in the same change. It does not add a compatibility path inside
the builder. Public pre.6 binaries are unaffected.

The [budget contract](QZT_v0.1_Memory_Guarantees.md#index-construction-admission-pre7)
defines inclusive defaults, zero, overflow, pre-growth checks and the excluded
RSS/capacity ranges. Default admission is narrower; callers may set explicit
larger limits at their own resource budget. Reader/query acceptance and serialized
QZT/QZI remain unchanged for admitted inputs. Reconstruction of an already-decoded
QZI uses its existing Reader limits rather than source-build defaults.

### Writer API consolidation

`WriterBuilder` is the single entry point for optional profiles and indexes.
The crate root retains `pack_bytes` for the common Core-profile case and
`pack_bytes_with_container_id` for deterministic conformance fixtures.
Writer success now requires an output within `ResourceLimits::default()` and a
supplied Document Index that matches the source's ranges, lines, chunks, ID
hashes, and checksums. Valid QZT v0.1 bytes are unchanged; previously accepted
over-limit options/indexes and stale supplied records now fail packing.
`QztFileWriter::new` adds the public `QztError::NonEmptyWriterSink` rejection.
The generic sink must be empty and honor random-position reads/writes; an
empty append-mode `File` cannot successfully finish. After a streaming error,
the writer is poisoned and partial sink bytes must be discarded. Successful
`finish` flushes and leaves the position at EOF, without claiming filesystem
sync or power-loss durability. CLI file replacement remains a separate
transaction.

The pre-publication helper aliases were removed before the stable v0.1 crate:

| Removed helper | Migration |
| --- | --- |
| `pack_bytes_with_profile` | `WriterBuilder::new().profile(profile).dense_line_index(enabled).pack(input)` |
| `pack_bytes_with_dense_line_index` | `WriterBuilder::new().container_id(id).dense_line_index(true).pack(input)` |
| `pack_bytes_with_document_index` | `WriterBuilder::new().container_id(id).document_index(index).pack(input)` |
| `pack_bytes_with_memory_profile` | `WriterBuilder::new().container_id(id).profile("memory").document_index(index).pack(input)` |

This is an intentional technical-preview breaking change made while
`publish = false`; it removes overlapping names without changing container
bytes for an equivalent builder configuration.

### Public documentation and lint contract

The default-feature crate denies `missing_docs`, so every crate-root reachable
type, field, variant, function, and method must document its caller-visible
contract before it can compile. Public functions describe failure conditions
with `# Errors` sections where applicable. CI and `make doc` additionally build
all-feature rustdoc with warnings treated as errors.

The curated build no longer suppresses `dead_code` for entire internal modules.
A small number of low-level fixture helpers retain item-scoped allowances with
nearby rationale because they are reachable only through `internal-testing`.
That feature is a conformance-test compatibility surface, not a supported
embedding API.

## Compatibility Shims

The historical `pub mod` module paths are available only with the
`internal-testing` feature. This keeps conformance tests and low-level format
fixtures compiling while the default crate surface stays curated through
crate-root re-exports. New code should treat `cbor`, `fixed`, `schema`,
`skeleton`, and `primitives` as internal implementation detail unless a type is
also re-exported at crate root.

## SemVer Policy

- v0.1 container byte-layout changes require a new `format_version`.
- Public crate-root re-export removals require a changelog entry and a minor
  version bump while pre-1.0.
- Internal module changes may happen in patch releases during the technical
  preview.
- Issues #22 and #30 are merged, and the dedicated stable release change makes
  the manifest eligible for publication. Actual crates.io publication remains
  an irreversible release-owner-only action and must follow the clean-commit
  gate in [RELEASE.md](RELEASE.md).
