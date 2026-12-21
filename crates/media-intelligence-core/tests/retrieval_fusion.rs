//! Acceptance scenarios for cross-modal retrieval fusion (#26).
//!
//! Each scenario fixes the expected outcome from the evidence it describes, for example
//! "the slide shows the query term in a large title, the speaker only mentions it in
//! passing". The expectations do not come from the implementation's computed order. The
//! speech/OCR scenarios follow YouTube Corpus #61 (`tests/unified_evidence_search_db.rs`),
//! where one lexical ranker scores transcript segments and OCR tracks on a shared scale.

use std::collections::{BTreeMap, BTreeSet};

use media_intelligence_core::retrieval::{
    fuse, CandidateHit, CoverageStatus, FacetFilter, FacetValue, FusionPolicy, HitModality,
    HitProvenance, Locator, RankedList, RelevanceKind, RetrievalError, RetrievalInput,
    RetrievalQuery, ScoreOrder, ScoreScale, SourceCoverage, SourceRef, TextSpan, TranslationStatus,
};
use media_intelligence_core::Region;

fn source(id: &str) -> SourceRef {
    SourceRef {
        corpus: Some("lectures".to_owned()),
        source_id: id.to_owned(),
    }
}

fn fts() -> ScoreScale {
    ScoreScale {
        backend: "nlp-stack/fts".to_owned(),
        scale: "ts_rank_cd".to_owned(),
        order: ScoreOrder::HigherIsBetter,
    }
}

fn moment(start: f64, end: f64) -> Locator {
    Locator::Media {
        start_seconds: start,
        end_seconds: end,
        region: None,
    }
}

fn hit(id: &str, src: &str, modality: HitModality, locator: Locator, score: f64) -> CandidateHit {
    CandidateHit {
        id: id.to_owned(),
        source: source(src),
        modality,
        locator,
        score,
        occurrence: None,
        text: None,
        language: None,
        translation: None,
        provenance: None,
        facets: BTreeMap::new(),
    }
}

fn speech(id: &str, src: &str, start: f64, end: f64, score: f64) -> CandidateHit {
    hit(id, src, HitModality::Speech, moment(start, end), score)
}

fn ocr_frame(id: &str, src: &str, track: &str, at: f64, score: f64) -> CandidateHit {
    CandidateHit {
        occurrence: Some(format!("ocr-run-1/{track}")),
        provenance: Some(HitProvenance {
            producer: Some("visual-analysis".to_owned()),
            model: Some("paddleocr".to_owned()),
            run_id: Some("ocr-run-1".to_owned()),
            ..HitProvenance::default()
        }),
        ..hit(
            id,
            src,
            HitModality::VisibleText,
            Locator::Media {
                start_seconds: at,
                end_seconds: at,
                region: Some(Region {
                    x: 40,
                    y: 30,
                    width: 600,
                    height: 80,
                }),
            },
            score,
        )
    }
}

fn list(id: &str, scale: ScoreScale, hits: Vec<CandidateHit>) -> RankedList {
    RankedList {
        id: id.to_owned(),
        scale,
        hits,
    }
}

fn input(lists: Vec<RankedList>) -> RetrievalInput {
    RetrievalInput {
        lists,
        ..RetrievalInput::default()
    }
}

fn order(results: &media_intelligence_core::retrieval::FusedResults) -> Vec<&str> {
    results
        .hits
        .iter()
        .map(|hit| hit.occurrence.as_str())
        .collect()
}

/// The speaker defines the term at length; the slide only shows it in a footer.
#[test]
fn strong_speech_evidence_outranks_weak_ocr_on_a_shared_scale() {
    let results = fuse(&input(vec![list(
        "fts",
        fts(),
        vec![
            ocr_frame("obs-1", "talk", "footer", 30.0, 0.05),
            speech("seg-4", "talk", 28.0, 34.0, 0.62),
        ],
    )]))
    .unwrap();
    assert!(matches!(results.policy, FusionPolicy::SharedScale { .. }));
    assert_eq!(order(&results), ["seg-4", "ocr-run-1/footer"]);
    assert_eq!(results.hits[0].fused_score, 0.62);
}

