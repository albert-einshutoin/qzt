use std::collections::{BTreeMap, BTreeSet};
use std::borrow::Cow;
use std::time::Instant;

use crate::chunk_table::{ChunkEntry, chunk_index_for_logical_offset};
use crate::error::{QztError, Result, SearchResult, check_limit};
use crate::io::ReadAt;
use crate::primitives::{checked_logical_end, u64_to_usize, usize_to_u64};
use crate::reader::{ChunkDecodeCache, QztFileReader, QztReader};
use crate::skeleton::SkeletonDetails;

// QZI v2 can omit line metadata for the default single-line granules.
// Grouped postings need explicit first_line and line_count fields.
const COMPACT_LINE_GRANULE_RECORD_LEN: usize = 20;
const LEGACY_LINE_GRANULE_RECORD_LEN: usize = 56;

pub(crate) fn compact_line_granules_supported(granules: &[SearchGranule]) -> bool {
    granules.iter().enumerate().all(|(index, granule)| {
        granule.granule_id == index as u64
            && granule.first_line == Some(index as u64)
            && granule.line_count == Some(1)
            && u32::try_from(granule.byte_length).is_ok()
            && u32::try_from(granule.chunk_start).is_ok()
            && u32::try_from(granule.chunk_end.saturating_sub(granule.chunk_start)).is_ok()
    })
}

fn serialized_granule_bytes(granules: &[SearchGranule]) -> usize {
    let record_len = if compact_line_granules_supported(granules) {
        COMPACT_LINE_GRANULE_RECORD_LEN
    } else {
        LEGACY_LINE_GRANULE_RECORD_LEN
    };
    8usize.saturating_add(granules.len().saturating_mul(record_len))
}

/// Search index source text model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SearchIndexSource {
    /// Indexes the container's original UTF-8 bytes without Unicode
    /// normalization. Token indexes still apply their ASCII-only case fold.
    RawUtf8,
    /// Reserved for indexes built from normalized UTF-8 text.
    ///
    /// The current transient index builders reject this mode rather than
    /// silently changing byte-offset semantics.
    NormalizedUtf8,
}

/// Posting target granularity implemented by the Phase11 token MVP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostingGranularity {
    Line,
}

/// Admission limits for source index construction and materialized index encoding.
///
/// Counts and distinct key bytes bound named logical structures, not allocator
/// capacity or process RSS. The encoded limit applies independently to transient
/// posting/skip bytes and QZI data sections. Zero permits no work in that unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexBuildLimits {
    /// Maximum retained line granules.
    pub max_granules: u64,
    /// Maximum distinct dictionary keys.
    pub max_distinct_keys: u64,
    /// Maximum distinct key/granule pairs across all posting lists.
    pub max_posting_ids: u64,
    /// Maximum sum of retained distinct key lengths in UTF-8 bytes.
    pub max_key_bytes: u64,
    /// Maximum transient posting/skip bytes or QZI data-section bytes.
    /// QZI header/manifest and allocator spare capacity are excluded.
    pub max_encoded_bytes: u64,
}

impl Default for IndexBuildLimits {
    fn default() -> Self {
        Self {
            max_granules: 1_000_000,
            max_distinct_keys: 262_144,
            max_posting_ids: 8_000_000,
            max_key_bytes: 16 * 1024 * 1024,
            max_encoded_bytes: 128 * 1024 * 1024,
        }
    }
}

pub(crate) fn charge_build(value: &mut u64, amount: u64, name: &'static str, limit: u64) -> SearchResult<()> {
    let next = value.checked_add(amount).ok_or(QztError::ResourceLimitExceeded)?;
    check_limit("index_build", name, limit, next)?;
    *value = next;
    Ok(())
}

impl IndexBuildLimits {
    fn check_parts(self, granules: &[SearchGranule], terms: &[TermDictionaryEntry], postings: &[Vec<u64>]) -> SearchResult<()> {
        let mut count = 0;
        charge_build(&mut count, usize_to_u64(granules.len())?, "max_build_granules", self.max_granules)?;
        count = 0;
        charge_build(&mut count, usize_to_u64(terms.len())?, "max_build_keys", self.max_distinct_keys)?;
        let mut key_bytes = 0;
        for term in terms {
            charge_build(&mut key_bytes, usize_to_u64(term.key.len())?, "max_build_key_bytes", self.max_key_bytes)?;
        }
        count = 0;
        for list in postings {
            charge_build(&mut count, usize_to_u64(list.len())?, "max_build_postings", self.max_posting_ids)?;
        }
        Ok(())
    }
}

/// Build options for the transient raw token index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenIndexBuildOptions {
    /// Text representation whose byte offsets the index refers to.
    pub source: SearchIndexSource,
    /// Unit represented by each posting; currently one original-text line.
    pub posting_granularity: PostingGranularity,
    /// Maximum bytes in one source line, including LF and an optional CR.
    pub max_line_bytes: u64,
    /// Limits checked before growing the source index or encoding postings.
    pub limits: IndexBuildLimits,
}

impl Default for TokenIndexBuildOptions {
    fn default() -> Self {
        Self {
            source: SearchIndexSource::RawUtf8,
            posting_granularity: PostingGranularity::Line,
            max_line_bytes: 16 * 1024 * 1024,
            limits: IndexBuildLimits::default(),
        }
    }
}

/// N-gram unit used by the raw n-gram index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NgramUnit {
    UnicodeScalar,
}

/// Build options for the transient raw n-gram index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NgramIndexBuildOptions {
    /// Text representation whose byte offsets the index refers to.
    pub source: SearchIndexSource,
    /// Unit represented by each posting; currently one original-text line.
    pub posting_granularity: PostingGranularity,
    /// Maximum bytes in one source line, including LF and an optional CR.
    pub max_line_bytes: u64,
    /// Limits checked before growing the source index or encoding postings.
    pub limits: IndexBuildLimits,
    /// Number of Unicode scalar values in each indexed n-gram; must be nonzero.
    pub n: usize,
    /// Whether the dictionary contains every n-gram from the source.
    ///
    /// A missing required key is conclusive only when this is `true`.
    pub complete: bool,
    /// Granule-frequency threshold, per million granules, at which a term is
    /// classified as high document frequency by the query planner.
    pub high_df_per_million: u32,
}

impl Default for NgramIndexBuildOptions {
    fn default() -> Self {
        Self {
            source: SearchIndexSource::RawUtf8,
            posting_granularity: PostingGranularity::Line,
            max_line_bytes: 16 * 1024 * 1024,
            limits: IndexBuildLimits::default(),
            n: 3,
            complete: true,
            high_df_per_million: 200_000,
        }
    }
}

/// Declared n-gram interpretation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NgramDeclaration {
    pub n: usize,
    pub unit: NgramUnit,
    pub normalization: &'static str,
    pub case_fold: bool,
    pub boundary_mode: &'static str,
    pub boundary_window_bytes: u64,
}

/// Planner configuration for candidate limits and high-DF behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannerConfig {
    pub max_candidate_granules_default: u64,
    pub max_decoded_bytes_default: u64,
    pub high_df_per_million: u32,
}

impl Default for PlannerConfig {
    fn default() -> Self {
        Self {
            max_candidate_granules_default: 10_000,
            max_decoded_bytes_default: 256 * 1024 * 1024,
            high_df_per_million: 200_000,
        }
    }
}

/// Skip point metadata for long posting lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkipPoint {
    pub entry_index: u64,
    pub granule_id: u64,
    pub posting_byte_offset: u64,
}

/// Inspectable query planner decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannerDecision {
    /// All index keys required to answer the query (one per query token/ngram).
    pub required_keys: Vec<Vec<u8>>,
    /// Subset of required keys that were found in the index and used for posting intersection.
    pub selected_keys: Vec<Vec<u8>>,
    /// Required keys absent from the index (query returns no hits when non-empty).
    pub missing_keys: Vec<Vec<u8>>,
    /// Selected keys whose document frequency exceeds the high-DF threshold.
    pub high_df_keys: Vec<Vec<u8>>,
    /// Whether skip-point data was used to accelerate posting list traversal.
    pub used_skip_data: bool,
}

impl PlannerDecision {
    pub(crate) fn new(required_keys: Vec<Vec<u8>>) -> Self {
        Self {
            required_keys,
            selected_keys: Vec::new(),
            missing_keys: Vec::new(),
            high_df_keys: Vec::new(),
            used_skip_data: false,
        }
    }
}

/// Runtime search limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchOptions {
    /// Maximum UTF-8 query bytes, checked before copying or key generation.
    pub max_query_bytes: u64,
    /// Maximum distinct normalized token or n-gram keys in one query.
    pub max_query_terms: u64,
    /// Maximum actual encoded posting bytes consulted by one query.
    pub max_posting_bytes_per_query: u64,
    /// Maximum posting IDs examined across all selected lists.
    pub max_posting_ids_per_query: u64,
    /// Maximum ID copies and comparisons during posting intersection.
    pub max_posting_work: u64,
    /// Maximum number of posting-intersection candidates allowed before any
    /// candidate is decoded. Exceeding it returns a capped report with no hits.
    pub max_candidate_granules: u64,
    /// Maximum logical bytes read for candidate verification, including any
    /// adjacent bytes needed to establish token boundaries. Verification
    /// stops before a read that would exceed the cap.
    pub max_decoded_bytes: u64,
    /// Maximum cumulative uncompressed chunk bytes physically decoded.
    pub max_physical_decoded_bytes: u64,
    /// Maximum cumulative chunk decompressions, including cache redecodes.
    pub max_physical_decoded_chunks: u64,
    /// Maximum number of verified hits returned; zero disables verification
    /// and produces a capped report.
    pub max_search_results: u64,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            max_query_bytes: 4 * 1024,
            max_query_terms: 256,
            max_posting_bytes_per_query: 128 * 1024 * 1024,
            max_posting_ids_per_query: 10_000_000,
            max_posting_work: 20_000_000,
            max_candidate_granules: 10_000,
            max_decoded_bytes: 256 * 1024 * 1024,
            max_physical_decoded_bytes: 256 * 1024 * 1024,
            max_physical_decoded_chunks: 10_000,
            max_search_results: 10_000,
        }
    }
}

/// One posting target over original bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchGranule {
    pub granule_id: u64,
    pub logical_offset: u64,
    pub byte_length: u64,
    pub chunk_start: u64,
    pub chunk_end: u64,
    pub first_line: Option<u64>,
    pub line_count: Option<u64>,
}

/// Logical term dictionary entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermDictionaryEntry {
    pub key: Vec<u8>,
    pub key_hash: [u8; 16],
    pub document_frequency: u64,
    pub granule_frequency: u64,
    pub posting_offset: u64,
    pub posting_size: u64,
    pub skip_offset: u64,
    pub skip_size: u64,
    pub flags: u64,
}

/// One verified search hit.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    /// Byte offset of the match in the original logical text.
    pub logical_offset: u64,
    /// Length of the matched span in UTF-8 bytes, not Unicode scalar values.
    pub byte_length: u64,
    /// First container chunk needed to decode the containing granule.
    pub chunk_start: u64,
    /// Exclusive end of the container-chunk range for the containing granule.
    pub chunk_end: u64,
    /// Optional relevance score; exact raw token and n-gram searches leave it unset.
    pub score: Option<f64>,
    /// Provenance of this returned hit only: matched against decoded original
    /// bytes, without claiming Deep verification or index completeness.
    pub source: &'static str,
}

