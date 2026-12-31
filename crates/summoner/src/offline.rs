//! One offline pass of one plugin chain: load it in a host program of its own, give it blocks, and get the sound back
//! only when the host program confirmed the whole pass.
//!
//! [`OfflinePass`] does what an application would otherwise write around [`Bridge`] and [`RenderWorker`]: the wait until
//! the chain is ready, the memory, the pass's time limit, a host program that dies, [cancelling](OfflineCancel), the final
//! verdict and the end of the host program. There is no way to reach the sound of a pass that did not finish.
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::sync::Arc;
//! use runecraft_contracts::digest::NoStateHash;
//! use summoner::offline::{OfflineCancel, OfflinePass, OfflineSpec};
//! use summoner::supervisor::Config;
//! use summoner_proto::plugin::PluginRef;
//! use summoner_rt::render::RenderBlock;
//! use summoner_rt::rt::{Tempo, Transport};
//!
//! let config = Config::new("path/to/summoner-host".into(), 48_000.0, Arc::new(NoStateHash));
//! let plugin = PluginRef::vst3("path/to/a.vst3", "5341534c4c4142010000005000000000", "gain")?;
//! let cancel = OfflineCancel::new(); // `cancel.clone()` may go to another thread
//! let mut pass = OfflinePass::prepare(config, OfflineSpec::new(vec![plugin], 48_000), &cancel)?;
//! let input = [0.25f32; 480];
//! for block in 0..100 {
//!     let at = Transport::at(block * 480, 0, 48_000.0, Tempo::default(), true);
//!     pass.render_block(&RenderBlock::new(480, [&input, &input], &[], &[], at, false))?;
//! }
//! let sound = pass.finish()?;
//! assert_eq!(sound.left.len(), 48_000);
//! # Ok(()) }
//! ```
//!
//! What a pass does not promise: the same samples on every run for a plugin that changes its latency while it plays.

use crate::supervisor::{
    Bridge, ChainSpec, ChildState, Command, Config, DownReason, Event, FinalizeError, SlotState,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use summoner_proto::codec::{self, IncompleteTake, RenderVerdict, Role};
use summoner_proto::layout::Geometry;
use summoner_proto::plugin::PluginRef;
use summoner_rt::render::{
    BlockOutcome, RENDER_MAX_FRAMES, RenderBlock, RenderConfig, RenderError, RenderWorker,
};

/// The most memory a pass's sound may take: 256 MiB, which is [`MAX_FRAMES`] stereo frames.
pub const MAX_PCM_BYTES: usize = 256 << 20;
/// The most frames one pass may have (about 11 minutes 39 seconds at 48 kHz).
pub const MAX_FRAMES: usize = MAX_PCM_BYTES / FRAME_BYTES;
const FRAME_BYTES: usize = 2 * size_of::<f32>();
/// The most plugins of one chain.
const MAX_SLOTS: usize = 32;
/// The key of the one chain the host program of a pass has.
const KEY: u64 = 1;
/// How often a wait on the control side looks whether the pass was cancelled.
const LOOK: Duration = Duration::from_millis(20);

/// What a pass plays through, and its limits.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct OfflineSpec {
    /// The plugins, in chain order: 1 to 32, each required.
    pub plugins: Vec<PluginRef>,
    /// The state each plugin starts with, at most one per slot (none: the plugin's own first state).
    pub states: Vec<SlotState>,
    /// The most frames the pass will have, at most [`MAX_FRAMES`]. Their memory is set aside before the host program starts.
    pub frames: usize,
    /// The most frames of one block: a multiple of 32, at most 512.
    pub block_frames: u32,
    /// How long the host program may take until the chain is loaded, with its states.
    pub ready_within: Duration,
    /// How long the whole pass may take, from [`OfflinePass::prepare`] to the verdict.
    pub finish_within: Duration,
    /// How long one block may take.
    pub render: RenderConfig,
}

