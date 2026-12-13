//! Seeded inputs of `OneCompression`'s `benchmark/compaction`, reproduced
//! bit-for-bit so that harnesses comparing against it see the same data.
//!
//! - [`pyrandom::PyRandom`]: Python's `random.Random` (`MT19937`) for integer
//!   seeds, `getrandbits`, `_randbelow` and `choice`.
//! - [`corpus`]: generated observations, corpus-mode file loading, the needle
//!   sampler, and the corpus SHA-256.
//! - [`sha256`]: the SHA-256 the reference uses to identify corpora and needles.
//!
//! This package is not published and has no dependencies. qzt's
//! `onecomp-comparable` example uses it, and other harnesses can depend on it
//! by path or Git. Its reference and regression tests live in qzt's
//! `tests/phase65_onecomp_conditions.rs`, which runs in qzt's test suite.

pub mod corpus;
pub mod pyrandom;
pub mod sha256;
