//! A live note beside the event list ([`ChainState::set_live_note`]): struck at the next block's first frame whether or
//! not the clock runs, held until it is taken back, one at a time. The event list goes first at its own keys.
#![cfg(not(loom))]
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

mod common;

use common::*;

const LIVE: [u8; 3] = [0x90, 60, 90];

fn stopped() -> Visit {
    Visit {
        playing: false,
        ..visit(0, 0, 0)
    }
}

#[test]
fn a_live_note_is_struck_once_on_a_stopped_clock_and_held_until_it_is_taken_back() {
    let mut h = Harness::new();
    h.state.set_live_note(Some([60, 90]));
    assert_eq!(h.step(stopped(), &[]), vec![(0, LIVE)]);
    assert_eq!(h.step(stopped(), &[]), vec![]);
    assert!(h.state.held().is_held(0, 60));
    h.state.set_live_note(None);
    assert_eq!(h.step(stopped(), &[]), vec![(0, OFF)]);
    h.state.set_live_note(None);
    assert_eq!(h.step(stopped(), &[]), vec![]);
    assert!(h.state.held().is_empty());
}

#[test]
fn a_new_live_note_ends_the_one_before_at_the_same_frame() {
    let mut h = Harness::new();
    h.state.set_live_note(Some([60, 90]));
    h.step(stopped(), &[]);
    h.state.set_live_note(Some([64, 90]));
    assert_eq!(h.step(stopped(), &[]), vec![(0, OFF), (0, [0x90, 64, 90])]);
    // The same key again is struck again.
    h.state.set_live_note(Some([64, 80]));
    assert_eq!(
        h.step(stopped(), &[]),
        vec![(0, [0x80, 64, 0]), (0, [0x90, 64, 80])]
    );
}

#[test]
fn a_key_the_event_list_holds_is_neither_struck_nor_ended() {
    let mut h = Harness::new();
    h.step(visit(0, 0, 0), &[ev(10, ON)]);
    h.state.set_live_note(Some([60, 90]));
    assert_eq!(h.step(visit(64, 0, 0), &[]), vec![]);
    h.state.set_live_note(None);
    assert_eq!(h.step(visit(128, 0, 0), &[]), vec![]);
    assert!(h.state.held().is_held(0, 60), "the event list's note");
}

#[test]
fn an_event_of_the_live_key_takes_the_key_over() {
    let mut h = Harness::new();
    h.state.set_live_note(Some([60, 90]));
    h.step(visit(0, 0, 0), &[]);
    assert_eq!(
        h.step(visit(64, 0, 0), &[ev(74, ON)]),
        vec![(10, OFF), (10, ON)],
        "struck again for the event list"
    );
    h.state.set_live_note(None);
    assert_eq!(
        h.step(visit(128, 0, 0), &[]),
        vec![],
        "the end of the live note leaves the event list's"
    );
    assert_eq!(h.step(visit(192, 0, 0), &[ev(200, OFF)]), vec![(8, OFF)]);
}

#[test]
fn a_release_of_the_event_list_leaves_the_live_note_held() {
    let mut h = Harness::new();
    h.step(visit(0, 0, 0), &[ev(10, ON)]);
    h.state.set_live_note(Some([72, 90]));
    h.step(visit(64, 0, 0), &[]);
    let release = Visit {
        release: true,
        ..visit(0, 0, 0)
    };
    assert_eq!(h.step(release, &[]), at(0, &RELEASE));
    assert!(h.state.held().is_held(0, 72));
    h.state.set_live_note(None);
    assert_eq!(h.step(stopped(), &[]), vec![(0, [0x80, 72, 0])]);
}

/// With no free slot the end is carried to the next block, never lost.
#[test]
fn the_end_of_a_live_note_survives_a_full_block() {
    let mut h = Harness::with_midi(1);
    h.state.set_live_note(Some([60, 90]));
    assert_eq!(h.step(stopped(), &[]), vec![(0, LIVE)]);
    h.state.set_live_note(Some([64, 90]));
    assert_eq!(
        h.step(stopped(), &[]),
        vec![(0, OFF)],
        "the off first; the on found no room"
    );
    h.state.set_live_note(None);
    assert_eq!(h.step(stopped(), &[]), vec![]);
    assert!(h.state.held().is_empty());
}
