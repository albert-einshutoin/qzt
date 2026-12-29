use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;
#[cfg(windows)]
use std::sync::Mutex;

use crate::chunk_table::{
    ChunkEntry, STARTS_WITH_LINE_CONTINUATION, chunk_index_for_logical_offset, partition_by_end,
};
use crate::error::{QztError, Result};
use crate::fixed::PhysicalRange;
use crate::chunker::NewlineMode;
use crate::codec::decode_chunk;
use crate::dense_line_index::{line_start_count, line_starts};
use crate::io::{ReadAt, hash_read_at_range, open_file_with_len};
use crate::limits::ResourceLimits;
use crate::primitives::{checked_logical_end, checked_physical_end, u64_to_usize, usize_to_u64};
use crate::schema::{Checksum, DictionaryEntry, DocumentEntry};
use crate::skeleton::{
    open_skeleton_details_read_at, open_skeleton_details_with_limits, SkeletonDetails,
};

/// Reader for an in-memory QZT container.
pub struct QztReader {
    bytes: Vec<u8>,
    details: SkeletonDetails,
}

/// Reader for a positioned QZT source.
pub struct QztFileReader<R> {
    source: R,
    len: u64,
    details: SkeletonDetails,
}

/// Reader-visible container summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QztInfo {
    /// Stable 128-bit identifier binding indexes and sidecars to this container.
    pub container_id: [u8; 16],
    /// Original uncompressed content size in bytes.
    pub original_size: u64,
    /// Number of independently compressed chunks.
    pub chunk_count: u64,
    /// Number of logical lines in the original content.
    pub line_count: u64,
}

/// Work performed while restoring one logical byte range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RangeReadMetrics {
    /// Number of independently compressed chunks decoded for the range.
    pub decoded_chunks: u64,
    /// Total original bytes decoded from all intersecting chunks.
    ///
    /// This can exceed the number of returned bytes because QZT verifies each
    /// whole chunk before disclosing a slice from it.
    pub decoded_bytes: u64,
    /// Total compressed chunk payload bytes consumed for the range.
    ///
    /// Container metadata read while opening a file-backed reader is excluded.
    pub compressed_bytes: u64,
}

/// Restored bytes together with the bounded work needed to produce them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeReadReport {
    /// Exact logical bytes requested by the caller.
    pub bytes: Vec<u8>,
    /// Chunk-level decode and compressed-payload metrics.
    pub metrics: RangeReadMetrics,
}

/// One logical byte range and the checksum its restored bytes must match.
///
/// Used by `read_ranges_verified`; the fields have the same meaning as the
/// `offset`, `length` and `expected` arguments of `read_range_verified`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRange {
    /// Logical start offset in the original content.
    pub offset: u64,
    /// Number of bytes to restore.
    pub length: u64,
    /// Expected checksum of the restored bytes.
    pub checksum: Checksum,
}

impl VerifiedRange {
    /// Creates a range to restore and verify.
    #[must_use]
    pub fn new(offset: u64, length: u64, checksum: Checksum) -> Self {
        Self { offset, length, checksum }
    }
}

/// Verification level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VerifyLevel {
    /// Validate the header, footer, metadata, indexes, and structural invariants only.
    Quick,
    /// Additionally hash every compressed chunk and the optional whole-container prefix.
    Normal,
    /// Additionally decode and hash every original chunk.
    Deep,
}

/// State of the optional checksum over the bytes before the Footer Payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefixChecksumStatus {
    /// No prefix checksum is stored in the container.
    Absent,
    /// A checksum is stored, but this verification did not recompute it.
    PresentUnchecked,
    /// The stored checksum was recomputed and matched.
    Verified,
}

impl PrefixChecksumStatus {
    /// Stable spelling used by CLI JSON and canonical attestations.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::PresentUnchecked => "present_unchecked",
            Self::Verified => "verified",
        }
    }
}

/// Verification state of a recognized optional index block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexVerificationStatus {
    /// The index block is absent.
    Absent,
    /// Stored block checksum, schema, physical descriptor range, and binding passed at open.
    /// Document logical ranges and chunk spans are not checked by this state.
    StoredBlockVerified,
    /// Deep verification also compared the index with decoded source bytes.
    /// Document Index line coordinates are only bounds checked, not proven exact.
    SourceChecked,
}

impl IndexVerificationStatus {
    /// Stable spelling used by CLI JSON and canonical attestations.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::StoredBlockVerified => "stored_block_verified",
            Self::SourceChecked => "source_checked",
        }
    }
}

/// Verification result for the requested level on an already opened container.
/// A later call at a weaker level does not inherit work from an earlier call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    /// Verification level that produced this report.
    pub level: VerifyLevel,
    /// Chunk Table entries structurally validated at open, at every level.
    pub checked_chunks: u64,
    /// Distinct chunks whose stored compressed checksum was checked in this pass.
    pub compressed_checksum_chunks: u64,
    /// Distinct chunks decoded and checked against their original-byte checksum.
    pub decoded_chunks: u64,
    /// Total original bytes decoded; zero for quick and normal verification.
    pub decoded_bytes: u64,
    /// Whether the decoded complete original was hashed and matched to metadata.
    /// Can be true with zero decoded chunks for an empty original.
    pub original_checksum_verified: bool,
    /// State of the optional checksum over the prefix before the Footer Payload.
    pub container_checksum_status: PrefixChecksumStatus,
    /// State of the optional Dense Line Index.
    pub dense_line_index_status: IndexVerificationStatus,
    /// State of the optional Document Index.
    pub document_index_status: IndexVerificationStatus,
}

fn report_for_level(details: &SkeletonDetails, level: VerifyLevel, decoded_bytes: u64) -> VerifyReport {
    let payload_checked = level != VerifyLevel::Quick;
    let deep = level == VerifyLevel::Deep;
    VerifyReport {
        level,
        checked_chunks: details.summary.chunk_count,
        compressed_checksum_chunks: if payload_checked { details.summary.chunk_count } else { 0 },
        decoded_chunks: if deep { details.summary.chunk_count } else { 0 },
        decoded_bytes,
        original_checksum_verified: deep,
        container_checksum_status: match (&details.footer_payload.container_checksum, payload_checked) {
            (None, _) => PrefixChecksumStatus::Absent,
            (Some(_), false) => PrefixChecksumStatus::PresentUnchecked,
            (Some(_), true) => PrefixChecksumStatus::Verified,
        },
        dense_line_index_status: index_status(details.dense_line_index.is_some(), deep),
        document_index_status: index_status(details.document_index.is_some(), deep),
    }
}

fn index_status(present: bool, source_checked: bool) -> IndexVerificationStatus {
    match (present, source_checked) {
        (false, _) => IndexVerificationStatus::Absent,
        (true, false) => IndexVerificationStatus::StoredBlockVerified,
        (true, true) => IndexVerificationStatus::SourceChecked,
    }
}

impl QztReader {
    /// Opens an in-memory QZT container and performs quick structural validation.
    pub fn open(bytes: impl AsRef<[u8]>) -> Result<Self> {
        Self::open_with_limits(bytes, ResourceLimits::default())
    }

    /// Opens an in-memory QZT container with explicit resource limits.
    pub fn open_with_limits(bytes: impl AsRef<[u8]>, limits: ResourceLimits) -> Result<Self> {
        // Validate the borrowed input first and copy it only on success, so an
        // input rejected by a size limit never costs an input-sized allocation.
        let bytes = bytes.as_ref();
        let details = open_skeleton_details_with_limits(bytes, limits)?;
        Ok(Self {
            bytes: bytes.to_vec(),
            details,
        })
    }

    /// Returns immutable summary metadata without decoding content chunks.
    #[must_use]
    pub fn info(&self) -> QztInfo {
        QztInfo {
            container_id: self.details.summary.container_id,
            original_size: self.details.summary.original_size,
            chunk_count: self.details.summary.chunk_count,
            line_count: self.details.summary.line_count,
        }
    }

    /// Decodes the complete original content into `writer` in logical order.
    ///
    /// # Errors
    ///
    /// Returns an integrity, decompression, range, resource-limit, or output
    /// I/O error when a chunk cannot be restored or written.
    pub fn export_to<W: Write>(&self, mut writer: W) -> Result<()> {
        for entry in &self.details.chunk_entries {
            let decoded = self.decode_entry(entry)?;
            writer
                .write_all(&decoded)
                .map_err(|error| QztError::Io(error.kind()))?;
        }
        Ok(())
    }

    /// Decodes and returns the complete original content.
    ///
    /// # Errors
    ///
    /// Returns an integrity, decompression, range, or resource-limit error when
    /// any chunk cannot be restored.
    pub fn export_all(&self) -> Result<Vec<u8>> {
        let mut output = Vec::new();
        self.export_to(&mut output)?;
        Ok(output)
    }

    /// Restores an exact logical byte range, decoding only intersecting chunks.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::LogicalRangeOutOfBounds`] for an invalid range, or an
    /// integrity, decompression, or resource-limit error while decoding it.
    pub fn read_range(&self, offset: u64, length: u64) -> Result<Vec<u8>> {
        read_range_from_entries(
            &self.details.chunk_entries,
            self.details.summary.original_size,
            offset,
            length,
            |entry| self.decode_entry(entry),
        )
    }

    /// Restores an exact logical byte range and reports the chunk work performed.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::read_range`].
    pub fn read_range_with_metrics(&self, offset: u64, length: u64) -> Result<RangeReadReport> {
        read_range_with_metrics_from_entries(
            &self.details.chunk_entries,
            self.details.summary.original_size,
            offset,
            length,
            |entry| self.decode_entry(entry),
        )
    }

    /// Restores a logical byte range and requires its endpoints to form valid UTF-8 text.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::InvalidUtf8Boundary`] when the selected bytes are not
    /// complete UTF-8, plus the errors documented by [`Self::read_range`].
    pub fn read_text_range(&self, offset: u64, length: u64) -> Result<String> {
        let bytes = self.read_range(offset, length)?;
        String::from_utf8(bytes).map_err(|_| QztError::InvalidUtf8Boundary)
    }

    /// Restores a logical byte range and verifies it against `expected`.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::VerifiedChecksumMismatch`] when restored bytes do not
    /// match, plus the errors documented by [`Self::read_range`].
    pub fn read_range_verified(
        &self,
        offset: u64,
        length: u64,
        expected: &Checksum,
    ) -> Result<Vec<u8>> {
        let bytes = self.read_range(offset, length)?;
        verify_expected_checksum(&bytes, expected)?;
        Ok(bytes)
    }

