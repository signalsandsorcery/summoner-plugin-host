//! The fake host's scan mode under the real scan supervisor, on every OS: `summoner_scan::scan::ScanSupervisor` runs
//! this test's own binary as its scan child over a temporary `.vst3` bundle, and started with `--scan` (on Windows
//! after the channel and stderr pipe names the supervisor passes first) that binary is `fake_host::main`. Where the
//! OSes differ the assertion is per OS: a kill is `Signal(9)` on unix and the exit code 9 on Windows; a Unix-only knob
//! is a usage exit on Windows.
//!
//! The mutants `mutant_fake_scan_kill_exits_zero` and `mutant_fake_scan_ignores_pipes` (the testkit's check-cfg
//! list) each turn it red on Windows.
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use summoner_proto::codec::{self, Scan, ScanFormat, ScanResult, TimeoutKind};
use summoner_scan::scan::{Pedal, ScanConfig, ScanEnd, ScanReport, ScanSupervisor};
use summoner_testkit::fake_host::{DEATH_SWITCH_ENV, SCAN_SCRIPT_ENV};

/// The lab gain's VST3 class id `class=gain` reports, per OS (the fake's `LAB_GAIN_VST3_CLASS_ID`).
#[cfg(unix)]
const GAIN_CLASS_ID: &str = "5341534c4c4142010000005000000000";
#[cfg(windows)]
const GAIN_CLASS_ID: &str = "5341534c4c4142010000005000000000";

/// A pedal that records nothing (the test reads the report).
struct NoPedal;

impl Pedal for NoPedal {
    fn pending(&mut self, _: &Scan) -> std::io::Result<()> {
        Ok(())
    }
    fn settle(&mut self, _: &ScanReport) -> std::io::Result<()> {
        Ok(())
    }
}

/// One scan of `bundle` by a fresh supervisor whose child runs `script` under the death switch; `step`, when given,
/// is the child's step deadline.
fn scan(script: &str, bundle: &Path, step: Option<Duration>) -> ScanReport {
    scan_logged(script, bundle, step, None)
}

/// [`scan`] with a crash-log folder.
fn scan_logged(
    script: &str,
    bundle: &Path,
    step: Option<Duration>,
    crash_log: Option<PathBuf>,
) -> ScanReport {
    let mut env: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(k, _)| k != DEATH_SWITCH_ENV && k != SCAN_SCRIPT_ENV)
        .collect();
    env.push((DEATH_SWITCH_ENV.into(), "kill".into()));
    env.push((SCAN_SCRIPT_ENV.into(), script.into()));
    let mut cfg = ScanConfig::new(std::env::current_exe().expect("the test executable"), env);
    if let Some(step) = step {
        cfg.step = step;
    }
    cfg.crash_log = crash_log;
    let path = bundle.to_str().expect("a UTF-8 temporary path");
    let request = Scan::new(ScanFormat::Vst3, path).expect("a scan request for the bundle");
    ScanSupervisor::new(cfg).scan(&request, &mut NoPedal)
}

/// A kill knob's end, per OS: the SIGKILL on unix, `terminate_self(9)`'s exit code 9 on Windows (both are crashes).
fn killed() -> ScanEnd {
    if cfg!(windows) {
        ScanEnd::Verdict(ScanResult::exited_early(9))
    } else {
        ScanEnd::Verdict(ScanResult::crashed_by(codec::OsCode::Signal(9)))
    }
}

/// An `ok` verdict's classes (anything else fails, with the child's stderr).
fn ok_classes(r: &ScanReport) -> &[codec::ScanClass] {
    match r.end.verdict() {
        Some(ScanResult::Ok { descriptions, .. }) => descriptions.as_slice(),
        _ => panic!("an ok verdict: {:?}; stderr {:?}", r.end, r.stderr.text()),
    }
}

/// A bundle directory `<dir>/<stem>.vst3/Contents` (the fake reads nothing of it).
fn bundle(dir: &Path, stem: &str) -> PathBuf {
    let b = dir.join(format!("{stem}.vst3"));
    std::fs::create_dir_all(b.join("Contents")).expect("the temporary bundle");
    b
}

/// (a) `end=ok` with `class=gain`: the lab gain's class (this OS's id), named by the bundle's stem.
fn the_gain_class(gain: &Path) {
    let r = scan("end=ok,class=gain", gain, None);
    let classes = ok_classes(&r);
    assert_eq!(classes.len(), 1, "{classes:?}");
    let codec::ScanClass::Vst3(c) = &classes[0] else {
        panic!("a VST3 class: {classes:?}");
    };
    assert_eq!(c.class_id, GAIN_CLASS_ID);
    assert_eq!(c.name, "gain");
    assert_eq!(c.vendor, "Example Lab");
    assert!(!r.end.is_strike());
}

/// (b) `exit:2@hello`: the usage exit is the host application's fault, never a strike.
fn a_usage_exit_is_a_host_fault(gain: &Path) {
    let r = scan("end=exit:2@hello", gain, None);
    assert_eq!(
        r.end,
        ScanEnd::HostFault { exit_code: 2 },
        "stderr {:?}",
        r.stderr.text()
    );
    assert!(!r.end.is_strike());
}

