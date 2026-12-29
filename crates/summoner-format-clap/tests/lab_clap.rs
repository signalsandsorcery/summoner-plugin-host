//! Clean-room CLAP 1.2 hosting integration tests over the in-tree `summoner-lab-clap.clap`
//! bundle and flat `.clap` library fixtures.
#![forbid(unsafe_code)]

#[path = "../../../testkit/plugins/lab_plugins.rs"]
mod lab_plugins;

use summoner_format_clap::desc::Description;
use summoner_proc::{
    Block, BlockExt, MidiEvent, NoteExpression, NoteExpressionKind, ParamChange, Plugin, StateKind,
    SysExPacket, Transport, unwired_channels, with_channels,
};
use summoner_proto::state_blob::{self, Blob};
use summoner_sys::bundle::{Bundle, Format, allowed_root};
use summoner_sys::clap::Module;

static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn clap_bundle_path(file: &str) -> String {
    allowed_root(Format::Clap)
        .expect("CLAP dev plugin root")
        .join(file)
        .display()
        .to_string()
}

fn images_clean() {
    if let Err(bad) = summoner_sys::bundle::process_images_clean() {
        panic!("non-lab, non-system images in the process: {bad:?}");
    }
}

#[test]
fn discovery_sample_accurate_automation_sidechain_mpe_sysex_and_state() {
    if lab_plugins::absent("discovery_sample_accurate_automation_sidechain_mpe_sysex_and_state") {
        return;
    }
    let _serial = serial();

    let mut files = vec!["summoner-lab-clap.clap"];
    if cfg!(target_os = "macos") {
        files.push("summoner-lab-clap-flat.clap");
    }

    for file in files {
        let path = clap_bundle_path(file);
        let checked = Bundle::check(std::path::Path::new(&path), Format::Clap).expect("gate ok");
        let module = Module::open(&checked).expect("open CLAP module");
        let descs = module.descriptors();
        assert_eq!(descs.len(), 2, "{file}: {descs:?}");
        assert_eq!(descs[0].id, "org.summoner.lab.clap.gain");
        assert_eq!(descs[0].name, "Summoner Lab CLAP Gain");
        assert_eq!(descs[1].id, "org.summoner.lab.clap.spatial16");

        let desc = Description::new(
            "Summoner Lab CLAP Gain",
            path.clone(),
            "org.summoner.lab.clap.gain",
        );
        let plugin = summoner_format_clap::load_with_aux(&desc, 2, 2, 2).expect("load CLAP gain");
        assert_eq!(plugin.name(), "Summoner Lab CLAP Gain");
        assert_eq!(plugin.param_count(), 3);
        assert_eq!(plugin.param_name(0), "Gain");
        assert_eq!(plugin.param_name(1), "Sidechain Mix");
        assert_eq!(plugin.param_name(2), "Latency Frames");
        assert_eq!(plugin.latency(), 8);
        assert_eq!(plugin.tail(), 16);
        assert_eq!(plugin.state_kind(), StateKind::Clap);

        let mut dsp = plugin.prepare(48_000.0, 64);
        assert_eq!(dsp.io().inputs, 2);
        assert_eq!(dsp.io().aux_inputs, 2);
        assert_eq!(dsp.io().outputs, 2);

        // 1. Sample-accurate intra-block parameter automation + auxiliary sidechain bus.
        // Param 0 ("Gain") range is 0..2.0 (norm 0.5 = 1.0, norm 0.25 = 0.5, norm 0.75 = 1.5).
        // Param 1 ("Sidechain Mix") range is 0..1.0 (norm 1.0 = 1.0).
        let mut ch = vec![vec![1.0f32; 64], vec![1.0f32; 64]];
        let mut aux_ch = unwired_channels(2, 64, 0.0);
        aux_ch[0].fill(0.2);
        aux_ch[1].fill(0.4);
        let params = [
            ParamChange::at(1, 1.0, 20),
            ParamChange::at(0, 0.25, 16),
            ParamChange::at(0, 0.75, 48),
        ];
        let tr = Transport::default();
        let ok = with_channels(&mut ch, |channels| {
            dsp.process_extended(
                &mut Block {
                    frames: 64,
                    channels,
                    midi: &[],
                    transport: &tr,
                },
                &BlockExt {
                    aux_inputs: &aux_ch,
                    params: &params,
                    note_expressions: &[],
                    sysex: &[],
                },
            )
        });
        assert!(ok);
        let check_lr = |range: std::ops::Range<usize>, want_l: f32, want_r: f32| {
            for &v in &ch[0][range.clone()] {
                assert!((v - want_l).abs() < 1e-6, "{v}");
            }
            for &v in &ch[1][range] {
                assert!((v - want_r).abs() < 1e-6, "{v}");
            }
        };
        check_lr(0..16, 1.0, 1.0);
        check_lr(16..20, 0.5, 0.5);
        check_lr(20..48, 0.7, 0.9);
        check_lr(48..64, 1.7, 1.9);

        // 2. MPE NoteExpression (Brightness + Pressure + Tuning) and SysEx at intra-block offsets.
        let mut ch2 = vec![vec![0.0f32; 64], vec![0.0f32; 64]];
        let midi = [MidiEvent::short(0, [0x90, 60, 100])];
        let reset_params = [ParamChange::at(0, 0.5, 0), ParamChange::at(1, 0.0, 0)];
        let exprs = [
            NoteExpression {
                offset: 8,
                kind: NoteExpressionKind::Brightness,
                note_id: -1,
                channel: 0,
                key: 60,
                value: 0.25,
            },
            NoteExpression {
                offset: 24,
                kind: NoteExpressionKind::Tuning,
                note_id: -1,
                channel: 0,
                key: 60,
                // +60 semitones -> +60 / 120 = +0.5 offset in fixture
                value: 60.0,
            },
            NoteExpression {
                offset: 32,
                kind: NoteExpressionKind::Pressure,
                note_id: -1,
                channel: 0,
                key: 60,
                // 0.4 * 0.5 = +0.2 offset in fixture
                value: 0.4,
            },
        ];
        let sysex = [SysExPacket::from_bytes(48, &[0xF0, 0x7D, 15, 0xF7])];
        let ok = with_channels(&mut ch2, |channels| {
            dsp.process_extended(
                &mut Block {
                    frames: 64,
                    channels,
                    midi: &midi,
                    transport: &tr,
                },
                &BlockExt {
                    aux_inputs: &[],
                    params: &reset_params,
                    note_expressions: &exprs,
                    sysex: &sysex,
                },
            )
        });
        assert!(ok);
        let check_l = |range: std::ops::Range<usize>, want: f32| {
            for &v in &ch2[0][range] {
                assert!((v - want).abs() < 1e-6, "{v}");
            }
        };
        check_l(0..8, 0.0);
        check_l(8..24, 0.25);
        check_l(24..32, 0.75);
        check_l(32..48, 0.95);
        check_l(48..64, 1.10);

        // 3. State save / Blob::Clap round-trip onto a fresh instance.
        drop(dsp);
        let chunks = plugin.get_state_chunks().expect("CLAP state chunks");
        let raw_state = chunks.first.as_deref().expect("CLAP chunk");
        let encoded =
            state_blob::encode(&Blob::Clap { state: raw_state }).expect("encode Blob::Clap");
        match state_blob::decode(&encoded).expect("decode Blob::Clap") {
            Blob::Clap { state } => {
                let restored = summoner_format_clap::load(&desc, 2, 2).expect("fresh CLAP");
                assert_eq!(
                    restored.set_state_chunks(Some(state), None),
                    summoner_proc::SetOutcome::Applied
                );
                let mut rdsp = restored.prepare(48_000.0, 32);
                let mut test_ch = vec![vec![0.0f32; 32], vec![0.0f32; 32]];
                let ok = with_channels(&mut test_ch, |channels| {
                    rdsp.process(&mut Block {
                        frames: 32,
                        channels,
                        midi: &[],
                        transport: &tr,
                    })
                });
                assert!(ok);
                // Restored sysex_tag = 15 -> +0.15 output offset at zero input!
                assert!((test_ch[0][0] - 0.15).abs() < 1e-6, "{}", test_ch[0][0]);
            }
            other => panic!("unexpected blob: {other:?}"),
        }
    }

    images_clean();
}

