//! A save burst whose child never tells which slots moved is counted: its `stale` list is then no proof that the other
//! slots are as they were.
fn main() {
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, sync_channel};
    use std::time::{Duration, Instant};

    use runecraft_contracts::digest::NoStateHash;
    use summoner::clock::ManualClock;
    use summoner::supervisor::{BURST_BUDGET, Bridge, ChainSpec, Command, Config, Event};
    use summoner_proto::{codec::Role, layout::Geometry};

    const KEY: u64 = 1;
    const TIMEOUT: Duration = Duration::from_secs(5);

    // The same executable runs as the fake child when spawned with this flag.
    if std::env::args_os().any(|a| a == "--fake-child") {
        summoner_testkit::fake_host::main();
        return;
    }
    // Windows has no signal that holds a process.
    if !cfg!(unix) {
        return;
    }

    fn event(events: &Receiver<Event>, matches: impl Fn(&Event) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !matches(
            &events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("expected event before the wall-clock failure bound"),
        ) {}
    }

    let clock = ManualClock::new();
    let mut config = Config::new(
        std::env::current_exe().expect("test executable"),
        48_000.0,
        Arc::new(NoStateHash),
    );
    config.args.push("--fake-child".into());
    config.clock = clock.clone();
    let (event_tx, events) = sync_channel(config.event_bound);
    let bridge = Bridge::start(config, event_tx).expect("start supervisor");
    bridge
        .send(Command::Load {
            key: KEY,
            spec: ChainSpec::new(Geometry::stereo(64), Role::Live, vec![None]),
            states: Vec::new(),
        })
        .expect("load live chain");
    event(&events, |e| matches!(e, Event::ChainReady { key: KEY, .. }));

    bridge
        .send(Command::save_burst(1, Vec::new()))
        .expect("a burst");
    event(&events, |e| matches!(e, Event::Burst { token: 1, .. }));
    assert_eq!(bridge.counters().state_polls_unanswered(), 0, "answered");

    let signal = |name: &str| {
        let done = std::process::Command::new("kill")
            .args([name, &bridge.counters().child_pid().to_string()])
            .status();
        assert!(done.expect("kill runs").success());
    };
    signal("-STOP");
    bridge
        .send(Command::save_burst(2, Vec::new()))
        .expect("a burst nobody answers");
    let (tx, rx) = sync_channel(1);
    bridge.send(Command::Barrier(tx)).expect("send barrier");
    rx.recv_timeout(TIMEOUT).expect("the burst has begun");
    clock.advance(BURST_BUDGET + Duration::from_millis(1));
    event(&events, |e| matches!(e, Event::Burst { token: 2, .. }));
    signal("-CONT");
    assert_eq!(bridge.counters().state_polls_unanswered(), 1, "never told");
    bridge.shutdown();
}