/// (c) `kill@receipt`: a crash, `exit_code: Some(9)` on Windows and `os_code: Signal(9)` on unix; a strike.
fn a_kill_is_a_crash(gain: &Path) {
    let r = scan("end=kill@receipt", gain, None);
    assert_eq!(r.end, killed(), "stderr {:?}", r.stderr.text());
    assert!(r.end.is_strike());
}

/// (d) `sleep-ms=` past the step deadline (100 ms here), then the step deadline's exit 75: a step timeout.
fn a_slow_step_is_a_step_timeout(gain: &Path) {
    let r = scan(
        "sleep-ms=300,end=exit:75@receipt",
        gain,
        Some(Duration::from_millis(100)),
    );
    let step = ScanEnd::Verdict(ScanResult::Timeout {
        kind: TimeoutKind::Step,
    });
    assert_eq!(r.end, step, "stderr {:?}", r.stderr.text());
    assert!(r.elapsed >= Duration::from_millis(300), "{:?}", r.elapsed);
}

/// (e) `kill-if=<text>`: only a scan whose path contains the text dies.
fn kill_if_kills_only_a_matching_path(gain: &Path, doomed: &Path) {
    let spared = scan("kill-if=doomed", gain, None);
    assert_eq!(ok_classes(&spared).len(), 1);
    let r = scan("kill-if=doomed", doomed, None);
    assert_eq!(r.end, killed(), "stderr {:?}", r.stderr.text());
}

/// (f) A Unix-only knob (`grandchild=1`): a usage exit naming it on Windows, a plain scan on unix.
fn a_unix_only_knob_is_a_usage_exit_on_windows(gain: &Path) {
    let r = scan("grandchild=1", gain, None);
    if cfg!(windows) {
        assert_eq!(
            r.end,
            ScanEnd::HostFault { exit_code: 2 },
            "stderr {:?}",
            r.stderr.text()
        );
        assert!(
            r.stderr.text().contains("grandchild=: Unix only"),
            "{:?}",
            r.stderr.text()
        );
    } else {
        assert_eq!(ok_classes(&r).len(), 1);
    }
}

/// (g) `crashlog@receipt`: the report is in the folder the supervisor gave, attached; with no folder it is in stderr.
fn a_crash_log_is_attached_or_in_stderr(gain: &Path, dir: &Path) {
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs).expect("the crash-log folder");
    let logs = logs.canonicalize().expect("the crash-log folder's path");
    let r = scan_logged("end=crashlog@receipt", gain, None, Some(logs));
    assert_eq!(r.end, killed(), "stderr {:?}", r.stderr.text());
    let log = r.crash_log.as_ref().expect("the crash log").text();
    assert!(
        log.starts_with(summoner_proto::host_names::CRASH_BANNER),
        "{log}"
    );
    assert!(log.contains(&format!("PID: {}", r.pid.expect("a pid"))));
    assert!(log.contains("plugin-op: plugin.scan "), "{log}");
    // Unix has a second place for it, under the home folder, which this test leaves alone.
    if cfg!(windows) {
        let r = scan("end=crashlog@receipt", gain, None);
        assert!(r.crash_log.is_none());
        let t = r.stderr.text();
        assert!(t.contains(summoner_proto::host_names::CRASH_BANNER), "{t}");
        assert!(t.contains("crash log NOT written"), "{t}");
    }
}

/// (h) `stderr=<n>`: more than the capture holds. Every byte written is counted, and the report says that some are gone,
/// whether the cap cut them or (on Windows) the pump dropped them because the child wrote faster than they were read.
fn a_flood_of_stderr_is_counted_and_said(gain: &Path) {
    let r = scan("stderr=2000000", gain, None);
    assert_eq!(ok_classes(&r).len(), 1);
    let t = r.stderr.text();
    assert!(
        (2_000_000..2_010_000).contains(&r.stderr.total),
        "{}",
        r.stderr.total
    );
    assert!(r.stderr.cut);
    assert!(r.stderr.bytes.len() <= summoner_scan::scan::STDERR_CAP);
    assert_eq!(t.matches("of the scan child's stderr cut here]").count(), 1);
}

fn main() {
    // The same executable is the scan child when the supervisor starts it with `--scan` (on Windows after the two
    // pipe names).
    if std::env::args_os().any(|a| a == "--scan") {
        summoner_testkit::fake_host::main();
        return;
    }
    let dir = std::env::temp_dir().join(format!("summoner-fake-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let gain = bundle(&dir, "gain");
    let doomed = bundle(&dir, "doomed");
    the_gain_class(&gain);
    a_usage_exit_is_a_host_fault(&gain);
    a_kill_is_a_crash(&gain);
    a_slow_step_is_a_step_timeout(&gain);
    kill_if_kills_only_a_matching_path(&gain, &doomed);
    a_unix_only_knob_is_a_usage_exit_on_windows(&gain);
    a_crash_log_is_attached_or_in_stderr(&gain, &dir);
    a_flood_of_stderr_is_counted_and_said(&gain);
    let _ = std::fs::remove_dir_all(&dir);
}
