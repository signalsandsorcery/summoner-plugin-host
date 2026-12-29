//! End-to-end `summoner-host` child process tests for clean-room CLAP hosting, 16-channel spatial
//! audio, auxiliary sidechain input, sample-accurate intra-block parameter automation, MPE
//! `NoteExpression`, bounded `SysEx`, VST3 `kSample64` fallback, and oversized block slicing.
#![forbid(unsafe_code)]

mod common;

use common::*;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use summoner::supervisor::{Command, Event, SlotState};
use summoner_proto::codec::Role;
use summoner_proto::layout::{
    Geometry, NoteExpression, NoteExpressionKind, ParamChange, SysExEvent,
};
use summoner_proto::plugin::PluginRef;
use summoner_proto::state_blob::{self, Blob};
use summoner_rt::render::{RenderBlock, RenderConfig, RenderWorker};
use summoner_rt::rt::{Tempo, Transport};

#[test]
fn clap_gain_sidechain_intra_block_automation_mpe_sysex_state_and_oversized_slicing() {
    if lab_plugins::absent(
        "clap_gain_sidechain_intra_block_automation_mpe_sysex_state_and_oversized_slicing",
    ) {
        return;
    }
    let clap_path = lab_plugins::at("clap/summoner-lab-clap.clap");
    let pref = PluginRef::clap(
        clap_path.display().to_string(),
        "org.summoner.lab.clap.gain",
        "Summoner Lab CLAP Gain",
    )
    .expect("CLAP PluginRef");
    let pref_json = serde_json::to_string(&pref).unwrap();

    let mut rig = Rig::start("clap-e2e");
    let mut sp = spec(&[&pref_json]);
    sp.role = Role::Render;
    // Region max_frames = 64, stereo main + stereo auxiliary sidechain!
    sp.geometry = Geometry {
        max_frames: 64,
        ch_in: 2,
        ch_out: 2,
        aux_in_channels: 2,
        ..Geometry::stereo(64)
    };
    rig.send(Command::Load {
        key: 901,
        spec: sp,
        states: vec![],
    });
    let link = match rig.wait(|e| {
        matches!(
            e,
            Event::ChainReady { key: 901, .. } | Event::ChainDown { key: 901, .. }
        )
    }) {
        Event::ChainReady { link, slots, .. } => {
            assert_eq!(
                slots[0].latency, 8,
                "CLAP initial latency reported on ChainReady"
            );
            link
        }
        other => panic!("unexpected event: {other:?}"),
    };

    // Pass an OVERSIZED 160-frame render block over a 64-frame region (`64 + 64 + 32` chunks),
    // with intra-block parameter changes, MPE NoteExpression, SysEx, and auxiliary sidechain!
    let frames = 160usize;
    let in_l = vec![1.0f32; frames];
    let in_r = vec![1.0f32; frames];
    let aux_l = vec![0.2f32; frames];
    let aux_r = vec![0.4f32; frames];

    // Offsets across chunk 0 (0..64), chunk 1 (64..128), and chunk 2 (128..160):
    // - offset 20 (chunk 0 + 20): Gain norm 0.25 -> plain 0.5, Sidechain Mix norm 1.0 -> 1.0
    // - offset 80 (chunk 1 + 16): MPE Brightness = 0.25
    // - offset 140 (chunk 2 + 12): SysEx [0xF0, 0x7D, 15, 0xF7] -> +0.15
    let params = [
        ParamChange::for_slot(0, 0, 0.25, 20),
        ParamChange::for_slot(0, 1, 1.0, 20),
    ];
    let exprs = [NoteExpression::new(
        80,
        NoteExpressionKind::Brightness,
        0,
        60,
        0.25,
    )];
    let sysex_bytes = [0xF0u8, 0x7D, 15, 0xF7];
    let sysex = [SysExEvent::new(140, &sysex_bytes)];

    let mut out_l = vec![0.0f32; frames];
    let mut out_r = vec![0.0f32; frames];
    let mut out_slices: [&mut [f32]; 2] = [&mut out_l, &mut out_r];
    let clock = Transport::at(0, 0, SR, Tempo::default(), true);
    let aux_slices: [&[f32]; 2] = [&aux_l, &aux_r];
    let block = RenderBlock::new(frames, [&in_l, &in_r], &[], &[], clock, false)
        .with_aux_input(&aux_slices)
        .with_param_changes(&params)
        .with_note_expressions(&exprs)
        .with_sysex(&sysex);

    let cancel = AtomicBool::new(false);
    let mut worker = RenderWorker::new(link, RenderConfig::default()).expect("render worker");
    worker
        .block_channels(&block, &mut out_slices, &cancel)
        .expect("oversized CLAP render block succeeded");

    // Verify exact sample-accurate transitions across all three sliced chunks!
    let check = |range: std::ops::Range<usize>, want_l: f32, want_r: f32| {
        for &v in &out_l[range.clone()] {
            assert!((v - want_l).abs() < 1e-6, "L = {v}, want {want_l}");
        }
        for &v in &out_r[range] {
            assert!((v - want_r).abs() < 1e-6, "R = {v}, want {want_r}");
        }
    };
    check(0..20, 1.0, 1.0);
    check(20..80, 0.7, 0.9);
    check(80..140, 0.95, 1.15);
    check(140..160, 1.10, 1.30);

    // Verify state capture returns a valid `Blob::Clap` state blob and re-applies cleanly!
    rig.send(Command::GetState { key: 901, slot: 0 });
    let captured = match rig.wait(|e| {
        matches!(
            e,
            Event::StateRead {
                key: 901,
                slot: 0,
                ..
            }
        )
    }) {
        Event::StateRead { blob, .. } => blob,
        other => panic!("expected CLAP state: {other:?}"),
    };
    match state_blob::decode(&captured).expect("valid Blob::Clap") {
        Blob::Clap { state } => assert!(!state.is_empty(), "non-empty CLAP state bytes"),
        other => panic!("expected Blob::Clap, got {other:?}"),
    }
    rig.send(Command::SetState {
        key: 901,
        state: SlotState::new(0, 1, Arc::clone(&captured)),
    });
    match rig.wait(|e| {
        matches!(
            e,
            Event::StateApplied {
                key: 901,
                generation: 1,
                ..
            }
        )
    }) {
        Event::StateApplied { ok, .. } => assert!(ok, "Blob::Clap applied"),
        other => panic!("expected StateApplied: {other:?}"),
    }
}

