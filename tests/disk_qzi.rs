use qzt::{
    DiskQzi, QziFileSidecar, QztError, QztFileReader, SearchError, SidecarIndexKind,
    build_disk_qzi, build_search_sidecar, pack_bytes, pack_bytes_with_container_id,
};
use std::fs;
use support::{CountingReadAt, writer_options};
mod support;

// A single build needs 129 file descriptors. Share the process's descriptor
// budget even when the test harness runs multiple cases at a limit of 256.
fn build_serially(
    reader: &QztFileReader<impl qzt::ReadAt>,
    path: &std::path::Path,
) -> Result<qzt::DiskQziStats, SearchError> {
    static BUILD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = BUILD.lock().unwrap();
    build_disk_qzi(reader, path)
}

fn counted(input: &[u8]) -> QztFileReader<CountingReadAt> {
    let bytes = pack_bytes_with_container_id(input, [7; 16], writer_options(8192, 8192)).unwrap();
    let len = bytes.len() as u64;
    QztFileReader::open_read_at(CountingReadAt::new(bytes), len).unwrap()
}

#[test]
fn boundary_postings_and_windows_need_no_source_io() {
    let mut text = "a".repeat(65535);
    text.push_str("😀水\nxyz");
    text.push_str(&"b".repeat(65536));
    // These two scalars share three leading bytes. Only one is a match.
    text.push_str("😁水\nxyz😀水\nxyzaaaaa");
    let raw = pack_bytes(text.as_bytes(), writer_options(8192, 8192)).unwrap();
    let body = CountingReadAt::new(raw);
    let reader = QztFileReader::open_read_at(body.clone(), body.bytes.len() as u64).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.qzi");
    let stats = build_serially(&reader, &path).unwrap();
    let source = CountingReadAt::new(fs::read(&path).unwrap());
    body.reads.lock().unwrap().clear();
    let index = DiskQzi::open_read_at(source.clone(), stats.index_bytes, &reader).unwrap();
    let open_reads = source
        .reads
        .lock()
        .unwrap()
        .drain(..)
        .map(|(_, n)| n)
        .sum::<u64>();
    assert!(open_reads < stats.index_bytes);
    assert_eq!(index.postings("😀水\n").unwrap().block_ids, [0, 2]);
    assert_eq!(source.reads.lock().unwrap().len(), 1);
    assert_eq!(index.postings("水\nx").unwrap().block_ids, [1, 2]);
    let ranges = index.candidates("😀水\nxyz").unwrap();
    assert_eq!(ranges.len(), 2);
    assert_eq!(ranges[0].logical_offset, 0);
    assert_eq!(ranges[0].byte_length, 65536 + 10);
    assert_eq!(
        ranges[1].logical_offset + ranges[1].byte_length,
        text.len() as u64
    );
    assert_eq!(
        index.candidates("absent").unwrap(),
        [] as [qzt::UnverifiedRange; 0]
    );
    assert!(index.postings("ab").is_err());
    assert!(index.postings("abcd").is_err());
    assert!(index.candidates("xy").is_err());
    assert!(matches!(
        index.candidates(&"a".repeat(257)),
        Err(SearchError::Limit { .. })
    ));
    assert!(
        index
            .visit_matches(&reader, "aaa", 0, |_| panic!())
            .is_err()
    );
    assert!(body.reads.lock().unwrap().is_empty());
    for q in [
        "aaaa",
        "😀水\nxyz",
        "😁水\nxyz",
        "水\nxyz",
        "bbb",
        "\nxy",
        "absent",
        "aaabbb",
    ] {
        let mut offsets = Vec::new();
        let decoded = index
            .visit_matches(&reader, q, text.len() as u64, |hit| {
                assert_eq!(hit.source, "verified_original_bytes");
                offsets.push(hit.logical_offset);
            })
            .unwrap();
        let expected = text
            .as_bytes()
            .windows(q.len())
            .enumerate()
            .filter_map(|(i, w)| (w == q.as_bytes()).then_some(i as u64))
            .collect::<Vec<_>>();
        assert_eq!(offsets, expected);
        assert!(decoded <= text.len() as u64);
    }
    assert!(!body.reads.lock().unwrap().is_empty());
}

