//! Line-boundary contract shared by the Reader, the Dense Line Index and the
//! streaming writer.
//!
//! Expected values come from hand-written line lists, not from the code under
//! test. Over the whole stream a line starts at byte 0 of a non-empty input
//! and after every LF that is not the last byte; CR alone ends no line. A
//! chunk's local line starts are the stream starts inside its byte range.

use std::io::Cursor;

use super::{read_lines_from_entries, verify_deep_entries};
use crate::chunk_table::{ChunkEntry, STARTS_WITH_LINE_CONTINUATION};
use crate::chunker::ChunkerOptions;
use crate::dense_line_index::{DenseLineIndex, line_start_offsets};
use crate::error::QztError;
use crate::schema::Checksum;
use crate::skeleton::{SkeletonDetails, open_skeleton_details};
use crate::writer::{QztFileWriter, WriterBuilder, WriterOptions};

struct Case {
    name: &'static str,
    chunks: &'static [&'static [u8]],
    lines: &'static [&'static [u8]],
    newline_mode: &'static str,
}

const CASES: &[Case] = &[
    Case { name: "empty", chunks: &[], lines: &[], newline_mode: "none" },
    Case { name: "one byte", chunks: &[b"a"], lines: &[b"a"], newline_mode: "none" },
    Case { name: "no newline", chunks: &[b"abc"], lines: &[b"abc"], newline_mode: "none" },
    Case { name: "only LF", chunks: &[b"\n"], lines: &[b"\n"], newline_mode: "lf" },
    Case { name: "trailing LF", chunks: &[b"a\n"], lines: &[b"a\n"], newline_mode: "lf" },
    Case {
        name: "LF with empty line, no trailing LF",
        chunks: &[b"a\n\nb"],
        lines: &[b"a\n", b"\n", b"b"],
        newline_mode: "lf",
    },
    Case {
        name: "CRLF",
        chunks: &[b"a\r\nb\r\n"],
        lines: &[b"a\r\n", b"b\r\n"],
        newline_mode: "crlf",
    },
    Case { name: "lone CR", chunks: &[b"a\rb"], lines: &[b"a\rb"], newline_mode: "none" },
    Case {
        name: "mixed LF and CRLF",
        chunks: &[b"a\nb\r\n"],
        lines: &[b"a\n", b"b\r\n"],
        newline_mode: "mixed",
    },
    Case {
        name: "chunk ends with LF",
        chunks: &[b"a\n", b"b\n"],
        lines: &[b"a\n", b"b\n"],
        newline_mode: "lf",
    },
    Case {
        name: "LF-only chunks",
        chunks: &[b"\n", b"\n"],
        lines: &[b"\n", b"\n"],
        newline_mode: "lf",
    },
    Case {
        name: "continuation",
        chunks: &[b"ab", b"c\nd", b"e"],
        lines: &[b"abc\n", b"de"],
        newline_mode: "lf",
    },
    Case {
        name: "CRLF split across chunks",
        chunks: &[b"a\r", b"\nb"],
        lines: &[b"a\r\n", b"b"],
        newline_mode: "crlf",
    },
];

/// Stream line starts derived from the hand-written lines.
fn stream_starts(lines: &[&[u8]]) -> Vec<u64> {
    let mut starts = Vec::new();
    let mut offset = 0_u64;
    for line in lines {
        starts.push(offset);
        offset += line.len() as u64;
    }
    starts
}

/// Local starts, flags and first line of the chunk `[start, end)` of `input`.
fn chunk_contract(input: &[u8], starts: &[u64], start: u64, end: u64) -> (Vec<u64>, u32, u64) {
    let local = starts
        .iter()
        .filter(|offset| (start..end).contains(*offset))
        .map(|offset| offset - start)
        .collect();
    let previous = start.checked_sub(1).map(|index| input[usize::try_from(index).expect("small fixture")]);
    let flags = match previous {
        Some(byte) if byte != b'\n' => STARTS_WITH_LINE_CONTINUATION,
        _ => 0,
    };
    let first_line = starts.iter().filter(|offset| **offset < start).count() as u64;
    (local, flags, first_line)
}

fn input_of(case: &Case) -> Vec<u8> {
    let input = case.chunks.concat();
    assert_eq!(input, case.lines.concat(), "{}: chunks and lines differ", case.name);
    input
}