    /// Restores several logical byte ranges and verifies each against its
    /// checksum, decoding each chunk at most once per call.
    ///
    /// Returns one `Vec<u8>` per input range, in input order. Each output equals
    /// what [`Self::read_range_verified`] returns for the same range. Ranges may
    /// be unsorted, overlapping or repeated; zero-length ranges are allowed.
    ///
    /// Before decoding anything, the call checks each range in input order: its
    /// bounds, then its checksum algorithm, then, for a zero-length range, its
    /// checksum. It then reads the union of the non-empty ranges in ascending
    /// offset order through one single-chunk decode cache, so each chunk is
    /// decoded at most once per call even when several ranges share it.
    /// Per-chunk decode limits are the same as for [`Self::read_range`]; there
    /// is no limit on the total bytes returned, which is the sum of the range
    /// lengths.
    ///
    /// # Errors
    ///
    /// Fails closed: on any error the call returns that error and no bytes.
    ///
    /// - [`QztError::LogicalRangeOutOfBounds`] when a range's `offset + length`
    ///   overflows or ends past the original content size.
    /// - [`QztError::ContainerCorrupt`] when a range's checksum algorithm is not
    ///   `"blake3"`, including for zero-length ranges and valid containers.
    /// - [`QztError::VerifiedChecksumMismatch`] when a range's restored bytes,
    ///   or the empty bytes of a zero-length range, do not match its checksum.
    /// - The errors [`Self::read_range`] returns while decoding a chunk.
    ///
    /// The pre-decode checks above stop at the first failing range in input
    /// order. Decode errors and checksum mismatches for non-empty ranges can
    /// only occur after every range passed those checks; when several exist,
    /// which one is returned is unspecified.
    pub fn read_ranges_verified(&self, ranges: &[VerifiedRange]) -> Result<Vec<Vec<u8>>> {
        read_ranges_verified_from_entries(
            &self.details.chunk_entries,
            self.details.summary.original_size,
            ranges,
            |entry| self.decode_entry(entry),
        )
    }

    /// Returns the stored Document Index entries in the order they are stored.
    ///
    /// Returns `None` when the container has no Document Index. Entries are not
    /// sorted: the writer keeps caller-supplied order, so `logical_offset` need
    /// not increase and ranges may overlap. This accessor reads and decodes no
    /// content chunk.
    ///
    /// Open checks only the Document Index block (block checksum, deterministic
    /// CBOR schema, container binding and unique `doc_id`s; see
    /// [`IndexVerificationStatus::StoredBlockVerified`]). Entry values such as
    /// logical and chunk ranges, line coordinates, `doc_id_hash` and `checksum`
    /// are returned as stored and are not checked against the content.
    ///
    /// For an untrusted container, [`Self::verify`] with [`VerifyLevel::Deep`]
    /// checks each entry's `doc_id_hash`, document `checksum`, logical range
    /// bounds and chunk range, but only bounds-checks line coordinates.
    /// [`Self::read_range_verified`] checks the bytes restored from the
    /// requested range against the caller's expected checksum. It does not
    /// verify the range's original position or any other entry metadata. If
    /// you pass the entry's `logical_offset`, `byte_length` and `checksum`,
    /// success shows only that the bytes at that range match the stored
    /// checksum.
    #[must_use]
    pub fn documents(&self) -> Option<&[DocumentEntry]> {
        document_entries(&self.details)
    }

    /// Returns the stored Document Index entry for `doc_id`.
    ///
    /// Returns `None` when the container has no Document Index or no entry has
    /// exactly this `doc_id`. Resolves the same entry as [`Self::read_document`]
    /// and decodes no content chunk.
    #[must_use]
    pub fn document(&self, doc_id: &str) -> Option<&DocumentEntry> {
        lookup_document(&self.details, doc_id)
    }

    /// Restores the exact original bytes associated with `doc_id`.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::DocumentNotFound`] when no Document Index entry
    /// matches, plus the errors documented by [`Self::read_range`].
    pub fn read_document(&self, doc_id: &str) -> Result<Vec<u8>> {
        let document = find_document(&self.details, doc_id)?;
        self.read_range(document.logical_offset, document.byte_length)
    }

    /// Restores a document and verifies it against a caller-supplied checksum.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::VerifiedChecksumMismatch`] on checksum disagreement,
    /// plus the errors documented by [`Self::read_document`].
    pub fn read_document_verified(&self, doc_id: &str, expected: &Checksum) -> Result<Vec<u8>> {
        let bytes = self.read_document(doc_id)?;
        verify_expected_checksum(&bytes, expected)?;
        Ok(bytes)
    }

    /// Restores one zero-based logical line as original bytes, including its line ending when present.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::LineOutOfRange`] when the line is unavailable, or an
    /// integrity, decompression, or resource-limit error during restoration.
    pub fn read_line_raw(&self, line_zero_based: u64) -> Result<Vec<u8>> {
        self.read_lines_raw(line_zero_based, line_zero_based)
    }

    /// Restores the inclusive zero-based line interval, preserving original line endings.
    /// Each overlapping chunk is decoded at most once. The result is buffered in memory.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::LineOutOfRange`] for a reversed or unavailable interval,
    /// or the same restoration errors as [`Self::read_line_raw`].
    pub fn read_lines_raw(&self, first: u64, last: u64) -> Result<Vec<u8>> {
        read_lines_from_entries(&self.details, first, last, |entry| self.decode_entry(entry))
    }

    /// Restores one zero-based logical line as UTF-8 text, including its line ending when present.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::InvalidUtf8`] for invalid text, plus the errors
    /// documented by [`Self::read_line_raw`].
    pub fn read_line_text(&self, line_zero_based: u64) -> Result<String> {
        String::from_utf8(self.read_line_raw(line_zero_based)?).map_err(|_| QztError::InvalidUtf8)
    }

    /// Verifies the container at the requested integrity level.
    ///
    /// # Errors
    ///
    /// Returns the first structural, checksum, decompression, range, or
    /// resource-limit failure encountered at `level`.
    pub fn verify(&self, level: VerifyLevel) -> Result<VerifyReport> {
        match level {
            VerifyLevel::Quick => Ok(report_for_level(&self.details, level, 0)),
            VerifyLevel::Normal => self.verify_normal(),
            VerifyLevel::Deep => self.verify_deep(),
        }
    }

    fn verify_normal(&self) -> Result<VerifyReport> {
        for entry in &self.details.chunk_entries {
            let compressed = self.slice_physical(PhysicalRange::new(
                entry.physical_offset,
                entry.compressed_size,
            ))?;
            if Checksum::blake3(compressed).value != entry.compressed_checksum_blake3 {
                return Err(QztError::CompressedChunkChecksumMismatch);
            }
        }

        if let Some(expected) = &self.details.footer_payload.container_checksum {
            let end = usize::try_from(self.details.footer_payload_offset)
                .map_err(|_| QztError::PhysicalRangeOutOfBounds)?;
            let prefix = self
                .bytes
                .get(..end)
                .ok_or(QztError::PhysicalRangeOutOfBounds)?;
            if Checksum::blake3(prefix) != *expected {
                return Err(QztError::ContainerCorrupt);
            }
        }

        Ok(report_for_level(&self.details, VerifyLevel::Normal, 0))
    }

    fn verify_deep(&self) -> Result<VerifyReport> {
        self.verify_normal()?;
        verify_deep_entries(&self.details, |entry| self.decode_entry(entry))
    }

    /// Range read that reuses `cache` across calls so consecutive reads in the
    /// same chunk decode it only once. Used by search hit verification.
    pub(crate) fn read_range_cached(
        &self,
        offset: u64,
        length: u64,
        cache: &mut ChunkDecodeCache,
    ) -> Result<Vec<u8>> {
        read_range_from_entries_cached(
            &self.details.chunk_entries,
            self.details.summary.original_size,
            offset,
            length,
            cache,
            |entry| self.decode_entry(entry),
        )
    }

    pub(crate) fn skeleton_details(&self) -> &SkeletonDetails {
        &self.details
    }

    /// BLAKE3-256 of the Footer Payload:
    /// `[footer_payload_offset, footer_payload_offset + footer_payload_size)`,
    /// the range Core Spec §6.1 defines and §9.1 checks against the Footer
    /// Trailer digest.
    ///
    /// This is the value a QZI sidecar built from this container stores in
    /// `source_qzt_footer_checksum`, so a caller can bind derived data to this
    /// container the same way sidecars do. It always equals the Footer Payload
    /// digest stored in the Footer Trailer, whatever the physical block order
    /// and whatever bytes lie between the Footer Payload and the Trailer. It is
    /// not a hash of the whole container and does not by itself prove any byte
    /// outside the Footer Payload.
    ///
    /// The digest is the one computed and checked against the Trailer when the
    /// reader was opened; this call does no I/O and no hashing. The Footer
    /// Payload size is capped at open by
    /// [`ResourceLimits::max_index_block_size`](crate::ResourceLimits).
    ///
    /// # Errors
    ///
    /// None at present: every successful open has already verified the digest.
    /// The method returns `Result` so its signature stays the one published in
    /// 0.1.0-pre.7.
    pub fn footer_checksum(&self) -> Result<Checksum> {
        Ok(self.details.footer_payload_checksum.clone())
    }

    fn decode_entry(&self, entry: &ChunkEntry) -> Result<Vec<u8>> {
        let compressed = self.slice_physical(PhysicalRange::new(
            entry.physical_offset,
            entry.compressed_size,
        ))?;
        decode_compressed_entry(entry, compressed, &self.details.dictionaries)
    }

    fn slice_physical(&self, range: PhysicalRange) -> Result<&[u8]> {
        let end = checked_physical_end(range.offset, range.size)?;
        if end > self.bytes.len() as u64 {
            return Err(QztError::PhysicalRangeOutOfBounds);
        }
        let start =
            usize::try_from(range.offset).map_err(|_| QztError::PhysicalRangeOutOfBounds)?;
        let end = usize::try_from(end).map_err(|_| QztError::PhysicalRangeOutOfBounds)?;
        self.bytes
            .get(start..end)
            .ok_or(QztError::PhysicalRangeOutOfBounds)
    }
}

impl<R: ReadAt> QztFileReader<R> {
    /// Opens a QZT reader over a positioned source with default resource limits.
    pub fn open_read_at(source: R, len: u64) -> Result<Self> {
        Self::open_read_at_with_limits(source, len, ResourceLimits::default())
    }

    /// Opens a QZT reader over a positioned source with explicit resource limits.
    pub fn open_read_at_with_limits(source: R, len: u64, limits: ResourceLimits) -> Result<Self> {
        let details = open_skeleton_details_read_at(&source, len, limits)?;
        Ok(Self {
            source,
            len,
            details,
        })
    }

    /// Returns the wrapped positioned source.
    pub fn into_inner(self) -> R {
        self.source
    }

    /// Returns immutable summary metadata without decoding content chunks.
    #[must_use]
    pub fn info(&self) -> QztInfo {
        QztInfo {
            container_id: self.details.summary.container_id,
            original_size: self.details.summary.original_size,
            chunk_count: self.details.summary.chunk_count,
            line_count: self.details.summary.line_count,
        }
    }

    /// Decodes the complete original content into `writer` in logical order.
    ///
    /// # Errors
    ///
    /// Returns an integrity, decompression, range, resource-limit, source I/O,
    /// or output I/O error when a chunk cannot be restored or written.
    pub fn export_to<W: Write>(&self, mut writer: W) -> Result<()> {
        for entry in &self.details.chunk_entries {
            let decoded = self.decode_entry(entry)?;
            writer
                .write_all(&decoded)
                .map_err(|error| QztError::Io(error.kind()))?;
        }
        Ok(())
    }

