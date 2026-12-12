//! Markdown report that places qzt beside the reference's published figures
//! and says which rows are not comparable.

use std::fmt::Write as _;

use serde_json::Value;

/// Published `LogHub` figures from the reference benchmark README
/// (`benchmark/compaction/README.md`, "Real corpora"). They are shown only for
/// a run whose corpus, ids, seed and context setting match that run exactly.
const REFERENCE_LOGHUB_CHARS: u64 = 2_079_045;
const REFERENCE_LOGHUB_COMPACTED_CHARS: u64 = 6_392;
/// SHA-256 of the pinned `LogHub` bodies joined with NUL.
const REFERENCE_LOGHUB_SHA256: &str =
    "898e9aaf2383e8798f1f426eb806615151f25da0fe9ad2ed063b4221dac39ba5";
/// Observation ids in the reference's path order.
const REFERENCE_LOGHUB_IDS: [&str; 8] = [
    "Apache_2k.log",
    "BGL_2k.log",
    "HDFS_2k.log",
    "Hadoop_2k.log",
    "Linux_2k.log",
    "OpenSSH_2k.log",
    "Spark_2k.log",
    "Zookeeper_2k.log",
];
/// Reference defaults used by the published `LogHub` command.
const REFERENCE_SEED: u64 = 20_260_829;
const REFERENCE_CONTEXT_CHARS: u64 = 24_000;

/// True only when the run used the exact corpus and settings behind the
/// published `LogHub` figures.
fn matches_published_loghub(corpus: &Value) -> bool {
    let ids: Option<Vec<&str>> = corpus["files"].as_array().map(|files| {
        files
            .iter()
            .filter_map(|file| file["id"].as_str())
            .collect()
    });
    corpus["mode"] == "corpus"
        && corpus["corpus_sha256"] == REFERENCE_LOGHUB_SHA256
        && corpus["total_chars"].as_u64() == Some(REFERENCE_LOGHUB_CHARS)
        && corpus["seed"].as_u64() == Some(REFERENCE_SEED)
        && corpus["context_chars"].as_u64() == Some(REFERENCE_CONTEXT_CHARS)
        && ids.as_deref() == Some(&REFERENCE_LOGHUB_IDS[..])
}

