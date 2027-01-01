//! The bypass delay line is written by the chain thread from its first block on: none of its pages may be missing then. A
//! program of its own: page faults are counted for the whole process.
#![cfg(not(loom))]

use runecraft_rt::os::minor_faults;
use summoner_plugin::handover::DelayLine;

/// A build with `--cfg mutant_no_prefault` (runecraft-rt) must fail this.
#[test]
fn the_first_lap_through_a_new_line_faults_no_page() {
    let (latency, block) = (1usize << 20, 512usize);
    // The fewest there can be: 16 KiB each.
    let pages = (2 * (latency + block) * 4 / 16_384) as u64;
    let x = vec![1.0f32; block];
    let lap = |line: &mut DelayLine| {
        let before = minor_faults();
        for _ in 0..(latency + block).div_ceil(block) {
            line.write(0, &x);
            line.write(1, &x);
            line.advance(block);
        }
        minor_faults() - before
    };
    // Memory that nothing touched does fault, so the count means something.
    let mut cold = vec![0.0f32; 2 * (latency + block)];
    let before = minor_faults();
    for v in cold.iter_mut().step_by(1_024) {
        *v = 1.0;
    }
    let counted = minor_faults() - before;
    assert!(
        counted >= pages / 2,
        "the control faulted only {counted} of {pages} pages"
    );
    std::hint::black_box(&cold);

    let mut line = DelayLine::new(2, latency, block);
    let faults = lap(&mut line);
    assert!(faults <= pages / 8, "{faults} faults in {pages} pages");
}
