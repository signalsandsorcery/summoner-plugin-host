//! `summoner::offline` against the test double, on every OS: this test's own binary is the host program too (started with
//! `--as-host`, on Windows after the two pipe names the supervisor passes first).
use std::sync::Arc;
use std::time::{Duration, Instant};

use runecraft_contracts::digest::NoStateHash;
use summoner::offline::{OfflineCancel, OfflineError, OfflinePass, OfflineSound, OfflineSpec};
use summoner::supervisor::{Config, DownReason, SlotState};
use summoner_proto::codec::IncompleteTake;
use summoner_proto::plugin::PluginRef;
use summoner_rt::render::RenderBlock;
use summoner_rt::rt::{Tempo, Transport};

const RATE: f64 = 48_000.0;
const B: usize = 256;
/// The test double's parameters that crash it and hang it inside a block.
const CRASH: u32 = 1;
const HANG: u32 = 2;

fn config(args: &[&str]) -> Config {
    let program = std::env::current_exe().expect("the test executable");
    let mut config = Config::new(program, RATE, Arc::new(NoStateHash));
    config.args.push("--as-host".into());
    config.args.extend(args.iter().map(Into::into));
    config
}

/// A slot of the test double with these knobs.
fn plugin(knobs: &str) -> PluginRef {
    let text = format!(r#"{{"format":"fake","fake":{{"name":"test",{knobs}}}}}"#);
    serde_json::from_str(&text).expect("a test slot")
}

fn spec(knobs: &str, frames: usize) -> OfflineSpec {
    OfflineSpec::new(vec![plugin(knobs)], frames)
}

fn state(text: &str) -> SlotState {
    SlotState::new(
        0,
        1,
        Arc::from(summoner_proto::state_blob::builtin(text.as_bytes())),
    )
}

fn open(spec: OfflineSpec) -> OfflinePass {
    OfflinePass::prepare(config(&[]), spec, &OfflineCancel::new()).expect("the pass opens")
}

fn refused(args: &[&str], spec: OfflineSpec) -> OfflineError {
    OfflinePass::prepare(config(args), spec, &OfflineCancel::new()).expect_err("refused")
}

/// Left and right differ, both signs, with zeros; every value and its half are exact.
fn input(frames: usize) -> [Vec<f32>; 2] {
    let at = |i: usize, k: usize| ((i * k % 65) as f32 - 32.0) / 64.0;
    [
        (0..frames).map(|i| at(i, 7)).collect(),
        (0..frames).map(|i| at(i, 11)).collect(),
    ]
}

fn block(
    pass: &mut OfflinePass,
    [l, r]: [&[f32]; 2],
    midi: &[(u32, [u8; 3])],
    params: &[(u32, f32)],
) -> Result<(), OfflineError> {
    let at = Transport::at(pass.rendered() as u64, 0, RATE, Tempo::default(), true);
    pass.render_block(&RenderBlock::new(l.len(), [l, r], midi, params, at, false))
        .map(drop)
}

fn quiet(pass: &mut OfflinePass, params: &[(u32, f32)]) -> Result<(), OfflineError> {
    block(pass, [&[0.0; B]; 2], &[], params)
}

fn within<T>(limit: Duration, what: &str, f: impl FnOnce() -> T) -> T {
    let from = Instant::now();
    let out = f();
    assert!(from.elapsed() < limit, "{what} took {:?}", from.elapsed());
    out
}

/// The host programs of this process that still run (Linux; elsewhere the check is skipped).
fn hosts() -> usize {
    let me = format!("PPid:\t{}\n", std::process::id());
    let Ok(all) = std::fs::read_dir("/proc") else {
        return 0;
    };
    all.flatten()
        .filter_map(|p| std::fs::read_to_string(p.path().join("status")).ok())
        .filter(|s| s.contains(&me))
        .count()
}

fn no_host_is_left() {
    let from = Instant::now();
    while hosts() > 0 {
        assert!(
            from.elapsed() < Duration::from_secs(4),
            "a host program is left"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn a_whole_pass_is_exact_and_the_same_twice() {
    let [l, r] = input(4 * B);
    let render = || -> OfflineSound {
        let mut pass = open(spec(r#""gain":"0.5""#, 4 * B));
        for at in (0..4 * B).step_by(B) {
            block(&mut pass, [&l[at..at + B], &r[at..at + B]], &[], &[]).unwrap();
        }
        let sound = pass.finish().expect("the pass finishes");
        assert_eq!(hosts(), 0, "finish leaves no host program");
        sound
    };
    let half = |x: &[f32]| x.iter().map(|v| v * 0.5).collect::<Vec<_>>();
    for _ in 0..2 {
        let sound = render();
        assert!(sound.left == half(&l) && sound.right == half(&r));
        assert_eq!((sound.sample_rate, sound.non_finite), (RATE, 0));
    }
}

fn notes_sound_from_their_frame_to_their_end() {
    let mut pass = open(spec(r#""synth":"1""#, B));
    let notes = [(100, [0x90, 60, 100]), (200, [0x80, 60, 0])];
    block(&mut pass, [&[0.0; B]; 2], &notes, &[]).unwrap();
    let sound = pass.finish().unwrap();
    let expected: Vec<f32> = (0..B)
        .map(|i| if (100..200).contains(&i) { 0.25 } else { 0.0 })
        .collect();
    assert_eq!(sound.left, expected);
}

fn a_state_is_there_from_the_first_frame_or_the_pass_does_not_open() {
    let mut s = spec(r#""gain":"1""#, B);
    s.states = vec![state("gain=0.25")];
    let mut pass = open(s.clone());
    block(&mut pass, [&[1.0; B]; 2], &[], &[]).unwrap();
    assert_eq!(pass.finish().unwrap().left, [0.25; B]);

    // One that takes its time is waited for.
    s.states = vec![state("SLOWSET=300;gain=0.25")];
    let mut pass = open(s.clone());
    block(&mut pass, [&[1.0; B]; 2], &[], &[]).unwrap();
    assert_eq!(pass.finish().unwrap().left, [0.25; B]);

    s.states = vec![state("FAIL")];
    assert_eq!(
        refused(&[], s.clone()),
        OfflineError::StateRefused { slot: 0 }
    );
    s.states = vec![SlotState::new(0, 1, Arc::from(b"not a state".as_slice()))];
    assert_eq!(refused(&[], s), OfflineError::StateRefused { slot: 0 });
}

fn a_block_too_much_is_refused_and_the_pass_goes_on() {
    let mut pass = open(spec(r#""gain":"0.5""#, B + 32));
    block(&mut pass, [&[1.0; B]; 2], &[], &[]).unwrap();
    let more = [1.0; B];
    for frames in [33, B, 0] {
        let e = block(&mut pass, [&more[..frames]; 2], &[], &[]).unwrap_err();
        assert!(matches!(e, OfflineError::Invalid(_)), "{frames}: {e:?}");
        assert_eq!(pass.rendered(), B);
    }
    block(&mut pass, [&more[..32]; 2], &[], &[]).unwrap();
    assert_eq!(pass.finish().unwrap().left, [0.5; B + 32]);
}

fn a_block_the_chain_cannot_carry_leaves_nothing_behind() {
    let mut s = spec(r#""gain":"0.5""#, 192);
    s.block_frames = 64;
    let mut pass = open(s);
    let ones = [1.0; 96];
    // A mismatched right buffer shorter than the block is refused by the worker after `OfflinePass`
    // resized its output planes, and `render_block` truncates them back to 0.
    let e = block(&mut pass, [&ones[..64], &ones[..32]], &[], &[]).unwrap_err();
    assert!(matches!(e, OfflineError::Invalid(_)), "{e:?}");
    assert_eq!(pass.rendered(), 0);
    // An oversized 96-frame block over a 64-frame region is sliced into 64 + 32 frames and succeeds.
    block(&mut pass, [&ones; 2], &[], &[]).unwrap();
    let sound = pass.finish().unwrap();
    assert_eq!(
        (&sound.left[..], &sound.right[..]),
        (&[0.5; 96][..], &[0.5; 96][..])
    );
}

fn an_old_host_program_is_refused_before_any_work() {
    // The last protocol with another region, and one from long before it.
    for old in [4u32 << 16 | 4, 3 << 16 | 9] {
        let why = refused(
            &["--hello-protocol", &old.to_string()],
            spec(r#""gain":"1""#, B),
        );
        assert!(
            matches!(
                why,
                OfflineError::HostTooOld | OfflineError::HostLost(DownReason::Incompatible { .. })
            ),
            "{why:?}"
        );
    }
    // The same protocol, without the word that it can judge a pass.
    let same = summoner_proto::layout::ABI_VERSION.to_string();
    let why = refused(&["--hello-protocol", &same], spec(r#""gain":"1""#, B));
    assert_eq!(why, OfflineError::HostTooOld);
}

fn a_pass_the_host_does_not_confirm_gives_no_sound() {
    let mut pass = open(spec(r#""finalize-pending":"1""#, B));
    quiet(&mut pass, &[]).unwrap();
    let pending = OfflineError::Incomplete {
        slot: 0,
        reason: IncompleteTake::Pending,
    };
    assert_eq!(pass.finish().unwrap_err(), pending);
    assert_eq!(
        open(spec(r#""gain":"1""#, B)).finish().unwrap_err(),
        OfflineError::Empty
    );
    no_host_is_left();
}

fn a_host_that_dies_ends_the_pass_at_once() {
    let mut pass = open(spec(r#""gain":"1""#, 4 * B));
    quiet(&mut pass, &[]).unwrap();
    let crash = OfflineError::HostLost(DownReason::Crash);
    let why = within(Duration::from_secs(5), "a dead host", || {
        quiet(&mut pass, &[(CRASH, 1.0)])
    });
    assert_eq!(why, Err(crash.clone()));
    assert_eq!(quiet(&mut pass, &[]), Err(crash.clone()), "it stays ended");
    assert_eq!(pass.finish().unwrap_err(), crash);
    assert_eq!(refused(&[], spec(r#""crash-load":"1""#, B)), crash);
    no_host_is_left();
}

fn a_hanging_plugin_is_left_by_cancel_by_the_time_limit_and_by_drop() {
    let cancel = OfflineCancel::new();
    let mut pass =
        OfflinePass::prepare(config(&[]), spec(r#""gain":"1""#, 4 * B), &cancel).unwrap();
    quiet(&mut pass, &[]).unwrap();
    let other = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        assert!(cancel.cancel());
    });
    let why = within(Duration::from_secs(3), "a cancel", || {
        quiet(&mut pass, &[(HANG, 1.0)])
    });
    assert_eq!(why, Err(OfflineError::Cancelled));
    other.join().unwrap();
    within(Duration::from_millis(500), "a drop", || drop(pass));
    no_host_is_left();

    let mut s = spec(r#""gain":"1""#, 4 * B);
    s.finish_within = Duration::from_secs(2);
    let mut pass = open(s);
    let late = OfflineError::TooSlow {
        within: Duration::from_secs(2),
    };
    let why = within(Duration::from_secs(5), "the limit", || {
        quiet(&mut pass, &[(HANG, 1.0)])
    });
    assert_eq!(why, Err(late));
    no_host_is_left();
}

fn a_cancel_before_and_after() {
    let cancel = OfflineCancel::new();
    cancel.cancel();
    let why = OfflinePass::prepare(config(&[]), spec(r#""gain":"1""#, B), &cancel).unwrap_err();
    assert_eq!(why, OfflineError::Cancelled);

    let cancel = OfflineCancel::new();
    let mut pass = OfflinePass::prepare(config(&[]), spec(r#""gain":"1""#, B), &cancel).unwrap();
    let again = OfflinePass::prepare(config(&[]), spec(r#""gain":"1""#, B), &cancel).unwrap_err();
    assert_eq!(again, OfflineError::CancelUsed);
    quiet(&mut pass, &[]).unwrap();
    assert!(pass.finish().is_ok());
    assert!(!cancel.cancel(), "the sound is out");
}

fn a_missing_host_program_is_said_at_once() {
    let config = Config::new("/no/such/host".into(), RATE, Arc::new(NoStateHash));
    let why = within(Duration::from_secs(2), "a missing host", || {
        OfflinePass::prepare(config, spec(r#""gain":"1""#, B), &OfflineCancel::new()).unwrap_err()
    });
    assert!(matches!(why, OfflineError::Start(_)), "{why:?}");
}

fn main() {
    if std::env::args_os().any(|a| a == "--as-host") {
        summoner_testkit::fake_host::main();
        return;
    }
    let tests: &[(&str, fn())] = &[
        (
            "a_whole_pass_is_exact_and_the_same_twice",
            a_whole_pass_is_exact_and_the_same_twice,
        ),
        (
            "notes_sound_from_their_frame_to_their_end",
            notes_sound_from_their_frame_to_their_end,
        ),
        (
            "a_state_is_there_from_the_first_frame",
            a_state_is_there_from_the_first_frame_or_the_pass_does_not_open,
        ),
        (
            "a_block_too_much_is_refused_and_the_pass_goes_on",
            a_block_too_much_is_refused_and_the_pass_goes_on,
        ),
        (
            "a_block_the_chain_cannot_carry_leaves_nothing_behind",
            a_block_the_chain_cannot_carry_leaves_nothing_behind,
        ),
        (
            "an_old_host_program_is_refused_before_any_work",
            an_old_host_program_is_refused_before_any_work,
        ),
        (
            "a_pass_the_host_does_not_confirm_gives_no_sound",
            a_pass_the_host_does_not_confirm_gives_no_sound,
        ),
        (
            "a_host_that_dies_ends_the_pass_at_once",
            a_host_that_dies_ends_the_pass_at_once,
        ),
        (
            "a_hanging_plugin_is_left",
            a_hanging_plugin_is_left_by_cancel_by_the_time_limit_and_by_drop,
        ),
        ("a_cancel_before_and_after", a_cancel_before_and_after),
        (
            "a_missing_host_program_is_said_at_once",
            a_missing_host_program_is_said_at_once,
        ),
    ];
    let mut red = 0;
    for (name, test) in tests {
        let from = Instant::now();
        let ok = std::panic::catch_unwind(test).is_ok();
        red += usize::from(!ok);
        println!(
            "test {name} ... {} ({} ms)",
            if ok { "ok" } else { "FAILED" },
            from.elapsed().as_millis()
        );
    }
    assert_eq!(red, 0, "{red} failed");
}
