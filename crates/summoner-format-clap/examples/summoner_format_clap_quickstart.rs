//! Load a CLAP plugin as a slot and run one block through it. The module's descriptors are listed,
//! the first one becomes a slot description (the bundle's absolute path and CLAP plugin id), and
//! `load` gives a `summoner_proc::Plugin`: prepared, it processes a stereo block of a test tone.
//!
//! ```sh
//! tools/build-plugins.sh                                    # the testkit's plugins, once
//! cargo run -p summoner-format-clap --example summoner_format_clap_quickstart [-- <plugin.clap>]
//! ```
//!
//! Only development bundles load (the build's `SUMMONER_DEV_PLUGIN_ROOTS` fence); with no argument
//! it takes the testkit's CLAP gain plugin.
use std::path::PathBuf;

use summoner_format_clap::desc::Description;
use summoner_proc::{Block, Plugin, Transport, with_channels};
use summoner_sys::bundle::{Bundle, Format, allowed_root};
use summoner_sys::clap::Module;

fn main() -> Result<(), String> {
    let bundle = match std::env::args_os().nth(1) {
        Some(p) => PathBuf::from(p),
        None => allowed_root(Format::Clap)
            .ok_or("no development plugin root in this build")?
            .join("summoner-lab-clap.clap"),
    };
    if !bundle.exists() {
        return Ok(());
    }
    let bundle = bundle
        .canonicalize()
        .map_err(|e| format!("{}: {e}", bundle.display()))?;
    let checked = Bundle::check(&bundle, Format::Clap).map_err(|r| format!("refused: {r}"))?;
    let module = Module::open(&checked).map_err(|e| format!("{e:?}"))?;
    let desc_info = module
        .descriptors()
        .into_iter()
        .next()
        .ok_or("the CLAP module has no plugin descriptors")?;
    let desc = Description::new(
        desc_info.name.clone(),
        bundle.display().to_string(),
        desc_info.id,
    );

    let plugin = summoner_format_clap::load(&desc, 2, 2).map_err(|e| e.as_str().to_string())?;
    let mut dsp = plugin.prepare(48_000.0, 512);
    let mut channels: Vec<Vec<f32>> = (0..2)
        .map(|_| (0..64).map(|i| 0.5 * (i as f32 * 0.1).sin()).collect())
        .collect();
    let transport = Transport::default();
    let ok = with_channels(&mut channels, |channels| {
        dsp.process(&mut Block {
            frames: 64,
            channels,
            midi: &[],
            transport: &transport,
        })
    });
    if !ok {
        return Err("the plugin failed the block".into());
    }
    let peak = channels
        .iter()
        .flatten()
        .fold(0.0f32, |m, s| m.max(s.abs()));
    println!(
        "{}: {} parameters, latency {} frames, peak {peak:.4} after one block",
        plugin.name(),
        plugin.param_count(),
        plugin.latency()
    );
    Ok(())
}