    /// Decodes and returns the complete original content.
    ///
    /// # Errors
    ///
    /// Returns an integrity, decompression, range, resource-limit, or source I/O
    /// error when any chunk cannot be restored.
    pub fn export_all(&self) -> Result<Vec<u8>> {
        let mut output = Vec::new();
        self.export_to(&mut output)?;
        Ok(output)
    }

    /// Restores an exact logical byte range, reading only intersecting chunks.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::LogicalRangeOutOfBounds`] for an invalid range, or an
    /// integrity, decompression, resource-limit, or source I/O error.
    pub fn read_range(&self, offset: u64, length: u64) -> Result<Vec<u8>> {
        read_range_from_entries(
            &self.details.chunk_entries,
            self.details.summary.original_size,
            offset,
            length,
            |entry| self.decode_entry(entry),
        )
    }

    /// Restores an exact logical byte range and reports the chunk work performed.
    ///
    /// The compressed-byte metric covers positioned reads of intersecting chunk
    /// payloads and intentionally excludes metadata consumed by [`Self::open_read_at`].
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::read_range`].
    pub fn read_range_with_metrics(&self, offset: u64, length: u64) -> Result<RangeReadReport> {
        read_range_with_metrics_from_entries(
            &self.details.chunk_entries,
            self.details.summary.original_size,
            offset,
            length,
            |entry| self.decode_entry(entry),
        )
    }

    /// Restores a logical byte range and requires valid UTF-8 text boundaries.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::InvalidUtf8Boundary`] for incomplete UTF-8, plus the
    /// errors documented by [`Self::read_range`].
    pub fn read_text_range(&self, offset: u64, length: u64) -> Result<String> {
        let bytes = self.read_range(offset, length)?;
        String::from_utf8(bytes).map_err(|_| QztError::InvalidUtf8Boundary)
    }

    /// Restores a logical byte range and verifies it against `expected`.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::VerifiedChecksumMismatch`] when restored bytes do not
    /// match, plus the errors documented by [`Self::read_range`].
    pub fn read_range_verified(
        &self,
        offset: u64,
        length: u64,
        expected: &Checksum,
    ) -> Result<Vec<u8>> {
        let bytes = self.read_range(offset, length)?;
        verify_expected_checksum(&bytes, expected)?;
        Ok(bytes)
    }

    /// Restores several logical byte ranges and verifies each against its
    /// checksum, decoding each chunk at most once per call.
    ///
    /// Returns one `Vec<u8>` per input range, in input order. Each output equals
    /// what [`Self::read_range_verified`] returns for the same range. Ranges may
    /// be unsorted, overlapping or repeated; zero-length ranges are allowed.
    ///
    /// Before decoding anything, the call checks each range in input order: its
    /// bounds, then its checksum algorithm, then, for a zero-length range, its
    /// checksum. It then reads the union of the non-empty ranges in ascending
    /// offset order through one single-chunk decode cache, so each chunk is
    /// decoded at most once per call even when several ranges share it.
    /// Per-chunk decode limits are the same as for [`Self::read_range`]; there
    /// is no limit on the total bytes returned, which is the sum of the range
    /// lengths.
    ///
    /// # Errors
    ///
    /// Fails closed: on any error the call returns that error and no bytes.
    ///
    /// - [`QztError::LogicalRangeOutOfBounds`] when a range's `offset + length`
    ///   overflows or ends past the original content size.
    /// - [`QztError::ContainerCorrupt`] when a range's checksum algorithm is not
    ///   `"blake3"`, including for zero-length ranges and valid containers.
    /// - [`QztError::VerifiedChecksumMismatch`] when a range's restored bytes,
    ///   or the empty bytes of a zero-length range, do not match its checksum.
    /// - The errors [`Self::read_range`] returns while decoding a chunk.
    ///
    /// The pre-decode checks above stop at the first failing range in input
    /// order. Decode errors and checksum mismatches for non-empty ranges can
    /// only occur after every range passed those checks; when several exist,
    /// which one is returned is unspecified.
    pub fn read_ranges_verified(&self, ranges: &[VerifiedRange]) -> Result<Vec<Vec<u8>>> {
        read_ranges_verified_from_entries(
            &self.details.chunk_entries,
            self.details.summary.original_size,
            ranges,
            |entry| self.decode_entry(entry),
        )
    }

    /// Returns the stored Document Index entries in the order they are stored.
    ///
    /// Returns `None` when the container has no Document Index. Entries are not
    /// sorted: the writer keeps caller-supplied order, so `logical_offset` need
    /// not increase and ranges may overlap. This accessor reads and decodes no
    /// content chunk.
    ///
    /// Open checks only the Document Index block (block checksum, deterministic
    /// CBOR schema, container binding and unique `doc_id`s; see
    /// [`IndexVerificationStatus::StoredBlockVerified`]). Entry values such as
    /// logical and chunk ranges, line coordinates, `doc_id_hash` and `checksum`
    /// are returned as stored and are not checked against the content.
    ///
    /// For an untrusted container, [`Self::verify`] with [`VerifyLevel::Deep`]
    /// checks each entry's `doc_id_hash`, document `checksum`, logical range
    /// bounds and chunk range, but only bounds-checks line coordinates.
    /// [`Self::read_range_verified`] checks the bytes restored from the
    /// requested range against the caller's expected checksum. It does not
    /// verify the range's original position or any other entry metadata. If
    /// you pass the entry's `logical_offset`, `byte_length` and `checksum`,
    /// success shows only that the bytes at that range match the stored
    /// checksum.
    #[must_use]
    pub fn documents(&self) -> Option<&[DocumentEntry]> {
        document_entries(&self.details)
    }

    /// Returns the stored Document Index entry for `doc_id`.
    ///
    /// Returns `None` when the container has no Document Index or no entry has
    /// exactly this `doc_id`. Resolves the same entry as [`Self::read_document`]
    /// and decodes no content chunk.
    #[must_use]
    pub fn document(&self, doc_id: &str) -> Option<&DocumentEntry> {
        lookup_document(&self.details, doc_id)
    }

    /// Restores the exact original bytes associated with `doc_id`.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::DocumentNotFound`] when the document is absent, plus
    /// the errors documented by [`Self::read_range`].
    pub fn read_document(&self, doc_id: &str) -> Result<Vec<u8>> {
        let document = find_document(&self.details, doc_id)?;
        self.read_range(document.logical_offset, document.byte_length)
    }

    /// Restores a document and verifies it against a caller-supplied checksum.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::VerifiedChecksumMismatch`] on checksum disagreement,
    /// plus the errors documented by [`Self::read_document`].
    pub fn read_document_verified(&self, doc_id: &str, expected: &Checksum) -> Result<Vec<u8>> {
        let bytes = self.read_document(doc_id)?;
        verify_expected_checksum(&bytes, expected)?;
        Ok(bytes)
    }

    /// Restores one zero-based logical line as original bytes, including its line ending when present.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::LineOutOfRange`] when unavailable, or an integrity,
    /// decompression, resource-limit, or source I/O error.
    pub fn read_line_raw(&self, line_zero_based: u64) -> Result<Vec<u8>> {
        self.read_lines_raw(line_zero_based, line_zero_based)
    }

    /// Restores the inclusive zero-based line interval, preserving original line endings.
    /// Each overlapping chunk is decoded at most once. The result is buffered in memory.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::LineOutOfRange`] for a reversed or unavailable interval,
    /// or the same restoration errors as [`Self::read_line_raw`].
    pub fn read_lines_raw(&self, first: u64, last: u64) -> Result<Vec<u8>> {
        read_lines_from_entries(&self.details, first, last, |entry| self.decode_entry(entry))
    }

    /// Restores one zero-based logical line as UTF-8 text, including its line ending when present.
    ///
    /// # Errors
    ///
    /// Returns [`QztError::InvalidUtf8`] for invalid text, plus the errors
    /// documented by [`Self::read_line_raw`].
    pub fn read_line_text(&self, line_zero_based: u64) -> Result<String> {
        String::from_utf8(self.read_line_raw(line_zero_based)?).map_err(|_| QztError::InvalidUtf8)
    }

    /// Verifies the positioned container at the requested integrity level.
    ///
    /// # Errors
    ///
    /// Returns the first structural, checksum, decompression, range,
    /// resource-limit, or source I/O failure encountered at `level`.
    pub fn verify(&self, level: VerifyLevel) -> Result<VerifyReport> {
        match level {
            VerifyLevel::Quick => Ok(report_for_level(&self.details, level, 0)),
            VerifyLevel::Normal => self.verify_normal(),
            VerifyLevel::Deep => self.verify_deep(),
        }
    }

    fn verify_normal(&self) -> Result<VerifyReport> {
        for entry in &self.details.chunk_entries {
            // Normal verification needs only the compressed checksum. Stream it
            // so large but valid chunks do not require a second chunk-sized Vec.
            let end = checked_physical_end(entry.physical_offset, entry.compressed_size)?;
            let actual = self.hash_physical_range(entry.physical_offset, end)?;
            if actual.value != entry.compressed_checksum_blake3 {
                return Err(QztError::CompressedChunkChecksumMismatch);
            }
        }

        if let Some(expected) = &self.details.footer_payload.container_checksum {
            let actual = self.hash_physical_prefix(self.details.footer_payload_offset)?;
            if actual != *expected {
                return Err(QztError::ContainerCorrupt);
            }
        }

        Ok(report_for_level(&self.details, VerifyLevel::Normal, 0))
    }

    fn verify_deep(&self) -> Result<VerifyReport> {
        self.verify_normal()?;
        verify_deep_entries(&self.details, |entry| self.decode_entry(entry))
    }

    /// Range read that reuses `cache` across calls so consecutive reads in the
    /// same chunk decode it only once. Used by search hit verification.
    pub(crate) fn read_range_cached(
        &self,
        offset: u64,
        length: u64,
        cache: &mut ChunkDecodeCache,
    ) -> Result<Vec<u8>> {
        read_range_from_entries_cached(
            &self.details.chunk_entries,
            self.details.summary.original_size,
            offset,
            length,
            cache,
            |entry| self.decode_entry(entry),
        )
    }

    /// Parsed structural details (metadata, chunk table, indexes).
    ///
    /// Exposed for the CLI and search wiring; not part of the documented
    /// stable surface.
    #[doc(hidden)]
    pub fn skeleton_details(&self) -> &SkeletonDetails {
        &self.details
    }

    /// BLAKE3-256 of the Footer Payload:
    /// `[footer_payload_offset, footer_payload_offset + footer_payload_size)`,
    /// the range Core Spec §6.1 defines and §9.1 checks against the Footer
    /// Trailer digest.
    ///
    /// This is the value a QZI sidecar built from this container stores in
    /// `source_qzt_footer_checksum`, so a caller can bind derived data to this
    /// container the same way sidecars do. It always equals the Footer Payload
    /// digest stored in the Footer Trailer, whatever the physical block order
    /// and whatever bytes lie between the Footer Payload and the Trailer. It is
    /// not a hash of the whole container and does not by itself prove any byte
    /// outside the Footer Payload.
    ///
    /// The digest is the one computed and checked against the Trailer when the
    /// reader was opened; this call does no I/O and no hashing. The Footer
    /// Payload size is capped at open by
    /// [`ResourceLimits::max_index_block_size`](crate::ResourceLimits).
    ///
    /// # Errors
    ///
    /// None at present: every successful open has already verified the digest.
    /// The method returns `Result` so its signature stays the one published in
    /// 0.1.0-pre.7.
    pub fn footer_checksum(&self) -> Result<Checksum> {
        Ok(self.details.footer_payload_checksum.clone())
    }

    pub(crate) fn decode_entry(&self, entry: &ChunkEntry) -> Result<Vec<u8>> {
        let compressed = self.read_physical(PhysicalRange::new(
            entry.physical_offset,
            entry.compressed_size,
        ))?;
        decode_compressed_entry(entry, &compressed, &self.details.dictionaries)
    }

    fn read_physical(&self, range: PhysicalRange) -> Result<Vec<u8>> {
        let end = checked_physical_end(range.offset, range.size)?;
        if end > self.len {
            return Err(QztError::PhysicalRangeOutOfBounds);
        }
        let len = u64_to_usize(range.size)?;
        let mut bytes = vec![0_u8; len];
        self.source
            .read_exact_at(range.offset, &mut bytes)
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::UnexpectedEof => QztError::UnexpectedEof,
                _ => QztError::ContainerCorrupt,
            })?;
        Ok(bytes)
    }

    fn hash_physical_prefix(&self, end: u64) -> Result<Checksum> {
        self.hash_physical_range(0, end)
    }

    fn hash_physical_range(&self, start: u64, end: u64) -> Result<Checksum> {
        if end > self.len || start > end {
            return Err(QztError::PhysicalRangeOutOfBounds);
        }
        let hasher = hash_read_at_range(&self.source, start, end - start).map_err(|error| {
            match error.kind() {
                std::io::ErrorKind::UnexpectedEof => QztError::UnexpectedEof,
                _ => QztError::ContainerCorrupt,
            }
        })?;
        Ok(Checksum::from_hasher(&hasher))
    }
}