#[test]
fn ascii_batches_keep_trigrams_across_utf8_and_chunk_transitions() {
    let mut text = vec![b'.'; 65536 + 1024];
    // Each marker needs distinct trigrams. Another occurrence in the
    // same block could otherwise mask a missing posting during verification.
    let starts = [249, 1021, 8183, 65260, 65534, 65536 + 255];
    let markers = starts
        .into_iter()
        .zip('A'..='F')
        .map(|(start, tag)| {
            let run: String = ('a'..='q').flat_map(|c| [tag, c]).collect();
            let marker = format!("水{run}😀{tag}Y");
            text[start..start + marker.len()].copy_from_slice(marker.as_bytes());
            (start, marker)
        })
        .collect::<Vec<_>>();
    let reader = counted(&text);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixed.qzi");
    build_serially(&reader, &path).unwrap();
    let index = DiskQzi::open_path(path, &reader).unwrap();
    for (start, marker) in markers {
        let mut hits = Vec::new();
        index
            .visit_matches(&reader, &marker, u64::MAX, |h| hits.push(h.logical_offset))
            .unwrap();
        assert_eq!(hits, [start as u64]);
    }
}

#[test]
fn repeated_and_colliding_keys_preserve_postings_and_edge_flags() {
    // "biu" and three NULs both map to bucket zero. Eviction must not
    // create a second posting, and a hit at the end must retain LATE.
    let mut text = vec![0; 2 * 65536];
    text[512..515].copy_from_slice(b"biu");
    text[65536..65539].copy_from_slice(b"XYZ");
    let reader = counted(&text);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("collisions.qzi");
    build_serially(&reader, &path).unwrap();
    let index = DiskQzi::open_path(&path, &reader).unwrap();
    assert_eq!(index.postings("biu").unwrap().block_ids, [0]);
    assert_eq!(index.postings("\0\0\0").unwrap().block_ids, [0, 1]);
    let mut hits = Vec::new();
    index
        .visit_matches(&reader, "\0\0\0XYZ", u64::MAX, |h| {
            hits.push(h.logical_offset);
        })
        .unwrap();
    assert_eq!(hits, [65533]);
}

#[test]
fn large_vocabulary_and_partial_reads() {
    let mut text = String::new();
    for c in (0x10000..0x26000).filter_map(char::from_u32) {
        text.extend(['a', c, 'b']);
    }
    let reader = counted(text.as_bytes());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.qzi");
    let stats = build_serially(&reader, &path).unwrap();
    assert!(stats.terms > 262_144);
    assert_eq!(stats.postings, stats.terms);
    let data = CountingReadAt::new(fs::read(&path).unwrap());
    let disk = DiskQzi::open_read_at(data.clone(), stats.index_bytes, &reader).unwrap();
    let query = &text[0..6];
    assert_eq!(disk.postings(query).unwrap().block_ids, [0]);
    assert!(
        data.reads
            .lock()
            .unwrap()
            .iter()
            .map(|(_, n)| *n)
            .sum::<u64>()
            < stats.index_bytes / 2
    );
    let mut hits = vec![];
    disk.visit_matches(&reader, query, u64::MAX, |hit| {
        hits.push(hit.logical_offset);
    })
    .unwrap();
    assert_eq!(hits, [0]);
}

