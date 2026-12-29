//! Sample-accurate intra-block parameter automation test for Audio Units via zero-allocation
//! sub-block splitting at `ParamChange` sample offsets.
#![forbid(unsafe_code)]

#[path = "../../../testkit/plugins/lab_plugins.rs"]
mod lab_plugins;

use summoner_format_au::desc::Description;
use summoner_proc::{Block, BlockExt, ParamChange, Plugin, Transport, with_channels};
use summoner_sys::bundle::{Format, allowed_root};

#[test]
fn intra_block_param_offsets_split_au_renders_at_exact_sample_boundaries() {
    if lab_plugins::absent("intra_block_param_offsets_split_au_renders_at_exact_sample_boundaries")
    {
        return;
    }
    let path = allowed_root(Format::Au)
        .expect("AU dev root")
        .join("summoner-lab-gain.component")
        .display()
        .to_string();
    let codes = [
        u32::from_be_bytes(*b"aufx"),
        u32::from_be_bytes(*b"SLgn"),
        u32::from_be_bytes(*b"SaSL"),
    ];
    let desc = Description::new("Summoner Lab Gain".into(), path, codes);
    let plugin = summoner_format_au::load(&desc, 2, 2).expect("load AU gain");
    let mut dsp = plugin.prepare(48_000.0, 64);

    let mut ch = vec![vec![1.0f32; 64], vec![1.0f32; 64]];
    let params = [
        ParamChange::at(0, 1.0, 0),
        ParamChange::at(0, 0.5, 16),
        ParamChange::at(0, 0.25, 40),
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
                aux_inputs: &[],
                params: &params,
                note_expressions: &[],
                sysex: &[],
            },
        )
    });
    assert!(ok);
    for &v in &ch[0][0..16] {
        assert!((v - 1.0).abs() < 1e-6, "{v}");
    }
    for &v in &ch[0][16..40] {
        assert!((v - 0.5).abs() < 1e-6, "{v}");
    }
    for &v in &ch[0][40..64] {
        assert!((v - 0.25).abs() < 1e-6, "{v}");
    }
}