#[cfg(unix)]
impl QztFileReader<File> {
    /// Opens a QZT file from a filesystem path.
    pub fn open_path(path: impl AsRef<Path>) -> Result<Self> {
        let (file, len) =
            open_file_with_len(path).map_err(|error| QztError::Io(error.kind()))?;
        Self::open_read_at(file, len)
    }
}

#[cfg(windows)]
impl QztFileReader<Mutex<File>> {
    /// Opens a QZT file from a filesystem path.
    pub fn open_path(path: impl AsRef<Path>) -> Result<Self> {
        let (file, len) =
            open_file_with_len(path).map_err(|error| QztError::Io(error.kind()))?;
        Self::open_read_at(Mutex::new(file), len)
    }
}

/// Single-entry cache of the most recently decoded chunk.
///
/// Range reads decode whole chunks so the per-chunk checksums can be verified
/// before any byte is returned. Callers that issue many small range reads in
/// ascending order (for example search hit verification over sorted granules)
/// reuse one cache across calls so each chunk is decoded at most once instead
/// of once per read.
pub(crate) struct ChunkDecodeCache {
    chunk_id: Option<u64>,
    decoded: Vec<u8>,
    physical_decoded_bytes: u64,
    decoded_chunks: u64,
    compressed_bytes: u64,
}

impl ChunkDecodeCache {
    pub(crate) fn new() -> Self {
        Self {
            chunk_id: None,
            decoded: Vec::new(),
            physical_decoded_bytes: 0,
            decoded_chunks: 0,
            compressed_bytes: 0,
        }
    }

    /// Total uncompressed bytes decoded through this cache (cache misses only).
    pub(crate) fn physical_decoded_bytes(&self) -> u64 {
        self.physical_decoded_bytes
    }

    pub(crate) fn decoded_chunks(&self) -> u64 {
        self.decoded_chunks
    }

    /// Preflights one verified granule against the cache's actual one-entry
    /// eviction policy. A cache hit is free; returning a cap leaves the cache
    /// and the underlying reader untouched.
    pub(crate) fn search_limit_for_span(
        &self,
        entries: &[ChunkEntry],
        chunk_start: u64,
        chunk_end: u64,
        max_bytes: u64,
        max_chunks: u64,
    ) -> Result<Option<&'static str>> {
        let start = u64_to_usize(chunk_start)?;
        let end = u64_to_usize(chunk_end)?;
        let span = entries.get(start..end).ok_or(QztError::ChunkTableInvalid)?;
        let mut cached = self.chunk_id;
        let mut bytes = self.physical_decoded_bytes;
        let mut chunks = self.decoded_chunks;
        for entry in span {
            if cached != Some(entry.chunk_id) {
                bytes = bytes.checked_add(entry.uncompressed_size)
                    .ok_or(QztError::ResourceLimitExceeded)?;
                if bytes > max_bytes {
                    return Ok(Some("max_physical_decoded_bytes"));
                }
                chunks = chunks.checked_add(1).ok_or(QztError::ResourceLimitExceeded)?;
                if chunks > max_chunks {
                    return Ok(Some("max_physical_decoded_chunks"));
                }
                cached = Some(entry.chunk_id);
            }
        }
        Ok(None)
    }

    fn decoded_entry(
        &mut self,
        entry: &ChunkEntry,
        decode_entry: &mut impl FnMut(&ChunkEntry) -> Result<Vec<u8>>,
    ) -> Result<&[u8]> {
        if self.chunk_id != Some(entry.chunk_id) {
            self.decoded = decode_entry(entry)?;
            self.chunk_id = Some(entry.chunk_id);
            // Integrity is defined over complete chunks, so these metrics count
            // the full verified unit rather than only the caller-visible slice.
            self.physical_decoded_bytes = self
                .physical_decoded_bytes
                .checked_add(entry.uncompressed_size)
                .ok_or(QztError::ResourceLimitExceeded)?;
            self.decoded_chunks = self
                .decoded_chunks
                .checked_add(1)
                .ok_or(QztError::ResourceLimitExceeded)?;
            self.compressed_bytes = self
                .compressed_bytes
                .checked_add(entry.compressed_size)
                .ok_or(QztError::ResourceLimitExceeded)?;
        }
        Ok(&self.decoded)
    }
}

#[cfg(test)]
mod search_cache_budget_tests {
    use super::*;

    #[test]
    fn hits_are_free_and_evicted_chunks_are_charged_again() {
        let entries = (0..2).map(|id| ChunkEntry {
            chunk_id: id,
            physical_offset: 0,
            compressed_size: 1,
            logical_offset: id * 4,
            uncompressed_size: 4,
            first_line: 0,
            line_count: 0,
            dictionary_id: 0,
            flags: 0,
            compressed_checksum_blake3: [0; 32],
            uncompressed_checksum_blake3: [0; 32],
        }).collect::<Vec<_>>();
        let mut cache = ChunkDecodeCache::new();
        let decodes = std::cell::Cell::new(0);
        let mut decode = |_: &ChunkEntry| {
            decodes.set(decodes.get() + 1);
            Ok(vec![0; 4])
        };
        cache.decoded_entry(&entries[0], &mut decode).expect("A");
        cache.decoded_entry(&entries[0], &mut decode).expect("A hit");
        assert_eq!(decodes.get(), 1);
        assert_eq!(cache.search_limit_for_span(&entries, 0, 1, 4, 1).expect("preflight"), None);
        cache.decoded_entry(&entries[1], &mut decode).expect("B");
        assert_eq!(cache.search_limit_for_span(&entries, 0, 1, 8, 2).expect("preflight"), Some("max_physical_decoded_bytes"));
        assert_eq!(decodes.get(), 2, "rejected re-decode did not start");
        assert_eq!(cache.search_limit_for_span(&entries, 0, 1, 12, 2).expect("preflight"), Some("max_physical_decoded_chunks"));
        cache.decoded_entry(&entries[0], &mut decode).expect("A again");
        assert_eq!(decodes.get(), 3);
        assert_eq!(cache.physical_decoded_bytes(), 12);
        assert_eq!(cache.decoded_chunks(), 3);
    }
}

fn read_range_from_entries(
    entries: &[ChunkEntry],
    original_size: u64,
    offset: u64,
    length: u64,
    decode_entry: impl FnMut(&ChunkEntry) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    Ok(read_range_with_metrics_from_entries(
        entries,
        original_size,
        offset,
        length,
        decode_entry,
    )?
    .bytes)
}

fn read_range_with_metrics_from_entries(
    entries: &[ChunkEntry],
    original_size: u64,
    offset: u64,
    length: u64,
    decode_entry: impl FnMut(&ChunkEntry) -> Result<Vec<u8>>,
) -> Result<RangeReadReport> {
    let mut cache = ChunkDecodeCache::new();
    let bytes = read_range_from_entries_cached(
        entries,
        original_size,
        offset,
        length,
        &mut cache,
        decode_entry,
    )?;
    Ok(RangeReadReport {
        bytes,
        metrics: RangeReadMetrics {
            decoded_chunks: cache.decoded_chunks,
            decoded_bytes: cache.physical_decoded_bytes,
            compressed_bytes: cache.compressed_bytes,
        },
    })
}

fn read_range_from_entries_cached(
    entries: &[ChunkEntry],
    original_size: u64,
    offset: u64,
    length: u64,
    cache: &mut ChunkDecodeCache,
    mut decode_entry: impl FnMut(&ChunkEntry) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    let end = checked_logical_end(offset, length)?;
    if end > original_size {
        return Err(QztError::LogicalRangeOutOfBounds);
    }
    if length == 0 {
        return Ok(Vec::new());
    }

    let mut output = Vec::new();
    let mut index = chunk_index_for_logical_offset(entries, offset)?;
    while let Some(entry) = entries.get(index) {
        let chunk_end = checked_logical_end(entry.logical_offset, entry.uncompressed_size)?;
        if entry.logical_offset >= end {
            break;
        }

        let decoded = cache.decoded_entry(entry, &mut decode_entry)?;
        let copy_start = offset.max(entry.logical_offset);
        let copy_end = end.min(chunk_end);
        let local_start = u64_to_usize(copy_start - entry.logical_offset)?;
        let local_end = u64_to_usize(copy_end - entry.logical_offset)?;
        output.extend_from_slice(&decoded[local_start..local_end]);
        index += 1;
    }

    if usize_to_u64(output.len())? != length {
        return Err(QztError::ContainerCorrupt);
    }

    Ok(output)
}

