//! Cross-modal retrieval fusion over caller-owned indexes (#26).
//!
//! The caller owns its corpus, indexes, query UI, access checks and per-backend ranking.
//! It runs its own searches (for example an `nlp-stack` lexical ranker over transcript
//! and OCR text, a semantic index, a document page index or a visual-similarity index)
//! and hands the ranked candidate lists to [`fuse`]. Fusion returns one flat,
//! source-grounded result list. It never builds or reads an index and never re-scores
//! text.
//!
//! # Contract
//!
//! * Every [`RankedList`] declares its [`ScoreScale`]: backend, scale id and direction.
//!   Raw scores are compared only between lists that declare the same scale.
//! * If every list that still has hits after filtering shares one scale, hits are
//!   ordered by that score ([`FusionPolicy::SharedScale`]). Either modality can win,
//!   which mirrors YouTube Corpus #61, where one lexical ranker scores transcript and
//!   OCR text alike.
//! * If the scales differ, ordering is rank-based reciprocal-rank fusion
//!   ([`FusionPolicy::ReciprocalRank`]), and raw scores are never compared across
//!   scales. Every fused hit lists its per-list contributions (list, rank, raw score),
//!   so the order can be explained.
//! * A hit's identity is `(source, modality, occurrence)`, where the occurrence is the
//!   producer occurrence id (for example a run-scoped OCR track id) or, failing that,
//!   the hit id. Repeated OCR observations of one track therefore collapse into one hit,
//!   which keeps every member locator. They neither inflate the hit count nor push other
//!   moments down. The same moment returned by two backends (hybrid search) is one hit
//!   with two contributions.
//! * Results are not grouped per source. Moments from different sources interleave by
//!   relevance.
//! * Coverage is reported as the caller declared it. A modality the caller marks as
//!   unprocessed, unsupported or failed for a source is reported that way, never as
//!   zero matches. A hit for such a source and modality is a contradiction and is
//!   rejected.
//! * Visual-similarity hits are reported as [`RelevanceKind::VisualSimilarity`]. They
//!   are never turned into a textual match.
//! * Filters (modalities, typed caller facets) apply before ranking, so ranks are
//!   positions in the filtered lists.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::{Display, Formatter};

use serde::{Deserialize, Serialize};

use crate::Region;

/// Schema name of [`FusedResults`].
pub const FUSED_RESULTS_SCHEMA: &str = "media-intelligence.fused-results";
/// Schema version of [`FusedResults`].
pub const FUSED_RESULTS_SCHEMA_VERSION: u32 = 1;
/// Default reciprocal-rank-fusion constant (Cormack et al. 2009).
pub const DEFAULT_RRF_K: u32 = 60;

/// Modality of a retrieval hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HitModality {
    /// Spoken transcript text.
    Speech,
    /// OCR visible text in a media source.
    VisibleText,
    /// Text of a paged document (page or span).
    DocumentText,
    /// Visual similarity to a query image or frame.
    VisualSimilarity,
}

impl HitModality {
    /// What kind of relevance a hit of this modality expresses.
    pub fn relevance_kind(self) -> RelevanceKind {
        match self {
            Self::Speech | Self::VisibleText | Self::DocumentText => RelevanceKind::TextMatch,
            Self::VisualSimilarity => RelevanceKind::VisualSimilarity,
        }
    }
}

/// What a hit's relevance means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelevanceKind {
    /// The query matched text the source contains (spoken, visible or written).
    TextMatch,
    /// The source looks similar. This is not evidence that the source states anything.
    VisualSimilarity,
}

/// Caller-owned, stable reference to a source. It is returned unchanged so that the
/// owning application can navigate to the source.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRef {
    /// Owning corpus or application namespace, when the caller has more than one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corpus: Option<String>,
    /// Source id within the corpus (video id, document id, asset id).
    pub source_id: String,
}

/// Character span within a document page (half-open, in the caller's text units).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextSpan {
    pub start: u64,
    pub end: u64,
}

