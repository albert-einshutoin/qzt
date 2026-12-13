//! Reference and regression checks for the `OneComp` inputs shared by the
//! example and `crates/onecomp-conditions` (#357).
//!
//! The generator must match Python's `random.Random`, and moving the code out
//! of `examples/onecomp-comparable/` must not change any sampled needle or
//! corpus SHA-256. Expected values below come from `CPython` 3.13, FIPS 180-4,
//! the committed scale result, or the example's code before the move.

// The same files the example and `crates/onecomp-conditions` include, so these
// checks cover the only copy of the code.
#[path = "../examples/onecomp-comparable/conditions/corpus.rs"]
mod corpus;
#[path = "../examples/onecomp-comparable/conditions/pyrandom.rs"]
mod pyrandom;
#[path = "../examples/onecomp-comparable/conditions/sha256.rs"]
mod sha256;

use std::fs;

use corpus::{Observation, corpus_sha256, from_path, generated, sample_needle};
use pyrandom::PyRandom;
use serde_json::Value;
use sha256::{Sha256, sha256_hex};

const REFERENCE_SEED: u64 = 20_260_829;
const SCALE_RESULT: &str = include_str!("../examples/onecomp-comparable/results/scale/result.json");

fn needles(items: &[Observation]) -> Vec<&str> {
    items.iter().map(|item| item.needle.as_str()).collect()
}

#[test]
fn pyrandom_matches_cpython_getrandbits_for_the_reference_seed() {
    let mut rng = PyRandom::new(REFERENCE_SEED);
    let values: Vec<u32> = (0..3).map(|_| rng.getrandbits(32)).collect();
    assert_eq!(values, [2_590_901_963, 1_770_195_935, 1_464_002_830]);
}

#[test]
fn pyrandom_matches_cpython_randbelow_sequences() {
    let mut rng = PyRandom::new(REFERENCE_SEED);
    let small: Vec<usize> = (0..5).map(|_| rng.randbelow(45)).collect();
    let large: Vec<usize> = (0..3).map(|_| rng.randbelow(2000)).collect();
    assert_eq!(small, [38, 26, 21, 42, 41]);
    assert_eq!(large, [1962, 143, 85]);
}

#[test]
fn pyrandom_matches_cpython_zero_and_multiword_seeds() {
    assert_eq!(PyRandom::new(0).getrandbits(32), 3_626_764_237);
    assert_eq!(PyRandom::new((1 << 40) + 5).getrandbits(32), 2_166_296_868);
}

#[test]
fn sha256_matches_fips_180_vectors_and_streaming() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    let data: Vec<u8> = (0..1000_u32).map(|i| (i % 251) as u8).collect();
    let mut hasher = Sha256::new();
    for piece in data.chunks(37) {
        hasher.update(piece);
    }
    assert_eq!(hasher.finish_hex(), sha256_hex(&data));
}

#[test]
fn generated_bodies_match_the_cpython_reference_generator() {
    let items = generated(3, 100, 7);
    assert!(items.iter().all(|item| item.body.chars().count() == 100));
    assert!(
        items[0]
            .body
            .starts_with("ujzλde8gx日d6ncf10epf91d ho  日d 日zdoc9is0j8h VERIFY-7-0000")
    );
    assert_eq!(items[1].needle, "VERIFY-7-0001");
    assert_eq!(items[2].id, "inspect workspace/component_2.txt --attempt 2");
    assert_eq!(
        corpus_sha256(&items),
        "a801e27487a99b7ffc2add81ae4829ddbc3b527357aa50d30b45073edd853fe8"
    );
}

#[test]
fn generated_reference_seed_matches_pre_move_outputs() {
    let items = generated(5, 64, REFERENCE_SEED);
    let bodies: Vec<&str> = items.iter().map(|item| item.body.as_str()).collect();
    assert_eq!(
        bodies,
        [
            "本0v→λecdjbce本k2i9q6kb VERIFY-20260829-0000ckfbuq4up0k2x本w語本6u0 m",
            "ma1e2rfyfa4fdh9248日8mbVERIFY-20260829-0001 d5ek8xta34s2✓8c20s日on",
            "o8rs日bp語pju7q d81tar本vVERIFY-20260829-00022mneko10uvx4jbkl9w v t",
            "5o6✓xn4p5zllrbaλ\nd日6zdVERIFY-20260829-0003本u✓r日nxcv✓vhxikp muu 本",
            "4q日本→l8533hxam✓  本pj3lVERIFY-20260829-00043y→λ7\ns語59gakw→eg→1la ",
        ]
    );
    assert_eq!(
        needles(&items),
        [
            "VERIFY-20260829-0000",
            "VERIFY-20260829-0001",
            "VERIFY-20260829-0002",
            "VERIFY-20260829-0003",
            "VERIFY-20260829-0004",
        ]
    );
    assert!(items.iter().all(|item| item.source.is_none()));
    assert_eq!(
        corpus_sha256(&items),
        "d1b18dfaaa56a4f042802566b7574228e6f6b8ead50f16a5d84f1ed054a270a2"
    );
}

