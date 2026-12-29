//! Tests for 16-channel spatial audio, auxiliary sidechain channels, 384 kHz dry-delay capacity,
//! sample-accurate intra-block parameter/expression/SysEx records, and oversized block slicing.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use summoner_proto::layout::{
    Geometry, MAX_CHANNELS, MAX_DRY_LATENCY, MAX_PARAMS, NoteExpression, NoteExpressionKind,
    ParamChange, R_ECHO, R_STATUS, S_FRAMES, S_MIDI_COUNT, S_NOTE_EXPR_COUNT, S_PARAM_COUNT,
    S_SYSEX_COUNT, ST_PROCESSED, SysExEvent,
};
use summoner_rt::render::{RENDER_FLAGS, RenderBlock, RenderConfig, RenderWorker};
use summoner_rt::{
    AudioCounters, BlockEvents, ChainLink, ChainState, Chase, ChildPage, Region, Tempo, Transport,
    Visit,
};

#[test]
fn sixteen_channels_aux_sidechain_and_extended_events_round_trip() {
    let geo = Geometry {
        max_frames: 64,
        ch_in: MAX_CHANNELS,
        ch_out: MAX_CHANNELS,
        aux_in_channels: 2,
        max_midi: 128,
        max_params: MAX_PARAMS,
        tap_slot: summoner_proto::layout::NO_TAP,
    };
    assert_eq!(MAX_CHANNELS, 16);
    assert_eq!(MAX_PARAMS, 256);

    let (region, _) = Region::create(geo, 11, 48_000.0, 0).unwrap();
    let (page, _) = ChildPage::create().unwrap();
    let mut state = ChainState::new(region.instance_id(), 1, 0, 64, 0).with_channels(16);
    let (region, page) = (Arc::new(region), Arc::new(page));
    let link = ChainLink::new(region.clone(), page, 0, 1, false, 0, Arc::from([]));
    let counters = AudioCounters::default();

    let aux0 = vec![0.25f32; 64];
    let aux1 = vec![0.75f32; 64];
    let aux_slices: [&[f32]; 2] = [&aux0, &aux1];
    let params = [
        ParamChange::for_slot(0, 0, 0.25, 0),
        ParamChange::for_slot(0, 255, 0.75, 33),
    ];
    let exprs = [NoteExpression::with_note_id(
        17,
        NoteExpressionKind::Tuning,
        1,
        60,
        99,
        2.5,
    )];
    let sysex_payload = [0xf0, 0x7e, 0x7f, 0x09, 0x01, 0xf7];
    let sysex = [SysExEvent::new(29, &sysex_payload)];

    // Block 1 publishes 16 main channels + 2 aux channels + events; Block 2 collects Block 1's 16-channel output.
    for block in 1..=2u64 {
        let mut bufs: Vec<Vec<f32>> = (0..16)
            .map(|ch| {
                (0..64)
                    .map(|i| (ch as f32 + 1.0) * 0.01 + i as f32 * 0.001)
                    .collect()
            })
            .collect();
        let mut io_refs: Vec<&mut [f32]> = bufs.iter_mut().map(Vec::as_mut_slice).collect();
        let v = Visit {
            block,
            offset: 0,
            len: 64,
            total: 64,
            pos: (block - 1) * 64,
            block_pos: (block - 1) * 64,
            loop_start: 0,
            loop_frames: 0,
            sample_rate: 48_000.0,
            tempo: Tempo::default(),
            playing: true,
            release: false,
        };
        let extra = BlockEvents {
            aux_in: &aux_slices,
            param_changes: &params,
            note_expressions: &exprs,
            sysex: &sysex,
        };
        assert!(state.visit_extended(
            &link,
            &v,
            &mut io_refs,
            &[],
            &extra,
            &[],
            &counters,
            &Chase::NONE,
        ));

        let seq = region.seq().load(Acquire);
        let slot = region.slot(seq);
        assert_eq!(slot.u32(S_PARAM_COUNT).load(Relaxed), 2);
        assert_eq!(slot.read_param(0), params[0]);
        assert_eq!(slot.read_param(1), params[1]);
        assert_eq!(slot.u32(S_NOTE_EXPR_COUNT).load(Relaxed), 1);
        assert_eq!(slot.read_note_expr(0), Some(exprs[0]));
        assert_eq!(slot.u32(S_SYSEX_COUNT).load(Relaxed), 1);
        let sx_pkt = slot.read_sysex(0);
        assert_eq!(sx_pkt.offset, 29);
        assert_eq!(sx_pkt.payload(), &sysex_payload);

        // Peer mixes main[c] + aux[c % 2] into all 16 output channels.
        for c in 0..16 {
            for i in 0..64 {
                let main_v = f32::from_bits(slot.input(c)[i].load(Relaxed));
                let aux_v = f32::from_bits(slot.aux_input(c % 2)[i].load(Relaxed));
                slot.output(c)[i].store((main_v + aux_v).to_bits(), Relaxed);
            }
        }
        slot.u64(R_ECHO).store(seq, Relaxed);
        slot.u32(R_STATUS).store(ST_PROCESSED, Relaxed);
        region.ack().store(seq, Release);

        if block == 2 {
            for (c, ch_buf) in bufs.iter().enumerate() {
                let aux_v = if c % 2 == 0 { 0.25 } else { 0.75 };
                for (i, &got) in ch_buf.iter().enumerate() {
                    let want = (c as f32 + 1.0) * 0.01 + i as f32 * 0.001 + aux_v;
                    assert!(
                        (got - want).abs() < 1e-6,
                        "ch {c} frame {i}: {got} != {want}"
                    );
                }
            }
        }
    }
}

