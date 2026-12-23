//! A late block on the master monitor chain: the programme crosses to its dry signal and back to the wet one. It is never
//! louder than the louder of the two, never steps, never falls silent and keeps its place. The peer halves its input and
//! answers when the test lets it, so nothing here depends on time.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use summoner_proto::layout::{Geometry, R_ECHO, R_STATUS, ST_PROCESSED};
use summoner_rt::{AudioCounters, ChainLink, ChainState, ChildPage, Region, Tempo, Visit};

const DECLICK: u32 = 144;
const DRY: f32 = 0.5;

/// A slow tone: its phase is its place in the programme.
fn tone(i: usize) -> f32 {
    DRY * (i as f32 * std::f32::consts::TAU / 977.0).sin()
}

struct Rig {
    link: ChainLink,
    state: ChainState,
    counters: AudioCounters,
    b: usize,
    block: u64,
    answered: u64,
    out: Vec<f32>,
}

impl Rig {
    fn new(b: usize, depth: u8, monitor: bool, dry: bool) -> Rig {
        let (region, _) = Region::create(Geometry::stereo(b as u32), 7, 48_000.0, 0).unwrap();
        let (page, _) = ChildPage::create().unwrap();
        let state = ChainState::new(region.instance_id(), depth, 0, b, DECLICK);
        let state = if dry { state.with_dry() } else { state };
        let (region, page) = (Arc::new(region), Arc::new(page));
        let mut link = ChainLink::new(region, page, 0, depth, monitor, 0, Arc::from([]));
        link.render = None;
        Rig {
            link,
            state,
            counters: AudioCounters::default(),
            b,
            block: 0,
            answered: 0,
            out: Vec::new(),
        }
    }

    /// The peer: every block it has not answered yet, at half its level.
    fn answer(&mut self) {
        let r = &self.link.region;
        let seq = r.seq().load(Acquire);
        while self.answered < seq {
            self.answered += 1;
            let slot = r.slot(self.answered);
            for c in 0..2 {
                for (o, i) in slot.output(c).iter().zip(slot.input(c)) {
                    o.store((f32::from_bits(i.load(Relaxed)) * 0.5).to_bits(), Relaxed);
                }
            }
            slot.u64(R_ECHO).store(self.answered, Relaxed);
            slot.u32(R_STATUS).store(ST_PROCESSED, Relaxed);
            r.ack().store(self.answered, Release);
        }
    }

    /// One device block of `x`, in pieces of `piece` frames; the peer answers after it unless `late`.
    fn block(&mut self, x: &dyn Fn(usize) -> f32, piece: usize, late: bool) {
        self.block += 1;
        let (at, b) = (self.out.len(), self.b);
        let mut offset = 0;
        while offset < b {
            let len = piece.min(b - offset);
            let mut l: Vec<f32> = (0..len).map(|i| x(at + offset + i)).collect();
            let mut r: Vec<f32> = l.iter().map(|v| -v).collect();
            let v = Visit {
                block: self.block,
                offset,
                len,
                total: b,
                pos: 0,
                block_pos: 0,
                loop_start: 0,
                loop_frames: 0,
                sample_rate: 48_000.0,
                tempo: Tempo::default(),
                playing: false,
                release: false,
            };
            self.state
                .visit(&self.link, &v, [&mut l, &mut r], &[], &[], &self.counters);
            assert!(l.iter().zip(&r).all(|(a, b)| *a == -*b), "the right side");
            self.out.extend(l);
            offset += len;
        }
        if !late {
            self.answer();
        }
    }
}

/// The checks every late block must pass, over a run whose blocks in `late` are not answered in time.
fn check(b: usize, depth: u8, piece: usize, late: &[usize]) -> Rig {
    let mut rig = Rig::new(b, depth, true, true);
    for k in 0..40 {
        // At depth 2 one block is in reserve: only an answer two blocks late is a miss.
        let held = late.contains(&k) || depth == 2 && k > 0 && late.contains(&(k - 1));
        rig.block(&tone, piece, held);
    }
    let what = format!("{b} frames, depth {depth}, pieces of {piece}, late {late:?}");
    let d = depth as usize * b;
    let out = &rig.out;
    assert!(rig.counters.dry_passed.load(Relaxed) > 0, "{what}: no miss");
    assert_eq!(rig.counters.silenced.load(Relaxed), 0, "{what}");
    // The tone's own step, and a whole cross between two signals of opposite sign within the declick's steepest part.
    let own = DRY * std::f32::consts::TAU / 977.0;
    let step = own + 1.5 * DRY * std::f32::consts::FRAC_PI_2 / DECLICK as f32;
    let (mut dry, mut wet) = (0, 0);
    for i in d + 1..out.len() {
        let x = tone(i - d);
        assert!(
            (out[i] - out[i - 1]).abs() <= step,
            "{what}: a step at {i}: {} to {}",
            out[i - 1],
            out[i]
        );
        assert!(out[i].abs() <= DRY + 1e-6, "{what}: {} at {i}", out[i]);
        // Its place: never quieter than the wet signal there, nor louder than the dry one, but in the cross that
        // starts from the last sample.
        if (out[i] - x).abs() < 1e-6 {
            dry += 1;
        } else if (out[i] - x * 0.5).abs() < 1e-6 {
            wet += 1;
        }
    }
    let fades = 4 * late.len() * DECLICK as usize;
    assert!(
        dry >= b - DECLICK as usize,
        "{what}: {dry} dry frames in place"
    );
    assert!(
        dry + wet + fades >= out.len() - d - 1,
        "{what}: {dry} dry and {wet} wet of {}",
        out.len()
    );
    let tail = &out[out.len() - b..];
    for (i, v) in tail.iter().enumerate() {
        assert_eq!(*v, tone(out.len() - b + i - d) * 0.5, "{what}: wet again");
    }
    rig
}