/// Regenerates the committed scale run's corpus (8 x 1.6M chars) and checks
/// every needle SHA-256 and the corpus SHA-256 recorded in its `result.json`.
#[test]
fn generated_scale_corpus_matches_committed_result() {
    let result: Value = serde_json::from_str(SCALE_RESULT).expect("scale result.json");
    let corpus = &result["corpus"];
    assert_eq!(corpus["mode"], "generated");
    let count = usize::try_from(corpus["requested_observations"].as_u64().unwrap()).unwrap();
    let body_chars = usize::try_from(corpus["requested_body_chars"].as_u64().unwrap()).unwrap();
    let seed = corpus["seed"].as_u64().unwrap();
    assert_eq!((count, body_chars, seed), (8, 1_600_000, REFERENCE_SEED));

    let items = generated(count, body_chars, seed);
    let files = corpus["files"].as_array().unwrap();
    assert_eq!(files.len(), items.len());
    for (file, item) in files.iter().zip(&items) {
        assert_eq!(file["id"], item.id.as_str());
        assert_eq!(
            file["needle_sha256"],
            sha256_hex(item.needle.as_bytes()).as_str()
        );
    }
    assert_eq!(corpus["corpus_sha256"], corpus_sha256(&items).as_str());
}

#[test]
fn needle_sampler_skips_short_lines_and_keeps_python_choice_order() {
    // CPython 3.13: `r = random.Random(20260829)`;
    // `r.choice(["first long line", "second long line"])` rejects one draw and
    // returns "second long line"; the next `r.getrandbits(32)` is 1464002830.
    let body = "short\r\n  pad  \nfirst long line\nsecond long line\n";
    let mut rng = PyRandom::new(REFERENCE_SEED);
    assert_eq!(sample_needle(body, &mut rng), "second long line");
    assert_eq!(rng.getrandbits(32), 1_464_002_830);

    // No line reaches 8 chars: the first longest line is returned and
    // `choice(["bb"])` still consumes one draw. CPython 3.13 with
    // `random.Random(1)`: after that choice `getrandbits(32)` is 2444712010;
    // without it, the first draw would be 577090037.
    let mut rng = PyRandom::new(1);
    assert_eq!(sample_needle("a\nbb\ncc\n", &mut rng), "bb");
    assert_eq!(rng.getrandbits(32), 2_444_712_010);
}

/// Corpus mode over a tree covering path order, a blank file, a file with no
/// long line, CRLF, invalid UTF-8 and non-ASCII text.
#[test]
fn corpus_mode_matches_pre_move_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::create_dir_all(root.join("sub2")).unwrap();
    fs::write(
        root.join("b.log"),
        "short\nthis is a long enough line\nanother candidate line here\r\n",
    )
    .unwrap();
    fs::write(root.join("A.txt"), "x\nyy\n").unwrap();
    fs::write(root.join("blank.txt"), "  \n\t\n").unwrap();
    fs::write(
        root.join("sub/c.log"),
        b"\xff\xfeprefix line that is long\nsecond long line here!!\n",
    )
    .unwrap();
    fs::write(root.join("sub2/z.txt"), "日本語のログ行です十分な長さ\n").unwrap();

    // Ids, file facts and the corpus SHA-256 do not depend on the seed; the
    // needles do. Check every field for both seeds.
    let items = from_path(root, REFERENCE_SEED).unwrap();
    assert_seed_independent_fields(&items);
    assert_eq!(
        needles(&items),
        [
            "yy",
            "another candidate line here",
            "\u{fffd}\u{fffd}prefix line that is long",
            "日本語のログ行です十分な長さ",
        ]
    );
    let other_seed = from_path(root, 7).unwrap();
    assert_seed_independent_fields(&other_seed);
    assert_eq!(
        needles(&other_seed),
        [
            "yy",
            "this is a long enough line",
            "second long line here!!",
            "日本語のログ行です十分な長さ",
        ]
    );
}

fn assert_seed_independent_fields(items: &[Observation]) {
    let ids: Vec<&str> = items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, ["A.txt", "b.log", "sub/c.log", "sub2/z.txt"]);
    let sources: Vec<(u64, &str, bool)> = items
        .iter()
        .map(|item| {
            let source = item.source.as_ref().unwrap();
            (source.bytes, source.sha256.as_str(), source.lossy_decoded)
        })
        .collect();
    assert_eq!(
        sources,
        [
            (
                5,
                "572506bed3bc6774ce7a800aa71caac557d7bf8a66cba10417d4a0f3417a4755",
                false
            ),
            (
                62,
                "0872acdf248a0c2c33c5ce284a0877dd689cab36c4ddd8ec7942611685b953a5",
                false
            ),
            (
                51,
                "b9dd55bda45b1330cb510a5063ef9c830e696525cc959eeeb7ad651aada535f9",
                true
            ),
            (
                43,
                "dc547a2a49c3bf0245979584e53145ae0e636eaff7c8eaa41ba579336c6ce1dd",
                false
            ),
        ]
    );
    assert_eq!(
        corpus_sha256(items),
        "1374fec0d09cb74d8e2c6403b5dfe040ed911a57d4645e113e6ffd8e2c44d64b"
    );
}
