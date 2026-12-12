//! Markdown report that places qzt beside the reference's published figures
//! and says which rows are not comparable.

use std::fmt::Write as _;

use serde_json::Value;

/// Published `LogHub` figures from the reference benchmark README
/// (`benchmark/compaction/README.md`, "Real corpora").
const REFERENCE_LOGHUB_CHARS: u64 = 2_079_045;
const REFERENCE_LOGHUB_COMPACTED_CHARS: u64 = 6_392;

pub fn render(result: &Value) -> String {
    let corpus = &result["corpus"];
    let qzt = &result["qzt"];
    let docs = &qzt["documents"];
    let windows = &qzt["sequential_window_restore"];
    let needles = &qzt["needles"];
    let env = &result["environment"];
    let is_loghub = corpus["total_chars"].as_u64() == Some(REFERENCE_LOGHUB_CHARS)
        && corpus["mode"] == "corpus";

    let mut out = String::new();
    let _ = writeln!(
        out,
        "# qzt under OneComp-comparable conditions ({})\n",
        corpus["label"].as_str().unwrap_or("run")
    );
    out.push_str(concat!(
        "**Read this first.** OneComp `formal-v1` is *context compaction*: it replaces tool output in an LLM ",
        "request with a short summary and archives the bodies for recall. qzt is a *cold evidence container*: ",
        "it stores the bytes compressed and verifiable and serves exact ranges and indexed search. Both runs ",
        "use the same observations, needles and seed, but the size metrics measure different things. qzt makes ",
        "no context-budget claim, and QZI search is a technical preview of v0.1.\n\n",
    ));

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

    let _ = writeln!(out, "## Results beside the reference\n");
    out.push_str(
        "| Metric | qzt (this run) | OneComp published | Comparable? |\n|---|---|---|---|\n",
    );
    let reference = |text: &str| {
        if is_loghub {
            text.to_owned()
        } else {
            "not published for this corpus".to_owned()
        }
    };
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
            reference(&format!(
                "compacted request {REFERENCE_LOGHUB_COMPACTED_CHARS} chars"
            )),
            "**No.** OneComp counts chars left in the LLM request; the bodies still live in its archive. qzt counts the bytes of the archive itself.",
        ),
        (
            "Exact body reconstruction",
            format!(
                "{} (verified by BLAKE3 document checksum; SHA-256 match {})",
                rate(&docs["exact_reconstruction_rate"]),
                rate(&docs["checksum_verification_rate"])
            ),
            reference("every body exact"),
            "Yes: same bodies, byte-exact restore with a checksum.",
        ),
        (
            "Needle recovery",
            format!(
                "{} via QZI search + range restore; last needle exact: {}",
                rate(&needles["indexed_needle_recall_rate"]),
                needles["last_needle_indexed_exact"]
            ),
            reference("every needle exact"),
            "Same needles and exact-bytes criterion; different retrieval path (indexed search, not archive recall).",
        ),
        (
            "Catalog completeness",
            rate(&docs["catalog_completeness_rate"]),
            reference("complete (implied)"),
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
            reference("compaction + dispatch ~10 ms"),
            "**No.** Different work: qzt compresses every byte and builds a trigram index; OneComp writes a summary.",
        ),
        (
            "Per-document restore p50/p95",
            format!(
                "{:.3} / {:.3} ms",
                f(&docs["restore_latency_ms_p50"]),
                f(&docs["restore_latency_ms_p95"])
            ),
            reference("not published"),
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
            reference("not published"),
            "Shape only: qzt windows are bytes, OneComp chunks are chars (equal for ASCII). Each qzt window decodes its whole chunk; nothing is cached between calls.",
        ),
        (
            "Needle search + confirm p50/p95",
            format!(
                "{:.3} / {:.3} ms",
                f(&needles["search_and_confirm_latency_ms_p50"]),
                f(&needles["search_and_confirm_latency_ms_p95"])
            ),
            reference("not published"),
            "Shape only.",
        ),
    ];
    for (metric, ours, theirs, note) in rows {
        let _ = writeln!(out, "| {metric} | {ours} | {theirs} | {note} |");
    }
    if !is_loghub {
        out.push_str("\nThe reference README publishes figures only for the LogHub run, so this run has no published counterpart.\n");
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
