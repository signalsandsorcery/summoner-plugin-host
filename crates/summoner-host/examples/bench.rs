//! What hosting plugins in another process costs: start, exchange, scaling, dropouts and offline speed.
//!
//! ```sh
//! cargo build --release -p summoner-host
//! cargo run --release -p summoner-host --example bench -- target/release/summoner-host [<bundle.vst3> <class id>] \
//!     [--seconds 10] [--rate 48000]
//! ```
//!
//! It opens no audio device: it plays the callback's part itself, a block every block period. With no plugin named, every
//! chain holds one empty slot, so the figures are the exchange alone, with no signal processing. Each line is one JSON
//! object:
//!
//! - `start`: from the call that starts the supervisor until the host program answered, and until a chain can play.
//! - `live`: N chains at one block size. `callback_us` is the time the audio callback spends on them (writing the block,
//!   ringing, mixing what came back). `round_trip_us` ends when the last chain has answered, and `round_trip_of_period`
//!   is its 99th percentile as a part of the block period: what it leaves is what plugins may use. `late` counts chain
//!   blocks that were not ready when the next callback wanted them: the dropouts.
//! - `offline`: how many seconds of sound one second gives, with 1 and with 8 plugins in the chain.
//!
//! The callback's part runs on an ordinary thread that watches the clock without sleeping, so leave a processor free for
//! it and stop other work. `overslept` counts the blocks at which the system had taken that thread off the processor: a run
//! with many says little. Figures of different machines or power settings don't compare.
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

use runecraft_contracts::digest::NoStateHash;
use summoner::offline::{OfflineCancel, OfflinePass, OfflineSpec};
use summoner::supervisor::{Bridge, ChainSpec, Command, Config, Event};
use summoner_proto::codec::Role;
use summoner_proto::layout::Geometry;
use summoner_proto::plugin::PluginRef;
use summoner_rt::render::RenderBlock;
use summoner_rt::rt::{AudioCounters, ChainLink, Tempo, Transport};

/// The rate unless `--rate` gives one (the shared driver reads it too).
const SR: f64 = 48_000.0;
#[path = "../tests/common/drive.rs"]
mod drive;
use drive::{Bridged, Drive, Input};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

struct Setup {
    program: String,
    plugin: Option<PluginRef>,
    seconds: u64,
    rate: f64,
}

fn main() -> Outcome<()> {
    let setup = setup()?;
    println!(
        r#"{{"bench":"machine","os":"{}","arch":"{}","threads":{},"debug_build":{},"rate":{},"plugin":{}}}"#,
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::thread::available_parallelism()?,
        cfg!(debug_assertions),
        setup.rate,
        setup.plugin.is_some(),
    );
    start(&setup)?;
    for block in [64, 128, 512] {
        live(&setup, 1, block)?;
    }
    for chains in [4, 16, 64] {
        live(&setup, chains, 128)?;
    }
    if let Some(plugin) = &setup.plugin {
        for plugins in [1, 8] {
            offline(&setup, plugin, plugins)?;
        }
    }
    Ok(())
}

fn setup() -> Outcome<Setup> {
    let (mut seconds, mut rate, mut named) = (10, SR, Vec::new());
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--seconds" => seconds = value()?.parse()?,
            "--rate" => rate = value()?.parse()?,
            _ => named.push(arg),
        }
    }
    let plugin = match named.as_slice() {
        [_] => None,
        [_, bundle, class] => Some(PluginRef::vst3(bundle.clone(), class.clone(), "plugin")?),
        _ => {
            return Err("usage: bench <host program> [<bundle.vst3> <class id>] [--seconds 10] [--rate 48000]".into());
        }
    };
    if seconds == 0 || !(8_000.0..=384_000.0).contains(&rate) {
        return Err("--seconds from 1, --rate from 8000 to 384000".into());
    }
    Ok(Setup {
        program: named.swap_remove(0),
        plugin,
        seconds,
        rate,
    })
}

/// The middle, the 99th percentile and the largest of some times, in microseconds.
struct Spread([f64; 3]);

impl Spread {
    fn of(mut times: Vec<Duration>) -> Spread {
        times.sort_unstable();
        let at = |q: f64| {
            let i = ((times.len() - 1) as f64 * q).ceil() as usize;
            times[i].as_secs_f64() * 1e6
        };
        Spread([at(0.5), at(0.99), at(1.0)])
    }
}

impl std::fmt::Display for Spread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [p50, p99, max] = self.0;
        write!(f, r#"{{"p50":{p50:.1},"p99":{p99:.1},"max":{max:.1}}}"#)
    }
}

impl Setup {
    fn config(&self) -> Config {
        Config::new(
            self.program.clone().into(),
            self.rate,
            Arc::new(NoStateHash),
        )
    }

    fn bridge(&self) -> Outcome<(Bridge, Receiver<Event>)> {
        let config = self.config();
        let (tx, events) = sync_channel(config.event_bound);
        Ok((Bridge::start(config, tx)?, events))
    }

    /// Asks for `count` chains, spread over the host program's four chain threads.
    fn load(&self, bridge: &Bridge, count: usize, block: usize) -> Outcome<()> {
        for key in 0..count as u64 {
            let mut spec = ChainSpec::new(
                Geometry::stereo(block as u32),
                Role::Live,
                vec![self.plugin.clone()],
            );
            spec.group = (key % 4) as u8;
            let load = Command::Load {
                key,
                spec,
                states: vec![],
            };
            bridge.send(load).map_err(|_| "the command queue is full")?;
        }
        Ok(())
    }
}

