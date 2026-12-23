//! A mismatched host/child pair through the summoner supervisor: a child that exits 6 (`EXIT_PAIR_MISMATCH`: its
//! `hello` carried more descriptors than it takes, `reader_edges` shows the real child doing so) before its `hello` is
//! verified is the pairing's fault. One loud error, every chain down as `PairMismatch` (`incompatible` on the wire),
//! the exhausted state at once, no attempt counted, no respawn however far the clock moves, no slot blamed; counted
//! with the incompatible children. `plugin.restartHost` respawns exactly once (the same pair fails the same way).
//! Mutation `--cfg mutant_pair_mismatch_respawns` (an ordinary death: the backoff armed) fails it.
//!
//! Every terminal end says why: `Event::Terminal {reason}` comes just before `Exhausted`, the pair mismatch's own
//! reason here, and the last death's (`Crash`) when a child that keeps dying uses up the attempts. Mutation
//! `--cfg mutant_terminal_unannounced` (`Exhausted` alone) fails both.
//!
//! The stand-in child is a two-line shell script on unix; on Windows it is this test binary itself, whose
//! [`stand_in_child`] is all it runs ([`dying_child`]).
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]
mod common;

use common::*;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};
use summoner::supervisor::{Bridge, ChildState, Command, Config, DownReason, Event};

/// What the Windows stand-in child reads: `connect` or `stay-away`, then its exit code.
#[cfg(windows)]
const STAND_IN: &str = "SUMMONER_TEST_STAND_IN";