/// Where in the source the hit is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Locator {
    /// A moment of a time-based source: half-open `[start, end)` seconds, or the
    /// instant `start` when `start == end`.
    Media {
        #[serde(rename = "startSeconds")]
        start_seconds: f64,
        #[serde(rename = "endSeconds")]
        end_seconds: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<Region>,
    },
    /// A page (1-based) of a paged document, optionally narrowed to a span or region.
    Document {
        page: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        span: Option<TextSpan>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<Region>,
    },
    /// The whole source (for example a still image).
    Source,
}

impl Locator {
    fn sort_key(&self) -> (u8, f64, f64, u64) {
        match self {
            Self::Media {
                start_seconds,
                end_seconds,
                ..
            } => (0, *start_seconds, *end_seconds, 0),
            Self::Document { page, span, .. } => {
                (1, f64::from(*page), 0.0, span.map_or(0, |span| span.start))
            }
            Self::Source => (2, 0.0, 0.0, 0),
        }
    }

    fn cmp_position(&self, other: &Self) -> Ordering {
        let (a_kind, a_1, a_2, a_3) = self.sort_key();
        let (b_kind, b_1, b_2, b_3) = other.sort_key();
        a_kind
            .cmp(&b_kind)
            .then(a_1.total_cmp(&b_1))
            .then(a_2.total_cmp(&b_2))
            .then(a_3.cmp(&b_3))
    }
}

/// Whether hit text is in its original language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TranslationStatus {
    /// Text as the producer recorded it.
    Original,
    /// Text translated from another language.
    Translated {
        #[serde(
            default,
            rename = "sourceLanguage",
            skip_serializing_if = "Option::is_none"
        )]
        source_language: Option<String>,
    },
}

/// Where a hit's evidence came from. Every field is optional and carried through
/// untouched.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HitProvenance {
    /// [`crate::EvidenceItem`] id, when the hit indexes composed evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

/// A typed caller facet value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FacetValue {
    Bool(bool),
    Integer(i64),
    Text(String),
}

/// One candidate from a caller-owned index.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateHit {
    /// Caller-stable id of the matched unit (segment, observation, page span, image).
    /// The same unit returned by several backends must carry the same id.
    pub id: String,
    pub source: SourceRef,
    pub modality: HitModality,
    pub locator: Locator,
    /// Raw score on the list's [`ScoreScale`].
    pub score: f64,
    /// Producer occurrence that groups repeated observations, for example
    /// `<ocr-run-id>/<track-id>`. Hits of one source and modality with the same
    /// occurrence are one moment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurrence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<TranslationStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<HitProvenance>,
    /// Typed caller facets, used by [`RetrievalQuery::facets`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub facets: BTreeMap<String, FacetValue>,
}

/// Score direction of a scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoreOrder {
    HigherIsBetter,
    LowerIsBetter,
}

/// The meaning of a list's raw scores. Two lists share a scale only if all three
/// fields are equal.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoreScale {
    /// Backend that produced the scores, e.g. `nlp-stack/fts`.
    pub backend: String,
    /// Scale id within the backend, e.g. `ts_rank_cd` or `cosine`.
    pub scale: String,
    pub order: ScoreOrder,
}

/// One backend's ranked candidates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedList {
    /// Caller id of this list, unique within one [`RetrievalInput`].
    pub id: String,
    pub scale: ScoreScale,
    /// Candidates in any order. They are ranked by score within the list, with ties
    /// broken by input position.
    pub hits: Vec<CandidateHit>,
}

/// What the caller knows about one modality of one source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CoverageStatus {
    /// The modality is indexed and was searched. No hits means no matches.
    Searched,
    /// Not processed yet. Absence of hits says nothing.
    Unprocessed,
    /// The source cannot carry this modality (for example OCR on an audio file).
    Unsupported,
    /// Processing failed.
    Failed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

/// Declared coverage of one source and modality.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceCoverage {
    pub source: SourceRef,
    pub modality: HitModality,
    #[serde(flatten)]
    pub status: CoverageStatus,
}

/// A facet filter: the hit's value for `key` must equal one of `values`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FacetFilter {
    pub key: String,
    pub values: Vec<FacetValue>,
}

