# QZT Documentation

QZT is a `v0.1 technical preview`. This page is an index of tracked public
references; it does not change their implementation or readiness status. The
English Core specification is normative. Japanese documents are companion
translations where available.

## Format and retrieval contracts

- Core format: [English](QZT_v0.1_Core_Spec.md) / [日本語](QZT_v0.1_Core_Spec.ja.md)
- Core readiness: [English](QZT_v0.1_Core_Readiness.md) / [日本語](QZT_v0.1_Core_Readiness.ja.md)
- Byte-layout stability: [English](QZT_v0.1_Format_Stability.md)
- Memory guarantees: [English](QZT_v0.1_Memory_Guarantees.md)
- QZI sidecar: [English](QZI_v0.1_Sidecar_Spec.md) / [日本語](QZI_v0.1_Sidecar_Spec.ja.md)

## CLI and public API

- CLI reference: [English](CLI.md) / [日本語](CLI.ja.md)
- Public artifact workflow and context-release boundary: [English](guides/public-workflow.md) / [日本語](guides/public-workflow.ja.md)
- Explicit extracted-binary smoke: [guide](guides/public-workflow-smoke.md) / [macOS ARM64 development evidence](releases/raw/m1/c4-macos-arm64.json)
- [Disk QZI for large sources (Rust)](disk-qzi.md)
- Public API stability: [English](API_STABILITY.md)

## Release and validation evidence

- [v0.1.0-pre.11 GitHub prerelease](https://github.com/albert-einshutoin/qzt/releases/tag/v0.1.0-pre.11) and [verification steps](releases/v0.1.0-pre.11-candidate.md)
- Previous [v0.1.0-pre.10 GitHub prerelease](https://github.com/albert-einshutoin/qzt/releases/tag/v0.1.0-pre.10) and [published verification run](https://github.com/albert-einshutoin/qzt/actions/runs/52790770417)
- [v0.1.0-pre.9 GitHub prerelease](https://github.com/albert-einshutoin/qzt/releases/tag/v0.1.0-pre.9) and [published verification run](https://github.com/albert-einshutoin/qzt/actions/runs/52109897909)
- [v0.1.0-pre.8 GitHub prerelease](https://github.com/albert-einshutoin/qzt/releases/tag/v0.1.0-pre.8) and [published-asset verification on four native targets](releases/v0.1.0-pre.8-published.md)
- Historical [pre.6 external validation procedure](guides/external-validation.md) (pinned to pre.6)
- Historical [v0.1.0-pre.5 GitHub prerelease](https://github.com/albert-einshutoin/qzt/releases/tag/v0.1.0-pre.5), [published-asset verification](https://github.com/albert-einshutoin/qzt/issues/323), and [durable raw evidence](releases/v0.1.0-pre.5-publication-evidence.json)
- Published [v0.1.0-pre.3 GitHub prerelease](https://github.com/albert-einshutoin/qzt/releases/tag/v0.1.0-pre.3) and [published-asset verification](https://github.com/albert-einshutoin/qzt/issues/313)
- Pre.2 to pre.3 migration: [English](releases/v0.1.0-pre.3-migration.md) / [日本語](releases/v0.1.0-pre.3-migration.ja.md)
- Preserved unpublished pre.3 candidate evidence: [notes](releases/v0.1.0-pre.3-candidate.md) / [日本語](releases/v0.1.0-pre.3-candidate.ja.md)
- Pre.4 validated candidate and failed publication: [notes](releases/v0.1.0-pre.4-candidate.md) / [日本語](releases/v0.1.0-pre.4-candidate.ja.md) / [failed run](https://github.com/albert-einshutoin/qzt/actions/runs/36257908117)
- Preserved unpublished pre.5 candidate and release-path repair: [notes](releases/v0.1.0-pre.5-candidate.md) / [日本語](releases/v0.1.0-pre.5-candidate.ja.md) / [Issue #321](https://github.com/albert-einshutoin/qzt/issues/321)
- Release process: [English](RELEASE.md) / [日本語](RELEASE.ja.md)
- Release hardening: [English](QZT_v0.1_Release_Hardening.md) / [日本語](QZT_v0.1_Release_Hardening.ja.md)
- Validation corpus: [English](QZT_v0.1_Validation_Corpus.md) / [日本語](QZT_v0.1_Validation_Corpus.ja.md)
- Competitive benchmark method: [English](QZT_v0.1_Competitive_Benchmarks.md) / [日本語](QZT_v0.1_Competitive_Benchmarks.ja.md)
- Published benchmark evidence: [July 2026 v0.1](benchmarks/2026-07-v0.1.md) / [partial decompression](benchmarks/2026-07-partial-decompression.md)
- Development CLI cost measurement: [September 2026 report](benchmarks/2026-09-cli-cost.md) (macOS synthetic corpora; not a published pre.5 or production benchmark)

## Security and operations

- Security CI playbook: [English](Security_CI_Playbook.md) / [日本語](Security_CI_Playbook.ja.md)
- Reviewed CLI output FFI exceptions: [#307 audit](security/ffi-output-audit.md)
- Artifact fixation: [English](guides/artifact-fixation.md) / [日本語](guides/artifact-fixation.ja.md)
- Log preservation: [English](guides/log-preservation.md) / [日本語](guides/log-preservation.ja.md)
- Search operations: [English](guides/search-operations.md) / [日本語](guides/search-operations.ja.md)
- Attestation signing and anchoring: [English](guides/attestation.md)

## Current work

- Current priority and deferred decisions: [roadmap #31](https://github.com/albert-einshutoin/qzt/issues/31)
- Short progress summary: [English](https://github.com/albert-einshutoin/qzt/blob/main/tasks/status.md) / [日本語](https://github.com/albert-einshutoin/qzt/blob/main/tasks/status.ja.md)
- Historical Phase and wave plans: [English](https://github.com/albert-einshutoin/qzt/blob/main/tasks/README.md) / [日本語](https://github.com/albert-einshutoin/qzt/blob/main/tasks/README.ja.md)