/// Search metrics required for benchmark and debug output.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchMetrics {
    /// Query text supplied by the caller.
    pub query: String,
    /// Index implementation used, such as `"token"` or `"ngram"`.
    pub index_kind: &'static str,
    /// Posting unit used by the index; currently `"line"`.
    pub posting_granularity: &'static str,
    /// Estimated serialized bytes for granules, terms, and postings, excluding
    /// the surrounding QZI file header and manifest.
    pub index_size_bytes: u64,
    /// Original logical source size in bytes.
    pub source_size_bytes: u64,
    /// `index_size_bytes / source_size_bytes`, or zero for an empty source.
    pub index_size_ratio: f64,
    /// Number of distinct index keys derived from the query.
    pub term_lookups: u64,
    /// Estimated encoded posting bytes consulted by the planner.
    pub posting_bytes_read: u64,
    /// Number of granules remaining after intersecting required postings.
    pub candidate_granules: u64,
    /// Number of distinct container chunks overlapping those candidates.
    pub candidate_chunks: u64,
    /// Logical candidate-granule and adjacent token-boundary bytes read for
    /// match verification.
    pub decoded_bytes: u64,
    /// Total uncompressed bytes physically decompressed during hit
    /// verification (chunk-level work, as opposed to the logical candidate
    /// and token-boundary bytes counted by `decoded_bytes`).
    pub physical_decoded_bytes: u64,
    /// Number of actual chunk decompressions, counting cache misses.
    pub physical_decoded_chunks: u64,
    /// Number of byte spans confirmed against decoded original text.
    pub verified_matches: u64,
    /// End-to-end query execution time in milliseconds.
    pub query_time_ms: f64,
}

/// Search result plus metrics. `capped` means limits stopped verification.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchReport {
    /// Verified matches, truncated when a runtime limit is reached.
    pub hits: Vec<SearchHit>,
    /// Planner, I/O, verification, and timing measurements for this query.
    pub metrics: SearchMetrics,
    /// Whether a runtime limit prevented complete candidate verification.
    pub capped: bool,
    /// Which query cap stopped work, or `None` if no cap stopped work.
    pub stop_reason: Option<&'static str>,
    /// Whether this index declares that it covers every searchable term.
    /// This is an untrusted declaration, not a checked coverage guarantee.
    pub index_complete_declared: bool,
    /// Whether the implementation proved the index has no omitted terms or
    /// postings. Current Raw and QZI searches always report `false`.
    pub index_coverage_verified: bool,
    /// Inspectable key selection and posting-planner decisions.
    pub planner: PlannerDecision,
    /// Semantic reason a complete answer was unavailable, independent of
    /// runtime capping. Known values describe an unindexable token query, a
    /// short n-gram query, or a missing key in an incomplete index.
    pub incomplete_reason: Option<&'static str>,
}

pub(crate) fn term_index_for_key(terms: &[TermDictionaryEntry], key: &[u8]) -> Option<usize> {
    terms
        .binary_search_by(|term| term.key.as_slice().cmp(key))
        .ok()
}

pub(crate) fn empty_search_metrics(
    query: &str,
    index_kind: &'static str,
    index_size_bytes: u64,
    source_size_bytes: u64,
) -> SearchMetrics {
    let index_size_ratio = if source_size_bytes == 0 {
        0.0
    } else {
        index_size_bytes as f64 / source_size_bytes as f64
    };

    SearchMetrics {
        query: query.to_owned(),
        index_kind,
        posting_granularity: "line",
        index_size_bytes,
        source_size_bytes,
        index_size_ratio,
        term_lookups: 0,
        posting_bytes_read: 0,
        candidate_granules: 0,
        candidate_chunks: 0,
        decoded_bytes: 0,
        physical_decoded_bytes: 0,
        physical_decoded_chunks: 0,
        verified_matches: 0,
        query_time_ms: 0.0,
    }
}

pub(crate) fn early_exit_report(
    mut metrics: SearchMetrics,
    planner: PlannerDecision,
    started: Instant,
    stop_reason: Option<&'static str>,
    incomplete_reason: Option<&'static str>,
    index_complete_declared: bool,
) -> SearchReport {
    // Capture elapsed time at the same decision boundary as the former inline
    // returns so benchmark metrics keep their existing meaning.
    metrics.query_time_ms = elapsed_ms(started);
    SearchReport {
        hits: Vec::new(),
        metrics,
        capped: stop_reason.is_some(),
        stop_reason,
        index_complete_declared,
        index_coverage_verified: false,
        planner,
        incomplete_reason,
    }
}

/// Transient raw token index over line granules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawTokenIndex {
    /// Identifier of the QZT container from which this index was built.
    pub container_id: [u8; 16],
    /// Original logical source size in bytes.
    pub source_size_bytes: u64,
    /// Source text model used to derive keys and logical byte offsets.
    pub source: SearchIndexSource,
    /// Posting unit represented by each granule.
    pub posting_granularity: PostingGranularity,
    /// Whether the dictionary covers every token emitted by the tokenizer.
    pub complete: bool,
    /// Ordered line granules addressed by posting-list identifiers.
    pub granules: Vec<SearchGranule>,
    /// Lexicographically sorted token dictionary.
    pub terms: Vec<TermDictionaryEntry>,
    /// Strictly increasing granule identifiers, parallel to `terms`.
    pub postings: Vec<Vec<u64>>,
    encoded_postings: Vec<Vec<u8>>,
}

impl RawTokenIndex {
    /// Builds a transient token index from an in-memory QZT container.
    ///
    /// Tokens consist of ASCII alphanumerics, `_`, and `-`, with ASCII letters
    /// folded to lowercase. Postings identify lines, while returned offsets are
    /// verified against the original bytes.
    ///
    /// # Errors
    ///
    /// Returns an error if the container is malformed or fails integrity
    /// checks, decoded text is not UTF-8, the requested source mode is
    /// unsupported, or sizes cannot be represented within resource limits.
    pub fn build_from_container(bytes: &[u8], options: TokenIndexBuildOptions) -> Result<Self> {
        let len = usize_to_u64(bytes.len())?;
        let reader = QztFileReader::open_read_at(bytes, len)?;
        Self::build_from_file(&reader, options)
    }

    /// Builds the index by decoding the container one chunk at a time, so the
    /// full original text is never held in memory.
    ///
    /// # Errors
    ///
    /// Returns an error when chunk metadata or decoded content is invalid,
    /// chunk decoding or integrity verification fails, the decoded source is
    /// not UTF-8, `NormalizedUtf8` is requested, or index sizes overflow.
    pub fn build_from_file<R: ReadAt>(
        reader: &QztFileReader<R>,
        options: TokenIndexBuildOptions,
    ) -> Result<Self> {
        Self::build_from_file_detailed(reader, options).map_err(Into::into)
    }

    /// Like [`Self::build_from_file`], with the exact budget on admission failure.
    pub fn build_from_file_detailed<R: ReadAt>(
        reader: &QztFileReader<R>,
        options: TokenIndexBuildOptions,
    ) -> SearchResult<Self> {
        Self::build_from_file_grouped(reader, options, 0)
    }

    pub(crate) fn build_from_file_grouped<R: ReadAt>(
        reader: &QztFileReader<R>,
        options: TokenIndexBuildOptions,
        block_bytes: u64,
    ) -> SearchResult<Self> {
        if options.source == SearchIndexSource::NormalizedUtf8 {
            return Err(QztError::UnsupportedIndexMode(
                "normalized_utf8 token index",
            ).into());
        }

        let details = reader.skeleton_details();
        let (granules, terms, postings) = match options.posting_granularity {
            PostingGranularity::Line => build_line_index_streaming(
                &details.chunk_entries,
                details.summary.original_size,
                options.max_line_bytes,
                options.limits,
                |entry| reader.decode_entry(entry),
                BuildKeys::Token,
                block_bytes,
            )?,
        };
        Self::from_parts_detailed(
            details.summary.container_id,
            details.summary.original_size,
            granules,
            terms,
            postings,
            options.limits,
        )
    }

    /// Constructs an index from already materialized line granules and postings.
    ///
    /// Term statistics and encoded-posting offsets are recomputed. Terms must
    /// be strictly sorted, posting lists strictly increasing and in range, and
    /// granules ordered with consecutive identifiers inside the source bounds.
    ///
    /// # Errors
    ///
    /// Returns an error if those invariants are violated or if encoded sizes or
    /// offsets exceed representable resource limits.
    pub fn from_parts(
        container_id: [u8; 16],
        source_size_bytes: u64,
        granules: Vec<SearchGranule>,
        terms: Vec<TermDictionaryEntry>,
        postings: Vec<Vec<u64>>,
        limits: IndexBuildLimits,
    ) -> Result<Self> {
        Self::from_parts_detailed(container_id, source_size_bytes, granules, terms, postings, limits)
            .map_err(Into::into)
    }

    fn from_parts_detailed(
        container_id: [u8; 16],
        source_size_bytes: u64,
        granules: Vec<SearchGranule>,
        mut terms: Vec<TermDictionaryEntry>,
        postings: Vec<Vec<u64>>,
        limits: IndexBuildLimits,
    ) -> SearchResult<Self> {
        limits.check_parts(&granules, &terms, &postings)?;
        validate_granules(source_size_bytes, &granules)?;
        validate_term_dictionary_shape(&terms, &postings, granules.len())?;

        let encoded = encode_posting_lists(&mut terms, &postings, false, limits.max_encoded_bytes)?;

        Ok(Self {
            container_id,
            source_size_bytes,
            source: SearchIndexSource::RawUtf8,
            posting_granularity: PostingGranularity::Line,
            complete: true,
            granules,
            terms,
            postings,
            encoded_postings: encoded.postings,
        })
    }

    #[cfg(feature = "internal-testing")]
    /// Returns the posting list for an exact already-normalized token key.
    pub fn posting_list_for_key(&self, key: &[u8]) -> Option<&[u64]> {
        term_index_for_key(&self.terms, key)
            .and_then(|index| self.postings.get(index).map(Vec::as_slice))
    }

    /// Searches an in-memory container reader and verifies candidates against
    /// original bytes.
    ///
    /// Multiple query tokens use line-level AND semantics; matching tokens need
    /// not form a phrase. Runtime caps yield `Ok` with `SearchReport::capped`.
    /// The reader must refer to the container described by this index.
    ///
    /// # Errors
    ///
    /// Returns an error if index metadata is inconsistent, candidate ranges
    /// cannot be decoded or verified, or metric/range arithmetic overflows.
    pub fn search(
        &self,
        reader: &QztReader,
        query: &str,
        options: SearchOptions,
    ) -> Result<SearchReport> {
        self.search_impl(reader.skeleton_details(), query, options, &mut |offset, length, cache| {
            reader.read_range_cached(offset, length, cache)
        }).map_err(Into::into)
    }

