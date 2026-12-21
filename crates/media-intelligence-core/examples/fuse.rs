//! Fuses a `RetrievalInput` JSON file and prints the resulting `FusedResults`.
//!
//! ```text
//! cargo run -p media-intelligence-core --example fuse -- \
//!     crates/media-intelligence-core/tests/fixtures/retrieval_lecture_query.json
//! ```

use std::process::ExitCode;

use media_intelligence_core::retrieval::{fuse, RetrievalInput};

fn main() -> ExitCode {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: fuse <retrieval-input.json>");
        return ExitCode::from(2);
    };
    let input: RetrievalInput = match std::fs::read_to_string(&path)
        .map_err(|error| error.to_string())
        .and_then(|text| serde_json::from_str(&text).map_err(|error| error.to_string()))
    {
        Ok(input) => input,
        Err(error) => {
            eprintln!("cannot read {path}: {error}");
            return ExitCode::from(2);
        }
    };
    match fuse(&input) {
        Ok(results) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&results).expect("results serialize")
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("fusion rejected: {error}");
            ExitCode::FAILURE
        }
    }
}