#[test]
fn spatial_16_channel_clap_and_vst3_sample64_run_through_summoner_host() {
    if lab_plugins::absent("spatial_16_channel_clap_and_vst3_sample64_run_through_summoner_host") {
        return;
    }
    let mut rig = Rig::start("spatial16-and-sample64");
    let cancel = AtomicBool::new(false);
    let clock = Transport::at(0, 0, SR, Tempo::default(), true);

    // 1. 16-channel 64-bit CLAP chain through `summoner-host`.
    let clap_path = lab_plugins::at("clap/summoner-lab-clap.clap");
    let spatial_ref = PluginRef::clap(
        clap_path.display().to_string(),
        "org.summoner.lab.clap.spatial16",
        "Summoner Lab CLAP Spatial 16",
    )
    .unwrap();
    let spatial_json = serde_json::to_string(&spatial_ref).unwrap();
    let mut sp16 = spec(&[&spatial_json]).with_rounded_frames();
    sp16.role = Role::Render;
    sp16.geometry = Geometry {
        max_frames: 64,
        ch_in: 16,
        ch_out: 16,
        aux_in_channels: 0,
        ..Geometry::stereo(64)
    };
    rig.send(Command::Load {
        key: 902,
        spec: sp16,
        states: vec![],
    });
    let link16 = match rig.wait(|e| {
        matches!(
            e,
            Event::ChainReady { key: 902, .. } | Event::ChainDown { key: 902, .. }
        )
    }) {
        Event::ChainReady { link, .. } => link,
        other => panic!("unexpected event: {other:?}"),
    };

    let ins16: Vec<Vec<f32>> = (0..16).map(|_| vec![1.0f32; 64]).collect();
    let in_refs: Vec<&[f32]> = ins16.iter().map(Vec::as_slice).collect();
    let mut outs16: Vec<Vec<f32>> = (0..16).map(|_| vec![0.0f32; 64]).collect();
    let mut out_refs: Vec<&mut [f32]> = outs16.iter_mut().map(Vec::as_mut_slice).collect();

    let blk16 = RenderBlock::new(
        64,
        [ins16[0].as_slice(), ins16[1].as_slice()],
        &[],
        &[],
        clock,
        false,
    )
    .with_channels_in(&in_refs);
    let mut worker16 = RenderWorker::new(link16, RenderConfig::default()).expect("worker 16");
    worker16
        .block_channels(&blk16, &mut out_refs, &cancel)
        .expect("16-channel spatial render succeeded");

    for (c, line) in outs16.iter().enumerate() {
        let want = (c + 1) as f32 / 16.0;
        for &s in line {
            assert!((s - want).abs() < 1e-6, "ch {c}: got {s}, want {want}");
        }
    }

    // 2. VST3 `kSample64` fallback + `kAux` sidechain + intra-block automation through `summoner-host`.
    let vst3_path = lab_plugins::at("vst3/summoner-lab-sample64.vst3");
    let s64_ref = PluginRef::vst3(
        vst3_path.display().to_string(),
        "5341534c4c4142010000005000000056",
        "Summoner Lab Sample64",
    )
    .unwrap();
    let s64_json = serde_json::to_string(&s64_ref).unwrap();
    let mut sp64 = spec(&[&s64_json]);
    sp64.role = Role::Render;
    sp64.geometry = Geometry {
        max_frames: 64,
        ch_in: 2,
        ch_out: 2,
        aux_in_channels: 2,
        ..Geometry::stereo(64)
    };
    rig.send(Command::Load {
        key: 903,
        spec: sp64,
        states: vec![],
    });
    let link64 = match rig.wait(|e| {
        matches!(
            e,
            Event::ChainReady { key: 903, .. } | Event::ChainDown { key: 903, .. }
        )
    }) {
        Event::ChainReady { link, .. } => link,
        other => panic!("unexpected event: {other:?}"),
    };

    let main_in = [vec![1.0f32; 64], vec![1.0f32; 64]];
    let aux_in = [vec![0.4f32; 64], vec![0.8f32; 64]];
    let p_changes = [
        ParamChange::for_slot(0, 0, 1.0, 0),
        ParamChange::for_slot(0, 0, 0.5, 24),
    ];
    let mut s64_out = [vec![0.0f32; 64], vec![0.0f32; 64]];
    let [o0, o1] = &mut s64_out;
    let mut s64_out_refs: [&mut [f32]; 2] = [o0.as_mut_slice(), o1.as_mut_slice()];
    let aux_in_slices: [&[f32]; 2] = [aux_in[0].as_slice(), aux_in[1].as_slice()];
    let blk64 = RenderBlock::new(
        64,
        [main_in[0].as_slice(), main_in[1].as_slice()],
        &[],
        &[],
        clock,
        false,
    )
    .with_aux_input(&aux_in_slices)
    .with_param_changes(&p_changes);
    let mut worker64 = RenderWorker::new(link64, RenderConfig::default()).expect("worker 64");
    worker64
        .block_channels(&blk64, &mut s64_out_refs, &cancel)
        .expect("VST3 sample64 render succeeded");

    let check64 = |range: std::ops::Range<usize>, want_l: f32, want_r: f32| {
        for &v in &s64_out[0][range.clone()] {
            assert!((v - want_l).abs() < 1e-6, "L = {v}");
        }
        for &v in &s64_out[1][range] {
            assert!((v - want_r).abs() < 1e-6, "R = {v}");
        }
    };
    check64(0..24, 1.2, 1.4);
    check64(24..64, 0.7, 0.9);
}
