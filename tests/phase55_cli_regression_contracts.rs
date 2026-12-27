use std::fs;
use std::io::ErrorKind;
use std::process::Command;

use qzt::QztError;
mod support;
use support::{assert_success, output_success};

#[test]
fn help_flags_in_query_and_document_id_are_literal_data() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        output_success(
            Command::new(env!("CARGO_BIN_EXE_qzt"))
                .current_dir(dir.path())
                .args(args),
        )
    };
    for flag in ["-h", "--help"] {
        fs::write(dir.path().join(flag), format!("{flag}\n")).unwrap();
    }
    run(&["pack-docs", "./-h", "./--help", "-o", "bundle.qzt"]);
    for flag in ["-h", "--help"] {
        let raw = run(&[
            "search",
            "bundle.qzt",
            flag,
            "--index",
            "ngram",
            "--ngram",
            "2",
            "--format",
            "json",
        ]);
        let report: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(report["metrics"]["query"], flag);
        // The literal "-h" also occurs inside "--help".
        let expected_hits = if flag == "-h" { 2 } else { 1 };
        assert_eq!(report["hits"].as_array().unwrap().len(), expected_hits);
        assert_eq!(
            run(&["doc", "bundle.qzt", flag]),
            format!("{flag}\n").as_bytes()
        );
        assert!(run(&["doc", flag]).starts_with(b"qzt "));
    }
}

#[test]
fn verify_accepts_repeated_levels_and_rejects_conflicts_before_open() {
    let dir = tempfile::tempdir().unwrap();
    let packed = dir.path().join("valid.qzt");
    fs::write(
        &packed,
        qzt::pack_bytes(b"verify\n", qzt::WriterOptions::default()).unwrap(),
    )
    .unwrap();
    let deep = output_success(
        Command::new(env!("CARGO_BIN_EXE_qzt"))
            .arg("verify")
            .arg(&packed)
            .args(["--deep", "--deep", "--format", "json"]),
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&deep).unwrap()["level"],
        "deep"
    );

    let levels = ["--quick", "--normal", "--deep"];
    for first in levels {
        for second in levels {
            if first == second {
                continue;
            }
            let out = Command::new(env!("CARGO_BIN_EXE_qzt"))
                .current_dir(dir.path())
                .args(["verify", "missing.qzt", first, "--format", "json", second])
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(2), "{first} {second}");
            assert_eq!(out.stdout, [] as [u8; 0]);
            assert!(String::from_utf8_lossy(&out.stderr).contains("conflicting"));
        }
    }
}

#[test]
fn line_stdout_is_byte_identical_to_the_same_single_line_range() {
    let base = crate::support::secure_temp_root()
        .join(format!("qzt-line-range-equality-{}", std::process::id()));
    fs::create_dir_all(&base).expect("fixture directory should be created");
    let input = base.join("input.txt");
    let packed = base.join("input.qzt");
    let lines: [&[u8]; 3] = [b"first line\n", "中央の行\r\n".as_bytes(), b"final line"];
    fs::write(&input, lines.concat()).expect("fixture input should be written");

    assert_success(
        Command::new(env!("CARGO_BIN_EXE_qzt"))
            .arg("pack")
            .arg(&input)
            .arg("-o")
            .arg(&packed),
    );

    let range = |interval: &str| {
        Command::new(env!("CARGO_BIN_EXE_qzt"))
            .arg("range")
            .arg(&packed)
            .args(["--lines", interval])
            .output()
            .unwrap()
    };
    let suffix = range("2:3");
    assert!(suffix.status.success());
    assert_eq!(suffix.stdout, lines[1..].concat());
    let invalid = range("1:4");
    assert_eq!(invalid.status.code(), Some(1));
    assert_eq!(invalid.stdout, [] as [u8; 0]);

    for (line_number, expected) in (1_u64..).zip(lines) {
        let line_stdout = output_success(
            Command::new(env!("CARGO_BIN_EXE_qzt"))
                .arg("line")
                .arg(&packed)
                .arg(line_number.to_string()),
        );
        let range_stdout = output_success(
            Command::new(env!("CARGO_BIN_EXE_qzt"))
                .arg("range")
                .arg(&packed)
                .arg("--lines")
                .arg(format!("{line_number}:{line_number}")),
        );

        assert_eq!(line_stdout, expected, "line {line_number} changed bytes");
        assert_eq!(
            line_stdout, range_stdout,
            "line {line_number} must equal its single-line range"
        );
    }
}

fn assert_human_readable_display(error: QztError, raw_variant: &str, expected: &[&str]) {
    let display = error.to_string();
    let debug = format!("{error:?}");

    assert_ne!(display, debug, "{raw_variant} Display delegated to Debug");
    assert!(
        !display.contains(raw_variant),
        "{raw_variant} leaked into user-facing text: {display}"
    );
    for fragment in expected {
        assert!(
            display.contains(fragment),
            "{raw_variant} Display should contain {fragment:?}: {display}"
        );
    }
}

#[test]
fn qzt_error_display_keeps_representative_variants_human_readable() {
    for (error, raw_variant, expected) in [
        (
            QztError::InvalidMagic,
            "InvalidMagic",
            &["invalid magic", "QZT container"][..],
        ),
        (
            QztError::InvalidHeader,
            "InvalidHeader",
            &["header", "malformed"][..],
        ),
        (
            QztError::ContainerCorrupt,
            "ContainerCorrupt",
            &["container", "corrupt"][..],
        ),
        (
            QztError::UnsupportedVersion,
            "UnsupportedVersion",
            &["unsupported", "format version"][..],
        ),
        (
            QztError::ResourceLimitExceeded,
            "ResourceLimitExceeded",
            &["resource limit"][..],
        ),
        (
            QztError::DocumentNotFound,
            "DocumentNotFound",
            &["document", "not found"][..],
        ),
    ] {
        assert_human_readable_display(error, raw_variant, expected);
    }

    let io_error = QztError::Io(ErrorKind::NotFound);
    assert_human_readable_display(io_error, "Io(", &["I/O error:", "not found"]);
    assert!(
        !io_error.to_string().contains("NotFound"),
        "ErrorKind's Debug variant must not leak into Display"
    );
}