    /// Search over a file-backed container, decoding only candidate chunks.
    ///
    /// Multiple query tokens use line-level AND semantics. Runtime caps are
    /// reported through `SearchReport::capped`; they are not errors. The reader
    /// must refer to the container described by this index.
    ///
    /// # Errors
    ///
    /// Returns an error if file reads, chunk decoding, or integrity checks fail,
    /// if index metadata and candidate ranges are inconsistent, or if checked
    /// size arithmetic exceeds supported limits.
    pub fn search_file<R: ReadAt>(
        &self,
        reader: &QztFileReader<R>,
        query: &str,
        options: SearchOptions,
    ) -> Result<SearchReport> {
        self.search_file_detailed(reader, query, options).map_err(Into::into)
    }

    /// Like [`Self::search_file`], retaining the budget and requested amount on failure.
    pub fn search_file_detailed<R: ReadAt>(
        &self,
        reader: &QztFileReader<R>,
        query: &str,
        options: SearchOptions,
    ) -> SearchResult<SearchReport> {
        self.search_impl(reader.skeleton_details(), query, options, &mut |offset, length, cache| {
            reader.read_range_cached(offset, length, cache)
        })
    }

    fn search_impl(
        &self,
        details: &crate::skeleton::SkeletonDetails,
        query: &str,
        options: SearchOptions,
        read_range_cached: RangeReadFn<'_>,
    ) -> SearchResult<SearchReport> {
        let started = Instant::now();
        let query_keys = unique_query_keys(query, options)?;
        let mut planner = PlannerDecision::new(query_keys.clone());
        let mut metrics = empty_search_metrics(
            query,
            "token",
            index_size_bytes(&self.granules, &self.terms, &self.encoded_postings),
            self.source_size_bytes,
        );
        metrics.term_lookups = usize_to_u64(query_keys.len())?;

        if query_keys.is_empty() {
            return Ok(early_exit_report(
                metrics,
                planner,
                started,
                None,
                Some(empty_query_reason(false)),
                self.complete,
            ));
        }

        let mut posting_indexes = Vec::with_capacity(query_keys.len());
        for key in &query_keys {
            let Some(term_index) = term_index_for_key(&self.terms, key) else {
                planner.missing_keys.push(key.clone());
                return Ok(early_exit_report(
                    metrics,
                    planner,
                    started,
                    None,
                    (!self.complete).then_some("missing_required_key_in_incomplete_index"),
                    self.complete,
                ));
            };
            metrics.posting_bytes_read = metrics
                .posting_bytes_read
                .checked_add(self.terms[term_index].posting_size)
                .ok_or(QztError::ResourceLimitExceeded)?;
            posting_indexes.push(term_index);
        }

        check_raw_posting_budget(&posting_indexes, &self.postings, &self.encoded_postings, options)?;
        posting_indexes.sort_by_key(|index| self.postings[*index].len());
        planner.selected_keys = posting_indexes
            .iter()
            .map(|index| self.terms[*index].key.clone())
            .collect();
        let posting_refs = posting_indexes
            .iter()
            .map(|index| self.postings[*index].as_slice())
            .collect::<Vec<_>>();
        let candidates = intersect_postings(&posting_refs, options.max_posting_work)?;
        metrics.candidate_granules = usize_to_u64(candidates.len())?;
        metrics.candidate_chunks = count_candidate_chunks(
            &self.granules,
            &candidates,
            &details.chunk_entries,
            details.summary.original_size,
        )?;

        if metrics.candidate_granules > options.max_candidate_granules {
            return Ok(early_exit_report(
                metrics,
                planner,
                started,
                Some("max_candidate_granules"),
                None,
                self.complete,
            ));
        }
        if options.max_search_results == 0 {
            return Ok(early_exit_report(
                metrics,
                planner,
                started,
                Some("max_search_results"),
                None,
                self.complete,
            ));
        }

        let verification = verify_candidates(
            candidates.iter().map(|granule_id| {
                let granule_index = u64_to_usize(*granule_id)?;
                self.granules
                    .get(granule_index)
                    .cloned()
                    .ok_or(QztError::ContainerCorrupt)
            }),
            details,
            read_range_cached,
            &mut |decoded, limit, left, right| {
                verified_spans(decoded, &query_keys, limit, left, right)
            },
            true,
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
            index_complete_declared: self.complete,
            index_coverage_verified: false,
            planner,
            incomplete_reason: None,
        })
    }

}

/// Transient raw Unicode-scalar n-gram index over line granules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawNgramIndex {
    /// Identifier of the QZT container from which this index was built.
    pub container_id: [u8; 16],
    /// Original logical source size in bytes.
    pub source_size_bytes: u64,
    /// Source text model used to derive keys and logical byte offsets.
    pub source: SearchIndexSource,
    /// Posting unit represented by each granule.
    pub posting_granularity: PostingGranularity,
    /// Whether the dictionary contains every n-gram from the source.
    pub complete: bool,
    /// Exact n-gram interpretation required to query this index.
    pub declaration: NgramDeclaration,
    /// Frequency threshold and default resource limits recorded for planning.
    pub planner_config: PlannerConfig,
    /// Ordered line granules addressed by posting-list identifiers.
    pub granules: Vec<SearchGranule>,
    /// Lexicographically sorted raw UTF-8 n-gram dictionary.
    pub terms: Vec<TermDictionaryEntry>,
    /// Strictly increasing granule identifiers, parallel to `terms`.
    pub postings: Vec<Vec<u64>>,
    /// Periodic seek metadata for long posting lists, parallel to `terms`.
    pub skip_data: Vec<Vec<SkipPoint>>,
    encoded_postings: Vec<Vec<u8>>,
}

impl RawNgramIndex {
    /// Builds a transient Unicode-scalar n-gram index from an in-memory QZT
    /// container.
    ///
    /// Keys retain the source's original UTF-8 spelling and case. Postings
    /// identify lines, and final substring matches are verified against the
    /// original bytes.
    ///
    /// # Errors
    ///
    /// Returns an error if the container is malformed or fails integrity
    /// checks, decoded text is not UTF-8, `n` is zero, the requested source
    /// mode is unsupported, or sizes exceed representable resource limits.
    pub fn build_from_container(bytes: &[u8], options: NgramIndexBuildOptions) -> Result<Self> {
        let len = usize_to_u64(bytes.len())?;
        let reader = QztFileReader::open_read_at(bytes, len)?;
        Self::build_from_file(&reader, options)
    }

    /// Builds the index by decoding the container one chunk at a time, so the
    /// full original text is never held in memory.
    ///
    /// # Errors
    ///
    /// Returns an error when chunk metadata or decoded content is invalid,
    /// chunk decoding or integrity verification fails, the source is not
    /// UTF-8, `n` is zero, `NormalizedUtf8` is requested, or index sizes
    /// overflow.
    pub fn build_from_file<R: ReadAt>(
        reader: &QztFileReader<R>,
        options: NgramIndexBuildOptions,
    ) -> Result<Self> {
        Self::build_from_file_detailed(reader, options).map_err(Into::into)
    }

    /// Like [`Self::build_from_file`], with the exact budget on admission failure.
    pub fn build_from_file_detailed<R: ReadAt>(
        reader: &QztFileReader<R>,
        options: NgramIndexBuildOptions,
    ) -> SearchResult<Self> {
        Self::build_from_file_grouped(reader, options, 0)
    }

    pub(crate) fn build_from_file_grouped<R: ReadAt>(
        reader: &QztFileReader<R>,
        options: NgramIndexBuildOptions,
        block_bytes: u64,
    ) -> SearchResult<Self> {
        if options.source == SearchIndexSource::NormalizedUtf8 {
            return Err(QztError::UnsupportedIndexMode(
                "normalized_utf8 ngram index",
            ).into());
        }
        if options.n == 0 {
            return Err(QztError::ResourceLimitExceeded.into());
        }

        let details = reader.skeleton_details();
        let (granules, terms, postings) = match options.posting_granularity {
            PostingGranularity::Line => build_line_index_streaming(
                &details.chunk_entries,
                details.summary.original_size,
                options.max_line_bytes,
                options.limits,
                |entry| reader.decode_entry(entry),
                BuildKeys::Ngram(options.n),
                block_bytes,
            )?,
        };
        Self::from_parts_detailed(
            details.summary.container_id,
            details.summary.original_size,
            granules,
            terms,
            postings,
            options,
        )
    }

    /// Constructs an n-gram index from materialized line granules and postings.
    ///
    /// Term statistics, encoded offsets, and skip points are recomputed. Terms
    /// must be strictly sorted, posting lists strictly increasing and in range,
    /// and granules ordered with consecutive identifiers inside source bounds.
    /// `options.complete` records whether missing keys are conclusive.
    ///
    /// # Errors
    ///
    /// Returns an error if those invariants are violated or if encoded sizes,
    /// offsets, or skip metadata exceed supported resource limits.
    pub fn from_parts(
        container_id: [u8; 16],
        source_size_bytes: u64,
        granules: Vec<SearchGranule>,
        terms: Vec<TermDictionaryEntry>,
        postings: Vec<Vec<u64>>,
        options: NgramIndexBuildOptions,
    ) -> Result<Self> {
        Self::from_parts_detailed(container_id, source_size_bytes, granules, terms, postings, options)
            .map_err(Into::into)
    }

    fn from_parts_detailed(
        container_id: [u8; 16],
        source_size_bytes: u64,
        granules: Vec<SearchGranule>,
        mut terms: Vec<TermDictionaryEntry>,
        postings: Vec<Vec<u64>>,
        options: NgramIndexBuildOptions,
    ) -> SearchResult<Self> {
        if options.n == 0 {
            return Err(QztError::ResourceLimitExceeded.into());
        }
        options.limits.check_parts(&granules, &terms, &postings)?;
        validate_granules(source_size_bytes, &granules)?;
        validate_term_dictionary_shape(&terms, &postings, granules.len())?;

        let encoded = encode_posting_lists(&mut terms, &postings, true, options.limits.max_encoded_bytes)?;

        Ok(Self {
            container_id,
            source_size_bytes,
            source: SearchIndexSource::RawUtf8,
            posting_granularity: PostingGranularity::Line,
            complete: options.complete,
            declaration: NgramDeclaration {
                n: options.n,
                unit: NgramUnit::UnicodeScalar,
                normalization: "none",
                case_fold: false,
                boundary_mode: "adjacent_decode",
                boundary_window_bytes: 4096,
            },
            planner_config: PlannerConfig {
                high_df_per_million: options.high_df_per_million,
                ..PlannerConfig::default()
            },
            granules,
            terms,
            postings,
            skip_data: encoded.skips,
            encoded_postings: encoded.postings,
        })
    }

    #[cfg(feature = "internal-testing")]
    /// Returns dictionary metadata for an exact raw UTF-8 n-gram key.
    pub fn term_for_key(&self, key: &[u8]) -> Option<&TermDictionaryEntry> {
        term_index_for_key(&self.terms, key)
            .and_then(|index| self.terms.get(index))
    }

    /// Searches an in-memory container reader for an exact substring.
    ///
    /// All query n-grams are intersected at line granularity before original
    /// bytes are verified. Runtime caps yield `Ok` with
    /// `SearchReport::capped`. The reader must refer to the indexed container.
    ///
    /// # Errors
    ///
    /// Returns an error if the declaration or index metadata is inconsistent,
    /// candidate ranges cannot be decoded or verified, or checked size/range
    /// arithmetic overflows.
    pub fn search(
        &self,
        reader: &QztReader,
        query: &str,
        options: SearchOptions,
    ) -> Result<SearchReport> {
        self.search_impl(reader.skeleton_details(), query, options, &mut |offset, length, cache| {
            reader.read_range_cached(offset, length, cache)
        }).map_err(Into::into)
    }

