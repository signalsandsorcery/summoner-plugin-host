//! Every sample a chain answers comes out once, in its place, whatever the block's length, however the block is cut into
//! visits, over a loop's end, with one output channel or two, and wherever the block lies in the FIFO. The peer halves
//! its input and answers at once, so nothing here depends on time.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use summoner_proto::layout::{Geometry, R_ECHO, R_STATUS, ST_PROCESSED};
use summoner_rt::{AudioCounters, ChainLink, ChainState, ChildPage, Region, Tempo, Visit};

/// The longest block of the rig.
const MAX: usize = 256;

fn left(i: usize) -> f32 {
    ((i * 7_919) % 4_099) as f32 / 4_099.0 - 0.5
}

fn right(i: usize) -> f32 {
    ((i * 6_007) % 3_989) as f32 / 3_989.0 - 0.5
}

/// `blocks` blocks of `b` frames in visits of at most `piece`, on a clock that loops over `end` frames; `bad` samples of
/// the input are no numbers.
fn run(
    (b, piece, blocks): (usize, usize, usize),
    (depth, ch_out, end): (u8, u32, u64),
    bad: &dyn Fn(usize) -> bool,
) -> ([Vec<f32>; 2], AudioCounters) {
    let mut geo = Geometry::stereo(MAX as u32);
    geo.ch_out = ch_out;
    let (region, _) = Region::create(geo, 7, 48_000.0, 0).unwrap();
    let (page, _) = ChildPage::create().unwrap();
    let mut state = ChainState::new(region.instance_id(), depth, 0, MAX, 0);
    let (region, page) = (Arc::new(region), Arc::new(page));
    let mut link = ChainLink::new(region, page, 0, depth, false, 0, Arc::from([]));
    link.render = None;
    let counters = AudioCounters::default();
    let mut out = [Vec::new(), Vec::new()];
    for block in 0..blocks {
        let mut offset = 0;
        while offset < b {
            let at = block * b + offset;
            // A visit ends at the loop's end, as the graph cuts it.
            let pos = at as u64 % end;
            let len = piece.min(b - offset).min((end - pos) as usize);
            let x = |f: fn(usize) -> f32| -> Vec<f32> {
                (at..at + len)
                    .map(|i| if bad(i) { f32::NAN } else { f(i) })
                    .collect()
            };
            let (mut l, mut r) = (x(left), x(right));
            let v = Visit {
                block: block as u64 + 1,
                offset,
                len,
                total: b,
                pos,
                block_pos: pos,
                loop_start: 0,
                loop_frames: end,
                sample_rate: 48_000.0,
                tempo: Tempo::default(),
                playing: true,
                release: false,
            };
            state.visit(&link, &v, [&mut l, &mut r], &[], &[], &counters);
            out[0].extend(l);
            out[1].extend(r);
            offset += len;
        }
        let r = &link.region;
        let seq = r.seq().load(Acquire);
        let slot = r.slot(seq);
        for c in 0..ch_out as usize {
            for (o, i) in slot.output(c).iter().zip(slot.input(c)) {
                o.store((f32::from_bits(i.load(Relaxed)) * 0.5).to_bits(), Relaxed);
            }
        }
        slot.u64(R_ECHO).store(seq, Relaxed);
        slot.u32(R_STATUS).store(ST_PROCESSED, Relaxed);
        r.ack().store(seq, Release);
    }
    (out, counters)
}

/// `--cfg mutant_collect_no_wrap` fails it.
#[test]
fn every_sample_comes_out_once_in_its_place() {
    for (b, blocks) in [(256, 12), (255, 40), (100, 60), (37, 90), (1, 2_600)] {
        for piece in [256, 64, 29] {
            for (depth, ch_out) in [(1, 2), (2, 2), (1, 1)] {
                for end in [1 << 40, 1_000, 333] {
                    let (out, counters) = run((b, piece, blocks), (depth, ch_out, end), &|_| false);
                    let delay = depth as usize * MAX;
                    let [l, r] = &out;
                    for (i, got) in l.iter().zip(r).map(|(l, r)| [*l, *r]).enumerate() {
                        let k = i.checked_sub(delay);
                        // One output channel sounds on both sides.
                        let want = k.map_or([0.0; 2], |k| {
                            [left(k), if ch_out == 1 { left(k) } else { right(k) }]
                        });
                        assert_eq!(
                            got,
                            want.map(|x| x * 0.5),
                            "frame {i} of blocks of {b} in pieces of {piece}, depth {depth}, {ch_out} out, loop {end}"
                        );
                    }
                    assert_eq!(counters.late.load(Relaxed), 0);
                }
            }
        }
    }
}

/// One sample that is no number silences its own block, whole, wherever the block lies in the FIFO, and no other
/// (`--cfg mutant_collect_not_finite` and `--cfg mutant_collect_no_wrap` fail it).
#[test]
fn a_sample_that_is_no_number_silences_its_own_block() {
    for b in [100, 255] {
        let bad = |i: usize| i / b % 3 == 2 && i % b == i / b * 7 % b;
        let (out, counters) = run((b, b, 60), (1, 2, 1 << 40), &bad);
        let [l, r] = &out;
        for (i, got) in l.iter().zip(r).map(|(l, r)| [*l, *r]).enumerate().skip(MAX) {
            let k = i - MAX;
            let silent = k / b % 3 == 2;
            let want = [left(k), right(k)].map(|x| if silent { 0.0 } else { x * 0.5 });
            assert_eq!(got, want, "frame {i} of blocks of {b}");
        }
        assert!(counters.non_finite.load(Relaxed) > 10);
    }
}
