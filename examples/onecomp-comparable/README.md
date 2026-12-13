# qzt under OneComp-comparable conditions

This example runs qzt on the same observations, seed and needles as
[OneCompression's `benchmark/compaction`](https://github.com/FujitsuResearch/OneCompression/tree/main/benchmark/compaction)
(`formal-v1`, MIT). With this, qzt numbers can be read beside OneComp's
published LogHub figures. The report shows those figures only when the corpus
SHA-256, observation ids, seed and `--context-chars` all match the published
LogHub run. Otherwise it omits the published column. The reference is used for
its conditions and metric definitions only; none of its code is vendored.

## What is and is not comparable

OneComp is **context compaction**. It replaces tool output in an LLM request
with a short summary, keeps the bodies in an archive, and measures how small
the request becomes. qzt is a **cold evidence container**. It stores the bytes
compressed and checksummed, then serves exact ranges and indexed search.

| Comparable | Not comparable |
|---|---|
| Observations, seed, and sampled needles (byte-identical to the reference) | OneComp's `compression_ratio` (request chars) vs qzt storage ratio (archive bytes) |
| Exact body restore with a checksum; catalog completeness | Build time: OneComp writes a summary, qzt compresses every byte and builds a trigram index |
| Needle found exactly (different retrieval path) | Any context-budget claim: qzt makes none |

QZT Core is a v0.1 release candidate. QZI search is a technical preview.

## Run

```bash
# LogHub 2k samples at a pinned commit, SHA-256 checked (not committed here).
examples/onecomp-comparable/fetch-loghub.sh /tmp/loghub
cargo run --release --example onecomp-comparable -- \
  --output-dir /tmp/qzt-onecomp/loghub --corpus /tmp/loghub

# Scale run, same flags as the reference scale command.
cargo run --release --example onecomp-comparable -- \
  --output-dir /tmp/qzt-onecomp/scale \
  --observations 8 --body-chars 1600000 --context-chars 32000 \
  --max-posting-ids 32000000
```

- Options mirror the reference: `--corpus`, `--observations`, `--body-chars`,
  `--seed` (default 20260829) and `--context-chars`. `--context-chars` is
  recorded but unused, so the reference command lines run unchanged.
- qzt-only options: `--chunk-size`, `--max-chunk-size`, `--ngram`,
  `--restore-window-bytes`, and the QZI build limits `--max-granules`,
  `--max-distinct-keys`, `--max-posting-ids`, `--max-key-bytes`,
  `--max-encoded-bytes`. Every value used is recorded in `result.json`.
- The scale corpus has about 12M trigram/line pairs. The default
  `max_posting_ids` (8M) correctly refuses it with `ResourceLimitExceeded`,
  so the scale run raises only that limit.

## Observation rules

These follow `run_benchmark.py`, through a CPython-compatible `random.Random`.
The generator, corpus loading, needle sampler and SHA-256 live in
[`conditions/`](conditions/). The unpublished `qzt-onecomp-conditions`
package in `crates/onecomp-conditions/` includes the same files, so other
harnesses can reuse the same inputs as a Git or path dependency on this
repository; it cannot be packaged on its own:

- **Corpus mode.** Every file under `--corpus` (or the file itself) whose
  text is not empty after a Python-style `str.strip()` is one observation.
  Files are read verbatim, in path order, with lossy UTF-8 decoding. Lines
  are split on LF with trailing CRs removed. A line is a candidate if it has
  at least 8 Unicode code points after `strip()`; invisible non-whitespace
  code points such as U+200B count. The needle is picked by `rng.choice` from
  the candidates. Only if there is none, the first line with the most code
  points is used, whatever its length; one draw is still consumed, as in the
  reference.
- **Generated mode.** Bodies use the reference's alphabet and place the
  `VERIFY-{seed}-{index}` marker mid-body. The marker is the needle.
- **Corpus SHA-256.** SHA-256 over the bodies joined with NUL, as the
  reference computes it.

## Measured

All observations are packed into one `.qzt` with a Document Index. The
`memory` profile is used, with 256 KiB target chunks. A trigram `.qzi` is
built from the file-backed reader. Then:

- full export (exact, SHA-256) and Deep verify;
- per-document restore, verified against qzt's BLAKE3 document checksum and
  the ingest-time SHA-256;
- sequential 1024-byte range restore of the whole first observation, with
  decoded-byte totals;
- for each needle, QZI search, then a hit inside its own observation, then
  confirmation of its bytes by range restore;
- pack and index latency, and a deterministic-rebuild check.

## Recorded results

The committed results are under [`results/`](results/): `loghub/` and
`scale/`, each holding `result.json` and `report.md`. They were recorded on an
Apple M4 (10 logical CPUs, macOS) with qzt 0.1.0-pre.6, rustc 1.96.0, and a
release build.

- The runs used `nice -n 10` while another long job kept the load average
  around 12–15. Timings are single, in-process runs; read them as orders of
  magnitude.
- LogHub matches the reference's 2,079,045 chars. The file SHA-256s are in
  `fetch-loghub.sh`, and the corpus SHA-256 is `898e9aaf…c39ba5`.
- The scale corpus SHA-256 `1fae7a3b…077aba` matches the reference generator.
- `result.json` records each observation's id and char count and its
  needle's char count and SHA-256. Corpus mode (`loghub/`) also records each
  file's byte length, SHA-256 and lossy-decode flag; generated mode
  (`scale/`) has no per-observation body SHA-256, only the corpus SHA-256.
  It holds no corpus text.
- QZI is larger than its input: 1.107× on LogHub (2,301,689 / 2,079,045 B)
  and 1.883× on the scale run (29,999,219 / 15,929,567 B). QZT+QZI is 1.225×
  and 2.562×.
