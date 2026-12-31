//! Both encodings enter the same ordered, nonempty 64-block groups.
//! The first trigram owns starts, so only its late mask and subsequent
//! trigrams' early masks participate in cross-block matching.

use super::{CORRUPT, EARLY, LATE, MAX_IDS, QueryBudget};
use crate::error::SearchResult;
use crate::primitives::{read_u64_le, u64_to_usize, usize_to_u64};
use crate::search::decode_delta_varint_u64_with_limit;
use crate::{QztError, SearchError};

pub(super) const BITMAP: u32 = 1 << 31;
const STRIDE: usize = 24;

// At most 2^20 blocks for a 64 GiB input.
pub(super) fn bitmap_bytes(blocks: u64) -> SearchResult<usize> {
    Ok(u64_to_usize(blocks.div_ceil(64))? * STRIDE)
}

#[derive(Default)]
struct Word {
    base: u64,
    present: u64,
    early: u64,
    late: u64,
}

// Set-bit positions within each possible byte, padded to eight entries.
static POSITIONS: [[u8; 8]; 256] = {
    let mut table = [[0; 8]; 256];
    let mut byte = 0;
    while byte < 256 {
        let mut n = 0;
        let mut bit = 0;
        while bit < 8 {
            if byte & (1 << bit) != 0 {
                table[byte][n] = bit;
                n += 1;
            }
            bit += 1;
        }
        byte += 1;
    }
    table
};

fn dense_positions(mask: u64) -> ([u8; 64], usize) {
    let mut positions = [0; 64];
    let mut n = 0;
    for (start, byte) in (0_u8..64).step_by(8).zip(mask.to_le_bytes()) {
        let offsets = POSITIONS[usize::from(byte)].map(|bit| start + bit);
        // Each group contributes at most eight IDs. The next write overlaps
        // only padding, so all eight stores fit even for the final byte.
        positions[n..n + 8].copy_from_slice(&offsets);
        n += byte.count_ones() as usize;
    }
    (positions, n)
}

pub(super) struct Postings(Vec<Word>);

impl Postings {
    // Input is sorted by block, with the low two bits reserved for flags.
    pub(super) fn pack(ids: impl Iterator<Item = u64>) -> Self {
        let mut words = Vec::new();
        let mut word = Word::default();
        for id in ids {
            let block = id >> 2;
            if block >= word.base + 64 {
                if word.present != 0 {
                    words.push(word);
                }
                word = Word {
                    base: block & !63,
                    ..Word::default()
                };
            }
            let bit = 1 << (block % 64);
            word.present |= bit;
            if id & u64::from(EARLY) != 0 {
                word.early |= bit;
            }
            if id & u64::from(LATE) != 0 {
                word.late |= bit;
            }
        }
        if word.present != 0 {
            words.push(word);
        }
        Self(words)
    }

    pub(super) fn write_bitmap(&self, bytes: &mut [u8]) -> SearchResult<()> {
        for word in &self.0 {
            let start = u64_to_usize(word.base / 64)? * STRIDE;
            bytes[start..start + 8].copy_from_slice(&word.present.to_le_bytes());
            bytes[start + 8..start + 16].copy_from_slice(&word.early.to_le_bytes());
            bytes[start + 16..start + 24].copy_from_slice(&word.late.to_le_bytes());
        }
        Ok(())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn intersect(&mut self, other: &Self) {
        let mut rest = other.0.as_slice();
        self.0.retain_mut(|word| {
            while rest.first().is_some_and(|w| w.base < word.base) {
                rest = &rest[1..];
            }
            let mut allowed = 0;
            if let Some(same) = rest.first().filter(|w| w.base == word.base) {
                allowed = same.present | (word.late & (same.early >> 1));
                rest = &rest[1..];
            }
            // Peek without consuming: block 64 can match a late start in
            // block 63 even when the other list has no word for 0..64.
            if let Some(next) = rest.first().filter(|w| w.base == word.base + 64) {
                allowed |= word.late & (next.early << 63);
            }
            word.present &= allowed;
            word.present != 0
        });
    }

    pub(super) fn collect<T>(self, mut map: impl FnMut(u64) -> T) -> Vec<T> {
        let count = self.0.iter().map(|w| w.present.count_ones() as usize).sum();
        let mut results = Vec::with_capacity(count);
        for mut word in self.0 {
            // Consecutive IDs need no per-bit scan. The exact-size iterator
            // also lets Vec reserve and write the whole group together.
            if word.present == u64::MAX {
                results.extend((word.base..word.base + 64).map(&mut map));
                continue;
            }
            // Amortize the fixed eight byte lookups over at least half
            // a word. For sparse words, touch only the set bits.
            if word.present.count_ones() >= 32 {
                let (offsets, n) = dense_positions(word.present);
                results.extend(
                    offsets[..n]
                        .iter()
                        .map(|&bit| map(word.base + u64::from(bit))),
                );
                continue;
            }
            while word.present != 0 {
                let id = word.base + u64::from(word.present.trailing_zeros());
                results.push(map(id));
                word.present &= word.present - 1;
            }
        }
        results
    }
}

// Keep sparse values in the decoder's allocation until an intersection
// actually needs masks. A postings-only call can strip flags in place.
pub(super) enum List {
    Delta(Vec<u64>),
    Bitmap(Postings),
}

impl List {
    pub(super) fn groups(self) -> Postings {
        match self {
            Self::Delta(ids) => Postings::pack(ids.into_iter()),
            Self::Bitmap(words) => words,
        }
    }

