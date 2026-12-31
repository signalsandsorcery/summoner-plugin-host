//! More chains than the child page has waiter slots (64). Only Windows has slots, and there only a live chain holds one:
//! a render's chains load beside any number of live ones, and a live chain past the last slot is told down at once
//! and loads when a slot is free. macOS and Linux load them all.
//!
//! Mutations (`--cfg` on summoner), each failing `a_render_loads_beside_full_live_chains_and_a_waiting_chain_comes_after`:
//! `mutant_render_holds_a_slot`, `mutant_refusal_untold`, `mutant_waiting_never_loads`, `mutant_own_bell_unasked`.
//!
//! For an application that rings them, a host program of protocol 4.4 takes chains that wait on their own bell: past the 64 slots every live chain loads, is
//! rung with its group and heard. Mutations: `mutant_no_own_bell` and `mutant_own_bell_not_rung` (summoner-rt) fail
//! `chains_past_the_slots_wait_on_their_own_bell_and_are_heard`, `mutant_own_bell_pinged_at_the_hub` fails
//! `a_chain_on_its_own_bell_answers_the_hang_check`.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

use runecraft_contracts::digest::NoStateHash;
use summoner::supervisor::{Bridge, ChainSpec, Command, Config, DownReason, Event};
use summoner_proto::{codec::Role, layout::Geometry};
#[cfg(windows)]
use summoner_rt::rt::{AudioCounters, ChainLink, ChainState, Tempo, Visit, ring_group_with};

/// This executable is the child too, when it is started with this word.
const CHILD: &str = "--fake-child";

fn main() {
    if std::env::args_os().any(|a| a == CHILD) {
        summoner_testkit::fake_host::main();
        return;
    }
    a_render_loads_beside_full_live_chains_and_a_waiting_chain_comes_after();
    #[cfg(windows)]
    {
        chains_past_the_slots_wait_on_their_own_bell_and_are_heard();
        a_chain_on_its_own_bell_answers_the_hang_check();
    }
}

const T: Duration = Duration::from_secs(20);
const PLUGIN: &str = r#"{"format":"fake","fake":{"name":"p","gain":"0.5"}}"#;
const LIVE: u64 = 70;
const RENDER: u64 = 40;

fn start_with(set: impl FnOnce(&mut Config)) -> (Bridge, Receiver<Event>) {
    let program = std::env::current_exe().expect("test executable");
    let mut cfg = Config::new(program, 48_000.0, Arc::new(NoStateHash));
    cfg.args.push(CHILD.into());
    set(&mut cfg);
    let (tx, rx) = sync_channel(4096);
    let bridge = Bridge::start(cfg, tx).expect("start the supervisor");
    (bridge, rx)
}

/// Every key of `keys` ready or told down: the ready ones, and the ones refused for want of a slot.
fn settle_all(
    events: &Receiver<Event>,
    keys: impl Iterator<Item = u64>,
) -> (BTreeSet<u64>, BTreeSet<u64>) {
    let mut open: BTreeSet<u64> = keys.collect();
    let (mut ready, mut refused) = (BTreeSet::new(), BTreeSet::new());
    let until = Instant::now() + T;
    while !open.is_empty() {
        let left = until.saturating_duration_since(Instant::now());
        match events.recv_timeout(left) {
            Ok(Event::ChainReady { key, .. }) if open.remove(&key) => {
                ready.insert(key);
            }
            Ok(Event::ChainDown { key, reason }) if open.remove(&key) => {
                assert_eq!(reason, DownReason::TooManyChains, "chain {key}");
                refused.insert(key);
            }
            Ok(_) => {}
            Err(_) => panic!("neither ready nor told down: {open:?}"),
        }
    }
    (ready, refused)
}

fn a_render_loads_beside_full_live_chains_and_a_waiting_chain_comes_after() {
    // The host program would take them, but this application does not say that it rings them.
    let (bridge, events) = start_with(|c| c.request_param_edit_receipts = true);
    let send = |c| bridge.send(c).map_err(|_| "busy").unwrap();
    let load = |key: u64, role: Role| {
        let plugin = Some(serde_json::from_str(PLUGIN).unwrap());
        let spec = ChainSpec::new(Geometry::stereo(64), role, vec![plugin]);
        let states = vec![];
        send(Command::Load { key, spec, states });
    };
    (0..LIVE).for_each(|k| load(k, Role::Live));
    let (ready, refused) = settle_all(&events, 0..LIVE);
    let waiting = if cfg!(windows) { LIVE - 64 } else { 0 };
    assert_eq!(refused.len() as u64, waiting, "{refused:?}");
    assert_eq!(ready.len() as u64, LIVE - waiting);

    (1000..1000 + RENDER).for_each(|k| load(k, Role::Render));
    let (ready, refused) = settle_all(&events, 1000..1000 + RENDER);
    assert_eq!((ready.len() as u64, refused.len()), (RENDER, 0));

    // Ten live chains go (the scene before): the waiting ones load with nothing asked.
    for key in 0..10 {
        send(Command::Unload { key });
    }
    let (ready, refused) = settle_all(&events, LIVE - waiting..LIVE);
    assert_eq!((ready.len() as u64, refused.len()), (waiting, 0));
}

