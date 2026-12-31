//! Scene→speech/visible-text relations and speech↔visible-text co-occurrence by
//! half-open time overlap. A track is also related to whatever contains one of its
//! member observations, its last one included.

mod common;

use std::collections::BTreeSet;

use common::{labelled_relations, lecture};
use media_intelligence_core::{compose, CompositionInput, ModalityInput, RelationKind};

fn rel(kind: RelationKind, subject: &str, object: &str) -> (RelationKind, String, String) {
    (kind, subject.to_string(), object.to_string())
}

#[test]
fn relations_are_exactly_the_half_open_overlaps() {
    use RelationKind::*;
    let analysis = compose(&lecture()).unwrap();

    let expected: BTreeSet<_> = [
        // Scene → speech. speech:2 [10,12) touches sc-0 [0,10) and is not related to it.
        rel(SceneSpeech, "scene:sc-0", "speech:0"),
        rel(SceneSpeech, "scene:sc-0", "speech:1"),
        rel(SceneSpeech, "scene:sc-1", "speech:2"),
        rel(SceneSpeech, "scene:sc-1", "speech:3"),
        rel(SceneSpeech, "scene:sc-1", "speech:4"),
        rel(SceneSpeech, "scene:sc-1", "speech:5"),
        rel(SceneSpeech, "scene:sc-2", "speech:5"),
        // Scene → visible text. A track crossing a cut relates to both scenes.
        rel(SceneVisibleText, "scene:sc-0", "track:trk-title"),
        rel(SceneVisibleText, "scene:sc-1", "obs:ocr-main-1"),
        rel(SceneVisibleText, "scene:sc-1", "track:trk-slide"),
        rel(SceneVisibleText, "scene:sc-2", "track:trk-slide"),
        rel(SceneVisibleText, "scene:sc-2", "obs:ocr-main-2"),
        // Speech ↔ visible text.
        rel(SpeechVisibleTextCooccurrence, "speech:0", "track:trk-title"),
        rel(SpeechVisibleTextCooccurrence, "speech:1", "track:trk-title"),
        rel(SpeechVisibleTextCooccurrence, "speech:3", "obs:ocr-main-1"),
        rel(SpeechVisibleTextCooccurrence, "speech:5", "track:trk-slide"),
        rel(SpeechVisibleTextCooccurrence, "speech:5", "obs:ocr-main-2"),
    ]
    .into_iter()
    .collect();

    assert_eq!(labelled_relations(&analysis), expected);
}

#[test]
fn touching_intervals_are_not_related() {
    use RelationKind::*;
    let relations = labelled_relations(&compose(&lecture()).unwrap());

    // speech:2 = [10,12) ends where the instant ocr-main-1 (t=12) is sampled.
    assert!(!relations.contains(&rel(
        SpeechVisibleTextCooccurrence,
        "speech:2",
        "obs:ocr-main-1"
    )));
    // speech:4 = [16,18) ends where trk-slide [18,22] starts.
    assert!(!relations.contains(&rel(
        SpeechVisibleTextCooccurrence,
        "speech:4",
        "track:trk-slide"
    )));
    // speech:2 starts where sc-0 [0,10) ends.
    assert!(!relations.contains(&rel(SceneSpeech, "scene:sc-0", "speech:2")));
    // An instant at an interval's start is inside it: ocr-main-1 (t=12) and speech:3 [12,16).
    assert!(relations.contains(&rel(
        SpeechVisibleTextCooccurrence,
        "speech:3",
        "obs:ocr-main-1"
    )));
}

#[test]
fn relations_are_sorted_unique_and_reference_existing_evidence() {
    let analysis = compose(&lecture()).unwrap();
    let mut sorted = analysis.relations.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(
        analysis.relations, sorted,
        "relations are sorted and duplicate-free"
    );

    let ids: BTreeSet<_> = analysis.evidence.iter().map(|e| e.id.as_str()).collect();
    for relation in &analysis.relations {
        assert!(ids.contains(relation.subject.as_str()));
        assert!(ids.contains(relation.object.as_str()));
    }
}

/// The lecture with the two members of `trk-slide` read at `first` and `last`.
fn lecture_with_slide_read_at(first: f64, last: f64) -> CompositionInput {
    let mut input = lecture();
    let ModalityInput::Completed { runs } = &mut input.visible_text else {
        panic!("the lecture has completed OCR");
    };
    for observation in runs.iter_mut().flat_map(|run| &mut run.observations) {
        match observation.id.as_str() {
            "ocr-slide-1" => observation.timestamp_seconds = first,
            "ocr-slide-2" => observation.timestamp_seconds = last,
            _ => {}
        }
    }
    input
}

/// The same input with no tracks, so every observation is its own item.
fn untracked(mut input: CompositionInput) -> CompositionInput {
    let ModalityInput::Completed { runs } = &mut input.visible_text else {
        panic!("the lecture has completed OCR");
    };
    for run in runs {
        run.tracks.clear();
    }
    input
}

// Issue #95: scene-aware OCR samples the first frame of every scene, so a text can be
// seen last exactly at a cut. sc-1 = [10,20), sc-2 = [20,30).
#[test]
fn a_track_last_seen_at_a_cut_is_related_to_the_scene_starting_there() {
    use RelationKind::*;
    let input = lecture_with_slide_read_at(19.0, 20.0);
    let relations = labelled_relations(&compose(&input).unwrap());

    assert!(relations.contains(&rel(SceneVisibleText, "scene:sc-1", "track:trk-slide")));
    assert!(relations.contains(&rel(SceneVisibleText, "scene:sc-2", "track:trk-slide")));

    // Tracking loses nothing: whatever is related to a member is related to its track.
    let untracked_relations = labelled_relations(&compose(&untracked(input)).unwrap());
    assert!(untracked_relations.contains(&rel(SceneVisibleText, "scene:sc-2", "obs:ocr-slide-2")));
    for (kind, subject, object) in untracked_relations {
        if object.starts_with("obs:ocr-slide-") {
            assert!(
                relations.contains(&rel(kind, &subject, "track:trk-slide")),
                "{subject} is related to {object} but not to its track"
            );
        }
    }
}

#[test]
fn a_track_ending_before_a_cut_is_not_related_to_the_next_scene() {
    use RelationKind::*;
    let relations = labelled_relations(&compose(&lecture_with_slide_read_at(18.0, 19.5)).unwrap());

    assert!(relations.contains(&rel(SceneVisibleText, "scene:sc-1", "track:trk-slide")));
    assert!(!relations.contains(&rel(SceneVisibleText, "scene:sc-2", "track:trk-slide")));
}

#[test]
fn a_track_last_seen_where_speech_starts_co_occurs_with_it() {
    use RelationKind::*;
    // speech:4 = [16,18) contains the first member, speech:5 = [19,26) starts at the last.
    let relations = labelled_relations(&compose(&lecture_with_slide_read_at(17.0, 19.0)).unwrap());

    assert!(relations.contains(&rel(
        SpeechVisibleTextCooccurrence,
        "speech:4",
        "track:trk-slide"
    )));
    assert!(relations.contains(&rel(
        SpeechVisibleTextCooccurrence,
        "speech:5",
        "track:trk-slide"
    )));
    // speech:3 = [12,16) ends before the track starts.
    assert!(!relations.contains(&rel(
        SpeechVisibleTextCooccurrence,
        "speech:3",
        "track:trk-slide"
    )));
}