#[test]
fn corruption_binding_and_legacy_separation() {
    let reader = counted(b"abc");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("disk.qzi");
    let stats = build_serially(&reader, &path).unwrap();
    let bytes = fs::read(&path).unwrap();
    let len = stats.index_bytes;
    assert_eq!(bytes.len() as u64, len);
    assert!(build_serially(&reader, &path).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(QziFileSidecar::open_read_at(bytes.clone(), len, &reader).is_err());
    let raw = pack_bytes(b"abc", writer_options(16, 16)).unwrap();
    let old = build_search_sidecar(&raw, SidecarIndexKind::Ngram { n: 3 }).unwrap();
    assert!(matches!(
        DiskQzi::open_read_at(old.as_slice(), old.len() as u64, &reader),
        Err(SearchError::Sidecar(QztError::UnsupportedVersion))
    ));
    assert!(DiskQzi::open_read_at(bytes.as_slice(), len - 1, &reader).is_err());
    assert!(DiskQzi::open_read_at(bytes.as_slice(), len + 1, &reader).is_err());
    let other = counted(b"abd");
    assert!(matches!(
        DiskQzi::open_path(&path, &other),
        Err(SearchError::SidecarMismatch(_))
    ));
    let disk = DiskQzi::open_path(&path, &reader).unwrap();
    assert!(matches!(
        disk.visit_matches(&other, "abc", 100, |_| panic!()),
        Err(SearchError::SidecarMismatch(_))
    ));
    let mut bad = bytes.clone();
    bad[72] ^= 1;
    assert!(DiskQzi::open_read_at(bad, len, &reader).is_err());
    // Recompute both integrity layers to exercise structural checks even
    // when the producer controls the digests. There is just one posting.
    let header = bytes.len() - 13;
    let mut forged = bytes.clone();
    let pos = (64..header - 32)
        .step_by(40)
        .find(|i| forged[*i..*i + 8] == len.to_le_bytes())
        .unwrap();
    *forged.last_mut().unwrap() = 4; // block 1 does not exist
    let digest = blake3::hash(&forged[header..]);
    forged[pos + 8..pos + 40].copy_from_slice(digest.as_bytes());
    let digest = blake3::hash(&forged[..header - 32]);
    forged[header - 32..header].copy_from_slice(digest.as_bytes());
    let malformed = DiskQzi::open_read_at(forged, len, &reader).unwrap();
    assert!(malformed.postings("abc").is_err());
    let mut bad = bytes;
    *bad.last_mut().unwrap() ^= 1;
    let corrupt = DiskQzi::open_read_at(bad, len, &reader).unwrap();
    assert!(corrupt.postings("abc").is_err());
    assert!(corrupt.candidates("abc").is_err());
}

#[test]
fn empty_source_and_failure_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.qzi");
    let mut broken = pack_bytes(b"broken", writer_options(16, 16)).unwrap();
    let len = broken.len() as u64;
    let reader = QztFileReader::open_read_at(broken.clone(), len).unwrap();
    let offset =
        usize::try_from(reader.skeleton_details().chunk_entries[0].physical_offset).unwrap();
    broken[offset] ^= 1;
    let broken = QztFileReader::open_read_at(broken, len).unwrap();
    assert!(matches!(
        build_serially(&broken, &path),
        Err(SearchError::Qzt(QztError::CompressedChunkChecksumMismatch))
    ));
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    let empty = counted(b"");
    let stats = build_serially(&empty, &path).unwrap();
    assert_eq!(stats.postings, 0);
    let index = DiskQzi::open_path(&path, &empty).unwrap();
    assert_eq!(index.postings("abc").unwrap().block_ids, [] as [u64; 0]);
    assert_eq!(
        index.visit_matches(&empty, "abc", 0, |_| panic!()).unwrap(),
        0
    );
}

#[test]
fn next_block_only_counts_at_the_edge_and_false_positives_stay_unverified() {
    let mut text = String::from("abc");
    text.push_str(&"x".repeat(65536 - 3));
    text.push_str("bcd abc bcd");
    text.push_str(&"x".repeat(65536 - 11 - 128));
    let needle = format!("{}{}", "y".repeat(128), "z".repeat(128));
    text.push_str(&needle);
    let reader = counted(text.as_bytes());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("edge.qzi");
    build_serially(&reader, &path).unwrap();
    let index = DiskQzi::open_path(&path, &reader).unwrap();
    assert_eq!(index.postings("abc").unwrap().block_ids, [0, 1]);
    let ranges = index.candidates("abcd").unwrap();
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].logical_offset, 65536);
    index
        .visit_matches(&reader, "abcd", u64::MAX, |_| {
            panic!("unverified candidate reported as a hit")
        })
        .unwrap();
    let mut starts = Vec::new();
    index
        .visit_matches(&reader, &needle, u64::MAX, |h| {
            starts.push(h.logical_offset);
        })
        .unwrap();
    assert_eq!(starts, [131_072 - 128]);
}