    /// Search over a file-backed container, decoding only candidate chunks.
    ///
    /// All query n-grams are intersected before exact byte verification.
    /// Runtime caps are reported through `SearchReport::capped`; they are not
    /// errors. The reader must refer to the indexed container.
    ///
    /// # Errors
    ///
    /// Returns an error if file reads, chunk decoding, or integrity checks fail,
    /// if the declaration, metadata, or candidate ranges are inconsistent, or
    /// if checked size arithmetic exceeds supported limits.
    pub fn search_file<R: ReadAt>(
        &self,
        reader: &QztFileReader<R>,
        query: &str,
        options: SearchOptions,
    ) -> Result<SearchReport> {
        self.search_file_detailed(reader, query, options).map_err(Into::into)
    }

    /// Like [`Self::search_file`], retaining the budget and requested amount on failure.
    pub fn search_file_detailed<R: ReadAt>(
        &self,
        reader: &QztFileReader<R>,
        query: &str,
        options: SearchOptions,
    ) -> SearchResult<SearchReport> {
        self.search_impl(reader.skeleton_details(), query, options, &mut |offset, length, cache| {
            reader.read_range_cached(offset, length, cache)
        })
    }

    fn search_impl(
        &self,
        details: &crate::skeleton::SkeletonDetails,
        query: &str,
        options: SearchOptions,
        read_range_cached: RangeReadFn<'_>,
    ) -> SearchResult<SearchReport> {
        let started = Instant::now();
        let query_keys = ngram_keys_for_query(query, self.declaration.n, options)?;
        let mut planner = PlannerDecision::new(query_keys.clone());
        let mut metrics = empty_search_metrics(
            query,
            "ngram",
            index_size_bytes(&self.granules, &self.terms, &self.encoded_postings),
            self.source_size_bytes,
        );
        metrics.term_lookups = usize_to_u64(query_keys.len())?;

        let anchor = multiline_anchor(query);
        let boundaries = query_keys.is_empty() && anchor.is_some();
        if query_keys.is_empty() && (!boundaries || !self.complete) {
            return Ok(early_exit_report(
                metrics,
                planner,
                started,
                None,
                Some(if boundaries { "missing_required_key_in_incomplete_index" } else { empty_query_reason(true) }),
                self.complete,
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
                    (!self.complete).then_some("missing_required_key_in_incomplete_index"),
                    self.complete,
                ));
            };
            term_indexes.push(term_index);
        }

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
            if !self.skip_data[*term_index].is_empty() {
                planner.used_skip_data = true;
            }
        }
        planner.selected_keys = term_indexes
            .iter()
            .map(|index| self.terms[*index].key.clone())
            .collect();

        for term_index in &term_indexes {
            metrics.posting_bytes_read = metrics
                .posting_bytes_read
                .checked_add(self.reported_posting_bytes_read(*term_index)?)
                .ok_or(QztError::ResourceLimitExceeded)?;
        }

        check_raw_posting_budget(&term_indexes, &self.postings, &self.encoded_postings, options)?;
        let posting_refs = term_indexes
            .iter()
            .map(|index| self.postings[*index].as_slice())
            .collect::<Vec<_>>();
        let candidates = if boundaries {
            metrics.candidate_granules = usize_to_u64(self.granules.len())?;
            boundary_candidates(metrics.candidate_granules, options)?
        } else {
            let ids = intersect_postings(&posting_refs, options.max_posting_work)?;
            metrics.candidate_granules = usize_to_u64(ids.len())?;
            ids
        };
        if metrics.candidate_granules > options.max_candidate_granules {
            return Ok(early_exit_report(
                metrics,
                planner,
                started,
                Some("max_candidate_granules"),
                None,
                self.complete,
            ));
        }
        if options.max_search_results == 0 {
            return Ok(early_exit_report(
                metrics,
                planner,
                started,
                Some("max_search_results"),
                None,
                self.complete,
            ));
        }

        let mut granules = candidates.iter().map(|id| {
            let g = self.granules.get(u64_to_usize(*id)?).ok_or(QztError::ContainerCorrupt)?;
            validate_granule_chunk_span(g, &details.chunk_entries, details.summary.original_size)?;
            Ok(g.clone())
        }).collect::<Result<Vec<_>>>()?;
        if boundaries && granules.iter().any(|g| g.line_count != Some(1)) {
            return Ok(early_exit_report(metrics, planner, started, None, Some(empty_query_reason(true)), self.complete));
        }
        if let Some(anchor) = anchor {
            multiline_windows(&mut granules, details, query, anchor)?;
        }
        metrics.candidate_chunks = count_chunks(&granules)?;
        let verification = verify_candidates(
            granules.into_iter().map(Ok),
            details,
            read_range_cached,
            &mut |decoded, limit, _, _| substring_spans(decoded, query.as_bytes(), limit),
            false,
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
            index_complete_declared: self.complete,
            index_coverage_verified: false,
            planner,
            incomplete_reason: None,
        })
    }

    fn is_high_df(&self, term_index: usize) -> bool {
        let granule_count = self.granules.len().max(1) as u128;
        let frequency = u128::from(self.terms[term_index].granule_frequency);
        let per_million = frequency.saturating_mul(1_000_000) / granule_count;
        per_million >= u128::from(self.planner_config.high_df_per_million)
    }

    fn reported_posting_bytes_read(&self, term_index: usize) -> Result<u64> {
        let term = &self.terms[term_index];
        if self.skip_data[term_index].is_empty() {
            return Ok(term.posting_size);
        }
        let skip_probe_bytes = usize_to_u64(self.skip_data[term_index].len().saturating_mul(24))?
            .checked_add(16)
            .ok_or(QztError::ResourceLimitExceeded)?;
        Ok(skip_probe_bytes.min(term.posting_size))
    }

}

fn index_size_bytes(
    granules: &[SearchGranule],
    terms: &[TermDictionaryEntry],
    encoded_postings: &[Vec<u8>],
) -> u64 {
    let granule_bytes = serialized_granule_bytes(granules);
    let term_bytes = 8usize.saturating_add(
        terms
            .iter()
            .map(|term| {
                term.key
                    .len()
                    .saturating_add(varuint_len(term.key.len() as u64))
                    .saturating_add(varuint_len(term.granule_frequency))
                    .saturating_add(varuint_len(term.posting_size))
            })
            .sum::<usize>(),
    );
    let posting_bytes = encoded_postings.iter().map(Vec::len).sum::<usize>();
    u64::try_from(
        granule_bytes
            .saturating_add(term_bytes)
            .saturating_add(posting_bytes),
    )
    .unwrap_or(u64::MAX)
}

fn varuint_len(mut value: u64) -> usize {
    let mut len = 1;
    while value >= 0x80 {
        value >>= 7;
        len += 1;
    }
    len
}

/// Encodes an ordered sequence as unsigned delta varints.
///
/// The first value is stored directly; every subsequent value is represented
/// by its positive difference from the previous value.
///
/// # Errors
///
/// Returns [`QztError::ContainerCorrupt`] when values after the first are not
/// strictly increasing.
pub fn encode_delta_varint_u64(values: &[u64]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut previous = 0_u64;
    for (index, value) in values.iter().enumerate() {
        let delta = if index == 0 {
            *value
        } else {
            if *value <= previous {
                return Err(QztError::ContainerCorrupt);
            }
            value
                .checked_sub(previous)
                .ok_or(QztError::ContainerCorrupt)?
        };
        write_varuint(delta, &mut bytes);
        previous = *value;
    }
    Ok(bytes)
}

pub(crate) fn encoded_delta_varint_size(values: &[u64]) -> Result<u64> {
    let mut size = 0_u64;
    let mut previous = 0;
    for (index, value) in values.iter().enumerate() {
        let delta = if index == 0 { *value } else {
            if *value <= previous { return Err(QztError::ContainerCorrupt); }
            value.checked_sub(previous).ok_or(QztError::ContainerCorrupt)?
        };
        size = size.checked_add(usize_to_u64(varuint_len(delta))?)
            .ok_or(QztError::ResourceLimitExceeded)?;
        previous = *value;
    }
    Ok(size)
}

#[cfg(feature = "internal-testing")]
/// Decodes unsigned delta varints into a strictly increasing sequence.
///
/// # Errors
///
/// Returns an error for truncated, non-minimal, overflowing, or non-increasing
/// encodings, or when decoded storage cannot be allocated within resource
/// limits.
pub fn decode_delta_varint_u64(bytes: &[u8]) -> Result<Vec<u64>> {
    decode_delta_varint_u64_with_limit(bytes, u64::MAX)
}

pub(crate) fn decode_delta_varint_u64_with_limit(
    bytes: &[u8],
    max_values: u64,
) -> Result<Vec<u64>> {
    let mut cursor = 0_usize;
    let mut values = Vec::new();
    let mut previous = 0_u64;
    while cursor < bytes.len() {
        let remaining = max_values - usize_to_u64(values.len())?;
        if remaining == 0 {
            return Err(QztError::ResourceLimitExceeded);
        }
        if values.len() == values.capacity() {
            let reserve = u64_to_usize(remaining.min(4096))?.min(bytes.len() - cursor);
            values
                .try_reserve(reserve)
                .map_err(|_| QztError::ResourceLimitExceeded)?;
        }
        // Only positive, complete one-byte deltas qualify. Close to either
        // limit, decode in order to preserve the first error and allow a
        // zero initial ID. Never grow the allocation implicitly in a batch.
        if remaining >= 8 && previous <= u64::MAX - 8 * 127 && values.capacity() - values.len() >= 8 {
            if let Some(ids) = small_deltas(&bytes[cursor..], previous) {
                values.extend_from_slice(&ids);
                previous = ids[7];
                cursor += 8;
                continue;
            }
        }
        let delta = if bytes[cursor] < 128 {
            cursor += 1;
            u64::from(bytes[cursor - 1])
        } else {
            read_varuint(bytes, &mut cursor)?
        };
        if delta == 0 && !values.is_empty() {
            return Err(QztError::ContainerCorrupt);
        }
        previous = previous.checked_add(delta).ok_or(QztError::ContainerCorrupt)?;
        values.push(previous);
    }
    Ok(values)
}

fn small_deltas(bytes: &[u8], mut previous: u64) -> Option<[u64; 8]> {
    let group = *bytes.first_chunk::<8>()?;
    if group.iter().any(|&d| !(1..128).contains(&d)) {
        return None;
    }
    Some(group.map(|delta| {
        previous += u64::from(delta);
        previous
    }))
}

/// Granules, sorted term dictionary, and per-term posting lists.
type LineIndexParts = (Vec<SearchGranule>, Vec<TermDictionaryEntry>, Vec<Vec<u64>>);

#[derive(Clone, Copy)]
enum BuildKeys {
    Token,
    Ngram(usize),
}

struct BuildMeter {
    limits: IndexBuildLimits,
    mode: BuildKeys,
    block_bytes: u64,
    keys: u64,
    key_bytes: u64,
    postings: u64,
}

