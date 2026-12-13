//! qzt under the conditions of `OneCompression`'s `benchmark/compaction`.
//!
//! ```text
//! cargo run --release --example onecomp-comparable -- --output-dir DIR \
//!     [--corpus PATH | --observations N --body-chars N] [--seed N] [--context-chars N]
//! ```
//!
//! See `examples/onecomp-comparable/README.md` for what is and is not comparable.

// The only copy of the reusable inputs. `crates/onecomp-conditions` and
// `tests/phase65_onecomp_conditions.rs` include the same files; they live here,
// outside that nested package, because `cargo package` never ships files from
// a nested package and qzt's published tarball must still build this example.
#[path = "conditions/corpus.rs"]
mod corpus;
mod measure;
#[path = "conditions/pyrandom.rs"]
mod pyrandom;
mod report;
#[path = "conditions/sha256.rs"]
mod sha256;

use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use qzt::IndexBuildLimits;
use serde_json::{Value, json};

use crate::corpus::Observation;
use crate::measure::Settings;

/// Reference defaults (`run_benchmark.py`).
const DEFAULT_SEED: u64 = 20_260_829;
const DEFAULT_OBSERVATIONS: usize = 48;
const DEFAULT_BODY_CHARS: usize = 8_000;
const DEFAULT_CONTEXT_CHARS: usize = 24_000;
/// The reference's sequential chunk size, in characters.
const DEFAULT_WINDOW: u64 = 1_024;
/// The CLI `memory` profile chunking.
const DEFAULT_CHUNK: usize = 256 * 1024;
const DEFAULT_MAX_CHUNK: usize = 2 * 1024 * 1024;

struct Args {
    output_dir: PathBuf,
    corpus: Option<PathBuf>,
    observations: usize,
    body_chars: usize,
    seed: u64,
    context_chars: usize,
    settings: Settings,
}

fn main() -> Result<(), Box<dyn Error>> {
    // nosemgrep: rust.lang.security.args-os.args-os -- skip(1) drops argv[0]; the rest are explicit user options.
    let args = parse_args(std::env::args_os().skip(1).collect())?;
    prepare_output_dir(&args.output_dir)?;
    let load_before = load_average();

    let (items, mode, label) = match &args.corpus {
        Some(path) => {
            let label = path
                .file_name()
                .map_or_else(|| "corpus".into(), |n| n.to_string_lossy().into_owned());
            (corpus::from_path(path, args.seed)?, "corpus", label)
        }
        None => (
            corpus::generated(args.observations, args.body_chars, args.seed),
            "generated",
            "generated".to_owned(),
        ),
    };
    eprintln!("measuring {} observations ({mode})", items.len());
    let qzt = measure::run(&items, &args.output_dir, args.settings)?;

    let result = json!({
        "benchmark": "qzt onecomp-comparable v1",
        "reference": {
            "project": "FujitsuResearch/OneCompression benchmark/compaction (formal-v1)",
            "relation": "same observation rules, seed and needles; reference code not vendored",
        },
        "corpus": corpus_json(&items, mode, &label, &args),
        "settings": args.settings.to_json(),
        "qzt": qzt,
        "environment": environment(&load_before),
    });
    fs::write(
        args.output_dir.join("result.json"),
        serde_json::to_string_pretty(&result)? + "\n",
    )?;
    fs::write(args.output_dir.join("report.md"), report::render(&result))?;
    // The containers are reproducible from the corpus; keep only the reports.
    fs::remove_file(args.output_dir.join("corpus.qzt"))?;
    fs::remove_file(args.output_dir.join("corpus.qzi"))?;
    println!("{}", serde_json::to_string_pretty(&result["qzt"])?);
    Ok(())
}

fn corpus_json(items: &[Observation], mode: &str, label: &str, args: &Args) -> Value {
    let files: Vec<Value> = items
        .iter()
        .map(|item| {
            let mut entry = json!({
                "id": item.id,
                "chars": item.body.chars().count(),
                "needle_chars": item.needle.chars().count(),
                "needle_sha256": sha256::sha256_hex(item.needle.as_bytes()),
            });
            if let Some(source) = &item.source {
                entry["bytes"] = json!(source.bytes);
                entry["sha256"] = json!(source.sha256);
                entry["lossy_decoded"] = json!(source.lossy_decoded);
            }
            entry
        })
        .collect();
    json!({
        "mode": mode,
        "label": label,
        "seed": args.seed,
        "context_chars": args.context_chars,
        "requested_observations": if args.corpus.is_some() { Value::Null } else { json!(args.observations) },
        "requested_body_chars": if args.corpus.is_some() { Value::Null } else { json!(args.body_chars) },
        "observations": items.len(),
        "total_chars": items.iter().map(|item| item.body.chars().count()).sum::<usize>(),
        "total_bytes": items.iter().map(|item| item.body.len()).sum::<usize>(),
        "corpus_sha256": corpus::corpus_sha256(items),
        "files": files,
    })
}

