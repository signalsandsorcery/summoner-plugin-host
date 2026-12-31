//! Clean-room MIT CLAP 1.2 plugin slots for the Summoner host child.
//!
//! A CLAP slot is identified by its checked `.clap` bundle or shared-library path and its CLAP
//! `plugin_id` (`desc::Description`, or `desc::of_ref` from a `PluginRef`). [`load`] and
//! [`load_with_aux`] open the module behind the bundle fence (`Bundle::check` + `LoadCheck`),
//! instantiate the requested plugin from `"clap.plugin-factory"`, discover its audio/note ports and
//! parameters, and implement [`summoner_proc::Plugin`] and [`summoner_proc::Dsp`].
#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use summoner_proc::{
    Block, BlockExt, Chunks, Dsp, Io, Notice, ParamMeta, Plugin, RtVec, SetOutcome, StateKind,
    Transport,
};
use summoner_proto::layout::{
    BF_LOOPING, BF_PLAYING, BF_RECORDING, MAX_CHANNELS, MAX_MIDI, MAX_NOTE_EXPRESSIONS, MAX_PARAMS,
    MAX_SYSEX, NoteExpression as ProtoNoteExpr, NoteExpressionKind as ProtoNoteExprKind,
    SysExPacket as ProtoSysEx,
};
use summoner_sys::bundle::{Bundle, Format};
use summoner_sys::clap::{
    AudioPortLayout, Instance, MidiMsg, Module, ParamDesc, ParamEvent, ProcessTransport, Processor,
};

pub use summoner_sys::clap::{
    CLAP_AUDIO_PORT_IS_MAIN, CLAP_AUDIO_PORT_PREFERS_64BITS,
    CLAP_AUDIO_PORT_REQUIRES_COMMON_SAMPLE_SIZE, CLAP_AUDIO_PORT_SUPPORTS_64BITS,
    CLAP_BEATTIME_FACTOR, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_DONT_RECORD, CLAP_EVENT_IS_LIVE,
    CLAP_EVENT_MIDI, CLAP_EVENT_MIDI_SYSEX, CLAP_EVENT_MIDI2, CLAP_EVENT_NOTE_CHOKE,
    CLAP_EVENT_NOTE_END, CLAP_EVENT_NOTE_EXPRESSION, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON,
    CLAP_EVENT_PARAM_GESTURE_BEGIN, CLAP_EVENT_PARAM_GESTURE_END, CLAP_EVENT_PARAM_MOD,
    CLAP_EVENT_PARAM_VALUE, CLAP_EVENT_TRANSPORT, CLAP_EXT_AUDIO_PORTS, CLAP_EXT_LATENCY,
    CLAP_EXT_NOTE_PORTS, CLAP_EXT_PARAMS, CLAP_EXT_STATE, CLAP_EXT_TAIL, CLAP_INVALID_ID,
    CLAP_NAME_SIZE, CLAP_NOTE_DIALECT_CLAP, CLAP_NOTE_DIALECT_MIDI, CLAP_NOTE_DIALECT_MIDI_MPE,
    CLAP_NOTE_DIALECT_MIDI2, CLAP_NOTE_EXPRESSION_BRIGHTNESS, CLAP_NOTE_EXPRESSION_EXPRESSION,
    CLAP_NOTE_EXPRESSION_PAN, CLAP_NOTE_EXPRESSION_PRESSURE, CLAP_NOTE_EXPRESSION_TUNING,
    CLAP_NOTE_EXPRESSION_VIBRATO, CLAP_NOTE_EXPRESSION_VOLUME, CLAP_PARAM_IS_AUTOMATABLE,
    CLAP_PARAM_IS_AUTOMATABLE_PER_CHANNEL, CLAP_PARAM_IS_AUTOMATABLE_PER_KEY,
    CLAP_PARAM_IS_AUTOMATABLE_PER_NOTE_ID, CLAP_PARAM_IS_AUTOMATABLE_PER_PORT,
    CLAP_PARAM_IS_BYPASS, CLAP_PARAM_IS_HIDDEN, CLAP_PARAM_IS_MODULATABLE, CLAP_PARAM_IS_PERIODIC,
    CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED, CLAP_PARAM_REQUIRES_PROCESS, CLAP_PATH_SIZE,
    CLAP_PLUGIN_FACTORY_ID, CLAP_PORT_AMBISONIC, CLAP_PORT_MONO, CLAP_PORT_STEREO,
    CLAP_PORT_SURROUND, CLAP_PROCESS_CONTINUE, CLAP_PROCESS_CONTINUE_IF_NOT_QUIET,
    CLAP_PROCESS_ERROR, CLAP_PROCESS_SLEEP, CLAP_PROCESS_TAIL, CLAP_SECTIME_FACTOR,
    CLAP_TRANSPORT_HAS_BEATS_TIMELINE, CLAP_TRANSPORT_HAS_SECONDS_TIMELINE,
    CLAP_TRANSPORT_HAS_TEMPO, CLAP_TRANSPORT_HAS_TIME_SIGNATURE, CLAP_TRANSPORT_IS_LOOP_ACTIVE,
    CLAP_TRANSPORT_IS_PLAYING, CLAP_TRANSPORT_IS_RECORDING, CLAP_VERSION, Descriptor,
    clap_audio_buffer_t, clap_audio_port_info_t, clap_beattime, clap_event_header_t,
    clap_event_midi_sysex_t, clap_event_midi_t, clap_event_note_expression_t, clap_event_note_t,
    clap_event_param_gesture_t, clap_event_param_value_t, clap_event_transport_t,
    clap_host_latency_t, clap_host_params_t, clap_host_t, clap_host_tail_t, clap_id,
    clap_input_events_t, clap_istream_t, clap_note_expression, clap_note_port_info_t,
    clap_ostream_t, clap_output_events_t, clap_param_info_t, clap_plugin_audio_ports_t,
    clap_plugin_descriptor_t, clap_plugin_entry_t, clap_plugin_factory_t, clap_plugin_latency_t,
    clap_plugin_note_ports_t, clap_plugin_params_t, clap_plugin_state_t, clap_plugin_t,
    clap_plugin_tail_t, clap_process_status, clap_process_t, clap_sectime,
    clap_version_is_compatible, clap_version_t,
};

