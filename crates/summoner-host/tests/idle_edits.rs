//! A knob turned in a plugin's window, or a value the application set, while the song plays nothing: no block comes that would take it to the plugin's
//! processor, and the state read for a save must hold it all the same. The lab instrument's own edits stand for the
//! window's (`EDIT=<id>:<millionths>`, performEdit from its controller).
#![forbid(unsafe_code)]

mod common;

use common::drive::{Bridged, Drive};
use common::*;
use std::sync::Arc;
use std::time::{Duration, Instant};
use summoner::supervisor::{Command, Event};
use summoner_rt::rt::{ChainLink, MidiEvent};

const B: usize = null_harness::B;

/// The lab instrument whose controller edits.
fn load(rig: &mut Rig, key: u64) -> Arc<ChainLink> {
    let xml = vst3_ref(
        &lab_plugins::at("vst3/summoner-lab-ctxmidi.vst3"),
        &lab_cid(2, 0x50, 0x44),
        "Summoner Lab Context MIDI",
    );
    load_xml(rig, key, &xml)
}

fn load_xml(rig: &mut Rig, key: u64, xml: &str) -> Arc<ChainLink> {
    rig.send(Command::Load {
        key,
        spec: spec(&[xml]),
        states: vec![],
    });
    match rig.wait(|e| {
        matches!(e, Event::ChainReady { key: k, .. } | Event::ChainDown { key: k, .. } if *k == key)
    }) {
        Event::ChainReady { slots, link, .. } => {
            assert!(slots[0].ok, "not hosted: {slots:?}");
            link
        }
        e => panic!("the chain did not load: {e:?}"),
    }
}

/// Its first parameter turned to a half in the window.
fn turn(rig: &mut Rig, key: u64, generation: u64) {
    rig.send(Command::SetState {
        key,
        state: vst3_state(0, generation, b"EDIT=0:500000"),
    });
    rig.wait(|e| matches!(e, Event::StateApplied { key: k, .. } if *k == key));
}

fn instrument(link: &Arc<ChainLink>) -> Bridged {
    Bridged {
        fx: false,
        ..Bridged::fx(link)
    }
}

fn read(rig: &mut Rig, key: u64) -> Vec<u8> {
    rig.send(Command::GetState { key, slot: 0 });
    match rig.wait(|e| matches!(e, Event::StateRead { key: k, .. } if *k == key)) {
        Event::StateRead { blob, .. } => blob.to_vec(),
        _ => unreachable!(),
    }
}

/// The values the plugin's parameter list shows.
fn shown(rig: &mut Rig, key: u64) -> Vec<f32> {
    rig.send(Command::ParamList {
        key,
        slot: 0,
        offset: 0,
        count: 16,
    });
    match rig.wait(|e| matches!(e, Event::ParamList { key: k, .. } if *k == key)) {
        Event::ParamList { params, .. } => params.iter().map(|p| p.value).collect(),
        _ => unreachable!(),
    }
}