fn expected_entries(case: &Case) -> Vec<(ChunkEntry, Vec<u64>)> {
    let input = input_of(case);
    let starts = stream_starts(case.lines);
    let mut offset = 0_u64;
    let mut entries = Vec::new();
    for (index, chunk) in case.chunks.iter().enumerate() {
        let end = offset + chunk.len() as u64;
        let (local, flags, first_line) = chunk_contract(&input, &starts, offset, end);
        let entry = ChunkEntry {
            chunk_id: index as u64,
            physical_offset: 0,
            compressed_size: 1,
            logical_offset: offset,
            uncompressed_size: chunk.len() as u64,
            first_line,
            line_count: local.len() as u64,
            dictionary_id: 0,
            flags,
            compressed_checksum_blake3: [0; 32],
            uncompressed_checksum_blake3: Checksum::blake3(chunk).value,
        };
        entries.push((entry, local));
        offset = end;
    }
    entries
}

/// Skeleton details whose chunk table is exactly `case.chunks`. Chunk bytes
/// are served by `decoder`, so the split need not match the writer's chunker.
fn details_for(case: &Case, dense: bool) -> SkeletonDetails {
    let input = input_of(case);
    let container = WriterBuilder::new().pack(&input).expect("pack base container");
    let mut details = open_skeleton_details(&container).expect("open base container");
    let entries: Vec<ChunkEntry> =
        expected_entries(case).into_iter().map(|(entry, _)| entry).collect();
    details.summary.chunk_count = entries.len() as u64;
    details.summary.line_count = case.lines.len() as u64;
    details.metadata.line_count = case.lines.len() as u64;
    details.metadata.newline_mode = case.newline_mode.to_owned();
    details.dense_line_index = dense.then(|| {
        DenseLineIndex::from_original_bytes(&input, &entries).expect("build dense index")
    });
    details.chunk_entries = entries;
    details
}

fn decoder(case: &Case) -> impl FnMut(&ChunkEntry) -> crate::error::Result<Vec<u8>> + '_ {
    move |entry| {
        Ok(case.chunks[usize::try_from(entry.chunk_id).expect("chunk id")].to_vec())
    }
}

#[test]
fn dense_line_offsets_follow_the_stream_contract() {
    for case in CASES {
        let input = input_of(case);
        let expected = expected_entries(case);
        for ((entry, local), chunk) in expected.iter().zip(case.chunks) {
            assert_eq!(
                line_start_offsets(chunk, entry.flags).as_deref(),
                Ok(local.as_slice()),
                "{}: chunk {}",
                case.name,
                entry.chunk_id
            );
        }

        let entries: Vec<ChunkEntry> = expected.iter().map(|(entry, _)| entry.clone()).collect();
        let dense = DenseLineIndex::from_original_bytes(&input, &entries).expect(case.name);
        for (index, ((_, local), chunk)) in expected.iter().zip(case.chunks).enumerate() {
            assert_eq!(dense.entries[index].line_start_offsets, *local, "{}", case.name);
            assert_eq!(dense.verify_chunk(index, chunk, entries[index].flags), Ok(()));
        }
    }
}

#[test]
fn dense_line_index_rejects_line_count_and_offset_mismatches() {
    for case in CASES {
        let input = input_of(case);
        let entries: Vec<ChunkEntry> =
            expected_entries(case).into_iter().map(|(entry, _)| entry).collect();
        for index in 0..entries.len() {
            let mut deltas = vec![1_i64];
            if entries[index].line_count > 0 {
                deltas.push(-1);
            }
            for delta in deltas {
                let mut tampered = entries.clone();
                tampered[index].line_count = tampered[index].line_count.wrapping_add_signed(delta);
                assert_eq!(
                    DenseLineIndex::from_original_bytes(&input, &tampered),
                    Err(QztError::ChunkTableInvalid),
                    "{}: chunk {index} delta {delta}",
                    case.name
                );
            }

            let dense = DenseLineIndex::from_original_bytes(&input, &entries).expect(case.name);
            let chunk = case.chunks[index];
            let flags = entries[index].flags;
            let mut extra = dense.clone();
            extra.entries[index].line_start_offsets.push(chunk.len() as u64);
            assert_eq!(extra.verify_chunk(index, chunk, flags), Err(QztError::ChunkTableInvalid));
            if !dense.entries[index].line_start_offsets.is_empty() {
                let mut missing = dense.clone();
                missing.entries[index].line_start_offsets.pop();
                assert_eq!(
                    missing.verify_chunk(index, chunk, flags),
                    Err(QztError::ChunkTableInvalid),
                    "{}: chunk {index}",
                    case.name
                );
            }
            assert_eq!(
                dense.verify_chunk(entries.len(), chunk, flags),
                Err(QztError::ChunkTableInvalid)
            );
        }
    }
}

