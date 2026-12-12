//! Search flows over the engine query contract (`docs/design/search.md`).

#![forbid(unsafe_code)]

pub mod fixture;
pub mod machine;
pub mod screen;
pub mod step;
pub mod view;

#[cfg(test)]
mod machine_page_tests;
#[cfg(test)]
mod machine_tests;
#[cfg(test)]
mod view_tests;

pub use machine::{
    DialogPhase, MAX_SEARCH_RESULTS, RESULTS_PAGE, Results, ResultsPhase, SUGGEST_DELAY_MICROS, SearchEffect,
    SearchEvent, SearchState,
};
pub use screen::SearchScreen;
pub use step::step_search;
pub use view::{VIEWPORT_SEARCH, search_dialog_view, search_view};