#[test]
fn hybrid_intersection_preserves_cross_word_hits_and_reads_old_indexes() {
    // 65 blocks cross a word boundary and a partially used final word.
    // abc and bcd are dense. Only block 63 has abc crossing the edge, and
    // only block 64 has bcd at the start. bc! exercises a sparse second list.
    let mut bytes = vec![b'X'; 65 * 65536];
    for (i, block) in bytes.chunks_mut(65536).enumerate() {
        if i != 64 {
            block[512..515].copy_from_slice(b"abc");
        }
        if i != 63 {
            block[600..603].copy_from_slice(b"bcd");
        }
    }
    let edge = 64 * 65536;
    bytes[edge - 1..edge + 3].copy_from_slice(b"abcd");
    bytes[1000..1004].copy_from_slice(b"abc!");
    let reader = counted(&bytes);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hybrid.qzi");
    build_serially(&reader, &path).unwrap();
    let data = fs::read(&path).unwrap();
    assert_eq!(&data[..8], b"QZIDSK02");
    let disk = DiskQzi::open_path(&path, &reader).unwrap();
    assert_eq!(
        disk.postings("abc").unwrap().block_ids,
        (0..64).collect::<Vec<_>>()
    );
    assert_eq!(disk.candidates("abcd").unwrap().len(), 64);
    assert_eq!(disk.candidates("abc!").unwrap().len(), 1);
    for query in ["abcd", "abc!", "Xabc", "XXXabc", "XXXabc!", "XXabcd"] {
        let expected = bytes
            .windows(query.len())
            .enumerate()
            .filter_map(|(i, w)| (w == query.as_bytes()).then_some(i as u64))
            .collect::<Vec<_>>();
        let mut actual = Vec::new();
        disk.visit_matches(&reader, query, bytes.len() as u64, |hit| {
            actual.push(hit.logical_offset);
        })
        .unwrap();
        assert_eq!(actual, expected, "{query}");
    }
    // Pre.10 has no bitmap tag. Rehashing the header must not let a
    // bitmap be interpreted as a valid posting list under the old magic.
    let mut bad = data;
    bad[..8].copy_from_slice(b"QZIDSK01");
    let end = 64 + 16384 * 40;
    let hash = blake3::hash(&bad[..end]);
    bad[end..end + 32].copy_from_slice(hash.as_bytes());
    let old = DiskQzi::open_read_at(bad.as_slice(), bad.len() as u64, &reader).unwrap();
    assert!(old.postings("abc").is_err());
    assert_eq!(old.postings("bc!").unwrap().block_ids, [0]);
}

#[test]
fn full_word_expansion_clips_the_last_window_and_drops_short_starts() {
    let bytes = vec![b'a'; 63 * 65536 + 3];
    let reader = counted(&bytes);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("full.qzi");
    build_serially(&reader, &path).unwrap();
    let disk = DiskQzi::open_path(&path, &reader).unwrap();
    assert_eq!(
        disk.postings("aaa").unwrap().block_ids,
        (0..64).collect::<Vec<_>>()
    );
    let exact = disk.candidates("aaa").unwrap();
    assert_eq!(exact.len(), 64);
    assert_eq!(exact[63].byte_length, 3);
    let longer = disk.candidates("aaaaaaaa").unwrap();
    assert_eq!(longer.len(), 63);
    assert_eq!(longer[62].byte_length, 65536 + 3);
}
