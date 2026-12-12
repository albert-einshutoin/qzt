# qzt under OneComp-comparable conditions (loghub)

**Read this first.** OneComp `formal-v1` is *context compaction*: it replaces tool output in an LLM request with a short summary and archives the bodies for recall. qzt is a *cold evidence container*: it stores the bytes compressed and verifiable and serves exact ranges and indexed search. This run matches the published LogHub run (corpus SHA-256, observation ids, seed and `--context-chars`), so both use the same observations, needles and seed, but the size metrics measure different things. qzt makes no context-budget claim, and QZI search is a technical preview of v0.1.

## Corpus

- Mode: `corpus`; observations: 8; total chars: 2079045; total bytes: 2079045
- Corpus SHA-256 (bodies joined with NUL, as the reference defines it): `898e9aaf2383e8798f1f426eb806615151f25da0fe9ad2ed063b4221dac39ba5`
- Seed: 20260829; `--context-chars` 24000 (recorded, unused by qzt)

## Results beside the reference

| Metric | qzt (this run) | OneComp published | Comparable? |
|---|---|---|---|
| Stored size | QZT 245303 B (0.1180 of input); with QZI 2546992 B (1.2251) | compacted request 6392 chars | **No.** OneComp counts chars left in the LLM request; the bodies still live in its archive. qzt counts the bytes of the archive itself. |
| Exact body reconstruction | 100.0% (verified by BLAKE3 document checksum; SHA-256 match 100.0%) | every body exact | Yes: same bodies, byte-exact restore with a checksum. |
| Needle recovery | 100.0% via QZI search + range restore; last needle exact: true | every needle exact | Same needles and exact-bytes criterion; different retrieval path (indexed search, not archive recall). |
| Catalog completeness | 100.0% | not published | Yes: every observation listed by id. |
| Build latency | pack 14.1 ms + QZI 199.9 ms = 214.0 ms | compaction + dispatch ~10 ms | **No.** Different work: qzt compresses every byte and builds a trigram index; OneComp writes a summary. |
| Per-document restore p50/p95 | 0.492 / 0.748 ms | not published | Shape only: both restore whole bodies. |
| Sequential window restore (first observation) | 168 windows, exact true, p50/p95 0.194/0.195 ms, total 32.2 ms; decoded 44.0 MB | not published | Shape only: qzt windows are bytes, OneComp chunks are chars (equal for ASCII). Each qzt window decodes its whole chunk; nothing is cached between calls. |
| Needle search + confirm p50/p95 | 3.424 / 4.386 ms | not published | Shape only. |

## qzt-only checks

- Full export exact: true; SHA-256 match: true; 1.7 ms
- Deep verify original checksum: true; 6.4 ms
- Deterministic rebuild (byte-identical second pack): true
- Cold open 1.480 ms; QZI open 4.318 ms; chunks 8; lines 15995
- Settings: `{"index_build_limits":{"library_default":true,"max_distinct_keys":262144,"max_encoded_bytes":134217728,"max_granules":1000000,"max_key_bytes":16777216,"max_posting_ids":8000000},"max_chunk_size_bytes":2097152,"qzi_index":"ngram n=3","restore_window_bytes":1024,"search_options":"SearchOptions::default()","target_chunk_size_bytes":262144,"writer_profile":"memory","zstd_level":0}`

## Environment

- CPU: Apple M4; logical CPUs: 10; OS: macos aarch64
- qzt 0.1.0-pre.6; rustc 1.96.0 (ac68faa20 2026-05-25); build profile: release
- Load average before/after: 13.57 11.16 10.36 / 13.57 11.16 10.36
- Timings are single runs on a shared machine; read them as orders of magnitude, not rankings.