/// A CLAP slot refusal with a descriptive reason.
#[derive(Clone, PartialEq, Eq)]
pub struct Error(String);

impl Error {
    /// The refusal reason text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.0, f)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(why: String) -> Error {
        Error(why)
    }
}

impl From<&str> for Error {
    fn from(why: &str) -> Error {
        Error(why.to_string())
    }
}

impl From<summoner_sys::Error> for Error {
    fn from(e: summoner_sys::Error) -> Error {
        Error(String::from(e))
    }
}

impl From<Error> for String {
    fn from(e: Error) -> String {
        e.0
    }
}

/// Slot identity and `PluginRef` conversion for CLAP plugins.
pub mod desc {
    use summoner_proto::plugin::{PluginFormat, PluginRef};

    /// A CLAP slot's identity: display name, `.clap` bundle or library path, and CLAP `plugin_id`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Description {
        /// Display name.
        pub name: String,
        /// Absolute path to the `.clap` bundle or shared library.
        pub file: String,
        /// Unique CLAP plugin identifier (`clap_plugin_descriptor_t::id`).
        pub clap_id: String,
    }

    impl Description {
        /// Constructs a CLAP slot description.
        pub fn new(
            name: impl Into<String>,
            file: impl Into<String>,
            clap_id: impl Into<String>,
        ) -> Description {
            Description {
                name: name.into(),
                file: file.into(),
                clap_id: clap_id.into(),
            }
        }
    }

    /// Converts a protocol [`PluginRef`] into a CLAP [`Description`], or `None` for other formats.
    pub fn of_ref(r: &PluginRef) -> Option<Description> {
        if r.format() != Some(PluginFormat::Clap) {
            return None;
        }
        let id = r.clap_id()?.trim();
        let path = r.path()?;
        if id.is_empty() || path.is_empty() {
            return None;
        }
        let name = if r.name().trim().is_empty() {
            id.to_string()
        } else {
            r.name().to_string()
        };
        Some(Description::new(name, path, id))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_clap_ref_converts_to_a_slot_description_and_others_do_not() {
            // An absolute path of this platform.
            let (clap, vst3) = if cfg!(windows) {
                (r"C:\lab\summoner-lab-clap.clap", r"C:\lab\gain.vst3")
            } else {
                ("/lab/summoner-lab-clap.clap", "/lab/gain.vst3")
            };
            let r = PluginRef::clap(clap, "org.summoner.lab.clap.gain", "Summoner Lab CLAP Gain")
                .unwrap();
            let d = of_ref(&r).expect("CLAP description");
            assert_eq!(d.file, clap);
            assert_eq!(d.clap_id, "org.summoner.lab.clap.gain");
            assert_eq!(d.name, "Summoner Lab CLAP Gain");

            let v = PluginRef::vst3(vst3, "5341534c4c4142010000005000000000", "Gain").unwrap();
            assert!(of_ref(&v).is_none());
        }
    }
}

