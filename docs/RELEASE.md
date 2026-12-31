# QZT Release Checklist

## Technical preview pre.11

Follow the [pre.11 acceptance and publication steps](releases/v0.1.0-pre.11-candidate.md).
The tag identifies the exact merge commit accepted by the manual candidate run.
The published verifier requires the same `product_sha` plus the Release run ID and attempt.
The [release page](https://github.com/albert-einshutoin/qzt/releases/tag/v0.1.0-pre.11)
and [published verification runs](https://github.com/albert-einshutoin/qzt/actions/workflows/verify-published-release.yml)
show publication and verification independently. Do not run the candidate again after tagging.

## Earlier published preview: pre.10

The [published verification](https://github.com/albert-einshutoin/qzt/actions/runs/52790770417) covered `v0.1.0-pre.10`
(`c4644deac867a94eaf5d3c86b59ff7e94bdb3b37`).

## Earlier published preview: pre.9

The [published verification](https://github.com/albert-einshutoin/qzt/actions/runs/52109897909) covered `v0.1.0-pre.9`
(`632826411bc00aeccdbb906cd6221c874a27ebaf`).

## Earlier published preview: pre.8

`v0.1.0-pre.8` is published from `858d5eeb097ce240a211ca498d88533c71a5b3f4`, the
exact merge SHA of candidate PR #370. The [published record](releases/v0.1.0-pre.8-published.md)
keeps the exact-source candidate run and the actual Release URL check apart: all
four native C4 archive/installer workflows, F1 compatibility, native Windows
PowerShell (installer and literal README/guide commands) and all 14 assets passed.
Release run 49187865580 attempt 1 passed the protected `release` environment.
The pre.8 install paths are preserved in the #372 merge. pre.8 contains two breaking reader
changes that alter which inputs are accepted: `footer_checksum()` and the QZI
source binding cover only the Footer Payload range (#367), so QZI sidecars for
containers with bytes between the Footer Payload and the Trailer do not bind
across pre.7 and pre.8; and the declared Footer Payload size is capped by
`ResourceLimits::max_index_block_size` (default 64 MiB, #368). qzt-written
containers are unaffected by both. The [candidate notes](releases/v0.1.0-pre.8-candidate.md)
list the 5 PRs since pre.7, migration and the acceptance gate: the unchanged
read-only `release-candidate.yml` dispatched with the exact merge SHA. There is
no crates.io publication.

## Earlier published preview: pre.7

`v0.1.0-pre.7` is published from `6cd31d2926f8b84f8ff34746272643c95f402733`, the
exact merge SHA of candidate PR #363. The [published record](releases/v0.1.0-pre.7-published.md)
keeps the exact-source candidate run and the actual Release URL check apart: all
four native C4 archive/installer workflows, F1 compatibility, native Windows
PowerShell (installer and literal README/guide commands) and all 14 assets passed.
Release run 49126876118 attempt 1 passed the protected `release` environment.
pre.7 contains six breaking library
changes from #344 (PR #345): four compile-time API changes (including the new
`ReleaseBenchmarkOptions::index_build_limits` field), default index-construction
limits that can reject inputs pre.6 accepted, and rejection of n-gram width 0 by
`RawNgramIndex::from_parts` and in-memory `QziSidecar::open`, which raising the
limits does not restore. The [candidate notes](releases/v0.1.0-pre.7-candidate.md)
list the 14 PRs since pre.6, migration examples and the acceptance gate: the
unchanged read-only `release-candidate.yml` dispatched with the exact merge SHA.
There is no crates.io publication.

## Earlier published context preview: pre.6

`v0.1.0-pre.6` is published from `0c8110e6b6e08513b4def3f636b5b79d068e275f`. The
[W2/W3 record](releases/v0.1.0-pre.6-published.md) preserves the exact-source
candidate and actual Release URL checks: all four native C4 archive/installer
workflows, F1 compatibility, native Windows PowerShell and all 14 assets passed.
Release run37218860231 attempt1 used the normal protected owner approval.
The older pre.5 records below remain historical; they do not describe pre.6.

日本語版: [RELEASE.ja.md](RELEASE.ja.md)

This runbook separates GitHub preview validation from irreversible crates.io
upload. QZT remains a technical preview, not production-ready software.

## Published pre.5 GitHub prerelease (2026-09-27)

The historical [`v0.1.0-pre.5` prerelease](https://github.com/albert-einshutoin/qzt/releases/tag/v0.1.0-pre.5)
is a GitHub binary technical preview, built by the ordinary tag-only
[run 36317632199 attempt 1](https://github.com/albert-einshutoin/qzt/actions/runs/36317632199)
from annotated tag commit `3bc7d2561c58b59cd166fed75bfbd45f2f4c0ebe`.
The protected `release` environment received its normal owner approval;
plan, four native builds, global build, host, and announce succeeded. The
Release is a non-draft prerelease with exactly 14 public assets. No crates.io
publication is implied. The [candidate #321](https://github.com/albert-einshutoin/qzt/issues/321)
is a distinct unpublished rehearsal.

At the time, the read-only [published verifier](../.github/workflows/verify-published-release.yml)
pinned the tag, version, fixed product SHA, release run ID/attempt, and its own
commit. Its [run 36318204357](https://github.com/albert-einshutoin/qzt/actions/runs/36318204357)
downloaded the actual Release URLs and passed global source/asset verification
plus archive, binary, installer, and smoke checks on macOS ARM/Intel, Linux x64,
and Windows x64. It fetched the product Git object separately and compared all
426 source archive files and executable bits. [Issue #323](https://github.com/albert-einshutoin/qzt/issues/323),
the [tutorial validation record](guides/tutorial-validation.md), and the
[durable raw evidence](releases/v0.1.0-pre.5-publication-evidence.json) record
hashes, five build environments, CI artifact IDs/digests/expiry, compatibility,
and the macOS ARM installer checksum skip. A later docs/verifier commit does not
change the tagged product. The candidate workflow requires tag absence and
must not be used for post-publication validation.

The [pre.4 candidate](releases/v0.1.0-pre.4-candidate.md) passed unpublished
validation (#318), but its annotated tag at
`4715196614c54c54b7809f99a422343ef2cf7b85` triggered a
[failed release run](https://github.com/albert-einshutoin/qzt/actions/runs/36257908117).
No pre.4 Release was created. Its tag and run remain historical. The
[pre.5 candidate notes](releases/v0.1.0-pre.5-candidate.md) preserve the state
before this publication, including the shared manifest build/check script.

## Published pre.3 GitHub prerelease (2026-09-26)

The [`v0.1.0-pre.3` GitHub prerelease](https://github.com/albert-einshutoin/qzt/releases/tag/v0.1.0-pre.3)
is a technical preview built from product commit
`017d4d19739800773ab6a54adf636ff5a43ec1fc`. It is not a crates.io
publication. [#311](https://github.com/albert-einshutoin/qzt/issues/311)
preserves the earlier unpublished candidate evidence; the
[release run](https://github.com/albert-einshutoin/qzt/actions/runs/36237333455)
built the actual published assets after protected `release` environment
approval. [#313](https://github.com/albert-einshutoin/qzt/issues/313)
records published archive, checksum, native smoke, and installer evidence.

The owner explicitly created and pushed only the annotated tag from the
reviewed merge commit:

```sh
git tag -a v0.1.0-pre.3 017d4d19739800773ab6a54adf636ff5a43ec1fc -m "qzt v0.1.0-pre.3"
git push origin refs/tags/v0.1.0-pre.3
```

These are historical commands; do not rerun them or move the published tag.
The tag-only [release workflow](../.github/workflows/release.yml) checked the
manifest version and main ancestry, built four native archives and global
assets with read-only build jobs, and used a write-enabled host job only after
the protected environment review. The Release is marked prerelease and has 14
assets, including four archive/sidecar pairs, Unix and PowerShell installers,
source archive/checksum, aggregate checksum, and dist manifest.

The separate read-only [published verifier](../.github/workflows/verify-published-release.yml)
downloads the actual Release URLs on macOS ARM/Intel, Linux x64, and Windows
x64. It checks every downloaded asset against its GitHub SHA-256 digest,
compares each archive with its independent published sidecar **before** extraction,
executes the extracted binary, and runs only a digest-checked public installer into
an isolated temporary directory. The [verification script](../scripts/verify-published-release.py)
reuses the small [candidate smoke](../scripts/verify-release-candidate.py)
without rerunning `dist build`. The candidate workflow checks tag absence and
must not be rerun after publication. Product source, release build, verifier
commit, and native runner are distinct evidence. Actual published archive
hashes can differ from the #311 candidate because the release workflow
rebuilt them; compare both archive and binary hashes. Keep pre.2-specific
smoke, previous benchmarks, and old attestations as historical records.

## Gate ownership

Only the release owner may approve the dedicated pull request that removes
`publish = false` and run the real `cargo publish`. A publishable stable
manifest and a successful dry-run are not approval to upload. Never paste a
crates.io token into an issue, pull request, terminal transcript, or CI log.

Issue #42 proved packaging readiness while deliberately preserving
`publish = false`. The dedicated stable release pull request intentionally
keeps publication eligibility after removing that guard; actual upload remains
a separate release-owner-only command from its exact merge commit.

## Merge and publication prerequisites

- [ ] Refactoring issue #22 (public pack API consolidation) is merged.
- [ ] Refactoring issue #30 (public rustdoc and lint cleanup) is merged.
- [ ] The release owner has explicitly approved crates.io publication.
- [ ] The `qzt` name is still unclaimed immediately before opening the release
      pull request. Check both `https://crates.io/crates/qzt` and
      `https://index.crates.io/3/q/qzt`; escalate any conflict instead of
      choosing a new name.
- [ ] `main` is clean, up to date, and all required GitHub checks are green.
- [ ] The version remains `0.1.0` and the product is still presented as a
      technical preview.

Reversible candidate preparation and dry-runs may run before owner approval.
Do not merge the stable release pull request or publish while any prerequisite
is unchecked.

## Reversible preparation

Run from a clean checkout of the intended release commit:

```sh
git status --porcelain
make check
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
cargo package --list
cargo package --locked
```

The first command must print nothing. The default-feature rustdoc command is
the authoritative public API gate. The all-features command is an additional
compile check for hidden conformance internals; it must never replace the
default-feature gate.

Review the complete `cargo package --list` output. It must include at least
`Cargo.toml`, `Cargo.lock`, `README.md`, both license files, `CHANGELOG.md`,
`src/`, and the portable tests/vectors needed by downstream implementers. It
must not include `.github/`, `fuzz/`, `tasks/`, or either full Core Spec file.
Record the file count and compressed `.crate` size in the release pull request.

On the dedicated stable release commit, confirm the manifest is intentionally
publishable and run the dry-run from a clean worktree:

```sh
cargo metadata --no-deps --format-version 1
cargo publish --dry-run --locked
```

The effective `qzt` package metadata must report version `0.1.0` with no
publication allow-list or deny-list. Publication eligibility is an intentional
release input and must not be restored to `publish = false` after the dry-run.
Prove that the dry-run left the exact reviewed commit unchanged:

```sh
git status --porcelain
git diff --exit-code HEAD --
```

Both commands must print nothing.

Attach the dry-run result, package file count, package size, and reviewed
exclusions to issue #42. Do not include credentials or unrelated environment
data in that evidence.

## GitHub binary prerelease rehearsal

Issue #43 is a reversible GitHub-only rehearsal and does not authorize a
crates.io upload. Its manifest version is `0.1.0-pre.2`. A separate,
owner-approved release pull request restores the stable `0.1.0` version only
after this rehearsal and every other release prerequisite succeed.

The generated `.github/workflows/release.yml` has a tag-push trigger and no
branch or pull-request trigger. `make dist-check` regenerates it and reapplies
the repository's least-privilege and digest-pin hardening. The `release`
environment accepts only `v0.1.0-pre.*` tags and requires release-owner review
before the write-enabled host job can create a Release. After the issue #43
pull request is reviewed and merged, tag that exact merge commit and push only
the rehearsal tag:

```sh
git switch main
git pull --ff-only origin main
git status --short
git tag --annotate v0.1.0-pre.2 -m "qzt v0.1.0-pre.2"
git push origin v0.1.0-pre.2
```

- [ ] The Release is marked as a prerelease.
- [ ] `make dist-check` confirms the generated workflow plus hardening is current.
- [ ] The release owner approves the protected `release` environment deployment.
- [ ] All four target archives and their `.sha256` sidecars are present.
- [ ] The extracted binary reports `qzt 0.1.0-pre.2` from `qzt --version`.
- [ ] The Linux artifact links only to `libc.so.6` and Rust's GNU unwind
      runtime `libgcc_s.so.1`; zstd is statically linked into the binary.

Delete neither the rehearsal tag nor its Release after publishing: they are
immutable evidence for the distribution path. A failed rehearsal is fixed by
a new commit and a new prerelease version, never by moving the published tag.

## Owner-approved release pull request

After every prerequisite is satisfied, prepare a dedicated release pull
request that:

- [ ] changes `## 0.1.0 - Unreleased` to `## 0.1.0 - YYYY-MM-DD`;
- [ ] removes `publish = false`;
- [ ] contains no unrelated code or API changes;
- [ ] repeats `make check`, warning-free rustdoc, `cargo package --list`, and
      `cargo publish --dry-run --locked` from a clean commit;
- [ ] records the exact commit SHA whose package was reviewed;
- [ ] receives explicit approval from the release owner before merge.
- [ ] adds an exact `v0.1.0` tag policy to the protected `release` environment
      while retaining the required release-owner reviewer.

## Irreversible publication — release owner only

From the clean, exact merge commit of the approved release pull request:

```sh
git switch main
git pull --ff-only origin main
git status --short
cargo publish --locked
```

- [ ] Confirm `cargo publish` succeeds and `qzt 0.1.0` appears on crates.io.
- [ ] Confirm the docs.rs build succeeds and renders the public API.
- [ ] Create a signed or annotated tag on the exact published commit, only
      after the successful upload:

```sh
git tag -a v0.1.0 -m "qzt v0.1.0"
git push origin v0.1.0
```

- [ ] Create the GitHub Release and attach the checksum-bearing binaries from
      issue #43.
- [ ] Add crates.io and docs.rs installation links/badges during issue #44.
- [ ] Run an installation smoke test in a new temporary directory:

```sh
cargo install qzt --version 0.1.0 --locked
qzt --version
```

If a post-publish defect is discovered, do not overwrite the version (crates.io
does not permit that). Follow the crates.io yank policy and prepare a new patch
release; preserve the incident evidence.