/// The silent blocks each chain's slot 0 took, from `--counters`, at the end.
fn idle_blocks(rig: Rig, counters: &std::path::Path, key: u64) -> u64 {
    drop(rig);
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let text = std::fs::read_to_string(counters).unwrap_or_default();
        let start = format!("chain {key} slot 0 idle_blocks ");
        if let Some(l) = text.lines().find_map(|l| l.strip_prefix(&start)) {
            return l.parse().unwrap();
        }
        assert!(Instant::now() < end, "no counters: {text}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn rig(name: &str) -> (Rig, std::path::PathBuf) {
    let counters = scratch(name).join("counters.txt");
    let args = vec!["--counters".into(), counters.clone().into()];
    (Rig::start_with(name, args), counters)
}

/// What the state is once a block has taken the turn: the measure for the tests below.
fn turned_by_a_block() -> Vec<u8> {
    let (mut rig, _) = rig("idle-edits-measure");
    let link = load(&mut rig, 1);
    let before = read(&mut rig, 1);
    turn(&mut rig, 1, 1);
    let mut eng = Drive::new(noise(4_800), vec![instrument(&link)], B);
    for _ in 0..8 {
        eng.block();
        std::thread::sleep(Duration::from_millis(2));
    }
    let after = read(&mut rig, 1);
    assert_ne!(before, after, "the turn is in the state");
    after
}

/// Never played, and parked as the chain of a scene that is not on: the read right after the turn holds it, with one silent
/// block, and a second read takes none. A new plugin given that state sounds with it. Mutation: `mutant_idle_edits_wait`.
#[test]
fn a_turn_in_a_silent_song_is_in_the_state_read_right_after_it() {
    if lab_plugins::absent("a_turn_in_a_silent_song_is_in_the_state_read_right_after_it") {
        return;
    }
    let want = turned_by_a_block();
    for park in [false, true] {
        let (mut rig, counters) = rig(if park {
            "idle-edits-parked"
        } else {
            "idle-edits-still"
        });
        let link = load(&mut rig, 1);
        if park {
            rig.send(Command::Park { key: 1 });
            rig.wait(|e| matches!(e, Event::Parked { key: 1 }));
        }
        turn(&mut rig, 1, 1);
        let asked = Instant::now();
        let got = read(&mut rig, 1);
        let took = asked.elapsed();
        assert_eq!(got, want, "parked {park}");
        assert_eq!(read(&mut rig, 1), want);
        println!("parked {park}: the read took {took:?}");
        // The engine's own counters know nothing of it: no block was asked for or answered.
        assert_eq!(
            link.region.ack().load(std::sync::atomic::Ordering::SeqCst),
            0
        );
        assert_eq!(idle_blocks(rig, &counters, 1), 1, "parked {park}");
    }
}

fn synth_xml() -> String {
    vst3_ref(
        &lab_plugins::at("vst3/summoner-lab-synth.vst3"),
        &lab_cid(2, 0x50, 0),
        "Summoner Lab Synth",
    )
}

/// The synth's gain (parameter 0) set by the application.
fn set(rig: &mut Rig, key: u64, value: f32) {
    static ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let request_id = ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    rig.send(Command::ParamSetCorrelated {
        key,
        slot: 0,
        plugin_id: 0,
        value,
        request_id,
    });
    rig.wait(|e| matches!(e, Event::ParamSetCorrelated { request_id: r, ok: true, .. } if *r == request_id));
}

/// The slot's generation as a state read tells it.
fn generation(rig: &mut Rig, key: u64) -> u64 {
    rig.send(Command::GetState { key, slot: 0 });
    match rig.wait(|e| matches!(e, Event::StateRead { key: k, .. } if *k == key)) {
        Event::StateRead { child_gen, .. } => child_gen,
        _ => unreachable!(),
    }
}

/// A hundred values the application sets on a plugin that plays nothing are in the state read after them, with one silent
/// block for all, and the state is not told as moved again once it was read. Mutations: `mutant_set_values_wait`,
/// `mutant_taken_told_late`.
#[test]
fn values_set_in_a_silent_song_are_in_the_state_read_right_after_them() {
    if lab_plugins::absent("values_set_in_a_silent_song_are_in_the_state_read_right_after_them") {
        return;
    }
    let want = {
        let (mut rig, _) = rig("set-values-measure");
        let link = load_xml(&mut rig, 1, &synth_xml());
        let before = read(&mut rig, 1);
        set(&mut rig, 1, 0.25);
        let mut eng = Drive::new(noise(4_800), vec![instrument(&link)], B);
        for _ in 0..8 {
            eng.block();
            std::thread::sleep(Duration::from_millis(2));
        }
        let after = read(&mut rig, 1);
        assert_ne!(before, after, "the value is in the state");
        after
    };
    for park in [false, true] {
        let (mut rig, counters) = rig(&format!("set-values-parked-{park}"));
        let link = load_xml(&mut rig, 1, &synth_xml());
        if park {
            rig.send(Command::Park { key: 1 });
            rig.wait(|e| matches!(e, Event::Parked { key: 1 }));
        }
        for n in 0..100 {
            set(&mut rig, 1, 1.0 - 0.0075 * (n + 1) as f32);
        }
        set(&mut rig, 1, 0.25);
        let asked = Instant::now();
        let told = generation(&mut rig, 1);
        println!("parked {park}: the read took {:?}", asked.elapsed());
        assert_eq!(read(&mut rig, 1), want, "parked {park}");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(generation(&mut rig, 1), told, "nothing moved after it");
        assert_eq!(
            link.region.ack().load(std::sync::atomic::Ordering::SeqCst),
            0
        );
        assert_eq!(idle_blocks(rig, &counters, 1), 1, "parked {park}");
    }
}

/// While blocks flow the next one takes the turn, and no silent block is ever put between two of them.
#[test]
fn a_playing_chain_takes_a_turn_with_its_own_blocks() {
    if lab_plugins::absent("a_playing_chain_takes_a_turn_with_its_own_blocks") {
        return;
    }
    let want = turned_by_a_block();
    let (mut rig, counters) = rig("idle-edits-playing");
    let link = load(&mut rig, 1);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let audio = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut eng = Drive::new(noise(48_000), vec![instrument(&link)], B);
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                eng.block();
                std::thread::sleep(Duration::from_millis(1));
            }
        })
    };
    for n in 1..=50 {
        turn(&mut rig, 1, n);
        assert_eq!(read(&mut rig, 1), want, "turn {n}");
    }
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    audio.join().unwrap();
    assert_eq!(idle_blocks(rig, &counters, 1), 0);
}

