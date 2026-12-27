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
fn ngram_verifies_across_line_boundaries_and_honors_limits() {
    let dir = fixture();
    for flags in [&["--index", "ngram"][..], &["--sidecar", "n"]] {
        for (query, offset) in [
            ("dirty\n", 0),
            ("rty\n2026", 2),
            ("\n2026\nsame d", 5),
            ("dirty\n2026\nsa", 0),
        ] {
            let (hit, warning) = json_search(dir.path(), query, flags);
            assert_eq!(hit["hits"][0]["logical_offset"], offset, "{hit}");
            assert_eq!(hit["hits"][0]["byte_length"], query.len());
            assert!(hit["incomplete_reason"].is_null());
            assert_eq!(warning, "");
        }
        for query in ["x\r\ny", "\n\n", "dirty\n2025", "RuntimeError\nnext"] {
            let (miss, _) = json_search(dir.path(), query, flags);
            assert_eq!(miss["hits"], json!([]));
            assert!(miss["incomplete_reason"].is_null());
        }
        for (flag, reason) in [
            ("--max-candidates", "max_candidate_granules"),
            ("--max-decoded-bytes", "max_decoded_bytes"),
            (
                "--max-physical-decoded-chunks",
                "max_physical_decoded_chunks",
            ),
        ] {
            let (capped, _) =
                json_search(dir.path(), "dirty\n2026", &[flags, &[flag, "0"]].concat());
            assert_eq!(capped["stop_reason"], reason);
            assert_eq!(capped["metrics"]["physical_decoded_chunks"], 0);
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

#[test]
fn batches_preserve_order_context_and_atomic_error_output() {
    let dir = fixture();
    for flags in [
        &["--index", "ngram"][..],
        &["--sidecar", "n"],
        &["--sidecar", "t"],
        &[],
    ] {
        let args = [
            &[
                "search",
                "a",
                "dirty",
                "--query",
                "missing",
                "--query",
                "same",
                "--context",
                "1",
                "--format",
                "json",
            ][..],
            flags,
        ]
        .concat();
        let out = run(dir.path(), &args, 0);
        let rows = String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 3);
        for (row, q) in rows.iter().zip(["dirty", "missing", "same"]) {
            let (single, _) = json_search(dir.path(), q, flags);
            assert_eq!(row["metrics"]["query"], q);
            assert_eq!(row["hits"], single["hits"]);
            assert_eq!(
                row["source_footer_checksum"],
                single["source_footer_checksum"]
            );
            assert!(single.get("contexts").is_none());
        }
        assert_eq!(rows[1]["contexts"], json!([]));
        assert_eq!(rows[2]["contexts"][0]["hit"]["logical_offset"], 11);
        assert_eq!(
            rows[0]["contexts"][0]["verification"]["search_query_verified"],
            false
        );
    }
    let error = run(
        dir.path(),
        &[
            "search",
            "a",
            "障害",
            "--format",
            "json",
            "--query",
            "foo bar",
            "--max-query-terms",
            "1",
        ],
        1,
    );
    let detail: Value = serde_json::from_slice(&error.stderr).unwrap();
    assert_eq!(detail["limit"], "max_query_terms");
    for count in ["0", "6", "bad"] {
        run(dir.path(), &["search", "a", "dirty", "--context", count], 2);
    }
    let text = run(
        dir.path(),
        &[
            "search",
            "a",
            "dirty\n2026",
            "--sidecar",
            "n",
            "--context",
            "1",
        ],
        0,
    );
    assert!(
        String::from_utf8(text.stdout)
            .unwrap()
            .contains("hit 0:10 (10 bytes)\nmapping: ")
    );
}

#[test]
fn grouped_postings_keep_line_semantics_and_verify_overlapping_unicode_windows() {
    let dir = fixture();
    let data = "赤\r\n東京\n\n\n赤\r\n東京\nblue\nred\n";
    let bytes = pack_bytes_with_container_id(
        data.as_bytes(),
        [4; 16],
        WriterOptions {
            chunker: qzt::ChunkerOptions {
                target_chunk_size: 6,
                max_chunk_size: 6,
            },
            zstd_level: 0,
        },
    )
    .unwrap();
    fs::write(dir.path().join("a"), &bytes).unwrap();
    for block in ["1", "12", "1KiB"] {
        run(
            dir.path(),
            &[
                "sidecar-rebuild",
                "a",
                "--index",
                "ngram",
                "--ngram",
                "2",
                "--block-bytes",
                block,
                "-o",
                "group",
            ],
            0,
        );
        let flags = &["--sidecar", "group"];
        for query in [
            "赤\r\n東京",
            "\n東京\n",
            "東京\n\n\n赤",
            "京\nblue",
            "赤\n東京",
        ] {
            let (row, _) = json_search(dir.path(), query, flags);
            let actual = row["hits"]
                .as_array()
                .unwrap()
                .iter()
                .map(|hit| hit["logical_offset"].as_u64().unwrap())
                .collect::<Vec<_>>();
            let expected = data
                .match_indices(query)
                .map(|(n, _)| n as u64)
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "{block} {query} {row}");
            assert!(row["incomplete_reason"].is_null());
        }
        let (short, _) = json_search(dir.path(), "\n\n", flags);
        if block == "1" {
            assert_eq!(short["hits"].as_array().unwrap().len(), 2);
        } else {
            assert_eq!(short["incomplete_reason"], "query_shorter_than_ngram_n");
        }
    }
    let args = [
        "sidecar-rebuild",
        "a",
        "--max-build-granules",
        "1",
        "-o",
        "token",
    ];
    run(dir.path(), &args, 1);
    run(
        dir.path(),
        &[&args[..], &["--block-bytes", "1KiB"]].concat(),
        0,
    );
    let (row, _) = json_search(dir.path(), "blue red", &["--sidecar", "token"]);
    assert_eq!(row["hits"], json!([]));
    run(
        dir.path(),
        &[&args[..], &["--block-bytes", "0"]].concat(),
        2,
    );
    run(
        dir.path(),
        &[
            &args[..],
            &["--block-bytes", "1KiB", "--max-line-bytes", "6"],
        ]
        .concat(),
        1,
    );
    let (row, _) = json_search(dir.path(), "blue", &["--sidecar", "token"]);
    assert_eq!(row["hits"].as_array().unwrap().len(), 1);
}

#[test]
fn batch_count_and_output_caps_leave_stdout_empty() {
    let dir = fixture();
    let mut args = vec!["search", "a", "a", "--format", "json"];
    for _ in 0..64 {
        args.extend(["--query", "a"]);
    }
    run(dir.path(), &args, 2);
    let data =
        pack_bytes_with_container_id(&b"a ".repeat(10_000), [3; 16], WriterOptions::default())
            .unwrap();
    fs::write(dir.path().join("a"), data).unwrap();
    let error = run(dir.path(), &args[..5 + 2 * 16], 1);
    let detail: Value = serde_json::from_slice(&error.stderr).unwrap();
    assert_eq!(detail["limit"], "max_batch_bytes");
    assert_eq!(detail["configured"], 16 * 1024 * 1024);
}
