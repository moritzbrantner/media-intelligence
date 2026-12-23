# Media Intelligence

An embeddable Rust library that puts speech, visible text, scenes and documents of one medium on a common timeline and merges retrieval results. The README explains the direction and the exact contracts.

## Boundaries

- `crates/media-intelligence-core` composes and ranks results that callers hand it. It has no index, storage or network access.
- `crates/media-intelligence-analysis` runs producers for one local file.
- Audio, visual, OCR and language algorithms stay in `audio-analysis`, `visual-analysis` and `nlp-stack`. Indexing belongs to `search-engine`. Sources, access and search interface belong to the consuming application.
- Results keep their source, model and time provenance. Unprocessed is never reported as no match, and scores on different scales are never compared.
- `projects/`, `services/`, `contracts/`, `ops/` and `infrastructure/` are the earlier Python services. They are kept for compatibility until consumers have moved. Fix what breaks, add nothing.

## Checks

- Rust: `cargo fmt --all --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`. Needs `ffmpeg` and `ffprobe`; without them tests report SKIPPED, which CI rejects.
- `scripts/check-downstream-ocr-consumer.sh` proves that another repository can build against the current commit.
- Python: `python -m pytest -q`.
