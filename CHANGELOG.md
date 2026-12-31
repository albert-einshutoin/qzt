# Changelog

## Unreleased

## 0.1.0-pre.11 - 2026-12-31

GitHub technical preview for macOS, Linux and Windows.

- The Rust disk QZI writer now uses bitmaps for frequent trigrams and delta
  encoding for sparse lists. Queries intersect masks in 64-block groups
  while preserving matches across block boundaries (#383).
- Expand dense posting lists in batches and decode runs of eight positive
  one-byte deltas together in safe Rust (#384). Index-only results are
  unverified. Use `visit_matches` to verify hits against the original bytes.

**Upgrade readers first.** Pre.11 reads pre.10 `QZIDSK01` indexes. Pre.10
cannot open newly built `QZIDSK02` indexes. Keep the older index for
rollback. QZT archives and CLI QZI v1/v2 indexes need no conversion.
See the [upgrade and measurement notes](https://github.com/albert-einshutoin/qzt/blob/v0.1.0-pre.11/docs/releases/v0.1.0-pre.11-candidate.md).
No crates.io publication.

## 0.1.0-pre.10 - 2026-12-30

GitHub technical preview for macOS, Linux and Windows.

- Build a disk-backed Unicode trigram index with `build_disk_qzi` in Rust.
  `DiskQzi::postings` and `candidates` return unverified block IDs and logical
  byte windows without reading or decoding QZT body chunks. Use
  `visit_matches` to verify individual hits against the original (#380).
- Speed up literal verification by comparing a three-byte prefix before
  the remaining bytes. Matching still includes overlapping occurrences
  and complete UTF-8 literals across block and chunk boundaries (#381).
- Make Windows builds reproducible with deterministic PE and ZIP metadata
  and byte-for-byte comparisons across two clean builds (#379).

The new `QZIDSK01` Rust preview uses a separate, rebuildable format.
The CLI continues to use QZI v1/v2. Existing archives need no conversion.
See the [disk QZI guide](https://github.com/albert-einshutoin/qzt/blob/v0.1.0-pre.10/docs/disk-qzi.md)
for usage, limits and the trust model. No crates.io publication.

## 0.1.0-pre.9 - 2026-12-27

Technical preview for macOS, Linux and Windows. QZT v0.1 and QZI v1/v2
remain supported. No crates.io publication.

### Input protection and CLI migration

- Protect redirected input from accidental replacement through the same
  path or a hard link. Keep existing archives safe in the preservation examples (#375).
- Search reports include the source footer checksum, effective token keys
  and ignored non-ASCII input. Check `incomplete_reason` and `capped` even
  when the command succeeds. Strict JSON consumers must allow the new fields.
  Use `context --expect-footer-checksum` when passing coordinates between
  processes (#376).
- Help flags are interpreted at the command position. Invalid
  `pack --profile memory` exits with code 2 before reading input. Inclusive
  line ranges now share a forward read and Rust readers expose `read_lines_raw` (#377).
- Check canonical varuint encodings without allocating a temporary vector (#371).

### Search and reading

- Verify multiline n-gram literals across lines and chunks. If each line
  fragment is shorter than the n-gram width, use indexed line boundaries
  where available (#373).
- Add opt-in grouped QZI construction (`--block-bytes` and
  `build_search_sidecar_from_file_grouped`), repeated `search --query` for
  reader reuse, and `search --context` for excerpts in the same invocation.
- Share line-start iteration across range reads, dense indexes, streaming
  writes and deep verification. No new on-disk encoding is required.

### Release records

- The candidate and published JSON records for pre.8 on all four native
  targets are stored under `docs/releases/raw/pre8/` (#372).
- The pre.9 verifier checks the specified product SHA against the annotated
  tag, the successful release run, the published Release and the source archive.
  It records its own checkout separately.

## 0.1.0-pre.8 - 2026-12-14

Technical preview. The exact-source candidate and the actual Release URL checks
passed on all four native targets; see the [published record](docs/releases/v0.1.0-pre.8-published.md).
This is a GitHub binary prerelease, not a crates.io publication. See the
[candidate notes](docs/releases/v0.1.0-pre.8-candidate.md) for migration.

### Breaking

These two reader changes come from #367 and #368. The QZT v0.1 and QZI v1/v2
file formats and public Rust API signatures are unchanged; both change which
inputs are accepted. If other data sits between the Footer Payload and the
Trailer, the checksum recorded in QZI changes, so rebuild sidecars with the
version you use. Details are under Changes.

1. `footer_checksum()` and the QZI `source_qzt_footer_checksum` binding cover
   exactly the Footer Payload, `[footer_payload_offset, footer_payload_offset +
   footer_payload_size)` (#367). pre.7 covered everything from the Footer
   Payload offset up to the Footer Trailer. For containers whose Footer Trailer
   directly follows the Footer Payload, which includes every container qzt
   writes, the two ranges are the same bytes: pre.7-built QZI sidecars open with
   pre.8 readers and pre.8-built sidecars open with pre.7 readers. For containers
   from other writers with bytes between the Footer Payload and the Trailer,
   `footer_checksum()` changes, pre.8 readers reject QZI sidecars built by pre.7
   or earlier, and pre.7 readers reject QZI sidecars built by pre.8, both with
   `ContainerCorrupt`. Rebuild such sidecars with the reader version that will
   open them.
2. Readers reject a Footer Trailer that declares a Footer Payload larger than
   `ResourceLimits::max_index_block_size` (default 64 MiB) with
   `ResourceLimitExceeded` at open, before reading or allocating it (#368). The
   Footer Payload is also decoded under the caller's `max_cbor_allocation`
   (default 16 MiB) and `max_cbor_items` (default 1,000,000) instead of the
   default CBOR limits. To accept a larger payload, raise only the limit that is
   short and open with `QztReader::open_with_limits` or
   `QztFileReader::open_read_at_with_limits`, for example
   `ResourceLimits { max_index_block_size: 256 * 1024 * 1024, ..ResourceLimits::default() }`.
   The CLI has no option for these limits and uses the defaults. qzt-written
   Footer Payloads are a few hundred bytes and are unaffected.

### Changes

- `QztReader::footer_checksum()`, `QztFileReader::footer_checksum()` and the
  QZI `source_qzt_footer_checksum` binding now cover exactly the Footer
  Payload, `[footer_payload_offset, footer_payload_offset +
  footer_payload_size)` (Core Spec §6.1), instead of everything from the
  Footer Payload offset up to the Footer Trailer as in v0.1.0-pre.7 (#360).
  The value is the Footer Trailer digest checked at open, so
  `footer_checksum()` no longer reads or hashes the source. It cannot fail on
  I/O and does not depend on later changes to the file.

  Compatibility: qzt writers place the Footer Trailer right after the Footer
  Payload, so containers they write, and QZI sidecars built for them, keep the
  same binding value. Only containers from other writers that put padding or
  other blocks between the Footer Payload and the Trailer get a new
  `footer_checksum()` value. QZI sidecars built for those files by
  v0.1.0-pre.7 or earlier are rejected with `ContainerCorrupt` and must be
  rebuilt.
- Readers check the Footer Payload size declared by the Footer Trailer
  against `ResourceLimits::max_index_block_size` (64 MiB by default) before
  reading, copying or allocating the payload. In-memory `QztReader::open*`
  now copies the input only after it passes open. v0.1.0-pre.7 read whatever
  size the Trailer declared, up to the file length, and copied the whole input
  first. Files whose declared Footer Payload size is over the cap are now
  rejected at open with `ResourceLimitExceeded`. qzt-written Footer Payloads
  are a few hundred bytes, so their files are unaffected. The Footer Payload
  decode now uses the caller's CBOR limits instead of the default ones. To
  accept a larger payload, pass `open_with_limits` /
  `open_read_at_with_limits` limits that cover it. `max_index_block_size`,
  `max_cbor_allocation` and `max_cbor_items` are checked independently, so
  raise only the one that is short. `max_index_block_size` must be at least
  the payload size. `max_cbor_allocation` (16 MiB by default) is charged for
  every byte and text string, map keys included, plus the encoded length of
  every map key, which is copied for the canonical-order check.
  `max_cbor_items` (1,000,000 by default) counts decoded CBOR values.

### Documentation

- Correct the pre.7 entry for `documents()` and `document(doc_id)` (#354,
  PR #358). `documents()` returns entries in stored (caller-supplied) order,
  not sorted by `logical_offset`, and ranges may overlap. Open checks only the
  Document Index block (block checksum, schema, container binding and unique
  ids), not each entry's ranges, line coordinates, `doc_id_hash` or
  `checksum`. For an untrusted container, `verify(VerifyLevel::Deep)` checks
  each entry's `doc_id_hash`, document `checksum`, logical range bounds and
  chunk range, but only bounds-checks line coordinates. `read_range_verified`
  checks the bytes restored from the requested range against the caller's
  expected checksum. It does not verify the range's original position or any
  other entry metadata. If you pass the entry's `logical_offset`,
  `byte_length` and `checksum`, success shows only that the bytes at that
  range match the stored checksum. The `documents()` and `document(doc_id)`
  accessors themselves read and decode no content chunk. Docs and tests only:
  behavior is unchanged.

### Release records

- Record the verification of the published pre.7 and keep its evidence in Git:
  `verify-published-release.yml` now checks the actual v0.1.0-pre.7 Release URLs
  on all four native targets, and the candidate and published JSON records are
  stored under `docs/releases/raw/pre7/`. README, CLI reference and guides point
  to the published pre.7. No library, CLI or format change.

## 0.1.0-pre.7 - 2026-12-13

Technical preview. The exact-source candidate and the actual Release URL checks
passed on all four native targets; see the [published record](docs/releases/v0.1.0-pre.7-published.md).
This is a GitHub binary prerelease, not a crates.io publication. See the
[candidate notes](docs/releases/v0.1.0-pre.7-candidate.md) for migration examples.

### Breaking

These six changes come from #344 / PR #345. QZT v0.1 and QZI v1/v2 bytes are
unchanged. Items 1-4 are compile-time API changes; items 5-6 change which
inputs are accepted.

1. `build_search_sidecar_from_file_with_line_limit(reader, kind, max_line_bytes)`
   is removed. Use `build_search_sidecar_from_file_with_options(reader, kind,
   SidecarBuildOptions { max_line_bytes, ..Default::default() })`.
2. `RawTokenIndex::from_parts` takes a sixth argument, `limits:
   IndexBuildLimits`.
3. `TokenIndexBuildOptions` and `NgramIndexBuildOptions` gain a public
   `limits: IndexBuildLimits` field.
4. `ReleaseBenchmarkOptions` gains a public `index_build_limits:
   IndexBuildLimits` field, used for both of its sidecar builds.

   For items 3-4, struct literals that name every field and patterns that list
   every field without `..` no longer compile (E0063 / E0027). Add the field
   (for example `limits: IndexBuildLimits::default()`) or use `..`.
5. Index construction enforces `IndexBuildLimits` by default (1,000,000
   granules, 262,144 distinct keys, 8,000,000 key/granule pairs, 16 MiB
   distinct key bytes, 128 MiB encoded bytes). Token and n-gram builds, QZI
   builds, `run_release_benchmark`, transient `qzt search` and
   `qzt sidecar-rebuild` return `ResourceLimitExceeded` (CLI exit 1) when any
   limit is exceeded, including for inputs that pre.6 accepted. Per index,
   `max_granules` is a direct comparison of the granule id or count;
   `max_distinct_keys` is a running total in source builds and a direct count
   comparison in `from_parts`; `max_posting_ids` is a running total;
   `max_key_bytes` is a direct comparison per key in source builds plus a
   running total of distinct key bytes; `max_encoded_bytes` is two separate
   running totals (posting-list bytes in `from_parts`, estimated QZI section
   bytes in QZI construction). With every limit set to `u64::MAX` (CLI:
   `18446744073709551615`), no direct comparison can fail and a running total
   fails only if it, or a size added to it, overflows `u64`.
6. `RawNgramIndex::from_parts` now rejects `n = 0` with
   `ResourceLimitExceeded`; pre.6 accepted it. Because in-memory
   `QziSidecar::open` / `open_with_limits` rebuild the index through
   `from_parts`, they now also reject a QZI that declares n-gram width 0. The
   file-backed `QziFileSidecar` and the source n-gram builders already
   rejected width 0 in pre.6. Raising limits does not restore this: pass a
   positive width, and regenerate any width-0 QZI from its source data.

### Changes

- Make the OneComp-comparable inputs (CPython-compatible MT19937
  `random.Random`, corpus loading and needle sampler, SHA-256 and corpus
  SHA-256) reusable (#357, PR #362). They move to
  `examples/onecomp-comparable/conditions/`, the only copy, which the example,
  `tests/phase65_onecomp_conditions.rs` and the new unpublished,
  dependency-free `qzt-onecomp-conditions` package in
  `crates/onecomp-conditions/` include with `#[path]`. Other harnesses can use
  that package as a Git or path dependency on this repository; it cannot be
  packaged on its own. The example gives the same needles and corpus SHA-256
  for a seed, and the published qzt tarball still builds it. qzt's
  dependencies, `deny.toml`, library API, QZT v0.1 bytes and CLI JSON are
  unchanged.
- Add `read_ranges_verified(&[VerifiedRange])` to `QztReader` and
  `QztFileReader`, and the public `VerifiedRange { offset, length, checksum }`
  (#356, PR #361). It returns one buffer per range in input order, each equal to what
  `read_range_verified` returns for that range. Ranges may be unsorted,
  overlapping, repeated or empty. Each chunk is decoded at most once per call.
  It fails closed: any bounds, algorithm, decode or checksum error returns that
  error and no bytes. Per-chunk limits apply as for `read_range`; there is no
  limit on the total bytes returned. Additive only: QZT v0.1 bytes, existing
  APIs and CLI JSON are unchanged.
- Make `footer_checksum()` public on `QztReader` and `QztFileReader` (#355, PR #359).
  It returns the BLAKE3 of the bytes from the Footer Payload offset up to the
  start of the 64-byte Footer Trailer, the same value a QZI sidecar stores in
  `source_qzt_footer_checksum`, so callers can bind derived data to a container
  without hashing the whole file. It equals the Trailer's Footer Payload digest
  only when the payload ends right before the Trailer, as qzt's writers always
  produce; readers also accept files with a gap there (#360). It is not a
  whole-container hash. Additive only: QZT v0.1 bytes, existing APIs and CLI
  JSON are unchanged.
- Add `documents()` and `document(doc_id)` to `QztReader` and `QztFileReader`
  (#354, PR #358). They return the stored Document Index entries (`DocumentEntry`) that
  were validated at open, or `None` when the container has no Document Index or
  the id is absent. No content chunk is decoded. Additive only: QZT v0.1 bytes,
  existing APIs and CLI JSON are unchanged.
- Add shared `IndexBuildLimits` to token/ngram source builders, materialized
  index encoding and QZI construction: 1,000,000 granules, 262,144 distinct
  keys, 8,000,000 key/granule pairs, 16 MiB distinct key bytes and 128 MiB
  encoded bytes by default (#344, PR #345). These are named logical-structure/phase limits,
  not a process RSS ceiling. Prior accepted inputs may now need explicit limits.
- Add five `--max-build-*` options to transient `search` and `sidecar-rebuild`
  (#344, PR #345). Invalid arguments exit 2 before I/O; overruns exit 1 without partial indexes
  or replacement of an existing QZI. Build options with `--sidecar` are rejected.
- Replace the preview `build_search_sidecar_from_file_with_line_limit` API with
  `build_search_sidecar_from_file_with_options` / `SidecarBuildOptions` (#344, PR #345).
  Both raw build-option structs gain `limits`; token `from_parts` now takes an
  explicit `IndexBuildLimits`. Reader/query limits and QZT/QZI formats remain
  unchanged. Scalar n-grams are emitted incrementally before admission rather
  than building a temporary full-line key vector.
- Record the W3 verification of the published pre.6 and keep its evidence in
  Git (PR #341): `verify-published-release.yml` checks the actual Release URLs
  on all four native targets, and the candidate and published JSON records are
  stored under `docs/releases/raw/pre6/`. README, CLI reference and guides
  point to the published pre.6. No library, CLI or format change.
- Add an External Validation kit for the published pre.6 (PR #343):
  `docs/guides/external-validation.md` and its report template. Documentation
  only; the kit does not itself record a validation result.
- Add the `examples/decision-evidence` example (#346, PR #347). On a fictional
  7-document record it recovers decision details that a short summary drops
  by verifying specified original bytes; 6 of its 8 questions are answered
  that way and 2 stay unknown. Example only.
- Add the `examples/public-history-evidence` example (PR #349). It goes from a
  search over a fixed snapshot of public development history (Issue #344,
  PR #345 and one commit) to the verified original text. Example only.
- Add the `examples/agent-decision-evaluation` record (PR #350): one closed-PR
  decision evaluated with 9 answering and 3 scoring agents in fresh contexts.
  Evaluation record only; it is not a human-user or third-party validation.
- Add the `examples/gib-scale-evaluation` record (PR #351): preparation,
  search, grounded answers and source restore on 1,181,143,804 bytes of raw
  text (23,743 articles). Evaluation record only; no product change.
- Move macOS release jobs to supported runner images (PR #364): the
  `macos-14` image is retired, so the aarch64-apple-darwin jobs of the
  candidate and published-verification workflows and the candidate
  compatibility job run on `macos-15`, and `dist-workspace.toml` pins
  aarch64-apple-darwin builds to `macos-15`. The release and candidate
  workflows and the Linux cargo-dist installer create `~/.cargo/bin` before
  installing cargo-dist. CI and release tooling only; no library, CLI JSON or
  container byte change.
- Update the zstd crates compiled into the qzt binaries to the minimum
  versions that clear the OSV advisories reported against them (PR #352): zstd
  0.13.3 → 0.13.4, zstd-safe 7.2.4 → 7.4.0 and zstd-sys 2.0.16 → 2.1.2, which
  still bundles libzstd 1.5.7. These releases are licensed BSD-3-Clause; the
  versions they replace were MIT (zstd), MIT OR Apache-2.0 (zstd-safe) and
  MIT/Apache-2.0 (zstd-sys). Distributed binaries therefore now contain
  BSD-3-Clause code, and `deny.toml` allows that licence. The dev-only
  serde_json (1.0.150 → 1.0.157) and rustix (1.1.4 → 1.1.6, through tempfile)
  also move to fixed versions; they are not in the binaries. `Cargo.toml` is
  unchanged.
- Add the `onecomp-comparable` Cargo example (PR #353). It mirrors the options
  of OneCompression's `benchmark/compaction` (`formal-v1`) and records storage
  ratio, exact restore, range restore, QZI needle recall and pack/index
  latency. For a given seed it samples the same needles as the reference only
  when both read the corpus files in the same order: files are sorted by the
  bytes of each path component, which matches Python's `sorted()` for UTF-8
  names on Unix but not CPython on Windows (case-insensitive) or non-UTF-8
  names. It shows OneComp's published LogHub figures only when the corpus
  SHA-256, observation ids, seed and `--context-chars` match that run. No
  library, CLI or dependency change.

These changes are local source work after published pre.6; the public pre.6
binary does not have the new construction options. See
[the construction contract](docs/QZT_v0.1_Memory_Guarantees.md#index-construction-admission-pre7).

## 0.1.0-pre.6 - 2026-10-05

Context-enabled technical preview. W2 exact-source candidate and W3 actual
Release URL checks passed on all four native targets; see the [published record](docs/releases/v0.1.0-pre.6-published.md). This is a
GitHub binary prerelease, not a crates.io publication.

- Added `qzt context` to map a global hit to a document and bounded original-byte
  lines with explicit ambiguous/missing mapping, stop states and decode budgets.
- Fixed empty document entries intersecting a non-empty context hit.
- Fixed the public search/context/verify interpretation contract without changing
  format, schema or API: verified hit correctness does not establish coverage.
- Reused `public-workflow-v1` on all four native archive targets and the native
  Windows installer; expanded the smoke to all 14 frozen Core golden vectors.
- Preserved QZT v0.1, supported QZI v1/v2, and the existing pre.3 compatibility gate.

## 0.1.0-pre.5 - 2026-09-27

The [GitHub prerelease](https://github.com/albert-einshutoin/qzt/releases/tag/v0.1.0-pre.5)
is a binary technical preview from fixed product commit
`3bc7d2561c58b59cd166fed75bfbd45f2f4c0ebe`; it is not a crates.io
publication. The ordinary tag-only [release run](https://github.com/albert-einshutoin/qzt/actions/runs/36317632199)
passed four native builds, global build, protected hosting, and announce.
The [published verification](https://github.com/albert-einshutoin/qzt/issues/323)
checks 14 real Release assets, all four native archives/installers, the fixed
source Git tree, and pre.3/pre.5 compatibility.

Since published pre.3, this release includes #27's n-gram posting-construction
improvement and #316's CompactV2 token QZI file-backed open improvement.
QZT stays `qzt-0.1`; QZI v1/v2, public API, search contract, and canonical
`qzt-attestation-v1` remain unchanged. For the same QZT and verification
conditions, pre.3 and pre.5 produce identical canonical attestation bytes.
The [#27](docs/benchmarks/2026-09-issue27-ngram-build.md) and
[#316](docs/benchmarks/2026-09-issue316-token-open.md) measurements used
development binaries, not this published binary.

Pre.4 had an annotated tag but no Release because its tag-only workflow
failed. Pre.5 repaired that workflow's native/global manifest placement and
post-build checks.

## 0.1.0-pre.5 candidate (unpublished) - 2026-09-27

At candidate preparation time, the published install path was
`v0.1.0-pre.3`. This candidate carries the
#27 posting-construction and #316 CompactV2-open changes prepared in pre.4,
plus the tag-only release workflow's native/global manifest-placement repair
and version/documentation alignment. See the [English](docs/releases/v0.1.0-pre.5-candidate.md)
and [Japanese](docs/releases/v0.1.0-pre.5-candidate.ja.md) notes. No pre.5 tag,
Release, crates.io upload, or README install switch is part of this preparation.

The pre.4 candidate passed its unpublished checks, but its tag-only
[release run](https://github.com/albert-einshutoin/qzt/actions/runs/36257908117)
failed the build checkout cleanliness check after writing `dist-manifest.json`
at the repository root. Its annotated tag remains at
`4715196614c54c54b7809f99a422343ef2cf7b85`; no pre.4 Release was
published. The tag and failed run remain historical evidence.

The #27/#316 performance measurements used development binaries, fixed
synthetic inputs, an Apple M4/macOS host, and uncontrolled OS cache. They are
not pre.5 candidate or published-binary performance values, a fixed RSS
ceiling, or a production SLA.

## 0.1.0-pre.4 candidate (unpublished) - 2026-09-27

This candidate includes changes since the published `v0.1.0-pre.3` product
commit `017d4d19739800773ab6a54adf636ff5a43ec1fc`. Its annotated tag was
later pushed at `4715196614c54c54b7809f99a422343ef2cf7b85`, but the
release workflow failed; the GitHub Release, crates.io publication, and public
README install switch did not happen.
See the [English](docs/releases/v0.1.0-pre.4-candidate.md) and
[Japanese](docs/releases/v0.1.0-pre.4-candidate.ja.md) candidate notes.

### Changed

- N-gram sidecar construction now keeps each key's increasing granule IDs in
  a vector instead of a per-key tree set. Repeated keys on the same line still
  yield one posting, and tested QZI bytes remain identical. On the recorded
  100 MiB C2Logs corpus, the median independent-process peak RSS fell from
  3,172,859,904 to 1,306,198,016 bytes (three runs each); see the
  [#27 measurement](docs/benchmarks/2026-09-issue27-ngram-build.md).
- CompactV2 token QZI file-backed open no longer repeats derived term-key hash
  comparisons. LegacyV1 still validates its stored key hash during decoding,
  rejecting a bad term before subsequent records. Section checksums, QZT
  binding, dictionary/resource validation, and lazy query reads are retained.
  The [#316 measurement](docs/benchmarks/2026-09-issue316-token-open.md)
  records the effect on new-process open and CLI search.

Both measurements used development binaries and fixed synthetic inputs on an
Apple M4/macOS host without OS-cache control. They do not measure this
candidate or published binary, Linux/Windows, real logs, or concurrent search;
they set neither a fixed RSS ceiling nor a production SLA.

## 0.1.0-pre.3 - 2026-09-26

These changes are measured against the published `v0.1.0-pre.2` tag commit,
including work that predates the entries below. QZT v0.1 remains a technical
preview. The [GitHub prerelease](https://github.com/albert-einshutoin/qzt/releases/tag/v0.1.0-pre.3)
contains binaries built from `017d4d19739800773ab6a54adf636ff5a43ec1fc`;
no crates.io publication is implied. See the
[candidate preparation record](docs/releases/v0.1.0-pre.3-candidate.md),
[pre.2 migration guide](docs/releases/v0.1.0-pre.3-migration.md), and
[published-asset verification](https://github.com/albert-einshutoin/qzt/issues/313).

### Added

- The CLI gained `inspect-sidecar` and a `version` alias. Both language CLI
  references, a reproducible pre.2 release tour, and a bounded synthetic CLI
  cost report were added after the pre.2 tag. That report measures development
  code under its recorded conditions; it is not a pre.3 binary benchmark.
- A read-only, unpublished cargo-dist candidate workflow builds four native
  macOS/Linux/Windows archives and global assets, then records archive and
  extracted-binary hashes and an end-to-end smoke from an exact source SHA.
  Its artifacts expire after 14 days; publication remains a separate owner
  operation.

### Changed

- `VerifyReport` and CLI verification output now distinguish structural Chunk
  Table entries, compressed checksums, decoded chunks/bytes, the recomputed
  original checksum, and optional prefix/DLI/Document Index states. The added
  public fields require updates to complete Rust struct literals. Existing
  `checked_chunks` and `decoded_bytes` retain their meanings.
- Canonical `qzt attest` output now includes `attestation_schema` set to
  `qzt-attestation-v1` and the measured verification states. Versionless output
  is legacy v0; preserve its original bytes with its signature or regenerate
  using the pinned pre-#292 CLI. Newly generated v1 bytes require a new
  signature or timestamp. QZT v0.1 container bytes are unchanged.

### Fixed

- Before pre.3 publication, the English and Japanese README tours were corrected
  to the published pre.2 asset and its versionless attestation fields; that
  pre.2 smoke and its measured record remain available as historical evidence.
  After publication, the current Install and tour moved to the verified pre.3
  assets, with a separate package-included smoke for canonical v1 attestation.

- Search now checks token boundaries and same-line token AND against original
  QZT bytes, including adjacent bytes outside a candidate granule. This
  prevents partial-token and cross-line false hits from a bound QZI sidecar.
  A QZI `complete` flag remains a declaration, not evidence that every source
  match has a posting. `SearchReport` and CLI text/JSON add
  `index_complete_declared` and `index_coverage_verified` (currently false)
  so zero hits and capped results do not overstate coverage. Incomplete token
  indexes now report a missing required key consistently across in-memory and
  file-backed search. Existing QZT/QZI bytes and per-hit
  `source=verified_original_bytes` remain unchanged. Source users constructing
  complete `SearchReport` literals must add the new fields.

- Public Writer output now stays within default Reader limits for chunk sizes,
  Chunk Table and optional index blocks, decoded CBOR items/allocation, and
  cumulative Dense Line Index allocation. Supplied Document Index records are
  checked against their source before pack succeeds. `QztFileWriter` rejects
  any nonempty sink before writing, flushes before prefix read and on success,
  checks final length, and rejects append-mode files that cannot patch the
  header in place. Failed streaming writes remain poisoned; callers discard
  partial output. `QztError::NonEmptyWriterSink` is new, and formerly accepted
  over-limit options/indexes or stale Document Index records now return errors.
  Existing valid QZT v0.1 bytes and CLI atomic replacement remain unchanged.

- Search now limits query bytes and distinct keys before key materialization;
  actual encoded posting bytes, decoded IDs, and intersection work before
  expensive query processing; and cumulative physical chunk bytes/decompressions
  before candidate decoding. Token AND verification and overlapping n-gram
  matches generate only the spans needed for the result cap. Token/ngram index
  builders reject source lines over 16 MiB by default, including single-chunk
  lines. `SearchOptions` and both index build option structs gain fields; source
  users with complete struct literals must update them. The default result cap
  changes from unlimited to 10,000. Search reports add `stop_reason` and
  `physical_decoded_chunks` (also in text/JSON CLI output). Query/posting/line
  limit failures remain errors; candidate, logical/physical decode, and result
  stops return verified partial results with a named cap. Existing QZI v1/v2
  layouts and Core byte interpretation are unchanged.

- QZI token/ngram search now checks each granule's declared half-open chunk
  span against its logical byte range and the bound QZT Chunk Table before
  counting candidate chunks or emitting hit coordinates. In-memory open checks
  all granules; file-backed search checks fetched candidates while retaining
  lazy reads. Candidate chunk counts now merge intervals instead of enumerating
  every chunk ID, so malformed wide spans are rejected without a huge loop.

- Reject impossible Chunk Table line counts before Dense Line Index (DLI)
  allocation, even without a DLI. DLI decoding now validates counts, encoded
  length, and a cumulative decoded-vector budget before fallible reservations;
  malformed declarations return errors instead of panicking. Both Reader paths
  use the new `ResourceLimits::max_dense_line_index_allocation` field (256 MiB
  default), separate from the stored index-block and CBOR limits. Source users
  constructing `ResourceLimits` with a complete struct literal must add this
  field; valid DLI expansions above the new default require an explicit limit.

- CLI file outputs now reject input/output aliases and output symlinks before
  writing. `pack`, `pack-docs`, `export`, `doc`, and `sidecar-rebuild` replace
  outputs only after successful writing and file sync; failed exports no longer
  truncate an existing destination. Post-replacement durability failures are
  reported separately from failures that leave the old output intact. On
  Windows, an existing read-only output is rejected before temporary output
  creation without changing its bytes, read-only attribute, or DACL.

## 0.1.0 - 2026-07-19

QZT v0.1 is a technical preview reference implementation of the Cold Evidence
Container format for UTF-8 text.

### Release readiness

- Ready for owner-gated crates.io publication after the public API and
  documentation prerequisites were merged. The
  [release checklist](docs/RELEASE.md) records the verified package contents,
  dry-run procedure, irreversible-action boundary, and post-publish checks.

### Added

- Added `QztReader::read_range_with_metrics` and
  `QztFileReader::read_range_with_metrics`, returning the exact requested bytes
  with decoded-chunk, decoded-byte, and compressed-payload work metrics. A
  reproducible 1 GiB benchmark and isolated RSS probe retain evidence that a
  64 KiB range restores one bounded chunk without whole-container decoding.

- Added `qzt inspect-sidecar <file.qzt> --sidecar <file.qzi>` with text and JSON
  summaries. It validates all QZI section checksums and the QZT source binding
  before exposing index type, completeness, sizing, granule, term, and postings
  metadata. Targeted manifest, terms, and postings corruption tests prove each
  failure remains isolated from QZT Core deep verification.

- Added reproducible GitHub binary distribution with `cargo-dist 0.31.0`,
  tag-only release automation, SHA-256 sidecars, shell and PowerShell
  installers, and four supported macOS/Linux/Windows targets. Both READMEs
  document a version-pinned installer, manual checksum verification, and a
  source-build fallback for the `v0.1.0-pre.2` rehearsal.

### Fixed

- CBOR decoding now enforces its allocation and item limits across the complete
  decoded value and rejects nesting beyond 64 levels before untrusted input can
  exhaust the native stack.
- Every operational CLI command now supports command-specific `--help`; `pack`
  accepts options before or after its input path. Packaged help links to the
  repository-hosted CLI contract, both READMEs include the stable crates.io
  install command, and the focused contributor test command enables the
  internal test surface it imports.

- Added Windows positioned file reads and a required Windows release build in
  normal CI after the immutable `v0.1.0-pre.1` rehearsal tag exposed that the
  file-backed partial-decompression and search path compiled only on Unix.

- Added complete English and Japanese CLI references covering every command and
  option, honest profile behavior, range/line conventions, JSON schemas,
  canonical attestation bytes, exit codes, and stdout/stderr compatibility
  rules. Top-level help and both READMEs now link to the v0.1 automation
  stability contract, and every displayed example was executed against the
  documented reproducible fixture.

- Published QZT v0.1 portable conformance vector set v1 with 14 deterministic
  valid and corrupt fixtures covering newline modes, multibyte UTF-8,
  multi-chunk layout, Dense Line and Document indexes, fixed structures,
  checksums, truncation, and non-canonical CBOR. The extended manifest records
  failure stages and language-independent error categories; a separate index
  expectation manifest makes Dense Line and Document Index support observable.
  An implementation guide, LF-stable checkout, isolated candidate generator,
  and per-file BLAKE3 freeze test make the kit usable by independent readers
  and prevent accidental mutation of the public byte contract.

- `qzt attest [--level quick|normal|deep] <file.qzt>` verifies a container
  (`deep` by default) before emitting one deterministic canonical JSON line for
  external signing or RFC 3161 timestamping. The attestation records container
  identity, original and container checksums, sizes, counts, and the exact
  verification coverage. Corrupt inputs exit 1 with empty stdout so a failed
  claim cannot be signed accidentally. The new signing and anchoring guide
  documents minisign, OpenSSL, trust boundaries, and separate proof storage.

- `qzt pack -` reads from stdin instead of a file when the input path is `-`
  (Unix pipeline convention). Example:
  `journalctl --since today | qzt pack - -o today.qzt`
  Stdin input is only supported on the streaming code path
  (`--profile core` without `--dense-line-index on`). Combining `-` with a
  non-streaming profile or `--dense-line-index on` exits with code 2 and prints
  a clear explanation to stderr so users are not surprised by silent OOM on
  large log streams. The `-o <path>` output flag remains required (stdout output
  is not possible because `QztFileWriter` requires seek). The existing atomic
  `.tmp` → rename write and all file-input behaviour are unchanged.

- `qzt search <file.qzt> <query> [--sidecar …] --format json` emits a single
  JSON object to stdout:
  `{"hits":[{"logical_offset":…,"byte_length":…,"chunk_start":…,"chunk_end":…,"source":"verified_original_bytes"},…],"metrics":{"query":"…","index_kind":"…","posting_granularity":"…","index_size_bytes":…,"source_size_bytes":…,"index_size_ratio":…,"term_lookups":…,"posting_bytes_read":…,"candidate_granules":…,"candidate_chunks":…,"decoded_bytes":…,"physical_decoded_bytes":…,"verified_matches":…,"query_time_ms":…},"capped":bool,"incomplete_reason":null|"…"}`.
  Field names match the `SearchReport` / `SearchMetrics` / `SearchHit` Rust
  struct fields directly. `incomplete_reason` is JSON `null` when there is no
  reason; a string value (e.g. `"query_shorter_than_ngram_n"`) when set. The
  `source` field and all string values are passed through `cli_json::escape` so
  queries containing `"` or other special characters never corrupt the JSON.
  The stderr incomplete-result warning is still emitted in JSON mode (stdout
  remains clean). Zero-hit searches emit `"hits":[]`. Unknown `--format` values
  exit with code 2. Default text output is unchanged (existing tests pass
  without modification). `SearchReport`, `SearchHit`, and `SearchMetrics` are
  now exported from the `qzt` crate public API.

- `qzt docs <file.qzt>` lists the Document Index entries in tab-separated columns
  (`doc_id`, `offset`, `bytes`, `first_line`, `lines`, `checksum`); the header is
  the first stdout line. `--format json` emits
  `{"documents":[{"doc_id":"…","logical_offset":…,"byte_length":…,"first_line":…,"line_count":…,"checksum":{"algorithm":"blake3","value":"…"}}]}`.
  `first_line` is converted from its 0-based stored value to 1-based in both text
  and JSON output (aligned with `qzt line` semantics). `doc_id` values containing
  literal tabs or newlines are escaped as `\t` / `\n` in text mode; JSON uses the
  existing `cli_json::escape` helper. A container without a Document Index exits 1
  in both modes (distinct from a valid index with zero entries).
- `qzt doc <file.qzt> <doc_id>` extracts one document by ID with BLAKE3
  verification by default (reads the stored checksum from the Document Index and
  calls `read_document_verified`). `--no-verify` skips the checksum check for a
  faster path. `-o <path>` writes to a file instead of stdout. An unknown `doc_id`
  or a missing Document Index exits 1; a verification failure (corrupt bytes) also
  exits 1. JSON escape and hex helpers from `cli_json` are reused for all output.

- `qzt verify` now prints two report lines after the existing compatibility line:
  `Checked chunks: <n>` and `Decoded bytes: <n>` (decoded bytes is 0 for
  `quick`/`normal` levels, and equals the original size for `deep`).
- `qzt verify --format json` outputs a single-line JSON object to stdout:
  `{"ok":true,"level":"deep","checked_chunks":297,"decoded_bytes":2423996}` on
  success, or `{"ok":false,"level":"deep","error":"..."}` (exit code 1) on
  failure. In JSON mode, all output goes to stdout; stderr is silent so JSON
  consumers need only read stdout.
- Exit codes are now documented in `qzt --help` and in `README.md` /
  `README.ja.md`: `0` = success, `1` = command failed, `2` = usage error.
- `qzt info` now appends three identity lines after the existing output:
  `Container ID` (lowercase hex UUID), `Original checksum` (`blake3:<hex>`),
  and `Newline mode`. Existing lines are unchanged.
- `qzt info --format json` outputs a single JSON object to stdout with all
  container fields including `container_id` and `original_checksum`. Unknown
  `--format` values exit with code 2. JSON is hand-assembled without a serde
  dependency via the new `src/cli_json.rs` helper module (also used by
  subsequent Value Phase 1 commands).
- Deterministic QZT Core writer and reader.
- Chunk Table, sparse line index, optional Dense Line Index, and optional
  Document Index support.
- Raw token and n-gram search MVP plus QZI sidecar technical preview.
- Product Completeness Track: file-backed `QztFileReader`, streaming writer,
  streaming verify/export, competitive benchmarks, resource governance, curated
  public API, verified evidence retrieval, portable conformance vectors, and
  acceptance threshold harness.
- `DocumentEntry::new()` constructor that derives `doc_id_hash` automatically;
  callers no longer need to depend on blake3 directly.
- `#[non_exhaustive]` on `QztError`, `VerifyLevel`, `SearchIndexSource`,
  `SidecarIndexKind`, and `CorpusKind` to allow future variant additions without
  breaking downstream match exhaustiveness.
- `QztError::DocumentNotFound` to distinguish "no document index present" from
  "id not found in index".
- `SearchMetrics::physical_decoded_bytes` reporting the uncompressed bytes
  actually decompressed during hit verification (chunk-level work), alongside
  the logical `decoded_bytes`.
- `SearchReport::incomplete_reason` is now set for queries the index cannot
  answer: `query_shorter_than_ngram_n` (n-gram query with fewer scalars than
  the index `n`) and `query_has_no_indexable_tokens` (token query with no
  ASCII-alphanumeric tokens). The CLI prints the reason and a stderr warning
  instead of returning a confident empty result.
- `QziFileSidecar`: file-backed sidecar reader with lazy lookup. Opening loads
  only the manifest and term dictionary and stream-verifies section checksums;
  posting lists and candidate granule records are fetched per query, so search
  memory scales with the candidate set instead of the sidecar size.
- `RawTokenIndex::build_from_file` / `RawNgramIndex::build_from_file` /
  `build_search_sidecar_from_file`: index construction over `QztFileReader`
  that decodes one chunk at a time (sidecar output is byte-identical to the
  in-memory builder).
- `RawTokenIndex::search_file` / `RawNgramIndex::search_file`: hit
  verification over a file-backed container that decodes only candidate
  chunks.

### Fixed

- Untrusted Chunk Table entries can no longer request an unbounded allocation:
  `ResourceLimits::max_compressed_chunk_size` is enforced during open before a
  chunk is read. File-backed normal verification now streams compressed BLAKE3
  checks through a 64 KiB buffer instead of allocating a full compressed chunk.
- `WriterBuilder::pack` now validates the profile string via `validate_profile`;
  previously any arbitrary string was accepted, producing a container whose
  metadata would be rejected at read time. All pack paths now call
  `validate_profile` unconditionally inside `pack_bytes_internal`.
- The `"memory"` profile requirement that a `DocumentIndex` must be provided is
  now enforced on every pack path, not only on the `WriterBuilder` path.
  Previously `pack_bytes_with_profile` could silently produce a `"memory"`
  container without a Document Index. **Behaviour change**: calls that relied on
  these previously-silent successes now return `QztError::MetadataInvalid`.

### Changed

- Consolidated optional writer profiles and indexes behind `WriterBuilder`.
  Removed the overlapping public helpers `pack_bytes_with_profile`,
  `pack_bytes_with_dense_line_index`, `pack_bytes_with_document_index`, and
  `pack_bytes_with_memory_profile` before the first crates.io publication.
  `pack_bytes` and `pack_bytes_with_container_id` remain for the common Core
  and deterministic-fixture cases; equivalent builder configurations preserve
  container bytes.

- Completed the public API documentation gate: the default-feature crate now
  denies `missing_docs`, all crate-root reachable fields, variants, and methods
  document their caller-visible semantics, and fallible public APIs describe
  error conditions. `make doc` continues to treat every rustdoc warning as an
  error for the all-feature surface.
- Removed the temporary `missing_errors_doc` and `missing_panics_doc` Clippy
  allowances. Module-wide `allow(dead_code)` suppression is gone; the few
  conformance-fixture helpers used only by `internal-testing` now carry narrow,
  reasoned item-level exceptions.

- Migrated the crate and fuzz manifests to Rust 2024 edition.

- `QztError::Display` now emits human-readable messages for all variants instead
  of delegating to `{error:?}` (Debug output). Variant identifiers such as
  `InvalidMagic` no longer appear raw in error text.
- `QztError::NotImplemented` removed; replaced by two purpose-built variants:
  - `QztError::Io(std::io::ErrorKind)` — preserves OS-level I/O error kind
    (file not found, permission denied, write failure, …).
  - `QztError::UnsupportedIndexMode(&'static str)` — signals that the requested
    search index mode is not supported by this implementation.
- `QztFileReader::open_path` and `QziFileSidecar::open_path` now return
  `QztError::Io(kind)` instead of `QztError::ContainerCorrupt` when the
  underlying `File::open` or `File::metadata` call fails.
- `export_to` write failures now return `QztError::Io(kind)` instead of
  `QztError::ContainerCorrupt`.
- `qzt search`, `qzt info`, and `qzt sidecar-rebuild` now run on the
  bounded-memory `QztFileReader` instead of loading the whole container (and
  sidecar) into memory. On a 42 MB / 400K-line corpus with an n-gram sidecar,
  a rare sidecar query dropped from 518 MB to 9.8 MB max RSS (1.33 s to
  0.04 s) and an 80K-hit dense query from 532 MB to 36 MB (1.11 s to 0.17 s).
  Index builds still hold the posting map in memory.
- The search index builder streams chunk-by-chunk and finds chunk spans by
  binary search, removing the O(lines x chunks) granule scan.

- Search hit verification reuses a single-chunk decode cache, so hit-dense
  queries decode each candidate chunk once instead of once per candidate
  granule (measured 16.4 s -> sub-second on a 45 MB corpus with 4,124 hits).
- `qzt export` streams chunks directly to the output file or stdout instead of
  materializing the whole original in memory, matching the documented
  bounded-memory guarantee.
- `make bench-release` now actually builds with `--release`; earlier recorded
  throughput numbers in `tasks/status.md` were debug-build values.
- The quality gate (`make check` and CI) also compiles the default-features
  surface via `cargo check --lib --bins`; internal-testing-only fixture helpers
  use narrow, reasoned item-level `allow(dead_code)` attributes where needed.
- **Public API signatures** (pedantic pass, #9): `pack_bytes_with_document_index`
  and `pack_bytes_with_memory_profile` now take `&DocumentIndex` instead of an
  owned value; `run_release_benchmark_with_corpus` now takes `&[u8]` instead of
  `Vec<u8>`.

### Deferred

- Production-ready performance claims until Phase18 and Phase23 evidence is
  recorded.