impl OfflineSpec {
    /// `plugins` for at most `frames` frames: no states, blocks of up to 512 frames, one minute to load, one hour for the
    /// whole pass, the usual time for a block. The struct is `#[non_exhaustive]`: set the other fields on the value.
    pub fn new(plugins: Vec<PluginRef>, frames: usize) -> OfflineSpec {
        OfflineSpec {
            plugins,
            states: Vec::new(),
            frames,
            block_frames: RENDER_MAX_FRAMES,
            ready_within: Duration::from_secs(60),
            finish_within: Duration::from_secs(3600),
            render: RenderConfig::default(),
        }
    }

    /// Sets `block_frames` rounded up to a multiple of 32 (minimum 32, clamped to [`RENDER_MAX_FRAMES`]).
    pub fn with_rounded_block_frames(mut self, block_frames: u32) -> OfflineSpec {
        self.block_frames =
            summoner_proto::layout::round_max_frames(block_frames).min(RENDER_MAX_FRAMES);
        self
    }

    fn check(&self, sample_rate: f64) -> Result<Geometry, OfflineError> {
        let no = |why: String| Err(OfflineError::Invalid(why));
        if !(1..=MAX_SLOTS).contains(&self.plugins.len()) {
            return no(format!("{} plugins: 1 to {MAX_SLOTS}", self.plugins.len()));
        }
        for (i, s) in self.states.iter().enumerate() {
            if s.slot as usize >= self.plugins.len() {
                return no(format!("a state for slot {}, which has no plugin", s.slot));
            }
            if self.states[..i].iter().any(|x| x.slot == s.slot) {
                return no(format!("two states for slot {}", s.slot));
            }
        }
        let bytes = self.frames.checked_mul(FRAME_BYTES);
        if self.frames == 0 || bytes.is_none_or(|b| b > MAX_PCM_BYTES) {
            return no(format!("{} frames: 1 to {MAX_FRAMES}", self.frames));
        }
        if self.block_frames > RENDER_MAX_FRAMES {
            return no(format!(
                "blocks of {} frames: at most {RENDER_MAX_FRAMES}",
                self.block_frames
            ));
        }
        if !(sample_rate.is_finite() && sample_rate > 0.0) {
            return no(format!("a sample rate of {sample_rate}"));
        }
        let geometry = Geometry::stereo(self.block_frames);
        match geometry.validate() {
            Ok(()) => Ok(geometry),
            Err(e) => no(e.to_string()),
        }
    }
}

/// Why a pass gave no sound.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OfflineError {
    /// The request cannot be played as asked. Nothing was started for a refused [`OfflinePass::prepare`]; a refused
    /// block changed nothing and the pass goes on.
    Invalid(String),
    /// There is not enough memory for the sound.
    NoMemory {
        /// The bytes asked for.
        bytes: usize,
    },
    /// The supervisor could not start.
    Start(String),
    /// The host program cannot confirm a whole pass: a newer one is needed.
    HostTooOld,
    /// A plugin did not load.
    PluginRefused {
        /// The slot, in chain order.
        slot: u32,
        /// The plugin's name.
        name: String,
    },
    /// A plugin did not take its state.
    StateRefused {
        /// The slot, in chain order.
        slot: u32,
    },
    /// The chain was not ready in time.
    NotReady {
        /// The time it had.
        within: Duration,
    },
    /// The host program died or stopped answering.
    HostLost(DownReason),
    /// The pass was cancelled.
    Cancelled,
    /// The whole pass took too long.
    TooSlow {
        /// The time it had.
        within: Duration,
    },
    /// A block failed.
    Block(RenderError),
    /// A plugin did not finish a change of its latency within the pass.
    Incomplete {
        /// The slot, in chain order.
        slot: u32,
        /// What was left undone.
        reason: IncompleteTake,
    },
    /// The host program did not confirm the pass.
    Unconfirmed,
    /// No block was rendered.
    Empty,
    /// The cancel handle belongs to another pass already.
    CancelUsed,
}