/// Batch form of `read_range_verified`. Validates every range before any
/// decode, then reads the merged union of the ranges in ascending order through
/// one `ChunkDecodeCache`. The merged spans are disjoint and ascending, so the
/// only chunk two spans can share is the last chunk of one span and the first
/// chunk of the next, which is still cached; each chunk is decoded at most once.
fn read_ranges_verified_from_entries(
    entries: &[ChunkEntry],
    original_size: u64,
    ranges: &[VerifiedRange],
    mut decode_entry: impl FnMut(&ChunkEntry) -> Result<Vec<u8>>,
) -> Result<Vec<Vec<u8>>> {
    for range in ranges {
        if checked_logical_end(range.offset, range.length)? > original_size {
            return Err(QztError::LogicalRangeOutOfBounds);
        }
        if range.length == 0 {
            verify_expected_checksum(&[], &range.checksum)?;
        } else if range.checksum.algorithm != crate::schema::CHECKSUM_ALGORITHM_BLAKE3 {
            return Err(QztError::ContainerCorrupt);
        }
    }

    let mut order: Vec<usize> = (0..ranges.len()).filter(|&i| ranges[i].length > 0).collect();
    order.sort_by_key(|&i| (ranges[i].offset, ranges[i].length));

    let mut cache = ChunkDecodeCache::new();
    let mut outputs: Vec<Vec<u8>> = vec![Vec::new(); ranges.len()];
    let mut next = 0;
    while next < order.len() {
        let span_start = ranges[order[next]].offset;
        let mut span_end = span_start + ranges[order[next]].length;
        let mut last = next + 1;
        while let Some(&index) = order.get(last) {
            if ranges[index].offset > span_end {
                break;
            }
            span_end = span_end.max(ranges[index].offset + ranges[index].length);
            last += 1;
        }
        let span = read_range_from_entries_cached(
            entries,
            original_size,
            span_start,
            span_end - span_start,
            &mut cache,
            &mut decode_entry,
        )?;
        for &index in &order[next..last] {
            let range = &ranges[index];
            let local_start = u64_to_usize(range.offset - span_start)?;
            let local_end = u64_to_usize(range.offset + range.length - span_start)?;
            let bytes = &span[local_start..local_end];
            verify_expected_checksum(bytes, &range.checksum)?;
            outputs[index] = bytes.to_vec();
        }
        next = last;
    }

    Ok(outputs)
}

fn read_lines_from_entries(
    details: &SkeletonDetails,
    first: u64,
    last: u64,
    mut decode_entry: impl FnMut(&ChunkEntry) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    if first > last || last >= details.summary.line_count {
        return Err(QztError::LineOutOfRange);
    }

    let start_index = line_start_chunk_index(&details.chunk_entries, first)?;
    let mut next_start = first;
    let mut continued = false;
    let mut output = Vec::new();
    for (index, entry) in details.chunk_entries.iter().enumerate().skip(start_index) {
        // Open checks table continuity, but only decoded bytes can confirm the boundary.
        let starts_mid_line = entry.flags & STARTS_WITH_LINE_CONTINUATION != 0;
        if index != start_index && (entry.first_line != next_start || starts_mid_line != continued) {
            return Err(QztError::ChunkTableInvalid);
        }
        let decoded = decode_entry(entry)?;
        let start = if index == start_index {
            let local = u64_to_usize(first - entry.first_line)?;
            if let Some(dense) = &details.dense_line_index {
                u64_to_usize(dense.line_start_offset(index, local)?)?
            } else {
                line_starts(&decoded, entry.flags)
                    .nth(local)
                    .ok_or(QztError::LineOutOfRange)?
            }
        } else {
            0
        };

        // Only LF ends a line. A line can span chunks and CRLF must stay intact.
        let bytes = decoded.get(start..).ok_or(QztError::ChunkTableInvalid)?;
        if index == start_index
            && ((start == 0 && starts_mid_line) || (start > 0 && decoded[start - 1] != b'\n'))
        {
            return Err(QztError::ChunkTableInvalid);
        }
        let mut offset = start;
        for part in bytes.split_inclusive(|&byte| byte == b'\n') {
            if !continued {
                let local = next_start - entry.first_line;
                if local >= entry.line_count {
                    return Err(QztError::ChunkTableInvalid);
                }
                if let Some(dense) = &details.dense_line_index {
                    let declared = dense.line_start_offset(index, u64_to_usize(local)?)?;
                    if declared != usize_to_u64(offset)? {
                        return Err(QztError::ChunkTableInvalid);
                    }
                }
                next_start += 1;
            }
            offset += part.len();
            continued = !part.ends_with(b"\n");
            if !continued && next_start > last {
                output.extend_from_slice(&decoded[start..offset]);
                return Ok(output);
            }
        }
        output.extend_from_slice(bytes);
    }

    // Only the last, non-empty line may lack a terminating LF.
    if continued && next_start == last + 1 && next_start == details.summary.line_count {
        Ok(output)
    } else {
        Err(QztError::ChunkTableInvalid)
    }
}

#[test]
fn line_ranges_reject_misplaced_line_starts() {
    let mut options = crate::WriterOptions::default();
    options.chunker.target_chunk_size = 4;
    options.chunker.max_chunk_size = 4;
    let data = crate::WriterBuilder::new().options(options).pack(b"abc\nb\nc\n").unwrap();
    let mut reader = QztReader::open(&data).unwrap();
    assert_eq!(reader.details.chunk_entries.len(), 2);
    assert_eq!(reader.read_lines_raw(0, 1).unwrap(), b"abc\nb\n");

    // Preserve the total and first_line continuity, but declare a start in the wrong chunk.
    let chunks = &mut reader.details.chunk_entries;
    chunks[0].line_count = 2;
    chunks[1].first_line = 2;
    chunks[1].line_count = 1;
    assert_eq!(reader.read_lines_raw(0, 1), Err(QztError::ChunkTableInvalid));

    let mut reader = QztReader::open(data).unwrap();
    reader.details.chunk_entries[1].flags = STARTS_WITH_LINE_CONTINUATION;
    assert_eq!(reader.read_lines_raw(0, 1), Err(QztError::ChunkTableInvalid));
}

#[test]
fn line_ranges_check_dense_offsets_inside_the_requested_interval() {
    let data = crate::WriterBuilder::new().dense_line_index(true).pack(b"a\nbc\nd\n").unwrap();
    let mut reader = QztReader::open(data).unwrap();
    let dense = reader.details.dense_line_index.as_mut().unwrap();
    dense.entries[0].line_start_offsets[1] = 3;
    assert_eq!(reader.read_lines_raw(0, 1), Err(QztError::ChunkTableInvalid));
    assert_eq!(reader.read_line_raw(1), Err(QztError::ChunkTableInvalid));
}

fn verify_deep_entries(
    details: &SkeletonDetails,
    mut decode_entry: impl FnMut(&ChunkEntry) -> Result<Vec<u8>>,
) -> Result<VerifyReport> {
    let mut original_hasher = blake3::Hasher::new();
    let mut text = StreamingTextAnalysis::new();
    let mut document_hasher = details.document_index.as_ref().map(DocumentHasher::new);
    let mut decoded_bytes = 0_u64;

    for (chunk_index, entry) in details.chunk_entries.iter().enumerate() {
        let expected_flags = if entry.logical_offset > 0 && text.previous_byte != Some(b'\n') {
            STARTS_WITH_LINE_CONTINUATION
        } else {
            0
        };
        if entry.flags != expected_flags {
            return Err(QztError::ChunkTableInvalid);
        }
        if entry.first_line != text.line_starts_seen {
            return Err(QztError::ChunkTableInvalid);
        }

        let decoded = decode_entry(entry)?;
        std::str::from_utf8(&decoded).map_err(|_| QztError::InvalidUtf8)?;
        if let Some(dense) = &details.dense_line_index {
            dense.verify_chunk(chunk_index, &decoded, entry.flags)?;
        }

        let chunk_line_count = line_start_count(&decoded, entry.flags)?;
        if entry.line_count != chunk_line_count {
            return Err(QztError::ChunkTableInvalid);
        }

        original_hasher.update(&decoded);
        text.update(&decoded, chunk_line_count)?;
        if let Some(hasher) = document_hasher.as_mut() {
            hasher.feed(entry.logical_offset, &decoded)?;
        }
        decoded_bytes = decoded_bytes
            .checked_add(usize_to_u64(decoded.len())?)
            .ok_or(QztError::ResourceLimitExceeded)?;
    }

    if decoded_bytes != details.summary.original_size {
        return Err(QztError::ChunkSizeMismatch);
    }
    let original_checksum = Checksum::from_hasher(&original_hasher);
    if original_checksum != details.metadata.original_checksum {
        return Err(QztError::UncompressedChunkChecksumMismatch);
    }
    if text.line_starts_seen != details.metadata.line_count {
        return Err(QztError::ContainerCorrupt);
    }
    if text.newline_mode() != details.metadata.newline_mode {
        return Err(QztError::NewlineModeMismatch);
    }

    if let Some(document_index) = &details.document_index {
        let document_hashes = document_hasher
            .map(DocumentHasher::finish)
            .unwrap_or_default();
        verify_document_index_ranges(
            document_index,
            details.summary.original_size,
            details.metadata.line_count,
            &details.chunk_entries,
            &document_hashes,
        )?;
    }

    Ok(report_for_level(details, VerifyLevel::Deep, decoded_bytes))
}

#[cfg(feature = "internal-testing")]
thread_local! {
    static CHUNK_DECODES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Return and reset QZT decompression calls on this benchmark thread.
#[cfg(feature = "internal-testing")]
pub fn take_chunk_decodes() -> u64 {
    CHUNK_DECODES.with(std::cell::Cell::take)
}

fn decode_compressed_entry(
    entry: &ChunkEntry,
    compressed: &[u8],
    dictionaries: &[DictionaryEntry],
) -> Result<Vec<u8>> {
    if Checksum::blake3(compressed).value != entry.compressed_checksum_blake3 {
        return Err(QztError::CompressedChunkChecksumMismatch);
    }

    let dictionary = if entry.dictionary_id == 0 {
        &[][..]
    } else {
        dictionaries
            .iter()
            .find(|dictionary| dictionary.dictionary_id == entry.dictionary_id)
            .map(|dictionary| dictionary.bytes.as_slice())
            .ok_or(QztError::MissingDictionary)?
    };
    #[cfg(feature = "internal-testing")]
    CHUNK_DECODES.with(|calls| calls.set(calls.get().saturating_add(1)));
    let decoded = decode_chunk(compressed, dictionary, entry.uncompressed_size)?;
    if usize_to_u64(decoded.len())? != entry.uncompressed_size {
        return Err(QztError::ChunkSizeMismatch);
    }
    if Checksum::blake3(&decoded).value != entry.uncompressed_checksum_blake3 {
        return Err(QztError::UncompressedChunkChecksumMismatch);
    }
    Ok(decoded)
}

fn document_entries(details: &SkeletonDetails) -> Option<&[DocumentEntry]> {
    details
        .document_index
        .as_ref()
        .map(|index| index.documents.as_slice())
}

fn lookup_document<'a>(details: &'a SkeletonDetails, doc_id: &str) -> Option<&'a DocumentEntry> {
    let position = *details.document_lookup.get(doc_id)?;
    document_entries(details)?.get(position)
}

fn find_document<'a>(details: &'a SkeletonDetails, doc_id: &str) -> Result<&'a DocumentEntry> {
    if details.document_index.is_none() {
        return Err(QztError::MissingRequiredBlock);
    }
    lookup_document(details, doc_id).ok_or(QztError::DocumentNotFound)
}

fn verify_expected_checksum(bytes: &[u8], expected: &Checksum) -> Result<()> {
    if expected.algorithm != crate::schema::CHECKSUM_ALGORITHM_BLAKE3 {
        return Err(QztError::ContainerCorrupt);
    }
    if Checksum::blake3(bytes) != *expected {
        return Err(QztError::VerifiedChecksumMismatch);
    }
    Ok(())
}