/// Result-side query options.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetrievalQuery {
    /// Keep only these modalities. `None` keeps all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modalities: Option<BTreeSet<HitModality>>,
    /// All filters must match (AND); within a filter any value matches (OR).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facets: Vec<FacetFilter>,
    /// Maximum number of fused hits. `None` returns all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// Reciprocal-rank-fusion constant. `None` uses [`DEFAULT_RRF_K`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rrf_k: Option<u32>,
}

/// Everything [`fuse`] needs for one query.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetrievalInput {
    #[serde(default)]
    pub query: RetrievalQuery,
    pub lists: Vec<RankedList>,
    /// Declared coverage per source and modality.
    #[serde(default)]
    pub coverage: Vec<SourceCoverage>,
}

/// How the fused order was decided.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FusionPolicy {
    /// No list had hits after filtering.
    Empty,
    /// All lists that had hits share one scale. Ordered by raw score.
    SharedScale { scale: ScoreScale },
    /// Lists on different scales. Ordered by `sum(1 / (k + rank))` over contributions.
    ReciprocalRank { k: u32, scales: Vec<ScoreScale> },
}

/// One list's contribution to a fused hit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contribution {
    pub list_id: String,
    /// 1-based rank within the filtered, collapsed list.
    pub rank: usize,
    /// Best raw score of the moment in this list, on that list's scale.
    pub score: f64,
    /// Candidate hit ids of this list that collapsed into the moment.
    pub hit_ids: Vec<String>,
}

/// One fused, source-grounded moment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FusedHit {
    /// 1-based position in the fused list.
    pub rank: usize,
    pub source: SourceRef,
    pub modality: HitModality,
    pub relevance: RelevanceKind,
    /// The occurrence id, or the hit id when no occurrence was given.
    pub occurrence: String,
    /// Locator of the best-ranked member.
    pub locator: Locator,
    /// Every distinct member locator in source order. Repeated OCR frames of one track
    /// keep their exact timestamps here.
    pub locators: Vec<Locator>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<TranslationStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<HitProvenance>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub facets: BTreeMap<String, FacetValue>,
    /// Raw score for [`FusionPolicy::SharedScale`], RRF score for
    /// [`FusionPolicy::ReciprocalRank`].
    pub fused_score: f64,
    /// Contributions in list input order.
    pub contributions: Vec<Contribution>,
}

/// Fused result list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FusedResults {
    pub schema: String,
    pub schema_version: u32,
    pub policy: FusionPolicy,
    pub hits: Vec<FusedHit>,
    /// Distinct moments before `limit` was applied.
    pub total_moments: usize,
    /// Declared coverage for the queried modalities, sorted by source and modality.
    pub coverage: Vec<SourceCoverage>,
}

/// Why an input could not be fused.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum RetrievalError {
    /// A list id is empty or used twice.
    InvalidListId { list_id: String },
    /// A hit id or source id is empty.
    MissingId { list_id: String },
    /// A score is NaN or infinite.
    NonFiniteScore { list_id: String, hit_id: String },
    /// A media locator has a non-finite, negative or inverted time range, a page is 0,
    /// or a text span is inverted.
    InvalidLocator { list_id: String, hit_id: String },
    /// A hit exists for a source and modality that the caller declared not searched.
    HitWithoutCoverage {
        list_id: String,
        hit_id: String,
        status: CoverageStatus,
    },
    /// One source and modality is declared twice with different statuses.
    ConflictingCoverage {
        source: SourceRef,
        modality: HitModality,
    },
}

impl Display for RetrievalError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for RetrievalError {}

type MomentKey = (SourceRef, HitModality, String);

struct Moment<'a> {
    key: MomentKey,
    /// Best-ranked member across all lists: (list index, rank).
    best: (usize, usize),
    representative: &'a CandidateHit,
    locators: Vec<Locator>,
    contributions: Vec<(usize, Contribution)>,
}