#[test]
fn spatial_16_channel_64bit_clap_processes_all_16_channels() {
    if lab_plugins::absent("spatial_16_channel_64bit_clap_processes_all_16_channels") {
        return;
    }
    let _serial = serial();
    let path = clap_bundle_path("summoner-lab-clap.clap");
    let desc = Description::new(
        "Summoner Lab CLAP Spatial 16",
        path,
        "org.summoner.lab.clap.spatial16",
    );
    let plugin = summoner_format_clap::load(&desc, 16, 16).expect("load 16-ch spatial CLAP");
    assert!(plugin.ports().uses_f64);
    assert_eq!(plugin.ports().main_inputs, 16);
    assert_eq!(plugin.ports().main_outputs, 16);

    let mut dsp = plugin.prepare(48_000.0, 64);
    let mut ch: Vec<Vec<f32>> = (0..16).map(|_| vec![1.0f32; 64]).collect();
    let tr = Transport::default();
    let ok = with_channels(&mut ch, |channels| {
        dsp.process(&mut Block {
            frames: 64,
            channels,
            midi: &[],
            transport: &tr,
        })
    });
    assert!(ok);
    for (c, line) in ch.iter().enumerate() {
        let expected = (c + 1) as f32 / 16.0;
        for &s in line {
            assert!(
                (s - expected).abs() < 1e-6,
                "ch {c}: got {s}, expected {expected}"
            );
        }
    }
    images_clean();
}
