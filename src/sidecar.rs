use std::fs::File;
use std::path::Path;
use std::time::Instant;
#[cfg(windows)]
use std::sync::Mutex;

use crate::cbor::{encode_deterministic, validate_deterministic, CborValue};
use crate::chunk_table::ChunkEntry;
use crate::error::{QztError, Result, SearchError, SearchResult, check_limit};
use crate::format::{MAJOR_VERSION, MINOR_VERSION};
use crate::io::{ReadAt, hash_read_at_range, open_file_with_len};
use crate::primitives::{read_u32_le, read_u64_le, u64_to_usize, usize_to_u64};
use crate::reader::{QztFileReader, QztReader};
use crate::schema::{
    as_map, checksum_value, field, required_bool, required_bstr16, required_checksum,
    required_text, required_u64_with_overflow, text_pair, Checksum,
};
use crate::search::{
    boundary_candidates, multiline_anchor, multiline_windows, charge_build, empty_query_reason, compact_line_granules_supported, count_chunks, decode_delta_varint_u64_with_limit,
    early_exit_report, elapsed_ms, empty_search_metrics, encode_delta_varint_u64, encoded_delta_varint_size,
    intersect_postings, key_hash, ngram_keys_for_query, substring_spans, term_index_for_key,
    unique_query_keys, validate_granule_chunk_span, verified_spans, verify_candidates, NgramIndexBuildOptions, PlannerDecision,
    RawNgramIndex, RawTokenIndex, SearchGranule, SearchOptions, SearchReport, TermDictionaryEntry, IndexBuildLimits,
};
use crate::skeleton::open_skeleton_details;

const SIDECAR_MAGIC: &[u8; 8] = b"QZISIDE1";
const HEADER_LEN: usize = 16;
const LEGACY_GRANULE_RECORD_LEN: u64 = 56;
const COMPACT_LINE_GRANULE_RECORD_LEN: u64 = 20;

/// Resource limits applied while opening and querying untrusted QZI data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidecarLimits {
    /// Maximum deterministic-CBOR manifest size.
    pub max_manifest_size: u64,
    /// Maximum serialized term-dictionary section loaded during open.
    pub max_terms_size: u64,
    /// Maximum number of decoded dictionary entries.
    pub max_term_count: u64,
    /// Maximum number of granule records advertised by one sidecar.
    pub max_granule_count: u64,
    /// Maximum serialized postings section accepted during open.
    pub max_postings_size: u64,
    /// Maximum single posting list loaded by one query key.
    pub max_posting_list_size: u64,
    /// Maximum serialized posting bytes loaded across one query.
    pub max_posting_bytes_per_query: u64,
    /// Maximum decoded posting ids retained across one open or query.
    pub max_decoded_posting_ids: u64,
}

impl Default for SidecarLimits {
    fn default() -> Self {
        Self {
            max_manifest_size: 16 * 1024 * 1024,
            max_terms_size: 64 * 1024 * 1024,
            max_term_count: 2_000_000,
            max_granule_count: 10_000_000,
            max_postings_size: 256 * 1024 * 1024,
            max_posting_list_size: 64 * 1024 * 1024,
            max_posting_bytes_per_query: 128 * 1024 * 1024,
            max_decoded_posting_ids: 10_000_000,
        }
    }
}

impl SidecarLimits {
    // Materialized Reader reconstruction is governed by its existing open
    // limits, not source-build defaults. It never invokes a source builder.
    fn reconstruction_limits(self) -> IndexBuildLimits {
        IndexBuildLimits {
            max_granules: self.max_granule_count,
            max_distinct_keys: self.max_term_count,
            max_posting_ids: self.max_decoded_posting_ids,
            max_key_bytes: self.max_terms_size,
            max_encoded_bytes: u64::MAX,
        }
    }
}

/// Source line and index admission limits for QZI construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidecarBuildOptions {
    /// Maximum source-line bytes including LF and optional CR; default 16 MiB.
    pub max_line_bytes: u64,
    /// Shared token/ngram construction and encoding limits.
    pub limits: IndexBuildLimits,
}