impl BuildMeter {
    fn add_key(&mut self, map: &mut BTreeMap<Vec<u8>, Vec<u64>>, key: &[u8], fold: bool, granule: u64) -> SearchResult<()> {
        // A normalized token scratch key is at most one bounded source line.
        // Check the individual key before creating even this temporary copy.
        check_limit("index_build", "max_build_key_bytes", self.limits.max_key_bytes, usize_to_u64(key.len())?)?;
        let key: Cow<'_, [u8]> = if fold && key.iter().any(u8::is_ascii_uppercase) {
            Cow::Owned(key.iter().map(u8::to_ascii_lowercase).collect())
        } else {
            Cow::Borrowed(key)
        };
        if let Some(list) = map.get_mut(key.as_ref()) {
            if list.last() != Some(&granule) {
                charge_build(&mut self.postings, 1, "max_build_postings", self.limits.max_posting_ids)?;
                list.push(granule);
            }
        } else {
            charge_build(&mut self.keys, 1, "max_build_keys", self.limits.max_distinct_keys)?;
            charge_build(&mut self.key_bytes, usize_to_u64(key.len())?, "max_build_key_bytes", self.limits.max_key_bytes)?;
            charge_build(&mut self.postings, 1, "max_build_postings", self.limits.max_posting_ids)?;
            map.insert(key.into_owned(), vec![granule]);
        }
        Ok(())
    }
}

/// Builds line granules and a sorted term dictionary in one pass over the
/// container chunks. Only one decoded chunk plus the trailing incomplete line
/// is held at a time; the posting map still grows with vocabulary.
fn build_line_index_streaming(
    entries: &[ChunkEntry],
    original_size: u64,
    max_line_bytes: u64,
    limits: IndexBuildLimits,
    mut decode: impl FnMut(&ChunkEntry) -> Result<Vec<u8>>,
    keys: BuildKeys,
    block_bytes: u64,
) -> SearchResult<LineIndexParts> {
    let mut meter = BuildMeter { limits, mode: keys, block_bytes, keys: 0, key_bytes: 0, postings: 0 };
    let mut postings_by_key: BTreeMap<Vec<u8>, Vec<u64>> = BTreeMap::new();
    let mut granules: Vec<SearchGranule> = Vec::new();
    let mut carry: Vec<u8> = Vec::new();
    let mut line_start = 0_u64;

    for entry in entries {
        let decoded = decode(entry)?;
        // Chunk boundaries are UTF-8 safe, so validating per chunk is
        // equivalent to validating the whole original text.
        std::str::from_utf8(&decoded).map_err(|_| QztError::InvalidUtf8)?;

        let mut consumed = 0_usize;
        for (index, byte) in decoded.iter().enumerate() {
            if *byte != b'\n' {
                continue;
            }
            let line_end = checked_logical_end(entry.logical_offset, usize_to_u64(index + 1)?)?;
            let segment = &decoded[consumed..=index];
            let line_size = usize_to_u64(carry.len())?
                .checked_add(usize_to_u64(segment.len())?)
                .ok_or(QztError::ResourceLimitExceeded)?;
            check_limit("index_build", "max_line_bytes", max_line_bytes, line_size)?;
            let line_bytes: &[u8] = if carry.is_empty() {
                segment
            } else {
                carry.try_reserve(segment.len()).map_err(|_| QztError::ResourceLimitExceeded)?;
                carry.extend_from_slice(segment);
                &carry
            };
            emit_line_granule(
                entries,
                line_start,
                line_end,
                line_bytes,
                &mut granules,
                &mut postings_by_key,
                &mut meter,
            )?;
            carry.clear();
            consumed = index + 1;
            line_start = line_end;
        }
        if consumed < decoded.len() {
            let line_size = usize_to_u64(carry.len())?
                .checked_add(usize_to_u64(decoded.len() - consumed)?)
                .ok_or(QztError::ResourceLimitExceeded)?;
            check_limit("index_build", "max_line_bytes", max_line_bytes, line_size)?;
            carry.try_reserve(decoded.len() - consumed).map_err(|_| QztError::ResourceLimitExceeded)?;
            carry.extend_from_slice(&decoded[consumed..]);
        }
    }

    if !carry.is_empty() {
        let line_bytes = std::mem::take(&mut carry);
        emit_line_granule(
            entries,
            line_start,
            original_size,
            &line_bytes,
            &mut granules,
            &mut postings_by_key,
            &mut meter,
        )?;
    }

    let mut terms = Vec::with_capacity(postings_by_key.len());
    let mut postings = Vec::with_capacity(postings_by_key.len());
    for (key, posting_list) in postings_by_key {
        terms.push(TermDictionaryEntry {
            key_hash: key_hash(&key),
            key,
            document_frequency: 0,
            granule_frequency: 0,
            posting_offset: 0,
            posting_size: 0,
            skip_offset: 0,
            skip_size: 0,
            flags: 0,
        });
        postings.push(posting_list);
    }
    Ok((granules, terms, postings))
}

fn emit_line_granule(
    entries: &[ChunkEntry],
    line_start: u64,
    line_end: u64,
    line_bytes: &[u8],
    granules: &mut Vec<SearchGranule>,
    postings_by_key: &mut BTreeMap<Vec<u8>, Vec<u64>>,
    meter: &mut BuildMeter,
) -> SearchResult<()> {
    // Tokenize each line independently. Reusing the last posting ID lets
    // add_key deduplicate within a group without buffering the group itself.
    let next_id = usize_to_u64(granules.len())?;
    let byte_length = line_end.checked_sub(line_start).ok_or(QztError::LogicalRangeOutOfBounds)?;
    let granule_id = if let Some(last) = granules.last_mut().filter(|g| {
        line_end.checked_sub(g.logical_offset).is_some_and(|len| len <= meter.block_bytes)
    }) {
        last.byte_length = line_end - last.logical_offset;
        last.line_count = Some(last.line_count.and_then(|n| n.checked_add(1))
            .ok_or(QztError::ResourceLimitExceeded)?);
        last.chunk_end = chunk_span_for_range(entries, line_start, line_end)?.1;
        last.granule_id
    } else {
        check_limit("index_build", "max_build_granules", meter.limits.max_granules,
            next_id.checked_add(1).ok_or(QztError::ResourceLimitExceeded)?)?;
        let first_line = match granules.last() {
            None => 0,
            Some(last) => last.first_line.zip(last.line_count)
                .and_then(|(first, count)| first.checked_add(count))
                .ok_or(QztError::ResourceLimitExceeded)?,
        };
        let (chunk_start, chunk_end) = chunk_span_for_range(entries, line_start, line_end)?;
        granules.push(SearchGranule {
            granule_id: next_id,
            logical_offset: line_start,
            byte_length,
            chunk_start,
            chunk_end,
            first_line: Some(first_line),
            line_count: Some(1),
        });
        next_id
    };
    match meter.mode {
        BuildKeys::Token => {
            let mut cursor = 0;
            while cursor < line_bytes.len() {
                while cursor < line_bytes.len() && !is_token_byte(line_bytes[cursor]) {
                    cursor += 1;
                }
                let start = cursor;
                while cursor < line_bytes.len() && is_token_byte(line_bytes[cursor]) {
                    cursor += 1;
                }
                if start < cursor {
                    meter.add_key(postings_by_key, &line_bytes[start..cursor], true, granule_id)?;
                }
            }
        }
        BuildKeys::Ngram(n) => {
            let text = std::str::from_utf8(line_bytes).map_err(|_| QztError::InvalidUtf8)?;
            // Two scalar-boundary iterators avoid a line-sized boundary/key Vec
            // before admission. End includes EOF, preserving newline n-grams.
            let starts = text.char_indices().map(|(offset, _)| offset);
            let ends = text.char_indices().map(|(offset, _)| offset)
                .chain(std::iter::once(text.len())).skip(n);
            for (start, end) in starts.zip(ends) {
                meter.add_key(postings_by_key, &line_bytes[start..end], false, granule_id)?;
            }
        }
    }
    Ok(())
}

/// Chunk-id span `[chunk_start, chunk_end)` covering a non-empty logical
/// range, found with two binary searches over the contiguous chunk table.
pub(crate) fn chunk_span_for_range(entries: &[ChunkEntry], start: u64, end: u64) -> Result<(u64, u64)> {
    let first_index = chunk_index_for_logical_offset(entries, start)?;
    let last_index = chunk_index_for_logical_offset(entries, end.saturating_sub(1))?;
    let first = entries
        .get(first_index)
        .ok_or(QztError::ChunkTableInvalid)?
        .chunk_id;
    let last = entries
        .get(last_index)
        .ok_or(QztError::ChunkTableInvalid)?
        .chunk_id;
    let last_exclusive = last.checked_add(1).ok_or(QztError::ChunkTableInvalid)?;
    Ok((first, last_exclusive))
}

/// Rejects untrusted QZI coordinates before they are counted or copied to hits.
pub(crate) fn validate_granule_chunk_span(
    granule: &SearchGranule,
    entries: &[ChunkEntry],
    original_size: u64,
) -> Result<()> {
    let chunk_count = usize_to_u64(entries.len())?;
    if granule.chunk_start >= granule.chunk_end || granule.chunk_end > chunk_count {
        return Err(QztError::ChunkTableInvalid);
    }
    let end = granule
        .logical_offset
        .checked_add(granule.byte_length)
        .ok_or(QztError::LogicalRangeOutOfBounds)?;
    if granule.byte_length == 0 || end > original_size {
        return Err(QztError::LogicalRangeOutOfBounds);
    }
    if chunk_span_for_range(entries, granule.logical_offset, end)?
        != (granule.chunk_start, granule.chunk_end)
    {
        return Err(QztError::ChunkTableInvalid);
    }
    Ok(())
}

struct EncodedPostingLists {
    postings: Vec<Vec<u8>>,
    skips: Vec<Vec<SkipPoint>>,
}

fn encode_posting_lists(
    terms: &mut [TermDictionaryEntry],
    postings: &[Vec<u64>],
    with_skips: bool,
    max_encoded_bytes: u64,
) -> SearchResult<EncodedPostingLists> {
    let mut size = 0;
    for list in postings {
        charge_build(&mut size, encoded_delta_varint_size(list)?, "max_build_encoded_bytes", max_encoded_bytes)?;
        if with_skips && list.len() >= 1024 {
            let skips = usize_to_u64((list.len() - 1) / 128)?
                .checked_mul(24).ok_or(QztError::ResourceLimitExceeded)?;
            charge_build(&mut size, skips, "max_build_encoded_bytes", max_encoded_bytes)?;
        }
    }
    let mut encoded_postings = Vec::with_capacity(postings.len());
    let mut skip_data = if with_skips {
        Vec::with_capacity(postings.len())
    } else {
        Vec::new()
    };
    let mut posting_offset = 0_u64;
    let mut skip_offset = 0_u64;

    for (term, posting_list) in terms.iter_mut().zip(postings) {
        let encoded = encode_delta_varint_u64(posting_list)?;
        let skips = if with_skips {
            build_skip_points(posting_list, &encoded)?
        } else {
            Vec::new()
        };
        term.document_frequency = 0;
        term.granule_frequency = usize_to_u64(posting_list.len())?;
        term.posting_offset = posting_offset;
        term.posting_size = usize_to_u64(encoded.len())?;
        term.skip_offset = skip_offset;
        term.skip_size = usize_to_u64(skips.len())?.checked_mul(24).ok_or(QztError::ResourceLimitExceeded)?;
        posting_offset = posting_offset
            .checked_add(term.posting_size)
            .ok_or(QztError::ResourceLimitExceeded)?;
        skip_offset = skip_offset
            .checked_add(term.skip_size)
            .ok_or(QztError::ResourceLimitExceeded)?;
        encoded_postings.push(encoded);
        if with_skips {
            skip_data.push(skips);
        }
    }

    Ok(EncodedPostingLists {
        postings: encoded_postings,
        skips: skip_data,
    })
}

