//! Windows: the fake host's live chain threads run in the system's audio class when `--tc-us` asks for it, as the
//! plugin-host child's do, so a count of late blocks against the fake measures the same scheduling. Read from the
//! system's own account of the child's threads. Elsewhere this test has nothing to check.

#[cfg(not(windows))]
fn main() {}

/// Set for the child: this executable, run again as the fake host.
#[cfg(windows)]
const CHILD: &str = "SUMMONER_TEST_AUDIO_CLASS_CHILD";

#[cfg(windows)]
fn main() {
    if std::env::var_os(CHILD).is_some() {
        summoner_testkit::fake_host::main();
        return;
    }
    for (args, wanted) in [(vec!["--tc-us", "5333"], 2), (vec![], 0)] {
        let got = audio_threads(&args, wanted);
        assert_eq!(got, wanted, "{args:?}: threads in the audio class");
    }
}

/// The fake host's threads in the realtime range with two live chains loaded, once there are `wanted` or after 10 s.
#[cfg(windows)]
fn audio_threads(args: &[&str], wanted: usize) -> usize {
    use std::sync::Arc;
    use std::sync::mpsc::sync_channel;
    use std::time::{Duration, Instant};

    use runecraft_contracts::digest::NoStateHash;
    use summoner::supervisor::{Bridge, ChainSpec, Command, Config, Event};
    use summoner_proto::{codec::Role, layout::Geometry};

    let until = Instant::now() + Duration::from_secs(10);
    let mut config = Config::new(
        std::env::current_exe().expect("test executable"),
        48_000.0,
        Arc::new(NoStateHash),
    );
    config.args.extend(args.iter().map(Into::into));
    config.env = std::env::vars_os().collect();
    config.env.push((CHILD.into(), "1".into()));
    let (tx, events) = sync_channel(config.event_bound);
    let bridge = Bridge::start(config, tx).expect("start supervisor");
    for key in [1, 2] {
        bridge
            .send(Command::Load {
                key,
                spec: ChainSpec::new(Geometry::stereo(64), Role::Live, vec![None]),
                states: Vec::new(),
            })
            .expect("load a live chain");
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match events.recv_timeout(left).expect("the chain is ready") {
                Event::ChainReady { key: k, .. } if k == key => break,
                e => assert!(!matches!(e, Event::ChildExited { .. }), "{e:?}"),
            }
        }
    }
    let pid = bridge.counters().child_pid();
    let mut got = in_realtime_range(pid);
    while got != wanted && Instant::now() < until {
        got = in_realtime_range(pid);
    }
    bridge.shutdown();
    got
}

/// How many of a process's threads have a base priority of 16 or more: every ordinary thread is below it.
#[cfg(windows)]
fn in_realtime_range(pid: u32) -> usize {
    let ask = format!("(Get-Process -Id {pid}).Threads | ForEach-Object {{ $_.BasePriority }}");
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ask])
        .output()
        .expect("the system's account of the threads");
    let all: Vec<i32> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().parse().expect("a priority"))
        .collect();
    assert!(!all.is_empty(), "no threads for {pid}: {out:?}");
    all.iter().filter(|p| **p >= 16).count()
}