/// The slide title names the term; the speaker never says it clearly.
#[test]
fn strong_ocr_evidence_outranks_weak_speech_on_a_shared_scale() {
    let results = fuse(&input(vec![list(
        "fts",
        fts(),
        vec![
            speech("seg-9", "talk", 70.0, 75.0, 0.08),
            ocr_frame("obs-7", "talk", "title", 72.0, 0.71),
        ],
    )]))
    .unwrap();
    assert_eq!(order(&results), ["ocr-run-1/title", "seg-9"]);
    let top = &results.hits[0];
    assert_eq!(top.modality, HitModality::VisibleText);
    assert_eq!(top.relevance, RelevanceKind::TextMatch);
    assert_eq!(
        top.provenance.as_ref().unwrap().run_id.as_deref(),
        Some("ocr-run-1")
    );
}

/// A title stays on screen for five sampled frames. That is one occurrence, and it must
/// not push the second spoken mention off the first page of results.
#[test]
fn repeated_ocr_frames_of_one_track_are_one_moment() {
    let mut hits: Vec<CandidateHit> = (0..5)
        .map(|frame| {
            ocr_frame(
                &format!("obs-{frame}"),
                "talk",
                "title",
                10.0 + f64::from(frame),
                0.5,
            )
        })
        .collect();
    hits.push(speech("seg-2", "talk", 40.0, 44.0, 0.4));
    let results = fuse(&RetrievalInput {
        query: RetrievalQuery {
            limit: Some(2),
            ..RetrievalQuery::default()
        },
        ..input(vec![list("fts", fts(), hits)])
    })
    .unwrap();

    assert_eq!(results.total_moments, 2);
    assert_eq!(order(&results), ["ocr-run-1/title", "seg-2"]);
    let title = &results.hits[0];
    // Every member keeps its exact frame timestamp, in source order.
    let frames: Vec<f64> = title
        .locators
        .iter()
        .map(|locator| match locator {
            Locator::Media { start_seconds, .. } => *start_seconds,
            other => panic!("unexpected locator {other:?}"),
        })
        .collect();
    assert_eq!(frames, [10.0, 11.0, 12.0, 13.0, 14.0]);
    assert_eq!(title.contributions.len(), 1);
    assert_eq!(title.contributions[0].hit_ids.len(), 5);
    // The spoken mention is rank 2 in its list, not rank 6 behind repeated frames.
    assert_eq!(results.hits[1].contributions[0].rank, 2);
}

/// A video with no OCR yet must read as "not processed", not as "no visible matches".
#[test]
fn unprocessed_ocr_is_reported_not_counted_as_zero_matches() {
    let results = fuse(&RetrievalInput {
        query: RetrievalQuery {
            modalities: Some(BTreeSet::from([HitModality::VisibleText])),
            ..RetrievalQuery::default()
        },
        lists: vec![list(
            "fts",
            fts(),
            vec![
                ocr_frame("obs-1", "slides", "title", 5.0, 0.3),
                speech("seg-1", "podcast", 1.0, 3.0, 0.9),
            ],
        )],
        coverage: vec![
            SourceCoverage {
                source: source("slides"),
                modality: HitModality::VisibleText,
                status: CoverageStatus::Searched,
            },
            SourceCoverage {
                source: source("podcast"),
                modality: HitModality::VisibleText,
                status: CoverageStatus::Unprocessed,
            },
            SourceCoverage {
                source: source("podcast"),
                modality: HitModality::Speech,
                status: CoverageStatus::Searched,
            },
        ],
    })
    .unwrap();

    assert_eq!(order(&results), ["ocr-run-1/title"]);
    // Only the queried modality's coverage, with the unprocessed source visible.
    let coverage: Vec<(&str, &CoverageStatus)> = results
        .coverage
        .iter()
        .map(|entry| (entry.source.source_id.as_str(), &entry.status))
        .collect();
    assert_eq!(
        coverage,
        [
            ("podcast", &CoverageStatus::Unprocessed),
            ("slides", &CoverageStatus::Searched)
        ]
    );
}