impl Default for SidecarBuildOptions {
    fn default() -> Self {
        Self { max_line_bytes: 16 * 1024 * 1024, limits: IndexBuildLimits::default() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GranuleEncoding {
    LegacyV1,
    LineImpliedV2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TermEncoding {
    LegacyV1,
    CompactV2,
}

impl TermEncoding {
    fn manifest_name(self) -> &'static str {
        match self {
            Self::LegacyV1 => "legacy-v1",
            Self::CompactV2 => "key-posting-varint-v2",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidecarFormatVersion {
    V1,
    V2,
}

impl SidecarFormatVersion {
    fn schema_name(self) -> &'static str {
        match self {
            Self::V1 => "qzt.sidecar.v1",
            Self::V2 => "qzt.sidecar.v2",
        }
    }
}

impl GranuleEncoding {
    fn record_len(self) -> u64 {
        match self {
            Self::LegacyV1 => LEGACY_GRANULE_RECORD_LEN,
            Self::LineImpliedV2 => COMPACT_LINE_GRANULE_RECORD_LEN,
        }
    }

    fn manifest_name(self) -> &'static str {
        match self {
            Self::LegacyV1 => "legacy-v1",
            Self::LineImpliedV2 => "line-implied-v2",
        }
    }
}

/// Search sidecar index kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SidecarIndexKind {
    /// ASCII-token inverted index.
    Token,
    /// Raw UTF-8 Unicode-scalar n-gram index with the supplied gram width.
    Ngram {
        /// Number of Unicode scalar values per indexed n-gram; must be greater than zero.
        n: usize,
    },
}

/// Opened QZI sidecar.
#[derive(Debug, Clone)]
pub struct QziSidecar {
    /// Validated source binding, index declaration, and section metadata.
    pub manifest: SidecarManifest,
    /// Fully decoded in-memory search index.
    pub index: SidecarSearchIndex,
}

/// Search index restored from the sidecar payload sections.
#[derive(Debug, Clone)]
pub enum SidecarSearchIndex {
    Token(RawTokenIndex),
    Ngram(RawNgramIndex),
}

/// Minimal sidecar manifest fields needed for source validation and lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarManifest {
    pub source_container_id: [u8; 16],
    pub source_original_checksum: Checksum,
    pub source_qzt_footer_checksum: Checksum,
    pub index_type: String,
    pub ngram_n: Option<usize>,
    pub complete: bool,
    pub high_df_per_million: u32,
    pub index_size_bytes: u64,
    pub source_size_bytes: u64,
    format_version: SidecarFormatVersion,
    granule_encoding: GranuleEncoding,
    term_encoding: TermEncoding,
    granules: SectionRef,
    terms: SectionRef,
    postings: SectionRef,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SectionRef {
    offset: u64,
    size: u64,
    checksum: Checksum,
}

/// Builds a validated QZI sidecar from an in-memory QZT container.
///
/// The sidecar is derived, rebuildable data. Its manifest records the source's
/// declared container ID, original checksum, original size, and footer-payload
/// checksum so later opens can reject mismatched source metadata.
///
/// # Errors
///
/// Returns a container validation, search-index construction, encoding, or
/// resource-limit error. An n-gram width of zero is rejected.
pub fn build_search_sidecar(qzt_bytes: &[u8], kind: SidecarIndexKind) -> Result<Vec<u8>> {
    let len = usize_to_u64(qzt_bytes.len())?;
    let reader = QztFileReader::open_read_at(qzt_bytes, len)?;
    build_search_sidecar_from_file(&reader, kind)
}

/// Builds a QZI sidecar from a file-backed container, decoding one chunk at a
/// time instead of materializing the full original text. Produces bytes
/// identical to [`build_search_sidecar`].
///
/// # Errors
///
/// Returns a source I/O, container validation, search-index construction,
/// encoding, or resource-limit error. An n-gram width of zero is rejected.
pub fn build_search_sidecar_from_file<R: ReadAt>(
    reader: &QztFileReader<R>,
    kind: SidecarIndexKind,
) -> Result<Vec<u8>> {
    build_search_sidecar_from_file_with_options(reader, kind, SidecarBuildOptions::default())
}

/// Builds a QZI sidecar with shared token/ngram admission limits.
///
/// All limits are inclusive. Encoded bytes bound the sum of the granule,
/// dictionary and posting sections before encoding; header/manifest are excluded.
/// These limits do not bound allocator capacity or total process RSS.
///
/// # Errors
///
/// Returns `ResourceLimitExceeded` on a line, retained structure or encoded
/// section overrun/overflow, or the errors of [`build_search_sidecar_from_file`].
pub fn build_search_sidecar_from_file_with_options<R: ReadAt>(
    reader: &QztFileReader<R>,
    kind: SidecarIndexKind,
    options: SidecarBuildOptions,
) -> Result<Vec<u8>> {
    build_search_sidecar_from_file_detailed(reader, kind, options).map_err(Into::into)
}

/// Like [`build_search_sidecar_from_file_with_options`], retaining the budget that stopped the build.
pub fn build_search_sidecar_from_file_detailed<R: ReadAt>(
    reader: &QztFileReader<R>,
    kind: SidecarIndexKind,
    options: SidecarBuildOptions,
) -> SearchResult<Vec<u8>> {
    build_search_sidecar_from_file_grouped(reader, kind, options, 0)
}

/// Groups complete adjacent lines into posting targets of at most `block_bytes`.
/// Zero retains one line per target. A longer line stands alone and remains
/// subject to `max_line_bytes`. Larger groups can increase verification work.
///
/// # Errors
///
/// Returns the same errors as [`build_search_sidecar_from_file_detailed`].
pub fn build_search_sidecar_from_file_grouped<R: ReadAt>(
    reader: &QztFileReader<R>,
    kind: SidecarIndexKind,
    options: SidecarBuildOptions,
    block_bytes: u64,
) -> SearchResult<Vec<u8>> {
    let details = reader.skeleton_details();
    let footer_checksum = reader.footer_checksum()?;

    let (index_type, ngram_n, complete, high_df_per_million, granules, terms, postings) = match kind
    {
        SidecarIndexKind::Token => {
            let index = RawTokenIndex::build_from_file_grouped(
                reader,
                crate::search::TokenIndexBuildOptions {
                    max_line_bytes: options.max_line_bytes,
                    limits: options.limits,
                    ..crate::search::TokenIndexBuildOptions::default()
                },
                block_bytes,
            )?;
            (
                "token".to_owned(),
                None,
                index.complete,
                200_000,
                index.granules,
                index.terms,
                index.postings,
            )
        }
        SidecarIndexKind::Ngram { n } => {
            let index = RawNgramIndex::build_from_file_grouped(
                reader,
                NgramIndexBuildOptions {
                    max_line_bytes: options.max_line_bytes,
                    limits: options.limits,
                    n,
                    ..NgramIndexBuildOptions::default()
                },
                block_bytes,
            )?;
            (
                "ngram".to_owned(),
                Some(n),
                index.complete,
                index.planner_config.high_df_per_million,
                index.granules,
                index.terms,
                index.postings,
            )
        }
    };

    let granule_encoding = if compact_line_granules_supported(&granules) {
        GranuleEncoding::LineImpliedV2
    } else {
        GranuleEncoding::LegacyV1
    };
    let format_version = SidecarFormatVersion::V2;
    let term_encoding = TermEncoding::CompactV2;
    check_build_section_size(&granules, &terms, &postings, granule_encoding, options.limits.max_encoded_bytes)?;
    let granule_bytes = encode_granules(&granules, granule_encoding)?;
    let posting_bytes = encode_posting_section(&postings)?;
    let term_bytes = encode_terms(&terms, term_encoding)?;

    let terms_offset = usize_to_u64(granule_bytes.len())?;
    let postings_offset = terms_offset
        .checked_add(usize_to_u64(term_bytes.len())?)
        .ok_or(QztError::ResourceLimitExceeded)?;
    let index_size_bytes = postings_offset
        .checked_add(usize_to_u64(posting_bytes.len())?)
        .ok_or(QztError::ResourceLimitExceeded)?;

    let manifest = SidecarManifest {
        source_container_id: details.summary.container_id,
        source_original_checksum: details.metadata.original_checksum.clone(),
        source_qzt_footer_checksum: footer_checksum,
        index_type,
        ngram_n,
        complete,
        high_df_per_million,
        index_size_bytes,
        source_size_bytes: details.summary.original_size,
        format_version,
        granule_encoding,
        term_encoding,
        granules: SectionRef {
            offset: 0,
            size: terms_offset,
            checksum: Checksum::blake3(&granule_bytes),
        },
        terms: SectionRef {
            offset: terms_offset,
            size: usize_to_u64(term_bytes.len())?,
            checksum: Checksum::blake3(&term_bytes),
        },
        postings: SectionRef {
            offset: postings_offset,
            size: usize_to_u64(posting_bytes.len())?,
            checksum: Checksum::blake3(&posting_bytes),
        },
    };
    let manifest_bytes = encode_manifest(&manifest)?;

    let capacity = HEADER_LEN.checked_add(manifest_bytes.len())
        .and_then(|size| size.checked_add(granule_bytes.len()))
        .and_then(|size| size.checked_add(term_bytes.len()))
        .and_then(|size| size.checked_add(posting_bytes.len()))
        .ok_or(QztError::ResourceLimitExceeded)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(capacity).map_err(|_| QztError::ResourceLimitExceeded)?;
    bytes.extend_from_slice(SIDECAR_MAGIC);
    bytes.extend_from_slice(&usize_to_u64(manifest_bytes.len())?.to_le_bytes());
    bytes.extend_from_slice(&manifest_bytes);
    bytes.extend_from_slice(&granule_bytes);
    bytes.extend_from_slice(&term_bytes);
    bytes.extend_from_slice(&posting_bytes);
    Ok(bytes)
}

impl QziSidecar {
    /// Opens an in-memory QZI sidecar, validates every sidecar section, and
    /// checks its declared source metadata against `qzt_bytes`.
    ///
    /// This performs quick structural validation of the QZT container, not a
    /// normal or deep verification pass. Search verifies candidate bytes as it
    /// decodes them; chunks untouched by a query are not verified by this call.
    ///
    /// # Errors
    ///
    /// Returns an integrity, version, declared-source-binding, sidecar-decoding,
    /// or resource-limit error detected by the checks described above.
    pub fn open(qzt_bytes: &[u8], sidecar_bytes: &[u8]) -> Result<Self> {
        Self::open_with_limits(qzt_bytes, sidecar_bytes, SidecarLimits::default())
    }

    /// Opens an in-memory sidecar with explicit untrusted-input limits.
    ///
    /// This performs quick structural validation of the QZT container, not a
    /// normal or deep verification pass. Search verifies candidate bytes as it
    /// decodes them; chunks untouched by a query are not verified by this call.
    ///
    /// # Errors
    ///
    /// Returns an integrity, version, declared-source-binding, sidecar-decoding,
    /// or resource-limit error detected by the checks described above, including
    /// when sidecar structures exceed `limits`.
    pub fn open_with_limits(
        qzt_bytes: &[u8],
        sidecar_bytes: &[u8],
        limits: SidecarLimits,
    ) -> Result<Self> {
        if sidecar_bytes.len() < HEADER_LEN || &sidecar_bytes[..8] != SIDECAR_MAGIC {
            return Err(QztError::InvalidHeader);
        }

        let manifest_size = read_u64_le(&sidecar_bytes[8..16])?;
        if manifest_size > limits.max_manifest_size {
            return Err(QztError::ResourceLimitExceeded);
        }
        let manifest_size_usize = u64_to_usize(manifest_size)?;
        let manifest_end = HEADER_LEN
            .checked_add(manifest_size_usize)
            .ok_or(QztError::ResourceLimitExceeded)?;
        let manifest_bytes = sidecar_bytes
            .get(HEADER_LEN..manifest_end)
            .ok_or(QztError::UnexpectedEof)?;
        let manifest = decode_manifest(manifest_bytes)?;
        validate_manifest_resource_limits(&manifest, limits)?;

        let details = open_skeleton_details(qzt_bytes)?;
        validate_reader_binding(&manifest, &details, &details.footer_payload_checksum)?;

        let section_base = manifest_end;
        validate_manifest_layout(
            &manifest,
            usize_to_u64(sidecar_bytes.len().saturating_sub(section_base))?,
        )?;
        let granule_bytes = section_slice(sidecar_bytes, section_base, &manifest.granules)?;
        let term_bytes = section_slice(sidecar_bytes, section_base, &manifest.terms)?;
        let posting_bytes = section_slice(sidecar_bytes, section_base, &manifest.postings)?;
        let granules = decode_granules(granule_bytes, manifest.granule_encoding, limits)?;
        for granule in &granules {
            validate_granule_chunk_span(
                granule,
                &details.chunk_entries,
                details.summary.original_size,
            )?;
        }
        let terms = decode_terms(term_bytes, manifest.term_encoding, limits)?;
        validate_file_term_dictionary(
            &terms,
            manifest.postings.size,
            manifest.term_encoding,
            usize_to_u64(granules.len())?,
        )?;
        let postings = decode_posting_section(posting_bytes, &terms, limits)?;
        validate_decoded_postings(&terms, &postings, granules.len())?;

        let index = match manifest.index_type.as_str() {
            "token" => {
                let mut index = RawTokenIndex::from_parts(
                    manifest.source_container_id,
                    manifest.source_size_bytes,
                    granules,
                    terms,
                    postings,
                    limits.reconstruction_limits(),
                )?;
                index.complete = manifest.complete;
                SidecarSearchIndex::Token(index)
            }
            "ngram" => {
                let n = manifest.ngram_n.ok_or(QztError::ContainerCorrupt)?;
                SidecarSearchIndex::Ngram(RawNgramIndex::from_parts(
                    manifest.source_container_id,
                    manifest.source_size_bytes,
                    granules,
                    terms,
                    postings,
                    NgramIndexBuildOptions {
                        n,
                        complete: manifest.complete,
                        high_df_per_million: manifest.high_df_per_million,
                        limits: limits.reconstruction_limits(),
                        ..NgramIndexBuildOptions::default()
                    },
                )?)
            }
            _ => return Err(QztError::ContainerCorrupt),
        };

        Ok(Self { manifest, index })
    }

    /// Searches this sidecar and verifies candidates against original source bytes.
    ///
    /// # Errors
    ///
    /// Returns a source-binding, query-validation, resource-limit, decompression,
    /// or integrity error. A sidecar opened for another reader is rejected.
    pub fn search(
        &self,
        reader: &QztReader,
        query: &str,
        options: SearchOptions,
    ) -> Result<SearchReport> {
        validate_reader_binding(
            &self.manifest,
            reader.skeleton_details(),
            &reader.footer_checksum()?,
        )?;
        match &self.index {
            SidecarSearchIndex::Token(index) => index.search(reader, query, options),
            SidecarSearchIndex::Ngram(index) => index.search(reader, query, options),
        }
    }
}

/// File-backed QZI sidecar with lazy posting and granule lookup.
///
/// Opening loads only the manifest and the term dictionary into memory and
/// stream-verifies all section checksums with a bounded buffer. Posting lists
/// and granule records are fetched from the source per query, so search
/// memory scales with the query's candidate set instead of the sidecar size.
///
/// Opening validates every QZI section and compares declared source metadata
/// with the supplied container. It does not perform normal or deep QZT
/// verification. Search verifies decoded candidate bytes; container chunks
/// untouched by a query are not verified by this type.
///
/// Reported metrics differ from the in-memory [`QziSidecar`] in two
/// deliberate ways: `posting_bytes_read` counts the bytes actually fetched
/// (no skip-probe simulation), and `candidate_chunks` stays `0` when the
/// candidate cap rejects the query before granule records are fetched.
pub struct QziFileSidecar<R> {
    manifest: SidecarManifest,
    source: R,
    section_base: u64,
    granule_count: u64,
    terms: Vec<TermDictionaryEntry>,
    limits: SidecarLimits,
}

impl<R: ReadAt> QziFileSidecar<R> {
    /// Opens a sidecar over a positioned source and compares its declared source
    /// metadata with `container`.
    ///
    /// The container has already received quick structural validation from its
    /// reader; this call does not upgrade it to normal or deep verification.
    ///
    /// # Errors
    ///
    /// Returns a source I/O, sidecar integrity, version, declared-source-binding,
    /// decoding, or resource-limit error detected during open.
    pub fn open_read_at<C: ReadAt>(
        source: R,
        len: u64,
        container: &QztFileReader<C>,
    ) -> Result<Self> {
        Self::open_read_at_with_limits(source, len, container, SidecarLimits::default())
    }

    /// Opens a positioned sidecar with explicit untrusted-input limits.
    ///
    /// The container has already received quick structural validation from its
    /// reader; this call does not upgrade it to normal or deep verification.
    /// Search later verifies only candidate bytes decoded for that query.
    ///
    /// # Errors
    ///
    /// Returns a source I/O, sidecar integrity, version, declared-source-binding,
    /// decoding, or resource-limit error, including structures exceeding `limits`.
    pub fn open_read_at_with_limits<C: ReadAt>(
        source: R,
        len: u64,
        container: &QztFileReader<C>,
        limits: SidecarLimits,
    ) -> Result<Self> {
        Self::open_read_at_detailed(source, len, container, limits).map_err(Into::into)
    }

    fn open_read_at_detailed<C: ReadAt>(
        source: R,
        len: u64,
        container: &QztFileReader<C>,
        limits: SidecarLimits,
    ) -> SearchResult<Self> {
        let mut header = [0_u8; HEADER_LEN];
        if len < HEADER_LEN as u64 {
            return Err(QztError::InvalidHeader.into());
        }
        source
            .read_exact_at(0, &mut header)
            .map_err(|e| map_read_error(&e))?;
        if &header[..8] != SIDECAR_MAGIC {
            return Err(QztError::InvalidHeader.into());
        }

        let manifest_size = read_u64_le(&header[8..16])?;
        if manifest_size > limits.max_manifest_size {
            return Err(QztError::ResourceLimitExceeded.into());
        }
        let manifest_end = (HEADER_LEN as u64)
            .checked_add(manifest_size)
            .ok_or(QztError::ResourceLimitExceeded)?;
        if manifest_end > len {
            return Err(QztError::UnexpectedEof.into());
        }
        let manifest_bytes = read_vec(&source, HEADER_LEN as u64, manifest_size)?;
        let manifest = decode_manifest(&manifest_bytes)?;
        validate_manifest_resource_limits(&manifest, limits)?;

        let details = container.skeleton_details();
        validate_reader_binding(&manifest, details, &container.footer_checksum()?)
            .map_err(SearchError::SidecarMismatch)?;
        match manifest.index_type.as_str() {
            "token" => {}
            "ngram" => {
                let n = manifest.ngram_n.ok_or(QztError::ContainerCorrupt)?;
                if n == 0 {
                    return Err(QztError::ContainerCorrupt.into());
                }
            }
            _ => return Err(QztError::ContainerCorrupt.into()),
        }

        let section_base = manifest_end;
        validate_manifest_layout(&manifest, len - section_base)?;
        for section in [&manifest.granules, &manifest.terms, &manifest.postings] {
            verify_section_checksum(&source, len, section_base, section)?;
        }

        if manifest.granules.size < 8 {
            return Err(QztError::ContainerCorrupt.into());
        }
        let granule_section_offset = section_base
            .checked_add(manifest.granules.offset)
            .ok_or(QztError::ResourceLimitExceeded)?;
        let count_bytes = read_vec(&source, granule_section_offset, 8)?;
        let granule_count = read_u64_le(&count_bytes)?;
        if granule_count > limits.max_granule_count {
            return Err(QztError::ResourceLimitExceeded.into());
        }
        let expected_granule_size = granule_count
            .checked_mul(manifest.granule_encoding.record_len())
            .and_then(|records| records.checked_add(8))
            .ok_or(QztError::ResourceLimitExceeded)?;
        if expected_granule_size != manifest.granules.size {
            return Err(QztError::ContainerCorrupt.into());
        }

        let terms_offset = section_base
            .checked_add(manifest.terms.offset)
            .ok_or(QztError::ResourceLimitExceeded)?;
        let term_bytes = read_vec(&source, terms_offset, manifest.terms.size)?;
        let terms = decode_terms(&term_bytes, manifest.term_encoding, limits)?;
        validate_file_term_dictionary(
            &terms,
            manifest.postings.size,
            manifest.term_encoding,
            granule_count,
        )?;

        Ok(Self {
            manifest,
            source,
            section_base,
            granule_count,
            terms,
            limits,
        })
    }

    /// Validated sidecar manifest.
    pub fn manifest(&self) -> &SidecarManifest {
        &self.manifest
    }

    /// Number of validated search granules declared by the sidecar.
    #[must_use]
    pub fn granule_count(&self) -> u64 {
        self.granule_count
    }

    /// Number of validated term-dictionary entries loaded from the sidecar.
    #[must_use]
    pub fn term_count(&self) -> usize {
        self.terms.len()
    }

    /// Serialized byte length of the validated postings section.
    #[must_use]
    pub fn postings_size_bytes(&self) -> u64 {
        self.manifest.postings.size
    }

    /// Search over a file-backed container. Fetches only the queried terms'
    /// posting lists and the candidate granule records from the sidecar, and
    /// decodes only candidate chunks from the container.
    ///
    /// # Errors
    ///
    /// Returns a declared-source-binding, query-validation, sidecar I/O,
    /// resource-limit, decompression, or candidate-byte integrity error.
    pub fn search<C: ReadAt>(
        &self,
        reader: &QztFileReader<C>,
        query: &str,
        options: SearchOptions,
    ) -> Result<SearchReport> {
        self.search_detailed(reader, query, options).map_err(Into::into)
    }

    /// Like [`Self::search`], identifying sidecar failures and named query limits.
    pub fn search_detailed<C: ReadAt>(
        &self,
        reader: &QztFileReader<C>,
        query: &str,
        options: SearchOptions,
    ) -> SearchResult<SearchReport> {
        validate_reader_binding(
            &self.manifest,
            reader.skeleton_details(),
            &reader.footer_checksum()?,
        ).map_err(SearchError::SidecarMismatch)?;
        let started = Instant::now();
        let is_ngram = self.manifest.index_type == "ngram";
        let index_kind: &'static str = if is_ngram { "ngram" } else { "token" };
        let query_keys = if is_ngram {
            let n = self.manifest.ngram_n.ok_or(QztError::ContainerCorrupt)?;
            ngram_keys_for_query(query, n, options)?
        } else {
            unique_query_keys(query, options)?
        };

        let mut planner = PlannerDecision::new(query_keys.clone());
        let mut metrics = empty_search_metrics(
            query,
            index_kind,
            self.manifest.index_size_bytes,
            self.manifest.source_size_bytes,
        );
        metrics.term_lookups = usize_to_u64(query_keys.len())?;

        let anchor = if is_ngram { multiline_anchor(query) } else { None };
        let boundaries = query_keys.is_empty() && anchor.is_some();
        if query_keys.is_empty() && (!boundaries || !self.manifest.complete) {
            return Ok(early_exit_report(
                metrics,
                planner,
                started,
                None,
                Some(if boundaries { "missing_required_key_in_incomplete_index" } else { empty_query_reason(is_ngram) }),
                self.manifest.complete,
            ));
        }

        let mut term_indexes = Vec::with_capacity(query_keys.len());
        for key in &query_keys {
            let Some(term_index) = term_index_for_key(&self.terms, key) else {
                planner.missing_keys.push(key.clone());
                return Ok(early_exit_report(
                    metrics,
                    planner,
                    started,
                    None,
                    (!self.manifest.complete)
                        .then_some("missing_required_key_in_incomplete_index"),
                    self.manifest.complete,
                ));
            };
            metrics.posting_bytes_read = metrics
                .posting_bytes_read
                .checked_add(self.terms[term_index].posting_size)
                .ok_or(QztError::ResourceLimitExceeded)?;
            term_indexes.push(term_index);
        }

        if is_ngram {
            term_indexes.sort_by(|left, right| {
                let left_high = self.is_high_df(*left);
                let right_high = self.is_high_df(*right);
                (left_high, self.terms[*left].granule_frequency)
                    .cmp(&(right_high, self.terms[*right].granule_frequency))
            });
            for term_index in &term_indexes {
                if self.is_high_df(*term_index) {
                    planner
                        .high_df_keys
                        .push(self.terms[*term_index].key.clone());
                }
            }
        } else {
            term_indexes.sort_by_key(|index| self.terms[*index].granule_frequency);
        }
        planner.selected_keys = term_indexes
            .iter()
            .map(|index| self.terms[*index].key.clone())
            .collect();

        let byte_limit = self.limits.max_posting_bytes_per_query.min(options.max_posting_bytes_per_query);
        check_limit("posting_read", "max_posting_bytes", byte_limit, metrics.posting_bytes_read)?;
        let mut remaining_ids = self.limits.max_decoded_posting_ids.min(options.max_posting_ids_per_query);
        let declared_ids = term_indexes.iter().try_fold(0_u64, |sum, index| {
            sum.checked_add(self.terms[*index].granule_frequency)
                .ok_or(QztError::ResourceLimitExceeded)
        })?;
        check_limit("posting_read", "max_posting_ids", remaining_ids, declared_ids)?;
        let mut posting_lists = Vec::new();
        posting_lists
            .try_reserve(term_indexes.len())
            .map_err(|_| QztError::ResourceLimitExceeded)?;
        for term_index in term_indexes {
            if self.terms[term_index].granule_frequency > remaining_ids {
                return Err(SearchError::Sidecar(QztError::ResourceLimitExceeded));
            }
            let postings = self.fetch_postings(term_index, remaining_ids).map_err(SearchError::Sidecar)?;
            remaining_ids = remaining_ids
                .checked_sub(usize_to_u64(postings.len())?)
                .ok_or(QztError::ResourceLimitExceeded)?;
            posting_lists.push(postings);
        }
        let posting_refs = posting_lists.iter().map(Vec::as_slice).collect::<Vec<_>>();
        let candidates = if boundaries {
            metrics.candidate_granules = self.granule_count;
            boundary_candidates(self.granule_count, options)?
        } else {
            let ids = intersect_postings(&posting_refs, options.max_posting_work)?;
            metrics.candidate_granules = usize_to_u64(ids.len())?;
            ids
        };

        if metrics.candidate_granules > options.max_candidate_granules
            || options.max_search_results == 0
        {
            let reason = if metrics.candidate_granules > options.max_candidate_granules {
                "max_candidate_granules"
            } else {
                "max_search_results"
            };
            return Ok(early_exit_report(
                metrics,
                planner,
                started,
                Some(reason),
                None,
                self.manifest.complete,
            ));
        }

        let mut granules = candidates
            .iter()
            .map(|granule_id| self.fetch_granule(*granule_id, &reader.skeleton_details().chunk_entries))
            .collect::<Result<Vec<_>>>().map_err(SearchError::Sidecar)?;
        if boundaries && granules.iter().any(|g| g.line_count != Some(1)) {
            return Ok(early_exit_report(metrics, planner, started, None, Some(empty_query_reason(true)), self.manifest.complete));
        }
        if let Some(anchor) = anchor {
            multiline_windows(&mut granules, reader.skeleton_details(), query, anchor)?;
        }
        metrics.candidate_chunks = count_chunks(&granules)?;

        let verification = verify_candidates(
            granules.into_iter().map(Ok),
            reader.skeleton_details(),
            &mut |offset, length, cache| reader.read_range_cached(offset, length, cache),
            &mut |decoded, limit, left, right| {
                if is_ngram {
                    substring_spans(decoded, query.as_bytes(), limit)
                } else {
                    verified_spans(decoded, &query_keys, limit, left, right)
                }
            },
            !is_ngram,
            options,
        )?;

        metrics.decoded_bytes = verification.decoded_bytes;
        metrics.physical_decoded_bytes = verification.physical_decoded_bytes;
        metrics.physical_decoded_chunks = verification.physical_decoded_chunks;
        metrics.verified_matches = usize_to_u64(verification.hits.len())?;
        metrics.query_time_ms = elapsed_ms(started);
        Ok(SearchReport {
            hits: verification.hits,
            metrics,
            capped: verification.stop_reason.is_some(),
            stop_reason: verification.stop_reason,
            index_complete_declared: self.manifest.complete,
            index_coverage_verified: false,
            planner,
            incomplete_reason: None,
        })
    }

    fn is_high_df(&self, term_index: usize) -> bool {
        let granule_count = u128::from(self.granule_count.max(1));
        let frequency = u128::from(self.terms[term_index].granule_frequency);
        let per_million = frequency.saturating_mul(1_000_000) / granule_count;
        per_million >= u128::from(self.manifest.high_df_per_million)
    }

    fn fetch_postings(&self, term_index: usize, max_ids: u64) -> Result<Vec<u64>> {
        let term = self
            .terms
            .get(term_index)
            .ok_or(QztError::ContainerCorrupt)?;
        if term.posting_size > self.limits.max_posting_list_size {
            return Err(QztError::ResourceLimitExceeded);
        }
        let offset = self
            .section_base
            .checked_add(self.manifest.postings.offset)
            .and_then(|base| base.checked_add(term.posting_offset))
            .ok_or(QztError::ResourceLimitExceeded)?;
        let bytes = read_vec(&self.source, offset, term.posting_size)?;
        let postings = crate::search::decode_delta_varint_u64_with_limit(&bytes, max_ids)?;
        if usize_to_u64(postings.len())? != term.granule_frequency {
            return Err(QztError::ContainerCorrupt);
        }
        for granule_id in &postings {
            if *granule_id >= self.granule_count {
                return Err(QztError::ContainerCorrupt);
            }
        }
        Ok(postings)
    }

    fn fetch_granule(&self, granule_id: u64, entries: &[ChunkEntry]) -> Result<SearchGranule> {
        if granule_id >= self.granule_count {
            return Err(QztError::ContainerCorrupt);
        }
        let record_offset = granule_id
            .checked_mul(self.manifest.granule_encoding.record_len())
            .and_then(|relative| relative.checked_add(8))
            .and_then(|relative| relative.checked_add(self.manifest.granules.offset))
            .and_then(|relative| relative.checked_add(self.section_base))
            .ok_or(QztError::ResourceLimitExceeded)?;
        let bytes = read_vec(
            &self.source,
            record_offset,
            self.manifest.granule_encoding.record_len(),
        )?;
        let granule = decode_granule_record(&bytes, granule_id, self.manifest.granule_encoding)?;
        if granule.granule_id != granule_id {
            return Err(QztError::ContainerCorrupt);
        }
        validate_granule_chunk_span(&granule, entries, self.manifest.source_size_bytes)?;
        Ok(granule)
    }

}

#[cfg(unix)]
pub(crate) type SidecarFile = File;
#[cfg(windows)]
pub(crate) type SidecarFile = Mutex<File>;

#[cfg(any(unix, windows))]
impl QziFileSidecar<SidecarFile> {
    /// Opens a sidecar path and compares its declared source metadata with `container`.
    ///
    /// This validates QZI sections but does not perform normal or deep QZT
    /// verification; later searches verify only decoded candidate bytes.
    ///
    /// # Errors
    ///
    /// Returns a filesystem I/O error or any error documented by
    /// [`Self::open_path_with_limits`].
    pub fn open_path<C: ReadAt>(
        path: impl AsRef<Path>,
        container: &QztFileReader<C>,
    ) -> Result<Self> {
        Self::open_path_with_limits(path, container, SidecarLimits::default())
    }

    /// Opens a sidecar path with explicit untrusted-input limits.
    ///
    /// This validates QZI sections but does not perform normal or deep QZT
    /// verification; later searches verify only decoded candidate bytes.
    ///
    /// # Errors
    ///
    /// Returns a filesystem I/O, sidecar integrity, version,
    /// declared-source-binding, decoding, or resource-limit error.
    pub fn open_path_with_limits<C: ReadAt>(
        path: impl AsRef<Path>,
        container: &QztFileReader<C>,
        limits: SidecarLimits,
    ) -> Result<Self> {
        Self::open_path_detailed(path, container, limits).map_err(Into::into)
    }

    /// Like [`Self::open_path_with_limits`], distinguishing source mismatches from invalid QZI data.
    pub fn open_path_detailed<C: ReadAt>(
        path: impl AsRef<Path>,
        container: &QztFileReader<C>,
        limits: SidecarLimits,
    ) -> SearchResult<Self> {
        let (file, len) = open_file_with_len(path)
            .map_err(|error| SearchError::Sidecar(QztError::Io(error.kind())))?;
        #[cfg(windows)]
        let file = Mutex::new(file);
        Self::open_read_at_detailed(file, len, container, limits).map_err(|error| match error {
            SearchError::Qzt(e) => SearchError::Sidecar(e),
            other => other,
        })
    }
}

fn map_read_error(error: &std::io::Error) -> QztError {
    match error.kind() {
        std::io::ErrorKind::UnexpectedEof => QztError::UnexpectedEof,
        _ => QztError::ContainerCorrupt,
    }
}

fn validate_reader_binding(
    manifest: &SidecarManifest,
    details: &crate::skeleton::SkeletonDetails,
    footer_checksum: &Checksum,
) -> Result<()> {
    if manifest.source_container_id != details.summary.container_id {
        return Err(QztError::ContainerIdMismatch);
    }
    if manifest.source_original_checksum != details.metadata.original_checksum
        || manifest.source_qzt_footer_checksum != *footer_checksum
        || manifest.source_size_bytes != details.summary.original_size
    {
        return Err(QztError::ContainerCorrupt);
    }
    Ok(())
}

fn read_vec<R: ReadAt>(source: &R, offset: u64, size: u64) -> Result<Vec<u8>> {
    let len = u64_to_usize(size)?;
    let mut bytes = vec![0_u8; len];
    source
        .read_exact_at(offset, &mut bytes)
        .map_err(|e| map_read_error(&e))?;
    Ok(bytes)
}

fn verify_section_checksum<R: ReadAt>(
    source: &R,
    len: u64,
    section_base: u64,
    section: &SectionRef,
) -> Result<()> {
    let start = section_base
        .checked_add(section.offset)
        .ok_or(QztError::ResourceLimitExceeded)?;
    let end = start
        .checked_add(section.size)
        .ok_or(QztError::ResourceLimitExceeded)?;
    if end > len {
        return Err(QztError::UnexpectedEof);
    }

    // Keep the explicit section bounds check above so malformed metadata still
    // produces the same fail-closed error before any I/O is attempted.
    let hasher = hash_read_at_range(source, start, section.size).map_err(|e| map_read_error(&e))?;
    let actual = Checksum::from_hasher(&hasher);
    if actual != section.checksum {
        return Err(QztError::ContainerCorrupt);
    }
    Ok(())
}

fn encode_manifest(manifest: &SidecarManifest) -> Result<Vec<u8>> {
    encode_deterministic(&CborValue::Map(vec![
        text_pair(
            "schema",
            CborValue::Text(manifest.format_version.schema_name().to_owned()),
        ),
        text_pair(
            "source_container_id",
            CborValue::Bytes(manifest.source_container_id.to_vec()),
        ),
        text_pair(
            "source_format_version",
            CborValue::Array(vec![CborValue::Integer(0), CborValue::Integer(1)]),
        ),
        text_pair(
            "source_original_checksum",
            checksum_value(&manifest.source_original_checksum),
        ),
        text_pair(
            "source_qzt_footer_checksum",
            checksum_value(&manifest.source_qzt_footer_checksum),
        ),
        text_pair("index_type", CborValue::Text(manifest.index_type.clone())),
        text_pair(
            "ngram_n",
            manifest
                .ngram_n
                .map_or(CborValue::Null, |value| CborValue::Integer(value as i128)),
        ),
        text_pair("complete", CborValue::Bool(manifest.complete)),
        text_pair(
            "high_df_per_million",
            CborValue::Integer(i128::from(manifest.high_df_per_million)),
        ),
        text_pair(
            "granule_encoding",
            CborValue::Text(manifest.granule_encoding.manifest_name().to_owned()),
        ),
        text_pair(
            "term_encoding",
            CborValue::Text(manifest.term_encoding.manifest_name().to_owned()),
        ),
        text_pair(
            "index_manifest",
            CborValue::Map(vec![
                text_pair("schema", CborValue::Text("qzt.search-index.v1".to_owned())),
                text_pair("kind", CborValue::Text(manifest.index_type.clone())),
                text_pair("posting_granularity", CborValue::Text("line".to_owned())),
                text_pair(
                    "index_size_bytes",
                    CborValue::Integer(i128::from(manifest.index_size_bytes)),
                ),
                text_pair(
                    "source_size_bytes",
                    CborValue::Integer(i128::from(manifest.source_size_bytes)),
                ),
            ]),
        ),
        text_pair(
            "sections",
            CborValue::Map(vec![
                text_pair("granules", section_ref_value(&manifest.granules)),
                text_pair("terms", section_ref_value(&manifest.terms)),
                text_pair("postings", section_ref_value(&manifest.postings)),
            ]),
        ),
    ]))
}

fn decode_manifest(bytes: &[u8]) -> Result<SidecarManifest> {
    let value = validate_deterministic(bytes)?;
    let map = as_map(&value, QztError::ContainerCorrupt)?;
    let format_version = match required_text(map, "schema", QztError::ContainerCorrupt)?.as_str()
    {
        "qzt.sidecar.v1" => SidecarFormatVersion::V1,
        "qzt.sidecar.v2" => SidecarFormatVersion::V2,
        _ => return Err(QztError::ContainerCorrupt),
    };
    // Sidecar format negotiation mirrors the core container rule: only the
    // supported major/minor pair is accepted; newer pairs are a version bump.
    expect_source_format_version(map)?;
    let source_container_id =
        required_bstr16(map, "source_container_id", QztError::ContainerCorrupt)?;
    let source_original_checksum =
        required_checksum(map, "source_original_checksum", QztError::ContainerCorrupt)?;
    let source_qzt_footer_checksum =
        required_checksum(map, "source_qzt_footer_checksum", QztError::ContainerCorrupt)?;
    let index_type = required_text(map, "index_type", QztError::ContainerCorrupt)?;
    let ngram_n = match field(map, "ngram_n", QztError::ContainerCorrupt)? {
        CborValue::Null => None,
        CborValue::Integer(value) if *value >= 0 => Some(
            (*value)
                .try_into()
                .map_err(|_| QztError::ResourceLimitExceeded)?,
        ),
        _ => return Err(QztError::ContainerCorrupt),
    };
    let complete = required_bool(map, "complete", QztError::ContainerCorrupt)?;
    let high_df_per_million = u32::try_from(required_u64_with_overflow(
        map,
        "high_df_per_million",
        QztError::ContainerCorrupt,
        QztError::ResourceLimitExceeded,
    )?)
    .map_err(|_| QztError::ResourceLimitExceeded)?;
    let encoding_field = |name: &str| {
        map.iter().find_map(|(key, value)| match key {
            CborValue::Text(text) if text == name => Some(value),
            _ => None,
        })
    };
    let granule_field = encoding_field("granule_encoding");
    let term_field = encoding_field("term_encoding");
    // v1 had one implicit fixed layout and must not carry extension fields.
    // v2 requires an explicit supported pair, preventing schema/layout drift.
    let (granule_encoding, term_encoding) = match format_version {
        SidecarFormatVersion::V1 if granule_field.is_none() && term_field.is_none() => {
            (GranuleEncoding::LegacyV1, TermEncoding::LegacyV1)
        }
        SidecarFormatVersion::V1 => return Err(QztError::ContainerCorrupt),
        SidecarFormatVersion::V2 => {
            let granule_encoding = match granule_field {
                Some(CborValue::Text(value)) if value == "legacy-v1" => {
                    GranuleEncoding::LegacyV1
                }
                Some(CborValue::Text(value)) if value == "line-implied-v2" => {
                    GranuleEncoding::LineImpliedV2
                }
                _ => return Err(QztError::ContainerCorrupt),
            };
            match term_field {
                Some(CborValue::Text(value)) if value == "key-posting-varint-v2" => {
                    (granule_encoding, TermEncoding::CompactV2)
                }
                _ => return Err(QztError::ContainerCorrupt),
            }
        }
    };
    let index_manifest = as_map(
        field(map, "index_manifest", QztError::ContainerCorrupt)?,
        QztError::ContainerCorrupt,
    )?;
    if required_text(index_manifest, "schema", QztError::ContainerCorrupt)?
        != "qzt.search-index.v1"
        || required_text(index_manifest, "kind", QztError::ContainerCorrupt)? != index_type
        || required_text(
            index_manifest,
            "posting_granularity",
            QztError::ContainerCorrupt,
        )? != "line"
    {
        return Err(QztError::ContainerCorrupt);
    }
    let index_size_bytes = required_u64_with_overflow(
        index_manifest,
        "index_size_bytes",
        QztError::ContainerCorrupt,
        QztError::ResourceLimitExceeded,
    )?;
    let source_size_bytes = required_u64_with_overflow(
        index_manifest,
        "source_size_bytes",
        QztError::ContainerCorrupt,
        QztError::ResourceLimitExceeded,
    )?;
    let sections = as_map(
        field(map, "sections", QztError::ContainerCorrupt)?,
        QztError::ContainerCorrupt,
    )?;

    Ok(SidecarManifest {
        source_container_id,
        source_original_checksum,
        source_qzt_footer_checksum,
        index_type,
        ngram_n,
        complete,
        high_df_per_million,
        index_size_bytes,
        source_size_bytes,
        format_version,
        granule_encoding,
        term_encoding,
        granules: section_ref_from(sections, "granules")?,
        terms: section_ref_from(sections, "terms")?,
        postings: section_ref_from(sections, "postings")?,
    })
}

fn expect_source_format_version(map: &[(CborValue, CborValue)]) -> Result<()> {
    match field(map, "source_format_version", QztError::ContainerCorrupt)? {
        CborValue::Array(values) if values.len() == 2 => {
            let major = parse_format_version_component(&values[0])?;
            let minor = parse_format_version_component(&values[1])?;
            if major != MAJOR_VERSION || minor != MINOR_VERSION {
                return Err(QztError::UnsupportedVersion);
            }
            Ok(())
        }
        _ => Err(QztError::ContainerCorrupt),
    }
}

fn parse_format_version_component(value: &CborValue) -> Result<u16> {
    match value {
        CborValue::Integer(value) => u16::try_from(*value).map_err(|_| QztError::ContainerCorrupt),
        _ => Err(QztError::ContainerCorrupt),
    }
}

fn section_ref_value(section: &SectionRef) -> CborValue {
    CborValue::Map(vec![
        text_pair("offset", CborValue::Integer(i128::from(section.offset))),
        text_pair("size", CborValue::Integer(i128::from(section.size))),
        text_pair("checksum", checksum_value(&section.checksum)),
    ])
}

fn section_ref_from(map: &[(CborValue, CborValue)], key: &str) -> Result<SectionRef> {
    let section = as_map(field(map, key, QztError::ContainerCorrupt)?, QztError::ContainerCorrupt)?;
    Ok(SectionRef {
        offset: required_u64_with_overflow(
            section,
            "offset",
            QztError::ContainerCorrupt,
            QztError::ResourceLimitExceeded,
        )?,
        size: required_u64_with_overflow(
            section,
            "size",
            QztError::ContainerCorrupt,
            QztError::ResourceLimitExceeded,
        )?,
        checksum: required_checksum(section, "checksum", QztError::ContainerCorrupt)?,
    })
}

fn validate_manifest_layout(manifest: &SidecarManifest, payload_size: u64) -> Result<()> {
    let terms_offset = manifest.granules.size;
    let postings_offset = terms_offset
        .checked_add(manifest.terms.size)
        .ok_or(QztError::ResourceLimitExceeded)?;
    let expected_size = postings_offset
        .checked_add(manifest.postings.size)
        .ok_or(QztError::ResourceLimitExceeded)?;
    if manifest.granules.offset != 0
        || manifest.terms.offset != terms_offset
        || manifest.postings.offset != postings_offset
        || manifest.index_size_bytes != expected_size
    {
        return Err(QztError::ContainerCorrupt);
    }
    if payload_size < expected_size {
        return Err(QztError::UnexpectedEof);
    }
    if payload_size > expected_size {
        return Err(QztError::ContainerCorrupt);
    }
    Ok(())
}

fn validate_manifest_resource_limits(
    manifest: &SidecarManifest,
    limits: SidecarLimits,
) -> Result<()> {
    let maximum_granules_size = limits
        .max_granule_count
        .checked_mul(manifest.granule_encoding.record_len())
        .and_then(|size| size.checked_add(8))
        .ok_or(QztError::ResourceLimitExceeded)?;
    if manifest.granules.size > maximum_granules_size {
        return Err(QztError::ResourceLimitExceeded);
    }
    if manifest.terms.size > limits.max_terms_size {
        return Err(QztError::ResourceLimitExceeded);
    }
    if manifest.postings.size > limits.max_postings_size {
        return Err(QztError::ResourceLimitExceeded);
    }
    Ok(())
}

fn section_slice<'a>(
    bytes: &'a [u8],
    section_base: usize,
    section: &SectionRef,
) -> Result<&'a [u8]> {
    let start = section_base
        .checked_add(u64_to_usize(section.offset)?)
        .ok_or(QztError::ResourceLimitExceeded)?;
    let end = start
        .checked_add(u64_to_usize(section.size)?)
        .ok_or(QztError::ResourceLimitExceeded)?;
    let slice = bytes.get(start..end).ok_or(QztError::UnexpectedEof)?;
    if Checksum::blake3(slice) != section.checksum {
        return Err(QztError::ContainerCorrupt);
    }
    Ok(slice)
}

fn encode_granules(granules: &[SearchGranule], encoding: GranuleEncoding) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    write_u64(usize_to_u64(granules.len())?, &mut bytes);
    for granule in granules {
        match encoding {
            GranuleEncoding::LegacyV1 => {
                write_u64(granule.granule_id, &mut bytes);
                write_u64(granule.logical_offset, &mut bytes);
                write_u64(granule.byte_length, &mut bytes);
                write_u64(granule.chunk_start, &mut bytes);
                write_u64(granule.chunk_end, &mut bytes);
                write_u64(granule.first_line.unwrap_or(u64::MAX), &mut bytes);
                write_u64(granule.line_count.unwrap_or(u64::MAX), &mut bytes);
            }
            GranuleEncoding::LineImpliedV2 => {
                // Fixed records retain O(1) file lookup; ids and line metadata
                // are implicit in the sequential line-granule contract.
                write_u64(granule.logical_offset, &mut bytes);
                write_u32(
                    u32::try_from(granule.byte_length)
                        .map_err(|_| QztError::ResourceLimitExceeded)?,
                    &mut bytes,
                );
                write_u32(
                    u32::try_from(granule.chunk_start)
                        .map_err(|_| QztError::ResourceLimitExceeded)?,
                    &mut bytes,
                );
                let span = granule
                    .chunk_end
                    .checked_sub(granule.chunk_start)
                    .ok_or(QztError::ChunkTableInvalid)?;
                write_u32(
                    u32::try_from(span).map_err(|_| QztError::ResourceLimitExceeded)?,
                    &mut bytes,
                );
            }
        }
    }
    Ok(bytes)
}

