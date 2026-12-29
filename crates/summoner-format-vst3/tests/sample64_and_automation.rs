//! Integration tests for VST3 64-bit float (`kSample64`) fallback, auxiliary `kAux` sidechain
//! input, sample-accurate intra-block `IParamValueQueue` parameter offsets, MPE `NoteExpression`,
//! and `DataEvent { kMidiSysEx }`.
#![forbid(unsafe_code)]

#[path = "../../../testkit/plugins/lab_plugins.rs"]
mod lab_plugins;

use summoner_format_vst3::desc::{AUDIO_MODULE_CLASS, Description};
use summoner_proc::{
    Block, BlockExt, NoteExpression, NoteExpressionKind, ParamChange, Plugin, SysExPacket,
    Transport, unwired_channels, with_channels,
};
use summoner_sys::bundle::{Bundle, Format, allowed_root};
use summoner_sys::vst3::Module;

static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn load_desc(bundle_name: &str) -> Description {
    let path = allowed_root(Format::Vst3)
        .expect("VST3 dev root")
        .join(bundle_name);
    let checked = Bundle::check(&path, Format::Vst3).expect("gate");
    let module = Module::open(&checked).expect("open module");
    let class = module
        .classes()
        .into_iter()
        .find(|c| c.category == AUDIO_MODULE_CLASS)
        .expect("audio module class");
    Description::new(class.name, path.display().to_string(), class.cid)
}

#[test]
fn ctxmidi_receives_sorted_sample_accurate_parameter_queue_points() {
    if lab_plugins::absent("ctxmidi_receives_sorted_sample_accurate_parameter_queue_points") {
        return;
    }
    let _serial = serial();
    let desc = load_desc("summoner-lab-ctxmidi.vst3");
    let plugin = summoner_format_vst3::load(&desc, 0, 2).expect("load ctxmidi");
    let mut dsp = plugin.prepare(48_000.0, 64);
    let mut ch = vec![vec![0.0f32; 64], vec![0.0f32; 64]];
    let tr = Transport::default();
    let params = [
        ParamChange::at(0, 0.75, 41),
        ParamChange::at(0, 0.25, 9),
        ParamChange::at(0, 0.50, 23),
    ];
    let ok = with_channels(&mut ch, |channels| {
        dsp.process_extended(
            &mut Block {
                frames: 64,
                channels,
                midi: &[],
                transport: &tr,
            },
            &BlockExt {
                aux_inputs: &[],
                params: &params,
                note_expressions: &[],
                sysex: &[],
            },
        )
    });
    assert!(ok);
    assert_eq!(ch[0][0], 1.0);
    assert_eq!(ch[0][1], 9.0);
    assert!((ch[0][2] - 0.25).abs() < 1e-6);

    assert_eq!(ch[0][3], 1.0);
    assert_eq!(ch[0][4], 23.0);
    assert!((ch[0][5] - 0.50).abs() < 1e-6);

    assert_eq!(ch[0][6], 1.0);
    assert_eq!(ch[0][7], 41.0);
    assert!((ch[0][8] - 0.75).abs() < 1e-6);
}

#[test]
fn sample64_fallback_aux_sidechain_mpe_note_expression_and_sysex() {
    if lab_plugins::absent("sample64_fallback_aux_sidechain_mpe_note_expression_and_sysex") {
        return;
    }
    let _serial = serial();
    let desc = load_desc("summoner-lab-sample64.vst3");
    let plugin =
        summoner_format_vst3::load_with_aux(&desc, 2, 2, 2).expect("load sample64 with aux");
    assert_eq!(plugin.buses().inputs, 2);
    assert_eq!(plugin.buses().aux_inputs, 2);
    assert_eq!(plugin.buses().outputs, 2);

    let mut dsp = plugin.prepare(48_000.0, 64);
    assert_eq!(dsp.io().aux_inputs, 2);

    let mut ch = vec![vec![1.0f32; 64], vec![1.0f32; 64]];
    let mut aux_ch = unwired_channels(2, 64, 0.0);
    aux_ch[0].fill(0.4);
    aux_ch[1].fill(0.8);

    let params = [ParamChange::at(0, 1.0, 0), ParamChange::at(0, 0.5, 16)];
    let exprs = [NoteExpression {
        offset: 32,
        kind: NoteExpressionKind::Brightness,
        note_id: -1,
        channel: 0,
        key: 60,
        value: 0.25,
    }];
    let sysex = [SysExPacket::from_bytes(48, &[0xF0, 0x7D, 10, 0xF7])];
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
                note_expressions: &exprs,
                sysex: &sysex,
            },
        )
    });
    assert!(ok, "kSample64 process succeeded");

    let check = |range: std::ops::Range<usize>, want_l: f32, want_r: f32| {
        for &v in &ch[0][range.clone()] {
            assert!((v - want_l).abs() < 1e-6, "L = {v}, want {want_l}");
        }
        for &v in &ch[1][range] {
            assert!((v - want_r).abs() < 1e-6, "R = {v}, want {want_r}");
        }
    };
    check(0..16, 1.2, 1.4);
    check(16..32, 0.7, 0.9);
    check(32..48, 0.95, 1.15);
    check(48..64, 1.05, 1.25);
}