impl OfflineError {
    /// Whether the same pass may succeed when it is run again.
    pub fn retryable(&self) -> bool {
        match self {
            OfflineError::NoMemory { .. }
            | OfflineError::NotReady { .. }
            | OfflineError::HostLost(DownReason::Crash | DownReason::Wedge | DownReason::Stall)
            | OfflineError::TooSlow { .. }
            | OfflineError::Unconfirmed => true,
            OfflineError::Block(e) => e.retryable(),
            _ => false,
        }
    }
}

impl std::fmt::Display for OfflineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OfflineError::Invalid(why) => write!(f, "the pass cannot be played as asked: {why}"),
            OfflineError::NoMemory { bytes } => {
                write!(f, "there is not enough memory for the pass's sound ({bytes} bytes)")
            }
            OfflineError::Start(why) => write!(f, "the plugin host could not be started: {why}"),
            OfflineError::HostTooOld => f.write_str(
                "this plugin host program cannot confirm that a pass is complete; use the one built with this library",
            ),
            OfflineError::PluginRefused { slot, name } => {
                write!(f, "the plugin in slot {slot} ({name}) did not load")
            }
            OfflineError::StateRefused { slot } => {
                write!(f, "the plugin in slot {slot} did not take its state")
            }
            OfflineError::NotReady { within } => {
                write!(f, "the plugins were not ready within {} ms", within.as_millis())
            }
            OfflineError::HostLost(why) => {
                write!(f, "the plugin host stopped during the pass ({})", why.wire_word())
            }
            OfflineError::Cancelled => f.write_str("the pass was cancelled"),
            OfflineError::TooSlow { within } => {
                write!(f, "the pass did not finish within {} ms", within.as_millis())
            }
            OfflineError::Block(e) => e.fmt(f),
            OfflineError::Incomplete { slot, .. } => write!(
                f,
                "the plugin in slot {slot} did not finish changing its latency within the pass"
            ),
            OfflineError::Unconfirmed => {
                f.write_str("the plugin host did not confirm that the pass is complete")
            }
            OfflineError::Empty => f.write_str("no block was rendered"),
            OfflineError::CancelUsed => f.write_str("the cancel handle belongs to another pass"),
        }
    }
}

impl std::error::Error for OfflineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            OfflineError::Block(e) => Some(e),
            _ => None,
        }
    }
}

/// Where a pass is. It leaves `Running` once, for good, under one lock: a cancel and a finish that come together have
/// one winner.
#[derive(Debug, Default)]
enum Phase {
    #[default]
    Fresh,
    Running,
    Succeeded,
    Ended(OfflineError),
}

#[derive(Debug, Default)]
struct Shared {
    phase: Mutex<Phase>,
    /// Set with every end but success: the block exchange and the supervisor's wait look at it.
    stop: Arc<AtomicBool>,
}

impl Shared {
    fn phase(&self) -> MutexGuard<'_, Phase> {
        // No code that can panic runs under this lock.
        self.phase.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn begin(&self) -> Result<(), OfflineError> {
        let mut phase = self.phase();
        match &*phase {
            Phase::Fresh => {
                *phase = Phase::Running;
                Ok(())
            }
            Phase::Ended(OfflineError::Cancelled) => Err(OfflineError::Cancelled),
            _ => Err(OfflineError::CancelUsed),
        }
    }

    fn running(&self) -> Result<(), OfflineError> {
        match &*self.phase() {
            Phase::Ended(why) => Err(why.clone()),
            _ => Ok(()),
        }
    }

    /// Ends the pass with `why`, unless it has ended already: the reason it ended with.
    fn end(&self, why: OfflineError) -> OfflineError {
        let mut phase = self.phase();
        match &*phase {
            Phase::Ended(first) => first.clone(),
            Phase::Succeeded => why,
            _ => {
                *phase = Phase::Ended(why.clone());
                self.stop.store(true, Ordering::Release);
                why
            }
        }
    }

    fn succeed(&self) -> Result<(), OfflineError> {
        let mut phase = self.phase();
        match &*phase {
            Phase::Ended(why) => Err(why.clone()),
            _ => {
                *phase = Phase::Succeeded;
                Ok(())
            }
        }
    }
}