fn parse_args(raw: Vec<OsString>) -> Result<Args, Box<dyn Error>> {
    let mut output_dir = None;
    let mut corpus = None;
    let mut observations = DEFAULT_OBSERVATIONS;
    let mut body_chars = DEFAULT_BODY_CHARS;
    let mut seed = DEFAULT_SEED;
    let mut context_chars = DEFAULT_CONTEXT_CHARS;
    let mut settings = Settings {
        chunk_size: DEFAULT_CHUNK,
        max_chunk_size: DEFAULT_MAX_CHUNK,
        ngram: 3,
        restore_window_bytes: DEFAULT_WINDOW,
        index_limits: IndexBuildLimits::default(),
    };
    let mut iter = raw.into_iter();
    while let Some(flag) = iter.next() {
        let flag = flag.to_str().ok_or("options must be UTF-8")?.to_owned();
        let mut value = || iter.next().ok_or_else(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--output-dir" => output_dir = Some(PathBuf::from(value()?)),
            "--corpus" => corpus = Some(PathBuf::from(value()?)),
            "--observations" => observations = number(&value()?, &flag)?,
            "--body-chars" => body_chars = number(&value()?, &flag)?,
            "--seed" => seed = number(&value()?, &flag)?,
            "--context-chars" => context_chars = number(&value()?, &flag)?,
            "--chunk-size" => settings.chunk_size = number(&value()?, &flag)?,
            "--max-chunk-size" => settings.max_chunk_size = number(&value()?, &flag)?,
            "--ngram" => settings.ngram = number(&value()?, &flag)?,
            "--restore-window-bytes" => settings.restore_window_bytes = number(&value()?, &flag)?,
            "--max-granules" => settings.index_limits.max_granules = number(&value()?, &flag)?,
            "--max-distinct-keys" => {
                settings.index_limits.max_distinct_keys = number(&value()?, &flag)?;
            }
            "--max-posting-ids" => {
                settings.index_limits.max_posting_ids = number(&value()?, &flag)?;
            }
            "--max-key-bytes" => settings.index_limits.max_key_bytes = number(&value()?, &flag)?,
            "--max-encoded-bytes" => {
                settings.index_limits.max_encoded_bytes = number(&value()?, &flag)?;
            }
            other => return Err(format!("unknown option {other}").into()),
        }
    }
    if observations == 0 || body_chars == 0 || settings.restore_window_bytes == 0 {
        return Err(
            "--observations, --body-chars and --restore-window-bytes must be positive".into(),
        );
    }
    Ok(Args {
        output_dir: output_dir.ok_or("--output-dir is required")?,
        corpus,
        observations,
        body_chars,
        seed,
        context_chars,
        settings,
    })
}

fn number<T: std::str::FromStr>(value: &OsStr, flag: &str) -> Result<T, String> {
    value
        .to_str()
        .and_then(|text| text.replace('_', "").parse().ok())
        .ok_or_else(|| format!("{flag} needs a non-negative integer"))
}

/// Refuses to write into a directory that already has files, like the reference.
fn prepare_output_dir(dir: &Path) -> Result<(), Box<dyn Error>> {
    if dir.exists() && fs::read_dir(dir)?.next().is_some() {
        return Err("--output-dir must be new or empty".into());
    }
    fs::create_dir_all(dir)?;
    Ok(())
}

/// Machine facts without host names, user names or paths.
fn environment(load_before: &str) -> Value {
    json!({
        "cpu": cpu_name(),
        "logical_cpus": std::thread::available_parallelism().map_or(0, std::num::NonZero::get),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "qzt_version": env!("CARGO_PKG_VERSION"),
        "rustc": command_line("rustc", &["--version"]).unwrap_or_else(|| "unknown".into()),
        "build_profile": if cfg!(debug_assertions) { "debug (timings not representative)" } else { "release" },
        "load_average_before": load_before,
        "load_average_after": load_average(),
    })
}

fn cpu_name() -> String {
    if cfg!(target_os = "macos") {
        return command_line("sysctl", &["-n", "machdep.cpu.brand_string"])
            .unwrap_or_else(|| "unknown".into());
    }
    fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|info| {
            info.lines()
                .find(|line| line.starts_with("model name"))
                .and_then(|line| line.split_once(':'))
                .map(|(_, name)| name.trim().to_owned())
        })
        .unwrap_or_else(|| "unknown".into())
}

fn load_average() -> String {
    if cfg!(target_os = "macos") {
        return command_line("sysctl", &["-n", "vm.loadavg"]).map_or_else(
            || "unknown".into(),
            |text| {
                text.trim_matches(|c| c == '{' || c == '}' || c == ' ')
                    .to_owned()
            },
        );
    }
    fs::read_to_string("/proc/loadavg").ok().map_or_else(
        || "unknown".into(),
        |text| {
            text.split_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join(" ")
        },
    )
}

fn command_line(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