fn build_skip_points(posting_list: &[u64], encoded: &[u8]) -> Result<Vec<SkipPoint>> {
    if posting_list.len() < 1024 {
        return Ok(Vec::new());
    }

    let mut points = Vec::new();
    let mut cursor = 0_usize;
    let mut previous = 0_u64;
    for (index, granule_id) in posting_list.iter().enumerate() {
        let byte_offset = usize_to_u64(cursor)?;
        if index > 0 && index % 128 == 0 {
            points.push(SkipPoint {
                entry_index: usize_to_u64(index)?,
                granule_id: *granule_id,
                posting_byte_offset: byte_offset,
            });
        }
        let delta = read_varuint(encoded, &mut cursor)?;
        let decoded = if index == 0 {
            delta
        } else {
            previous
                .checked_add(delta)
                .ok_or(QztError::ContainerCorrupt)?
        };
        if decoded != *granule_id {
            return Err(QztError::ContainerCorrupt);
        }
        previous = decoded;
    }
    if cursor != encoded.len() {
        return Err(QztError::ContainerCorrupt);
    }
    Ok(points)
}

fn validate_granules(source_size_bytes: u64, granules: &[SearchGranule]) -> Result<()> {
    let mut previous_offset = None;
    for (index, granule) in granules.iter().enumerate() {
        if granule.granule_id != index as u64 {
            return Err(QztError::ContainerCorrupt);
        }
        let end = checked_logical_end(granule.logical_offset, granule.byte_length)?;
        if end > source_size_bytes {
            return Err(QztError::LogicalRangeOutOfBounds);
        }
        if let Some(previous_offset) = previous_offset {
            if granule.logical_offset < previous_offset {
                return Err(QztError::ContainerCorrupt);
            }
        }
        if granule.chunk_end < granule.chunk_start {
            return Err(QztError::ChunkTableInvalid);
        }
        previous_offset = Some(granule.logical_offset);
    }
    Ok(())
}

fn validate_term_dictionary_shape(
    terms: &[TermDictionaryEntry],
    postings: &[Vec<u64>],
    granule_count: usize,
) -> Result<()> {
    if terms.len() != postings.len() {
        return Err(QztError::ContainerCorrupt);
    }
    if !terms.windows(2).all(|pair| pair[0].key < pair[1].key) {
        return Err(QztError::ContainerCorrupt);
    }
    for (term, posting_list) in terms.iter().zip(postings) {
        if term.flags != 0 {
            return Err(QztError::InvalidFlags);
        }
        for pair in posting_list.windows(2) {
            if pair[0] >= pair[1] {
                return Err(QztError::ContainerCorrupt);
            }
        }
        for granule_id in posting_list {
            let granule_index = u64_to_usize(*granule_id)?;
            if granule_index >= granule_count {
                return Err(QztError::ContainerCorrupt);
            }
        }
    }
    Ok(())
}

/// Shared signature for cached range reads used during hit verification.
pub(crate) type RangeReadFn<'a> =
    &'a mut dyn FnMut(u64, u64, &mut ChunkDecodeCache) -> Result<Vec<u8>>;

/// Outcome of verifying candidate granules against original bytes.
pub(crate) struct CandidateVerification {
    pub(crate) hits: Vec<SearchHit>,
    pub(crate) stop_reason: Option<&'static str>,
    pub(crate) decoded_bytes: u64,
    pub(crate) physical_decoded_bytes: u64,
    pub(crate) physical_decoded_chunks: u64,
}

type SpanMatcher<'a> = dyn FnMut(&[u8], usize, bool, bool) -> Vec<TokenSpan> + 'a;

/// Decodes each candidate granule (chunk decode cache shared across the loop)
/// and confirms matches against original bytes. Shared by the in-memory
/// indexes and the file-backed sidecar search.
pub(crate) fn verify_candidates(
    candidates: impl IntoIterator<Item = Result<SearchGranule>>,
    details: &SkeletonDetails,
    read_range_cached: RangeReadFn<'_>,
    spans_for: &mut SpanMatcher<'_>,
    token_boundaries: bool,
    options: SearchOptions,
) -> Result<CandidateVerification> {
    let entries = &details.chunk_entries;
    let original_size = details.summary.original_size;
    let mut hits = Vec::new();
    let mut stop_reason = None;
    let mut decoded_bytes = 0_u64;
    let mut cache = ChunkDecodeCache::new();
    for granule in candidates {
        let granule = granule?;
        let granule_end = granule.logical_offset.checked_add(granule.byte_length)
            .ok_or(QztError::LogicalRangeOutOfBounds)?;
        // Read the preceding byte in the same forward pass. Reading it after
        // the granule would evict the one-chunk cache and re-decode old chunks.
        let read_start = if token_boundaries { granule.logical_offset.saturating_sub(1) }
            else { granule.logical_offset };
        let read_length = granule_end.checked_sub(read_start)
            .ok_or(QztError::LogicalRangeOutOfBounds)?;
        let next_decoded = decoded_bytes
            .checked_add(read_length)
            .ok_or(QztError::ResourceLimitExceeded)?;
        if next_decoded > options.max_decoded_bytes {
            stop_reason = Some("max_decoded_bytes");
            break;
        }
        let (chunk_start, chunk_end) = if token_boundaries {
            chunk_span_for_range(entries, read_start, granule_end)?
        } else { (granule.chunk_start, granule.chunk_end) };
        if let Some(reason) = cache.search_limit_for_span(
            entries,
            chunk_start,
            chunk_end,
            options.max_physical_decoded_bytes,
            options.max_physical_decoded_chunks,
        )? {
            stop_reason = Some(reason);
            break;
        }

        let decoded = read_range_cached(read_start, read_length, &mut cache)?;
        decoded_bytes = next_decoded;
        let start = u64_to_usize(granule.logical_offset - read_start)?;
        let original = decoded.get(start..).ok_or(QztError::ContainerCorrupt)?;
        let left_continues = start > 0 && is_token_byte(decoded[start - 1]);
        let mut right_continues = false;
        if token_boundaries
            && original.last().is_some_and(|byte| is_token_byte(*byte))
            && granule_end < original_size
        {
            let position = granule_end;
            let next_decoded = decoded_bytes.checked_add(1)
                .ok_or(QztError::ResourceLimitExceeded)?;
            if next_decoded > options.max_decoded_bytes {
                stop_reason = Some("max_decoded_bytes");
            } else {
                let end = position.checked_add(1).ok_or(QztError::LogicalRangeOutOfBounds)?;
                let (start_chunk, end_chunk) = chunk_span_for_range(entries, position, end)?;
                if let Some(reason) = cache.search_limit_for_span(
                    entries, start_chunk, end_chunk,
                    options.max_physical_decoded_bytes,
                    options.max_physical_decoded_chunks,
                )? {
                    stop_reason = Some(reason);
                } else {
                    let byte = read_range_cached(position, 1, &mut cache)?;
                    right_continues = byte.first().is_some_and(|byte| is_token_byte(*byte));
                    decoded_bytes = next_decoded;
                }
            }
        }
        if stop_reason.is_some() { break; }
        let remaining = options.max_search_results
            .saturating_sub(usize_to_u64(hits.len())?);
        let span_limit = usize::try_from(remaining).unwrap_or(usize::MAX);
        for span in spans_for(original, span_limit, left_continues, right_continues) {
            let span_offset = usize_to_u64(span.start)?;
            let span_len = usize_to_u64(span.end - span.start)?;
            hits.try_reserve(1).map_err(|_| QztError::ResourceLimitExceeded)?;
            hits.push(SearchHit {
                logical_offset: granule
                    .logical_offset
                    .checked_add(span_offset)
                    .ok_or(QztError::LogicalRangeOutOfBounds)?,
                byte_length: span_len,
                chunk_start: granule.chunk_start,
                chunk_end: granule.chunk_end,
                score: None,
                source: "verified_original_bytes",
            });
            if usize_to_u64(hits.len())? >= options.max_search_results {
                stop_reason = Some("max_search_results");
                break;
            }
        }
        if stop_reason.is_some() {
            break;
        }
    }
    Ok(CandidateVerification {
        hits,
        stop_reason,
        decoded_bytes,
        physical_decoded_bytes: cache.physical_decoded_bytes(),
        physical_decoded_chunks: cache.decoded_chunks(),
    })
}

fn count_candidate_chunks(
    granules: &[SearchGranule],
    candidates: &[u64],
    entries: &[ChunkEntry],
    original_size: u64,
) -> Result<u64> {
    count_chunk_spans(candidates.iter().map(|granule_id| {
        let granule_index = u64_to_usize(*granule_id)?;
        let granule = granules
            .get(granule_index)
            .ok_or(QztError::ContainerCorrupt)?;
        validate_granule_chunk_span(granule, entries, original_size)?;
        Ok(granule)
    }))
}

pub(crate) fn count_chunks(granules: &[SearchGranule]) -> Result<u64> {
    count_chunk_spans(granules.iter().map(Ok))
}

fn count_chunk_spans<'a>(
    granules: impl IntoIterator<Item = Result<&'a SearchGranule>>,
) -> Result<u64> {
    let mut spans = Vec::new();
    for granule in granules {
        let granule = granule?;
        if granule.chunk_start >= granule.chunk_end {
            return Err(QztError::ChunkTableInvalid);
        }
        spans.try_reserve(1).map_err(|_| QztError::ResourceLimitExceeded)?;
        spans.push((granule.chunk_start, granule.chunk_end));
    }
    spans.sort_unstable_by_key(|span| span.0);
    let mut total = 0_u64;
    let mut covered_end = 0_u64;
    for (start, end) in spans {
        let uncovered_start = start.max(covered_end);
        if end > uncovered_start {
            total = total
                .checked_add(end - uncovered_start)
                .ok_or(QztError::ResourceLimitExceeded)?;
            covered_end = end;
        }
    }
    Ok(total)
}

pub(crate) fn intersect_postings(posting_lists: &[&[u64]], max_work: u64) -> SearchResult<Vec<u64>> {
    let Some(first) = posting_lists.first() else {
        return Ok(Vec::new());
    };
    let mut work = usize_to_u64(first.len())?;
    check_limit("posting_intersection", "max_posting_work", max_work, work)?;
    let mut current = Vec::new();
    current.try_reserve_exact(first.len()).map_err(|_| QztError::ResourceLimitExceeded)?;
    current.extend_from_slice(first);
    for posting_list in &posting_lists[1..] {
        current = intersect_two_sorted(&current, posting_list, &mut work, max_work)?;
        if current.is_empty() {
            break;
        }
    }
    Ok(current)
}