#[test]
fn a_late_block_crosses_to_the_dry_signal_and_back() {
    for b in [256, 1024] {
        for depth in [1, 2] {
            for piece in [b, 100] {
                // Alone; at other places in the tone; two in a row; one while the way back still fades.
                for late in [
                    &[10][..],
                    &[11],
                    &[13],
                    &[10, 11],
                    &[10, 12],
                    &[10, 13],
                    &[10, 14],
                ] {
                    check(b, depth, piece, late);
                }
            }
        }
    }
}

#[test]
fn a_programme_that_stops_while_the_dry_signal_sounds_ends_in_silence() {
    for b in [256, 1024] {
        let mut rig = Rig::new(b, 1, true, true);
        let x = |i: usize| if i < 11 * b { tone(i) } else { 0.0 };
        for k in 0..20 {
            rig.block(&x, b, k == 10);
        }
        assert!(rig.out.iter().all(|v| v.abs() <= DRY + 1e-6));
        assert!(rig.out[13 * b..].iter().all(|v| *v == 0.0), "{b}: a tail");
    }
}

#[test]
fn a_depth_change_leaves_no_hole_on_the_monitor_chain() {
    let b = 256;
    let mut rig = Rig::new(b, 1, true, true);
    for k in 0..40 {
        rig.link.depth = if (10..25).contains(&k) { 2 } else { 1 };
        rig.block(&|_| DRY, b, false);
    }
    let quiet = rig.out[b..].iter().fold(1.0f32, |m, v| m.min(*v));
    assert!(quiet >= DRY * 0.5 - 1e-6, "a hole down to {quiet}");
}

#[test]
fn every_other_chain_still_goes_silent_on_a_late_block() {
    for b in [256, 1024] {
        let run = |dry: bool| {
            let mut rig = Rig::new(b, 1, false, dry);
            for k in 0..20 {
                rig.block(&|_| DRY, b, k == 10);
            }
            assert_eq!(rig.counters.dry_passed.load(Relaxed), 0);
            assert_eq!(rig.counters.silenced.load(Relaxed), 1);
            rig.out
        };
        let out = run(false);
        assert_eq!(out, run(true), "the dry line is the monitor chain's alone");
        let wet = DRY * 0.5;
        let n = DECLICK as usize;
        for (i, v) in out.iter().enumerate() {
            // The wet signal; block 11 the ramp from it to silence; block 12 the primed gap; then the fade in.
            let w = match i {
                _ if i < b => 0.0,
                _ if i < 11 * b => wet,
                _ if i < 11 * b + n => wet * (1.0 - (i - 11 * b) as f32 / n as f32),
                _ if i < 13 * b => 0.0,
                _ if i < 13 * b + n => {
                    let k = (i - 13 * b) as f32 / n as f32;
                    wet * (0.5 - 0.5 * (std::f32::consts::PI * k).cos())
                }
                _ => wet,
            };
            assert!((v - w).abs() < 1e-6, "{b} frames: {v} at {i}, not {w}");
        }
    }
}

/// Blocks shorter than the longest one do not divide the FIFO, so its end falls inside a block: the samples go on across
/// it, on the monitor chain and on any other (`--cfg mutant_copy_no_wrap` fails it).
#[test]
fn a_block_across_the_end_of_the_fifo_is_whole() {
    for monitor in [false, true] {
        for piece in [100, 37] {
            let mut rig = Rig::new(256, 1, monitor, monitor);
            rig.b = 100;
            for _ in 0..60 {
                rig.block(&tone, piece, false);
            }
            let d = rig.out.len() - 1_000;
            let delay = (0..=512)
                .find(|k| (0..50).all(|i| rig.out[d + i] == tone(d + i - k) * 0.5))
                .expect("the wet tone");
            for i in 1_500..rig.out.len() {
                assert_eq!(
                    rig.out[i],
                    tone(i - delay) * 0.5,
                    "monitor {monitor}, pieces of {piece}, frame {i}"
                );
            }
        }
    }
}
