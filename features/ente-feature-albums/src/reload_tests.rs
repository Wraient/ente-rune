//! Reload attempt minting (#126): two `Reload`s before an answer must not reuse an attempt.
#![forbid(unsafe_code)]

use super::fixture;
use super::machine::*;
use super::machine_tests::{mine_ids, ready_mixed};

#[test]
fn two_reloads_before_an_answer_mint_distinct_attempts() {
    // #126: `Reload` in `Ready` mints an attempt above the shown list, and a second
    // `Reload` before that answer arrives used to mint the same attempt again. Remember
    // the minted attempt so the second reload supersedes the first.
    let mut state = ready_mixed();
    let first = advance(&mut state, AlbumsEvent::Reload);
    assert!(
        matches!(first.as_slice(), [AlbumsEffect::Load { attempt: 1 }]),
        "the first reload mints attempt 1"
    );
    let second = advance(&mut state, AlbumsEvent::Reload);
    assert!(
        matches!(second.as_slice(), [AlbumsEffect::Load { attempt: 2 }]),
        "a second reload before the answer must mint attempt 2, not reuse 1"
    );
    // The first reload's answer was superseded, so it is stale even though it is above
    // the shown list's attempt.
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::shared_only(),
        },
    );
    assert!(fx.is_empty(), "the superseded reload answer changes nothing");
    assert_eq!(
        mine_ids(&state),
        vec![1, 10, 2, 3, 4, 5, 6, 7, 8, 9],
        "the shown list is untouched"
    );
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 2,
            albums: fixture::shared_only(),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, AlbumsEffect::Rebuild)));
    assert!(matches!(&state, AlbumsState::Ready(d) if d.attempt == 2));
    assert_eq!(mine_ids(&state), vec![21, 22, 23]);
}