#[test]
fn reader_lines_and_deep_verify_follow_the_stream_contract() {
    for case in CASES {
        for dense in [false, true] {
            let details = details_for(case, dense);
            let label = format!("{} (dense: {dense})", case.name);
            for (index, line) in case.lines.iter().enumerate() {
                assert_eq!(
                    read_lines_from_entries(&details, index as u64, index as u64, decoder(case)).as_deref(),
                    Ok(*line),
                    "{label}: line {index}"
                );
            }
            assert_eq!(
                read_lines_from_entries(&details, case.lines.len() as u64, case.lines.len() as u64, decoder(case)),
                Err(QztError::LineOutOfRange),
                "{label}"
            );

            let report = verify_deep_entries(&details, decoder(case)).expect(&label);
            assert_eq!(report.decoded_bytes, input_of(case).len() as u64, "{label}");
        }
    }
}

#[test]
fn deep_verify_rejects_chunk_and_container_line_count_mismatches() {
    for case in CASES {
        for dense in [false, true] {
            let details = details_for(case, dense);
            let label = format!("{} (dense: {dense})", case.name);
            for index in 0..details.chunk_entries.len() {
                let mut deltas = vec![1_i64];
                if details.chunk_entries[index].line_count > 0 {
                    deltas.push(-1);
                }
                for delta in deltas {
                    let mut tampered = details.clone();
                    let entry = &mut tampered.chunk_entries[index];
                    entry.line_count = entry.line_count.wrapping_add_signed(delta);
                    assert_eq!(
                        verify_deep_entries(&tampered, decoder(case)).map(|_| ()),
                        Err(QztError::ChunkTableInvalid),
                        "{label}: chunk {index} delta {delta}"
                    );
                }
            }

            let mut tampered = details.clone();
            tampered.metadata.line_count += 1;
            assert_eq!(
                verify_deep_entries(&tampered, decoder(case)).map(|_| ()),
                Err(QztError::ContainerCorrupt),
                "{label}"
            );

            let mut tampered = details.clone();
            tampered.metadata.newline_mode =
                if case.newline_mode == "none" { "lf" } else { "none" }.to_owned();
            assert_eq!(
                verify_deep_entries(&tampered, decoder(case)).map(|_| ()),
                Err(QztError::NewlineModeMismatch),
                "{label}"
            );
        }
    }
}

#[test]
fn streaming_writer_line_counts_follow_the_stream_contract() {
    for case in CASES {
        let input = input_of(case);
        let starts = stream_starts(case.lines);
        for max_chunk_size in [2, 3, 64] {
            let options = WriterOptions {
                chunker: ChunkerOptions { target_chunk_size: max_chunk_size, max_chunk_size },
                ..WriterOptions::default()
            };
            let label = format!("{} (max chunk {max_chunk_size})", case.name);
            let mut writer =
                QztFileWriter::new(Cursor::new(Vec::new()), options).expect(&label);
            for chunk in case.chunks {
                writer.push(chunk).expect(&label);
            }
            writer.finish().expect(&label);
            let container = writer.into_inner().into_inner();
            let details = open_skeleton_details(&container).expect(&label);

            assert_eq!(details.metadata.line_count, starts.len() as u64, "{label}");
            assert_eq!(details.metadata.newline_mode, case.newline_mode, "{label}");
            for entry in &details.chunk_entries {
                let end = entry.logical_offset + entry.uncompressed_size;
                let (local, flags, first_line) =
                    chunk_contract(&input, &starts, entry.logical_offset, end);
                assert_eq!(
                    (entry.line_count, entry.flags, entry.first_line),
                    (local.len() as u64, flags, first_line),
                    "{label}: chunk {}",
                    entry.chunk_id
                );
            }
        }
    }
}