/// Fuses caller-ranked candidate lists into one source-grounded result list.
pub fn fuse(input: &RetrievalInput) -> Result<FusedResults, RetrievalError> {
    let coverage = validate(input)?;
    let query = &input.query;

    // Filter, rank within each list, collapse repeated occurrences.
    let mut moments: Vec<Moment<'_>> = Vec::new();
    let mut index: HashMap<MomentKey, usize> = HashMap::new();
    let mut scales: Vec<&ScoreScale> = Vec::new();
    for (list_index, list) in input.lists.iter().enumerate() {
        let mut kept: Vec<(usize, &CandidateHit)> = list
            .hits
            .iter()
            .enumerate()
            .filter(|(_, hit)| keeps(query, hit))
            .collect();
        if kept.is_empty() {
            continue;
        }
        if !scales.contains(&&list.scale) {
            scales.push(&list.scale);
        }
        kept.sort_by(|(a_pos, a), (b_pos, b)| {
            better_score(list.scale.order, a.score, b.score).then(a_pos.cmp(b_pos))
        });
        let mut list_moments: HashMap<MomentKey, usize> = HashMap::new();
        let mut rank = 0;
        for (_, hit) in kept {
            let key = moment_key(hit);
            let moment_index = *index.entry(key.clone()).or_insert_with(|| {
                moments.push(Moment {
                    key: key.clone(),
                    best: (list_index, usize::MAX),
                    representative: hit,
                    locators: Vec::new(),
                    contributions: Vec::new(),
                });
                moments.len() - 1
            });
            let moment = &mut moments[moment_index];
            if !moment.locators.contains(&hit.locator) {
                moment.locators.push(hit.locator.clone());
            }
            match list_moments.get(&key) {
                Some(&slot) => moment.contributions[slot].1.hit_ids.push(hit.id.clone()),
                None => {
                    rank += 1;
                    list_moments.insert(key, moment.contributions.len());
                    moment.contributions.push((
                        list_index,
                        Contribution {
                            list_id: list.id.clone(),
                            rank,
                            score: hit.score,
                            hit_ids: vec![hit.id.clone()],
                        },
                    ));
                    if rank < moment.best.1 {
                        moment.best = (list_index, rank);
                        moment.representative = hit;
                    }
                }
            }
        }
    }

    let k = query.rrf_k.unwrap_or(DEFAULT_RRF_K);
    let policy = match scales.as_slice() {
        [] => FusionPolicy::Empty,
        [scale] => FusionPolicy::SharedScale {
            scale: (*scale).clone(),
        },
        many => FusionPolicy::ReciprocalRank {
            k,
            scales: many.iter().map(|scale| (*scale).clone()).collect(),
        },
    };

    let mut scored: Vec<(f64, Moment<'_>)> = moments
        .into_iter()
        .map(|moment| {
            let score = match &policy {
                FusionPolicy::SharedScale { scale } => moment
                    .contributions
                    .iter()
                    .map(|(_, contribution)| contribution.score)
                    .reduce(|a, b| match better_score(scale.order, a, b) {
                        Ordering::Greater => b,
                        _ => a,
                    })
                    .unwrap_or(0.0),
                _ => moment
                    .contributions
                    .iter()
                    .map(|(_, contribution)| 1.0 / (f64::from(k) + contribution.rank as f64))
                    .sum(),
            };
            (score, moment)
        })
        .collect();

    let order = match &policy {
        FusionPolicy::SharedScale { scale } => scale.order,
        _ => ScoreOrder::HigherIsBetter,
    };
    scored.sort_by(|(a_score, a), (b_score, b)| {
        better_score(order, *a_score, *b_score)
            .then(a.best.1.cmp(&b.best.1))
            .then(a.key.0.cmp(&b.key.0))
            .then(a.key.1.cmp(&b.key.1))
            .then(
                a.representative
                    .locator
                    .cmp_position(&b.representative.locator),
            )
            .then(a.key.2.cmp(&b.key.2))
    });

    let total_moments = scored.len();
    let hits = scored
        .into_iter()
        .take(query.limit.unwrap_or(usize::MAX))
        .enumerate()
        .map(|(position, (fused_score, moment))| {
            let Moment {
                key: (source, modality, occurrence),
                representative,
                mut locators,
                mut contributions,
                ..
            } = moment;
            locators.sort_by(Locator::cmp_position);
            contributions.sort_by_key(|(list_index, _)| *list_index);
            FusedHit {
                rank: position + 1,
                source,
                modality,
                relevance: modality.relevance_kind(),
                occurrence,
                locator: representative.locator.clone(),
                locators,
                text: representative.text.clone(),
                language: representative.language.clone(),
                translation: representative.translation.clone(),
                provenance: representative.provenance.clone(),
                facets: representative.facets.clone(),
                fused_score,
                contributions: contributions
                    .into_iter()
                    .map(|(_, contribution)| contribution)
                    .collect(),
            }
        })
        .collect();

    let coverage = coverage
        .into_iter()
        .filter(|((_, modality), _)| {
            query
                .modalities
                .as_ref()
                .is_none_or(|wanted| wanted.contains(modality))
        })
        .map(|((source, modality), status)| SourceCoverage {
            source,
            modality,
            status,
        })
        .collect();

    Ok(FusedResults {
        schema: FUSED_RESULTS_SCHEMA.to_owned(),
        schema_version: FUSED_RESULTS_SCHEMA_VERSION,
        policy,
        hits,
        total_moments,
        coverage,
    })
}

/// `Less` when `a` ranks before `b`.
fn better_score(order: ScoreOrder, a: f64, b: f64) -> Ordering {
    match order {
        ScoreOrder::HigherIsBetter => b.total_cmp(&a),
        ScoreOrder::LowerIsBetter => a.total_cmp(&b),
    }
}

fn moment_key(hit: &CandidateHit) -> MomentKey {
    (
        hit.source.clone(),
        hit.modality,
        hit.occurrence.clone().unwrap_or_else(|| hit.id.clone()),
    )
}

fn keeps(query: &RetrievalQuery, hit: &CandidateHit) -> bool {
    query
        .modalities
        .as_ref()
        .is_none_or(|wanted| wanted.contains(&hit.modality))
        && query.facets.iter().all(|filter| {
            hit.facets
                .get(&filter.key)
                .is_some_and(|value| filter.values.contains(value))
        })
}

fn validate(
    input: &RetrievalInput,
) -> Result<BTreeMap<(SourceRef, HitModality), CoverageStatus>, RetrievalError> {
    let mut coverage: BTreeMap<(SourceRef, HitModality), CoverageStatus> = BTreeMap::new();
    for entry in &input.coverage {
        let key = (entry.source.clone(), entry.modality);
        match coverage.get(&key) {
            Some(existing) if *existing != entry.status => {
                return Err(RetrievalError::ConflictingCoverage {
                    source: entry.source.clone(),
                    modality: entry.modality,
                });
            }
            _ => {
                coverage.insert(key, entry.status.clone());
            }
        }
    }

    let mut list_ids = BTreeSet::new();
    for list in &input.lists {
        if list.id.is_empty() || !list_ids.insert(list.id.as_str()) {
            return Err(RetrievalError::InvalidListId {
                list_id: list.id.clone(),
            });
        }
        for hit in &list.hits {
            let at = || (list.id.clone(), hit.id.clone());
            if hit.id.is_empty() || hit.source.source_id.is_empty() {
                return Err(RetrievalError::MissingId {
                    list_id: list.id.clone(),
                });
            }
            if !hit.score.is_finite() {
                let (list_id, hit_id) = at();
                return Err(RetrievalError::NonFiniteScore { list_id, hit_id });
            }
            if !locator_is_valid(&hit.locator) {
                let (list_id, hit_id) = at();
                return Err(RetrievalError::InvalidLocator { list_id, hit_id });
            }
            match coverage.get(&(hit.source.clone(), hit.modality)) {
                None | Some(CoverageStatus::Searched) => {}
                Some(status) => {
                    let (list_id, hit_id) = at();
                    return Err(RetrievalError::HitWithoutCoverage {
                        list_id,
                        hit_id,
                        status: status.clone(),
                    });
                }
            }
        }
    }
    Ok(coverage)
}

fn locator_is_valid(locator: &Locator) -> bool {
    match locator {
        Locator::Media {
            start_seconds,
            end_seconds,
            ..
        } => {
            start_seconds.is_finite()
                && end_seconds.is_finite()
                && *start_seconds >= 0.0
                && end_seconds >= start_seconds
        }
        Locator::Document { page, span, .. } => {
            *page > 0 && span.is_none_or(|span| span.end >= span.start)
        }
        Locator::Source => true,
    }
}