struct ParamSlot {
    name: String,
    meta: ParamMeta,
    desc: Option<ParamDesc>,
    driveable: bool,
    value_bits: AtomicU32,
    dirty: AtomicBool,
}

struct SharedParams {
    slots: Vec<ParamSlot>,
    dropped: AtomicU64,
    pending_count: AtomicU32,
}

/// A loaded CLAP plugin slot implementing [`summoner_proc::Plugin`].
pub struct ClapPlugin {
    name: String,
    inst: Instance,
    ports: AudioPortLayout,
    aux_in_channels: u32,
    params: Arc<SharedParams>,
}

/// Loads a CLAP plugin slot with no auxiliary sidechain bus (`aux_in_ch = 0`).
pub fn load(d: &desc::Description, ch_in: u32, ch_out: u32) -> Result<ClapPlugin, Error> {
    load_with_aux(d, ch_in, 0, ch_out)
}

/// Loads a CLAP plugin slot with optional auxiliary sidechain channels (`aux_in_ch`).
pub fn load_with_aux(
    d: &desc::Description,
    ch_in: u32,
    aux_in_ch: u32,
    ch_out: u32,
) -> Result<ClapPlugin, Error> {
    summoner_proto::codec::check_clap_id(&d.clap_id).map_err(|e| Error::from(e.to_string()))?;
    let bundle = Bundle::check(Path::new(&d.file), Format::Clap)
        .map_err(|r| Error::from(format!("{}: {r}", summoner_sys::bundle::REFUSED)))?;
    let module = Arc::new(Module::open(&bundle)?);
    build_plugin(module, &d.clap_id, &d.name, ch_in, aux_in_ch, ch_out)
}

/// Loads a CLAP plugin slot directly from an in-process static [`clap_plugin_entry_t`].
pub fn load_from_entry(
    entry: &'static clap_plugin_entry_t,
    plugin_path: &str,
    clap_id: &str,
    name: &str,
    ch_in: u32,
    aux_in_ch: u32,
    ch_out: u32,
) -> Result<ClapPlugin, Error> {
    summoner_proto::codec::check_clap_id(clap_id).map_err(|e| Error::from(e.to_string()))?;
    let module = Arc::new(Module::from_static_entry(entry, plugin_path)?);
    build_plugin(module, clap_id, name, ch_in, aux_in_ch, ch_out)
}

