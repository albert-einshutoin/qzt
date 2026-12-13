//! Public Document Index accessors on `QztReader` and `QztFileReader` (#354).
//!
//! Uses only the crate-root surface so the test exercises what a
//! default-features consumer sees.

use std::fs;
use std::io;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use qzt::{
    Checksum, DocumentEntry, DocumentSpan, QztError, QztFileReader, QztReader, ReadAt, VerifyLevel,
    WriterBuilder,
};

const MULTI_DOC_INPUT: &[u8] = b"first doc\nsecond\r\nthird has two\nlines\n";

fn frozen_document_index_vector() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/vectors/valid_document_index.qzt.hex");
    let hex = fs::read_to_string(&path).expect("read frozen vector");
    let clean = hex.trim();
    assert!(clean.len().is_multiple_of(2), "vector hex has even length");
    (0..clean.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).expect("vector is hex"))
        .collect()
}

fn pack_multi_document() -> Vec<u8> {
    WriterBuilder::new()
        .document_spans(vec![
            DocumentSpan::new("a/first.txt", 0, 10),
            DocumentSpan::new("b/second.txt", 10, 8),
            DocumentSpan::new("empty", 18, 0),
            DocumentSpan::new("c/third.txt", 18, 20),
        ])
        .pack(MULTI_DOC_INPUT)
        .expect("pack multi-document container")
}

fn write_temp_container(bytes: &[u8]) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().expect("temp file");
    file.write_all(bytes).expect("write container");
    file.flush().expect("flush container");
    file
}

#[test]
fn frozen_vector_documents_match_stored_entry_on_both_readers() {
    let bytes = frozen_document_index_vector();
    let file = write_temp_container(&bytes);
    let memory = QztReader::open(&bytes).expect("memory reader");
    let positioned = QztFileReader::open_path(file.path()).expect("file reader");

    let expected_checksum = Checksum::blake3(b"document one\n");
    for documents in [memory.documents(), positioned.documents()] {
        let documents = documents.expect("vector has a Document Index");
        assert_eq!(documents.len(), 1);
        let entry = &documents[0];
        assert_eq!(entry.doc_id, "doc-1");
        assert_eq!(
            (entry.logical_offset, entry.byte_length),
            (0, 13),
            "stored range"
        );
        assert_eq!((entry.first_line, entry.line_count), (0, 1), "stored lines");
        assert_eq!(
            (entry.chunk_start, entry.chunk_end),
            (0, 1),
            "stored chunks"
        );
        assert_eq!(entry.checksum, expected_checksum);
        let manifest_hex = "2ec48cafde4afeeeffcb2264d1b080d3f91b542682fd246ce57fdc926c64ece9";
        let manifest_value: Vec<u8> = (0..manifest_hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&manifest_hex[i..i + 2], 16).expect("hex"))
            .collect();
        assert_eq!(entry.checksum.algorithm, "blake3");
        assert_eq!(
            entry.checksum.value.as_slice(),
            manifest_value.as_slice(),
            "matches tests/vectors/extensions.tsv"
        );
    }
    assert_eq!(memory.document("doc-1"), memory.documents().map(|d| &d[0]));
    assert_eq!(positioned.document("doc-1"), memory.document("doc-1"));
}

#[test]
fn listed_entries_verify_against_the_container_on_both_readers() {
    let bytes = pack_multi_document();
    let file = write_temp_container(&bytes);
    let memory = QztReader::open(&bytes).expect("memory reader");
    let positioned = QztFileReader::open_path(file.path()).expect("file reader");

    let documents: Vec<DocumentEntry> = memory.documents().expect("index").to_vec();
    assert_eq!(positioned.documents(), Some(documents.as_slice()));
    let ids: Vec<&str> = documents.iter().map(|d| d.doc_id.as_str()).collect();
    assert_eq!(ids, ["a/first.txt", "b/second.txt", "empty", "c/third.txt"]);

    for entry in &documents {
        let start = usize::try_from(entry.logical_offset).expect("offset fits");
        let end = start + usize::try_from(entry.byte_length).expect("length fits");
        let original = &MULTI_DOC_INPUT[start..end];
        assert_eq!(
            entry.checksum,
            Checksum::blake3(original),
            "{}",
            entry.doc_id
        );
        assert_eq!(memory.document(&entry.doc_id), Some(entry));
        assert_eq!(positioned.document(&entry.doc_id), Some(entry));
        assert_eq!(
            memory
                .read_range_verified(entry.logical_offset, entry.byte_length, &entry.checksum)
                .expect("memory verified range"),
            original
        );
        assert_eq!(
            positioned
                .read_range_verified(entry.logical_offset, entry.byte_length, &entry.checksum)
                .expect("file verified range"),
            original
        );
        assert_eq!(
            positioned
                .read_document_verified(&entry.doc_id, &entry.checksum)
                .expect("verified document"),
            original
        );
    }

    let third = memory.document("c/third.txt").expect("third doc");
    assert_eq!((third.first_line, third.line_count), (2, 2));
}