fn decode_granules(
    bytes: &[u8],
    encoding: GranuleEncoding,
    limits: SidecarLimits,
) -> Result<Vec<SearchGranule>> {
    let mut cursor = 0_usize;
    let count = read_u64_cursor(bytes, &mut cursor)?;
    if count > limits.max_granule_count {
        return Err(QztError::ResourceLimitExceeded);
    }
    let record_len = encoding.record_len();
    let expected_len = count
        .checked_mul(record_len)
        .and_then(|records| records.checked_add(8))
        .ok_or(QztError::ResourceLimitExceeded)?;
    if expected_len != usize_to_u64(bytes.len())? {
        return Err(QztError::ContainerCorrupt);
    }
    let count = u64_to_usize(count)?;
    let mut granules = Vec::new();
    granules
        .try_reserve(count)
        .map_err(|_| QztError::ResourceLimitExceeded)?;
    for granule_id in 0..count as u64 {
        let record = read_exact(bytes, &mut cursor, u64_to_usize(record_len)?)?;
        granules.push(decode_granule_record(record, granule_id, encoding)?);
    }
    if cursor != bytes.len() {
        return Err(QztError::ContainerCorrupt);
    }
    Ok(granules)
}

fn decode_granule_record(
    bytes: &[u8],
    expected_granule_id: u64,
    encoding: GranuleEncoding,
) -> Result<SearchGranule> {
    let mut cursor = 0_usize;
    let granule = match encoding {
        GranuleEncoding::LegacyV1 => SearchGranule {
            granule_id: read_u64_cursor(bytes, &mut cursor)?,
            logical_offset: read_u64_cursor(bytes, &mut cursor)?,
            byte_length: read_u64_cursor(bytes, &mut cursor)?,
            chunk_start: read_u64_cursor(bytes, &mut cursor)?,
            chunk_end: read_u64_cursor(bytes, &mut cursor)?,
            first_line: none_if_max(read_u64_cursor(bytes, &mut cursor)?),
            line_count: none_if_max(read_u64_cursor(bytes, &mut cursor)?),
        },
        GranuleEncoding::LineImpliedV2 => {
            let logical_offset = read_u64_cursor(bytes, &mut cursor)?;
            let byte_length = u64::from(read_u32_cursor(bytes, &mut cursor)?);
            let chunk_start = u64::from(read_u32_cursor(bytes, &mut cursor)?);
            let chunk_span = u64::from(read_u32_cursor(bytes, &mut cursor)?);
            SearchGranule {
                granule_id: expected_granule_id,
                logical_offset,
                byte_length,
                chunk_start,
                chunk_end: chunk_start
                    .checked_add(chunk_span)
                    .ok_or(QztError::ResourceLimitExceeded)?,
                first_line: Some(expected_granule_id),
                line_count: Some(1),
            }
        }
    };
    if cursor != bytes.len() || granule.granule_id != expected_granule_id {
        return Err(QztError::ContainerCorrupt);
    }
    Ok(granule)
}