#[test]
fn dry_delay_supports_full_one_second_lookahead_at_384_khz() {
    assert_eq!(MAX_DRY_LATENCY, 384_000);
    let b = 512usize;
    let delay = 384_000usize;
    let (region, _) = Region::create(Geometry::stereo(b as u32), 12, 384_000.0, 0).unwrap();
    let (page, _) = ChildPage::create().unwrap();
    let mut state = ChainState::new(region.instance_id(), 1, 0, b, 32).with_dry_for_rate(384_000.0);
    let (region, page) = (Arc::new(region), Arc::new(page));
    let link = ChainLink::new(
        region.clone(),
        page,
        0,
        1,
        true,
        delay as u32,
        Arc::from([]),
    );
    let counters = AudioCounters::default();

    // Feed an impulse at frame 1000, run past `b + delay`, trigger a late block right when the delayed impulse lands!
    let impulse_at = 1_000usize;
    let expected_at = impulse_at + b + delay;
    let target_block = expected_at / b;
    let total_blocks = target_block + 3;
    let mut line = vec![0.0f32; delay];
    let mut line_pos = 0usize;
    let mut answered = 0u64;
    let mut found_impulse_on_dry = false;

    for blk in 0..total_blocks {
        let base = blk * b;
        let mut l: Vec<f32> = (0..b)
            .map(|i| if base + i == impulse_at { 0.75 } else { 0.0 })
            .collect();
        let mut r = l.clone();
        let v = Visit {
            block: blk as u64 + 1,
            offset: 0,
            len: b,
            total: b,
            pos: 0,
            block_pos: 0,
            loop_start: 0,
            loop_frames: 0,
            sample_rate: 384_000.0,
            tempo: Tempo::default(),
            playing: false,
            release: false,
        };
        // Hold back the answer just before `target_block` so `target_block` plays from the 384 kHz dry delay ring!
        let hold_answer = blk + 1 == target_block || blk == target_block;
        state.visit(&link, &v, [&mut l, &mut r], &[], &[], &counters);
        if blk == target_block {
            let idx = expected_at - base;
            assert!(
                (l[idx] - 0.75).abs() < 1e-5,
                "impulse at 384k lookahead landed at exact frame {expected_at} with amplitude {}",
                l[idx]
            );
            found_impulse_on_dry = true;
        }
        if !hold_answer {
            let seq = region.seq().load(Acquire);
            while answered < seq {
                answered += 1;
                let slot = region.slot(answered);
                for i in 0..b {
                    let x = f32::from_bits(slot.input(0)[i].load(Relaxed));
                    let y = line[line_pos];
                    line[line_pos] = x * 0.5;
                    line_pos = (line_pos + 1) % delay;
                    slot.output(0)[i].store(y.to_bits(), Relaxed);
                    slot.output(1)[i].store(y.to_bits(), Relaxed);
                }
                slot.u64(R_ECHO).store(answered, Relaxed);
                slot.u32(R_STATUS).store(ST_PROCESSED, Relaxed);
                region.ack().store(answered, Release);
            }
        }
    }
    assert!(found_impulse_on_dry);
    assert!(counters.dry_passed.load(Relaxed) > 0);
}