/// Waits until `count` chains are ready, with their plugin when one was `named`. Also says when the host program first
/// answered.
fn ready(
    events: &Receiver<Event>,
    count: usize,
    named: bool,
) -> Outcome<(Instant, Vec<Arc<ChainLink>>)> {
    let until = Instant::now() + Duration::from_secs(60);
    let (mut up, mut links) = (None, Vec::new());
    while links.len() < count {
        let left = until.saturating_duration_since(Instant::now());
        match events.recv_timeout(left)? {
            Event::ChildUp { .. } => up = up.or(Some(Instant::now())),
            Event::ChainReady { link, slots, .. } => {
                if let Some(refused) = slots.iter().find(|s| named && !s.ok) {
                    return Err(format!("the plugin did not load: {refused:?}").into());
                }
                links.push(link);
            }
            Event::ChainDown { reason, .. } => {
                return Err(format!("a chain went down: {reason:?}").into());
            }
            _ => {}
        }
    }
    Ok((up.ok_or("the host program never answered")?, links))
}

fn start(setup: &Setup) -> Outcome<()> {
    const RUNS: usize = 10;
    let (mut answered, mut playable) = (Vec::new(), Vec::new());
    // The first run is left out: it reads the programs from the disk.
    for run in 0..=RUNS {
        let from = Instant::now();
        let (bridge, events) = setup.bridge()?;
        setup.load(&bridge, 1, 128)?;
        let (up, _links) = ready(&events, 1, setup.plugin.is_some())?;
        if run > 0 {
            answered.push(up - from);
            playable.push(from.elapsed());
        }
        bridge.shutdown();
    }
    println!(
        r#"{{"bench":"start","runs":{RUNS},"answered_us":{},"playable_us":{}}}"#,
        Spread::of(answered),
        Spread::of(playable)
    );
    Ok(())
}

fn live(setup: &Setup, chains: usize, block: usize) -> Outcome<()> {
    let (bridge, events) = setup.bridge()?;
    setup.load(&bridge, chains, block)?;
    let (_, links) = ready(&events, chains, setup.plugin.is_some())?;
    let period = Duration::from_secs_f64(block as f64 / setup.rate);
    let sound: Vec<f32> = (0..4_800).map(|i| (i as f32 * 0.05).sin() * 0.1).collect();
    let input = Input::Repeat(sound.into(), usize::MAX);
    let bridged = links.iter().map(Bridged::fx).collect();
    let mut drive = Drive::new_at(input, bridged, block, setup.rate);

    // Half a second to settle, then the measured blocks.
    let settle = (0.5 / period.as_secs_f64()).round() as usize;
    let blocks = (setup.seconds as f64 / period.as_secs_f64()).round() as usize;
    let mut callback = Vec::with_capacity(blocks);
    let mut round_trip = Vec::with_capacity(blocks);
    let (mut late_before, mut overslept) = (0, 0u64);
    let mut due = Instant::now();
    for n in 0..settle + blocks {
        if n == settle {
            late_before = AudioCounters::get(&drive.counters().late);
        }
        due += period;
        while Instant::now() < due {
            std::hint::spin_loop();
        }
        let from = Instant::now();
        if from - due > period {
            overslept += u64::from(n >= settle);
            due = from;
        }
        drive.block();
        let played = from.elapsed();
        let answered = |l: &Arc<ChainLink>| {
            l.region.ack().load(Ordering::Acquire) >= l.region.seq().load(Ordering::Acquire)
        };
        while !links.iter().all(answered) && from.elapsed() < period {
            std::hint::spin_loop();
        }
        if n >= settle {
            callback.push(played);
            // Without an answer this is the whole period, and `late` counts the block as well.
            round_trip.push(from.elapsed());
        }
    }
    let late = AudioCounters::get(&drive.counters().late) - late_before;
    let (period, trip) = (period.as_secs_f64() * 1e6, Spread::of(round_trip));
    println!(
        r#"{{"bench":"live","chains":{chains},"block":{block},"period_us":{period:.1},"blocks":{blocks},"callback_us":{},"round_trip_us":{trip},"round_trip_of_period":{:.3},"late":{late},"overslept":{overslept}}}"#,
        Spread::of(callback),
        trip.0[1] / period,
    );
    bridge.shutdown();
    Ok(())
}

fn offline(setup: &Setup, plugin: &PluginRef, plugins: usize) -> Outcome<()> {
    const BLOCK: usize = 512;
    let blocks = (60.0 * setup.rate) as usize / BLOCK;
    let spec = OfflineSpec::new(vec![plugin.clone(); plugins], blocks * BLOCK);
    let mut pass = OfflinePass::prepare(setup.config(), spec, &OfflineCancel::new())?;
    let input = [0.1f32; BLOCK];
    let from = Instant::now();
    for n in 0..blocks {
        let at = Transport::at((n * BLOCK) as u64, 0, setup.rate, Tempo::default(), true);
        pass.render_block(&RenderBlock::new(BLOCK, [&input; 2], &[], &[], at, false))?;
    }
    let took = from.elapsed().as_secs_f64();
    let seconds = pass.finish()?.left.len() as f64 / setup.rate;
    println!(
        r#"{{"bench":"offline","plugins":{plugins},"block":{BLOCK},"seconds_of_sound":{seconds:.1},"times_realtime":{:.0},"block_us":{:.1}}}"#,
        seconds / took,
        took * 1e6 / blocks as f64,
    );
    Ok(())
}