    pub(super) fn block_ids(self) -> Vec<u64> {
        match self {
            Self::Delta(mut ids) => {
                for id in &mut ids {
                    *id >>= 2;
                }
                ids
            }
            Self::Bitmap(words) => words.collect(std::convert::identity),
        }
    }

    pub(super) fn decode(
        bytes: &[u8],
        bitmap: bool,
        blocks: u64,
        budget: &mut QueryBudget,
    ) -> SearchResult<Self> {
        if !bitmap {
            let ids = decode_delta_varint_u64_with_limit(bytes, blocks.min(MAX_IDS - budget.ids))
                .map_err(SearchError::Sidecar)?;
            if ids.last().is_none_or(|&id| id >> 2 >= blocks)
                || ids.windows(2).any(|w| w[0] >> 2 == w[1] >> 2)
            {
                return Err(CORRUPT);
            }
            budget.ids += usize_to_u64(ids.len())?;
            return Ok(Self::Delta(ids));
        }

        if bytes.len() != bitmap_bytes(blocks)? {
            return Err(CORRUPT);
        }
        let mut words = Vec::with_capacity(bytes.len() / STRIDE);
        for (i, triple) in bytes.chunks_exact(STRIDE).enumerate() {
            let base = usize_to_u64(i)? * 64;
            let present = read_u64_le(&triple[..8])?;
            let early = read_u64_le(&triple[8..16])?;
            let late = read_u64_le(&triple[16..])?;
            if (early | late) & !present != 0
                || (blocks - base < 64 && present >> (blocks - base) != 0)
            {
                return Err(CORRUPT);
            }
            if present != 0 {
                budget.ids += u64::from(present.count_ones());
                if budget.ids > MAX_IDS {
                    return Err(SearchError::Sidecar(QztError::ResourceLimitExceeded));
                }
                words.push(Word {
                    base,
                    present,
                    early,
                    late,
                });
            }
        }
        if words.is_empty() {
            return Err(CORRUPT);
        }
        Ok(Self::Bitmap(Postings(words)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_expansion_matches_each_bit_position_in_order() {
        // Vary every possible byte in every slot, including empty bytes
        // between dense neighbors and the transition at 32 set bits.
        for pattern in [u64::MAX, 0x5555_5555_5555_5555] {
            for shift in (0..64).step_by(8) {
                for byte in 0..=255_u64 {
                    let mask = (pattern & !(255 << shift)) | (byte << shift);
                    let word = Word {
                        base: 64,
                        present: mask,
                        ..Word::default()
                    };
                    let ids = Postings(vec![word]).collect(std::convert::identity);
                    let expected = (0..64).filter(|i| mask & (1 << i) != 0).map(|i| i + 64);
                    assert!(ids.into_iter().eq(expected));
                }
            }
        }
    }

    #[test]
    fn bitmap_rejects_bad_extent_padding_or_orphan_edges_and_counts_ids() {
        let mut bytes = [0; STRIDE * 2];
        let decode = |data: &[u8]| List::decode(data, true, 65, &mut QueryBudget::default());
        assert!(decode(&bytes).is_err());
        bytes[0] = 1;
        assert!(decode(&bytes[..STRIDE]).is_err());
        bytes[STRIDE] = 2;
        assert!(decode(&bytes).is_err());
        bytes[STRIDE] = 1;
        for offset in [8, 16] {
            bytes[offset] = 2;
            assert!(decode(&bytes).is_err());
            bytes[offset] = 0;
        }
        let mut budget = QueryBudget {
            ids: MAX_IDS - 2,
            bytes: 0,
        };
        let ids = List::decode(&bytes, true, 65, &mut budget).unwrap();
        assert_eq!(ids.block_ids(), [0, 64]);
        assert_eq!(budget.ids, MAX_IDS);
        assert!(matches!(
            List::decode(&bytes, true, 65, &mut budget),
            Err(SearchError::Sidecar(QztError::ResourceLimitExceeded))
        ));
    }

    #[test]
    fn intersection_matches_per_block_rule_including_empty_words() {
        // Exhaust each pair of edge flags for same/next and unrelated blocks.
        for first in [0_u64, 1, 62, 63, 64, 127, 128] {
            for second in [0, first, first + 1, first + 2, 192] {
                for a in 0..4 {
                    for b in 0..4 {
                        let mut ids = Postings::pack(std::iter::once(first * 4 + a));
                        ids.intersect(&Postings::pack(std::iter::once(second * 4 + b)));
                        let keep =
                            first == second || (first + 1 == second && a & 2 != 0 && b & 1 != 0);
                        assert_eq!(
                            ids.collect(std::convert::identity),
                            if keep { vec![first] } else { vec![] }
                        );
                    }
                }
            }
        }
    }
}
