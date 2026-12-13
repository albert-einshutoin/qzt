//! Seeded inputs of `OneCompression`'s `benchmark/compaction`, reproduced
//! bit-for-bit so that harnesses comparing against it see the same data.
//!
//! - [`pyrandom::PyRandom`]: Python's `random.Random` (`MT19937`) for integer
//!   seeds, `getrandbits`, `_randbelow` and `choice`.
//! - [`corpus`]: generated observations, corpus-mode file loading, the needle
//!   sampler, and the corpus SHA-256.
//! - [`sha256`]: the SHA-256 the reference uses to identify corpora and needles.
//!
//! This package has no dependencies and is not published. Its source files
//! live in qzt's `examples/onecomp-comparable/conditions/`, which qzt's
//! `onecomp-comparable` example and `tests/phase65_onecomp_conditions.rs` also
//! include, so there is one copy of the code and qzt's published tarball can
//! build that example. Because the sources are outside this package directory,
//! it is usable only as a Git or path dependency on a checkout of the qzt
//! repository; `cargo package` cannot package it on its own. Its reference and
//! regression tests run in qzt's test suite.

#[path = "../../../examples/onecomp-comparable/conditions/corpus.rs"]
pub mod corpus;
#[path = "../../../examples/onecomp-comparable/conditions/pyrandom.rs"]
pub mod pyrandom;
#[path = "../../../examples/onecomp-comparable/conditions/sha256.rs"]
pub mod sha256;