struct StreamingTextAnalysis {
    line_starts_seen: u64,
    lf_count: u64,
    crlf_count: u64,
    previous_byte: Option<u8>,
}

impl StreamingTextAnalysis {
    fn new() -> Self {
        Self {
            line_starts_seen: 0,
            lf_count: 0,
            crlf_count: 0,
            previous_byte: None,
        }
    }

    /// Adds one chunk whose line starts were already counted with
    /// [`line_start_count`], so the chunk is not scanned for them again.
    fn update(&mut self, decoded: &[u8], chunk_line_count: u64) -> Result<()> {
        self.line_starts_seen = self
            .line_starts_seen
            .checked_add(chunk_line_count)
            .ok_or(QztError::ResourceLimitExceeded)?;

        for byte in decoded {
            if *byte == b'\n' {
                if self.previous_byte == Some(b'\r') {
                    self.crlf_count = self
                        .crlf_count
                        .checked_add(1)
                        .ok_or(QztError::ResourceLimitExceeded)?;
                } else {
                    self.lf_count = self
                        .lf_count
                        .checked_add(1)
                        .ok_or(QztError::ResourceLimitExceeded)?;
                }
            }
            self.previous_byte = Some(*byte);
        }

        Ok(())
    }

    fn newline_mode(&self) -> &'static str {
        NewlineMode::from_counts(self.lf_count, self.crlf_count).as_str()
    }
}

fn line_start_chunk_index(entries: &[ChunkEntry], line_zero_based: u64) -> Result<usize> {
    let low = partition_by_end(entries, line_zero_based, |entry| {
        checked_logical_end(entry.first_line, entry.line_count)
    })?;

    let entry = entries.get(low).ok_or(QztError::LineOutOfRange)?;
    let line_end = checked_logical_end(entry.first_line, entry.line_count)?;
    if entry.first_line <= line_zero_based && line_zero_based < line_end {
        Ok(low)
    } else {
        Err(QztError::LineOutOfRange)
    }
}

fn verify_document_index_ranges(
    document_index: &crate::schema::DocumentIndex,
    original_size: u64,
    line_count: u64,
    chunk_entries: &[ChunkEntry],
    document_hashes: &HashMap<usize, [u8; 32]>,
) -> Result<()> {
    for (index, document) in document_index.documents.iter().enumerate() {
        let end = checked_logical_end(document.logical_offset, document.byte_length)?;
        if end > original_size {
            return Err(QztError::LogicalRangeOutOfBounds);
        }
        let line_end = checked_logical_end(document.first_line, document.line_count)?;
        if line_end > line_count {
            return Err(QztError::LineOutOfRange);
        }

        let mut expected_doc_hash = [0_u8; 16];
        let doc_hash = blake3::hash(document.doc_id.as_bytes());
        expected_doc_hash.copy_from_slice(&doc_hash.as_bytes()[..16]);
        if document.doc_id_hash != expected_doc_hash {
            return Err(QztError::ContainerCorrupt);
        }

        // Non-empty documents are hashed in a single pass during the deep-verify
        // chunk loop; empty documents need no decoded bytes.
        let actual = if document.byte_length == 0 {
            Checksum::blake3(&[])
        } else {
            let value = document_hashes
                .get(&index)
                .copied()
                .ok_or(QztError::ContainerCorrupt)?;
            Checksum::from_raw_bytes(value)
        };
        if actual != document.checksum {
            return Err(QztError::ContainerCorrupt);
        }

        let (chunk_start, chunk_end) =
            document_chunk_range(chunk_entries, document.logical_offset, document.byte_length)?;
        if document.chunk_start != chunk_start || document.chunk_end != chunk_end {
            return Err(QztError::ChunkTableInvalid);
        }
    }

    Ok(())
}

/// Chunk span `[chunk_start, chunk_end)` covering a logical document range.
///
/// Chunks are contiguous and ordered by logical offset, so the bounds are found
/// with two binary searches instead of an O(chunks) scan per document.
fn document_chunk_range(
    chunk_entries: &[ChunkEntry],
    offset: u64,
    length: u64,
) -> Result<(u64, u64)> {
    if length == 0 {
        return Ok((0, 0));
    }
    let end = checked_logical_end(offset, length)?;

    let first_index = chunk_index_for_logical_offset(chunk_entries, offset)?;
    let last_index = chunk_index_for_logical_offset(chunk_entries, end - 1)?;
    let first = chunk_entries
        .get(first_index)
        .ok_or(QztError::ChunkTableInvalid)?
        .chunk_id;
    let last = chunk_entries
        .get(last_index)
        .ok_or(QztError::ChunkTableInvalid)?
        .chunk_id;
    let last_exclusive = last.checked_add(1).ok_or(QztError::ChunkTableInvalid)?;
    Ok((first, last_exclusive))
}

/// Single-pass BLAKE3 hasher for document ranges, fed decoded chunks in logical
/// order during deep verify so document checksums never trigger a re-decode.
///
/// Documents are caller-supplied and may appear in any order or overlap, so the
/// non-empty entries are sorted by logical offset and activated as the covering
/// chunks arrive. Empty documents are verified separately without decoded bytes.
struct DocumentHasher {
    pending: Vec<PendingDocument>,
    next: usize,
    active: Vec<ActiveDocument>,
    results: HashMap<usize, [u8; 32]>,
}

struct PendingDocument {
    index: usize,
    start: u64,
    end: u64,
}

struct ActiveDocument {
    index: usize,
    start: u64,
    end: u64,
    hasher: blake3::Hasher,
}

impl DocumentHasher {
    fn new(document_index: &crate::schema::DocumentIndex) -> Self {
        let mut pending: Vec<PendingDocument> = document_index
            .documents
            .iter()
            .enumerate()
            .filter(|(_, document)| document.byte_length > 0)
            .map(|(index, document)| PendingDocument {
                index,
                start: document.logical_offset,
                end: document.logical_offset.saturating_add(document.byte_length),
            })
            .collect();
        pending.sort_by(|a, b| a.start.cmp(&b.start).then(a.index.cmp(&b.index)));
        Self {
            pending,
            next: 0,
            active: Vec::new(),
            results: HashMap::new(),
        }
    }

    fn feed(&mut self, chunk_offset: u64, decoded: &[u8]) -> Result<()> {
        let chunk_len = usize_to_u64(decoded.len())?;
        let chunk_end = chunk_offset
            .checked_add(chunk_len)
            .ok_or(QztError::ResourceLimitExceeded)?;

        while let Some(pending) = self.pending.get(self.next) {
            if pending.start >= chunk_end {
                break;
            }
            self.active.push(ActiveDocument {
                index: pending.index,
                start: pending.start,
                end: pending.end,
                hasher: blake3::Hasher::new(),
            });
            self.next += 1;
        }

        let mut still_active = Vec::with_capacity(self.active.len());
        for mut document in self.active.drain(..) {
            let lower = chunk_offset.max(document.start);
            let upper = chunk_end.min(document.end);
            if lower < upper {
                let local_start = u64_to_usize(lower - chunk_offset)?;
                let local_end = u64_to_usize(upper - chunk_offset)?;
                let slice = decoded
                    .get(local_start..local_end)
                    .ok_or(QztError::ContainerCorrupt)?;
                document.hasher.update(slice);
            }
            if document.end <= chunk_end {
                self.results
                    .insert(document.index, *document.hasher.finalize().as_bytes());
            } else {
                still_active.push(document);
            }
        }
        self.active = still_active;

        Ok(())
    }

    fn finish(self) -> HashMap<usize, [u8; 32]> {
        self.results
    }
}

#[cfg(test)]
mod document_hasher_tests {
    use super::*;
    use crate::schema::{Checksum, DocumentEntry, DocumentIndex};

    fn entry(doc_id: &str, data: &[u8], offset: u64, length: u64) -> DocumentEntry {
        let start = u64_to_usize(offset).expect("offset fits in usize in tests");
        let end = start + u64_to_usize(length).expect("length fits in usize in tests");
        DocumentEntry::new(
            doc_id,
            offset,
            length,
            0,
            0,
            0,
            0,
            Checksum::blake3(&data[start..end]),
        )
    }

    fn feed_in_chunks(
        index: &DocumentIndex,
        data: &[u8],
        chunk: usize,
    ) -> HashMap<usize, [u8; 32]> {
        let mut hasher = DocumentHasher::new(index);
        let mut offset = 0_usize;
        while offset < data.len() {
            let end = (offset + chunk).min(data.len());
            hasher
                .feed(offset as u64, &data[offset..end])
                .expect("feed should succeed");
            offset = end;
        }
        hasher.finish()
    }

    fn expected(data: &[u8], offset: u64, length: u64) -> [u8; 32] {
        let start = u64_to_usize(offset).expect("offset fits in usize in tests");
        let end = u64_to_usize(offset + length).expect("offset+length fits in usize in tests");
        *blake3::hash(&data[start..end]).as_bytes()
    }

    #[test]
    fn hashes_document_contained_in_a_single_chunk() {
        let data = b"hello world!!!!!";
        let index = DocumentIndex {
            container_id: [0; 16],
            documents: vec![entry("a", data, 6, 5)],
        };
        let results = feed_in_chunks(&index, data, 16);
        assert_eq!(results.get(&0).copied(), Some(expected(data, 6, 5)));
    }

    #[test]
    fn hashes_document_spanning_multiple_chunks() {
        let data = b"abcdefghijklmnopqrstuvwxyz0123456789";
        let index = DocumentIndex {
            container_id: [0; 16],
            documents: vec![entry("a", data, 2, 30)],
        };
        // Feed in 4-byte chunks so the document crosses several boundaries.
        let results = feed_in_chunks(&index, data, 4);
        assert_eq!(results.get(&0).copied(), Some(expected(data, 2, 30)));
    }

    #[test]
    fn hashes_out_of_order_documents_by_their_original_index() {
        let data = b"abcdefghijklmnopqrstuvwxyz012345";
        // Listed with the later range first; results must key by document index.
        let index = DocumentIndex {
            container_id: [0; 16],
            documents: vec![entry("late", data, 20, 12), entry("early", data, 0, 8)],
        };
        let results = feed_in_chunks(&index, data, 5);
        assert_eq!(results.get(&0).copied(), Some(expected(data, 20, 12)));
        assert_eq!(results.get(&1).copied(), Some(expected(data, 0, 8)));
    }

    #[test]
    fn hashes_overlapping_documents_independently() {
        let data = b"abcdefghijklmnop";
        let index = DocumentIndex {
            container_id: [0; 16],
            documents: vec![entry("wide", data, 0, 16), entry("inner", data, 4, 6)],
        };
        let results = feed_in_chunks(&index, data, 3);
        assert_eq!(results.get(&0).copied(), Some(expected(data, 0, 16)));
        assert_eq!(results.get(&1).copied(), Some(expected(data, 4, 6)));
    }

    #[test]
    fn empty_documents_are_excluded_from_results() {
        let data = b"abcdefgh";
        let index = DocumentIndex {
            container_id: [0; 16],
            documents: vec![entry("empty", data, 4, 0), entry("real", data, 0, 4)],
        };
        let results = feed_in_chunks(&index, data, 8);
        assert!(!results.contains_key(&0));
        assert_eq!(results.get(&1).copied(), Some(expected(data, 0, 4)));
    }
}

