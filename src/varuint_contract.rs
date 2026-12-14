//! Shared contract for the private LEB128 `read_varuint` decoders in the
//! search postings, QZI sidecar and DLI paths. Each decoder must accept only
//! the canonical (shortest) encoding of a `u64` and report the caller's
//! corruption error for redundant or overflowing encodings.

use crate::error::{QztError, Result};
use proptest::prelude::*;

pub(crate) type ReadVaruint = fn(&[u8], &mut usize) -> Result<u64>;

/// Expected outcome: decoded value and consumed length, or an error kind.
type Expected = std::result::Result<(u64, usize), QztError>;

fn canonical_encoding(mut value: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    loop {
        let group = u8::try_from(value & 0x7f).expect("seven-bit group");
        value >>= 7;
        if value == 0 {
            bytes.push(group);
            return bytes;
        }
        bytes.push(group | 0x80);
    }
}

/// Spec oracle independent of the decoders: decode up to ten groups into a
/// wide accumulator, then accept only when the value fits `u64` and the
/// consumed bytes equal its canonical encoding.
fn oracle(bytes: &[u8], corrupt: QztError) -> Expected {
    let mut value = 0_u128;
    for (index, &byte) in bytes.iter().enumerate() {
        if index == 10 {
            return Err(corrupt);
        }
        value |= u128::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            let consumed = index + 1;
            let Ok(value) = u64::try_from(value) else {
                return Err(corrupt);
            };
            if canonical_encoding(value) != bytes[..consumed] {
                return Err(corrupt);
            }
            return Ok((value, consumed));
        }
    }
    if bytes.len() >= 10 {
        Err(corrupt)
    } else {
        Err(QztError::UnexpectedEof)
    }
}

fn run(read: ReadVaruint, bytes: &[u8]) -> Expected {
    let mut cursor = 0;
    read(bytes, &mut cursor).map(|value| (value, cursor))
}

/// Fixed cases per input class: canonical, redundant zero, redundant 128,
/// truncated, maximum `u64`, and overflow.
pub(crate) fn assert_fixed_cases(read: ReadVaruint, corrupt: QztError) {
    let nine_ff = [0xff_u8; 9];
    let nine_80 = [0x80_u8; 9];
    let with = |prefix: &[u8], last: &[u8]| [prefix, last].concat();
    let cases: Vec<(&str, Vec<u8>, Expected)> = vec![
        ("canonical 0", vec![0x00], Ok((0, 1))),
        ("canonical 127", vec![0x7f], Ok((127, 1))),
        ("canonical 128", vec![0x80, 0x01], Ok((128, 2))),
        ("canonical 300", vec![0xac, 0x02], Ok((300, 2))),
        (
            "canonical with trailing bytes",
            vec![0x05, 0x80, 0x00],
            Ok((5, 1)),
        ),
        ("canonical 2^63", with(&nine_80, &[0x01]), Ok((1 << 63, 10))),
        ("redundant zero (2 bytes)", vec![0x80, 0x00], Err(corrupt)),
        (
            "redundant zero (3 bytes)",
            vec![0x80, 0x80, 0x00],
            Err(corrupt),
        ),
        (
            "redundant zero (10 bytes)",
            with(&nine_80, &[0x00]),
            Err(corrupt),
        ),
        ("redundant 1", vec![0x81, 0x00], Err(corrupt)),
        ("redundant 128", vec![0x80, 0x81, 0x00], Err(corrupt)),
        ("truncated empty", vec![], Err(QztError::UnexpectedEof)),
        (
            "truncated after continuation",
            vec![0x80],
            Err(QztError::UnexpectedEof),
        ),
        (
            "truncated 9 bytes",
            nine_ff.to_vec(),
            Err(QztError::UnexpectedEof),
        ),
        ("max u64", with(&nine_ff, &[0x01]), Ok((u64::MAX, 10))),
        ("overflow last 0x02", with(&nine_ff, &[0x02]), Err(corrupt)),
        ("overflow last 0x03", with(&nine_ff, &[0x03]), Err(corrupt)),
        ("overflow last 0x7f", with(&nine_80, &[0x7f]), Err(corrupt)),
        (
            "overflow 11 bytes",
            with(&[0xff; 10], &[0x01]),
            Err(corrupt),
        ),
        (
            "overflow zero 11 bytes",
            with(&[0x80; 10], &[0x00]),
            Err(corrupt),
        ),
    ];
    for (name, bytes, expected) in cases {
        assert_eq!(oracle(&bytes, corrupt), expected, "oracle: {name}");
        assert_eq!(run(read, &bytes), expected, "decoder: {name}");
    }
}

/// Property check: the decoder agrees with the oracle on arbitrary inputs,
/// biased toward continuation bytes so long and overflowing encodings occur.
pub(crate) fn assert_matches_oracle(read: ReadVaruint, corrupt: QztError) {
    let byte = prop_oneof![
        any::<u8>(),
        Just(0x00_u8),
        Just(0x01),
        Just(0x80),
        Just(0x81),
        Just(0xff),
    ];
    proptest!(ProptestConfig::with_cases(4096), |(bytes in prop::collection::vec(byte, 0..13))| {
        prop_assert_eq!(run(read, &bytes), oracle(&bytes, corrupt));
    });
    for value in [
        0,
        1,
        127,
        128,
        16_383,
        16_384,
        u64::from(u32::MAX),
        1 << 63,
        u64::MAX,
    ] {
        assert_eq!(
            run(read, &canonical_encoding(value)),
            oracle(&canonical_encoding(value), corrupt)
        );
    }
}