fn check_build_section_size(
    granules: &[SearchGranule],
    terms: &[TermDictionaryEntry],
    postings: &[Vec<u64>],
    encoding: GranuleEncoding,
    limit: u64,
) -> SearchResult<()> {
    let width = match encoding {
        GranuleEncoding::LineImpliedV2 => COMPACT_LINE_GRANULE_RECORD_LEN,
        GranuleEncoding::LegacyV1 => LEGACY_GRANULE_RECORD_LEN,
    };
    let mut size = usize_to_u64(granules.len())?.checked_mul(width)
        .and_then(|value| value.checked_add(16)).ok_or(QztError::ResourceLimitExceeded)?;
    let add = |size: &mut u64, bytes: u64| charge_build(size, bytes, "max_build_encoded_bytes", limit);
    add(&mut size, 0)?;
    for (term, list) in terms.iter().zip(postings) {
        let length = usize_to_u64(term.key.len())?;
        // CompactV2 contains three varints and the original key bytes.
        add(&mut size, length)?;
        for mut value in [length, term.granule_frequency, term.posting_size] {
            let mut bytes = 1;
            while value >= 128 { value >>= 7; bytes += 1; }
            add(&mut size, bytes)?;
        }
        add(&mut size, encoded_delta_varint_size(list)?)?;
    }
    Ok(())
}

fn encode_terms(terms: &[TermDictionaryEntry], encoding: TermEncoding) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    write_u64(usize_to_u64(terms.len())?, &mut bytes);
    for term in terms {
        match encoding {
            TermEncoding::LegacyV1 => {
                write_u64(usize_to_u64(term.key.len())?, &mut bytes);
                bytes.extend_from_slice(&term.key);
                bytes.extend_from_slice(&term.key_hash);
                write_u64(term.document_frequency, &mut bytes);
                write_u64(term.granule_frequency, &mut bytes);
                write_u64(term.posting_offset, &mut bytes);
                write_u64(term.posting_size, &mut bytes);
                write_u64(term.skip_offset, &mut bytes);
                write_u64(term.skip_size, &mut bytes);
                write_u64(term.flags, &mut bytes);
            }
            TermEncoding::CompactV2 => {
                // v2 derives hashes, offsets, flags, and skip metadata at open.
                // Keeping only query-planning frequency and posting extent avoids
                // an 80-byte fixed envelope for high-cardinality log tokens.
                write_varuint(usize_to_u64(term.key.len())?, &mut bytes);
                bytes.extend_from_slice(&term.key);
                write_varuint(term.granule_frequency, &mut bytes);
                write_varuint(term.posting_size, &mut bytes);
            }
        }
    }
    Ok(bytes)
}