/// One scene plays while the window of another scene's plugin is turned: the playing chain's sound is, sample for sample, the
/// one without the turn, and a state read with no turn waiting is no block at all.
#[test]
fn a_turn_in_one_chain_leaves_the_playing_one_alone() {
    if lab_plugins::absent("a_turn_in_one_chain_leaves_the_playing_one_alone") {
        return;
    }
    let want = turned_by_a_block();
    let mut heard = Vec::new();
    for turned in [false, true] {
        let name = format!("idle-edits-other-{turned}");
        let (mut rig, counters) = rig(&name);
        let gain = vst3_ref(
            &lab_plugins::at("vst3/summoner-lab-gain.vst3"),
            &lab_cid(1, 0x50, 0),
            "Summoner Lab Gain",
        );
        let playing = load_xml(&mut rig, 1, &gain);
        load(&mut rig, 2);
        rig.send(Command::Park { key: 2 });
        rig.wait(|e| matches!(e, Event::Parked { key: 2 }));
        let mut eng = Drive::new(noise(48_000), vec![Bridged::fx(&playing)], B);
        let mut out = Vec::new();
        for n in 0..200 {
            eng.block();
            out.extend_from_slice(&eng.out);
            std::thread::sleep(Duration::from_millis(2));
            if n == 100 {
                if turned {
                    turn(&mut rig, 2, 1);
                    assert_eq!(read(&mut rig, 2), want);
                } else {
                    read(&mut rig, 2);
                }
            }
        }
        assert!(out.iter().any(|x| *x != 0.0));
        heard.push(out);
        assert_eq!(idle_blocks(rig, &counters, 2), u64::from(turned));
    }
    assert!(heard[0] == heard[1], "the playing chain's samples");
}

/// A note's tail sounds when the song stops, and the window is turned, or a value set, before Play: the tail goes on where it was, further
/// by the silent block's 32 samples and by nothing else, and it ends. The turn is one to the value that stands, so every
/// other sample is the one of a pause without a turn.
#[test]
fn a_tail_goes_on_after_a_turn_in_a_pause() {
    if lab_plugins::absent("a_tail_goes_on_after_a_turn_in_a_pause") {
        return;
    }
    const PAUSE: usize = 12; // the block the song stops at, in the middle of the tail
    let mut heard = Vec::new();
    for how in ["none", "window", "set"] {
        let turned = how != "none";
        let (mut rig, counters) = rig(&format!("idle-edits-tail-{how}"));
        let synth = vst3_ref(
            &lab_plugins::at("vst3/summoner-lab-needsnote.vst3"),
            &lab_cid(2, 0x50, 0x40),
            "Summoner Lab Needs Note (fails without a note)",
        );
        let link = load_xml(&mut rig, 1, &synth);
        let mut eng = Drive::new(
            noise(48_000),
            vec![Bridged {
                fx: false,
                events: Arc::from(vec![
                    MidiEvent::new(0, [0x90, 60, 100]),
                    MidiEvent::new(4 * B as u64, [0x80, 60, 0]),
                ]),
                params: vec![1.0, 0.05],
                ..Bridged::fx(&link)
            }],
            B,
        );
        let mut out = Vec::new();
        for n in 0..PAUSE + 100 {
            if n == PAUSE {
                std::thread::sleep(Duration::from_millis(50));
                if how == "set" {
                    set(&mut rig, 1, 1.0);
                }
                if how == "window" {
                    rig.send(Command::SetState {
                        key: 1,
                        state: vst3_state(0, 1, b"EDIT=0:1000000"),
                    });
                    rig.wait(|e| matches!(e, Event::StateApplied { key: 1, .. }));
                }
                read(&mut rig, 1);
            }
            out.extend(eng.block());
            std::thread::sleep(Duration::from_millis(2));
        }
        heard.push(out);
        assert_eq!(idle_blocks(rig, &counters, 1), u64::from(turned));
    }
    for turned in &heard[1..] {
        let plain = &heard[0];
        // One block is on its way at the pause.
        let seam = (PAUSE + 1) * B;
        assert!(
            plain[seam..seam + 100].iter().any(|x| x.abs() > 0.01),
            "a tail"
        );
        assert!(plain[..seam] == turned[..seam], "before the pause");
        assert!(
            plain[seam + 32..] == turned[seam..turned.len() - 32],
            "after it: only 32 samples further"
        );
        assert!(
            turned[turned.len() - B..].iter().all(|x| *x == 0.0),
            "it ends"
        );
    }
}

