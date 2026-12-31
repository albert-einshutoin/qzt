# QZT — Cold Evidence Container for Text

日本語版: [README.ja.md](README.ja.md) · [![CI](https://github.com/albert-einshutoin/qzt/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/albert-einshutoin/qzt/actions/workflows/ci.yml?query=branch%3Amain)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)

> Store large text once, prove it later: chunked zstd archives with
> BLAKE3-verified random access, line addressing, and verified search.

## Why QZT

- **Verified evidence** — bind every read and attestation to the original bytes.
- **Random access** — restore byte or line ranges without full decompression.
- **Verified search** — recheck token and n-gram hits against original bytes.

## Install

Use these commands with [v0.1.0-pre.10](https://github.com/albert-einshutoin/qzt/releases/tag/v0.1.0-pre.10)
once the matching assets appear on that page. Until then, see the
[verified pre.9 install instructions](https://github.com/albert-einshutoin/qzt/blob/632826411bc00aeccdbb906cd6221c874a27ebaf/README.md#install).
QZT v0.1 remains a technical preview. Download the archive and matching
`.sha256` asset for your OS/architecture, verify the checksum, then extract.
For Apple silicon (use `x86_64-apple-darwin` or
`x86_64-unknown-linux-gnu` on those hosts):

```sh
set -eu
release=v0.1.0-pre.10
target=aarch64-apple-darwin
archive="qzt-${target}.tar.xz"
base="https://github.com/albert-einshutoin/qzt/releases/download/${release}"
curl --proto '=https' --tlsv1.2 -fLO "${base}/${archive}"
curl --proto '=https' --tlsv1.2 -fLO "${base}/${archive}.sha256"
expected="$(awk 'NF { print $1; exit }' "${archive}.sha256")"
if command -v shasum >/dev/null 2>&1; then
  actual="$(shasum -a 256 "${archive}" | awk '{ print $1 }')"
else
  actual="$(sha256sum "${archive}" | awk '{ print $1 }')"
fi
test "${expected}" = "${actual}"
tar -xJf "${archive}"
QZT_BIN="$(pwd)/qzt-${target}/qzt"
test "$("$QZT_BIN" --version)" = 'qzt 0.1.0-pre.10'
```

The selected binary must report `qzt 0.1.0-pre.10`. Verify the sidecar's
authenticity through the Release and repository channel you trust. Set
`QZT_BIN` to the extracted binary's absolute path for the tour below.

<details>
<summary>Windows, installer, and source build options</summary>

<br>

Windows users can download `qzt-x86_64-pc-windows-msvc.zip` and its
`.zip.sha256` sidecar from the same Release, verify before extraction, and run
the extracted `qzt.exe`:

```powershell
$ErrorActionPreference = "Stop"
$release = "v0.1.0-pre.10"
$installDir = Join-Path ([IO.Path]::GetTempPath()) ("qzt-install-" + [Guid]::NewGuid())
New-Item -ItemType Directory $installDir | Out-Null
Set-Location $installDir
$archive = "qzt-x86_64-pc-windows-msvc.zip"
$base = "https://github.com/albert-einshutoin/qzt/releases/download/$release"
Invoke-WebRequest "$base/$archive" -OutFile $archive
Invoke-WebRequest "$base/$archive.sha256" -OutFile "$archive.sha256"
$fields = (Get-Content "$archive.sha256" -Raw).Trim() -split '\s+'
if ($fields.Count -ne 2 -or $fields[0] -notmatch '^[0-9a-fA-F]{64}$' -or
    $fields[1].TrimStart('*') -ne $archive) { throw "Invalid checksum sidecar" }
$expected = $fields[0]
$actual = (Get-FileHash -Algorithm SHA256 $archive).Hash
if ($expected -ne $actual) { throw "SHA-256 checksum mismatch" }
Expand-Archive $archive -DestinationPath extracted
$QztBin = (Resolve-Path "extracted/qzt.exe").Path
$version = & $QztBin --version
if ($LASTEXITCODE -ne 0 -or $version -ne 'qzt 0.1.0-pre.10') { throw "Wrong binary version" }
```

The selected [shell installer](https://github.com/albert-einshutoin/qzt/releases/download/v0.1.0-pre.10/qzt-installer.sh)
and [PowerShell installer](https://github.com/albert-einshutoin/qzt/releases/download/v0.1.0-pre.10/qzt-installer.ps1)
are alternatives. On macOS, the shell installer skips its own SHA-256 check if
`sha256sum` is unavailable; use the archive and separately downloaded sidecar
steps above, or provide `sha256sum` before running the installer. To build
**this selected version** from its source tag with
Rust 1.87+:

```sh
cargo install --git https://github.com/albert-einshutoin/qzt --tag v0.1.0-pre.10 --locked qzt
```

`cargo install qzt --version 0.1.0 --locked` is only an option after stable
`0.1.0` is published on crates.io; it is not this prerelease's install path.

</details>

## 60-second Tour

For platform prerequisites and the PowerShell tour, see the
[public workflow guide](docs/guides/public-workflow.md).
Use the verified pre.10 binary from above (`QZT_BIN` must be its absolute
path). Run this in a POSIX shell with `mktemp` and `cmp`. It creates a
disposable directory:

```sh
set -eu
test -x "$QZT_BIN"
tour_dir="$(mktemp -d)"
cd "$tour_dir"
printf 'alpha\nbeta\nerror gamma\n' > app.log
"$QZT_BIN" pack app.log -o app.qzt
"$QZT_BIN" info app.qzt --format json
"$QZT_BIN" range app.qzt --lines 2:2
"$QZT_BIN" sidecar-rebuild app.qzt -o app.qzt.qzi
"$QZT_BIN" inspect-sidecar app.qzt --sidecar app.qzt.qzi --format json
"$QZT_BIN" search app.qzt error --sidecar app.qzt.qzi --format json
"$QZT_BIN" verify app.qzt --deep --format json
"$QZT_BIN" attest app.qzt > app.attest.json
"$QZT_BIN" export app.qzt -o restored.log
cmp app.log restored.log
```

`info` reports 23 original bytes and 3 lines; `range` prints `beta` with
its newline. Search returns one `error` hit at byte offset 11 with
`source=verified_original_bytes`, `capped=false`, and
`index_coverage_verified=false`; this last field does not prove that every
source match was indexed. Deep verification reports `ok=true` and recomputes
the original checksum. The deterministic attestation has
`attestation_schema=qzt-attestation-v1`; keep any pre.2 versionless
attestation with its original signature/timestamp. `cmp` succeeds only if
export restored every byte. Follow the [full context workflow](docs/guides/public-workflow.md)
for POSIX or native PowerShell. The [C4 smoke profile](docs/guides/public-workflow-smoke.md)
checks selected binary hashes, context bytes, golden vectors and result contracts.
The [pre.5 smoke](docs/guides/examples/smoke-pre5-release-tour.sh) and
[pre.5 published verification](https://github.com/albert-einshutoin/qzt/issues/323)
document earlier releases.

## CLI version and format

The [CLI reference](docs/CLI.md) and operational guides below describe the
`v0.1.0-pre.10` binary. The QZT container format remains `qzt-0.1`,
independent of the CLI distribution version. Search hits are checked against
original bytes, but a sidecar's completeness claim does not establish exhaustive
coverage; named caps return verified partial results and hard limits are errors.
See the [pre.2 migration guide](docs/releases/v0.1.0-pre.3-migration.md)
before changing attestation or resource-limit automation.

## Use Cases

- **[Server log preservation](docs/guides/log-preservation.md)** — stream logs
  into daily containers, deep-verify them on a schedule, and anchor
  deterministic attestations separately.
- **[Pipeline artifact fixation](docs/guides/artifact-fixation.md)** — use
  `pack-docs` to bind each input artifact to a named, checksum-verified document
  inside one container.
- **[Incident search operations](docs/guides/search-operations.md)** — search a
  rebuildable QZI sidecar under explicit budgets, then disclose only the
  verified byte or line range needed for an investigation.

## Status & Limitations

QZT v0.1 Core is a release candidate; QZI search and the product remain an
experimental `v0.1 technical preview`, not production-ready software.

```text
- QZT v0.1 Core: release candidate
- Search Extension / QZI sidecar: technical preview
- Product status: experimental reference implementation
```

## What QZT is not

QZT is a `v0.1 technical preview` with deliberately narrow boundaries:

- It is **not a replacement for zstd**. QZT uses independent zstd frames to
  add seeking, integrity metadata, and evidence-oriented indexes.
- It **does not display text without decompression**. A range read decompresses
  only the chunks intersecting that range instead of the whole container.
- It is **not Memory Pager** and does not provide a mutable virtual-memory or
  operating-system paging abstraction.
- It is **not a vector database or FM-index**. QZI provides raw token or n-gram
  candidate lookup and verifies every reported hit against original bytes.

QZI (`.qzi`) is a derived, rebuildable, untrusted search sidecar—not part of
the Core container format. Review its fail-closed boundary and on-disk layout
in the [QZI v0.1 Sidecar Spec](docs/QZI_v0.1_Sidecar_Spec.md) before adoption.
Search rechecks each returned hit against original bytes, including token
boundaries and same-line token AND. `index_complete_declared` reflects an index
declaration; `index_coverage_verified` is currently false, so even an uncapped
zero-hit search does not prove that the source contains no match.

QZT v0.1 is a reference implementation focused on spec coverage and correctness.
Known limitations before production use:

- **Memory use depends on the command.** By default, `pack` streams the input
  and retains chunk metadata. `pack-docs` reads all inputs into memory.
  `range` buffers the requested bytes. `search --sidecar` reads selected
  posting lists and candidate granules, but opening the QZI still checks
  section checksums and loads the dictionary.
  Building an index (`qzt sidecar-rebuild`, or `qzt search` without
  `--sidecar`) still holds the full posting map in memory — roughly the
  sidecar size expanded — so build sidecars on a machine sized for the corpus.
  Query limits now bound keys, posting processing, verified logical bytes,
  actual chunk decompression, and returned spans; they do not bound the whole
  index build or process RSS. Source lines over 16 MiB are rejected by default.
  See the [search budget table](docs/QZT_v0.1_Memory_Guarantees.md#search-and-index-build-budgets).
- **Transient search index**: `qzt search` without `--sidecar` rebuilds the
  search index on every invocation (chunk-at-a-time decode, but the full index
  stays in memory).  For repeated searches, use `qzt sidecar-rebuild` once and
  then `qzt search --sidecar <file.qzi>`.
- **Token search is co-occurrence, not phrase search**: A multi-token query
  `"foo bar"` matches lines that contain both tokens in any order.  Tokens do
  not need to be adjacent. Tokenization accepts ASCII alphanumerics plus `_`
  and `-`, and lowercases ASCII before indexing. Use the n-gram path for
  substring or CJK-style search. This is not grep-compatible.
- **Normalized search not implemented**: `SearchIndexSource::NormalizedUtf8`
  (Unicode normalization, case folding, width folding) is not yet implemented.
- **Large indexes in Rust**. The [disk QZI preview](docs/disk-qzi.md) in
  pre.10 spills postings to disk and reads unverified trigram lists and byte
  windows without decoding the original. Current source reads pre.10 disk indexes
  and writes `QZIDSK02` with bitmaps for frequent terms. Upgrade readers before
  rebuilding. The pre.10 Rust library rejects the new format. CLI indexes
  are unchanged.
- **Sidecar size**: current CLI writers emit the compact QZI v2 layout. Existing
  QZI v1 sidecars remain readable, but must be rebuilt to receive the v2 space
  reduction. The release gate keeps token and n-gram sidecars at or below 1.7x
  source size on the reproducible 10 MB high-cardinality log corpus; results on
  a different vocabulary or line shape may vary.
- **Benchmark evidence is local, not an SLA**: see the [July 2026 v0.1
  report](docs/benchmarks/2026-07-v0.1.md) for raw-zstd range evidence and
  ripgrep / SQLite FTS5 correctness checks. Tantivy, Lucene, seekable-zstd,
  production logs, and cross-tool search latency remain unmeasured.
- **Development-code CLI costs**: the [September 2026 100 MiB
  report](docs/benchmarks/2026-09-cli-cost.md) separately measures fresh-process
  CLI search, file-backed QZT/QZI open, reused-object search, independent QZI
  build time/peak RSS, concurrency, and combined storage. Its results are for
  the cited development commit and synthetic corpus, not the published
  `v0.1.0-pre.5` binary or a service guarantee.

### Reproducing the performance numbers

The earlier benchmark figures are local evidence, not an SLA or production
guarantee. Reproduce the historical release benchmark and profiling run with:

```sh
cargo test --test release_hardening -- --nocapture
make bench-profile
```

For a quicker profile iteration:

```sh
QZT_RELEASE_BENCH_QUERY_REPETITIONS=5 QZT_RELEASE_BENCH_QUERY_WARMUP_REPETITIONS=2 make bench-profile
```

The equivalent convenience target for routine evidence checks is:

```sh
make bench-profile-quick
```

See [the release-hardening guide](docs/QZT_v0.1_Release_Hardening.md) for corpus
details, metric definitions, and additional profiling targets.

The [September CLI cost report](docs/benchmarks/2026-09-cli-cost.md) gives the
full command and raw log for its development-code measurement. To repeat it,
check out the [QZT repository](https://github.com/albert-einshutoin/qzt),
build `qzt` and `cli_cost_probe` in release mode, then run
[`scripts/cli-cost-benchmark.py`](https://github.com/albert-einshutoin/qzt/blob/main/scripts/cli-cost-benchmark.py)
with a new work and log directory as shown in the report. This script is a
repository tool and is not included in the crate package.

### Optional competitive benchmarks

Phase 18 includes an optional competitive benchmark harness. Its measurements
are reproducible local evidence, not an SLA or production performance guarantee.

The portable smoke test does not require external tools:

```sh
cargo test --test phase18_competitive_benchmark -- --nocapture
```

Comparisons with ripgrep and SQLite FTS5 are enabled by `bench-compete`. A
comparator is skipped when `rg` or an FTS5-enabled `sqlite3` is unavailable;
available tools must match the reference byte-scan hit count.

```sh
cargo test --release --all-features --test phase18_competitive_benchmark -- --nocapture
```

See [the competitive benchmark methodology](docs/QZT_v0.1_Competitive_Benchmarks.md)
for details and guidance on when to use QZT.

For the production-scale range-access result, including decoded bytes,
compressed payload reads, and an isolated peak-RSS probe, see the
[1 GiB partial-decompression evidence](docs/benchmarks/2026-07-partial-decompression.md).

## Local Quality Gate

```sh
make check
```

The gate runs:

```text
- cargo fmt --all -- --check
- cargo clippy --all-targets --all-features -- -D warnings
- cargo check --lib --bins
- cargo test --all-targets --all-features
```

## Round-trip Smoke Test

The smallest successful path with one text file: pack, inspect, export, and
confirm round-trip equality. QZT is a `v0.1 technical preview`—an experimental
reference implementation, not production-ready software.

From a local checkout, build that checkout's CLI in release mode first. Its
behavior follows the checked-out commit, not the published asset:

```sh
cargo build --release
./target/release/qzt --help
```

The binary remains at `./target/release/qzt` unless you install it on your
`PATH`.

Prepare a plain text file (for example `input.txt`), then:

```sh
./target/release/qzt pack input.txt -o output.qzt
./target/release/qzt info output.qzt
./target/release/qzt export output.qzt -o restored.txt
diff input.txt restored.txt
```

No output from `diff` means the restored bytes match the source.

## CLI Reference

This command map and [the CLI reference](docs/CLI.md) describe the pre.10
automation contract. See the [changes and verification steps](docs/releases/v0.1.0-pre.10-candidate.md).
The QZT format version and CLI version are independent.

```sh
qzt pack input.txt -o output.qzt
journalctl --since today | qzt pack - -o today.qzt
qzt pack-docs server-a.log server-b.log report.txt -o bundle.qzt
qzt pack-docs server-a.log server-b.log -o logs.qzt --doc-id-prefix logs/ --profile memory
qzt info output.qzt
qzt info output.qzt --format json
qzt attest output.qzt > output.attest.json
qzt export output.qzt -o restored.txt
qzt range output.qzt --bytes 0:1024
qzt range output.qzt --lines 1:10
qzt line output.qzt 1
qzt docs bundle.qzt
qzt docs bundle.qzt --format json
qzt doc bundle.qzt report.txt
qzt doc bundle.qzt report.txt -o out.txt
qzt doc bundle.qzt report.txt --no-verify
qzt verify output.qzt --deep
qzt sidecar-rebuild output.qzt -o output.qzt.qzi
qzt search output.qzt "error" --sidecar output.qzt.qzi
qzt search output.qzt "error" --sidecar output.qzt.qzi --format json
```

### Multi-document evidence containers

`qzt pack-docs` concatenates input files in the order given, with no inserted
separator, and records each file as a separately verified document. Document
IDs are the input basenames; use `--doc-id-prefix logs/` to make them
`logs/server-a.log`. Duplicate IDs are rejected as a usage error rather than
silently making `qzt doc` ambiguous.

`pack-docs` reads the complete inputs before packing, so it uses memory
proportional to their total size. Its `memory` profile defaults to a 256 KiB
target and 2 MiB maximum chunk, keeping small document and range reads bounded;
the smaller chunks can reduce compression ratio. Set `--chunk-size` and
`--max-chunk-size` explicitly when a different retrieval/compression trade-off
is appropriate.

Library users can obtain the same generated metadata without calculating chunk
or line fields themselves:

```rust
use qzt::{DocumentSpan, WriterBuilder};

let input = b"first\nsecond\n";
let container = WriterBuilder::new()
    .document_spans(vec![
        DocumentSpan::new("first.txt", 0, 6),
        DocumentSpan::new("second.txt", 6, 7),
    ])
    .pack(input)?;
```

The public Writers reject settings or optional indexes that the default
Readers cannot open and deep-verify. `QztFileWriter` requires an actually empty,
faithful random-access `Read + Write + Seek` sink; it rejects existing bytes
before writing even when positioned at zero or EOF. A zero-length sink with an
advanced seek position is reset to zero. `finish()` flushes and leaves the sink
at EOF, but flush is not filesystem sync. If streaming fails after it begins,
discard its partial output. CLI `pack` and `pack-docs` preserve existing output
through their temporary-file replacement path.

Range semantics: `--bytes A:B` is a half-open byte range `[A, B)`, while
`--lines A:B` is 1-based and inclusive on both ends. `qzt line FILE N` returns
the same raw line bytes as `qzt range FILE --lines N:N` — a convenience wrapper
for a single-line range. On an empty container, `qzt line FILE 1` writes no
stdout, reports that the line is out of range, and exits with exit code **1**.
A single-line n-gram query shorter
than the index `n` (default 3) cannot be answered by the index; instead of a
confident empty result the CLI reports
`incomplete_reason=query_shorter_than_ngram_n` and prints a warning.

**Pre.10** can verify multiline n-gram literals,
group lines for a smaller index, and return excerpts for several queries
from one open file. See [CLI limits](docs/CLI.md) and
[local measurements](docs/benchmarks/grouped-search.md).

```sh
qzt sidecar-rebuild file.qzt -o file.qzi --index ngram --block-bytes 64KiB
qzt search file.qzt timeout --query retry --sidecar file.qzi --context 1 --format json
```

## Exit Codes

```text
Exit codes:
  0  success (verify: container is valid)
  1  command failed (verify: container is corrupt or unreadable)
  2  usage error (unknown option / missing argument)
```

## Troubleshooting

QZT remains a `v0.1 technical preview`; treat the following as constraints of
the reference implementation rather than production-ready behavior.

### Sidecar is stale or belongs to another container

QZI is bound to one exact QZT container. A stale or mismatched `.qzi` fails
closed on the sidecar path; the source `.qzt` still supports Core read, export,
range access, and verify without that sidecar. Rebuild it from the current
container:

```sh
qzt sidecar-rebuild file.qzt -o file.qzt.qzi
```

### High RSS or OOM during `qzt sidecar-rebuild`

`qzt sidecar-rebuild` decodes the source a chunk at a time, but the v0.1
builder still retains the full term dictionary and posting map while producing
the sidecar. Peak memory therefore grows with corpus vocabulary and posting
volume, and may be much larger than one decoded chunk. The n-gram builder now
stores postings in growing vectors; a [bounded local measurement](docs/benchmarks/2026-09-issue27-ngram-build.md)
found lower peak RSS and build time without changing QZI bytes, but this is not
a fixed memory limit.

Build the sidecar on a machine sized for the corpus, then reuse it for repeated
queries. `qzt search --sidecar <file.qzi>` uses the file-backed reader and
loads the queried posting lists and candidate granules instead of rebuilding
the complete posting map. This is technical-preview guidance, not a production
memory SLA.

### Search capped at result limit (`capped=true`)

When a search reaches the result cap, the report shows
`capped=true` in the metrics line (text mode) or JSON `"capped": true`. This is
**not** a failure: the command still exits **0** with the hits found up to the
limit. `stop_reason=max_search_results` names the limit. `incomplete_reason`
remains independent: a sidecar declaring `complete=false` retains
`index_complete_declared=false` even when hits are returned or a cap stops the
search. A capped result does not establish whether more matches exist.

Raise the cap with `--max-results <N>` when you need more hits (for example
`qzt search file.qzt needle --max-results 100`).

### `qzt pack -` (stdin) rejects the request

Stdin packing only works with `--profile core` and requires `-o <path>`.
Stdout output, other profiles, and `--dense-line-index on` are unsupported for
stdin input and exit with code **2** as usage errors.

### n-gram query is shorter than index `n`

If a single-line query is shorter than the sidecar's n-gram `n` (default 3), the index
cannot answer it. Search does not report a confident empty result; it prints a
warning and sets `incomplete_reason=query_shorter_than_ngram_n`.

### Token query has no indexable tokens

A token query containing only whitespace, punctuation, or non-ASCII text has
no token keys under the ASCII tokenization contract. Search does not report a
confident empty result; it exits successfully with a warning and sets
`incomplete_reason=query_has_no_indexable_tokens`. This differs from
`query_shorter_than_ngram_n`, which indicates that no line fragment supplies
an n-gram of the configured width and indexed boundaries cannot answer the query. Use n-gram search for substring or CJK-style input.

### Memory profile requires a Document Index

The `memory` profile requires a Document Index. With a file input, the
published pre.8 `qzt pack --profile memory` reads the file and exits **1**.
Pre.10 rejects this option before reading input and
exits with code **2**. Use `qzt pack-docs --profile memory` for file inputs,
or call `WriterBuilder::new().profile("memory").document_index(index)` from
Rust. Choose another profile such as `core` when a Document Index is not
required.

## Documentation

- Reference map: [Documentation index](docs/README.md)
- Vulnerability reporting: [Security Policy](SECURITY.md)
- Contributor workflow: [Contributing Guide](CONTRIBUTING.md)
- Core spec summary: [docs/QZT_v0.1_Core_Spec.md](https://github.com/albert-einshutoin/qzt/blob/main/docs/QZT_v0.1_Core_Spec.md)
- Format stability: [docs/QZT_v0.1_Format_Stability.md](docs/QZT_v0.1_Format_Stability.md)
- Memory guarantees: [docs/QZT_v0.1_Memory_Guarantees.md](docs/QZT_v0.1_Memory_Guarantees.md)
- Competitive benchmark methodology: [docs/QZT_v0.1_Competitive_Benchmarks.md](docs/QZT_v0.1_Competitive_Benchmarks.md)
- Validation corpus: [docs/QZT_v0.1_Validation_Corpus.md](docs/QZT_v0.1_Validation_Corpus.md)
- Public API stability: [docs/API_STABILITY.md](docs/API_STABILITY.md)
- QZI sidecar spec: [docs/QZI_v0.1_Sidecar_Spec.md](docs/QZI_v0.1_Sidecar_Spec.md)
- Attestation signing and anchoring: [docs/guides/attestation.md](docs/guides/attestation.md)
- Core readiness: [docs/QZT_v0.1_Core_Readiness.md](docs/QZT_v0.1_Core_Readiness.md)
- Release hardening: [docs/QZT_v0.1_Release_Hardening.md](docs/QZT_v0.1_Release_Hardening.md)
- Current priorities and deferred work: [roadmap #31](https://github.com/albert-einshutoin/qzt/issues/31)
- Current progress summary: [tasks/status.md](https://github.com/albert-einshutoin/qzt/blob/main/tasks/status.md)
- Historical implementation phases: [tasks/README.md](https://github.com/albert-einshutoin/qzt/blob/main/tasks/README.md)

## Development

Implementation proceeded in two tracks; Phase 0–23 are complete for their
original scope:

- **v0.1 Core (Phase 0–13)**: deterministic CBOR, fixed structures, UTF-8
  chunker, no-dictionary zstd writer, reader open/info/export, verify levels,
  sparse/dense line index, document index, dictionaries, resource limits, and
  the transient search extension with QZI sidecar.
- **Product Completeness (Phase 14–23)**: open-source hygiene, file-backed
  seeking reader (`QztFileReader`), streaming verify/export/writer, competitive
  benchmarks, resource governance, a curated public API, verified evidence
  retrieval, and portable conformance vectors with a frozen format-stability
  statement.

The [value roadmap #47](https://github.com/albert-einshutoin/qzt/issues/47),
all its child issues #33–#46, the ten preview-hardening issues in #31, and the
[#307 FFI audit](https://github.com/albert-einshutoin/qzt/issues/307) are
complete. Core remains a release candidate; QZI search and the product remain
a technical preview. The [pre.8 verification record](docs/releases/v0.1.0-pre.8-published.md) covers [v0.1.0-pre.8](https://github.com/albert-einshutoin/qzt/releases/tag/v0.1.0-pre.8)
whose binary comes from fixed tag commit `858d5eeb097ce240a211ca498d88533c71a5b3f4`; later documentation
and verification commits do not change that binary. [#31](https://github.com/albert-einshutoin/qzt/issues/31)
owns current priorities and deferred work; child issues and PRs hold evidence.
The English/Japanese [status](https://github.com/albert-einshutoin/qzt/blob/main/tasks/status.md)
and [status.ja.md](https://github.com/albert-einshutoin/qzt/blob/main/tasks/status.ja.md)
summarize progress. [Phase documents](https://github.com/albert-einshutoin/qzt/tree/main/tasks)
and the 2026-06 Post-Phase23 wave plan are historical references.
