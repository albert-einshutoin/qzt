//! qzt measurements at the reference benchmark's boundaries.
//!
//! Each observation becomes one Document Index entry in one file-backed QZT
//! container, and needles are found through a file-backed QZI n-gram sidecar.
//! Wall-clock timings are single-process, in-process, and single-threaded.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::time::Instant;

use qzt::{
    ChunkerOptions, DocumentSpan, IndexBuildLimits, QziFileSidecar, QztFileReader, ReadAt,
    SearchOptions, SidecarBuildOptions, SidecarIndexKind, VerifyLevel, WriterBuilder,
    WriterOptions, build_search_sidecar_from_file_with_options,
};
use serde_json::{Value, json};

use qzt_onecomp_conditions::corpus::Observation;
use qzt_onecomp_conditions::sha256::sha256_hex;

type BoxResult<T> = Result<T, Box<dyn Error>>;

#[derive(Clone, Copy)]
pub struct Settings {
    pub chunk_size: usize,
    pub max_chunk_size: usize,
    pub ngram: usize,
    pub restore_window_bytes: u64,
    pub index_limits: IndexBuildLimits,
}

impl Settings {
    pub fn to_json(self) -> Value {
        json!({
            "writer_profile": "memory",
            "target_chunk_size_bytes": self.chunk_size,
            "max_chunk_size_bytes": self.max_chunk_size,
            "zstd_level": 0,
            "qzi_index": format!("ngram n={}", self.ngram),
            "restore_window_bytes": self.restore_window_bytes,
            "index_build_limits": {
                "max_granules": self.index_limits.max_granules,
                "max_distinct_keys": self.index_limits.max_distinct_keys,
                "max_posting_ids": self.index_limits.max_posting_ids,
                "max_key_bytes": self.index_limits.max_key_bytes,
                "max_encoded_bytes": self.index_limits.max_encoded_bytes,
                "library_default": self.index_limits == IndexBuildLimits::default(),
            },
            "search_options": "SearchOptions::default()",
        })
    }
}

pub fn run(items: &[Observation], out_dir: &Path, settings: Settings) -> BoxResult<Value> {
    let (input, spans) = concatenate(items);
    let builder = || {
        WriterBuilder::new()
            .profile("memory")
            .options(WriterOptions {
                chunker: ChunkerOptions {
                    target_chunk_size: settings.chunk_size,
                    max_chunk_size: settings.max_chunk_size,
                },
                zstd_level: 0,
            })
            .document_spans(spans.clone())
    };

    let started = Instant::now();
    let container = builder().pack(&input)?;
    let pack_ms = ms(started);
    let deterministic_rebuild = builder().pack(&input)? == container;
    let qzt_path = out_dir.join("corpus.qzt");
    let started = Instant::now();
    fs::write(&qzt_path, &container)?;
    let write_ms = ms(started);

    let started = Instant::now();
    let reader = QztFileReader::open_path(&qzt_path)?;
    let open_ms = ms(started);

    let sidecar_options = SidecarBuildOptions {
        limits: settings.index_limits,
        ..SidecarBuildOptions::default()
    };
    let kind = SidecarIndexKind::Ngram { n: settings.ngram };
    let started = Instant::now();
    let sidecar_bytes =
        build_search_sidecar_from_file_with_options(&reader, kind, sidecar_options)?;
    let qzi_build_ms = ms(started);
    let qzi_path = out_dir.join("corpus.qzi");
    fs::write(&qzi_path, &sidecar_bytes)?;
    let started = Instant::now();
    let sidecar = QziFileSidecar::open_path(&qzi_path, &reader)?;
    let qzi_open_ms = ms(started);

    let started = Instant::now();
    let exported = reader.export_all()?;
    let full_export_ms = ms(started);
    let started = Instant::now();
    let verify = reader.verify(VerifyLevel::Deep)?;
    let deep_verify_ms = ms(started);

    let original_bytes = input.len() as f64;
    let documents = documents(&reader, items)?;
    let needles = needles(&reader, &sidecar, items)?;
    Ok(json!({
        "original_bytes": input.len(),
        "qzt_bytes": container.len(),
        "qzi_bytes": sidecar_bytes.len(),
        "chunk_count": reader.info().chunk_count,
        "line_count": reader.info().line_count,
        "storage_ratio": container.len() as f64 / original_bytes,
        "storage_ratio_with_qzi": (container.len() + sidecar_bytes.len()) as f64 / original_bytes,
        "deterministic_rebuild": deterministic_rebuild,
        "pack_ms": pack_ms,
        "write_ms": write_ms,
        "qzi_build_ms": qzi_build_ms,
        "build_total_ms": pack_ms + qzi_build_ms,
        "cold_open_ms": open_ms,
        "qzi_open_ms": qzi_open_ms,
        "full_export_ms": full_export_ms,
        "full_export_exact": exported == input,
        "full_export_sha256_match": sha256_hex(&exported) == sha256_hex(&input),
        "deep_verify_ms": deep_verify_ms,
        "deep_verify_original_checksum": verify.original_checksum_verified,
        "documents": documents,
        "sequential_window_restore": sequential_windows(&reader, &spans[0], &input, settings)?,
        "needles": needles,
    }))
}

fn concatenate(items: &[Observation]) -> (Vec<u8>, Vec<DocumentSpan>) {
    let mut input = Vec::new();
    let mut spans = Vec::with_capacity(items.len());
    for item in items {
        let offset = input.len() as u64;
        input.extend_from_slice(item.body.as_bytes());
        spans.push(DocumentSpan::new(
            item.id.clone(),
            offset,
            item.body.len() as u64,
        ));
    }
    (input, spans)
}