/// A chain that is not parked but had no block for a while is not waited for: the read takes no longer than the silent
/// block. The shortest of several, so that a busy machine does not count. Mutation `mutant_silence_unseen`.
#[test]
fn a_silent_chain_is_not_waited_for() {
    if lab_plugins::absent("a_silent_chain_is_not_waited_for") {
        return;
    }
    let (mut rig, counters) = rig("idle-edits-at-once");
    load(&mut rig, 1);
    // Longer than the host's own look at its plugins (50 ms) and two blocks.
    std::thread::sleep(Duration::from_millis(200));
    let mut best = Duration::MAX;
    for n in 1..=10 {
        turn(&mut rig, 1, n);
        let t = Instant::now();
        read(&mut rig, 1);
        best = best.min(t.elapsed());
    }
    assert!(best < Duration::from_millis(15), "{best:?}");
    assert_eq!(idle_blocks(rig, &counters, 1), 10);
}

/// A state put back on a plugin at rest (an undo, a preset) is the one it holds, also after a value that a silent block took
/// before it, and also in a plugin that takes a new state only in its next block (the lab's `LATESET`; many synths do once
/// they have run). Never played, parked, and after a Play; right after the value and with a read between. The block comes
/// with the state, not with the next read, and the parameter list shows its values with the answer. Mutations
/// `mutant_set_state_waits`, `mutant_state_at_rest_waits`, `mutant_state_shown_early`.
#[test]
fn a_state_put_back_at_rest_is_the_one_the_plugin_holds_and_shows() {
    if lab_plugins::absent("a_state_put_back_at_rest_is_the_one_the_plugin_holds_and_shows") {
        return;
    }
    let xml = vst3_ref(
        &lab_plugins::dir().join("vst3/summoner-lab-synth.vst3"),
        &lab_cid(2, 0x50, 0),
        "Summoner Lab Synth",
    );
    let give = |rig: &mut Rig, state| {
        rig.send(Command::SetState { key: 1, state });
        rig.wait(|e| matches!(e, Event::StateApplied { key: 1, .. }));
    };
    for case in ["still", "parked", "played"] {
        for read_between in [true, false] {
            let what = format!("{case}, read between: {read_between}");
            let (mut rig, counters) = rig(&format!("state-at-rest-{case}-{read_between}"));
            let link = load_xml(&mut rig, 1, &xml);
            give(&mut rig, vst3_state(0, 1, b"LATESET"));
            let earlier = read(&mut rig, 1);
            let shown = shown(&mut rig, 1);
            if case == "played" {
                let mut eng = Drive::new(noise(4_800), vec![instrument(&link)], B);
                for _ in 0..8 {
                    eng.block();
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            if case == "parked" {
                rig.send(Command::Park { key: 1 });
                rig.wait(|e| matches!(e, Event::Parked { key: 1 }));
            }
            // Longer than the host takes a song without blocks for a playing one.
            std::thread::sleep(Duration::from_millis(300));
            rig.send(Command::ParamSet {
                key: 1,
                slot: 0,
                plugin_id: 0,
                value: 0.5,
            });
            rig.wait(|e| matches!(e, Event::ParamSet { key: 1, .. }));
            if read_between {
                assert_ne!(read(&mut rig, 1), earlier, "{what}: the value is in it");
            }
            let Ok(summoner_proto::state_blob::Blob::Vst3 {
                component: Some(component),
                ..
            }) = summoner_proto::state_blob::decode(&earlier)
            else {
                panic!("no component state");
            };
            give(&mut rig, vst3_state(0, 2, component));
            assert_eq!(self::shown(&mut rig, 1), shown, "{what}: the values shown");
            // The first state, the value read, the state put back: one silent block each, none for a read.
            assert_eq!(read(&mut rig, 1), earlier, "{what}: the state put back");
            assert_eq!(read(&mut rig, 1), earlier, "{what}: read again");
            assert_eq!(
                idle_blocks(rig, &counters, 1),
                2 + u64::from(read_between),
                "{what}: the silent blocks"
            );
        }
    }
}

/// The same while the song plays: its next block takes the state, and the parameter list asked right
/// after the set shows the state's values. Mutation `mutant_state_shown_early`.
#[test]
fn a_state_put_back_while_the_song_plays_is_shown() {
    if lab_plugins::absent("a_state_put_back_while_the_song_plays_is_shown") {
        return;
    }
    let xml = vst3_ref(
        &lab_plugins::dir().join("vst3/summoner-lab-synth.vst3"),
        &lab_cid(2, 0x50, 0),
        "Summoner Lab Synth",
    );
    let (mut rig, _) = rig("state-while-playing");
    let link = load_xml(&mut rig, 1, &xml);
    let stop = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|song| {
        song.spawn(|| {
            let mut eng = Drive::new(noise(480_000), vec![instrument(&link)], B);
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                eng.block();
                std::thread::sleep(Duration::from_millis(15));
            }
        });
        // (Down also when an assertion fails, or the song would never end.)
        struct Stop<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let _stop = Stop(&stop);
        let give = |rig: &mut Rig, generation, state: &[u8]| {
            rig.send(Command::SetState {
                key: 1,
                state: vst3_state(0, generation, state),
            });
            rig.wait(|e| matches!(e, Event::StateApplied { key: 1, .. }));
        };
        std::thread::sleep(Duration::from_millis(100));
        give(&mut rig, 1, b"LATESET");
        let earlier = read(&mut rig, 1);
        let first = shown(&mut rig, 1);
        let Ok(summoner_proto::state_blob::Blob::Vst3 {
            component: Some(component),
            ..
        }) = summoner_proto::state_blob::decode(&earlier)
        else {
            panic!("no component state");
        };
        // Several times: the list must not depend on when the host last looked at the plugin.
        for generation in 2..12 {
            rig.send(Command::ParamSet {
                key: 1,
                slot: 0,
                plugin_id: 0,
                value: 0.5,
            });
            rig.wait(|e| matches!(e, Event::ParamSet { key: 1, .. }));
            assert_ne!(read(&mut rig, 1), earlier, "the value is in it");
            give(&mut rig, generation, component);
            assert_eq!(shown(&mut rig, 1), first, "the state's values are shown");
            assert_eq!(read(&mut rig, 1), earlier, "and it is held");
        }
    });
}

