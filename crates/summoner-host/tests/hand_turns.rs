//! A hand in a plugin's window, end to end through the supervisor and this child, with the lab's editor fixture
//! (`Summoner Lab Editor`): each turn of a control, from the press to the release, is told once to the application, with
//! the generation at which a state read holds it, so that the application can make each turn an undo step of its own.
//!
//! The press is a real mouse message posted to the window (`--test-click`); that the button stays down is told by
//! `--test-hold`, because no test moves the mouse of whoever runs it.
#![cfg(any(target_os = "macos", windows))]
#![forbid(unsafe_code)]

mod common;

use common::*;
use std::sync::Arc;
use std::time::{Duration, Instant};
use summoner::supervisor::{Command, Event};

const KEY: u64 = 43;

/// The words of a hand told until `span` has passed: (ended, held) each. `valued`: whether the plugin tells values.
fn hands(rig: &mut Rig, span: Duration, valued: bool) -> Vec<(u64, bool)> {
    let end = Instant::now() + span;
    let mut out = Vec::new();
    while Instant::now() < end {
        // The supervisor's clock is the test's: it asks for the turns by it.
        rig.clock.advance(Duration::from_millis(50));
        if let Ok(Event::HandTurns { slots }) = rig.rx.recv_timeout(Duration::from_millis(50)) {
            out.extend(slots.iter().map(|s| (s.ended, s.held)));
            for s in slots.iter().filter(|s| s.ended > 0) {
                assert_eq!(s.valued, valued, "{s:?}");
            }
        }
    }
    out
}

fn hand_rig(name: &str, extra: &[&str]) -> (Rig, Arc<summoner_rt::rt::ChainLink>) {
    let mut rig = Rig::start_with_receipts(name, extra.iter().map(Into::into).collect());
    let xml = vst3_ref(
        &lab_plugins::at("vst3/summoner-lab-editor.vst3"),
        &lab_cid(1, 0x50, 0x45),
        "Summoner Lab Editor",
    );
    rig.send(Command::Load {
        key: KEY,
        spec: spec(&[&xml]),
        states: vec![],
    });
    match rig.wait(|e| {
        matches!(
            e,
            Event::ChainReady { key: KEY, .. } | Event::ChainDown { key: KEY, .. }
        )
    }) {
        Event::ChainReady { slots, link, .. } => {
            assert!(slots[0].ok, "not hosted: {slots:?}");
            (rig, link)
        }
        e => panic!("the chain did not load: {e:?}"),
    }
}

fn open_window(rig: &mut Rig) {
    rig.send(Command::EditorOpen {
        key: KEY,
        slot: 0,
        guard_reset: false,
    });
}

fn read(rig: &mut Rig) -> Vec<u8> {
    rig.send(Command::GetState { key: KEY, slot: 0 });
    match rig.wait(|e| matches!(e, Event::StateRead { key: KEY, .. })) {
        Event::StateRead { blob, .. } => blob.to_vec(),
        _ => unreachable!(),
    }
}

/// A press in the window's content, held, is one turn from the press to the release. The fixture's view told no value, so
/// the turn is told once more, half a second later. A click on the title bar is none.
#[test]
fn a_press_in_the_window_is_one_turn() {
    if lab_plugins::absent("a_press_in_the_window_is_one_turn") {
        return;
    }
    let (mut rig, _link) = hand_rig("hand-press", &["--test-click", "300", "--test-hold", "900"]);
    open_window(&mut rig);
    // The end and its second telling are one word when the supervisor looks later than both, as on a busy machine.
    let told = hands(&mut rig, Duration::from_millis(3_000), false);
    assert_eq!(told[0], (0, true), "{told:?}");
    assert!(told[1..].iter().all(|(_, held)| !held), "{told:?}");
    assert_eq!(told[1..].iter().map(|(ended, _)| ended).sum::<u64>(), 2);
    drop(rig);
    let (mut rig, _link) = hand_rig(
        "hand-title",
        &["--test-click", "300", "--test-click-title-bar"],
    );
    open_window(&mut rig);
    assert_eq!(hands(&mut rig, Duration::from_millis(1_500), false), []);
}

/// The window closed while the mouse is down: the turn is over with it. Mutation: `mutant_close_keeps_turn`.
#[test]
fn a_window_closed_while_the_mouse_is_down_ends_the_turn() {
    if lab_plugins::absent("a_window_closed_while_the_mouse_is_down_ends_the_turn") {
        return;
    }
    let (mut rig, _link) = hand_rig(
        "hand-close",
        &["--test-click", "300", "--test-hold", "60000"],
    );
    open_window(&mut rig);
    assert_eq!(
        hands(&mut rig, Duration::from_millis(1_200), false),
        [(0, true)]
    );
    rig.send(Command::EditorClose {
        key: KEY,
        slot: Some(0),
    });
    assert_eq!(
        hands(&mut rig, Duration::from_millis(1_000), false),
        [(1, false)]
    );
}

/// The fixture's own knob: a press and a release in it are one turn, told once, and the state read after it holds the value,
/// though nothing plays and no block ever comes.
fn turned_knob(name: &str, knob: &str) {
    let (mut rig, _link) = hand_rig(name, &["--test-click", "300", "--test-hold", "900"]);
    rig.send(Command::SetState {
        key: KEY,
        state: vst3_state(0, 1, knob.as_bytes()),
    });
    let before = read(&mut rig);
    open_window(&mut rig);
    assert_eq!(
        hands(&mut rig, Duration::from_millis(3_000), true),
        [(0, true), (1, false)]
    );
    let after = read(&mut rig);
    let part = |b: &[u8]| b[..b.windows(4).rposition(|w| w == b"SASC").unwrap()].to_vec();
    assert_ne!(part(&before), part(&after), "the processor's own part");
}

#[test]
fn a_turned_knob_is_one_turn_and_the_read_after_it_has_the_value() {
    if lab_plugins::absent("a_turned_knob_is_one_turn_and_the_read_after_it_has_the_value") {
        return;
    }
    turned_knob("hand-knob", "UIKNOB");
}

/// A knob that follows the mouse in a message loop of its own, as many plugins do on Windows: the host's loop never sees
/// the release, and the turn is one all the same.
#[cfg(windows)]
#[test]
fn a_knob_with_a_mouse_loop_of_its_own_is_one_turn_too() {
    if lab_plugins::absent("a_knob_with_a_mouse_loop_of_its_own_is_one_turn_too") {
        return;
    }
    turned_knob("hand-loop", "UIKNOBLOOP");
}