fn intersect_two_sorted(left: &[u64], right: &[u64], work: &mut u64, max_work: u64) -> SearchResult<Vec<u64>> {
    let mut output = Vec::new();
    let mut left_index = 0_usize;
    let mut right_index = 0_usize;
    while left_index < left.len() && right_index < right.len() {
        charge_posting_work(work, max_work)?;
        match left[left_index].cmp(&right[right_index]) {
            std::cmp::Ordering::Less => left_index += 1,
            std::cmp::Ordering::Greater => right_index += 1,
            std::cmp::Ordering::Equal => {
                charge_posting_work(work, max_work)?;
                output.try_reserve(1).map_err(|_| QztError::ResourceLimitExceeded)?;
                output.push(left[left_index]);
                left_index += 1;
                right_index += 1;
            }
        }
    }
    Ok(output)
}

fn charge_posting_work(work: &mut u64, max_work: u64) -> SearchResult<()> {
    *work = work.checked_add(1).ok_or(QztError::ResourceLimitExceeded)?;
    check_limit("posting_intersection", "max_posting_work", max_work, *work)
}

fn check_raw_posting_budget(
    indexes: &[usize],
    postings: &[Vec<u64>],
    encoded: &[Vec<u8>],
    options: SearchOptions,
) -> SearchResult<()> {
    let mut bytes = 0_u64;
    let mut ids = 0_u64;
    for index in indexes {
        bytes = bytes.checked_add(usize_to_u64(encoded[*index].len())?)
            .ok_or(QztError::ResourceLimitExceeded)?;
        ids = ids.checked_add(usize_to_u64(postings[*index].len())?)
            .ok_or(QztError::ResourceLimitExceeded)?;
        check_limit("posting_read", "max_posting_bytes", options.max_posting_bytes_per_query, bytes)?;
        check_limit("posting_read", "max_posting_ids", options.max_posting_ids_per_query, ids)?;
    }
    Ok(())
}

struct LineMatchScratch {
    seen: Vec<u64>,
    generation: u64,
    matches: Vec<(usize, usize, usize)>,
}

pub(crate) fn verified_spans(
    bytes: &[u8], query_keys: &[Vec<u8>], limit: usize,
    left_continues: bool, right_continues: bool,
) -> Vec<TokenSpan> {
    let mut spans = Vec::new();
    // One scratch set per granule: a valid QZI can cover many tiny lines, so
    // allocating a fresh set for every line would bypass the byte work cap.
    let mut scratch = LineMatchScratch {
        seen: vec![0_u64; query_keys.len()],
        generation: 0,
        matches: Vec::new(),
    };
    let mut line_start = 0;
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        let line_end = line_start + line.len();
        let remaining = limit.saturating_sub(spans.len());
        if remaining == 0 { break; }
        scratch.generation = scratch.generation.wrapping_add(1);
        if scratch.generation == 0 {
            scratch.seen.fill(0);
            scratch.generation = 1;
        }
        scratch.matches.clear();
        let complete_line = verified_line_spans(
            line, query_keys, remaining,
            (line_start == 0 && left_continues,
             line_end == bytes.len() && right_continues),
            &mut scratch,
        );
        if complete_line {
            for &(key_index, start, end) in &scratch.matches {
                spans.push(TokenSpan {
                    key: query_keys[key_index].clone(),
                    start: line_start + start,
                    end: line_start + end,
                });
            }
        }
        if spans.len() == limit { break; }
        line_start = line_end;
    }
    spans
}

fn verified_line_spans(
    bytes: &[u8], query_keys: &[Vec<u8>], limit: usize,
    (left_continues, right_continues): (bool, bool),
    scratch: &mut LineMatchScratch,
) -> bool {
    let mut seen_count = 0;
    let mut cursor = 0;
    while cursor < bytes.len() {
        while cursor < bytes.len() && !is_token_byte(bytes[cursor]) {
            cursor += 1;
        }
        let start = cursor;
        while cursor < bytes.len() && is_token_byte(bytes[cursor]) {
            cursor += 1;
        }
        if start == cursor {
            continue;
        }
        if (start == 0 && left_continues) || (cursor == bytes.len() && right_continues) {
            continue;
        }
        if let Some((index, _)) = query_keys.iter().enumerate()
            .find(|(_, key)| bytes[start..cursor].eq_ignore_ascii_case(key)) {
            if scratch.seen[index] != scratch.generation {
                scratch.seen[index] = scratch.generation;
                seen_count += 1;
            }
            if scratch.matches.len() < limit {
                scratch.matches.push((index, start, cursor));
            }
        }
        if scratch.matches.len() == limit && seen_count == query_keys.len() {
            break;
        }
    }
    seen_count == query_keys.len()
}

pub(crate) fn substring_spans(bytes: &[u8], query: &[u8], limit: usize) -> Vec<TokenSpan> {
    if limit == 0 || query.is_empty() || query.len() > bytes.len() {
        return Vec::new();
    }

    let mut spans = Vec::new();
    for start in 0..=bytes.len() - query.len() {
        let end = start + query.len();
        if &bytes[start..end] == query {
            spans.push(TokenSpan {
                key: query.to_vec(),
                start,
                end,
            });
            if spans.len() == limit {
                break;
            }
        }
    }
    spans
}

impl SearchOptions {
    /// Check the byte budget before opening the source or allocating query keys.
    pub fn validate_query_bytes(&self, query: &str) -> SearchResult<()> {
        check_limit("query", "max_query_bytes", self.max_query_bytes, usize_to_u64(query.len())?)
    }
}

// A line index never emits a key across LF. Pick the longest indexable
// fragment (including its LF), retaining its byte position in the query.
pub(crate) fn multiline_anchor(query: &str) -> Option<(usize, &str)> {
    if !query.strip_suffix('\n').unwrap_or(query).contains('\n') {
        return None;
    }
    let mut offset = 0;
    query.split_inclusive('\n').map(|line| {
        let start = offset;
        offset += line.len();
        (start, line)
    }).max_by_key(|(_, line)| line.chars().count())
}

pub(crate) fn empty_query_reason(ngram: bool) -> &'static str {
    if ngram { "query_shorter_than_ngram_n" } else { "query_has_no_indexable_tokens" }
}

/// If even the longest fragment is too short, the line-start table itself
/// supplies one possible alignment per boundary. Cap before allocating IDs.
pub(crate) fn boundary_candidates(count: u64, options: SearchOptions) -> SearchResult<Vec<u64>> {
    if count > options.max_candidate_granules || options.max_search_results == 0 {
        return Ok(Vec::new());
    }
    check_limit("posting_intersection", "max_posting_work", options.max_posting_work, count)?;
    let mut ids = Vec::new();
    ids.try_reserve_exact(u64_to_usize(count)?).map_err(|_| QztError::ResourceLimitExceeded)?;
    ids.extend(0..count);
    Ok(ids)
}

/// Convert validated posting targets to byte windows. A one-line target
/// fixes the alignment exactly. In a grouped target, allow every position
/// with the entire anchor in the group, including matches crossing its edges.
pub(crate) fn multiline_windows(
    granules: &mut Vec<SearchGranule>,
    details: &SkeletonDetails,
    query: &str,
    (prefix, anchor): (usize, &str),
) -> Result<()> {
    let len = usize_to_u64(query.len())?;
    let prefix = usize_to_u64(prefix)?;
    let anchor_len = usize_to_u64(anchor.len())?;
    let tail = len - prefix - anchor_len;
    let size = details.summary.original_size;
    for granule in granules.iter_mut() {
        let end = checked_logical_end(granule.logical_offset, granule.byte_length)?;
        let (start, stop) = if granule.line_count == Some(1) {
            let position = if prefix == 0 { end.checked_sub(anchor_len) }
                else { granule.logical_offset.checked_sub(prefix) };
            let Some(start) = position.filter(|start| len <= size - start) else {
                granule.byte_length = 0;
                continue;
            };
            (start, start + len)
        } else {
            (granule.logical_offset.saturating_sub(prefix), end.saturating_add(tail).min(size))
        };
        granule.logical_offset = start;
        granule.byte_length = stop - start;
        (granule.chunk_start, granule.chunk_end) = chunk_span_for_range(&details.chunk_entries, start, stop)?;
    }
    granules.retain(|g| g.byte_length >= len);
    granules.sort_unstable_by_key(|g| g.logical_offset);
    granules.dedup_by_key(|g| (g.logical_offset, g.byte_length));
    Ok(())
}

pub(crate) fn unique_query_keys(query: &str, options: SearchOptions) -> SearchResult<Vec<Vec<u8>>> {
    options.validate_query_bytes(query)?;
    let bytes = query.as_bytes();
    let mut keys = BTreeSet::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        while cursor < bytes.len() && !is_token_byte(bytes[cursor]) {
            cursor += 1;
        }
        let start = cursor;
        while cursor < bytes.len() && is_token_byte(bytes[cursor]) {
            cursor += 1;
        }
        if start < cursor {
            let key = bytes[start..cursor]
                .iter()
                .map(u8::to_ascii_lowercase)
                .collect::<Vec<_>>();
            if !keys.contains(&key) {
                check_limit("query", "max_query_terms", options.max_query_terms,
                    usize_to_u64(keys.len())?.checked_add(1).ok_or(QztError::ResourceLimitExceeded)?)?;
                keys.insert(key);
            }
        }
    }
    Ok(keys.into_iter().collect())
}