pub fn render(result: &Value) -> String {
    let corpus = &result["corpus"];
    let qzt = &result["qzt"];
    let docs = &qzt["documents"];
    let windows = &qzt["sequential_window_restore"];
    let needles = &qzt["needles"];
    let env = &result["environment"];
    let published = matches_published_loghub(corpus);

    let mut out = String::new();
    let _ = writeln!(
        out,
        "# qzt under OneComp-comparable conditions ({})\n",
        corpus["label"].as_str().unwrap_or("run")
    );
    out.push_str(concat!(
        "**Read this first.** OneComp `formal-v1` is *context compaction*: it replaces tool output in an LLM ",
        "request with a short summary and archives the bodies for recall. qzt is a *cold evidence container*: ",
        "it stores the bytes compressed and verifiable and serves exact ranges and indexed search. ",
    ));
    out.push_str(if published {
        concat!(
            "This run matches the published LogHub run (corpus SHA-256, observation ids, seed and ",
            "`--context-chars`), so both use the same observations, needles and seed, but the size ",
            "metrics measure different things. ",
        )
    } else {
        concat!(
            "This run follows OneComp's observation rules, but its corpus or settings differ from the ",
            "published LogHub run, and OneComp published no figures for it, so none are shown. ",
        )
    });
    out.push_str(
        "qzt makes no context-budget claim, and QZI search is a technical preview of v0.1.\n\n",
    );

    let _ = writeln!(out, "## Corpus\n");
    let _ = writeln!(
        out,
        "- Mode: `{}`; observations: {}; total chars: {}; total bytes: {}",
        s(&corpus["mode"]),
        corpus["observations"],
        corpus["total_chars"],
        corpus["total_bytes"]
    );
    let _ = writeln!(
        out,
        "- Corpus SHA-256 (bodies joined with NUL, as the reference defines it): `{}`",
        s(&corpus["corpus_sha256"])
    );
    let _ = writeln!(
        out,
        "- Seed: {}; `--context-chars` {} (recorded, unused by qzt)\n",
        corpus["seed"], corpus["context_chars"]
    );

    if published {
        let _ = writeln!(out, "## Results beside the reference\n");
        out.push_str(
            "| Metric | qzt (this run) | OneComp published | Comparable? |\n|---|---|---|---|\n",
        );
    } else {
        let _ = writeln!(out, "## Results\n");
        out.push_str("| Metric | qzt (this run) | Comparability of the metric |\n|---|---|---|\n");
    }
    let rows = [
        (
            "Stored size",
            format!(
                "QZT {} B ({:.4} of input); with QZI {} B ({:.4})",
                qzt["qzt_bytes"],
                f(&qzt["storage_ratio"]),
                u(&qzt["qzt_bytes"]) + u(&qzt["qzi_bytes"]),
                f(&qzt["storage_ratio_with_qzi"])
            ),
            format!("compacted request {REFERENCE_LOGHUB_COMPACTED_CHARS} chars"),
            "**No.** OneComp counts chars left in the LLM request; the bodies still live in its archive. qzt counts the bytes of the archive itself.",
        ),
        (
            "Exact body reconstruction",
            format!(
                "{} (verified by BLAKE3 document checksum; SHA-256 match {})",
                rate(&docs["exact_reconstruction_rate"]),
                rate(&docs["checksum_verification_rate"])
            ),
            "every body exact".to_owned(),
            "Yes: same bodies, byte-exact restore with a checksum.",
        ),
        (
            "Needle recovery",
            format!(
                "{} via QZI search + range restore; last needle exact: {}",
                rate(&needles["indexed_needle_recall_rate"]),
                needles["last_needle_indexed_exact"]
            ),
            "every needle exact".to_owned(),
            "Same needles and exact-bytes criterion; different retrieval path (indexed search, not archive recall).",
        ),
        (
            "Catalog completeness",
            rate(&docs["catalog_completeness_rate"]),
            "not published".to_owned(),
            "Yes: every observation listed by id.",
        ),
        (
            "Build latency",
            format!(
                "pack {:.1} ms + QZI {:.1} ms = {:.1} ms",
                f(&qzt["pack_ms"]),
                f(&qzt["qzi_build_ms"]),
                f(&qzt["build_total_ms"])
            ),
            "compaction + dispatch ~10 ms".to_owned(),
            "**No.** Different work: qzt compresses every byte and builds a trigram index; OneComp writes a summary.",
        ),
        (
            "Per-document restore p50/p95",
            format!(
                "{:.3} / {:.3} ms",
                f(&docs["restore_latency_ms_p50"]),
                f(&docs["restore_latency_ms_p95"])
            ),
            "not published".to_owned(),
            "Shape only: both restore whole bodies.",
        ),
        (
            "Sequential window restore (first observation)",
            format!(
                "{} windows, exact {}, p50/p95 {:.3}/{:.3} ms, total {:.1} ms; decoded {:.1} MB",
                windows["windows"],
                windows["exact"],
                f(&windows["window_latency_ms_p50"]),
                f(&windows["window_latency_ms_p95"]),
                f(&windows["total_ms"]),
                mb(&windows["decoded_bytes"])
            ),
            "not published".to_owned(),
            "Shape only: qzt windows are bytes, OneComp chunks are chars (equal for ASCII). Each qzt window decodes its whole chunk; nothing is cached between calls.",
        ),
        (
            "Needle search + confirm p50/p95",
            format!(
                "{:.3} / {:.3} ms",
                f(&needles["search_and_confirm_latency_ms_p50"]),
                f(&needles["search_and_confirm_latency_ms_p95"])
            ),
            "not published".to_owned(),
            "Shape only.",
        ),
    ];
    for (metric, ours, theirs, note) in rows {
        if published {
            let _ = writeln!(out, "| {metric} | {ours} | {theirs} | {note} |");
        } else {
            let _ = writeln!(out, "| {metric} | {ours} | {note} |");
        }
    }

    let _ = writeln!(out, "\n## qzt-only checks\n");
    let _ = writeln!(
        out,
        "- Full export exact: {}; SHA-256 match: {}; {:.1} ms",
        qzt["full_export_exact"],
        qzt["full_export_sha256_match"],
        f(&qzt["full_export_ms"])
    );
    let _ = writeln!(
        out,
        "- Deep verify original checksum: {}; {:.1} ms",
        qzt["deep_verify_original_checksum"],
        f(&qzt["deep_verify_ms"])
    );
    let _ = writeln!(
        out,
        "- Deterministic rebuild (byte-identical second pack): {}",
        qzt["deterministic_rebuild"]
    );
    let _ = writeln!(
        out,
        "- Cold open {:.3} ms; QZI open {:.3} ms; chunks {}; lines {}",
        f(&qzt["cold_open_ms"]),
        f(&qzt["qzi_open_ms"]),
        qzt["chunk_count"],
        qzt["line_count"]
    );
    let _ = writeln!(out, "- Settings: `{}`", result["settings"]);

    let _ = writeln!(out, "\n## Environment\n");
    let _ = writeln!(
        out,
        "- CPU: {}; logical CPUs: {}; OS: {} {}",
        s(&env["cpu"]),
        env["logical_cpus"],
        s(&env["os"]),
        s(&env["arch"])
    );
    let _ = writeln!(
        out,
        "- qzt {}; {}; build profile: {}",
        s(&env["qzt_version"]),
        s(&env["rustc"]),
        s(&env["build_profile"])
    );
    let _ = writeln!(
        out,
        "- Load average before/after: {} / {}",
        s(&env["load_average_before"]),
        s(&env["load_average_after"])
    );
    let _ = writeln!(
        out,
        "- Timings are single runs on a shared machine; read them as orders of magnitude, not rankings."
    );
    out
}