#[cfg(test)]
mod document_accessor_tests {
    use super::*;
    use crate::writer::{DocumentSpan, WriterBuilder, WriterOptions, pack_bytes};

    fn indexed_reader() -> QztReader {
        let container = WriterBuilder::new()
            .document_spans(vec![
                DocumentSpan::new("one", 0, 4),
                DocumentSpan::new("two", 4, 4),
            ])
            .pack(b"one\ntwo\n")
            .expect("pack indexed container");
        QztReader::open(container).expect("open indexed container")
    }

    #[test]
    fn accessor_and_read_document_resolve_the_same_entry() {
        let reader = indexed_reader();
        let entry = reader.document("two").expect("entry");
        let found = find_document(&reader.details, "two").expect("find");
        assert!(std::ptr::eq(entry, found));
        assert_eq!((entry.logical_offset, entry.byte_length), (4, 4));
        assert_eq!(reader.read_document("two").expect("read"), b"two\n");
        assert_eq!(reader.documents().map(<[DocumentEntry]>::len), Some(2));
    }

    #[test]
    fn missing_index_is_none_for_accessors_and_an_error_for_reads() {
        let container = pack_bytes(b"plain\n", WriterOptions::default()).expect("pack");
        let reader = QztReader::open(container).expect("open");
        assert_eq!(reader.documents(), None);
        assert_eq!(reader.document("one"), None);
        assert_eq!(
            find_document(&reader.details, "one"),
            Err(QztError::MissingRequiredBlock)
        );
    }

    #[test]
    fn unknown_id_is_none_for_accessors_and_not_found_for_reads() {
        let reader = indexed_reader();
        assert_eq!(reader.document("three"), None);
        assert_eq!(
            find_document(&reader.details, "three"),
            Err(QztError::DocumentNotFound)
        );
    }

    #[test]
    fn stale_lookup_position_is_none_rather_than_a_panic() {
        let mut reader = indexed_reader();
        reader.details.document_lookup.insert("ghost".to_owned(), 99);
        assert_eq!(reader.document("ghost"), None);
        assert_eq!(
            find_document(&reader.details, "ghost"),
            Err(QztError::DocumentNotFound)
        );
    }
}

#[cfg(test)]
mod footer_checksum_tests {
    use super::*;
    use crate::fixed::{FooterTrailer, Header};
    use crate::format::{FOOTER_TRAILER_LEN, HEADER_LEN};
    use crate::schema::{BlockDescriptor, BlockRef, FooterPayload, IndexRoot};
    use crate::sidecar::{QziFileSidecar, QziSidecar, SidecarIndexKind, build_search_sidecar};
    use crate::writer::{WriterOptions, pack_bytes};
    use std::sync::atomic::{AtomicU64, Ordering};

    const PADDING_LEN: usize = 1;

    fn trailer_of(container: &[u8]) -> FooterTrailer {
        FooterTrailer::decode(&container[container.len() - FOOTER_TRAILER_LEN..])
            .expect("decode trailer")
    }

    fn payload_range(trailer: &FooterTrailer) -> std::ops::Range<usize> {
        let start = usize::try_from(trailer.footer_payload_offset).expect("offset");
        start..start + usize::try_from(trailer.footer_payload_size).expect("size")
    }

    /// The binding range used before #360: Footer Payload offset up to the
    /// Trailer.
    fn pre_360_binding(container: &[u8]) -> Checksum {
        let start = payload_range(&trailer_of(container)).start;
        Checksum::blake3(&container[start..container.len() - FOOTER_TRAILER_LEN])
    }

    /// Asserts both readers and both QZI sidecar openers bind `container` to
    /// BLAKE3 of exactly the Footer Payload range, and returns that checksum.
    fn assert_binds_payload_only(container: &[u8]) -> Checksum {
        let trailer = trailer_of(container);
        let payload = Checksum::blake3(&container[payload_range(&trailer)]);
        assert_eq!(payload.value, trailer.footer_payload_checksum_blake3);

        let reader = QztReader::open(container).expect("open in-memory");
        reader.verify(VerifyLevel::Deep).expect("deep verify");
        let file = QztFileReader::open_read_at(container, container.len() as u64)
            .expect("open read_at");
        assert_eq!(reader.footer_checksum().expect("in-memory checksum"), payload);
        assert_eq!(file.footer_checksum().expect("read_at checksum"), payload);

        let sidecar_bytes =
            build_search_sidecar(container, SidecarIndexKind::Token).expect("build sidecar");
        let sidecar = QziSidecar::open(container, &sidecar_bytes).expect("open sidecar");
        assert_eq!(sidecar.manifest.source_qzt_footer_checksum, payload);
        QziFileSidecar::open_read_at(sidecar_bytes.as_slice(), sidecar_bytes.len() as u64, &file)
            .expect("open file sidecar");
        payload
    }

    /// Rebuilds `container` with `PADDING_LEN` zero bytes between the Footer
    /// Payload and the Trailer. `final_file_size` and the Trailer digest are
    /// updated so the result is still a container the readers accept.
    fn pad_before_trailer(container: &[u8]) -> Vec<u8> {
        let trailer = trailer_of(container);
        let range = payload_range(&trailer);
        assert_eq!(range.end, container.len() - FOOTER_TRAILER_LEN, "writer output is adjacent");
        let mut payload = FooterPayload::decode(&container[range.clone()]).expect("decode payload");
        let mut payload_bytes = payload.encode().expect("encode payload");
        loop {
            let file_len = range.start + payload_bytes.len() + PADDING_LEN + FOOTER_TRAILER_LEN;
            payload.final_file_size = file_len as u64;
            let next = payload.encode().expect("encode payload");
            if next == payload_bytes {
                break;
            }
            payload_bytes = next;
        }
        let padded_trailer = FooterTrailer {
            footer_payload_offset: trailer.footer_payload_offset,
            footer_payload_size: payload_bytes.len() as u64,
            footer_payload_checksum_blake3: Checksum::blake3(&payload_bytes).value,
        };
        let mut padded = container[..range.start].to_vec();
        padded.extend_from_slice(&payload_bytes);
        padded.extend_from_slice(&[0; PADDING_LEN]);
        padded.extend_from_slice(&padded_trailer.encode());
        padded
    }

    /// Rebuilds writer output with the Footer Payload right after the Header,
    /// followed by chunks, Metadata, Chunk Table and Index Root. Core Spec
    /// §6.1 lets writers choose this physical order.
    fn invert_block_order(container: &[u8]) -> Vec<u8> {
        let header = Header::decode(&container[..HEADER_LEN]).expect("header");
        let footer = FooterPayload::decode(&container[payload_range(&trailer_of(container))])
            .expect("footer payload");
        let slice = |offset: u64, size: u64| {
            container[usize::try_from(offset).expect("offset")
                ..usize::try_from(offset + size).expect("end")]
                .to_vec()
        };
        let metadata = slice(header.metadata_offset, header.metadata_size);
        let index_root =
            IndexRoot::decode(&slice(footer.index_root.offset, footer.index_root.size))
                .expect("index root");
        assert_eq!(index_root.blocks.len(), 1, "only a Chunk Table block is moved");
        let details = crate::skeleton::open_skeleton_details(container).expect("details");

        let mut payload_len = trailer_of(container).footer_payload_size;
        loop {
            let mut cursor = HEADER_LEN as u64 + payload_len;
            let mut chunks = Vec::new();
            let mut chunk_table = Vec::new();
            for entry in &details.chunk_entries {
                let mut moved = entry.clone();
                moved.physical_offset = cursor;
                cursor += entry.compressed_size;
                chunks.extend(slice(entry.physical_offset, entry.compressed_size));
                chunk_table.extend_from_slice(&moved.encode());
            }
            let metadata_offset = cursor;
            let chunk_table_offset = metadata_offset + metadata.len() as u64;
            let moved_root = IndexRoot {
                blocks: vec![BlockDescriptor::chunk_table(
                    chunk_table_offset,
                    chunk_table.len() as u64,
                    Checksum::blake3(&chunk_table),
                )],
                ..index_root.clone()
            };
            let root_bytes = moved_root.encode().expect("encode index root");
            let root_offset = chunk_table_offset + chunk_table.len() as u64;
            let file_len = root_offset + root_bytes.len() as u64 + FOOTER_TRAILER_LEN as u64;
            let moved_header = Header {
                metadata_offset,
                index_hint_offset: root_offset,
                ..header.clone()
            };
            let header_bytes = moved_header.encode();
            let moved_footer = FooterPayload {
                index_root: BlockRef {
                    offset: root_offset,
                    size: root_bytes.len() as u64,
                    checksum: Checksum::blake3(&root_bytes),
                },
                metadata: BlockRef {
                    offset: metadata_offset,
                    ..footer.metadata.clone()
                },
                final_file_size: file_len,
                // container_checksum covers [0, footer_payload_offset).
                container_checksum: footer
                    .container_checksum
                    .as_ref()
                    .map(|_| Checksum::blake3(&header_bytes)),
                ..footer.clone()
            };
            let footer_bytes = moved_footer.encode().expect("encode footer payload");
            if footer_bytes.len() as u64 != payload_len {
                payload_len = footer_bytes.len() as u64;
                continue;
            }
            let moved_trailer = FooterTrailer {
                footer_payload_offset: HEADER_LEN as u64,
                footer_payload_size: payload_len,
                footer_payload_checksum_blake3: Checksum::blake3(&footer_bytes).value,
            };
            let mut out = header_bytes.to_vec();
            out.extend(footer_bytes);
            out.extend(chunks);
            out.extend_from_slice(&metadata);
            out.extend(chunk_table);
            out.extend(root_bytes);
            out.extend_from_slice(&moved_trailer.encode());
            assert_eq!(out.len() as u64, file_len);
            return out;
        }
    }

    #[test]
    fn writer_output_binding_is_unchanged_by_payload_only_range() {
        let container = pack_bytes(b"footer\nidentity\n", WriterOptions::default()).expect("pack");
        let binding = assert_binds_payload_only(&container);
        // qzt writers place the Trailer right after the Footer Payload, so the
        // pre-#360 range and the payload range hash the same bytes.
        assert_eq!(binding, pre_360_binding(&container));
    }

    #[test]
    fn padded_footer_checksum_binds_payload_only() {
        let container = pack_bytes(b"footer\npadding\n", WriterOptions::default()).expect("pack");
        let padded = pad_before_trailer(&container);
        let binding = assert_binds_payload_only(&padded);
        assert_ne!(binding, pre_360_binding(&padded), "padding is not bound");
    }

    #[test]
    fn block_order_inverted_footer_checksum_binds_payload_only() {
        let input = b"inverted\nblock\norder\n".repeat(64);
        let container = pack_bytes(&input, WriterOptions::default()).expect("pack");
        let inverted = invert_block_order(&container);
        assert_eq!(trailer_of(&inverted).footer_payload_offset, HEADER_LEN as u64);
        assert_eq!(
            QztReader::open(&inverted).expect("open").export_all().expect("export"),
            input
        );
        let binding = assert_binds_payload_only(&inverted);
        assert_ne!(binding, pre_360_binding(&inverted), "chunks are not bound");
    }