#[test]
fn accessors_return_none_without_index_or_for_unknown_ids() {
    let plain = qzt::pack_bytes(b"no index\n", qzt::WriterOptions::default()).expect("pack");
    let memory = QztReader::open(&plain).expect("memory reader");
    let positioned =
        QztFileReader::open_read_at(&plain[..], plain.len() as u64).expect("file reader");
    assert_eq!(memory.documents(), None);
    assert_eq!(positioned.documents(), None);
    assert_eq!(memory.document("anything"), None);
    assert_eq!(positioned.document("anything"), None);

    let indexed = pack_multi_document();
    let memory = QztReader::open(&indexed).expect("memory reader");
    assert_eq!(memory.document("missing.txt"), None);
    assert_eq!(memory.document(""), None);
    assert_eq!(memory.document("A/FIRST.TXT"), None, "lookup is exact");
    let positioned =
        QztFileReader::open_read_at(&indexed[..], indexed.len() as u64).expect("file reader");
    assert_eq!(positioned.document("missing.txt"), None);
    assert_eq!(positioned.document(""), None);

    let empty_index = WriterBuilder::new()
        .document_spans(Vec::new())
        .pack(b"no documents\n")
        .expect("pack empty Document Index");
    let memory = QztReader::open(&empty_index).expect("memory reader");
    let positioned = QztFileReader::open_read_at(&empty_index[..], empty_index.len() as u64)
        .expect("file reader");
    assert_eq!(memory.documents(), Some(&[][..]), "present but empty");
    assert_eq!(positioned.documents(), Some(&[][..]), "present but empty");
    assert_eq!(memory.document("anything"), None);
    assert_eq!(positioned.document("anything"), None);
}

/// The accessors promise stored order, not `logical_offset` order: entries
/// keep the caller-supplied order even when unsorted and overlapping, and the
/// container still passes deep verification.
#[test]
fn documents_keep_stored_order_not_logical_order() {
    let bytes = WriterBuilder::new()
        .document_spans(vec![
            DocumentSpan::new("doc-two", 9, 9),
            DocumentSpan::new("doc-one", 0, 9),
            DocumentSpan::new("doc-mid", 4, 8),
        ])
        .pack(b"abcdefgh\nijklmnop\n")
        .expect("pack unsorted spans");
    let memory = QztReader::open(&bytes).expect("memory reader");
    let positioned =
        QztFileReader::open_read_at(&bytes[..], bytes.len() as u64).expect("file reader");
    memory.verify(VerifyLevel::Deep).expect("deep verify");
    positioned.verify(VerifyLevel::Deep).expect("deep verify");

    for documents in [memory.documents(), positioned.documents()] {
        let stored: Vec<(&str, u64, u64)> = documents
            .expect("index")
            .iter()
            .map(|d| (d.doc_id.as_str(), d.logical_offset, d.byte_length))
            .collect();
        assert_eq!(
            stored,
            [("doc-two", 9, 9), ("doc-one", 0, 9), ("doc-mid", 4, 8)]
        );
    }
}

/// Records the offset of every positioned read so a test can prove an
/// accessor reads nothing after open.
struct RecordingSource {
    bytes: Vec<u8>,
    offsets: Arc<Mutex<Vec<u64>>>,
}

impl ReadAt for RecordingSource {
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.offsets.lock().expect("lock").push(offset);
        let start = usize::try_from(offset).map_err(|_| io::ErrorKind::InvalidInput)?;
        let source = start
            .checked_add(buf.len())
            .and_then(|end| self.bytes.get(start..end))
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(source);
        Ok(())
    }
}

#[test]
fn accessors_read_and_decode_no_content_chunk() {
    let bytes = pack_multi_document();
    let offsets = Arc::new(Mutex::new(Vec::new()));
    let source = RecordingSource {
        bytes: bytes.clone(),
        offsets: Arc::clone(&offsets),
    };
    let positioned = QztFileReader::open_read_at(source, bytes.len() as u64).expect("file reader");
    let reads_at_open = offsets.lock().expect("lock").len();
    let ids: Vec<String> = positioned
        .documents()
        .expect("index")
        .iter()
        .map(|d| d.doc_id.clone())
        .collect();
    for id in &ids {
        assert!(positioned.document(id).is_some(), "{id}");
    }
    assert_eq!(positioned.document("missing.txt"), None);
    assert_eq!(
        offsets.lock().expect("lock").len(),
        reads_at_open,
        "documents()/document() must not read after open"
    );

    // The first read after open that `read_document` issues is the chunk
    // payload. Corrupting it must leave the in-memory accessors working,
    // because they never decode chunks, while reading the document fails.
    positioned
        .read_document("a/first.txt")
        .expect("read document");
    let chunk_offset = offsets.lock().expect("lock")[reads_at_open];
    let mut corrupted = bytes;
    corrupted[usize::try_from(chunk_offset).expect("offset fits")] ^= 0xff;
    let memory = QztReader::open(&corrupted).expect("open does not decode chunks");
    assert_eq!(
        memory.documents().map(<[DocumentEntry]>::len),
        Some(ids.len())
    );
    assert!(memory.document("a/first.txt").is_some());
    assert!(matches!(
        memory.read_document("a/first.txt"),
        Err(QztError::CompressedChunkChecksumMismatch)
    ));
}
