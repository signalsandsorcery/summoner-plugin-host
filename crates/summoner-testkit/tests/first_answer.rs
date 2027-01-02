//! A host program that never gives its first answer is ended at [`HELLO_DEADLINE`], not before, and blames no plugin.
fn main() {
    use std::sync::Arc;
    use std::sync::mpsc::sync_channel;
    use std::time::{Duration, Instant};

    use runecraft_contracts::digest::NoStateHash;
    use summoner::clock::ManualClock;
    use summoner::supervisor::{
        Bridge, ChainSpec, Command, Config, DownReason, Event, HELLO_DEADLINE,
    };
    use summoner_proto::{codec::Role, layout::Geometry};

    const TIMEOUT: Duration = Duration::from_secs(5);

    // The same executable runs as the fake child when spawned with this flag.
    if std::env::args_os().any(|a| a == "--fake-child") {
        summoner_testkit::fake_host::main();
        return;
    }
    let limit = Duration::from_secs(if cfg!(windows) { 5 } else { 2 });
    assert_eq!(HELLO_DEADLINE, limit);

    let clock = ManualClock::new();
    let mut config = Config::new(
        std::env::current_exe().expect("test executable"),
        48_000.0,
        Arc::new(NoStateHash),
    );
    config.args.push("--fake-child".into());
    config.args.push("--hang-at-hello".into());
    config.clock = clock.clone();
    let (event_tx, events) = sync_channel(config.event_bound);
    let bridge = Bridge::start(config, event_tx).expect("start supervisor");
    bridge
        .send(Command::Load {
            key: 1,
            spec: ChainSpec::new(Geometry::stereo(64), Role::Live, vec![None]),
            states: Vec::new(),
        })
        .expect("load live chain");
    let settle = || {
        let (tx, rx) = sync_channel(1);
        bridge.send(Command::Barrier(tx)).expect("send barrier");
        rx.recv_timeout(TIMEOUT).expect("the supervisor turns");
    };
    settle();
    clock.advance(limit - Duration::from_millis(100));
    settle();
    assert_eq!(bridge.counters().child_deaths(), 0, "not before the limit");

    clock.advance(Duration::from_millis(400)); // past it, and past the tick that looks
    let end = Instant::now() + TIMEOUT;
    let reason = loop {
        match events
            .recv_timeout(end.saturating_duration_since(Instant::now()))
            .expect("the chain goes down")
        {
            Event::ChainDown { key: 1, reason, .. } => break reason,
            Event::Quarantined { .. } => panic!("no plugin is to blame"),
            _ => {}
        }
    };
    assert_eq!(reason, DownReason::Protocol);
    bridge.shutdown();
}