/// Catalog discovery plus per-document restore with qzt's BLAKE3 document
/// checksum and the ingest-time SHA-256.
fn documents<R: ReadAt>(reader: &QztFileReader<R>, items: &[Observation]) -> BoxResult<Value> {
    let index = reader
        .skeleton_details()
        .document_index
        .as_ref()
        .ok_or("container has no Document Index")?;
    let listed: std::collections::HashSet<&str> = index
        .documents
        .iter()
        .map(|doc| doc.doc_id.as_str())
        .collect();
    let catalog_hits = items
        .iter()
        .filter(|item| listed.contains(item.id.as_str()))
        .count();

    let mut latencies = Vec::with_capacity(items.len());
    let (mut exact, mut checksum_exact, mut needle_present) = (0, 0, 0);
    for (item, entry) in items.iter().zip(&index.documents) {
        let started = Instant::now();
        let restored = reader.read_document_verified(&item.id, &entry.checksum)?;
        latencies.push(ms(started));
        exact += usize::from(restored == item.body.as_bytes());
        checksum_exact += usize::from(sha256_hex(&restored) == sha256_hex(item.body.as_bytes()));
        needle_present += usize::from(contains(&restored, item.needle.as_bytes()));
    }
    let count = items.len() as f64;
    Ok(json!({
        "catalog_completeness_rate": catalog_hits as f64 / count,
        "exact_reconstruction_rate": exact as f64 / count,
        "checksum_verification_rate": checksum_exact as f64 / count,
        "needle_in_restored_document_rate": needle_present as f64 / count,
        "restore_latency_ms_p50": percentile(&latencies, 0.5),
        "restore_latency_ms_p95": percentile(&latencies, 0.95),
    }))
}

/// Restores the first observation as consecutive fixed-size byte ranges.
fn sequential_windows<R: ReadAt>(
    reader: &QztFileReader<R>,
    span: &DocumentSpan,
    input: &[u8],
    settings: Settings,
) -> BoxResult<Value> {
    let window = settings.restore_window_bytes;
    let mut latencies = Vec::new();
    let mut restored = Vec::with_capacity(usize::try_from(span.byte_length)?);
    let (mut decoded_bytes, mut decoded_chunks) = (0_u64, 0_u64);
    let started_all = Instant::now();
    let mut offset = span.logical_offset;
    let end = span.logical_offset + span.byte_length;
    while offset < end {
        let length = window.min(end - offset);
        let started = Instant::now();
        let report = reader.read_range_with_metrics(offset, length)?;
        latencies.push(ms(started));
        decoded_bytes += report.metrics.decoded_bytes;
        decoded_chunks += report.metrics.decoded_chunks;
        restored.extend_from_slice(&report.bytes);
        offset += length;
    }
    let total_ms = ms(started_all);
    let start = usize::try_from(span.logical_offset)?;
    let expected = &input[start..start + usize::try_from(span.byte_length)?];
    Ok(json!({
        "document": span.doc_id,
        "windows": latencies.len(),
        "exact": restored == expected,
        "window_latency_ms_p50": percentile(&latencies, 0.5),
        "window_latency_ms_p95": percentile(&latencies, 0.95),
        "total_ms": total_ms,
        "decoded_chunks": decoded_chunks,
        "decoded_bytes": decoded_bytes,
    }))
}

/// Finds every needle through the QZI sidecar, requires a verified hit inside
/// its own observation, and confirms the hit bytes with a range restore.
fn needles<R: ReadAt, S: ReadAt>(
    reader: &QztFileReader<R>,
    sidecar: &QziFileSidecar<S>,
    items: &[Observation],
) -> BoxResult<Value> {
    let index = reader
        .skeleton_details()
        .document_index
        .as_ref()
        .ok_or("no Document Index")?;
    let mut latencies = Vec::with_capacity(items.len());
    let mut recalled = 0;
    let mut failures = Vec::new();
    let mut last_exact = false;
    for (item, entry) in items.iter().zip(&index.documents) {
        let (start, end) = (
            entry.logical_offset,
            entry.logical_offset + entry.byte_length,
        );
        let started = Instant::now();
        let outcome = sidecar.search(reader, &item.needle, SearchOptions::default());
        let found = match outcome {
            Ok(report) => report.hits.iter().find_map(|hit| {
                let inside =
                    hit.logical_offset >= start && hit.logical_offset + hit.byte_length <= end;
                inside.then_some((hit.logical_offset, hit.byte_length))
            }),
            Err(error) => {
                failures.push(json!({ "document": item.id, "error": error.to_string() }));
                None
            }
        };
        let exact = match found {
            Some((offset, length)) => reader.read_range(offset, length)? == item.needle.as_bytes(),
            None => false,
        };
        latencies.push(ms(started));
        recalled += usize::from(exact);
        last_exact = exact;
        if !exact && failures.len() < 16 && found.is_none() {
            failures.push(json!({ "document": item.id, "error": "no verified hit in document" }));
        }
    }
    Ok(json!({
        "indexed_needle_recall_rate": recalled as f64 / items.len() as f64,
        "last_needle_indexed_exact": last_exact,
        "search_and_confirm_latency_ms_p50": percentile(&latencies, 0.5),
        "search_and_confirm_latency_ms_p95": percentile(&latencies, 0.95),
        "failures": failures,
    }))
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

/// Nearest-rank percentile with the reference benchmark's rounding.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn percentile(values: &[f64], fraction: f64) -> f64 {
    let mut ordered = values.to_vec();
    ordered.sort_by(f64::total_cmp);
    if ordered.is_empty() {
        return 0.0;
    }
    let last = ordered.len() - 1;
    let rank = ((last as f64) * fraction).round() as usize;
    ordered[rank.min(last)]
}