fn build_plugin(
    module: Arc<Module>,
    clap_id: &str,
    fallback_name: &str,
    _ch_in: u32,
    aux_in_ch: u32,
    _ch_out: u32,
) -> Result<ClapPlugin, Error> {
    let descriptors = module.descriptors();
    let matched = descriptors
        .iter()
        .find(|desc| desc.id == clap_id)
        .ok_or_else(|| Error::from(format!("no CLAP plugin `{clap_id}` in module")))?;
    let display_name = if !matched.name.trim().is_empty() {
        matched.name.trim().to_string()
    } else if !fallback_name.trim().is_empty() {
        fallback_name.trim().to_string()
    } else {
        clap_id.to_string()
    };

    let inst = Module::create(&module, clap_id)?;
    let ports = inst.ports();
    let raw_params = inst.params();

    let mut seen_ids = std::collections::BTreeSet::new();
    let mut slots = Vec::with_capacity(raw_params.len());
    for (idx, entry) in raw_params.iter().enumerate() {
        match entry {
            Some(p) => {
                let unique = seen_ids.insert(p.id);
                let automatable = unique
                    && (p.flags & CLAP_PARAM_IS_AUTOMATABLE != 0)
                    && (p.flags & CLAP_PARAM_IS_READONLY == 0)
                    && (p.flags & CLAP_PARAM_IS_HIDDEN == 0);
                let default_norm = p.normalize(p.default_value) as f32;
                let cur_norm = inst
                    .get_param_plain(p.id)
                    .map_or(default_norm, |v| p.normalize(v) as f32);
                let meta = ParamMeta::new(
                    p.id,
                    automatable,
                    default_norm,
                    p.step_count(),
                    String::new(),
                    idx as u32,
                );
                let title = if !p.name.is_empty() {
                    p.name.clone()
                } else {
                    p.module.clone()
                };
                slots.push(ParamSlot {
                    name: title,
                    meta,
                    desc: Some(p.clone()),
                    driveable: unique && (p.flags & CLAP_PARAM_IS_READONLY == 0),
                    value_bits: AtomicU32::new(cur_norm.to_bits()),
                    dirty: AtomicBool::new(false),
                });
            }
            None => {
                let meta = ParamMeta::new(idx as u32, false, 0.0, 0, String::new(), idx as u32);
                slots.push(ParamSlot {
                    name: String::new(),
                    meta,
                    desc: None,
                    driveable: false,
                    value_bits: AtomicU32::new(0.0f32.to_bits()),
                    dirty: AtomicBool::new(false),
                });
            }
        }
    }

    let active_aux = if aux_in_ch > 0 {
        ports.aux_inputs.min(MAX_CHANNELS)
    } else {
        0
    };

    Ok(ClapPlugin {
        name: display_name,
        inst,
        ports,
        aux_in_channels: active_aux,
        params: Arc::new(SharedParams {
            slots,
            dropped: AtomicU64::new(0),
            pending_count: AtomicU32::new(0),
        }),
    })
}

impl ClapPlugin {
    /// Discovered CLAP audio and note port layout.
    pub fn ports(&self) -> AudioPortLayout {
        self.ports
    }

    /// Reported tail length in frames (`"clap.tail"`).
    pub fn tail(&self) -> u32 {
        self.inst.tail()
    }

    /// Takes and clears any pending restart request from the plugin.
    pub fn take_restart(&self) -> bool {
        self.inst.take_restart()
    }

    fn sync_cached_params_from_instance(&self) {
        for slot in &self.params.slots {
            if let Some(desc) = &slot.desc
                && let Some(plain) = self.inst.get_param_plain(desc.id)
            {
                let norm = desc.normalize(plain) as f32;
                slot.value_bits.store(norm.to_bits(), Ordering::Release);
            }
        }
    }
}

impl Plugin for ClapPlugin {
    fn name(&self) -> &str {
        &self.name
    }

    fn latency(&self) -> u32 {
        self.inst.latency()
    }

    fn param_count(&self) -> u32 {
        self.params.slots.len() as u32
    }

    fn param_name(&self, index: u32) -> String {
        self.params
            .slots
            .get(index as usize)
            .map_or_else(String::new, |s| s.name.clone())
    }

    fn param_meta(&self, index: u32) -> ParamMeta {
        self.params
            .slots
            .get(index as usize)
            .map_or_else(ParamMeta::default, |s| s.meta.clone())
    }

    fn param_value(&self, index: u32) -> f32 {
        if let Some(slot) = self.params.slots.get(index as usize) {
            if slot.dirty.load(Ordering::Acquire) {
                return f32::from_bits(slot.value_bits.load(Ordering::Acquire));
            }
            if let Some(desc) = &slot.desc
                && let Some(plain) = self.inst.get_param_plain(desc.id)
            {
                return desc.normalize(plain) as f32;
            }
            f32::from_bits(slot.value_bits.load(Ordering::Acquire))
        } else {
            0.0
        }
    }

