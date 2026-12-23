//! `summoner::offline` with the real host program and a real VST3: the lab's gain.
#![forbid(unsafe_code)]

mod common;

use common::*;
use std::time::Instant;
use summoner::offline::{OfflineCancel, OfflineError, OfflinePass, OfflineSpec};
use summoner::supervisor::Config;
use summoner_rt::render::RenderBlock;
use summoner_rt::rt::{Tempo, Transport};

const B: usize = 256;

fn half(blocks: usize) -> [Vec<f32>; 2] {
    let begun = Instant::now();
    let mut spec = OfflineSpec::new(vec![slot(&gain_xml()).unwrap()], blocks * B);
    spec.states = vec![vst3_state(0, 1, &gain_chunk(0.5))];
    let config = Config::new(child_bin(), SR, state_hasher());
    let mut pass = OfflinePass::prepare(config, spec, &OfflineCancel::new()).unwrap();
    let opened = begun.elapsed();
    let [l, r] = input(blocks);
    for at in (0..blocks * B).step_by(B) {
        let clock = Transport::at(at as u64, 0, SR, Tempo::default(), true);
        let input = [&l[at..at + B], &r[at..at + B]];
        pass.render_block(&RenderBlock::new(B, input, &[], &[], clock, false))
            .unwrap();
    }
    let rendered = begun.elapsed();
    let sound = pass.finish().unwrap();
    eprintln!(
        "{blocks} blocks: opened in {opened:?}, rendered in {:?}, finished in {:?}",
        rendered - opened,
        begun.elapsed() - rendered
    );
    assert_eq!(sound.non_finite, 0);
    [sound.left, sound.right]
}

/// Different channels, both signs, zeros; every value and its half are exact.
fn input(blocks: usize) -> [Vec<f32>; 2] {
    [7, 11].map(|k| {
        (0..blocks * B)
            .map(|i| ((i * k % 65) as f32 - 32.0) / 64.0)
            .collect()
    })
}

#[test]
fn a_real_plugin_renders_exactly_and_the_same_twice() {
    if lab_plugins::absent("a_real_plugin_renders_exactly_and_the_same_twice") {
        return;
    }
    for blocks in [4, 4, 2000] {
        let expected = input(blocks).map(|c| c.iter().map(|v| v * 0.5).collect::<Vec<f32>>());
        assert!(half(blocks) == expected, "{blocks} blocks");
    }
}

/// A plugin that is not there: that is what is said, though its state was not taken either.
#[test]
fn a_plugin_that_does_not_load_is_named() {
    let gone = vst3_ref(&scratch("offline-gone").join("gone.vst3"), &[7; 16], "Gone");
    let mut spec = OfflineSpec::new(vec![slot(&gone).unwrap()], B);
    spec.states = vec![vst3_state(0, 1, &gain_chunk(0.5))];
    let config = Config::new(child_bin(), SR, state_hasher());
    let why = OfflinePass::prepare(config, spec, &OfflineCancel::new()).unwrap_err();
    let named = |e: &OfflineError| matches!(e, OfflineError::PluginRefused { slot: 0, name } if name == "Gone");
    assert!(named(&why), "{why:?}");
}