#[test]
fn a_hit_for_an_unprocessed_modality_is_rejected() {
    let error = fuse(&RetrievalInput {
        coverage: vec![SourceCoverage {
            source: source("podcast"),
            modality: HitModality::VisibleText,
            status: CoverageStatus::Unprocessed,
        }],
        ..input(vec![list(
            "fts",
            fts(),
            vec![ocr_frame("obs-1", "podcast", "t", 1.0, 0.2)],
        )])
    })
    .unwrap_err();
    assert!(matches!(error, RetrievalError::HitWithoutCoverage { .. }));
}

/// Two videos both match. Results stay per moment: no forced per-video grouping.
#[test]
fn moments_of_different_sources_interleave() {
    let results = fuse(&input(vec![list(
        "fts",
        fts(),
        vec![
            speech("a-1", "video-a", 0.0, 4.0, 0.9),
            speech("a-2", "video-a", 60.0, 64.0, 0.2),
            speech("b-1", "video-b", 5.0, 9.0, 0.5),
        ],
    )]))
    .unwrap();
    assert_eq!(order(&results), ["a-1", "b-1", "a-2"]);
}

/// Lexical and semantic backends both return segment 3. Hybrid search keeps one moment
/// and explains both contributions. Raw lexical and cosine scores are never compared.
#[test]
fn hybrid_lists_on_different_scales_fuse_by_rank() {
    let cosine = ScoreScale {
        backend: "corpus/pgvector".to_owned(),
        scale: "cosine_distance".to_owned(),
        order: ScoreOrder::LowerIsBetter,
    };
    let results = fuse(&input(vec![
        list(
            "lexical",
            fts(),
            vec![
                speech("seg-1", "talk", 0.0, 5.0, 0.9),
                speech("seg-3", "talk", 10.0, 15.0, 0.8),
            ],
        ),
        list(
            "semantic",
            cosine,
            vec![
                speech("seg-3", "talk", 10.0, 15.0, 0.12),
                speech("seg-7", "talk", 30.0, 35.0, 0.20),
            ],
        ),
    ]))
    .unwrap();

    let FusionPolicy::ReciprocalRank { k, scales } = &results.policy else {
        panic!("expected rank fusion, got {:?}", results.policy);
    };
    assert_eq!(*k, 60);
    assert_eq!(scales.len(), 2);
    // Found by both backends, so it comes first. The others follow.
    assert_eq!(order(&results)[0], "seg-3");
    assert_eq!(results.total_moments, 3);
    let both = &results.hits[0];
    let explained: Vec<(&str, usize, f64)> = both
        .contributions
        .iter()
        .map(|c| (c.list_id.as_str(), c.rank, c.score))
        .collect();
    assert_eq!(explained, [("lexical", 2, 0.8), ("semantic", 1, 0.12)]);
}

/// A paged document hit and a visual-similarity hit act as compatibility probes. Each keeps
/// its own locator and score, and the similarity hit is never presented as a text match.
#[test]
fn document_page_span_and_visual_similarity_keep_their_locators() {
    let mut page = hit(
        "doc-12-p3",
        "handbook",
        HitModality::DocumentText,
        Locator::Document {
            page: 3,
            span: Some(TextSpan {
                start: 120,
                end: 164,
            }),
            region: None,
        },
        11.5,
    );
    page.text = Some("Die Reproduktionszahl beschreibt ...".to_owned());
    page.language = Some("en".to_owned());
    page.translation = Some(TranslationStatus::Translated {
        source_language: Some("de".to_owned()),
    });
    let similar = hit(
        "frame-881",
        "local-clip",
        HitModality::VisualSimilarity,
        moment(88.0, 88.0),
        0.93,
    );
    let results = fuse(&input(vec![
        list(
            "documents",
            ScoreScale {
                backend: "document-search/bm25".to_owned(),
                scale: "bm25".to_owned(),
                order: ScoreOrder::HigherIsBetter,
            },
            vec![page],
        ),
        list(
            "images",
            ScoreScale {
                backend: "media-similarity/clip".to_owned(),
                scale: "cosine_similarity".to_owned(),
                order: ScoreOrder::HigherIsBetter,
            },
            vec![similar],
        ),
    ]))
    .unwrap();

    assert!(matches!(
        results.policy,
        FusionPolicy::ReciprocalRank { .. }
    ));
    let by_source: BTreeMap<&str, _> = results
        .hits
        .iter()
        .map(|hit| (hit.source.source_id.as_str(), hit))
        .collect();
    let doc = by_source["handbook"];
    assert_eq!(
        doc.locator,
        Locator::Document {
            page: 3,
            span: Some(TextSpan {
                start: 120,
                end: 164
            }),
            region: None
        }
    );
    assert_eq!(doc.contributions[0].score, 11.5);
    assert!(matches!(
        doc.translation,
        Some(TranslationStatus::Translated { .. })
    ));
    let clip = by_source["local-clip"];
    assert_eq!(clip.relevance, RelevanceKind::VisualSimilarity);
    assert_eq!(clip.contributions[0].score, 0.93);
    assert_eq!(clip.source.corpus.as_deref(), Some("lectures"));
}