    fn set_param(&self, index: u32, value: f32) {
        let Some(slot) = self.params.slots.get(index as usize) else {
            self.params.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        if !slot.driveable || !value.is_finite() {
            self.params.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let clamped = value.clamp(0.0, 1.0);
        slot.value_bits.store(clamped.to_bits(), Ordering::Release);
        if let Some(desc) = &slot.desc {
            let plain = desc.denormalize(f64::from(clamped));
            if !self.inst.flush_param_plain(index as usize, plain)
                && !slot.dirty.swap(true, Ordering::AcqRel)
            {
                self.params.pending_count.fetch_add(1, Ordering::AcqRel);
            }
        }
    }

    fn host_set(&self, plugin_id: u32, value: f32) -> Result<f32, summoner_proc::Error> {
        let idx = self
            .params
            .slots
            .iter()
            .position(|s| s.driveable && s.meta.plugin_id == plugin_id)
            .ok_or_else(|| summoner_proc::Error::from(format!("no parameter {plugin_id}")))?;
        self.set_param(idx as u32, value);
        Ok(self.param_value(idx as u32))
    }

    fn dropped_params(&self) -> u64 {
        self.params.dropped.load(Ordering::Acquire)
    }

    fn host_set_pending(&self) -> bool {
        self.params.pending_count.load(Ordering::Acquire) > 0
    }

    fn get_state(&self) -> Vec<u8> {
        self.inst.save_state().unwrap_or_default()
    }

    fn set_state(&self, data: &[u8]) -> Result<(), summoner_proc::Error> {
        self.inst
            .load_state(data)
            .map_err(|e| summoner_proc::Error::from(String::from(e)))?;
        self.sync_cached_params_from_instance();
        Ok(())
    }

    fn state_kind(&self) -> StateKind {
        StateKind::Clap
    }

    fn get_state_chunks(&self) -> Result<Chunks, summoner_proc::Error> {
        let bytes = self
            .inst
            .save_state()
            .map_err(|e| summoner_proc::Error::from(String::from(e)))?;
        Ok(Chunks::new(Some(bytes), None))
    }

    fn set_state_chunks(&self, first: Option<&[u8]>, second: Option<&[u8]>) -> SetOutcome {
        if second.is_some() {
            return SetOutcome::Refused("CLAP takes one state chunk, not two".into());
        }
        let Some(bytes) = first else {
            return SetOutcome::Refused("missing CLAP state chunk".into());
        };
        match self.set_state(bytes) {
            Ok(()) => SetOutcome::Applied,
            Err(e) => SetOutcome::Refused(String::from(e)),
        }
    }

    fn poll(&self) -> Notice {
        if self.inst.take_restart() {
            Notice::Reactivate
        } else {
            Notice::None
        }
    }

    fn notice_waiting(&self) -> bool {
        self.inst.restart_waiting()
    }

    fn edits(&self) -> u64 {
        self.inst.edit_count()
    }

    fn gestures(&self) -> (u64, u64) {
        self.inst.gestures()
    }

    fn prepare(&self, rate: f64, max_frames: usize) -> Box<dyn Dsp> {
        self.prepare_mode(rate, max_frames, false)
    }

    fn prepare_mode(&self, sample_rate: f64, max_frames: usize, _offline: bool) -> Box<dyn Dsp> {
        let rounded = summoner_proc::round_max_frames(max_frames) as u32;
        let proc = self.inst.activate(sample_rate, rounded).ok();
        let io = Io::with_aux(
            self.ports.main_inputs.min(MAX_CHANNELS),
            self.ports.main_outputs.clamp(1, MAX_CHANNELS),
            self.aux_in_channels,
        );
        let cap = (MAX_PARAMS as usize) * 2 + 32;
        Box::new(ClapDsp {
            proc,
            io,
            activate_aux: self.aux_in_channels > 0,
            params: Arc::clone(&self.params),
            staged_params: RtVec::new(
                cap,
                ParamEvent {
                    param_index: 0,
                    normalized: 0.0,
                    offset: 0,
                },
            ),
            staged_midi: RtVec::new((MAX_MIDI as usize) + 32, MidiMsg::default()),
            staged_exprs: RtVec::new(MAX_NOTE_EXPRESSIONS as usize, ProtoNoteExpr::default()),
            staged_sysex: RtVec::new(MAX_SYSEX as usize, ProtoSysEx::default()),
        })
    }
}

/// Realtime audio-thread CLAP processor implementing [`summoner_proc::Dsp`].
pub struct ClapDsp {
    proc: Option<Processor>,
    io: Io,
    activate_aux: bool,
    params: Arc<SharedParams>,
    staged_params: RtVec<ParamEvent>,
    staged_midi: RtVec<MidiMsg>,
    staged_exprs: RtVec<ProtoNoteExpr>,
    staged_sysex: RtVec<ProtoSysEx>,
}

impl ClapDsp {
    fn drain_queued_params(&mut self) {
        self.staged_params.clear();
        if self.params.pending_count.load(Ordering::Acquire) == 0 {
            return;
        }
        for (idx, slot) in self.params.slots.iter().enumerate() {
            if slot.dirty.swap(false, Ordering::AcqRel) {
                self.params.pending_count.fetch_sub(1, Ordering::AcqRel);
                let norm = f32::from_bits(slot.value_bits.load(Ordering::Acquire));
                let _ = self.staged_params.push(ParamEvent {
                    param_index: idx as u32,
                    normalized: norm,
                    offset: 0,
                });
            }
        }
    }

    fn build_transport(t: &Transport) -> ProcessTransport {
        let mut flags = CLAP_TRANSPORT_HAS_BEATS_TIMELINE | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE;
        if t.flags & BF_PLAYING != 0 {
            flags |= CLAP_TRANSPORT_IS_PLAYING;
        }
        if t.flags & BF_RECORDING != 0 {
            flags |= CLAP_TRANSPORT_IS_RECORDING;
        }
        if t.flags & BF_LOOPING != 0 {
            flags |= CLAP_TRANSPORT_IS_LOOP_ACTIVE;
        }
        if t.bpm > 0.0 {
            flags |= CLAP_TRANSPORT_HAS_TEMPO;
        }
        let mut num = (t.time_sig & 0xffff) as u16;
        let mut den = ((t.time_sig >> 16) & 0xffff) as u16;
        if num > 0 && den > 0 {
            flags |= CLAP_TRANSPORT_HAS_TIME_SIGNATURE;
        } else {
            num = 4;
            den = 4;
        }
        ProcessTransport {
            flags,
            ppq: t.ppq,
            seconds: t.time_seconds,
            bpm: if t.bpm > 0.0 { t.bpm } else { 120.0 },
            loop_start_ppq: t.loop_start_ppq,
            loop_end_ppq: t.loop_end_ppq,
            bar_start_ppq: t.bar_start_ppq,
            tsig_num: num,
            tsig_denom: den,
        }
    }
}

impl Dsp for ClapDsp {
    fn io(&self) -> Io {
        self.io
    }

    fn reset(&mut self) {
        if let Some(p) = &mut self.proc {
            p.reset();
        }
    }

    fn process(&mut self, block: &mut Block<'_>) -> bool {
        self.process_extended(block, &BlockExt::EMPTY)
    }

    fn process_extended(&mut self, block: &mut Block<'_>, ext: &BlockExt<'_>) -> bool {
        self.drain_queued_params();
        let Some(proc) = &mut self.proc else {
            for ch in block.channels.iter_mut() {
                let n = block.frames.min(ch.len());
                ch[..n].fill(0.0);
            }
            return false;
        };
        if block.frames == 0 {
            return true;
        }
        let max_off = (block.frames as u32).saturating_sub(1);
        for pc in ext.params {
            let Some(slot) = self.params.slots.get(pc.index as usize) else {
                self.params.dropped.fetch_add(1, Ordering::Relaxed);
                continue;
            };
            if !slot.driveable || !pc.value.is_finite() {
                self.params.dropped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let clamped = pc.value.clamp(0.0, 1.0);
            slot.value_bits.store(clamped.to_bits(), Ordering::Release);
            let _ = self.staged_params.push(ParamEvent {
                param_index: pc.index,
                normalized: clamped,
                offset: pc.offset.min(max_off),
            });
        }

        self.staged_midi.clear();
        for m in block.midi {
            let _ = self.staged_midi.push(MidiMsg {
                offset: m.offset,
                len: m.len,
                data: m.data,
            });
        }

        self.staged_exprs.clear();
        for ne in ext.note_expressions {
            let Some(kind) = ProtoNoteExprKind::from_code(ne.kind.code()) else {
                continue;
            };
            let _ = self.staged_exprs.push(ProtoNoteExpr {
                offset: ne.offset,
                kind,
                channel: ne.channel,
                key: ne.key,
                note_id: ne.note_id,
                value: ne.value,
            });
        }

        self.staged_sysex.clear();
        for sx in ext.sysex {
            let _ = self
                .staged_sysex
                .push(ProtoSysEx::from_bytes(sx.offset, sx.payload()));
        }

        let tr = Self::build_transport(block.transport);
        proc.process(
            block.frames,
            block.channels,
            ext.aux_inputs,
            self.activate_aux,
            &self.staged_params,
            &self.staged_midi,
            &self.staged_exprs,
            &self.staged_sysex,
            Some(&tr),
        )
    }
}
