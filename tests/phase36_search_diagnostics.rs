use qzt::{SidecarIndexKind, WriterOptions, build_search_sidecar, pack_bytes_with_container_id};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let pack = |data: &[u8]| {
        pack_bytes_with_container_id(data, [9; 16], WriterOptions::default()).unwrap()
    };
    let source = pack(b"dirty\n2026\nsame data\nRuntimeError\n");
    fs::write(dir.path().join("a"), &source).unwrap();
    fs::write(
        dir.path().join("b"),
        pack(b"other\n2026\nsame data\nRuntimeError\n"),
    )
    .unwrap();
    for (name, kind) in [
        ("t", SidecarIndexKind::Token),
        ("n", SidecarIndexKind::Ngram { n: 2 }),
    ] {
        fs::write(
            dir.path().join(name),
            build_search_sidecar(&source, kind).unwrap(),
        )
        .unwrap();
    }
    dir
}

fn run(dir: &Path, args: &[&str], code: i32) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_qzt"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{args:?} {out:?}");
    if code != 0 {
        assert!(out.stdout.is_empty(), "{args:?} {out:?}");
    }
    out
}

fn json_search(dir: &Path, query: &str, flags: &[&str]) -> (Value, String) {
    let args = [&["search", "a", query, "--format", "json"][..], flags].concat();
    let out = run(dir, &args, 0);
    (
        serde_json::from_slice(&out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn ngram_reports_cross_line_queries_but_accepts_a_trailing_lf() {
    let dir = fixture();
    for flags in [&["--index", "ngram"][..], &["--sidecar", "n"]] {
        let (hit, _) = json_search(dir.path(), "dirty\n", flags);
        assert_eq!(hit["hits"][0]["logical_offset"], 0);
        assert!(hit["incomplete_reason"].is_null());
        for query in ["dirty\n2026", "x\r\ny", "\n\n"] {
            let (miss, warning) = json_search(dir.path(), query, flags);
            assert_eq!(miss["hits"], json!([]));
            assert_eq!(miss["capped"], false);
            assert_eq!(miss["incomplete_reason"], "query_crosses_line_boundary");
            assert_eq!(miss["metrics"]["term_lookups"], 0);
            assert!(warning.contains("query_crosses_line_boundary"));
        }
    }
}

#[test]
fn explicit_index_and_width_must_match_the_sidecar() {
    let dir = fixture();
    for (file, flag, value) in [
        ("t", "--index", "ngram"),
        ("n", "--index", "token"),
        ("t", "--ngram", "3"),
        ("n", "--ngram", "3"),
        ("n", "--max-line-bytes", "2"),
    ] {
        let out = run(
            dir.path(),
            &["search", "a", "sam", flag, value, "--sidecar", file],
            2,
        );
        assert!(String::from_utf8_lossy(&out.stderr).contains(flag));
    }
    let (hit, _) = json_search(
        dir.path(),
        "sam",
        &["--sidecar", "n", "--ngram", "2", "--index", "ngram"],
    );
    assert_eq!(hit["hits"].as_array().unwrap().len(), 1);
    let (hit, _) = json_search(dir.path(), "same", &["--index", "token", "--sidecar", "t"]);
    assert_eq!(hit["metrics"]["index_kind"], "token");
}

#[test]
fn token_query_exposes_effective_keys_and_ignored_non_ascii() {
    let dir = fixture();
    for flags in [&[][..], &["--sidecar", "t"]] {
        let (hit, warning) = json_search(dir.path(), "障害 RuntimeError runtimeerror", flags);
        assert_eq!(hit["token_keys"], json!(["runtimeerror"]));
        assert_eq!(hit["ignored_non_ascii"], true);
        assert_eq!(hit["hits"].as_array().unwrap().len(), 1);
        assert!(warning.contains("--index ngram"));
        let (miss, _) = json_search(dir.path(), "missing RuntimeError", flags);
        assert_eq!(miss["token_keys"], json!(["missing", "runtimeerror"]));
        assert_eq!(miss["ignored_non_ascii"], false);
    }
    let (ngram, warning) = json_search(dir.path(), "障害", &["--sidecar", "n"]);
    assert_eq!(ngram["ignored_non_ascii"], false);
    assert_eq!(warning, "");
    let text = run(dir.path(), &["search", "a", "障害 RuntimeError"], 0);
    assert!(String::from_utf8_lossy(&text.stderr).contains("--index ngram"));
}

#[test]
fn context_checks_search_identity_even_with_a_shared_container_id() {
    let dir = fixture();
    for flags in [&[][..], &["--sidecar", "t"]] {
        let (report, _) = json_search(dir.path(), "dirty", flags);
        let id = report["source_footer_checksum"].as_str().unwrap();
        assert_eq!(id.len(), 64);
        let context = |file: &str, expected: &str, status| {
            run(
                dir.path(),
                &[
                    "context",
                    file,
                    "--offset",
                    "0",
                    "--length",
                    "5",
                    "--expect-footer-checksum",
                    expected,
                    "--format",
                    "json",
                ],
                status,
            )
        };
        let good: Value = serde_json::from_slice(&context("a", id, 0).stdout).unwrap();
        assert_eq!(good["verification"]["search_query_verified"], false);
        assert!(
            String::from_utf8_lossy(&context("b", id, 1).stderr)
                .contains("footer checksum mismatch")
        );
        context("a", "bad", 2);
        context("a", &"g".repeat(64), 2);
    }
}

#[test]
fn hard_limits_name_the_budget_and_keep_stdout_empty() {
    let dir = fixture();
    for (flag, value, requested) in [
        ("--max-line-bytes", "4", 6),
        ("--max-query-bytes", "4", 5),
        ("--max-build-keys", "1", 2),
        ("--max-build-postings", "1", 2),
        ("--max-posting-work", "0", 1),
        ("--max-build-granules", "0", 1),
        ("--max-build-key-bytes", "3", 5),
        ("--max-build-encoded-bytes", "0", 1),
        ("--max-query-terms", "0", 1),
        ("--max-posting-ids", "0", 1),
        ("--max-posting-bytes", "0", 1),
    ] {
        let mut args = vec!["search", "a", "dirty", flag, value, "--format", "json"];
        for sidecar in [false, true] {
            if sidecar {
                if flag.starts_with("--max-build") || flag == "--max-line-bytes" {
                    continue;
                }
                args.extend(["--sidecar", "t"]);
            }
            let out = run(dir.path(), &args, 1);
            let error: Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(error["error"], "resource_limit_exceeded");
            assert_eq!(error["limit"], flag[2..].replace('-', "_"));
            assert_eq!(error["configured"], value.parse::<u64>().unwrap());
            assert_eq!(error["requested"], requested, "{args:?}");
            let phase = match flag {
                "--max-query-bytes" | "--max-query-terms" => "query",
                "--max-posting-ids" | "--max-posting-bytes" => "posting_read",
                "--max-posting-work" => "posting_intersection",
                _ => "index_build",
            };
            assert_eq!(error["phase"], phase);
        }
    }
    let text = run(
        dir.path(),
        &[
            "sidecar-rebuild",
            "a",
            "-o",
            "out",
            "--max-build-postings",
            "0",
        ],
        1,
    );
    assert!(String::from_utf8_lossy(&text.stderr).contains("--max-build-postings"));
    assert!(!dir.path().join("out").exists());
}

#[test]
fn sidecar_mismatch_and_damage_are_distinct_from_container_errors() {
    let dir = fixture();
    fs::write(dir.path().join("broken"), b"bad").unwrap();
    // A stale footer binding alone must not imply a corrupt source, even
    // when the original checksum, container ID and size still match.
    let source = fs::read(dir.path().join("a")).unwrap();
    let digest = qzt::QztReader::open(&source)
        .unwrap()
        .footer_checksum()
        .unwrap();
    let mut stale = fs::read(dir.path().join("t")).unwrap();
    let offset = stale
        .windows(digest.value.len())
        .position(|w| w == digest.value)
        .unwrap();
    stale[offset] ^= 1;
    fs::write(dir.path().join("stale"), stale).unwrap();
    for (file, index, expected) in [
        ("b", "t", "QZI source mismatch"),
        ("a", "stale", "QZI source mismatch"),
        ("a", "missing", "QZI I/O error"),
        ("a", "broken", "invalid QZI"),
        ("broken", "t", "QZT"),
    ] {
        for cmd in ["search", "inspect-sidecar"] {
            let mut args = vec![cmd, file];
            if cmd == "search" {
                args.push("dirty");
            }
            args.extend(["--sidecar", index]);
            let out = run(dir.path(), &args, 1);
            let message = String::from_utf8_lossy(&out.stderr);
            assert!(message.contains(expected), "{message}");
            if file != "broken" {
                assert!(!message.contains("container is corrupt"));
            }
        }
    }
}
