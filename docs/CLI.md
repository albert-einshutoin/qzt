# qzt CLI Reference (published pre.8; QZT format v0.1)

This page describes the published `v0.1.0-pre.8` CLI, including context,
and its automation contract. The `--max-build-*` options marked pre.7 below
first shipped in pre.7; earlier public binaries do not have them.
Product source is `858d5eeb097ce240a211ca498d88533c71a5b3f4`;
[actual Release verification](releases/v0.1.0-pre.8-published.md) passed on four native targets.
Use the [fixed-version installation steps](../README.md#install).
`v0.1` identifies the container format, not the CLI distribution. Examples
here use the fixture in [Reproducing the examples](#reproducing-the-examples).

Japanese: [CLI.ja.md](CLI.ja.md)

## Stability contract

### Exit codes

These meanings are frozen for v0.1:

| Code | Meaning |
|---:|---|
| `0` | The command completed successfully. For `verify`, the requested verification passed. |
| `1` | The requested operation failed: unreadable or corrupt input, failed verification, missing document, I/O failure, and similar runtime errors. |
| `2` | Usage error: unknown option, missing argument, or invalid option value. |

### Machine-readable output

- Output explicitly selected with `--format json` is the automation interface.
- Adding a JSON key is backward-compatible. Removing or renaming a key, changing
  its JSON type, or changing its documented meaning is breaking.
- Consumers must ignore unknown keys.
- Object key order and pretty-print whitespace are not stable, except for
  `attest`, whose exact canonical bytes are specified below.
- Integer values are exact. Floating-point formatting, precision, and timing
  values such as `query_time_ms` are not stable.
- Text output is for people. Existing leading lines are preserved where
  practical, but lines may be appended. Do not parse text when JSON exists.

### stdout and stderr

- Successful data goes to stdout, or to the file selected by `-o`.
- Usage errors and ordinary runtime errors go to stderr.
- Warnings and incomplete-search notices go to stderr, including in JSON mode;
  stdout remains valid JSON.
- `verify --format json` is the deliberate exception: verification failure
  writes one `{ "ok": false, ... }` object to stdout, keeps stderr empty, and
  exits `1`.
- `attest` verifies before writing anything. A verification failure leaves
  stdout empty. A stdout I/O failure exits `1` and reports to stderr, but bytes
  already accepted by the output stream cannot be retracted and may be partial.
- No command writes progress output today. Progress output may be added only to
  stderr.

### Interpreting search, context and verify results

Read command status first, then the report's scope. Exit `0` means the requested
operation succeeded; it does not mean exhaustive search, complete context or
deep verification. These are independent properties:

| Observation | What is established | What is not established |
|---|---|---|
| Search hit with `source=verified_original_bytes` | That returned hit satisfies the query's token/ngram semantics in original bytes. | That every match was returned, or that the full query belongs to one document. |
| `capped=true`, named `stop_reason` | Search stopped at a configured cap, including when `hits=[]`. | Absence of further matches; reaching a result cap does not prove another match exists. |
| `incomplete_reason` is non-null | The query/index cannot supply a complete answer; inspect the reason. | A negative finding, even with zero hits and no cap. |
| `capped=false`, null reason, `hits=[]` | This index/query operation returned no verified hits. | Absence in the original: `index_coverage_verified=false` means coverage unknown. |
| `index_complete_declared=true` | The index declares completeness. | Verified coverage; checksums/source binding do not prove posting completeness. |
| Context `before.stop` or `after.stop` is `budget`; excerpt fragment flag is true | Bounded bytes were returned; the indicated edge may cut a line. | All requested context lines, or bytes outside the excerpt. Check both stop reasons and both fragment flags independently. |
| Context stop is `scope_boundary` | Retrieval reached the selected document/container scope boundary. | Context beyond that scope; a document boundary can split a physical line. |
| Context mapping is `ambiguous`, `cross_document`, `unmapped` or `no_document_index` | The hit cannot be assigned uniquely; context uses container scope. | Unique document ownership. `unique` also does not verify the document checksum or the search query. |
| Verify `ok=true` | Only the requested `level` and reported counters/statuses passed. | Deep verification after quick/normal, QZI validation, search coverage or external provenance. |
| Exit `1`: corrupt QZT or rejected QZI | The requested operation failed; no successful search/context report is produced. | A zero-hit finding. Core `verify` does not read the QZI and may still pass if only the sidecar is damaged. |

Automation must check the exit code before accepting output, require the
documented keys and JSON types, and reject missing fields or unknown status
values for the property it needs. Ignore unknown *keys* for compatibility;
do not interpret an unknown state as successful verification. A missing
coverage field is not evidence of coverage. Do not rely on the presence or
absence of a stderr warning: capped results and unknown coverage can exit `0`
without a warning.

For search, retain verified hits independently of completeness, then read
`capped`/`stop_reason`, `incomplete_reason` and `index_coverage_verified`.
There is currently no CLI report that proves an exhaustive negative result.
For context, check mapping/scope, both side stops and both fragment flags;
recover exact bytes from `excerpt.bytes_hex`, not the display text. Even two
`complete` stops cover only requested context in the selected scope, and the
`verification` fields cover only their stated work. For verify, require
`ok=true` at the requested level and inspect the counters/statuses; an absent
optional checksum/index is not a verified one. Failure JSON (`ok:false`) on
stdout is the deliberate `verify --format json` exception described above.

### File output safety

`pack`, `pack-docs`, `export`, `doc`, and `sidecar-rebuild` reject an output that
is the same file as any named input, before writing. The check follows input
links and compares filesystem identity (device/inode on Unix, volume/file ID on Windows),
so relative and absolute names, hard links, and case aliases on a
case-insensitive filesystem are covered. An output path that is a symlink,
including a dangling symlink, is rejected even when it points elsewhere.

**Published pre.8 can overwrite a redirected input file.** When running
`qzt pack - -o archive.qzt < input.log`, always choose a separate output.
The development version also checks regular files redirected directly to
stdin, including hard links. Neither version can identify a file behind a pipe.

These commands create a new temporary file in the output directory, preserve
an existing output file's mode and access ACL, complete writing and validation,
flush and sync the temporary file, then replace the output. On Windows, an
existing output with the read-only attribute is rejected before temporary file
creation, without changing its bytes, attribute, or DACL. Writable existing
outputs and new paths retain normal replacement behavior. A failure before
replacement leaves the input and existing output unchanged; a failed new
output has no completed output name. Temporary files are removed on failure;
if removal fails, stderr includes both the original error and the remaining
temporary path. A replacement failure exits `1` and reports that its outcome
must be inspected. A failure **after** replacement during directory durability
confirmation exits `1` and explicitly reports that the output was replaced but
durability is unconfirmed. Do not interpret that result as an unchanged output.

On macOS, access ACLs are copied with `fcopyfile`; on Linux, POSIX access ACLs
are copied through `system.posix_acl_access`; on Windows, the DACL is copied
from the existing output's security descriptor. If that copy fails, the
replacement is abandoned. Ownership, non-access extended attributes, and
filesystem-specific security labels are not part of the preserved metadata.
On macOS and Linux, replacement is a same-directory rename followed by a
`sync_all` of the parent directory. On Windows, replacement uses
`MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` in the same directory. Its
return value confirms the move, but there is no separate portable directory
sync here. Microsoft's explicit flush guarantee for `WRITE_THROUGH` covers
copy-and-delete moves, which this same-volume path does not use; successful
Windows output therefore does not prove crash durability of the directory
entry. These steps do not promise power-loss durability on every filesystem or
network mount. Filesystem changes by another process during the operation
remain outside this CLI contract. stdout commands are streams: bytes already
accepted by stdout cannot be rolled back on later failure.

## Commands

### `qzt help`, `qzt --help`, `qzt version`, `qzt --version`

`help`, `-h`, and `--help` print top-level help and exit `0`. `-V` and
`--version`, as well as the `version` command, print `qzt <version>` and exit
`0`.

For command help, use `qzt help <COMMAND>` or `qzt <COMMAND> --help`.
The published pre.8 CLI treats `--help` and `-h` anywhere in a command as
a help request. In development builds after pre.8 only the first argument
after the command requests help. For example, `qzt search data.qzt --help`
searches for the token and `qzt doc bundle.qzt -h` reads document `-h`.

### `qzt pack <INPUT|-> -o <OUTPUT> [OPTIONS]`

Pack one UTF-8 byte stream. Options may appear before or after `INPUT`.

| Option | Meaning and default |
|---|---|
| `-o, --output <PATH>` | Required QZT output path. |
| `--profile <PROFILE>` | `minimal`, `core` (default), `log`, or `archive`. Use `pack-docs` for `memory`. |
| `--chunk-size <BYTES>` | Target chunk size; default 4 MiB. |
| `--max-chunk-size <BYTES>` | Hard chunk size; default 16 MiB. |
| `--zstd-level <LEVEL>` | zstd level; default `0` (library default). |
| `--checksum blake3` | Only accepted checksum value. |
| `--dict none` | Only accepted dictionary mode; CLI dictionary writing is not implemented. |
| `--dense-line-index on\|off` | Default off. |
| `-h, --help` | Command help. |

`-` reads stdin only on the streaming path: profile `core`, Dense Line Index
off, and a required file output. stdout cannot be the QZT output because the
writer patches offsets by seeking. File input on this path is also streamed in
64 KiB reads and committed through a unique same-directory temporary file with
an atomic rename. Peak memory includes the chunk buffer plus `O(chunk_count)`
chunk metadata; very small configured chunks increase that metadata. Other
supported profile/Dense combinations read the complete input into memory.
`qzt pack --profile memory` cannot create the required Document Index. For file
input, published pre.8 exits `1` after reading the file. Development builds
after pre.8 reject that option with exit `2` before reading any input.
Use `qzt pack-docs --profile memory` for files. For stdin, use `--profile core`.
Pack rejects chunk settings, generated indexes, or document metadata that
exceed default Reader limits. The streaming writer receives an empty
random-access temporary file; its generic API rejects nonempty sinks before
writing and treats a later write/flush failure as partial output. The CLI
discards that temporary output and leaves the existing destination intact.
Flush success alone does not promise power-loss durability; the CLI applies
its separate file-sync and replacement contract.

```sh
journalctl --since today | qzt pack - -o today.qzt
```

### `qzt pack-docs <INPUT>... -o <OUTPUT> [OPTIONS]`

Concatenate files in argument order and create a verified Document Index.
stdin is not supported. Document IDs are `<prefix><basename>` and must be
unique.

In addition to the `pack` options, `pack-docs` supports `--profile memory`
and `--doc-id-prefix <PREFIX>`. This command
loads all inputs before packing and uses memory proportional to total input.
For profile `memory`, implicit chunk defaults are 256 KiB target and 2 MiB
maximum; explicit sizes win. Automatic Dense Line Index generation begins at
2048 lines unless forced with `on` or `off`.

```sh
qzt pack-docs alpha.txt beta.txt --doc-id-prefix demo/ -o evidence.qzt
```

### `qzt info <FILE> [--format text|json]`

Print structural metadata. Default format is text. JSON fields are:

| Field | Type | Meaning |
|---|---|---|
| `format` | string | `qzt-0.1`. |
| `container_id` | string | 16-byte ID as 32 lowercase hex characters. |
| `profile` | string | Stored profile declaration. |
| `original_size`, `compressed_size` | integer | Source and final container bytes. |
| `original_checksum` | object | `algorithm` and lowercase-hex `value`. |
| `newline_mode` | string | `none`, `lf`, `crlf`, or `mixed`. |
| `chunk_count`, `line_count` | integer | Stored counts. |
| `zstd_level` | integer | Writer setting. |
| `target_chunk_size`, `max_chunk_size` | integer | Writer settings in bytes. |
| `dense_line_index`, `document_index` | boolean | Optional-block declarations. |
| `document_count` | integer | Zero when no Document Index exists. |

### `qzt export <FILE> [-o <OUTPUT>]`

Stream all original bytes to stdout, or to an atomically replaced output file.
Opening checks the container structure, and decoding validates each
chunk's compressed and uncompressed checksums. It does not validate the
whole-container prefix checksum or aggregate original checksum; run
`qzt verify <FILE> --deep` first when exporting evidence.

### `qzt range <FILE> --bytes A:B|--lines A:B`

- `--bytes A:B` is the zero-based half-open interval `[A, B)`.
- `--lines A:B` is a one-based inclusive interval `[A, B]`. Development builds
  after pre.8 decode each overlapping chunk at most once and buffer the
  selected bytes, preserving original line endings.
- `A <= B`; line `A` must be at least 1. Selected original bytes go to stdout.

Executed examples:

```text
$ qzt range evidence.qzt --bytes 0:15
alpha evidence
$ qzt range evidence.qzt --lines 2:3
shared token
beta evidence
```

### `qzt line <FILE> <LINE> [--zero-based]`

Read one original line including its stored newline. The default number is
one-based; `--zero-based` switches to zero-based numbering.

### `qzt docs <FILE> [--format text|json]`

List Document Index entries. Missing Document Index is exit `1`. JSON is
`{"documents":[...]}`; every document contains `doc_id`, `logical_offset`,
`byte_length`, one-based `first_line`, `line_count`, and a checksum object with
`algorithm` and lowercase-hex `value`.

### `qzt doc <FILE> <DOC_ID> [-o <OUTPUT>] [--no-verify]`

Extract one document. By default QZT verifies the Document Index entry checksum
and fails closed. `--no-verify` skips only that document checksum and should be
reserved for diagnosis. Bytes go to stdout unless `-o` is supplied.

### `qzt search <FILE> <QUERY> [OPTIONS]`

Search verified original UTF-8 bytes.

**Development changes after pre.8** apply to the following search diagnostics
and the optional context check. Published pre.8 lacks these safeguards.

- For literal Japanese or mixed-language text, use an n-gram index, for example
  `qzt search evidence.qzt '障害' --index ngram --ngram 2 --format json`.
  The width counts Unicode scalars. N-grams include the final LF of each line.
  For a multiline query, search intersects keys from the longest line
  fragment, then checks the entire literal (including CR and LF) in the
  original bytes. If all fragments are shorter than `n`, a complete,
  one-line-per-record index can use the indexed line boundaries within the
  candidate and work caps. With grouped records, use a smaller `n` if
  `query_shorter_than_ngram_n` is reported. A single-line query still
  needs at least `n` scalars.
- Repeat `--query <QUERY>` to reuse the same reader and index for up to 64
  queries including the first. Limits apply per query. JSON output is one
  object per line in input order. Batch output is staged up to 16 MiB,
  and a query error or overflow fails the batch before stdout is written.
- `--context <N>` adds a `contexts` array for the first N hits (1–5 per
  query), in hit order, or appends excerpts in text mode. Each excerpt uses
  the same open file and the independent `context` defaults including two
  lines on each side. Search metrics exclude excerpt reads. A context error
  fails the command. Without this option the report schema is unchanged.

  `qzt search evidence.qzt timeout --query retry --sidecar evidence.qzi --context 1 --format json`

- Report field `source_footer_checksum` contains the 64 hexadecimal digits
  to pass to `context --expect-footer-checksum` with this report's coordinates.
- Token search matches ASCII letters, digits, underscores and hyphens.
  JSON adds `token_keys`, the sorted, deduplicated, ASCII-lowercased keys
  required by the query, including missing keys. For n-grams this array is
  empty. Token queries with non-ASCII input set `ignored_non_ascii=true`
  and warn on stderr. For example, `障害 RuntimeError` requires only
  `runtimeerror`. A hit does not confirm the discarded text.
- With `--sidecar`, the QZI selects the index and width. Explicit `--index`
  and `--ngram` must agree with it. Token indexes have no n-gram width.
  Conflicts and build-only flags (`--max-line-bytes` and `--max-build-*`)
  exit `2`. Without a sidecar, `--ngram` requires `--index ngram`.
- For a named hard limit, `search --format json` exits `1` with empty stdout
  and one JSON object on stderr, for example
  `{"error":"resource_limit_exceeded","phase":"index_build","limit":"max_build_postings","configured":8000000,"requested":8000001}`.
  The phases are `index_build`, `query`, `posting_read`, `posting_intersection` and `batch_output`.
  `requested` is the amount at the failed check. It may be less than the total
  needed to finish. Runtime caps still return a report. Text errors identify
  the flag, including on `sidecar-rebuild`.
- `search` and `inspect-sidecar` distinguish a source mismatch from invalid
  QZI data and QZT read errors. Check that the inputs belong together, verify
  the QZT independently, and rebuild a stale QZI from the verified source.

| Option | Meaning and default |
|---|---|
| `--index token\|ngram` | In-memory raw index; default `token`. |
| `--ngram <N>` | N-gram scalar width; default `3`, must be positive. |
| `--sidecar <PATH>` | Use an existing QZI sidecar instead of building an in-memory index. |
| `--max-query-bytes <N|NKiB|NMiB|NGiB>` | UTF-8 query bytes, checked before sidecar-less index build; default 4 KiB. |
| `--max-query-terms <N>` | Distinct normalized token or n-gram keys; default 256. |
| `--max-posting-bytes <N|NKiB|NMiB|NGiB>` | Actual encoded posting bytes per query; default 128 MiB. |
| `--max-posting-ids <N>` | Selected posting IDs per query; default 10,000,000. |
| `--max-posting-work <N>` | ID copies, comparisons, and intersection output pushes; default 20,000,000. |
| `--max-candidates <N>` | Candidate granules; default `10000`. |
| `--max-decoded-bytes <N|NKiB|NMiB|NGiB>` | Logical candidate and adjacent token-boundary bytes read; default 256 MiB. |
| `--max-physical-decoded-bytes <N|NKiB|NMiB|NGiB>` | Full chunk decompression bytes; default 256 MiB. |
| `--max-physical-decoded-chunks <N>` | Chunk decompression calls; default 10,000. |
| `--max-line-bytes <N|NKiB|NMiB|NGiB>` | Source line bytes for index build without `--sidecar`; default 16 MiB. |
| `--max-build-granules <N>` | pre.7: retained line records; default 1,000,000. |
| `--max-build-keys <N>` | pre.7: distinct dictionary keys; default 262,144. |
| `--max-build-postings <N>` | pre.7: distinct key/line pairs; default 8,000,000. |
| `--max-build-key-bytes <N|NKiB|NMiB|NGiB>` | pre.7: retained distinct key bytes; default 16 MiB. |
| `--max-build-encoded-bytes <N|NKiB|NMiB|NGiB>` | pre.7: transient posting+skip bytes or QZI data sections; each phase independently, default 128 MiB. |
| `--max-results <N>` | Result cap; default 10,000. |
| `--format text\|json` | Default text. |

Byte suffixes are case-sensitive. Zero allows no work in the named unit.
Query/posting/index-build overruns exit `1` with no successful report;
candidate, logical/physical decode, and result limits return a capped report
with only verified hits. The [budget table](QZT_v0.1_Memory_Guarantees.md#search-and-index-build-budgets)
defines the exact accounting and check points.

QZI search checks fetched granule ranges against the bound QZT Chunk Table
before counting candidate chunks or returning hit coordinates. File-backed
search may stop at a candidate cap before fetching granules; then
`candidate_chunks` is `0` and unread granules have not been validated.

JSON top-level fields are `hits` (array), `metrics` (object), `capped`
(boolean), `stop_reason` (string or null), `index_complete_declared`
(boolean), `index_coverage_verified` (boolean), and `incomplete_reason`
(string or null). Each hit has
`logical_offset`, `byte_length`, `chunk_start`, `chunk_end`, and `source`
(`verified_original_bytes`). Metrics contain `query`, `index_kind`,
`posting_granularity`, `index_size_bytes`, `source_size_bytes`,
`index_size_ratio`, `term_lookups`, `posting_bytes_read`,
`candidate_granules`, `candidate_chunks`, `decoded_bytes`,
`physical_decoded_bytes`, `physical_decoded_chunks`, `verified_matches`, and `query_time_ms`.

Text metrics include both index fields and the same `stop_reason` (`none` when
absent). `index_complete_declared` reflects the in-memory index flag or QZI
manifest; it is not proof of source coverage. `index_coverage_verified` is
currently `false`, including for `complete=true` and ordinary zero-hit
results. Section checksums and source binding do not prove that all matches
have postings. `source=verified_original_bytes` applies only to returned hits:
token hits require all query tokens on one original line and complete token
boundaries, including a byte outside the granule when needed. These boundary
reads count toward logical and physical decode budgets.

`capped=true`
always has a named stop reason; `capped=false` has none. A capped zero-hit result
is distinct from an ordinary zero-hit result. `posting_bytes_read` is a planner
estimate for transient n-gram search, not the actual posting-byte budget meter.

`incomplete_reason` currently uses `query_shorter_than_ngram_n`,
`query_has_no_indexable_tokens`, or
`missing_required_key_in_incomplete_index`. A non-null reason means the
empty/partial result must not be interpreted as a complete negative finding.
Even with a null reason and no cap, an unverified index cannot establish
absence. A result cap may stop at the limit without proving more hits exist.

### `qzt context <FILE> --offset <N> --length <N> [OPTIONS]`

Feed one `search --format json` hit's
`logical_offset` and `byte_length` directly to `--offset` and `--length`.
This read-only step needs only the QZT and requested coordinates/settings:

```sh
qzt context evidence.qzt --offset 65344 --length 28 --before 2 --after 2 --format json
```

**Development versions after pre.8** include `source_footer_checksum` in
search JSON at the top level and in text metrics. Pass its 64 hex digits
as `--expect-footer-checksum <HEX>` along with the coordinates from the same
report. The CLI compares the opened QZT's BLAKE3 Footer Payload checksum
before reading the excerpt. Invalid input exits `2`, a mismatch exits `1`,
and both leave stdout empty. Omitting this option leaves the coordinates
unbound. This check does not authenticate the source, verify the whole file
or re-run the search. `search_query_verified` remains false.

Coordinates are zero-based bytes and spans are half-open. Length must be
positive. Bad arguments and arithmetic overflow exit `2`; an out-of-container
hit, corruption or resource exhaustion exits `1`. Success includes the
complete hit bytes. `unique` requires exactly one intersecting document fully
containing the hit: it returns the ID and document-local hit span and bounds
context to that document. `ambiguous` means a full containing document plus
another intersection; `cross_document` intersects indexed documents but fits
none; `unmapped` intersects none; `no_document_index` has no Index. These
states keep the global hit, set `document=null`, label scope `container`,
and list bounded intersecting candidates where applicable. Empty documents
never own a positive hit. Indexed ranges are checked against original size.

The first and last hit bytes identify all included LF-delimited lines. Up to
`--before` and `--after` extra lines are returned within scope (default 2,
maximum 1000 each). Multi-line hits, CRLF and no final LF retain exact bytes.
A document boundary can cut a physical line: scope and returned byte span show
the cut. `before`/`after` give requested and visible line counts and stop as
`complete`, `scope_boundary` or `budget`. A scanned/returned edge line cut by
a budget sets `leading_fragment`/`trailing_fragment`; these flags describe
the selected scope, not unread bytes outside a document. Document Index line
metadata is never used for source line coordinates.
If the scan-start predecessor cannot fit the budget, that boundary remains
unknown and is conservatively reported as a `budget` fragment.

JSON `excerpt` includes its global `logical_offset`, `byte_length`, exact
reversible `bytes_hex`, and separate display-only `text_escaped`. Hex also
recovers UTF-8 or CRLF cuts. Text escapes ANSI, controls, bidi/invisible
format characters, backslashes and
invalid UTF-8; it cannot replace the original bytes. Text mode gives the same
coordinates, mapping state and stop reasons.

| Option | Default | Per-command charge |
|---|---:|---|
| `--max-scan-bytes <N>` | 256 KiB | One logical range read around the hit. |
| `--max-physical-decoded-bytes <N>` | 16 MiB | Full uncompressed sizes of intersecting chunks, before decode. |
| `--max-physical-decoded-chunks <N>` | 64 | Distinct intersecting chunks; each decoded once. |
| `--max-documents <N>` | 100,000 | Entire Document Index entry count; at most 256 intersecting candidates. |
| `--max-excerpt-bytes <N>` | 64 KiB | Original bytes returned; full hit must fit. |
| `--max-output-bytes <N>` | 1 MiB | Rendered stdout bytes, including hex and IDs. |
| `--format text\|json` | text | Output encoding. |

Byte caps accept bytes or `KiB`/`MiB`/`GiB` suffixes. One contiguous read is
preflighted against total intersecting chunk work before the first decode, so
repeat reads cannot evade the cap. Initial scan room is split between sides;
one side may shorten even when the other has spare room. If the hit itself
does not fit, the command fails instead of returning partial success.

`verification.decoded_chunks_verified=true` covers only chunks actually
read. A present Document Index block was validated at open, and its recorded
ranges were used for mapping. The operation does not check the full document
checksum, search query or Index coverage, or external provenance. A mapped
token hit does not establish that its full query stayed in that document.

### `qzt inspect-sidecar <FILE.qzt> --sidecar <FILE.qzi> [--format text|json]`

Open the QZT through `QztFileReader`, validate every QZI section checksum, and
verify the sidecar's source binding before printing metadata. The default text
output and JSON output contain `index_type`, `ngram_n`, `complete`,
`high_df_per_million`, `source_size_bytes`, `index_size_bytes`,
`granule_count`, `term_count`, and `postings_size_bytes`. A corrupt or
mismatched sidecar exits `1` without printing a successful summary. Inspection
does not upgrade the QZT from quick structural validation; use
`qzt verify <FILE.qzt> --deep` for complete Core verification.
`complete` is the sidecar manifest's declaration, not verified search
coverage; successful inspection does not prove that every match has a posting.

### `qzt sidecar-rebuild <FILE> -o <OUTPUT.qzi> [OPTIONS]`

Development builds after pre.8 accept `--block-bytes <N>` (positive bytes,
KiB, MiB or GiB). For example, `qzt sidecar-rebuild evidence.qzt -o evidence.qzi --index ngram --block-bytes 64KiB`.
Adjacent whole lines share one posting target up to the given size. A longer
line stands alone, subject to the same line cap. This reduces repeated
postings and can increase bytes verified per hit. Token keys still have to
match on one line. Granule and posting caps count groups and key/group pairs.
Omit the option to retain one record per line. Grouping does not bound
vocabulary or guarantee that a build fits.

Published pre.7 and pre.8 binaries support the five `--max-build-*` options listed above
for both token and n-gram indexes. Earlier public binaries do not support them.
Limits are inclusive; zero permits no units. Invalid values exit 2 before I/O,
while overruns/overflow exit 1 without a partial index or a new completed QZI.
Input QZT and existing output remain protected by atomic output handling.
Transient `search` applies the same limits; combining them with `--sidecar` is
a usage error because that path does not build an index.

Default acceptance is narrower. These are logical structure/encoded phase
budgets, not an RSS guarantee: allocator capacity, BTree nodes, decoded chunks,
line carry, normalized-token scratch and QZI header/manifest are excluded. See
the [construction contract](QZT_v0.1_Memory_Guarantees.md#index-construction-admission-pre7).

Build a QZI sidecar. Options are `--index token|ngram` (default token),
`--ngram <N>` (default 3), `--max-line-bytes <N|NKiB|NMiB|NGiB>`
(default 16 MiB, including LF and optional CR), and required `-o, --output`.
An oversized line fails before key generation. Search verifies that the
sidecar belongs to the selected container when it opens it.

### `qzt verify <FILE> [--quick|--normal|--deep] [--format text|json]`

The default level is normal. On published pre.8 the last level flag wins.
Development builds after pre.8 reject conflicting levels (e.g. `--deep --quick`)
with exit `2` before opening the file. Repeating the same level is allowed.
For automation, request one level and check the JSON `level` field.

| Level | Work |
|---|---|
| `quick` | Structural blocks, offsets, schemas, required checksums and limits. |
| `normal` | Quick plus every stored compressed-chunk checksum and the optional container prefix checksum; decoded bytes are zero. |
| `deep` | Normal plus decoding, original-byte checksums, UTF-8/newline/index/document consistency. |

Success text keeps its first three lines and appends the compressed checksum
chunk count, decoded chunk count, original checksum state, and statuses of the
optional prefix checksum, Dense Line Index, and Document Index. Success JSON
keeps `ok`, `level`, `checked_chunks`, and `decoded_bytes` and adds the same
fields: `compressed_checksum_chunks`, `decoded_chunks`,
`original_checksum_verified`, `container_checksum_status`,
`dense_line_index_status`, and `document_index_status`.
`checked_chunks` always counts Chunk Table entries validated at open; it does
not claim payload verification. Chunk counters count distinct chunks, not
internal hash invocations. All values describe this requested pass, even if
the same Reader previously performed a deeper pass.

The prefix status is `absent`, `present_unchecked`, or `verified`. Index statuses
are `absent`, `stored_block_verified`, or `source_checked`; the stored state
covers saved block checksum, schema, container binding, and the block
descriptor's physical storage range. It does not validate Document Index
logical ranges or chunk spans. Deep checks DLI offsets against decoded bytes.
Deep Document Index checks document hashes, logical range bounds, and chunk
spans, but does not prove exact line coordinates.
Unknown optional blocks are excluded. The optional prefix checksum covers
bytes before the Footer Payload, not the entire file.
Failure JSON contains `ok:false`, `level`, and `error`, exits `1`, and is written
to stdout as described in the stability contract.

```json
{"ok":true,"level":"deep","checked_chunks":1,"compressed_checksum_chunks":1,"decoded_chunks":1,"decoded_bytes":11,"original_checksum_verified":true,"container_checksum_status":"verified","dense_line_index_status":"absent","document_index_status":"absent"}
```

### `qzt attest [--level quick|normal|deep] <FILE>`

Default level is deep. The option may precede or follow the file. QZT emits
nothing until verification succeeds, then writes exactly one canonical JSON
line. The top-level `attestation_schema` is `qzt-attestation-v1`; `format` stays
`qzt-0.1` because it identifies QZT bytes. Other top-level fields are
`chunk_count`, `container_checksum`, `container_id`,
`final_file_size`, `format`, `line_count`, `original_checksum`, `original_size`,
and `verify`; the nested `verify` object has the same report fields as
`verify --format json`, except `ok`: `checked_chunks`,
`compressed_checksum_chunks`, `container_checksum_status`, `decoded_bytes`,
`decoded_chunks`, `dense_line_index_status`, `document_index_status`, `level`,
and `original_checksum_verified`. See [Attestation canonical form](#attestation-canonical-form) and the
[signing guide](guides/attestation.md).

## Profiles

| Profile | v0.1 behavior |
|---|---|
| `minimal` | Metadata declares `minimal`; CLI pack uses the complete-input path. No optional index by default. |
| `core` | Default. With Dense off, single-input `pack` streams payload data; memory is the chunk buffer plus `O(chunk_count)` metadata, not a constant-memory SLA. |
| `log` | Metadata declares `log`; physical layout is otherwise the same as core for identical options. Complete-input CLI path. |
| `archive` | Metadata declares `archive`; physical layout is otherwise the same as core for identical options. Complete-input CLI path. |
| `memory` | Requires a Document Index, so use `pack-docs`. Uses retrieval-oriented chunk defaults there and automatic Dense generation for at least 2048 lines. |

In v0.1, `minimal`, `log`, and `archive` are honest purpose declarations, not
separate compression algorithms. Chunk settings and optional indexes—not the
profile name alone—create most physical differences.

## JSON examples

The fixture produces this `info` identity (whitespace is not contractual):

```json
{"format":"qzt-0.1","container_id":"ea4b7a560231e640c9ab0c838cc22a78","profile":"core","original_size":55,"compressed_size":2536,"original_checksum":{"algorithm":"blake3","value":"ea4b7a560231e640c9ab0c838cc22a7813bbc864d5a9f8a850df7ca5960dff30"},"newline_mode":"lf","chunk_count":1,"line_count":4,"zstd_level":0,"target_chunk_size":4194304,"max_chunk_size":16777216,"dense_line_index":false,"document_index":true,"document_count":2}
```

`docs --format json` returns two entries for `demo/alpha.txt` at offset 0,
length 28, first line 1 and `demo/beta.txt` at offset 28, length 27, first line
3. `search shared --format json` returns verified hits at logical offsets 15
and 42. Timing and floating-point formatting are intentionally omitted here
because they are not stable.

## Attestation canonical form

Unlike other JSON output, attest bytes are stable and signable:

- one object on one line, no insignificant spaces;
- top-level and nested keys in lexicographic order;
- lowercase hexadecimal, JSON integer counts/sizes, and `null` only for a
  legacy missing `container_checksum`;
- no path, host, clock, locale, or other environment-dependent value;
- exactly one trailing LF;
- fields: `attestation_schema`, `chunk_count`, `container_checksum`, `container_id`,
  `final_file_size`, `format`, `line_count`, `original_checksum`,
  `original_size`, and `verify` (the coverage fields described above).

Versionless canonical output from before #292 is legacy v0. Keep its original
bytes and signature together. Recreate those bytes with the pinned old CLI
commit noted in the [signing guide](guides/attestation.md); the current CLI
emits v1 and requires a new signature or timestamp. Different attestation
bytes after a CLI upgrade alone do not indicate changed QZT content.

Executed `tests/vectors/valid_c1.qzt.hex` fixture output:

```json
{"attestation_schema":"qzt-attestation-v1","chunk_count":1,"container_checksum":{"algorithm":"blake3","value":"d05f9357b3182e0e164b508b6cdfd1a2f421559df6886ee2701b330cd5b3a32d"},"container_id":"9885af894b1ee70d8c2cda08e9c68b81","final_file_size":1854,"format":"qzt-0.1","line_count":2,"original_checksum":{"algorithm":"blake3","value":"9885af894b1ee70d8c2cda08e9c68b813aec801465b87a0c16d355d7413b32b7"},"original_size":11,"verify":{"checked_chunks":1,"compressed_checksum_chunks":1,"container_checksum_status":"verified","decoded_bytes":11,"decoded_chunks":1,"dense_line_index_status":"absent","document_index_status":"absent","level":"deep","original_checksum_verified":true}}
```

## Limitations

- CLI dictionary writing is not implemented; only `--dict none` is accepted.
- Normalized/tokenized Unicode search is not provided. Raw token search is
  ASCII-alphanumeric token based; n-gram search uses raw UTF-8/scalars.
- stdout container writing is unsupported because QZT output requires seeking.
- `pack-docs` is not streaming and basenames must produce unique UTF-8 IDs.
- This is a technical preview. The explicit v0.1 contracts above are stable;
  unspecified presentation and performance details are not.

## Reproducing the examples

Run this block from the repository root. All displayed output was executed with
the repository binary and these exact inputs (LF endings):

```sh
set -eu
cargo build --all-features --bin qzt
QZT_BIN="$(pwd)/target/debug/qzt"
QZT_EXAMPLE_DIR="$(mktemp -d)"
trap 'rm -rf -- "$QZT_EXAMPLE_DIR"' EXIT
cd "$QZT_EXAMPLE_DIR"
printf 'alpha evidence\nshared token\n' > alpha.txt
printf 'beta evidence\nshared token\n' > beta.txt
"$QZT_BIN" pack-docs alpha.txt beta.txt --doc-id-prefix demo/ -o evidence.qzt
"$QZT_BIN" info evidence.qzt --format json
"$QZT_BIN" verify evidence.qzt --deep --format json
"$QZT_BIN" range evidence.qzt --bytes 0:15
"$QZT_BIN" range evidence.qzt --lines 2:3
"$QZT_BIN" line evidence.qzt 1
"$QZT_BIN" docs evidence.qzt --format json
"$QZT_BIN" doc evidence.qzt demo/beta.txt
"$QZT_BIN" search evidence.qzt shared --format json
"$QZT_BIN" sidecar-rebuild evidence.qzt --index token -o evidence.qzi
"$QZT_BIN" search evidence.qzt shared --sidecar evidence.qzi --format json
"$QZT_BIN" attest evidence.qzt --level deep
"$QZT_BIN" export evidence.qzt -o exported.txt
```

The final exported file was compared byte-for-byte with the concatenated two
inputs. Search `query_time_ms` differed between runs, as permitted by the
stability contract.