fn s(value: &Value) -> &str {
    value.as_str().unwrap_or("unknown")
}

fn f(value: &Value) -> f64 {
    value.as_f64().unwrap_or(f64::NAN)
}

fn u(value: &Value) -> u64 {
    value.as_u64().unwrap_or(0)
}

#[allow(clippy::cast_precision_loss)]
fn mb(value: &Value) -> f64 {
    u(value) as f64 / 1_000_000.0
}

fn rate(value: &Value) -> String {
    format!("{:.1}%", f(value) * 100.0)
}

#[cfg(test)]
mod tests {
    use super::render;
    use serde_json::{Value, json};

    const LOGHUB_IDS: [&str; 8] = [
        "Apache_2k.log",
        "BGL_2k.log",
        "HDFS_2k.log",
        "Hadoop_2k.log",
        "Linux_2k.log",
        "OpenSSH_2k.log",
        "Spark_2k.log",
        "Zookeeper_2k.log",
    ];

    fn pinned_loghub_result() -> Value {
        let files: Vec<Value> = LOGHUB_IDS.iter().map(|id| json!({ "id": id })).collect();
        json!({
            "corpus": {
                "mode": "corpus",
                "label": "loghub",
                "seed": 20_260_829,
                "context_chars": 24_000,
                "observations": 8,
                "total_chars": 2_079_045,
                "total_bytes": 2_079_045,
                "corpus_sha256": "898e9aaf2383e8798f1f426eb806615151f25da0fe9ad2ed063b4221dac39ba5",
                "files": files,
            },
            "qzt": {},
            "settings": {},
            "environment": {},
        })
    }

    #[test]
    fn pinned_loghub_run_shows_published_figures() {
        let report = render(&pinned_loghub_result());
        assert!(report.contains("| OneComp published |"));
        assert!(report.contains("6392"));
    }

    #[test]
    fn same_size_corpus_with_other_bytes_shows_no_published_figures() {
        // Verify counterexample: one changed byte keeps 2,079,045 chars.
        let mut result = pinned_loghub_result();
        result["corpus"]["corpus_sha256"] =
            json!("2fddc5e0fe86fd90e8326714501568ea89a48fb36442d8743b2492ffffa260a4");
        let report = render(&result);
        assert!(!report.contains("| OneComp published |"), "{report}");
        assert!(!report.contains("6392"));
        assert!(!report.contains("~10 ms"));
        assert!(!report.contains("same observations, needles and seed"));
    }

    #[test]
    fn other_seed_context_or_ids_show_no_published_figures() {
        for (field, value) in [
            ("seed", json!(1)),
            ("context_chars", json!(32_000)),
            ("files", json!([{ "id": "renamed.log" }])),
        ] {
            let mut result = pinned_loghub_result();
            result["corpus"][field] = value;
            assert!(
                !render(&result).contains("| OneComp published |"),
                "{field}"
            );
        }
    }
}