fn decode_terms(
    bytes: &[u8],
    encoding: TermEncoding,
    limits: SidecarLimits,
) -> Result<Vec<TermDictionaryEntry>> {
    if usize_to_u64(bytes.len())? > limits.max_terms_size {
        return Err(QztError::ResourceLimitExceeded);
    }
    let mut cursor = 0_usize;
    let count = read_u64_cursor(bytes, &mut cursor)?;
    if count > limits.max_term_count {
        return Err(QztError::ResourceLimitExceeded);
    }
    let minimum_record_len = match encoding {
        TermEncoding::LegacyV1 => 80_u64,
        TermEncoding::CompactV2 => 3_u64,
    };
    let available = usize_to_u64(bytes.len().saturating_sub(cursor))?;
    if count > available / minimum_record_len {
        return Err(QztError::ContainerCorrupt);
    }
    let count = u64_to_usize(count)?;
    let mut terms = Vec::new();
    let mut posting_offset = 0_u64;
    for _ in 0..count {
        let term = match encoding {
            TermEncoding::LegacyV1 => {
                let key_len = u64_to_usize(read_u64_cursor(bytes, &mut cursor)?)?;
                if key_len == 0 {
                    return Err(QztError::ContainerCorrupt);
                }
                let key = read_exact(bytes, &mut cursor, key_len)?.to_vec();
                let mut key_hash = [0_u8; 16];
                key_hash.copy_from_slice(read_exact(bytes, &mut cursor, 16)?);
                TermDictionaryEntry {
                    key,
                    key_hash,
                    document_frequency: read_u64_cursor(bytes, &mut cursor)?,
                    granule_frequency: read_u64_cursor(bytes, &mut cursor)?,
                    posting_offset: read_u64_cursor(bytes, &mut cursor)?,
                    posting_size: read_u64_cursor(bytes, &mut cursor)?,
                    skip_offset: read_u64_cursor(bytes, &mut cursor)?,
                    skip_size: read_u64_cursor(bytes, &mut cursor)?,
                    flags: read_u64_cursor(bytes, &mut cursor)?,
                }
            }
            TermEncoding::CompactV2 => {
                let key_len = u64_to_usize(read_varuint(bytes, &mut cursor)?)?;
                if key_len == 0 {
                    return Err(QztError::ContainerCorrupt);
                }
                let key = read_exact(bytes, &mut cursor, key_len)?.to_vec();
                let granule_frequency = read_varuint(bytes, &mut cursor)?;
                let posting_size = read_varuint(bytes, &mut cursor)?;
                let term = TermDictionaryEntry {
                    key_hash: key_hash(&key),
                    key,
                    document_frequency: 0,
                    granule_frequency,
                    posting_offset,
                    posting_size,
                    skip_offset: 0,
                    skip_size: 0,
                    flags: 0,
                };
                posting_offset = posting_offset
                    .checked_add(posting_size)
                    .ok_or(QztError::ResourceLimitExceeded)?;
                term
            }
        };
        if term.granule_frequency == 0
            || term.posting_size == 0
            || term.flags != 0
            || (encoding == TermEncoding::LegacyV1 && term.key_hash != key_hash(&term.key))
            || terms
                .last()
                .is_some_and(|previous: &TermDictionaryEntry| previous.key >= term.key)
        {
            return Err(QztError::ContainerCorrupt);
        }
        if terms.len() == terms.capacity() {
            // Grow only after a complete valid record. This prevents a tiny
            // malicious section from forcing a large eager TermEntry reserve.
            terms
                .try_reserve((count - terms.len()).min(4096))
                .map_err(|_| QztError::ResourceLimitExceeded)?;
        }
        terms.push(term);
    }
    if cursor != bytes.len() {
        return Err(QztError::ContainerCorrupt);
    }
    Ok(terms)
}

fn encode_posting_section(postings: &[Vec<u64>]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for posting in postings {
        bytes.extend_from_slice(&encode_delta_varint_u64(posting)?);
    }
    Ok(bytes)
}

fn decode_posting_section(
    bytes: &[u8],
    terms: &[TermDictionaryEntry],
    limits: SidecarLimits,
) -> Result<Vec<Vec<u64>>> {
    if usize_to_u64(bytes.len())? > limits.max_postings_size {
        return Err(QztError::ResourceLimitExceeded);
    }
    let mut postings = Vec::new();
    let mut remaining_ids = limits.max_decoded_posting_ids;
    for term in terms {
        if term.posting_size > limits.max_posting_list_size {
            return Err(QztError::ResourceLimitExceeded);
        }
        let start = u64_to_usize(term.posting_offset)?;
        let end = start
            .checked_add(u64_to_usize(term.posting_size)?)
            .ok_or(QztError::ResourceLimitExceeded)?;
        let encoded = bytes.get(start..end).ok_or(QztError::UnexpectedEof)?;
        let posting = decode_delta_varint_u64_with_limit(encoded, remaining_ids)?;
        remaining_ids = remaining_ids
            .checked_sub(usize_to_u64(posting.len())?)
            .ok_or(QztError::ResourceLimitExceeded)?;
        if postings.len() == postings.capacity() {
            postings
                .try_reserve((terms.len() - postings.len()).min(4096))
                .map_err(|_| QztError::ResourceLimitExceeded)?;
        }
        postings.push(posting);
    }
    Ok(postings)
}

fn validate_file_term_dictionary(
    terms: &[TermDictionaryEntry],
    postings_size: u64,
    encoding: TermEncoding,
    granule_count: u64,
) -> Result<()> {
    let mut expected_posting_offset = 0_u64;
    let mut expected_skip_offset = 0_u64;
    for term in terms {
        // V2 derives this hash from the decoded key; only V1 stores a hash
        // supplied by the sidecar and needs a comparison.
        if term.key.is_empty()
            || (encoding == TermEncoding::LegacyV1 && term.key_hash != key_hash(&term.key))
        {
            return Err(QztError::ContainerCorrupt);
        }
        if term.flags != 0 {
            return Err(QztError::InvalidFlags);
        }
        if term.document_frequency != 0
            || term.granule_frequency == 0
            || term.granule_frequency > granule_count
            || term.posting_size == 0
        {
            return Err(QztError::ContainerCorrupt);
        }
        if term.posting_offset != expected_posting_offset
            || (encoding == TermEncoding::LegacyV1
                && (term.skip_offset != expected_skip_offset || term.skip_size % 24 != 0))
            || (encoding == TermEncoding::CompactV2
                && (term.skip_offset != 0 || term.skip_size != 0))
        {
            return Err(QztError::ContainerCorrupt);
        }
        expected_posting_offset = expected_posting_offset
            .checked_add(term.posting_size)
            .ok_or(QztError::ResourceLimitExceeded)?;
        expected_skip_offset = expected_skip_offset
            .checked_add(term.skip_size)
            .ok_or(QztError::ResourceLimitExceeded)?;
    }
    if !terms.windows(2).all(|pair| pair[0].key < pair[1].key)
        || expected_posting_offset != postings_size
    {
        return Err(QztError::ContainerCorrupt);
    }
    Ok(())
}

fn validate_decoded_postings(
    terms: &[TermDictionaryEntry],
    postings: &[Vec<u64>],
    granule_count: usize,
) -> Result<()> {
    if terms.len() != postings.len() {
        return Err(QztError::ContainerCorrupt);
    }
    let granule_count = usize_to_u64(granule_count)?;
    for (term, posting) in terms.iter().zip(postings) {
        if term.granule_frequency != usize_to_u64(posting.len())?
            || posting.iter().any(|granule_id| *granule_id >= granule_count)
        {
            return Err(QztError::ContainerCorrupt);
        }
    }
    Ok(())
}

fn write_u64(value: u64, bytes: &mut Vec<u8>) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn write_u32(value: u32, bytes: &mut Vec<u8>) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn write_varuint(mut value: u64, bytes: &mut Vec<u8>) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        bytes.push(byte);
        if value == 0 {
            return;
        }
    }
}

fn read_u64_cursor(bytes: &[u8], cursor: &mut usize) -> Result<u64> {
    let value = read_u64_le(read_exact(bytes, cursor, 8)?)?;
    Ok(value)
}

fn read_u32_cursor(bytes: &[u8], cursor: &mut usize) -> Result<u32> {
    read_u32_le(read_exact(bytes, cursor, 4)?)
}

fn read_varuint(bytes: &[u8], cursor: &mut usize) -> Result<u64> {
    let start = *cursor;
    let mut value = 0_u64;
    for shift in (0..64).step_by(7) {
        let byte = *read_exact(bytes, cursor, 1)?
            .first()
            .ok_or(QztError::UnexpectedEof)?;
        let payload = u64::from(byte & 0x7f);
        if shift == 63 && payload > 1 {
            return Err(QztError::ContainerCorrupt);
        }
        value |= payload
            .checked_shl(shift)
            .ok_or(QztError::ContainerCorrupt)?;
        if byte & 0x80 == 0 {
            // Overflow is rejected above, so the encoding is the shortest one
            // unless a multi-byte encoding ends in a zero group.
            if *cursor - start > 1 && byte == 0 {
                return Err(QztError::ContainerCorrupt);
            }
            return Ok(value);
        }
    }
    Err(QztError::ContainerCorrupt)
}

fn read_exact<'a>(bytes: &'a [u8], cursor: &mut usize, len: usize) -> Result<&'a [u8]> {
    let end = cursor
        .checked_add(len)
        .ok_or(QztError::ResourceLimitExceeded)?;
    let slice = bytes.get(*cursor..end).ok_or(QztError::UnexpectedEof)?;
    *cursor = end;
    Ok(slice)
}

fn none_if_max(value: u64) -> Option<u64> {
    (value != u64::MAX).then_some(value)
}

// Keep historical QZI encoding available only to the internal regression and
// fuzz harnesses; the public builder continues to produce v2.
#[cfg(any(test, feature = "internal-testing"))]
#[doc(hidden)]
pub fn legacy_sidecar_for_testing(container: &[u8], kind: SidecarIndexKind) -> Result<Vec<u8>> {
    let modern = build_search_sidecar(container, kind)?;
    let manifest_len = u64_to_usize(read_u64_le(&modern[8..16])?)?;
    let section_start = HEADER_LEN + manifest_len;
    let mut manifest = decode_manifest(&modern[HEADER_LEN..section_start])?;
    let granules = decode_granules(
        section_slice(&modern, section_start, &manifest.granules)?,
        manifest.granule_encoding,
        SidecarLimits::default(),
    )?;
    let terms = decode_terms(
        section_slice(&modern, section_start, &manifest.terms)?,
        manifest.term_encoding,
        SidecarLimits::default(),
    )?;
    let granule_bytes = encode_granules(&granules, GranuleEncoding::LegacyV1)?;
    let term_bytes = encode_terms(&terms, TermEncoding::LegacyV1)?;
    let posting_bytes = section_slice(&modern, section_start, &manifest.postings)?;
    manifest.format_version = SidecarFormatVersion::V1;
    manifest.granule_encoding = GranuleEncoding::LegacyV1;
    manifest.term_encoding = TermEncoding::LegacyV1;
    manifest.granules = SectionRef {
        offset: 0,
        size: granule_bytes.len() as u64,
        checksum: Checksum::blake3(&granule_bytes),
    };
    manifest.terms = SectionRef {
        offset: manifest.granules.size,
        size: term_bytes.len() as u64,
        checksum: Checksum::blake3(&term_bytes),
    };
    manifest.postings = SectionRef {
        offset: manifest.terms.offset + manifest.terms.size,
        size: posting_bytes.len() as u64,
        checksum: Checksum::blake3(posting_bytes),
    };
    manifest.index_size_bytes = manifest.postings.offset + manifest.postings.size;
    let CborValue::Map(mut fields) = validate_deterministic(&encode_manifest(&manifest)?)? else {
        return Err(QztError::ContainerCorrupt);
    };
    fields.retain(|(key, _)| {
        key != &CborValue::Text("granule_encoding".to_owned())
            && key != &CborValue::Text("term_encoding".to_owned())
    });
    let manifest_bytes = encode_deterministic(&CborValue::Map(fields))?;
    let mut sidecar = Vec::new();
    sidecar.extend_from_slice(SIDECAR_MAGIC);
    sidecar.extend_from_slice(&(manifest_bytes.len() as u64).to_le_bytes());
    sidecar.extend_from_slice(&manifest_bytes);
    sidecar.extend_from_slice(&granule_bytes);
    sidecar.extend_from_slice(&term_bytes);
    sidecar.extend_from_slice(posting_bytes);
    Ok(sidecar)
}

/// Replace fixed-width bytes in one section and recompute only that section's
/// checksum. The source binding and all product-side integrity checks remain in
/// force. `section` is 0=granules, 1=terms, 2=postings.
#[cfg(feature = "internal-testing")]
#[doc(hidden)]
pub fn mutate_sidecar_section_for_testing(
    sidecar: &mut [u8], section: u8, offset: usize, replacement: &[u8],
) -> Result<()> {
    let manifest_len = u64_to_usize(read_u64_le(sidecar.get(8..16).ok_or(QztError::UnexpectedEof)?)?)?;
    let section_start = HEADER_LEN.checked_add(manifest_len).ok_or(QztError::ResourceLimitExceeded)?;
    let mut manifest = decode_manifest(sidecar.get(HEADER_LEN..section_start).ok_or(QztError::UnexpectedEof)?)?;
    let selected = match section {
        0 => &mut manifest.granules,
        1 => &mut manifest.terms,
        2 => &mut manifest.postings,
        _ => return Err(QztError::ContainerCorrupt),
    };
    let start = section_start.checked_add(u64_to_usize(selected.offset)?).ok_or(QztError::ResourceLimitExceeded)?;
    let end = start.checked_add(u64_to_usize(selected.size)?).ok_or(QztError::ResourceLimitExceeded)?;
    let section_bytes = sidecar.get_mut(start..end).ok_or(QztError::UnexpectedEof)?;
    let patch_end = offset.checked_add(replacement.len()).ok_or(QztError::ResourceLimitExceeded)?;
    section_bytes.get_mut(offset..patch_end).ok_or(QztError::UnexpectedEof)?.copy_from_slice(replacement);
    selected.checksum = Checksum::blake3(section_bytes);
    let mut manifest_bytes = encode_manifest(&manifest)?;
    if manifest.format_version == SidecarFormatVersion::V1 {
        let CborValue::Map(mut fields) = validate_deterministic(&manifest_bytes)? else {
            return Err(QztError::ContainerCorrupt);
        };
        fields.retain(|(key, _)| {
            key != &CborValue::Text("granule_encoding".to_owned())
                && key != &CborValue::Text("term_encoding".to_owned())
        });
        manifest_bytes = encode_deterministic(&CborValue::Map(fields))?;
    }
    if manifest_bytes.len() != manifest_len {
        return Err(QztError::ContainerCorrupt);
    }
    sidecar[HEADER_LEN..section_start].copy_from_slice(&manifest_bytes);
    Ok(())
}

#[cfg(test)]
mod manifest_tests {
    use super::*;

    fn legacy_fixture(container: &[u8], kind: SidecarIndexKind) -> Vec<u8> {
        legacy_sidecar_for_testing(container, kind).expect("legacy sidecar")
    }