    /// A 2 GiB source of zeros except for a real Header and a Trailer that
    /// declares a 1 GiB Footer Payload; it counts the bytes read.
    struct HugeFooterSource {
        header: Vec<u8>,
        trailer: [u8; FOOTER_TRAILER_LEN],
        len: u64,
        bytes_read: AtomicU64,
    }

    impl ReadAt for &HugeFooterSource {
        fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
            self.bytes_read.fetch_add(buf.len() as u64, Ordering::Relaxed);
            let trailer_start = self.len - FOOTER_TRAILER_LEN as u64;
            for (index, byte) in buf.iter_mut().enumerate() {
                let at = offset + index as u64;
                *byte = if at < HEADER_LEN as u64 {
                    self.header[usize::try_from(at).expect("header index")]
                } else if at >= trailer_start {
                    self.trailer[usize::try_from(at - trailer_start).expect("trailer index")]
                } else {
                    0
                };
            }
            Ok(())
        }
    }

    #[test]
    fn huge_declared_footer_payload_size_is_rejected_before_reading_it() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let container = pack_bytes(b"footer\nhuge\n", WriterOptions::default()).expect("pack");
        let trailer = FooterTrailer {
            footer_payload_offset: GIB / 2,
            footer_payload_size: GIB,
            footer_payload_checksum_blake3: [0; 32],
        };
        let source = HugeFooterSource {
            header: container[..HEADER_LEN].to_vec(),
            trailer: trailer.encode(),
            len: 2 * GIB,
            bytes_read: AtomicU64::new(0),
        };
        let result = QztFileReader::open_read_at(&source, source.len);
        assert_eq!(result.err(), Some(QztError::ResourceLimitExceeded));
        assert_eq!(
            source.bytes_read.load(Ordering::Relaxed),
            (HEADER_LEN + FOOTER_TRAILER_LEN) as u64,
            "only the Header and Trailer are read"
        );
    }

    /// Rebuilds writer output with an optional Core `writer` string of
    /// `writer_len` bytes in the Footer Payload. `final_file_size` and the
    /// Trailer are updated so the result is a valid container.
    fn with_writer_string(container: &[u8], writer_len: usize) -> Vec<u8> {
        use crate::cbor::{CborValue, encode_deterministic, validate_deterministic};

        let trailer = trailer_of(container);
        let range = payload_range(&trailer);
        assert_eq!(range.end, container.len() - FOOTER_TRAILER_LEN, "writer output is adjacent");
        let CborValue::Map(mut entries) =
            validate_deterministic(&container[range.clone()]).expect("payload map")
        else {
            panic!("Footer Payload is a map");
        };
        let size_key = CborValue::Text("final_file_size".to_owned());
        entries.retain(|(key, _)| *key != size_key);
        entries.push((
            CborValue::Text("writer".to_owned()),
            CborValue::Text("w".repeat(writer_len)),
        ));
        let mut file_len = container.len() as u64;
        loop {
            let mut sized = entries.clone();
            sized.push((size_key.clone(), CborValue::Integer(i128::from(file_len))));
            let payload = encode_deterministic(&CborValue::Map(sized)).expect("encode payload");
            let next = (range.start + payload.len() + FOOTER_TRAILER_LEN) as u64;
            if next == file_len {
                let rebuilt_trailer = FooterTrailer {
                    footer_payload_offset: trailer.footer_payload_offset,
                    footer_payload_size: payload.len() as u64,
                    footer_payload_checksum_blake3: Checksum::blake3(&payload).value,
                };
                let mut rebuilt = container[..range.start].to_vec();
                rebuilt.extend_from_slice(&payload);
                rebuilt.extend_from_slice(&rebuilt_trailer.encode());
                return rebuilt;
            }
            file_len = next;
        }
    }

    /// CBOR allocation charged for decoding `value`, split as documented for
    /// `max_cbor_allocation`: byte/text string lengths (map keys included),
    /// and the encoded length of every map key, copied for the
    /// canonical-order check.
    fn cbor_charge(value: &crate::cbor::CborValue) -> (u64, u64) {
        use crate::cbor::{CborValue, encode_deterministic};
        match value {
            CborValue::Bytes(bytes) => (bytes.len() as u64, 0),
            CborValue::Text(text) => (text.len() as u64, 0),
            CborValue::Array(values) => values.iter().map(cbor_charge).fold((0, 0), |a, b| {
                (a.0 + b.0, a.1 + b.1)
            }),
            CborValue::Map(entries) => entries.iter().fold((0, 0), |acc, (key, value)| {
                let (key_strings, key_copies) = cbor_charge(key);
                let (value_strings, value_copies) = cbor_charge(value);
                let encoded_key = encode_deterministic(key).expect("encode key").len() as u64;
                (
                    acc.0 + key_strings + value_strings,
                    acc.1 + key_copies + value_copies + encoded_key,
                )
            }),
            CborValue::Integer(_) | CborValue::Bool(_) | CborValue::Null => (0, 0),
        }
    }

    #[test]
    fn large_footer_payload_needs_cbor_allocation_for_strings_and_map_keys() {
        // Over the default 16 MiB CBOR budget, under the 64 MiB block cap.
        const WRITER_LEN: usize = 17 * 1024 * 1024;
        let container = pack_bytes(b"footer\nlarge\n", WriterOptions::default()).expect("pack");
        let large = with_writer_string(&container, WRITER_LEN);
        let len = large.len() as u64;
        let payload = &large[payload_range(&trailer_of(&large))];
        let (strings, key_copies) =
            cbor_charge(&crate::cbor::validate_deterministic_with_limits(
                payload,
                crate::cbor::CborLimits { max_allocation: u64::MAX, max_items: u64::MAX },
            )
            .expect("payload"));
        assert!(key_copies > 0, "the payload is a map with keys");
        let open_both = |max_cbor_allocation: u64| {
            // Only the CBOR allocation is raised; the block cap and the CBOR
            // item count stay at their defaults.
            let limits = ResourceLimits { max_cbor_allocation, ..ResourceLimits::default() };
            let memory = QztReader::open_with_limits(&large, limits);
            let file = QztFileReader::open_read_at_with_limits(large.as_slice(), len, limits);
            (memory, file)
        };

        // Default limits reject it on the CBOR budget.
        assert_eq!(QztReader::open(&large).err(), Some(QztError::ResourceLimitExceeded));
        assert_eq!(
            QztFileReader::open_read_at(large.as_slice(), len).err(),
            Some(QztError::ResourceLimitExceeded)
        );
        // String bytes alone, and one byte under strings plus key copies,
        // are both short.
        for short in [strings, strings + key_copies - 1] {
            let (memory, file) = open_both(short);
            assert_eq!(memory.err(), Some(QztError::ResourceLimitExceeded), "budget {short}");
            assert_eq!(file.err(), Some(QztError::ResourceLimitExceeded), "budget {short}");
        }
        // Exactly strings plus key copies opens through both readers, so the
        // caller's budget reaches the Footer Payload decode.
        let (memory, file) = open_both(strings + key_copies);
        let reader = memory.expect("open in-memory");
        let file = file.expect("open read_at");
        assert_eq!(reader.export_all().expect("export"), b"footer\nlarge\n");
        assert_eq!(
            reader.footer_checksum().expect("checksum"),
            file.footer_checksum().expect("checksum")
        );
    }
}

#[cfg(test)]
mod batch_verified_read_tests {
    use super::*;
    use crate::chunker::ChunkerOptions;
    use crate::writer::{WriterOptions, pack_bytes};
    use std::cell::RefCell;

    const INPUT: &[u8] = b"alpha\nbravo\ncharlie\ndelta\necho\nfoxtrot\ngolf\nhotel\nindia\njuliet\n";

    fn small_chunk_container() -> Vec<u8> {
        let options = WriterOptions {
            chunker: ChunkerOptions { target_chunk_size: 9, max_chunk_size: 9 },
            ..WriterOptions::default()
        };
        pack_bytes(INPUT, options).expect("pack")
    }

    fn range(offset: u64, length: u64) -> VerifiedRange {
        let start = usize::try_from(offset).expect("offset");
        let end = start + usize::try_from(length).expect("length");
        VerifiedRange::new(offset, length, Checksum::blake3(&INPUT[start..end]))
    }

    fn chunks_touched(entries: &[ChunkEntry], ranges: &[VerifiedRange]) -> Vec<u64> {
        let mut ids: Vec<u64> = entries
            .iter()
            .filter(|entry| {
                let chunk_end = entry.logical_offset + entry.uncompressed_size;
                ranges.iter().any(|r| {
                    r.length > 0 && r.offset < chunk_end && entry.logical_offset < r.offset + r.length
                })
            })
            .map(|entry| entry.chunk_id)
            .collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn ranges_sharing_chunks_decode_each_touched_chunk_once() {
        let container = small_chunk_container();
        let reader = QztReader::open(&container).expect("open");
        let entries = &reader.details.chunk_entries;
        assert!(entries.len() >= 6, "fixture must span several chunks");

        // Unsorted, overlapping, duplicated, touching and zero-length ranges.
        let ranges = vec![
            range(40, 12),
            range(2, 5),
            range(4, 10),
            range(2, 5),
            range(14, 6),
            range(20, 0),
            range(58, 5),
        ];
        let decoded = RefCell::new(Vec::new());
        let outputs = read_ranges_verified_from_entries(
            entries,
            reader.details.summary.original_size,
            &ranges,
            |entry| {
                decoded.borrow_mut().push(entry.chunk_id);
                reader.decode_entry(entry)
            },
        )
        .expect("batch read");

        let mut decoded = decoded.into_inner();
        decoded.sort_unstable();
        assert_eq!(decoded, chunks_touched(entries, &ranges));
        for (range, output) in ranges.iter().zip(&outputs) {
            let expected = reader
                .read_range_verified(range.offset, range.length, &range.checksum)
                .expect("single read");
            assert_eq!(output, &expected);
        }
    }

    #[test]
    fn validation_errors_return_before_any_decode() {
        let container = small_chunk_container();
        let reader = QztReader::open(&container).expect("open");
        let original_size = reader.details.summary.original_size;
        let mut wrong_empty = range(0, 0);
        wrong_empty.checksum = Checksum::blake3(b"x");
        let cases = [
            (
                VerifiedRange::new(original_size - 1, 2, Checksum::blake3(b"")),
                QztError::LogicalRangeOutOfBounds,
            ),
            (VerifiedRange::new(u64::MAX, 1, Checksum::blake3(b"")), QztError::LogicalRangeOutOfBounds),
            (wrong_empty, QztError::VerifiedChecksumMismatch),
        ];
        for (bad, expected) in cases {
            let decodes = RefCell::new(0_u32);
            let error = read_ranges_verified_from_entries(
                &reader.details.chunk_entries,
                original_size,
                &[range(0, 4), bad],
                |entry| {
                    *decodes.borrow_mut() += 1;
                    reader.decode_entry(entry)
                },
            )
            .expect_err("batch must fail");
            assert_eq!(error, expected);
            assert_eq!(decodes.into_inner(), 0);
        }
    }
}

#[cfg(test)]
#[path = "line_start_contract_tests.rs"]
mod line_start_contract_tests;