/// The song stops, and the state is put back before the host knows that no more blocks come: the parameter list asked right
/// after it shows the state's values all the same. Mutation `mutant_list_before_the_state`.
#[test]
fn a_state_put_back_as_the_song_stops_is_shown() {
    if lab_plugins::absent("a_state_put_back_as_the_song_stops_is_shown") {
        return;
    }
    let xml = vst3_ref(
        &lab_plugins::dir().join("vst3/summoner-lab-synth.vst3"),
        &lab_cid(2, 0x50, 0),
        "Summoner Lab Synth",
    );
    let (mut rig, _) = rig("state-as-the-song-stops");
    let link = load_xml(&mut rig, 1, &xml);
    let mut eng = Drive::new(noise(48_000), vec![instrument(&link)], B);
    let give = |rig: &mut Rig, generation, state: &[u8]| {
        rig.send(Command::SetState {
            key: 1,
            state: vst3_state(0, generation, state),
        });
        rig.wait(|e| matches!(e, Event::StateApplied { key: 1, .. }));
    };
    give(&mut rig, 1, b"LATESET");
    let earlier = read(&mut rig, 1);
    let first = shown(&mut rig, 1);
    let Ok(summoner_proto::state_blob::Blob::Vst3 {
        component: Some(component),
        ..
    }) = summoner_proto::state_blob::decode(&earlier)
    else {
        panic!("no component state");
    };
    for generation in 2..7 {
        rig.send(Command::ParamSet {
            key: 1,
            slot: 0,
            plugin_id: 0,
            value: 0.5,
        });
        rig.wait(|e| matches!(e, Event::ParamSet { key: 1, .. }));
        for _ in 0..20 {
            eng.block();
            std::thread::sleep(Duration::from_millis(2));
        }
        give(&mut rig, generation, component);
        assert_eq!(shown(&mut rig, 1), first, "the state's values are shown");
        assert_eq!(read(&mut rig, 1), earlier, "and it is held");
    }
}

/// The state is in the plugin when the set is answered, with no read to ask for it: the silent block came with it.
/// Mutation `mutant_state_at_rest_waits`.
#[test]
fn a_state_given_at_rest_needs_no_read() {
    if lab_plugins::absent("a_state_given_at_rest_needs_no_read") {
        return;
    }
    let (mut rig, counters) = rig("state-needs-no-read");
    let _link = load(&mut rig, 1);
    std::thread::sleep(Duration::from_millis(300));
    rig.send(Command::SetState {
        key: 1,
        state: vst3_state(0, 1, b"LATESET"),
    });
    rig.wait(|e| matches!(e, Event::StateApplied { key: 1, .. }));
    assert_eq!(idle_blocks(rig, &counters, 1), 1);
}