    fn mutate_first_granule(sidecar: &mut [u8], mutate: impl FnOnce(&mut [u8], GranuleEncoding)) {
        let manifest_len = usize::try_from(read_u64_le(&sidecar[8..16]).unwrap()).unwrap();
        let section_start = HEADER_LEN + manifest_len;
        let mut manifest = decode_manifest(&sidecar[HEADER_LEN..section_start]).unwrap();
        let record_start = section_start + 8;
        let record_end = record_start + usize::try_from(manifest.granule_encoding.record_len()).unwrap();
        mutate(&mut sidecar[record_start..record_end], manifest.granule_encoding);
        let granule_end = section_start + usize::try_from(manifest.granules.size).unwrap();
        manifest.granules.checksum = Checksum::blake3(&sidecar[section_start..granule_end]);
        let mut manifest_bytes = encode_manifest(&manifest).unwrap();
        if manifest.format_version == SidecarFormatVersion::V1 {
            let CborValue::Map(mut fields) = validate_deterministic(&manifest_bytes).unwrap() else {
                panic!("manifest map")
            };
            fields.retain(|(key, _)| {
                key != &CborValue::Text("granule_encoding".to_owned())
                    && key != &CborValue::Text("term_encoding".to_owned())
            });
            manifest_bytes = encode_deterministic(&CborValue::Map(fields)).unwrap();
        }
        assert_eq!(manifest_bytes.len(), manifest_len);
        sidecar[HEADER_LEN..section_start].copy_from_slice(&manifest_bytes);
    }

    fn rewrite_fixture_manifest(sidecar: &mut [u8], update: impl FnOnce(&mut SidecarManifest)) {
        let manifest_len = usize::try_from(read_u64_le(&sidecar[8..16]).unwrap()).unwrap();
        let section_start = HEADER_LEN + manifest_len;
        let mut manifest = decode_manifest(&sidecar[HEADER_LEN..section_start]).unwrap();
        update(&mut manifest);
        let mut encoded = encode_manifest(&manifest).unwrap();
        if manifest.format_version == SidecarFormatVersion::V1 {
            let CborValue::Map(mut fields) = validate_deterministic(&encoded).unwrap() else {
                panic!("manifest map")
            };
            fields.retain(|(key, _)| {
                key != &CborValue::Text("granule_encoding".to_owned())
                    && key != &CborValue::Text("term_encoding".to_owned())
            });
            encoded = encode_deterministic(&CborValue::Map(fields)).unwrap();
        }
        assert_eq!(encoded.len(), manifest_len);
        sidecar[HEADER_LEN..section_start].copy_from_slice(&encoded);
    }

    fn retarget_fixture(sidecar: &mut [u8], target: &[u8]) {
        let reader = QztReader::open(target).unwrap();
        let details = reader.skeleton_details();
        rewrite_fixture_manifest(sidecar, |manifest| {
            manifest.source_container_id = details.summary.container_id;
            manifest.source_original_checksum = details.metadata.original_checksum.clone();
            manifest.source_qzt_footer_checksum = reader.footer_checksum().unwrap();
            manifest.source_size_bytes = details.summary.original_size;
        });
    }

    #[test]
    fn clipped_token_granule_does_not_create_a_false_hit() {
        let source = crate::writer::pack_bytes(b"alpha\n", crate::writer::WriterOptions::default()).unwrap();
        let target = crate::writer::pack_bytes(b"alphabet\n", crate::writer::WriterOptions::default()).unwrap();
        let memory_reader = QztReader::open(&target).unwrap();
        let file_reader = QztFileReader::open_read_at(target.as_slice(), target.len() as u64).unwrap();
        for legacy in [false, true] {
            let mut sidecar = if legacy { legacy_fixture(&source, SidecarIndexKind::Token) }
                else { build_search_sidecar(&source, SidecarIndexKind::Token).unwrap() };
            retarget_fixture(&mut sidecar, &target);
            mutate_first_granule(&mut sidecar, |record, encoding| match encoding {
                GranuleEncoding::LegacyV1 => record[16..24].copy_from_slice(&5_u64.to_le_bytes()),
                GranuleEncoding::LineImpliedV2 => record[8..12].copy_from_slice(&5_u32.to_le_bytes()),
            });
            let memory = QziSidecar::open(&target, &sidecar).unwrap();
            let file = QziFileSidecar::open_read_at(sidecar.as_slice(), sidecar.len() as u64, &file_reader).unwrap();
            assert_eq!(memory.search(&memory_reader, "alpha", SearchOptions::default()).unwrap().hits, [] as [crate::search::SearchHit; 0]);
            assert_eq!(file.search(&file_reader, "alpha", SearchOptions::default()).unwrap().hits, [] as [crate::search::SearchHit; 0]);
        }
    }

    #[test]
    fn multiline_granule_does_not_satisfy_line_local_token_and() {
        let source = crate::writer::pack_bytes(b"alpha beta\n", crate::writer::WriterOptions::default()).unwrap();
        let target = crate::writer::pack_bytes(b"alpha\nbeta\n", crate::writer::WriterOptions::default()).unwrap();
        let memory_reader = QztReader::open(&target).unwrap();
        let file_reader = QztFileReader::open_read_at(target.as_slice(), target.len() as u64).unwrap();
        for legacy in [false, true] {
            let mut sidecar = if legacy { legacy_fixture(&source, SidecarIndexKind::Token) }
                else { build_search_sidecar(&source, SidecarIndexKind::Token).unwrap() };
            retarget_fixture(&mut sidecar, &target);
            let memory = QziSidecar::open(&target, &sidecar).unwrap();
            let file = QziFileSidecar::open_read_at(sidecar.as_slice(), sidecar.len() as u64, &file_reader).unwrap();
            assert_eq!(memory.search(&memory_reader, "alpha beta", SearchOptions::default()).unwrap().hits, [] as [crate::search::SearchHit; 0]);
            assert_eq!(file.search(&file_reader, "alpha beta", SearchOptions::default()).unwrap().hits, [] as [crate::search::SearchHit; 0]);
        }
    }

    #[test]
    fn qzi_v1_v2_reports_declaration_without_claiming_verified_coverage() {
        type CoverageCase<'a> = (&'a [u8], &'a [u8], &'a str, bool, usize, Option<&'a str>);
        let cases: &[CoverageCase<'_>] = &[
            (b"bravo\n", b"alpha\n", "alpha", true, 0, None),
            (b"bravo\n", b"alpha\n", "alpha", false, 0, Some("missing_required_key_in_incomplete_index")),
            (b"alpha\nbravo\n", b"alpha\nalpha\n", "alpha", true, 1, None),
            (b"alpha\n", b"alpha\n", "alpha", false, 1, None),
            (b"alpha\n", b"bravo\n", "alpha", true, 0, None),
        ];
        for kind in [SidecarIndexKind::Token, SidecarIndexKind::Ngram { n: 3 }] {
            for legacy in [false, true] {
                for &(source, target, query, declared, expected_hits, incomplete) in cases {
                    let source = crate::writer::pack_bytes(source, crate::writer::WriterOptions::default()).unwrap();
                    let target = crate::writer::pack_bytes(target, crate::writer::WriterOptions::default()).unwrap();
                    let mut sidecar = if legacy { legacy_fixture(&source, kind) }
                        else { build_search_sidecar(&source, kind).unwrap() };
                    retarget_fixture(&mut sidecar, &target);
                    rewrite_fixture_manifest(&mut sidecar, |manifest| manifest.complete = declared);

                    let memory_reader = QztReader::open(&target).unwrap();
                    let file_reader = QztFileReader::open_read_at(target.as_slice(), target.len() as u64).unwrap();
                    let memory = QziSidecar::open(&target, &sidecar).unwrap();
                    let file = QziFileSidecar::open_read_at(sidecar.as_slice(), sidecar.len() as u64, &file_reader).unwrap();
                    for report in [
                        memory.search(&memory_reader, query, SearchOptions::default()).unwrap(),
                        file.search(&file_reader, query, SearchOptions::default()).unwrap(),
                    ] {
                        assert_eq!(report.hits.len(), expected_hits, "{kind:?} legacy={legacy}");
                        assert_eq!(report.index_complete_declared, declared, "{kind:?} legacy={legacy}");
                        assert!(!report.index_coverage_verified, "{kind:?} legacy={legacy}");
                        assert_eq!(report.incomplete_reason, incomplete, "{kind:?} legacy={legacy}");
                        assert!(report.hits.iter().all(|hit| hit.source == "verified_original_bytes"));
                        assert!(!report.capped);
                        assert_eq!(report.stop_reason, None);
                    }
                }
            }
        }
    }

    #[test]
    fn token_boundary_read_preflights_adjacent_chunk_and_logical_bytes() {
        let source = crate::writer::pack_bytes(b"alpha\n", crate::writer::WriterOptions::default()).unwrap();
        let options = crate::writer::WriterOptions {
            chunker: crate::chunker::ChunkerOptions { target_chunk_size: 5, max_chunk_size: 5 },
            ..crate::writer::WriterOptions::default()
        };
        let target = crate::writer::pack_bytes(b"alphabet\n", options).unwrap();
        let mut sidecar = build_search_sidecar(&source, SidecarIndexKind::Token).unwrap();
        retarget_fixture(&mut sidecar, &target);
        mutate_first_granule(&mut sidecar, |record, _| {
            record[8..12].copy_from_slice(&5_u32.to_le_bytes());
        });
        let file_reader = QztFileReader::open_read_at(target.as_slice(), target.len() as u64).unwrap();
        assert!(file_reader.skeleton_details().chunk_entries.len() >= 2);
        let file = QziFileSidecar::open_read_at(sidecar.as_slice(), sidecar.len() as u64, &file_reader).unwrap();
        for (options, reason) in [
            (SearchOptions { max_decoded_bytes: 5, ..SearchOptions::default() }, "max_decoded_bytes"),
            (SearchOptions { max_physical_decoded_chunks: 1, ..SearchOptions::default() }, "max_physical_decoded_chunks"),
            (SearchOptions { max_physical_decoded_bytes: 5, ..SearchOptions::default() }, "max_physical_decoded_bytes"),
        ] {
            let report = file.search(&file_reader, "alpha", options).unwrap();
            assert_eq!(report.stop_reason, Some(reason));
            assert!(report.capped);
            assert_eq!(report.hits, [] as [crate::search::SearchHit; 0]);
            assert_eq!(report.metrics.physical_decoded_chunks, 1);
        }
    }

    #[test]
    fn qzi_v1_v2_early_reports_keep_query_and_cap_status_independent() {
        let container = crate::writer::pack_bytes(
            b"alpha beta\n", crate::writer::WriterOptions::default(),
        ).unwrap();
        let memory_reader = QztReader::open(&container).unwrap();
        let file_reader = QztFileReader::open_read_at(container.as_slice(), container.len() as u64).unwrap();
        for kind in [SidecarIndexKind::Token, SidecarIndexKind::Ngram { n: 3 }] {
            for legacy in [false, true] {
                let mut sidecar = if legacy { legacy_fixture(&container, kind) }
                    else { build_search_sidecar(&container, kind).unwrap() };
                rewrite_fixture_manifest(&mut sidecar, |manifest| manifest.complete = false);
                let memory = QziSidecar::open(&container, &sidecar).unwrap();
                let file = QziFileSidecar::open_read_at(sidecar.as_slice(), sidecar.len() as u64, &file_reader).unwrap();
                if matches!(kind, SidecarIndexKind::Ngram { .. }) {
                    for report in [
                        memory.search(&memory_reader, "beta\nalpha", SearchOptions::default()).unwrap(),
                        file.search(&file_reader, "beta\nalpha", SearchOptions::default()).unwrap(),
                    ] {
                        assert_eq!(report.incomplete_reason, None);
                        assert!(report.metrics.posting_bytes_read > 0);
                        assert_eq!(report.metrics.verified_matches, 0);
                        assert!(!report.capped);
                    }
                }
                let unsupported = if kind == SidecarIndexKind::Token { "!!!" } else { "a" };
                let expected = if kind == SidecarIndexKind::Token {
                    "query_has_no_indexable_tokens"
                } else { "query_shorter_than_ngram_n" };
                for report in [
                    memory.search(&memory_reader, unsupported, SearchOptions::default()).unwrap(),
                    file.search(&file_reader, unsupported, SearchOptions::default()).unwrap(),
                ] {
                    assert_eq!(report.incomplete_reason, Some(expected));
                    assert_eq!(report.stop_reason, None);
                    assert!(!report.capped);
                    assert!(!report.index_complete_declared);
                    assert!(!report.index_coverage_verified);
                    assert_eq!(report.hits, [] as [crate::search::SearchHit; 0]);
                }

                for (options, reason) in [
                    (SearchOptions { max_candidate_granules: 0, ..SearchOptions::default() }, "max_candidate_granules"),
                    (SearchOptions { max_search_results: 0, ..SearchOptions::default() }, "max_search_results"),
                    (SearchOptions { max_decoded_bytes: 0, ..SearchOptions::default() }, "max_decoded_bytes"),
                    (SearchOptions { max_physical_decoded_bytes: 0, ..SearchOptions::default() }, "max_physical_decoded_bytes"),
                    (SearchOptions { max_physical_decoded_chunks: 0, ..SearchOptions::default() }, "max_physical_decoded_chunks"),
                ] {
                    for report in [
                        memory.search(&memory_reader, "alpha", options).unwrap(),
                        file.search(&file_reader, "alpha", options).unwrap(),
                    ] {
                        assert_eq!(report.stop_reason, Some(reason), "{kind:?} legacy={legacy}");
                        assert!(report.capped);
                        assert_eq!(report.incomplete_reason, None);
                        assert!(!report.index_complete_declared);
                        assert!(!report.index_coverage_verified);
                        assert_eq!(report.hits, [] as [crate::search::SearchHit; 0]);
                    }
                }
            }
        }
    }

    fn checksum_fixture(label: &[u8]) -> CborValue {
        checksum_value(&Checksum::blake3(label))
    }

    fn section_fixture() -> CborValue {
        CborValue::Map(vec![
            text_pair("offset", CborValue::Integer(0)),
            text_pair("size", CborValue::Integer(0)),
            text_pair("checksum", checksum_fixture(b"section")),
        ])
    }

    fn manifest_fixture(high_df_per_million: CborValue) -> CborValue {
        CborValue::Map(vec![
            text_pair("schema", CborValue::Text("qzt.sidecar.v1".to_owned())),
            text_pair("source_container_id", CborValue::Bytes(vec![0; 16])),
            text_pair(
                "source_format_version",
                CborValue::Array(vec![CborValue::Integer(0), CborValue::Integer(1)]),
            ),
            text_pair("source_original_checksum", checksum_fixture(b"source")),
            text_pair("source_qzt_footer_checksum", checksum_fixture(b"footer")),
            text_pair("index_type", CborValue::Text("token".to_owned())),
            text_pair("ngram_n", CborValue::Null),
            text_pair("complete", CborValue::Bool(true)),
            text_pair("high_df_per_million", high_df_per_million),
            text_pair(
                "index_manifest",
                CborValue::Map(vec![
                    text_pair("schema", CborValue::Text("qzt.search-index.v1".to_owned())),
                    text_pair("kind", CborValue::Text("token".to_owned())),
                    text_pair("posting_granularity", CborValue::Text("line".to_owned())),
                    text_pair("index_size_bytes", CborValue::Integer(0)),
                    text_pair("source_size_bytes", CborValue::Integer(0)),
                ]),
            ),
            text_pair(
                "sections",
                CborValue::Map(vec![
                    text_pair("granules", section_fixture()),
                    text_pair("terms", section_fixture()),
                    text_pair("postings", section_fixture()),
                ]),
            ),
        ])
    }

