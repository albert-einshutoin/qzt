# qzt under OneComp-comparable conditions (generated)

**Read this first.** OneComp `formal-v1` is *context compaction*: it replaces tool output in an LLM request with a short summary and archives the bodies for recall. qzt is a *cold evidence container*: it stores the bytes compressed and verifiable and serves exact ranges and indexed search. This run follows OneComp's observation rules, but its corpus or settings differ from the published LogHub run, and OneComp published no figures for it, so none are shown. qzt makes no context-budget claim, and QZI search is a technical preview of v0.1.

## Corpus

- Mode: `generated`; observations: 8; total chars: 12800000; total bytes: 15929567
- Corpus SHA-256 (bodies joined with NUL, as the reference defines it): `1fae7a3b85e14d8b11c62ef0868275a05e33652ca936360deb95be9641077aba`
- Seed: 20260829; `--context-chars` 32000 (recorded, unused by qzt)

## Results

| Metric | qzt (this run) | Comparability of the metric |
|---|---|---|
| Stored size | QZT 10818822 B (0.6792 of input); with QZI 40818041 B (2.5624) | **No.** OneComp counts chars left in the LLM request; the bodies still live in its archive. qzt counts the bytes of the archive itself. |
| Exact body reconstruction | 100.0% (verified by BLAKE3 document checksum; SHA-256 match 100.0%) | Yes: same bodies, byte-exact restore with a checksum. |
| Needle recovery | 100.0% via QZI search + range restore; last needle exact: true | Same needles and exact-bytes criterion; different retrieval path (indexed search, not archive recall). |
| Catalog completeness | 100.0% | Yes: every observation listed by id. |
| Build latency | pack 126.9 ms + QZI 2339.4 ms = 2466.3 ms | **No.** Different work: qzt compresses every byte and builds a trigram index; OneComp writes a summary. |
| Per-document restore p50/p95 | 4.384 / 4.565 ms | Shape only: both restore whole bodies. |
| Sequential window restore (first observation) | 1945 windows, exact true, p50/p95 0.371/0.382 ms, total 721.9 ms; decoded 511.6 MB | Shape only: qzt windows are bytes, OneComp chunks are chars (equal for ASCII). Each qzt window decodes its whole chunk; nothing is cached between calls. |
| Needle search + confirm p50/p95 | 0.839 / 3.772 ms | Shape only. |

## qzt-only checks

- Full export exact: true; SHA-256 match: true; 24.1 ms
- Deep verify original checksum: true; 89.8 ms
- Deterministic rebuild (byte-identical second pack): true
- Cold open 3.040 ms; QZI open 24.477 ms; chunks 61; lines 283929
- Settings: `{"index_build_limits":{"library_default":false,"max_distinct_keys":262144,"max_encoded_bytes":134217728,"max_granules":1000000,"max_key_bytes":16777216,"max_posting_ids":32000000},"max_chunk_size_bytes":2097152,"qzi_index":"ngram n=3","restore_window_bytes":1024,"search_options":"SearchOptions::default()","target_chunk_size_bytes":262144,"writer_profile":"memory","zstd_level":0}`

## Environment

- CPU: Apple M4; logical CPUs: 10; OS: macos aarch64
- qzt 0.1.0-pre.6; rustc 1.96.0 (ac68faa20 2026-05-25); build profile: release
- Load average before/after: 13.57 11.16 10.36 / 12.72 11.03 10.32
- Timings are single runs on a shared machine; read them as orders of magnitude, not rankings.