/// Cancels one pass, from any thread. Make it first, give it to [`OfflinePass::prepare`], keep a clone.
#[derive(Clone, Debug, Default)]
pub struct OfflineCancel(Arc<Shared>);

impl OfflineCancel {
    /// A handle for one pass.
    pub fn new() -> OfflineCancel {
        OfflineCancel::default()
    }

    /// Cancels the pass, or one that has not begun. True: the pass is cancelled and will never give sound. False: it had
    /// ended before, with its sound or with another error.
    pub fn cancel(&self) -> bool {
        self.0.end(OfflineError::Cancelled) == OfflineError::Cancelled
            && self.0.running() == Err(OfflineError::Cancelled)
    }
}

/// The sound of a pass the host program confirmed.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct OfflineSound {
    /// The left channel.
    pub left: Vec<f32>,
    /// The right channel, as long as the left.
    pub right: Vec<f32>,
    /// The sample rate it was rendered at.
    pub sample_rate: f64,
    /// Samples a plugin gave that were no numbers; each is a zero here.
    pub non_finite: u64,
}

/// One pass (see the [module](self)). It has a host program of its own, which ends with it.
///
/// Its calls wait, so they belong on a worker thread, never in an audio callback. Dropping a pass cancels it; the host
/// program is then ended in the background, within about three seconds even if a plugin hangs.
#[derive(Debug)]
pub struct OfflinePass {
    shared: Arc<Shared>,
    host: Host,
    worker: RenderWorker,
    incarnation: u64,
    deadline: Instant,
    left: Vec<f32>,
    right: Vec<f32>,
    frames: usize,
    sample_rate: f64,
    non_finite: u64,
}

/// The supervisor of a pass, ended in the background when it is dropped.
struct Host(Option<Bridge>);

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "Host(up)"
        } else {
            "Host(ended)"
        })
    }
}

impl Host {
    fn end_behind(&mut self) {
        if let Some(bridge) = self.0.take() {
            // `shutdown` asks, then kills, and returns once the host program is gone. If no thread can be had, the
            // closure is dropped here, which does the same and waits for it.
            let _ = std::thread::Builder::new()
                .name("offline-pass-end".into())
                .spawn(move || bridge.shutdown());
        }
    }

    /// Whether the host program could not be started: the supervisor waits for its next try, or gave up, and no program
    /// ever ran. The state alone does not say it: a death sets it before its first event is sent.
    fn never_started(&self) -> bool {
        self.0.as_ref().is_some_and(|bridge| {
            let counters = bridge.counters();
            matches!(
                counters.child_state(),
                ChildState::Backoff | ChildState::Exhausted
            ) && counters.child_pid() == 0
        })
    }

