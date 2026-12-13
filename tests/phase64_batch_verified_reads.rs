//! Public `read_ranges_verified()` on `QztReader` and `QztFileReader` (#356).
//!
//! Uses only the crate-root surface so the test exercises what a
//! default-features consumer sees.

use std::io::Write;

use qzt::{
    Checksum, ChunkerOptions, QztError, QztFileReader, QztReader, VerifiedRange, WriterOptions,
    pack_bytes,
};

const INPUT: &[u8] = b"alpha\nbravo\ncharlie\ndelta\necho\nfoxtrot\ngolf\nhotel\nindia\njuliet\n";

fn container() -> Vec<u8> {
    let options = WriterOptions {
        chunker: ChunkerOptions {
            target_chunk_size: 9,
            max_chunk_size: 9,
        },
        ..WriterOptions::default()
    };
    pack_bytes(INPUT, options).expect("pack")
}

fn range(offset: u64, length: u64) -> VerifiedRange {
    let start = usize::try_from(offset).expect("offset");
    let end = start + usize::try_from(length).expect("length");
    VerifiedRange::new(offset, length, Checksum::blake3(&INPUT[start..end]))
}

/// Unsorted, overlapping, duplicated, touching, cross-chunk and zero-length.
fn mixed_ranges() -> Vec<VerifiedRange> {
    vec![
        range(40, 12),
        range(2, 5),
        range(4, 10),
        range(2, 5),
        range(14, 6),
        range(20, 0),
        range(0, INPUT.len() as u64),
        range(58, 5),
    ]
}

fn expected_outputs(ranges: &[VerifiedRange]) -> Vec<Vec<u8>> {
    let reader_bytes = container();
    let reader = QztReader::open(&reader_bytes).expect("open");
    ranges
        .iter()
        .map(|r| {
            reader
                .read_range_verified(r.offset, r.length, &r.checksum)
                .expect("single verified read")
        })
        .collect()
}

#[test]
fn batch_output_equals_per_range_reads_on_every_reader() {
    let bytes = container();
    let ranges = mixed_ranges();
    let expected = expected_outputs(&ranges);
    let mut file = tempfile::NamedTempFile::new().expect("temp file");
    file.write_all(&bytes).expect("write container");
    file.flush().expect("flush container");

    let in_memory = QztReader::open(&bytes)
        .expect("open in-memory")
        .read_ranges_verified(&ranges)
        .expect("in-memory batch");
    let read_at = QztFileReader::open_read_at(bytes.as_slice(), bytes.len() as u64)
        .expect("open read_at")
        .read_ranges_verified(&ranges)
        .expect("read_at batch");
    let from_path = QztFileReader::open_path(file.path())
        .expect("open path")
        .read_ranges_verified(&ranges)
        .expect("path batch");

    assert_eq!(in_memory, expected);
    assert_eq!(read_at, expected);
    assert_eq!(from_path, expected);
}

#[test]
fn empty_batch_returns_no_outputs() {
    let bytes = container();
    let reader = QztReader::open(&bytes).expect("open");

    assert!(
        reader
            .read_ranges_verified(&[])
            .expect("empty batch")
            .is_empty()
    );
}

#[test]
fn checksum_mismatch_fails_the_whole_batch() {
    let bytes = container();
    let mut ranges = mixed_ranges();
    ranges[2].checksum = Checksum::blake3(b"not the restored bytes");

    let in_memory = QztReader::open(&bytes)
        .expect("open")
        .read_ranges_verified(&ranges);
    let read_at = QztFileReader::open_read_at(bytes.as_slice(), bytes.len() as u64)
        .expect("open read_at")
        .read_ranges_verified(&ranges);

    assert_eq!(in_memory, Err(QztError::VerifiedChecksumMismatch));
    assert_eq!(read_at, Err(QztError::VerifiedChecksumMismatch));
}

#[test]
fn invalid_ranges_and_algorithms_fail_the_whole_batch() {
    let bytes = container();
    let reader = QztReader::open(&bytes).expect("open");
    let size = INPUT.len() as u64;
    let mut wrong_algorithm = range(0, 4);
    wrong_algorithm.checksum.algorithm = "sha256".to_owned();

    let cases = [
        (range(size - 1, 1), None),
        (
            VerifiedRange::new(size, 1, Checksum::blake3(b"")),
            Some(QztError::LogicalRangeOutOfBounds),
        ),
        (
            VerifiedRange::new(u64::MAX, 1, Checksum::blake3(b"")),
            Some(QztError::LogicalRangeOutOfBounds),
        ),
        (wrong_algorithm, Some(QztError::ContainerCorrupt)),
    ];
    for (extra, expected_error) in cases {
        let mut ranges = mixed_ranges();
        ranges.push(extra);
        let result = reader.read_ranges_verified(&ranges);
        match expected_error {
            None => assert_eq!(result.expect("valid batch").len(), ranges.len()),
            Some(error) => assert_eq!(result, Err(error)),
        }
    }
}