/// Not a test of its own: the Windows stand-in child (see [`dying_child`]). Without its variable it does nothing.
#[test]
fn stand_in_child() {
    #[cfg(windows)]
    if let Ok(what) = std::env::var(STAND_IN) {
        let (how, code) = what.split_once(' ').unwrap();
        let code = code.parse().unwrap();
        if how == "connect" {
            let pipe = std::env::args()
                .find(|a| a.starts_with(r"\\.\pipe\"))
                .unwrap();
            let _held = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(pipe)
                .unwrap();
            std::thread::sleep(Duration::from_millis(300));
            std::process::exit(code);
        }
        std::process::exit(code);
    }
}

/// A supervisor's configuration whose child ends with `code` before its `hello` is answered. With `reads_late` it holds
/// the channel 300 ms first, so our hello is written and left unread; without, it ends at once and, on Windows, before
/// it ever connects.
fn dying_child(dir: &std::path::Path, code: i32, reads_late: bool) -> Config {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let child = dir.join("dying-child");
        let wait = if reads_late { "sleep 0.3\n" } else { "" };
        std::fs::write(&child, format!("#!/bin/sh\n{wait}exit {code}\n")).unwrap();
        std::fs::set_permissions(&child, std::fs::Permissions::from_mode(0o755)).unwrap();
        Config::new(child, SR, state_hasher())
    }
    #[cfg(windows)]
    {
        let _ = dir;
        let mut cfg = Config::new(std::env::current_exe().unwrap(), SR, state_hasher());
        cfg.args = ["stand_in_child", "--exact", "--nocapture"]
            .map(Into::into)
            .to_vec();
        let how = if reads_late { "connect" } else { "stay-away" };
        cfg.env
            .push((STAND_IN.into(), format!("{how} {code}").into()));
        cfg
    }
}

fn until_exhausted(rx: &Receiver<Event>) -> Vec<Event> {
    let mut seen = Vec::new();
    // Windows: a child that ends before it connects is known once the connection's own 10 s are over.
    let until = Instant::now() + Duration::from_secs(if cfg!(windows) { 20 } else { 10 });
    while Instant::now() < until {
        if let Ok(e) = rx.recv_timeout(Duration::from_millis(100)) {
            let done = matches!(e, Event::Exhausted);
            seen.push(e);
            if done {
                return seen;
            }
        }
    }
    panic!("not exhausted in 10 s: {seen:?}");
}

fn barrier_after(bridge: &Bridge, clock: &summoner::clock::ManualClock) {
    for _ in 0..4 {
        clock.advance(Duration::from_secs(10));
        let (btx, brx) = sync_channel(1);
        bridge
            .send(Command::Barrier(btx))
            .map_err(|_| "busy")
            .unwrap();
        brx.recv_timeout(Duration::from_secs(10)).unwrap();
    }
}

#[test]
fn a_pair_mismatch_exit_before_hello_is_terminal_and_unblamed() {
    let dir = scratch("pair-mismatch");
    // It waits before it exits, so our hello is written and left unread: on Linux the stream then ends in a reset,
    // not an EOF (mutation `mutant_reset_before_hello_is_crash` fails this there).
    let mut cfg = dying_child(&dir, 6, true);
    let clock = summoner::clock::ManualClock::new();
    cfg.clock = clock.clone();
    let (tx, rx) = sync_channel(4096);
    let bridge = Bridge::start(cfg, tx).expect("the supervisor starts");
    let c = bridge.counters().clone();
    bridge
        .send(Command::Load {
            key: 5,
            spec: spec(&[r#"{"format":"fake","fake":{"name":"g"}}"#]),
            states: vec![],
        })
        .map_err(|_| "busy")
        .unwrap();
    let seen = until_exhausted(&rx);
    assert!(
        seen.iter().any(|e| matches!(
            e,
            Event::ChainDown {
                key: 5,
                reason: DownReason::PairMismatch
            }
        )),
        "{seen:?}"
    );
    assert_eq!(DownReason::PairMismatch.wire_word(), "incompatible");
    assert_terminal_before_exhausted(&seen, DownReason::PairMismatch);
    assert!(!seen.iter().any(|e| matches!(e, Event::ChildUp { .. })));
    assert!(!seen.iter().any(|e| matches!(e, Event::Quarantined { .. })));
    assert_eq!(c.child_incompatible(), 1);
    assert_eq!(c.attempts(), 0, "no attempt counted");
    assert_eq!(c.child_state(), ChildState::Exhausted);
    barrier_after(&bridge, &clock);
    assert_eq!(c.child_respawns(), 0, "however far the clock moves");
    // plugin.restartHost: one respawn, the same exit, exhausted again; never a loop.
    bridge
        .send(Command::RestartHost)
        .map_err(|_| "busy")
        .unwrap();
    until_exhausted(&rx);
    assert_eq!(c.child_incompatible(), 2);
    barrier_after(&bridge, &clock);
    assert_eq!(c.child_incompatible(), 2, "no loop");
    bridge.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// How many child exits `seen` holds.
fn exits(seen: &[Event]) -> usize {
    seen.iter()
        .filter(|e| matches!(e, Event::ChildExited { .. }))
        .count()
}

/// `Event::Terminal {reason: want}` is the event just before the last `Exhausted`.
fn assert_terminal_before_exhausted(seen: &[Event], want: DownReason) {
    let at = seen
        .iter()
        .rposition(|e| matches!(e, Event::Exhausted))
        .expect("exhausted");
    assert!(
        at > 0 && matches!(&seen[at - 1], Event::Terminal { reason } if *reason == want),
        "Terminal {{{want:?}}} just before Exhausted: {seen:?}"
    );
}

/// A child that dies before every hello (exit 1: an ordinary death) is respawned until the attempts are used up;
/// the end is terminal with the last death's reason, `Crash`.
#[test]
fn a_crash_loop_ends_terminal_with_the_last_deaths_reason() {
    let dir = scratch("crash-loop");
    // Windows: connected first, or no exit of a child would be seen at all (it would be a spawn that failed).
    let mut cfg = dying_child(&dir, 1, cfg!(windows));
    let clock = summoner::clock::ManualClock::new();
    cfg.clock = clock.clone();
    let (tx, rx) = sync_channel(4096);
    let bridge = Bridge::start(cfg, tx).expect("the supervisor starts");
    let c = bridge.counters().clone();
    let mut seen = Vec::new();
    let until = Instant::now() + Duration::from_secs(20);
    let exhausted = |seen: &[Event]| seen.iter().any(|e| matches!(e, Event::Exhausted));
    // One child is alive per clock move: the first from the start, then one per move past its backoff (none spawns
    // while the backoff waits on the manual clock). So the exits to wait for are the moves made, plus one.
    let mut moves = 0;
    while !exhausted(&seen) {
        assert!(Instant::now() < until, "not exhausted in 20 s: {seen:?}");
        // That child's own exit first, in real time: a clock moved while the shell is still starting would pass its
        // hello deadline (a deadline kill, `Protocol`), not the crash under test. Then past every backoff.
        while exits(&seen) <= moves && !exhausted(&seen) {
            assert!(Instant::now() < until, "no child exit in 20 s: {seen:?}");
            if let Ok(e) = rx.recv_timeout(Duration::from_millis(50)) {
                seen.push(e);
            }
        }
        if exhausted(&seen) {
            break;
        }
        clock.advance(Duration::from_secs(60));
        moves += 1;
        let (btx, brx) = sync_channel(1);
        bridge
            .send(Command::Barrier(btx))
            .map_err(|_| "busy")
            .unwrap();
        brx.recv_timeout(Duration::from_secs(10)).unwrap();
        while let Ok(e) = rx.recv_timeout(Duration::from_millis(50)) {
            seen.push(e);
        }
    }
    assert_terminal_before_exhausted(&seen, DownReason::Crash);
    assert_eq!(c.child_state(), ChildState::Exhausted);
    assert!(
        c.child_respawns() >= 1,
        "it was respawned before it gave up"
    );
    bridge.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// N4 the same way: a child that exits 2 (a usage error) after our hello was written and left unread (on Linux its
/// stream ends in a reset, not an EOF) is the host application's usage error, terminal and unblamed, never a crash.
/// Mutation `mutant_reset_before_hello_is_crash` fails it on Linux.
#[test]
fn a_usage_exit_with_the_hello_unread_is_terminal_not_a_crash() {
    let dir = scratch("usage-unread");
    a_usage_exit_is_terminal(dying_child(&dir, 2, true));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The host program itself, given an option it does not know: it exits 2 before it reads a byte, on Windows before it
/// connects to the channel. The same end. Mutation `mutant_unconnected_usage_is_crash` fails it on Windows.
#[test]
fn an_option_the_host_refuses_is_terminal_not_a_crash() {
    let mut cfg = Config::new(child_bin(), SR, state_hasher());
    cfg.args = vec!["--no-such-option".into()];
    a_usage_exit_is_terminal(cfg);
}

fn a_usage_exit_is_terminal(mut cfg: Config) {
    let clock = summoner::clock::ManualClock::new();
    cfg.clock = clock.clone();
    let (tx, rx) = sync_channel(4096);
    let bridge = Bridge::start(cfg, tx).expect("the supervisor starts");
    let c = bridge.counters().clone();
    bridge
        .send(Command::Load {
            key: 6,
            spec: spec(&[r#"{"format":"fake","fake":{"name":"g"}}"#]),
            states: vec![],
        })
        .map_err(|_| "busy")
        .unwrap();
    let ended = |rx: &Receiver<Event>| {
        let seen = until_exhausted(rx);
        assert_terminal_before_exhausted(&seen, DownReason::Usage);
        assert!(!seen.iter().any(|e| matches!(e, Event::Quarantined { .. })));
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Event::ChildExited { status, .. }) => assert_eq!(status, "Exited(2)"),
            e => panic!("the exit itself, told last: {e:?}"),
        }
        seen
    };
    ended(&rx);
    assert_eq!(c.child_usage_exits(), 1);
    assert_eq!(c.attempts(), 0, "no attempt counted");
    assert_eq!(c.child_state(), ChildState::Exhausted);
    barrier_after(&bridge, &clock);
    assert_eq!(c.child_respawns(), 0, "however far the clock moves");
    // One restart by hand, the chain known by now: the same end, and the chain is told.
    bridge
        .send(Command::RestartHost)
        .map_err(|_| "busy")
        .unwrap();
    let seen = ended(&rx);
    assert!(
        seen.iter().any(|e| matches!(
            e,
            Event::ChainDown {
                key: 6,
                reason: DownReason::Usage
            }
        )),
        "{seen:?}"
    );
    assert_eq!(c.child_usage_exits(), 2);
    bridge.shutdown();
}