    /// The verdict on the pass up to the block `ack`.
    fn verdict(
        &self,
        shared: &Shared,
        incarnation: u64,
        ack: u64,
        deadline: Instant,
    ) -> Result<RenderVerdict, OfflineError> {
        let bridge = self.0.as_ref().ok_or(OfflineError::Unconfirmed)?;
        let (reply, answer) = sync_channel(1);
        bridge
            .send(Command::FinalizeRender {
                incarnation,
                pass: codec::FinalizeRender {
                    chain_key: KEY,
                    last_ack: ack,
                },
                deadline,
                cancel: shared.stop.clone(),
                reply,
            })
            .map_err(|_| OfflineError::Unconfirmed)?;
        loop {
            shared.running()?;
            match answer.recv_timeout(LOOK) {
                Ok(Ok(verdict)) => return Ok(verdict),
                Ok(Err(FinalizeError::Unsupported)) => return Err(OfflineError::HostTooOld),
                Ok(Err(FinalizeError::Stale)) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(OfflineError::Unconfirmed);
                }
                Err(RecvTimeoutError::Timeout) if Instant::now() >= deadline => {
                    return Err(OfflineError::Unconfirmed);
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.end_behind();
    }
}

impl OfflinePass {
    /// Starts a host program and loads the chain: returns once every plugin is ready with its state. `config` names the
    /// host program and the sample rate. Memory for the whole sound is set aside first.
    pub fn prepare(
        config: Config,
        spec: OfflineSpec,
        cancel: &OfflineCancel,
    ) -> Result<OfflinePass, OfflineError> {
        let shared = cancel.0.clone();
        shared.begin()?;
        OfflinePass::prepared(config, spec, &shared).map_err(|why| shared.end(why))
    }

    fn prepared(
        config: Config,
        spec: OfflineSpec,
        shared: &Arc<Shared>,
    ) -> Result<OfflinePass, OfflineError> {
        let begun = Instant::now();
        let sample_rate = config.sample_rate;
        let geometry = spec.check(sample_rate)?;
        let reserve = || {
            let mut plane = Vec::new();
            plane
                .try_reserve_exact(spec.frames)
                .map(|()| plane)
                .map_err(|_| OfflineError::NoMemory {
                    bytes: spec.frames * FRAME_BYTES,
                })
        };
        let (left, right) = (reserve()?, reserve()?);
        let far = |after: Duration| {
            begun
                .checked_add(after)
                .ok_or_else(|| OfflineError::Invalid("a time limit out of range".into()))
        };
        let deadline = far(spec.finish_within)?;
        let ready_by = far(spec.ready_within)?.min(deadline);

        let (tx, events) = sync_channel(config.event_bound);
        let bridge = Bridge::start(config, tx).map_err(|e| OfflineError::Start(e.to_string()))?;
        let host = Host(Some(bridge));
        let slots = spec.plugins.iter().cloned().map(Some).collect();
        let load = Command::Load {
            key: KEY,
            spec: ChainSpec::new(geometry, Role::Render, slots),
            states: spec.states.clone(),
        };
        if let Some(bridge) = &host.0 {
            bridge
                .send(load)
                .map_err(|_| OfflineError::Start("its queue is full".into()))?;
        }
        let (link, incarnation) = ready(&events, &host, shared, &spec, ready_by)?;
        // Before any block there is nothing to confirm: a host program that can judge a pass says so ("wrong ack"), one
        // that cannot is found out now and not after the work.
        match host.verdict(shared, incarnation, 0, ready_by)? {
            RenderVerdict::WrongAck | RenderVerdict::Incomplete { .. } => {}
            _ => return Err(OfflineError::Unconfirmed),
        }
        let worker = RenderWorker::new(link, spec.render).map_err(OfflineError::Block)?;
        let (watched, within) = (shared.clone(), spec.finish_within);
        std::thread::Builder::new()
            .name("offline-pass-watch".into())
            .spawn(move || watch(&events, &watched, deadline, within))
            .map_err(|e| OfflineError::Start(e.to_string()))?;
        Ok(OfflinePass {
            shared: shared.clone(),
            host,
            worker,
            incarnation,
            deadline,
            left,
            right,
            frames: spec.frames,
            sample_rate,
            non_finite: 0,
        })
    }

    /// The frames rendered so far.
    pub fn rendered(&self) -> usize {
        self.left.len()
    }

    /// Renders the next block and keeps its sound. A block that cannot be played as asked is refused
    /// ([`OfflineError::Invalid`]) and the pass goes on; every other error ends the pass.
    pub fn render_block(&mut self, block: &RenderBlock<'_>) -> Result<BlockOutcome, OfflineError> {
        self.shared.running()?;
        let from = self.left.len();
        let left = self.frames - from;
        if block.frames > left {
            return Err(OfflineError::Invalid(format!(
                "a block of {} frames where {left} are left",
                block.frames
            )));
        }
        // Within what was reserved: no allocation.
        self.left.resize(from + block.frames, 0.0);
        self.right.resize(from + block.frames, 0.0);
        let out = [&mut self.left[from..], &mut self.right[from..]];
        match self.worker.block(block, out, &self.shared.stop) {
            Ok(done) => {
                self.non_finite += u64::from(done.non_finite);
                Ok(done)
            }
            Err(why) => {
                self.left.truncate(from);
                self.right.truncate(from);
                if let RenderError::Refused(why) = why {
                    return Err(OfflineError::Invalid(why));
                }
                // A block that was stopped ends with the reason the pass was: cancelled, too slow, the host gone.
                Err(self.failed(OfflineError::Block(why)))
            }
        }
    }

    /// Asks the host program whether the whole pass is complete, ends it, and gives the sound out. Any other answer, or none,
    /// is an error, and the sound is gone.
    pub fn finish(mut self) -> Result<OfflineSound, OfflineError> {
        self.shared.running()?;
        if self.left.is_empty() {
            return Err(self.failed(OfflineError::Empty));
        }
        let last = self.worker.next_seq() - 1;
        let verdict = self
            .host
            .verdict(&self.shared, self.incarnation, last, self.deadline);
        let why = match verdict {
            Ok(RenderVerdict::Clean) => None,
            Ok(RenderVerdict::Incomplete { slot, reason }) => {
                Some(OfflineError::Incomplete { slot, reason })
            }
            Ok(_) => Some(OfflineError::Unconfirmed),
            Err(why) => Some(why),
        };
        if let Some(why) = why {
            return Err(self.failed(why));
        }
        self.shared.succeed()?;
        if let Some(bridge) = self.host.0.take() {
            bridge.shutdown();
        }
        Ok(OfflineSound {
            left: std::mem::take(&mut self.left),
            right: std::mem::take(&mut self.right),
            sample_rate: self.sample_rate,
            non_finite: self.non_finite,
        })
    }

    fn failed(&mut self, why: OfflineError) -> OfflineError {
        let why = self.shared.end(why);
        self.host.end_behind();
        why
    }
}

impl Drop for OfflinePass {
    fn drop(&mut self) {
        // Nothing after a success or an earlier end.
        self.shared.end(OfflineError::Cancelled);
    }
}

type Ready = (Arc<summoner_rt::rt::ChainLink>, u64);

/// Waits until the chain is ready with every plugin loaded and every state taken.
fn ready(
    events: &Receiver<Event>,
    host: &Host,
    shared: &Shared,
    spec: &OfflineSpec,
    by: Instant,
) -> Result<Ready, OfflineError> {
    let mut states = spec.states.len();
    let mut chain = None;
    // A state that was not taken is told once the chain is: a plugin that did not load takes none either.
    let mut refused = None;
    loop {
        if chain.is_some()
            && let Some(slot) = refused
        {
            return Err(OfflineError::StateRefused { slot });
        }
        if states == 0
            && let Some(ready) = chain.take()
        {
            return Ok(ready);
        }
        shared.running()?;
        if Instant::now() >= by {
            if let Some(slot) = refused {
                return Err(OfflineError::StateRefused { slot });
            }
            return Err(OfflineError::NotReady {
                within: spec.ready_within.min(spec.finish_within),
            });
        }
        match events.recv_timeout(LOOK) {
            Ok(Event::ChainReady {
                link,
                names,
                slots,
                incarnation,
                ..
            }) => {
                let whole = |i: &usize| slots.get(*i).is_some_and(|s| s.ok && !s.quarantined);
                if let Some(i) = (0..spec.plugins.len()).find(|i| !whole(i)) {
                    let name = names.get(i).filter(|n| !n.is_empty()).cloned();
                    return Err(OfflineError::PluginRefused {
                        slot: i as u32,
                        name: name.unwrap_or_else(|| spec.plugins[i].name().to_string()),
                    });
                }
                chain = Some((link, incarnation));
            }
            Ok(Event::StateApplied { ok: true, .. }) => states = states.saturating_sub(1),
            Ok(Event::StateApplied { slot, .. } | Event::StateRefused { slot, .. }) => {
                refused = refused.or(Some(slot));
            }
            Ok(event) => {
                if let Some(why) = lost(&event) {
                    return Err(OfflineError::HostLost(why));
                }
            }
            // A host program that ran and died says so in an event; one that could not even be started sends none.
            Err(RecvTimeoutError::Timeout) => {
                if host.never_started() {
                    return Err(OfflineError::Start("its program does not start".into()));
                }
            }
            Err(RecvTimeoutError::Disconnected) => return Err(OfflineError::Unconfirmed),
        }
    }
}

/// Whether `event` says that the host program is gone. A pass never goes on in another one.
fn lost(event: &Event) -> Option<DownReason> {
    match event {
        Event::ChainDown { reason, .. } => Some(*reason),
        Event::ChildExited { .. } | Event::Exhausted => Some(DownReason::Crash),
        _ => None,
    }
}

/// Reads the pass's events until its supervisor is gone, and ends the pass when the host program is lost or the time is up.
fn watch(events: &Receiver<Event>, shared: &Shared, deadline: Instant, within: Duration) {
    let mut late = false;
    loop {
        let event = if late {
            events.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            events.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        };
        match event {
            Ok(event) => {
                if let Some(why) = lost(&event) {
                    shared.end(OfflineError::HostLost(why));
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                late = true;
                shared.end(OfflineError::TooSlow { within });
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(frames: usize) -> OfflineSpec {
        let path = if cfg!(windows) {
            r"C:\a.vst3"
        } else {
            "/a.vst3"
        };
        let gain = PluginRef::vst3(path, "5341534c4c4142010000005000000000", "gain").unwrap();
        OfflineSpec::new(vec![gain], frames)
    }

    fn invalid(s: &OfflineSpec, rate: f64) -> bool {
        matches!(s.check(rate), Err(OfflineError::Invalid(_)))
    }

    #[test]
    fn the_sound_has_a_limit_to_the_frame() {
        assert_eq!(MAX_FRAMES, 33_554_432);
        assert!(spec(MAX_FRAMES).check(48_000.0).is_ok());
        for frames in [0, MAX_FRAMES + 1, usize::MAX / FRAME_BYTES + 1, usize::MAX] {
            assert!(invalid(&spec(frames), 48_000.0), "{frames}");
        }
    }

    #[test]
    fn a_pass_that_cannot_be_played_is_refused() {
        for rate in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(invalid(&spec(64), rate), "{rate}");
        }
        let mut s = spec(64);
        s.plugins = vec![];
        assert!(invalid(&s, 48_000.0));
        s.plugins = vec![spec(64).plugins[0].clone(); MAX_SLOTS + 1];
        assert!(invalid(&s, 48_000.0));
        for block in [0, 33, RENDER_MAX_FRAMES + 32] {
            let mut s = spec(64);
            s.block_frames = block;
            assert!(invalid(&s, 48_000.0), "{block}");
        }
        for slots in [vec![1], vec![0, 0]] {
            let mut s = spec(64);
            s.states = slots
                .iter()
                .map(|i| SlotState::new(*i, 1, Arc::from(vec![])))
                .collect();
            assert!(invalid(&s, 48_000.0), "{slots:?}");
        }
    }

    /// A cancel and a finish that come together: whichever is first stays.
    #[test]
    fn a_pass_ends_once() {
        let cancel = OfflineCancel::new();
        cancel.0.begin().unwrap();
        assert!(cancel.cancel());
        assert_eq!(cancel.0.succeed(), Err(OfflineError::Cancelled));
        assert!(cancel.cancel(), "it is still cancelled");

        let cancel = OfflineCancel::new();
        cancel.0.begin().unwrap();
        cancel.0.succeed().unwrap();
        assert!(!cancel.cancel());
        assert!(!cancel.0.stop.load(Ordering::Acquire));

        let cancel = OfflineCancel::new();
        cancel.0.begin().unwrap();
        cancel.0.end(OfflineError::Unconfirmed);
        assert!(!cancel.cancel());
        assert_eq!(cancel.0.succeed(), Err(OfflineError::Unconfirmed));
    }

    #[test]
    fn a_cancel_handle_is_for_one_pass() {
        let cancel = OfflineCancel::new();
        assert!(cancel.cancel());
        assert_eq!(cancel.0.begin(), Err(OfflineError::Cancelled));
        let cancel = OfflineCancel::new();
        cancel.0.begin().unwrap();
        assert_eq!(cancel.0.begin(), Err(OfflineError::CancelUsed));
    }
}