    #[test]
    fn manifest_u32_overflow_preserves_resource_limit_error() {
        let overflow = CborValue::Integer(i128::from(u32::MAX) + 1);
        let bytes = encode_deterministic(&manifest_fixture(overflow)).expect("manifest encodes");
        let err = decode_manifest(&bytes).expect_err("oversized u32 is rejected");
        assert!(matches!(err, QztError::ResourceLimitExceeded));
    }

    #[test]
    fn manifest_rejects_unsupported_source_format_version() {
        let mut fixture = manifest_fixture(CborValue::Integer(0));
        let CborValue::Map(entries) = &mut fixture else {
            panic!("fixture must be a map");
        };
        for (key, value) in entries.iter_mut() {
            if key == &CborValue::Text("source_format_version".to_owned()) {
                *value = CborValue::Array(vec![CborValue::Integer(0), CborValue::Integer(2)]);
            }
        }
        let bytes = encode_deterministic(&fixture).expect("manifest encodes");
        let err = decode_manifest(&bytes).expect_err("newer minor is rejected");
        assert_eq!(err, QztError::UnsupportedVersion);
    }

    #[test]
    fn decoders_reject_impossible_counts_before_allocation() {
        let impossible = u64::MAX.to_le_bytes();
        let limits = SidecarLimits::default();
        assert!(decode_granules(&impossible, GranuleEncoding::LegacyV1, limits).is_err());
        assert!(decode_granules(&impossible, GranuleEncoding::LineImpliedV2, limits).is_err());
        assert!(decode_terms(&impossible, TermEncoding::LegacyV1, limits).is_err());
        assert!(decode_terms(&impossible, TermEncoding::CompactV2, limits).is_err());
    }

    #[test]
    fn manifest_schema_and_encoding_fields_are_a_fixed_contract() {
        let mut v1_with_encoding = manifest_fixture(CborValue::Integer(0));
        let CborValue::Map(fields) = &mut v1_with_encoding else {
            panic!("manifest must be a map");
        };
        fields.push(text_pair(
            "granule_encoding",
            CborValue::Text("legacy-v1".to_owned()),
        ));
        let bytes = encode_deterministic(&v1_with_encoding).expect("manifest should encode");
        assert!(decode_manifest(&bytes).is_err(), "v1 must omit encoding fields");

        let mut v2_legacy_pair = manifest_fixture(CborValue::Integer(0));
        let CborValue::Map(fields) = &mut v2_legacy_pair else {
            panic!("manifest must be a map");
        };
        for (key, value) in fields.iter_mut() {
            if key == &CborValue::Text("schema".to_owned()) {
                *value = CborValue::Text("qzt.sidecar.v2".to_owned());
            }
        }
        fields.push(text_pair(
            "granule_encoding",
            CborValue::Text("legacy-v1".to_owned()),
        ));
        fields.push(text_pair(
            "term_encoding",
            CborValue::Text("legacy-v1".to_owned()),
        ));
        let bytes = encode_deterministic(&v2_legacy_pair).expect("manifest should encode");
        assert!(
            decode_manifest(&bytes).is_err(),
            "v2 must use compact term encoding"
        );
    }

    #[test]
    fn legacy_granule_records_remain_decodable() {
        let expected = vec![SearchGranule {
            granule_id: 0,
            logical_offset: 4,
            byte_length: 9,
            chunk_start: 2,
            chunk_end: 4,
            first_line: Some(7),
            line_count: Some(3),
        }];
        let bytes = encode_granules(&expected, GranuleEncoding::LegacyV1)
            .expect("legacy records should encode");
        assert_eq!(
            decode_granules(
                &bytes,
                GranuleEncoding::LegacyV1,
                SidecarLimits::default(),
            )
                .expect("legacy records should decode"),
            expected
        );
    }

    #[test]
    fn file_term_dictionary_rejects_unsorted_bad_hash_flags_and_ranges() {
        let entry = |key: &[u8], offset: u64, size: u64| TermDictionaryEntry {
            key: key.to_vec(),
            key_hash: key_hash(key),
            document_frequency: 0,
            granule_frequency: 1,
            posting_offset: offset,
            posting_size: size,
            skip_offset: 0,
            skip_size: 0,
            flags: 0,
        };
        let valid = vec![entry(b"alpha", 0, 1), entry(b"beta", 1, 1)];
        assert!(validate_file_term_dictionary(&valid, 2, TermEncoding::LegacyV1, 1).is_ok());

        let mut bad_hash = valid.clone();
        bad_hash[0].key_hash[0] ^= 1;
        assert_eq!(
            validate_file_term_dictionary(&bad_hash, 2, TermEncoding::LegacyV1, 1),
            Err(QztError::ContainerCorrupt)
        );

        let mut bad_flags = valid.clone();
        bad_flags[0].flags = 1;
        assert_eq!(
            validate_file_term_dictionary(&bad_flags, 2, TermEncoding::LegacyV1, 1),
            Err(QztError::InvalidFlags)
        );

        let mut bad_range = valid.clone();
        bad_range[1].posting_offset = 0;
        assert_eq!(
            validate_file_term_dictionary(&bad_range, 2, TermEncoding::LegacyV1, 1),
            Err(QztError::ContainerCorrupt)
        );

        let mut unsorted = valid.clone();
        unsorted.swap(0, 1);
        assert_eq!(
            validate_file_term_dictionary(&unsorted, 2, TermEncoding::LegacyV1, 1),
            Err(QztError::ContainerCorrupt)
        );

        let mut impossible_frequency = valid;
        impossible_frequency[0].granule_frequency = 2;
        assert_eq!(
            validate_file_term_dictionary(
                &impossible_frequency,
                2,
                TermEncoding::LegacyV1,
                1,
            ),
            Err(QztError::ContainerCorrupt)
        );
    }

    #[test]
    fn posting_decode_enforces_one_cumulative_id_budget() {
        let entries = vec![
            TermDictionaryEntry {
                key: b"a".to_vec(),
                key_hash: key_hash(b"a"),
                document_frequency: 0,
                granule_frequency: 1,
                posting_offset: 0,
                posting_size: 1,
                skip_offset: 0,
                skip_size: 0,
                flags: 0,
            },
            TermDictionaryEntry {
                key: b"b".to_vec(),
                key_hash: key_hash(b"b"),
                document_frequency: 0,
                granule_frequency: 1,
                posting_offset: 1,
                posting_size: 1,
                skip_offset: 0,
                skip_size: 0,
                flags: 0,
            },
        ];
        let limits = SidecarLimits {
            max_decoded_posting_ids: 1,
            ..SidecarLimits::default()
        };

        assert_eq!(
            decode_posting_section(&[0, 0], &entries, limits),
            Err(QztError::ResourceLimitExceeded)
        );
    }

    #[test]
    fn section_limits_are_checked_before_section_io_or_decode() {
        let mut manifest = decode_manifest(
            &encode_deterministic(&manifest_fixture(CborValue::Integer(0)))
                .expect("manifest encodes"),
        )
        .expect("manifest decodes");
        manifest.granules.size = 65;
        let limits = SidecarLimits {
            max_granule_count: 1,
            ..SidecarLimits::default()
        };
        assert_eq!(
            validate_manifest_resource_limits(&manifest, limits),
            Err(QztError::ResourceLimitExceeded)
        );
    }

    #[test]
    fn in_memory_and_file_open_fail_closed_on_term_frequency_tamper() {
        let container = crate::writer::pack_bytes_with_container_id(
            b"alpha\n",
            [0x92; 16],
            crate::writer::WriterOptions::default(),
        )
        .expect("container should pack");
        let mut sidecar = build_search_sidecar(&container, SidecarIndexKind::Token)
            .expect("sidecar should build");
        let manifest_size = u64_to_usize(read_u64_le(&sidecar[8..16]).expect("manifest size"))
            .expect("manifest fits memory");
        let old_manifest_end = HEADER_LEN + manifest_size;
        let mut manifest = decode_manifest(&sidecar[HEADER_LEN..old_manifest_end])
            .expect("manifest should decode");
        assert_eq!(manifest.term_encoding, TermEncoding::CompactV2);
        let term_start = old_manifest_end
            + u64_to_usize(manifest.terms.offset).expect("term offset fits memory");
        let term_end = term_start + u64_to_usize(manifest.terms.size).expect("term size fits memory");
        let term_bytes = &mut sidecar[term_start..term_end];
        let mut cursor = 8;
        let key_len = u64_to_usize(read_varuint(term_bytes, &mut cursor).expect("key length"))
            .expect("key length fits memory");
        cursor += key_len;
        assert_eq!(term_bytes[cursor], 1, "fixture frequency must be one-byte 1");
        term_bytes[cursor] = 2;
        manifest.terms.checksum = Checksum::blake3(term_bytes);

        let manifest_bytes = encode_manifest(&manifest).expect("manifest should re-encode");
        let mut tampered = Vec::new();
        tampered.extend_from_slice(SIDECAR_MAGIC);
        tampered.extend_from_slice(&(manifest_bytes.len() as u64).to_le_bytes());
        tampered.extend_from_slice(&manifest_bytes);
        tampered.extend_from_slice(&sidecar[old_manifest_end..]);
        let reader = QztFileReader::open_read_at(container.as_slice(), container.len() as u64)
            .expect("file reader should open");

        assert_eq!(
            QziSidecar::open(&container, &tampered).map(|_| ()),
            Err(QztError::ContainerCorrupt)
        );
        assert_eq!(
            QziFileSidecar::open_read_at(tampered.as_slice(), tampered.len() as u64, &reader)
                .map(|_| ()),
            Err(QztError::ContainerCorrupt)
        );
    }

    #[cfg(feature = "internal-testing")]
    #[test]
    fn legacy_saved_key_hash_is_checked_with_valid_section_checksum() {
        let container = crate::writer::pack_bytes_with_container_id(
            b"alpha\n",
            [0x93; 16],
            crate::writer::WriterOptions::default(),
        )
        .expect("container should pack");
        let mut sidecar = legacy_fixture(&container, SidecarIndexKind::Token);
        let wrong_hash = [key_hash(b"alpha")[0] ^ 1];
        mutate_sidecar_section_for_testing(&mut sidecar, 1, 8 + 8 + 5, &wrong_hash)
            .expect("legacy key hash should be patched with a valid section checksum");
        let reader = QztFileReader::open_read_at(container.as_slice(), container.len() as u64)
            .expect("file reader should open");

        assert_eq!(
            QziSidecar::open(&container, &sidecar).map(|_| ()),
            Err(QztError::ContainerCorrupt)
        );
        assert_eq!(
            QziFileSidecar::open_read_at(sidecar.as_slice(), sidecar.len() as u64, &reader)
                .map(|_| ()),
            Err(QztError::ContainerCorrupt)
        );
    }

    #[test]
    fn legacy_bad_first_hash_stops_before_later_malformed_record() {
        let entry = |key: &[u8]| TermDictionaryEntry {
            key: key.to_vec(),
            key_hash: key_hash(key),
            document_frequency: 0,
            granule_frequency: 1,
            posting_offset: 0,
            posting_size: 1,
            skip_offset: 0,
            skip_size: 0,
            flags: 0,
        };
        let mut bytes = encode_terms(&[entry(b"alpha"), entry(b"beta")], TermEncoding::LegacyV1)
            .expect("legacy terms should encode");
        bytes[8 + 8 + 5] ^= 1;
        let second_key_len = 8 + 8 + 5 + 16 + 7 * 8;
        bytes[second_key_len..second_key_len + 8].fill(0xff);
        assert_eq!(
            decode_terms(&bytes, TermEncoding::LegacyV1, SidecarLimits::default()),
            Err(QztError::ContainerCorrupt)
        );
    }

    #[test]
    fn qzi_granule_claiming_two_chunks_for_one_chunk_is_rejected() {
        let container = crate::writer::pack_bytes_with_container_id(
            b"alpha\n",
            [0x95; 16],
            crate::writer::WriterOptions::default(),
        )
        .expect("container should pack");
        let mut sidecar = build_search_sidecar(&container, SidecarIndexKind::Token)
            .expect("sidecar should build");
        let manifest_size = usize::try_from(read_u64_le(&sidecar[8..16]).expect("manifest size"))
            .expect("manifest fits memory");
        let section_start = HEADER_LEN + manifest_size;
        let mut manifest = decode_manifest(&sidecar[HEADER_LEN..section_start])
            .expect("manifest should decode");
        assert_eq!(manifest.granule_encoding, GranuleEncoding::LineImpliedV2);
        let record_start = section_start + 8;
        sidecar[record_start + 16..record_start + 20].copy_from_slice(&2_u32.to_le_bytes());
        let granule_end = section_start + usize::try_from(manifest.granules.size).unwrap();
        manifest.granules.checksum = Checksum::blake3(&sidecar[section_start..granule_end]);
        let manifest_bytes = encode_manifest(&manifest).expect("manifest should re-encode");
        assert_eq!(manifest_bytes.len(), manifest_size);
        sidecar[HEADER_LEN..section_start].copy_from_slice(&manifest_bytes);

        assert_eq!(
            QziSidecar::open(&container, &sidecar).map(|_| ()),
            Err(QztError::ChunkTableInvalid)
        );
    }

