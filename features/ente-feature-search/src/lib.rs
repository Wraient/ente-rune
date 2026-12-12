//! Search flows over the engine query contract (`docs/design/search.md`).

#![forbid(unsafe_code)]

pub mod machine;
pub mod step;

#[cfg(test)]
mod machine_tests;

pub use machine::{
    DialogPhase, RESULTS_PAGE, Results, ResultsPhase, ResultsRetry, SUGGEST_DELAY_MICROS, SearchEffect, SearchEvent,
    SearchState,
};
pub use step::step_search;