#[test]
fn oversized_render_block_slices_into_chunks_and_adjusts_offsets() {
    let geo = Geometry {
        max_frames: 64,
        ch_in: 4,
        ch_out: 4,
        aux_in_channels: 1,
        ..Geometry::stereo(64)
    };
    let (region, _) = Region::create(geo, 13, 48_000.0, RENDER_FLAGS).unwrap();
    let (page, _) = ChildPage::create().unwrap();
    let region = Arc::new(region);
    let page = Arc::new(page);
    let link = Arc::new(ChainLink::new(
        region.clone(),
        page,
        0,
        1,
        false,
        0,
        Arc::from([]),
    ));

    let stop = Arc::new(AtomicBool::new(false));
    let stop_peer = stop.clone();
    let reg_peer = region.clone();
    let recorded = Arc::new(std::sync::Mutex::new(Vec::new()));
    let rec_peer = recorded.clone();

    let peer = std::thread::spawn(move || {
        let mut done = 0u64;
        while !stop_peer.load(Acquire) {
            let seq = reg_peer.seq().load(Acquire);
            if seq > done {
                for s in done + 1..=seq {
                    let slot = reg_peer.slot(s);
                    let frames = slot.u32(S_FRAMES).load(Relaxed) as usize;
                    let nm = slot.u32(S_MIDI_COUNT).load(Relaxed) as usize;
                    let np = slot.u32(S_PARAM_COUNT).load(Relaxed) as usize;
                    let ne = slot.u32(S_NOTE_EXPR_COUNT).load(Relaxed) as usize;
                    let ns = slot.u32(S_SYSEX_COUNT).load(Relaxed) as usize;
                    let midi_offs: Vec<u32> =
                        (0..nm).map(|i| slot.midi(i)[0].load(Relaxed)).collect();
                    let param_offs: Vec<(u32, f32, u32)> = (0..np)
                        .map(|i| {
                            let p = slot.read_param(i);
                            (p.id, p.value, p.offset)
                        })
                        .collect();
                    let expr_offs: Vec<u32> = (0..ne)
                        .filter_map(|i| slot.read_note_expr(i).map(|e| e.offset))
                        .collect();
                    let sysex_offs: Vec<u32> = (0..ns).map(|i| slot.read_sysex(i).offset).collect();
                    rec_peer
                        .lock()
                        .unwrap()
                        .push((frames, midi_offs, param_offs, expr_offs, sysex_offs));
                    for c in 0..4 {
                        for i in 0..frames {
                            let x = f32::from_bits(slot.input(c)[i].load(Relaxed));
                            let sc = f32::from_bits(slot.aux_input(0)[i].load(Relaxed));
                            slot.output(c)[i].store((x * 2.0 + sc).to_bits(), Relaxed);
                        }
                    }
                    slot.u64(R_ECHO).store(s, Relaxed);
                    slot.u32(R_STATUS).store(ST_PROCESSED, Relaxed);
                    reg_peer.ack().store(s, Release);
                    let _ = reg_peer.ack_waker().wake();
                }
                done = seq;
            } else {
                let _ = reg_peer.seq_waker().wait(
                    seq,
                    Some(std::time::Instant::now() + std::time::Duration::from_millis(5)),
                );
            }
        }
    });

    // Pass 160 frames (> max_frames = 64) -> sliced into 64 + 64 + 32!
    let total = 160usize;
    let ins: Vec<Vec<f32>> = (0..4)
        .map(|c| (0..total).map(|i| (c * 1000 + i) as f32).collect())
        .collect();
    let in_refs: Vec<&[f32]> = ins.iter().map(Vec::as_slice).collect();
    let aux = vec![0.5f32; total];
    let aux_refs: [&[f32]; 1] = [&aux];
    let midi = [
        (5u32, [0x90, 60, 100]),
        (70u32, [0x90, 64, 100]),
        (140u32, [0x80, 60, 0]),
    ];
    let param_changes = [
        ParamChange::at(1, 0.25, 10),
        ParamChange::at(1, 0.5, 64),
        ParamChange::at(1, 0.75, 159),
    ];
    let exprs = [NoteExpression::new(
        130,
        NoteExpressionKind::Brightness,
        0,
        60,
        0.8,
    )];
    let sx_bytes = [0xf0, 0x01, 0x02, 0xf7];
    let sysex = [SysExEvent::new(66, &sx_bytes)];

    let mut worker = RenderWorker::new(link, RenderConfig::default()).unwrap();
    let block = RenderBlock::new(
        total,
        [&ins[0], &ins[1]],
        &midi,
        &[],
        Transport::at(0, 0, 48_000.0, Tempo::default(), true),
        false,
    )
    .with_channels_in(&in_refs)
    .with_aux_input(&aux_refs)
    .with_param_changes(&param_changes)
    .with_note_expressions(&exprs)
    .with_sysex(&sysex);

    let mut outs: Vec<Vec<f32>> = (0..4).map(|_| vec![0.0f32; total]).collect();
    let mut out_refs: Vec<&mut [f32]> = outs.iter_mut().map(Vec::as_mut_slice).collect();
    let cancel = AtomicBool::new(false);
    let outcome = worker
        .block_channels(&block, &mut out_refs, &cancel)
        .expect("oversized block sliced and rendered");
    assert_eq!(outcome.seq, 3);

    stop.store(true, Release);
    let _ = region.seq_waker().wake();
    peer.join().unwrap();

    for (c, ch) in outs.iter().enumerate().take(4) {
        for (i, &got) in ch.iter().enumerate().take(total) {
            let want = (c * 1000 + i) as f32 * 2.0 + 0.5;
            assert_eq!(got, want, "ch {c} frame {i}");
        }
    }

    let chunks = recorded.lock().unwrap();
    assert_eq!(chunks.len(), 3);
    // Chunk 0: frames 0..64 (len 64)
    assert_eq!(chunks[0].0, 64);
    assert_eq!(chunks[0].1, vec![5]);
    assert_eq!(chunks[0].2, vec![(1, 0.25, 10)]);
    assert!(chunks[0].3.is_empty());
    assert!(chunks[0].4.is_empty());
    // Chunk 1: frames 64..128 (len 64) -> offsets 70->6, 64->0, 66->2
    assert_eq!(chunks[1].0, 64);
    assert_eq!(chunks[1].1, vec![6]);
    assert_eq!(chunks[1].2, vec![(1, 0.5, 0)]);
    assert!(chunks[1].3.is_empty());
    assert_eq!(chunks[1].4, vec![2]);
    // Chunk 2: frames 128..160 (len 32) -> offsets 140->12, 159->31, 130->2
    assert_eq!(chunks[2].0, 32);
    assert_eq!(chunks[2].1, vec![12]);
    assert_eq!(chunks[2].2, vec![(1, 0.75, 31)]);
    assert_eq!(chunks[2].3, vec![2]);
    assert!(chunks[2].4.is_empty());
}
