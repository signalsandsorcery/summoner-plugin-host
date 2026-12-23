//! When a host program that died comes back: at once after the first death, later after the next ones, and never after
//! the third attempt.
#![forbid(unsafe_code)]

mod common;

use common::*;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};
use summoner::supervisor::{Bridge, ChildState, Command, Config, Event};

fn config(name: &str) -> (Config, std::path::PathBuf) {
    let dir = scratch(name);
    let home = dir.join("home");
    std::fs::create_dir_all(home.join("Library/Logs")).unwrap();
    let mut cfg = Config::new(child_bin(), SR, state_hasher());
    for (k, v) in cfg.env.iter_mut() {
        if k == "HOME" || k == "CFFIXED_USER_HOME" {
            *v = home.clone().into();
        }
    }
    (cfg, dir)
}

/// The next host program's pid.
fn up(rx: &Receiver<Event>, seen: &mut Vec<Event>) -> u32 {
    match wait_for(rx, seen, |e| matches!(e, Event::ChildUp { .. })) {
        Event::ChildUp { pid, .. } => pid,
        e => panic!("{e:?}"),
    }
}

/// Until `f`, in real time.
fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "{what}: not in 10 s");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// On the real clock, the first new host program is started within a second of the death. Measured to its start, not to
/// its hello, which a loaded machine delays.
#[test]
fn the_first_respawn_comes_at_once() {
    let (cfg, dir) = config("respawn-first");
    let (bridge, rx) = start(cfg);
    let c = bridge.counters().clone();
    let pid = c.child_pid();
    assert!(sigkill(pid));
    until("the death", || c.attempts() == 1);
    let died = Instant::now();
    until("the start", || c.child_state() != ChildState::Backoff);
    let waited = died.elapsed();
    assert!(waited < Duration::from_secs(1), "{waited:?}");
    assert_ne!(up(&rx, &mut Vec::new()), pid);
    bridge.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

/// 100 ms, 4 s and 8 s, each measured from its death on the manual clock, and a fourth death ends it.
#[test]
fn three_attempts_wait_longer_each_time_then_it_gives_up() {
    let (mut cfg, dir) = config("respawn-three");
    let clock = summoner::clock::ManualClock::new();
    cfg.clock = clock.clone();
    let (tx, rx) = sync_channel(4096);
    let bridge = Bridge::start(cfg, tx).expect("the supervisor starts");
    let c = bridge.counters().clone();
    let mut seen = Vec::new();
    let advance = |d: Duration| {
        clock.advance(d);
        let (tx, rx) = sync_channel(1);
        bridge
            .send(Command::Barrier(tx))
            .map_err(|_| "busy")
            .unwrap();
        rx.recv_timeout(Duration::from_secs(10)).expect("barrier");
    };
    let mut pid = up(&rx, &mut seen);
    for (n, wait) in [(1, 100), (2, 4_000), (3, 8_000)] {
        assert!(sigkill(pid));
        until("the death", || c.attempts() == n);
        advance(Duration::from_millis(wait - 1));
        assert_eq!(c.child_state(), ChildState::Backoff, "attempt {n} is early");
        advance(Duration::from_millis(1));
        pid = up(&rx, &mut seen);
    }
    assert!(
        !seen.iter().any(|e| matches!(e, Event::Exhausted)),
        "{seen:?}"
    );
    assert!(sigkill(pid));
    wait_for(&rx, &mut seen, |e| matches!(e, Event::Exhausted));
    advance(Duration::from_secs(30));
    assert_eq!(c.child_state(), ChildState::Exhausted);
    bridge.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}