    #[test]
    fn token_and_ngram_v1_v2_reject_invalid_granules_on_both_reader_paths() {
        let container = crate::writer::pack_bytes_with_container_id(
            b"alpha\n",
            [0x96; 16],
            crate::writer::WriterOptions::default(),
        )
        .unwrap();
        let memory_reader = QztReader::open(&container).unwrap();
        let file_reader =
            QztFileReader::open_read_at(container.as_slice(), container.len() as u64).unwrap();
        for kind in [SidecarIndexKind::Token, SidecarIndexKind::Ngram { n: 3 }] {
            for legacy in [false, true] {
                let valid = if legacy {
                    legacy_fixture(&container, kind)
                } else {
                    build_search_sidecar(&container, kind).unwrap()
                };
                let memory = QziSidecar::open(&container, &valid).unwrap();
                let file = QziFileSidecar::open_read_at(
                    valid.as_slice(), valid.len() as u64, &file_reader,
                )
                .unwrap();
                assert_eq!(
                    memory.search(&memory_reader, "alpha", SearchOptions::default()).unwrap().hits,
                    file.search(&file_reader, "alpha", SearchOptions::default()).unwrap().hits,
                    "valid kind={kind:?} legacy={legacy}",
                );
                for case in 0..6 {
                    let mut bad = valid.clone();
                    mutate_first_granule(&mut bad, |record, encoding| {
                        let (offset, length, start, end) = match encoding {
                            GranuleEncoding::LegacyV1 => (8, 16, 24, 32),
                            GranuleEncoding::LineImpliedV2 => (0, 8, 12, 16),
                        };
                        let put = |record: &mut [u8], position: usize, value: u64| {
                            if encoding == GranuleEncoding::LegacyV1 {
                                record[position..position + 8].copy_from_slice(&value.to_le_bytes());
                            } else {
                                record[position..position + 4]
                                    .copy_from_slice(&u32::try_from(value).unwrap().to_le_bytes());
                            }
                        };
                        match case {
                            0 => put(record, end, 2), // one real chunk, two claimed
                            1 => put(record, end, 0), // empty span
                            2 => {
                                put(record, start, 2);
                                put(record, end, u64::from(legacy));
                            }
                            3 => record[offset..offset + 8].copy_from_slice(&u64::MAX.to_le_bytes()),
                            4 => put(record, length, 0),
                            5 => put(record, end, if legacy { u64::MAX } else { u64::from(u32::MAX) }),
                            _ => unreachable!(),
                        }
                    });
                    assert!(
                        QziSidecar::open(&container, &bad).is_err(),
                        "memory kind={kind:?} legacy={legacy} case={case}",
                    );
                    let lazy = QziFileSidecar::open_read_at(
                        bad.as_slice(), bad.len() as u64, &file_reader,
                    )
                    .unwrap();
                    assert!(
                        lazy.search(&file_reader, "alpha", SearchOptions::default()).is_err(),
                        "file kind={kind:?} legacy={legacy} case={case}",
                    );
                }
            }
        }
    }

    #[test]
    fn search_budgets_apply_to_v1_v2_token_and_ngram_on_both_reader_paths() {
        let container = crate::writer::pack_bytes(
            b"alpha beta\n",
            crate::writer::WriterOptions::default(),
        ).unwrap();
        let memory_reader = QztReader::open(&container).unwrap();
        let file_reader = QztFileReader::open_read_at(container.as_slice(), container.len() as u64).unwrap();
        for kind in [SidecarIndexKind::Token, SidecarIndexKind::Ngram { n: 3 }] {
            for legacy in [false, true] {
                let bytes = if legacy { legacy_fixture(&container, kind) } else { build_search_sidecar(&container, kind).unwrap() };
                let memory = QziSidecar::open(&container, &bytes).unwrap();
                let file = QziFileSidecar::open_read_at(bytes.as_slice(), bytes.len() as u64, &file_reader).unwrap();
                let query = "alpha";
                let too_long = SearchOptions { max_query_bytes: 4, ..Default::default() };
                assert_eq!(memory.search(&memory_reader, query, too_long).map(|_| ()), Err(QztError::ResourceLimitExceeded));
                assert_eq!(file.search(&file_reader, query, too_long).map(|_| ()), Err(QztError::ResourceLimitExceeded));
                let no_chunks = SearchOptions { max_physical_decoded_chunks: 0, ..Default::default() };
                let memory_report = memory.search(&memory_reader, query, no_chunks).unwrap();
                let file_report = file.search(&file_reader, query, no_chunks).unwrap();
                assert_eq!(memory_report.stop_reason, Some("max_physical_decoded_chunks"));
                assert_eq!(file_report.stop_reason, memory_report.stop_reason);
                assert_eq!(memory_report.hits, [] as [crate::search::SearchHit; 0]);
                assert_eq!(file_report.hits, [] as [crate::search::SearchHit; 0]);
                let expected = memory.search(&memory_reader, query, SearchOptions::default()).unwrap();
                let actual = file.search(&file_reader, query, SearchOptions::default()).unwrap();
                assert_eq!(actual.hits, expected.hits);
            }
        }
    }

    #[test]
    fn malformed_candidate_is_checked_before_memory_cap_but_lazy_cap_skips_unread_record() {
        let container = crate::writer::pack_bytes_with_container_id(
            b"alpha\n", [0x97; 16], crate::writer::WriterOptions::default(),
        ).unwrap();
        let reader = QztReader::open(&container).unwrap();
        let file_reader = QztFileReader::open_read_at(container.as_slice(), container.len() as u64)
            .unwrap();
        let valid = build_search_sidecar(&container, SidecarIndexKind::Token).unwrap();
        let mut raw = match QziSidecar::open(&container, &valid).unwrap().index {
            SidecarSearchIndex::Token(index) => index,
            SidecarSearchIndex::Ngram(_) => unreachable!(),
        };
        raw.granules[0].chunk_end = 2;
        let cap = SearchOptions { max_candidate_granules: 0, ..SearchOptions::default() };
        assert_eq!(
            raw.search(&reader, "alpha", cap).map(|_| ()),
            Err(QztError::ChunkTableInvalid),
        );

        let mut bad = valid;
        mutate_first_granule(&mut bad, |record, _| {
            record[16..20].copy_from_slice(&2_u32.to_le_bytes());
        });
        let lazy = QziFileSidecar::open_read_at(bad.as_slice(), bad.len() as u64, &file_reader)
            .unwrap();
        let capped = lazy.search(&file_reader, "alpha", cap).unwrap();
        assert!(capped.capped);
        assert_eq!(capped.metrics.candidate_chunks, 0);
        assert_eq!(
            lazy.search(&file_reader, "alpha", SearchOptions::default()).map(|_| ()),
            Err(QztError::ChunkTableInvalid),
        );
    }

    #[test]
    fn granule_coordinates_respect_chunk_boundaries_eof_and_continuation() {
        let options = crate::writer::WriterOptions {
            chunker: crate::chunker::ChunkerOptions {
                target_chunk_size: 4,
                max_chunk_size: 4,
            },
            ..crate::writer::WriterOptions::default()
        };
        let input = b"abcdefghij\nxy\n";
        let container = crate::writer::pack_bytes_with_container_id(input, [0x98; 16], options)
            .unwrap();
        let reader = QztReader::open(&container).unwrap();
        let entries = &reader.skeleton_details().chunk_entries;
        let size = input.len() as u64;
        assert!(entries.len() >= 3);
        let sidecar = build_search_sidecar(&container, SidecarIndexKind::Token).unwrap();
        let opened = QziSidecar::open(&container, &sidecar).unwrap();
        let SidecarSearchIndex::Token(index) = opened.index else { unreachable!() };
        let long_line = &index.granules[0];
        assert!(long_line.chunk_end - long_line.chunk_start > 1);
        validate_granule_chunk_span(long_line, entries, size).unwrap();
        let mut narrow = long_line.clone();
        narrow.chunk_end -= 1;
        assert_eq!(
            validate_granule_chunk_span(&narrow, entries, size),
            Err(QztError::ChunkTableInvalid),
        );
        let mut wide = long_line.clone();
        wide.chunk_end = entries.len() as u64;
        assert_eq!(
            validate_granule_chunk_span(&wide, entries, size),
            Err(QztError::ChunkTableInvalid),
        );
        let mut shifted = long_line.clone();
        shifted.logical_offset = entries.last().unwrap().logical_offset;
        shifted.byte_length = 1;
        assert_eq!(
            validate_granule_chunk_span(&shifted, entries, size),
            Err(QztError::ChunkTableInvalid),
        );
        let mut at_boundary = long_line.clone();
        at_boundary.logical_offset = entries[1].logical_offset;
        at_boundary.byte_length = entries[1].uncompressed_size;
        at_boundary.chunk_start = 1;
        at_boundary.chunk_end = 2;
        validate_granule_chunk_span(&at_boundary, entries, size).unwrap();
        at_boundary.logical_offset = size - 1;
        at_boundary.byte_length = 1;
        at_boundary.chunk_start = (entries.len() - 1) as u64;
        at_boundary.chunk_end = entries.len() as u64;
        validate_granule_chunk_span(&at_boundary, entries, size).unwrap();
        at_boundary.logical_offset = size;
        assert_eq!(
            validate_granule_chunk_span(&at_boundary, entries, size),
            Err(QztError::LogicalRangeOutOfBounds),
        );
    }

    #[test]
    fn empty_source_has_zero_granules_in_both_encodings_and_readers() {
        let container = crate::writer::pack_bytes_with_container_id(
            b"", [0x99; 16], crate::writer::WriterOptions::default(),
        ).unwrap();
        let file_reader = QztFileReader::open_read_at(container.as_slice(), container.len() as u64)
            .unwrap();
        for kind in [SidecarIndexKind::Token, SidecarIndexKind::Ngram { n: 3 }] {
            for legacy in [false, true] {
                let sidecar = if legacy { legacy_fixture(&container, kind) }
                    else { build_search_sidecar(&container, kind).unwrap() };
                assert!(QziSidecar::open(&container, &sidecar).is_ok());
                assert!(QziFileSidecar::open_read_at(
                    sidecar.as_slice(), sidecar.len() as u64, &file_reader,
                ).is_ok());
            }
        }
    }

    #[test]
    fn search_rejects_a_reader_other_than_the_bound_container() {
        let container = crate::writer::pack_bytes_with_container_id(
            b"alpha\n",
            [0x93; 16],
            crate::writer::WriterOptions::default(),
        )
        .expect("bound container should pack");
        let other = crate::writer::pack_bytes_with_container_id(
            b"alpha\n",
            [0x94; 16],
            crate::writer::WriterOptions::default(),
        )
        .expect("other container should pack");
        let sidecar_bytes = build_search_sidecar(&container, SidecarIndexKind::Token)
            .expect("sidecar should build");
        let sidecar = QziSidecar::open(&container, &sidecar_bytes).expect("sidecar should open");
        let memory_other = QztReader::open(&other).expect("other reader should open");
        assert_eq!(
            sidecar
                .search(&memory_other, "alpha", SearchOptions::default())
                .map(|_| ()),
            Err(QztError::ContainerIdMismatch)
        );

        let bound_reader =
            QztFileReader::open_read_at(container.as_slice(), container.len() as u64)
                .expect("bound file reader should open");
        let other_reader = QztFileReader::open_read_at(other.as_slice(), other.len() as u64)
            .expect("other file reader should open");
        let file_sidecar = QziFileSidecar::open_read_at(
            sidecar_bytes.as_slice(),
            sidecar_bytes.len() as u64,
            &bound_reader,
        )
        .expect("file sidecar should open");
        assert_eq!(
            file_sidecar
                .search(&other_reader, "alpha", SearchOptions::default())
                .map(|_| ()),
            Err(QztError::ContainerIdMismatch)
        );
    }

    #[test]
    fn v1_sidecar_payload_remains_readable_after_v2_introduction() {
        let container = crate::writer::pack_bytes_with_container_id(
            b"alpha\nbeta\n",
            [0x91; 16],
            crate::writer::WriterOptions::default(),
        )
        .expect("container should pack");
        let reader = QztFileReader::open_read_at(container.as_slice(), container.len() as u64)
            .expect("file reader should open");
        let index = RawTokenIndex::build_from_file(
            &reader,
            crate::search::TokenIndexBuildOptions::default(),
        )
        .expect("index should build");
        let granules = encode_granules(&index.granules, GranuleEncoding::LegacyV1)
            .expect("legacy granules should encode");
        let terms = encode_terms(&index.terms, TermEncoding::LegacyV1)
            .expect("legacy terms should encode");
        let postings = encode_posting_section(&index.postings).expect("postings should encode");
        let terms_offset = granules.len() as u64;
        let postings_offset = terms_offset + terms.len() as u64;
        let manifest = SidecarManifest {
            source_container_id: index.container_id,
            source_original_checksum: reader.skeleton_details().metadata.original_checksum.clone(),
            source_qzt_footer_checksum: reader.footer_checksum().expect("footer checksum"),
            index_type: "token".to_owned(),
            ngram_n: None,
            complete: true,
            high_df_per_million: 200_000,
            index_size_bytes: postings_offset + postings.len() as u64,
            source_size_bytes: index.source_size_bytes,
            format_version: SidecarFormatVersion::V1,
            granule_encoding: GranuleEncoding::LegacyV1,
            term_encoding: TermEncoding::LegacyV1,
            granules: SectionRef {
                offset: 0,
                size: terms_offset,
                checksum: Checksum::blake3(&granules),
            },
            terms: SectionRef {
                offset: terms_offset,
                size: terms.len() as u64,
                checksum: Checksum::blake3(&terms),
            },
            postings: SectionRef {
                offset: postings_offset,
                size: postings.len() as u64,
                checksum: Checksum::blake3(&postings),
            },
        };
        let manifest_bytes = encode_manifest(&manifest).expect("v1 manifest should encode");
        let mut manifest_value =
            validate_deterministic(&manifest_bytes).expect("v1 manifest should decode");
        let CborValue::Map(fields) = &mut manifest_value else {
            panic!("manifest must be a map");
        };
        fields.retain(|(key, _)| {
            key != &CborValue::Text("granule_encoding".to_owned())
                && key != &CborValue::Text("term_encoding".to_owned())
        });
        let manifest_bytes =
            encode_deterministic(&manifest_value).expect("legacy manifest should re-encode");
        let mut sidecar = Vec::new();
        sidecar.extend_from_slice(SIDECAR_MAGIC);
        sidecar.extend_from_slice(&(manifest_bytes.len() as u64).to_le_bytes());
        sidecar.extend_from_slice(&manifest_bytes);
        sidecar.extend_from_slice(&granules);
        sidecar.extend_from_slice(&terms);
        sidecar.extend_from_slice(&postings);

        assert!(QziSidecar::open(&container, &sidecar).is_ok());
        assert!(QziFileSidecar::open_read_at(sidecar.as_slice(), sidecar.len() as u64, &reader)
            .is_ok());
    }
}

#[cfg(test)]
mod varuint_tests {
    use super::read_varuint;
    use crate::error::QztError;
    use crate::varuint_contract::{assert_fixed_cases, assert_matches_oracle};

    #[test]
    fn read_varuint_fixed_input_classes() {
        assert_fixed_cases(read_varuint, QztError::ContainerCorrupt);
    }

    #[test]
    fn read_varuint_matches_canonical_oracle() {
        assert_matches_oracle(read_varuint, QztError::ContainerCorrupt);
    }
}
