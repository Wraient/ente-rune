//! Page and text caps shared by every file query: titles are cut to `MAX_TEXT_BYTES`
//! and a page stops once it would pass `MAX_PAGE_BYTES`, so no answer retains an
//! unbounded page in the non-evictable queue.

use super::{MAX_PAGE_BYTES, MAX_TEXT_BYTES};
use ente_store::{File, SearchResults, SearchSuggestions};

pub(super) fn cap_text(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    // Allocate the prefix rather than truncating the oversized backing allocation in place.
    *text = text[..end].to_owned();
}

/// The page byte cap for one search result page, like every other file query. A cut
/// inside the store's page moves `next_offset` to the end of the kept prefix, so the
/// dropped files are not skipped.
pub(super) fn cap_search_page(mut page: SearchResults, offset: usize) -> SearchResults {
    let returned = page.files.len();
    page.files = cap_files(page.files);
    if page.files.len() < returned {
        page.next_offset = Some(offset.saturating_add(page.files.len()));
    }
    page
}

/// Preview titles get the same text cap as file titles elsewhere; the row cap and the
/// three-preview bound already limit the rest.
pub(super) fn cap_suggestions(mut suggestions: SearchSuggestions) -> SearchSuggestions {
    for suggestion in &mut suggestions.suggestions {
        for file in &mut suggestion.previews {
            cap_text(&mut file.title, MAX_TEXT_BYTES);
        }
    }
    suggestions
}

pub(super) fn cap_files(mut files: Vec<File>) -> Vec<File> {
    let mut bytes = 0usize;
    let mut kept = 0usize;
    for file in &mut files {
        cap_text(&mut file.title, MAX_TEXT_BYTES);
        let size = std::mem::size_of::<File>() + file.title.len();
        if kept > 0 && bytes.saturating_add(size) > MAX_PAGE_BYTES {
            break;
        }
        bytes = bytes.saturating_add(size);
        kept += 1;
    }
    files.truncate(kept);
    files
}