#[test]
fn modality_and_facet_filters_apply_before_ranking() {
    let mut german = speech("seg-de", "talk", 0.0, 2.0, 0.9);
    german
        .facets
        .insert("language".to_owned(), FacetValue::Text("de".to_owned()));
    let mut english = speech("seg-en", "talk", 5.0, 7.0, 0.4);
    english
        .facets
        .insert("language".to_owned(), FacetValue::Text("en".to_owned()));
    let unlabelled = speech("seg-x", "talk", 9.0, 9.5, 0.8);
    let results = fuse(&RetrievalInput {
        query: RetrievalQuery {
            facets: vec![FacetFilter {
                key: "language".to_owned(),
                values: vec![FacetValue::Text("en".to_owned())],
            }],
            ..RetrievalQuery::default()
        },
        ..input(vec![list("fts", fts(), vec![german, english, unlabelled])])
    })
    .unwrap();
    assert_eq!(order(&results), ["seg-en"]);
    assert_eq!(results.hits[0].contributions[0].rank, 1);
}

/// A text-only consumer that searched one shared scale gets the same order back.
#[test]
fn text_only_consumer_keeps_its_own_ranking() {
    let results = fuse(&input(vec![list(
        "fts",
        fts(),
        vec![
            speech("s-1", "talk", 0.0, 1.0, 0.3),
            speech("s-2", "talk", 1.0, 2.0, 0.7),
            speech("s-3", "talk", 2.0, 3.0, 0.5),
        ],
    )]))
    .unwrap();
    assert_eq!(order(&results), ["s-2", "s-3", "s-1"]);
}

#[test]
fn invalid_inputs_are_rejected() {
    let nan = fuse(&input(vec![list(
        "fts",
        fts(),
        vec![speech("s", "talk", 0.0, 1.0, f64::NAN)],
    )]));
    assert!(matches!(nan, Err(RetrievalError::NonFiniteScore { .. })));

    let inverted = fuse(&input(vec![list(
        "fts",
        fts(),
        vec![speech("s", "talk", 5.0, 1.0, 0.1)],
    )]));
    assert!(matches!(
        inverted,
        Err(RetrievalError::InvalidLocator { .. })
    ));

    let duplicate = fuse(&input(vec![
        list("fts", fts(), vec![]),
        list("fts", fts(), vec![]),
    ]));
    assert!(matches!(
        duplicate,
        Err(RetrievalError::InvalidListId { .. })
    ));
}

#[test]
fn json_contract_round_trips() {
    let text = include_str!("fixtures/retrieval_lecture_query.json");
    let input: RetrievalInput = serde_json::from_str(text).unwrap();
    let results = fuse(&input).unwrap();
    // OCR is stronger for the title moment and speech is stronger for the definition.
    // The unprocessed podcast OCR is reported as unprocessed.
    assert_eq!(order(&results), ["ocr-run-1/t-title", "seg-12"]);
    assert_eq!(results.coverage.len(), 3);
    let json = serde_json::to_value(&results).unwrap();
    assert_eq!(json["schema"], "media-intelligence.fused-results");
    assert_eq!(json["policy"]["kind"], "shared_scale");
    assert_eq!(json["hits"][0]["locators"].as_array().unwrap().len(), 2);
    let back: media_intelligence_core::retrieval::FusedResults =
        serde_json::from_value(json).unwrap();
    assert_eq!(back, results);
}