pub(crate) fn ngram_keys_for_query(
    query: &str,
    n: usize,
    options: SearchOptions,
) -> SearchResult<Vec<Vec<u8>>> {
    options.validate_query_bytes(query)?;
    if n == 0 {
        return Err(QztError::ResourceLimitExceeded.into());
    }
    let query = multiline_anchor(query).map_or(query, |(_, anchor)| anchor);
    let char_starts = query.char_indices().map(|(offset, _)| offset)
        .chain(std::iter::once(query.len())).collect::<Vec<_>>();
    if char_starts.len().saturating_sub(1) < n {
        return Ok(Vec::new());
    }
    let mut keys = BTreeSet::new();
    for window_start in 0..=char_starts.len() - 1 - n {
        let key = &query.as_bytes()[char_starts[window_start]..char_starts[window_start + n]];
        if !keys.contains(key) {
            check_limit("query", "max_query_terms", options.max_query_terms,
                usize_to_u64(keys.len())?.checked_add(1).ok_or(QztError::ResourceLimitExceeded)?)?;
            keys.insert(key.to_vec());
        }
    }
    Ok(keys.into_iter().collect())
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

pub(crate) fn key_hash(key: &[u8]) -> [u8; 16] {
    let hash = blake3::hash(key);
    let mut output = [0_u8; 16];
    output.copy_from_slice(&hash.as_bytes()[..16]);
    output
}

#[cfg(test)]
mod serialized_metrics_tests {
    use super::*;

    #[test]
    fn build_counter_overflow_and_inclusive_limit_fail_before_increment() {
        let mut count = u64::MAX;
        assert_eq!(charge_build(&mut count, 1, "max_build_keys", u64::MAX).map_err(QztError::from), Err(QztError::ResourceLimitExceeded));
        assert_eq!(count, u64::MAX);
        let mut count = 4;
        assert_eq!(charge_build(&mut count, 1, "max_build_keys", 4).map_err(QztError::from), Err(QztError::ResourceLimitExceeded));
        assert_eq!(count, 4);
        charge_build(&mut count, 1, "max_build_keys", 5).unwrap();
        assert_eq!(count, 5);
    }

    #[test]
    fn raw_builder_from_parts_and_public_mutation_do_not_claim_coverage_proof() {
        let container = crate::writer::pack_bytes(
            b"alpha\nalpha\n", crate::writer::WriterOptions::default(),
        ).unwrap();
        let reader = QztReader::open(&container).unwrap();
        let built = RawTokenIndex::build_from_container(&container, TokenIndexBuildOptions::default()).unwrap();
        let mut token = RawTokenIndex::from_parts(
            built.container_id, built.source_size_bytes,
            built.granules, built.terms, built.postings,
            IndexBuildLimits::default(),
        ).unwrap();
        token.postings[0].pop();
        let report = token.search(&reader, "alpha", SearchOptions::default()).unwrap();
        assert_eq!(report.hits.len(), 1);
        assert!(report.index_complete_declared);
        assert!(!report.index_coverage_verified);
        token.complete = false;
        let incomplete = token.search(&reader, "alpha", SearchOptions::default()).unwrap();
        assert!(!incomplete.index_complete_declared);
        assert_eq!(incomplete.hits.len(), 1);

        let built = RawNgramIndex::build_from_container(&container, NgramIndexBuildOptions::default()).unwrap();
        let mut ngram = RawNgramIndex::from_parts(
            built.container_id, built.source_size_bytes,
            built.granules, built.terms, built.postings,
            NgramIndexBuildOptions::default(),
        ).unwrap();
        for posting in &mut ngram.postings { posting.retain(|id| *id == 0); }
        let report = ngram.search(&reader, "alpha", SearchOptions::default()).unwrap();
        assert_eq!(report.hits.len(), 1);
        assert!(report.index_complete_declared);
        assert!(!report.index_coverage_verified);
    }

    #[test]
    fn shared_search_helpers_preserve_empty_report_contract() {
        let terms = vec![TermDictionaryEntry {
            key: b"needle".to_vec(),
            key_hash: key_hash(b"needle"),
            document_frequency: 0,
            granule_frequency: 0,
            posting_offset: 0,
            posting_size: 0,
            skip_offset: 0,
            skip_size: 0,
            flags: 0,
        }];
        assert_eq!(term_index_for_key(&terms, b"needle"), Some(0));
        assert_eq!(term_index_for_key(&terms, b"missing"), None);

        let metrics = empty_search_metrics("needle", "token", 25, 100);
        let planner = PlannerDecision::new(vec![b"needle".to_vec()]);
        let report = early_exit_report(
            metrics,
            planner.clone(),
            Instant::now(),
            Some("max_candidate_granules"),
            Some("test_reason"),
            true,
        );

        assert_eq!(report.hits, [] as [SearchHit; 0]);
        assert!(report.capped);
        assert_eq!(report.planner, planner);
        assert_eq!(report.incomplete_reason, Some("test_reason"));
        assert!((report.metrics.index_size_ratio - 0.25).abs() < f64::EPSILON);
        assert!(report.metrics.query_time_ms >= 0.0);
    }

    #[test]
    fn bounded_span_generation_preserves_token_and_and_ngram_overlap_order() {
        let keys = vec![b"alpha".to_vec(), b"beta".to_vec()];
        assert_eq!(verified_spans(b"alpha alpha", &keys, 1, false, false), [] as [TokenSpan; 0]);
        let spans = verified_spans(b"alpha alpha beta alpha", &keys, 1, false, false);
        assert_eq!(spans.iter().map(|span| span.start).collect::<Vec<_>>(), vec![0]);
        assert_eq!(verified_spans(b"alpha beta", &keys, 0, false, false), [] as [TokenSpan; 0]);

        assert_eq!(substring_spans(b"aaaa", b"aa", 0), [] as [TokenSpan; 0]);
        assert_eq!(substring_spans(b"aaaa", b"aa", 1).iter().map(|span| span.start).collect::<Vec<_>>(), vec![0]);
        assert_eq!(substring_spans(b"aaaa", b"aa", 2).iter().map(|span| span.start).collect::<Vec<_>>(), vec![0, 1]);
    }

    #[test]
    fn many_empty_lines_do_not_hide_a_later_same_line_token_match() {
        let mut bytes = b"\n".repeat(64 * 1024);
        let expected_start = bytes.len();
        bytes.extend_from_slice(b"alpha beta\n");
        let keys = vec![b"alpha".to_vec(), b"beta".to_vec()];
        let spans = verified_spans(&bytes, &keys, 2, false, false);
        assert_eq!(spans.iter().map(|span| span.start).collect::<Vec<_>>(), vec![expected_start, expected_start + 6]);
    }

    #[test]
    fn intersection_work_budget_has_an_inclusive_boundary_without_truncation() {
        let left = [1, 3];
        let right = [3];
        let lists = [&left[..], &right[..]];
        assert_eq!(intersect_postings(&lists, 4).map_err(QztError::from), Err(QztError::ResourceLimitExceeded));
        assert_eq!(intersect_postings(&lists, 5), Ok(vec![3]));
        assert_eq!(intersect_postings(&lists, 6), Ok(vec![3]));
    }

    #[test]
    fn shared_chunk_counter_deduplicates_overlapping_spans() {
        let granules = vec![
            SearchGranule {
                granule_id: 0,
                logical_offset: 0,
                byte_length: 4,
                chunk_start: 0,
                chunk_end: 2,
                first_line: Some(0),
                line_count: Some(1),
            },
            SearchGranule {
                granule_id: 1,
                logical_offset: 4,
                byte_length: 4,
                chunk_start: 1,
                chunk_end: 3,
                first_line: Some(1),
                line_count: Some(1),
            },
        ];

        assert_eq!(count_chunks(&granules), Ok(3));
    }

    #[test]
    fn chunk_counter_merges_unordered_contained_adjacent_and_wide_spans() {
        let spans = [(8, 10), (1, 4), (2, 3), (4, 6), (5, 9), (12, 13)];
        let granules = spans
            .into_iter()
            .enumerate()
            .map(|(id, (chunk_start, chunk_end))| SearchGranule {
                granule_id: id as u64,
                logical_offset: id as u64,
                byte_length: 1,
                chunk_start,
                chunk_end,
                first_line: None,
                line_count: None,
            })
            .collect::<Vec<_>>();
        assert_eq!(count_chunks(&granules), Ok(10));

        let mut wide = granules[0].clone();
        wide.chunk_start = 0;
        wide.chunk_end = u64::MAX;
        assert_eq!(count_chunks(&[wide.clone()]), Ok(u64::MAX));
        wide.chunk_end = wide.chunk_start;
        assert_eq!(count_chunks(&[wide]), Err(QztError::ChunkTableInvalid));
    }

    #[test]
    fn oversized_line_uses_legacy_granule_size_in_metrics() {
        let granule = SearchGranule {
            granule_id: 0,
            logical_offset: 0,
            byte_length: u64::from(u32::MAX) + 1,
            chunk_start: 0,
            chunk_end: 1,
            first_line: Some(0),
            line_count: Some(1),
        };
        let term = TermDictionaryEntry {
            key: b"a".to_vec(),
            key_hash: key_hash(b"a"),
            document_frequency: 0,
            granule_frequency: 0,
            posting_offset: 0,
            posting_size: 0,
            skip_offset: 0,
            skip_size: 0,
            flags: 0,
        };
        let index = RawTokenIndex::from_parts(
            [0; 16],
            granule.byte_length,
            vec![granule],
            vec![term],
            vec![vec![0]],
            IndexBuildLimits::default(),
        )
        .expect("legacy fallback fixture should build");

        assert_eq!(
            index_size_bytes(&index.granules, &index.terms, &index.encoded_postings),
            77
        );
    }
}

#[allow(clippy::cast_possible_truncation)] // value ranges guaranteed by the loop invariants
pub(crate) fn write_varuint(mut value: u64, output: &mut Vec<u8>) {
    while value >= 0x80 {
        output.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    output.push(value as u8);
}

fn read_varuint(bytes: &[u8], cursor: &mut usize) -> Result<u64> {
    let start = *cursor;
    let mut value = 0_u64;
    let mut shift = 0_u32;

    loop {
        let byte = *bytes.get(*cursor).ok_or(QztError::UnexpectedEof)?;
        *cursor += 1;

        // The tenth group holds only bit 63; any higher payload bit would be
        // shifted out of the u64 instead of being rejected.
        if shift == 63 && byte & 0x7f > 1 {
            return Err(QztError::ContainerCorrupt);
        }
        value |= u64::from(byte & 0x7f)
            .checked_shl(shift)
            .ok_or(QztError::ContainerCorrupt)?;

        if byte & 0x80 == 0 {
            // Without overflow, the encoding is the shortest one unless a
            // multi-byte encoding ends in a zero group (redundant padding).
            if *cursor - start > 1 && byte == 0 {
                return Err(QztError::ContainerCorrupt);
            }
            return Ok(value);
        }

        shift += 7;
        if shift > 63 {
            return Err(QztError::ContainerCorrupt);
        }
    }
}

pub(crate) fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1_000.0
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TokenSpan {
    pub(crate) key: Vec<u8>,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

#[cfg(test)]
mod varuint_tests {
    use super::{decode_delta_varint_u64_with_limit as decode, read_varuint, write_varuint};
    use crate::error::QztError;
    use crate::varuint_contract::{assert_fixed_cases, assert_matches_oracle};

    #[test]
    fn delta_batches_preserve_limits_canonical_form_and_overflow() {
        let mut data = vec![0];
        data.extend([127; 16]);
        write_varuint(128, &mut data);
        data.extend([1; 9]);
        let ids = decode(&data, 27).unwrap();
        assert_eq!(&ids[..17], &(0..=16).map(|n| n * 127).collect::<Vec<_>>());
        assert_eq!(&ids[17..], &(2160..2170).collect::<Vec<_>>());
        for n in 0..27 {
            assert_eq!(decode(&data, n), Err(QztError::ResourceLimitExceeded));
        }
        for i in 1..=16 {
            let mut bad = [1; 17];
            bad[i] = 0;
            assert_eq!(decode(&bad, 17), Err(QztError::ContainerCorrupt));
        }
        let mut bad = vec![1; 8];
        bad.push(128);
        assert_eq!(decode(&bad, 8), Err(QztError::ResourceLimitExceeded));
        assert_eq!(decode(&bad, 9), Err(QztError::UnexpectedEof));
        bad.push(0);
        assert_eq!(decode(&bad, 9), Err(QztError::ContainerCorrupt));

        let mut high = Vec::new();
        write_varuint(u64::MAX - 8, &mut high);
        high.extend([1; 8]);
        assert_eq!(decode(&high, 9).unwrap()[8], u64::MAX);
        high.push(1);
        assert_eq!(decode(&high, 10), Err(QztError::ContainerCorrupt));
    }

    #[test]
    fn read_varuint_fixed_input_classes() {
        assert_fixed_cases(read_varuint, QztError::ContainerCorrupt);
    }

    #[test]
    fn read_varuint_matches_canonical_oracle() {
        assert_matches_oracle(read_varuint, QztError::ContainerCorrupt);
    }
}