/// `n` live chains of a child that takes own bells, all ready, in key order.
#[cfg(windows)]
fn live_links(bridge: &Bridge, events: &Receiver<Event>, n: u64) -> Vec<Arc<ChainLink>> {
    for key in 0..n {
        let plugin = Some(serde_json::from_str(PLUGIN).unwrap());
        let spec = ChainSpec::new(Geometry::stereo(64), Role::Live, vec![plugin]);
        let states = vec![];
        let load = Command::Load { key, spec, states };
        bridge.send(load).map_err(|_| "busy").unwrap();
    }
    let mut links = std::collections::BTreeMap::new();
    let until = Instant::now() + T;
    while (links.len() as u64) < n {
        match events.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Event::ChainReady { key, link, .. }) => {
                links.insert(key, link);
            }
            Ok(Event::ChainDown { key, reason }) => panic!("chain {key} is down: {reason:?}"),
            Ok(_) => {}
            Err(_) => panic!("{} of {n} chains are ready", links.len()),
        }
    }
    links.into_values().collect()
}

#[cfg(windows)]
fn visit(link: &ChainLink, st: &mut ChainState, block: u64, c: &AudioCounters) -> f32 {
    let v = Visit {
        block,
        offset: 0,
        len: 64,
        total: 64,
        pos: block * 64,
        block_pos: block * 64,
        loop_frames: 0,
        loop_start: 0,
        sample_rate: 48_000.0,
        tempo: Tempo::default(),
        playing: true,
        release: false,
    };
    let (mut l, mut r) = ([0.8f32; 64], [0.8f32; 64]);
    st.visit(link, &v, [&mut l, &mut r], &[], &[], c);
    l[63]
}

/// The bell alone wakes them here: a block's reply is waited for far shorter than the thread's own 250 ms look.
#[cfg(windows)]
fn chains_past_the_slots_wait_on_their_own_bell_and_are_heard() {
    use std::sync::atomic::Ordering::{Acquire, Relaxed};
    let (bridge, events) = start_with(|c| {
        c.request_param_edit_receipts = true;
        c.rings_own_bells = true;
    });
    let mut links = live_links(&bridge, &events, LIVE);
    let own = |links: &[Arc<ChainLink>]| links.iter().filter(|l| l.own_bell).count();
    assert_eq!(own(&links), LIVE as usize - 64);

    let counters = AudioCounters::default();
    let mut states: Vec<ChainState> = links
        .iter()
        .map(|l| ChainState::new(l.region.instance_id(), 1, 0, 64, 144))
        .collect();
    let mut late = 0;
    let mut heard = vec![0.0f32; links.len()];
    for block in 1..=60 {
        for (i, l) in links.iter().enumerate() {
            heard[i] = visit(l, &mut states[i], block, &counters);
        }
        let bells: Vec<_> = links.iter().filter(|l| l.own_bell).cloned().collect();
        ring_group_with(&links[0].page, 0, block, &bells, &counters);
        let until = Instant::now() + Duration::from_millis(60);
        while links
            .iter()
            .any(|l| l.region.ack().load(Acquire) < l.region.seq().load(Acquire))
        {
            if Instant::now() > until {
                late += 1;
                break;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
    }
    // The plugin halves what it gets.
    let quiet: Vec<_> = (0..links.len())
        .filter(|i| (heard[*i] - 0.4).abs() > 0.01)
        .collect();
    assert!(
        late < 6 && quiet.is_empty(),
        "{late} late blocks, chains not heard: {quiet:?}"
    );
    assert_eq!(counters.doorbell_errors.load(Relaxed), 0);

    // A place that comes free moves nobody: no chain is loaded again.
    for key in 0..10 {
        bridge
            .send(Command::Unload { key })
            .map_err(|_| "busy")
            .unwrap();
    }
    let until = Instant::now() + Duration::from_millis(400);
    while let Ok(e) = events.recv_timeout(until.saturating_duration_since(Instant::now())) {
        assert!(
            !matches!(e, Event::ChainReady { .. } | Event::ChainDown { .. }),
            "{e:?}"
        );
    }
    links.drain(..10);
    assert_eq!(own(&links), LIVE as usize - 64);
}

/// A block nobody rang for: the hang check asks at the bell the chain waits on, and hears the answer in time.
#[cfg(windows)]
fn a_chain_on_its_own_bell_answers_the_hang_check() {
    let (bridge, events) = start_with(|c| {
        c.request_param_edit_receipts = true;
        c.rings_own_bells = true;
        c.wedge_suspect = Duration::from_millis(20);
        c.wedge_verdict = Duration::from_millis(60);
        // Only the bell wakes them: a chain's own look every 250 ms would answer for a ping that went elsewhere.
        c.args.push("--bell-only".into());
    });
    let links = live_links(&bridge, &events, LIVE);
    let counters = AudioCounters::default();
    for l in links.iter().filter(|l| l.own_bell) {
        let mut st = ChainState::new(l.region.instance_id(), 1, 0, 64, 144);
        for block in 1..=3 {
            visit(l, &mut st, block, &counters);
            let until = Instant::now() + Duration::from_millis(400);
            while let Ok(e) = events.recv_timeout(until.saturating_duration_since(Instant::now())) {
                assert!(!matches!(e, Event::ChainDown { .. }), "{e:?}");
            }
        }
    }
}
