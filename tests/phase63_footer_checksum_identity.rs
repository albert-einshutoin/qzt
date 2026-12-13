//! Public `footer_checksum()` on `QztReader` and `QztFileReader` (#355).
//!
//! Since #360 the value is BLAKE3 of exactly the Footer Payload range; padded
//! and block-order-inverted layouts are covered by
//! `reader::footer_checksum_tests`.
//!
//! Uses only the crate-root surface so the test exercises what a
//! default-features consumer sees.

use std::io::Write;

use qzt::{
    Checksum, QziSidecar, QztFileReader, QztReader, SidecarIndexKind, WriterOptions,
    build_search_sidecar, pack_bytes_with_container_id,
};

const SHARED_CONTAINER_ID: [u8; 16] = [0x35; 16];

fn pack(input: &[u8], container_id: [u8; 16]) -> Vec<u8> {
    pack_bytes_with_container_id(input, container_id, WriterOptions::default()).expect("pack")
}

fn in_memory_checksum(container: &[u8]) -> Checksum {
    QztReader::open(container)
        .expect("open in-memory reader")
        .footer_checksum()
        .expect("in-memory footer checksum")
}

#[test]
fn footer_checksum_equals_sidecar_source_binding() {
    let container = pack(b"alpha beta\ngamma delta\n", SHARED_CONTAINER_ID);
    let sidecar_bytes =
        build_search_sidecar(&container, SidecarIndexKind::Token).expect("build sidecar");
    let sidecar = QziSidecar::open(&container, &sidecar_bytes).expect("open sidecar");

    let checksum = in_memory_checksum(&container);

    assert_eq!(checksum.algorithm, "blake3");
    assert_eq!(checksum, sidecar.manifest.source_qzt_footer_checksum);
}

#[test]
fn in_memory_read_at_and_path_readers_agree() {
    let container = pack(b"one\ntwo\nthree\n", SHARED_CONTAINER_ID);
    let mut file = tempfile::NamedTempFile::new().expect("temp file");
    file.write_all(&container).expect("write container");
    file.flush().expect("flush container");

    let in_memory = in_memory_checksum(&container);
    let read_at = QztFileReader::open_read_at(container.as_slice(), container.len() as u64)
        .expect("open read_at reader")
        .footer_checksum()
        .expect("read_at footer checksum");
    let from_path = QztFileReader::open_path(file.path())
        .expect("open path reader")
        .footer_checksum()
        .expect("path footer checksum");

    assert_eq!(in_memory, read_at);
    assert_eq!(in_memory, from_path);
}

#[test]
fn different_containers_give_different_checksums_even_with_one_container_id() {
    let first = pack(b"same id, first body\n", SHARED_CONTAINER_ID);
    let second = pack(b"same id, second body\n", SHARED_CONTAINER_ID);
    let first_again = pack(b"same id, first body\n", SHARED_CONTAINER_ID);
    let other_id = pack(b"same id, first body\n", [0x36; 16]);

    let first_checksum = in_memory_checksum(&first);

    assert_ne!(first, second);
    assert_ne!(first_checksum, in_memory_checksum(&second));
    assert_ne!(first_checksum, in_memory_checksum(&other_id));
    assert_eq!(first, first_again);
    assert_eq!(first_checksum, in_memory_checksum(&first_again));
}
