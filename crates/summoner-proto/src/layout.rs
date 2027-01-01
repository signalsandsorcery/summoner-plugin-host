//! The byte-exact region (protocol 5.x), the child page, and the control frame header: offsets as constants, checked at compile time, plus the field table a C header can be generated from
//! ([`SECTIONS`]). Little-endian; every field a naturally aligned `u32` / `u64`; `f32` / `f64` stored as bits.
//!
//! Region: `[0, 128)` header (supervisor, once) · `[128, 256)` doorbell line (supervisor; `ping` by the supervisor) · `[256, 384)`
//! ack line (child) · slot 0 at 384 · slot 1 at `384 + slotBytes`. A slot: `[0, 128)` request line (supervisor) ·
//! `[128, 256)` response line (child) · planes from 256 (`in`, `out`, MIDI records, params).

/// `"SASC"`.
pub const MAGIC: u32 = 0x4353_4153;
/// Protocol 5.0 (a major bump: the region's bytes changed, and neither side can read the other's). The region holds up to
/// 16 channels, a second input (`auxIn`), a plane of note expressions and one of SysEx messages, and up to 256 parameter
/// changes a block, each with its frame in the block. Everything up to 4.4 below is part of 5.0, on every system. The next
/// additive change takes 5.1.
///
/// Protocol 4.0 (a major bump; the host application and the child are a pinned pair, so there is no 3.x path: each side
/// refuses the other major with the existing version-mismatch error): `SlotDesc.plugin` ([`crate::plugin::PluginRef`])
/// replaces the 3.x description XML, `scanned.classes` ([`crate::plugin::ScanClass`], raw facts) replaces `descriptions`,
/// the 3.x hello's toolkit field and its test state mode are gone. Every 3.x addition below is part of 4.0.
///
/// `major << 16 | minor`: 3.10, following 3.9 (additive: `SlotInfo.notices` on `chain.loaded`
/// and `chain.prepared`'s per-slot notices, a slot's notice codes, absent none and written only when not empty; the
/// region is 3.1's, unchanged; nothing is gated: an older child sends none). 3.8 (additive: kind 25 `chain.prepareFresh` (ReceiptAck)
/// and its completion event kind 61 `chain.preparedFresh {chainKey, ok, ms, latency, error?}`: a render set's slots
/// released and prepared again on their kept instances, the render warm-up's clean start; the region is 3.1's,
/// unchanged; the host application sends it only to a child whose `hello` claims 3.8). 3.7 (additive: `ParamEntry`'s plugin id,
/// `automatable`, `default`, `value`, `stepCount`, `label` and `order`, names cut at 1024 characters and pages bounded at
/// 48 KiB of meta, and kind 35 `param.set` (MainThread, answered with its read-back); the region is 3.1's, unchanged;
/// the host application sends `param.set` and reads the new fields only from a child whose `hello` claims 3.7). 3.6 (additive: `log.set` (kind 5, Inline), the
/// optional top-level `corr` on request metas and its echo on the answers, `HelloReply.wiredBytes` /
/// `unwiredBytes` (absent 0) and `chain.prepared`'s pair (absent keeps `chain.loaded`'s); the region is 3.1's,
/// unchanged; the host application sends `log.set` and `corr` only to a child whose `hello` claims 3.6). 3.5 (additive: the description's AU codes and
/// version, an AU's component codes and version, absent for a VST3 and from an older child; the region is 3.1's,
/// unchanged). 3.4 (`editor-windows.md` gaps 4 and 5, additive: `chain.loaded`'s
/// `SlotInfo.hasEditor`, absent true, and `editor.open`'s `guardReset`, absent false; the region is 3.1's, unchanged).
/// 3.3 is additive: `state.applied.childGeneration`, and `state.get`'s
/// `{ok: false, reason: "tooLarge", bytes}`. 3.2 is additive:
/// `SlotDesc.enabled`, `slot.setEnabled`. Today's C++ protocol is 2. 3.1 is additive: `ST_BYPASSED`,
/// the `slot.reactivated` event, `latencyFrames` at +140 removed and reserved, and the `state.set`
/// mode `sasp` (the state blob's framing). Both children check only the major.
///
/// 4.1 was the Windows-only additive minor (a Windows host application and child advertised it: `chain.load`'s `fanSlot`, the
/// `editor.open` receipt's `editorWindow`, the FanOut registration region); on unix the constant stayed
/// 4.0.
///
/// 4.2, 4.3 and 4.4 were negotiated on the control channel (`codec::PARAM_EDIT_RECEIPTS_PROTOCOL`,
/// `codec::HAND_TURNS_PROTOCOL`, `codec::OWN_BELL_PROTOCOL`): the region is 4.0's, unchanged.
pub const ABI_VERSION: u32 = 5 << 16;
/// Protocol 4.1's Windows-only additive layout (the Windows port's file).
#[cfg(windows)]
pub mod win41;

/// One cache line of the region: 128 bytes.
pub const LINE: usize = 128;
/// The header line's offset in the region.
pub const HEADER_LINE: usize = 0;
/// The doorbell line's offset in the region.
pub const DOORBELL_LINE: usize = 128;
/// The ack line's offset in the region.
pub const ACK_LINE: usize = 256;
/// Slot 0's offset in the region (slot 1 follows at `SLOTS_BASE + slotBytes`).
pub const SLOTS_BASE: usize = 384;

// Header [0, 128), written by the host application once.
/// Header: `magic` ([`MAGIC`]).
pub const H_MAGIC: usize = 0;
/// Header: `abi_version` ([`ABI_VERSION`]).
pub const H_ABI: usize = 4;
/// Header: `region_bytes` ([`Geometry::region_bytes`]).
pub const H_REGION_BYTES: usize = 8;
/// Header: `flags` ([`FLAG_RENDER`], [`FLAG_ACK_WAKE`]).
pub const H_FLAGS: usize = 12;
/// Header: `chain_key`, the control-assigned chain key (`u64`).
pub const H_CHAIN_KEY: usize = 16;
/// Header: `instance_id`, a random id per region, also sent in `chain.load` (`u64`).
pub const H_INSTANCE_ID: usize = 24;
/// Header: `sample_rate`, as `f64` bits.
pub const H_SAMPLE_RATE: usize = 32;
/// Header: `max_frames`, at most [`MAX_FRAMES`], a multiple of 32.
pub const H_MAX_FRAMES: usize = 40;
/// Header: `ch_in`, the input channels, at most [`MAX_CHANNELS`].
pub const H_CH_IN: usize = 44;
/// Header: `ch_out`, the output channels, at most [`MAX_CHANNELS`].
pub const H_CH_OUT: usize = 48;
/// Header: `max_midi`, at most [`MAX_MIDI`] records per block.
pub const H_MAX_MIDI: usize = 52;
/// Header: `max_params`, at most [`MAX_PARAMS`] changes per block.
pub const H_MAX_PARAMS: usize = 56;
/// Header: `tap_slot`, the slot after which the tap sits ([`NO_TAP`]: none).
pub const H_TAP_SLOT: usize = 60;
/// Header: `slot_bytes` ([`Geometry::slot_bytes`]).
pub const H_SLOT_BYTES: usize = 64;
/// Header: `slot_off0`, slot 0's offset ([`SLOTS_BASE`]).
pub const H_SLOT_OFF0: usize = 68;
/// Header: `slot_off1`, slot 1's offset (`SLOTS_BASE + slot_bytes`).
pub const H_SLOT_OFF1: usize = 72;
/// Header: `in_off`, the input plane's offset from a slot's base.
pub const H_IN_OFF: usize = 76;
/// Header: `out_off`, the output plane's offset from a slot's base.
pub const H_OUT_OFF: usize = 80;
/// Header: `midi_off`, the MIDI plane's offset from a slot's base.
pub const H_MIDI_OFF: usize = 84;
/// Header: `param_off`, the parameter plane's offset from a slot's base.
pub const H_PARAM_OFF: usize = 88;
/// Header: `aux_in_channels`, the auxiliary (sidechain) input channels, at most [`MAX_CHANNELS`].
pub const H_AUX_IN_CH: usize = 92;
/// Header: `aux_in_off`, the auxiliary input plane's offset from a slot's base.
pub const H_AUX_IN_OFF: usize = 96;
/// Header: `note_expr_off`, the note-expression plane's offset from a slot's base.
pub const H_NOTE_EXPR_OFF: usize = 100;
/// Header: `sysex_off`, the SysEx plane's offset from a slot's base.
pub const H_SYSEX_OFF: usize = 104;
/// Header: reserved to the end of the line, written 0.
pub const H_RESERVED: usize = 108;

/// Header flags.
pub const FLAG_RENDER: u32 = 1 << 0;
/// Header flag bit 1: the child wakes the host application's waiter after each ack (a render set's synchronous exchange).
pub const FLAG_ACK_WAKE: u32 = 1 << 1;

// Doorbell line [128, 256), supervisor -> child.
/// Doorbell: `seq`, the last published block (supervisor, Release).
pub const D_SEQ: usize = 128;
/// Doorbell: `ping`, the supervisor's wedge-detector nonce (0: none).
pub const D_PING: usize = 136;
/// Doorbell: reserved to the end of the line, written 0.
pub const D_RESERVED: usize = 144;

// Ack line [256, 384), child -> supervisor.
/// Ack: `ack`, the seq of the last completed block (child, Release).
pub const A_ACK: usize = 256;
/// Ack: `processed_blocks`, cumulative.
pub const A_PROCESSED: usize = 264;
/// Ack: `pong`, the last ping the chain thread answered (Release).
pub const A_PONG: usize = 272;
/// Ack: `in_slot`, slot + 1 while the chain thread is inside a plugin's process call, else 0.
pub const A_IN_SLOT: usize = 280;
/// The chain's ring group as the child's reader last stored it (the hub switch: accepted at +284 of the ack line,
/// the child's line, written by the child's reader). The host application never reads it for the exchange.
pub const A_GROUP: usize = 284;
/// Ack: `process_hist`, block counts by the child's process time over the period, in 1/20 steps.
pub const A_HIST: usize = 288;
/// The buckets of `process_hist` (the last one counts 75 % of the period and over).
pub const HIST_BUCKETS: usize = 16;
/// Ack: reserved to the end of the line, written 0.
pub const A_RESERVED: usize = 352;

// Slot request line [0, 128), supervisor -> child (offsets from the slot's base).
/// Request: `block_seq`, the seq this slot holds.
pub const S_BLOCK_SEQ: usize = 0;
/// Request: `frames`, the block's frames, at most `max_frames`.
pub const S_FRAMES: usize = 8;
/// Request: `block_flags` (the transport bits, [`BF_RESET`], [`BF_DISCONTINUITY`]).
pub const S_BLOCK_FLAGS: usize = 12;
/// Request: `midi_count`, at most `max_midi`.
pub const S_MIDI_COUNT: usize = 16;
/// Request: `param_count`, at most `max_params`.
pub const S_PARAM_COUNT: usize = 20;
/// Request: `time_sig`, `numerator | denominator << 16`.
pub const S_TIME_SIG: usize = 24;
/// Request: `note_expr_count`, at most [`MAX_NOTE_EXPRESSIONS`].
pub const S_NOTE_EXPR_COUNT: usize = 28;
/// Alias for the slot offset at +28 (formerly reserved, now [`S_NOTE_EXPR_COUNT`]).
pub const S_RESERVED0: usize = 28;
/// Request: `ppq`, the block's position in quarter notes (`f64` bits).
pub const S_PPQ: usize = 32;
/// Request: `bpm` (`f64` bits).
pub const S_BPM: usize = 40;
/// Request: `time_seconds`, the block's position in seconds (`f64` bits).
pub const S_TIME_SECONDS: usize = 48;
/// Request: `time_samples`, the block's position in frames (`i64` bits).
pub const S_TIME_SAMPLES: usize = 56;
/// Request: `loop_start_ppq` (`f64` bits).
pub const S_LOOP_START_PPQ: usize = 64;
/// Request: `loop_end_ppq` (`f64` bits).
pub const S_LOOP_END_PPQ: usize = 72;
/// Request: `bar_start_ppq`, the current bar's start (`f64` bits).
pub const S_BAR_START_PPQ: usize = 80;
/// Request: `output_host_time`, when the block is heard, in host ticks.
pub const S_OUTPUT_HOST_TIME: usize = 88;
/// Request: `sysex_count`, at most [`MAX_SYSEX`].
pub const S_SYSEX_COUNT: usize = 96;
/// Request: reserved to the end of the line, written 0.
pub const S_RESERVED1: usize = 100;

// Slot response line [128, 256), child -> supervisor.
/// Response: `echo_seq`, the seq the child processed into this slot.
pub const R_ECHO: usize = 128;
/// Response: `status` (the `ST_*` bits).
pub const R_STATUS: usize = 136;
/// Was 3.0's `latencyFrames` (the chain's latency now), which nothing read: PDC is a compile-time
/// quantity that only `chain.loaded` and `latency.changed` move. Reserved: written 0, never read, and **never
/// reused**, so a 3.0 child that still writes a latency here cannot be misread as any 3.1 field.
pub const R_RESERVED_LATENCY: usize = 140;
/// Response: `process_ns`, the child's time for this block.
pub const R_PROCESS_NS: usize = 144;
/// Response: `tap_peak_l`, the tap's left block peak before the insert (`f32` bits).
pub const R_TAP_PEAK_L: usize = 148;
/// Response: `tap_peak_r`, the tap's right block peak before the insert (`f32` bits).
pub const R_TAP_PEAK_R: usize = 152;
/// Response: `tap_sumsq_l`, the tap's left sum of squares before the insert (`f32` bits).
pub const R_TAP_SUMSQ_L: usize = 156;
/// Response: `tap_sumsq_r`, the tap's right sum of squares before the insert (`f32` bits).
pub const R_TAP_SUMSQ_R: usize = 160;
/// Response: reserved to the end of the line, written 0.
pub const R_RESERVED: usize = 164;

/// Where a slot's planes start.
pub const PLANES: usize = 256;

/// `block_flags`' transport bits live with the transport that sets them (orrery-time), re-exported here so the
/// layout keeps every flag; reset and discontinuity are the region's own.
pub use orrery_time::{
    BF_BAR_START_VALID, BF_LOOP_POINTS_VALID, BF_LOOPING, BF_PLAYING, BF_RECORDING,
};
/// All notes off + `reset()` before processing.
pub const BF_RESET: u32 = 1 << 8;
/// Blocks were skipped before this one (a breaker close, a depth change).
pub const BF_DISCONTINUITY: u32 = 1 << 9;

/// Response `status` bits.
pub const ST_PROCESSED: u32 = 1 << 0;
/// Response `status` bit 1: the block was skipped (the chain was busy).
pub const ST_SKIPPED: u32 = 1 << 1;
/// Response `status` bit 2: a plugin threw during the block.
pub const ST_THREW: u32 = 1 << 2;
/// At least one **hosted** slot passed its audio through in this block (a reactivation's handover or
/// bypass; a quarantined slot never sets it). Not a miss: the block plays, and the host application counts `bridgeSlotBypassed`.
pub const ST_BYPASSED: u32 = 1 << 3;

/// A MIDI record `{offset u32, bytes u32, data[16]}`.
pub const MIDI_RECORD: usize = 24;
/// The size of a parameter change record `{id u32, value f32, offset u32}`.
pub const PARAM_RECORD: usize = 12;
/// The size of a per-note expression record `{offset u32, kind u16, channel u8, key u8, note_id i32, flags u32, value f64}`.
pub const NOTE_EXPR_RECORD: usize = 24;
/// The maximum payload length in bytes of one SysEx record in the SysEx plane.
pub const MAX_SYSEX_BYTES: usize = 256;
/// The size of one SysEx record `{offset u32, bytes u32, data[256]}`.
pub const SYSEX_RECORD: usize = 8 + MAX_SYSEX_BYTES;

// Limits.
/// The most frames of one block.
pub const MAX_FRAMES: u32 = 8192;
/// The most channels in or out (supports 7.1.4 spatial audio at 12 channels and 3rd-order Ambisonics at 16 channels).
pub const MAX_CHANNELS: u32 = 16;
/// The most MIDI records of one block.
pub const MAX_MIDI: u32 = 1024;
/// The most parameter changes of one block.
pub const MAX_PARAMS: u32 = 256;
/// The most per-note expression records of one block.
pub const MAX_NOTE_EXPRESSIONS: u32 = 256;
/// The most bounded SysEx messages of one block.
pub const MAX_SYSEX: u32 = 16;
/// The longest dry-delay compensation capacity in frames (one second of lookahead at 384 kHz).
pub const MAX_DRY_LATENCY: usize = 384_000;
/// The most slots of one chain.
pub const MAX_SLOTS: usize = 32;
/// `tap_slot`'s value for no tap.
pub const NO_TAP: u32 = u32::MAX;

/// Scales dry-delay compensation capacity to one second at `sample_rate`, clamped to `48_000..=MAX_DRY_LATENCY`.
#[inline]
pub fn dry_latency_for_rate(sample_rate: f64) -> usize {
    if sample_rate.is_finite() && sample_rate > 0.0 {
        (sample_rate.ceil() as usize).clamp(48_000, MAX_DRY_LATENCY)
    } else {
        MAX_DRY_LATENCY
    }
}

/// Rounds `frames` up to a multiple of 32 (minimum 32, clamped to [`MAX_FRAMES`]).
#[inline]
pub const fn round_max_frames(frames: u32) -> u32 {
    let min = if frames < 32 { 32 } else { frames };
    let rounded = min.div_ceil(32) * 32;
    if rounded > MAX_FRAMES {
        MAX_FRAMES
    } else {
        rounded
    }
}

/// One sample-accurate parameter change in a block: `id` (`slot << 24 | index`, or a slot-local index), normalized
/// `value` (`0.0..=1.0`), and 0-indexed sample frame `offset` within the block.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ParamChange {
    /// The parameter identifier (`slot << 24 | index` on the region wire, or a slot-local index).
    pub id: u32,
    /// The normalized value (`0.0..=1.0`).
    pub value: f32,
    /// The 0-indexed frame offset within the current audio block.
    pub offset: u32,
}

impl ParamChange {
    /// A parameter change at frame offset `0`.
    #[inline]
    pub const fn new(id: u32, value: f32) -> ParamChange {
        ParamChange {
            id,
            value,
            offset: 0,
        }
    }

    /// A parameter change at 0-indexed frame `offset` within the current block.
    #[inline]
    pub const fn at(id: u32, value: f32, offset: u32) -> ParamChange {
        ParamChange { id, value, offset }
    }

    /// A parameter change targeting `slot` and `index` (`slot << 24 | index`) at frame `offset`.
    #[inline]
    pub const fn for_slot(slot: u8, index: u32, value: f32, offset: u32) -> ParamChange {
        ParamChange {
            id: ((slot as u32) << 24) | (index & 0x00ff_ffff),
            value,
            offset,
        }
    }

    /// The slot index (`id >> 24`).
    #[inline]
    pub const fn slot(self) -> usize {
        (self.id >> 24) as usize
    }

    /// The slot-local parameter index (`id & 0x00ff_ffff`).
    #[inline]
    pub const fn index(self) -> u32 {
        self.id & 0x00ff_ffff
    }

    /// Encodes this record into its three `u32` wire words.
    #[inline]
    pub fn to_words(self) -> [u32; 3] {
        [self.id, self.value.clamp(0.0, 1.0).to_bits(), self.offset]
    }

    /// Decodes a parameter change from its three `u32` wire words.
    #[inline]
    pub fn from_words(words: [u32; 3]) -> ParamChange {
        ParamChange {
            id: words[0],
            value: f32::from_bits(words[1]),
            offset: words[2],
        }
    }
}

impl From<(u32, f32)> for ParamChange {
    #[inline]
    fn from((id, value): (u32, f32)) -> ParamChange {
        ParamChange::new(id, value)
    }
}

impl From<(u32, f32, u32)> for ParamChange {
    #[inline]
    fn from((id, value, offset): (u32, f32, u32)) -> ParamChange {
        ParamChange::at(id, value, offset)
    }
}

/// The dimension of an MPE or per-note expression event.
#[repr(u16)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NoteExpressionKind {
    /// Per-note linear gain (`0.0..=4.0`, where `1.0` is unity `0 dB`).
    #[default]
    Volume = 0,
    /// Per-note stereo pan (`0.0` left, `0.5` center, `1.0` right).
    Pan = 1,
    /// Per-note tuning offset in semitones (`-120.0..=120.0`, `0.0` centered).
    Tuning = 2,
    /// Per-note vibrato depth (`0.0..=1.0`).
    Vibrato = 3,
    /// Per-note expression level (`0.0..=1.0`).
    Expression = 4,
    /// Per-note brightness / MPE timbre (`0.0..=1.0`).
    Brightness = 5,
    /// Per-note pressure / MPE aftertouch (`0.0..=1.0`).
    Pressure = 6,
}

impl NoteExpressionKind {
    /// The wire code of this expression kind.
    #[inline]
    pub const fn code(self) -> u16 {
        self as u16
    }

    /// Decodes a wire code into its expression kind (`None` for an unknown code).
    #[inline]
    pub const fn from_code(code: u16) -> Option<NoteExpressionKind> {
        match code {
            0 => Some(NoteExpressionKind::Volume),
            1 => Some(NoteExpressionKind::Pan),
            2 => Some(NoteExpressionKind::Tuning),
            3 => Some(NoteExpressionKind::Vibrato),
            4 => Some(NoteExpressionKind::Expression),
            5 => Some(NoteExpressionKind::Brightness),
            6 => Some(NoteExpressionKind::Pressure),
            _ => None,
        }
    }
}

/// One MPE or per-note expression event in a block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteExpression {
    /// The 0-indexed frame offset within the current block.
    pub offset: u32,
    /// Which per-note dimension is modulated.
    pub kind: NoteExpressionKind,
    /// The MIDI channel (`0..16`, or `0xff` for wildcard).
    pub channel: u8,
    /// The MIDI note key (`0..128`, or `0xff` for wildcard).
    pub key: u8,
    /// An explicit voice/note identifier (`-1` when addressed by `(channel, key)`).
    pub note_id: i32,
    /// The expression value (see [`NoteExpressionKind`] for each dimension's range).
    pub value: f64,
}

impl Default for NoteExpression {
    fn default() -> NoteExpression {
        NoteExpression {
            offset: 0,
            kind: NoteExpressionKind::Volume,
            channel: 0,
            key: 0,
            note_id: -1,
            value: 0.0,
        }
    }
}

impl NoteExpression {
    /// A per-note expression addressed by `(channel, key)` (`note_id = -1`) at frame `offset`.
    #[inline]
    pub const fn new(
        offset: u32,
        kind: NoteExpressionKind,
        channel: u8,
        key: u8,
        value: f64,
    ) -> NoteExpression {
        NoteExpression {
            offset,
            kind,
            channel,
            key,
            note_id: -1,
            value,
        }
    }

    /// A per-note expression carrying an explicit `note_id` at frame `offset`.
    #[inline]
    pub const fn with_note_id(
        offset: u32,
        kind: NoteExpressionKind,
        channel: u8,
        key: u8,
        note_id: i32,
        value: f64,
    ) -> NoteExpression {
        NoteExpression {
            offset,
            kind,
            channel,
            key,
            note_id,
            value,
        }
    }

    /// Encodes this record into six little-endian `u32` wire words (`24` bytes).
    #[inline]
    pub fn to_words(self) -> [u32; 6] {
        let bits = self.value.to_bits();
        let meta = u32::from(self.kind.code())
            | (u32::from(self.channel) << 16)
            | (u32::from(self.key) << 24);
        [
            self.offset,
            meta,
            self.note_id as u32,
            0,
            bits as u32,
            (bits >> 32) as u32,
        ]
    }

    /// Decodes six `u32` wire words into a [`NoteExpression`] (`None` if the kind code is unknown or `value` is not finite).
    #[inline]
    pub fn from_words(w: [u32; 6]) -> Option<NoteExpression> {
        let kind = NoteExpressionKind::from_code((w[1] & 0xffff) as u16)?;
        let channel = ((w[1] >> 16) & 0xff) as u8;
        let key = ((w[1] >> 24) & 0xff) as u8;
        let value = f64::from_bits(u64::from(w[4]) | (u64::from(w[5]) << 32));
        if !value.is_finite() {
            return None;
        }
        Some(NoteExpression {
            offset: w[0],
            kind,
            channel,
            key,
            note_id: w[2] as i32,
            value,
        })
    }
}

/// A borrowed SysEx message scheduled at a 0-indexed frame `offset` within a block (bounded to [`MAX_SYSEX_BYTES`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SysExEvent<'a> {
    /// The 0-indexed frame offset within the current block.
    pub offset: u32,
    /// The SysEx payload bytes (clamped or validated to at most [`MAX_SYSEX_BYTES`]).
    pub data: &'a [u8],
}

impl<'a> SysExEvent<'a> {
    /// A SysEx payload scheduled at frame `offset`.
    #[inline]
    pub const fn new(offset: u32, data: &'a [u8]) -> SysExEvent<'a> {
        SysExEvent { offset, data }
    }
}

/// An owned, fixed-capacity SysEx record (`Copy`, suitable for pre-allocated realtime buffers).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SysExPacket {
    /// The 0-indexed frame offset within the current block.
    pub offset: u32,
    /// How many bytes of `data` are active (`0..=MAX_SYSEX_BYTES`).
    pub len: u16,
    /// The bounded SysEx payload bytes.
    pub data: [u8; MAX_SYSEX_BYTES],
}

impl Default for SysExPacket {
    fn default() -> SysExPacket {
        SysExPacket {
            offset: 0,
            len: 0,
            data: [0u8; MAX_SYSEX_BYTES],
        }
    }
}

impl SysExPacket {
    /// Copies `bytes` (truncated to [`MAX_SYSEX_BYTES`]) into a fixed-capacity packet at `offset`.
    #[inline]
    pub fn from_bytes(offset: u32, bytes: &[u8]) -> SysExPacket {
        let n = bytes.len().min(MAX_SYSEX_BYTES);
        let mut data = [0u8; MAX_SYSEX_BYTES];
        data[..n].copy_from_slice(&bytes[..n]);
        SysExPacket {
            offset,
            len: n as u16,
            data,
        }
    }

    /// The active SysEx payload slice.
    #[inline]
    pub fn payload(&self) -> &[u8] {
        &self.data[..usize::from(self.len).min(MAX_SYSEX_BYTES)]
    }
}

// The child page (for attribution): one 16 KiB page. Lines 0-3: the ring-group hub words (supervisor -> child). From 1,024
// the child's status record and its own counters (child -> supervisor).
/// The child page's size: one 16 KiB page.
pub const CHILD_PAGE_BYTES: usize = 16 * 1024;
/// The ring groups, one hub line each.
pub const RING_GROUPS: usize = 4;
/// Each ring group's hub word offset in the child page (supervisor, Release).
pub const P_HUB: [usize; RING_GROUPS] = [0, 128, 256, 384];
/// On each hub line, after the hub word: the host-ticks stamp of the group's last ring. A documented diagnostic word
/// a Relaxed store by the callback, for the child's wake-to-run measurement; explicitly NOT part of
/// the child contract (a child must not depend on it; the host application never reads it).
pub const P_RING_STAMP: usize = 8;
/// Where the child's status record starts in the child page.
pub const P_STATUS: usize = 1024;
/// Status: `op`, the message-thread op in progress (`OP_*`).
pub const P_OP: usize = 1024;
/// Status: `slot`, the slot the op is on.
pub const P_SLOT: usize = 1028;
/// Status: `chain_key`, the chain the op is on.
pub const P_CHAIN_KEY: usize = 1032;
/// Status: `op_start_ticks`, when the op started, in host ticks (0 when it ends).
pub const P_OP_START_TICKS: usize = 1040;
/// Status: `name`, the plugin's name (UTF-8, NUL padded).
pub const P_NAME: usize = 1048;
/// The size of `name` in bytes.
pub const P_NAME_BYTES: usize = 64;
/// Where the child's own counters start in the child page.
pub const P_COUNTERS: usize = 1152;
/// Chain-thread wakes that found `seq` unchanged (child-counted).
pub const P_SPURIOUS_WAKES: usize = 1152;
/// Chain-thread joins that fell back to time-constraint only.
pub const P_WG_FALLBACKS: usize = 1160;
/// Chain threads currently joined to the workgroup.
pub const P_WG_JOINED: usize = 1168;

/// Status record `op` codes (the message-thread op in progress).
pub const OP_NONE: u32 = 0;
/// Status op: loading a plugin.
pub const OP_LOAD: u32 = 1;
/// Status op: preparing a plugin.
pub const OP_PREPARE: u32 = 2;
/// Status op: setting a plugin's state.
pub const OP_SET_STATE: u32 = 3;
/// Status op: reading a plugin's state.
pub const OP_GET_STATE: u32 = 4;
/// Status op: an editor call.
pub const OP_EDITOR: u32 = 5;
/// Status op: unloading a plugin.
pub const OP_UNLOAD: u32 = 6;

/// The op's name, for reports (`none` for an unknown code).
pub fn op_name(op: u32) -> &'static str {
    match op {
        OP_LOAD => "load",
        OP_PREPARE => "prepare",
        OP_SET_STATE => "setState",
        OP_GET_STATE => "getState",
        OP_EDITOR => "editor",
        OP_UNLOAD => "unload",
        _ => "none",
    }
}

// The control frame header: 24 bytes, little-endian.
/// Frame header: `frame_len`, the bytes after this field (`20 + meta_len + blob_len`).
pub const F_FRAME_LEN: usize = 0;
/// Frame header: `kind` (`u16`).
pub const F_KIND: usize = 4;
/// Frame header: `flags` (`u16`).
pub const F_FLAGS: usize = 6;
/// Frame header: `id`, the request id (`u64`).
pub const F_ID: usize = 8;
/// Frame header: `meta_len`, the JSON meta's length.
pub const F_META_LEN: usize = 16;
/// Frame header: `blob_len`, the raw blob's length.
pub const F_BLOB_LEN: usize = 20;
/// The frame header's size in bytes.
pub const FRAME_HEADER: usize = 24;

const _: () = {
    assert!(H_RESERVED + 5 * 4 == DOORBELL_LINE);
    assert!(D_RESERVED + 14 * 8 == ACK_LINE);
    assert!(A_HIST + HIST_BUCKETS * 4 == A_RESERVED);
    assert!(A_RESERVED + 4 * 8 == SLOTS_BASE);
    assert!(S_RESERVED1 + 7 * 4 == LINE);
    assert!(S_OUTPUT_HOST_TIME + 8 == S_SYSEX_COUNT);
    assert!(S_SYSEX_COUNT + 4 == S_RESERVED1);
    assert!(R_RESERVED + 23 * 4 == PLANES);
    assert!(H_CHAIN_KEY.is_multiple_of(8) && H_SAMPLE_RATE.is_multiple_of(8));
    assert!(D_SEQ.is_multiple_of(8) && A_ACK.is_multiple_of(8) && R_ECHO.is_multiple_of(8));
    assert!(P_NAME + P_NAME_BYTES <= P_COUNTERS);
    assert!(P_WG_JOINED + 8 <= CHILD_PAGE_BYTES);
    assert!(F_BLOB_LEN + 4 == FRAME_HEADER);
};

/// A chain's geometry: chosen by the host application, kept by the host application, never read back from the region.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Geometry {
    /// The most frames of one block.
    pub max_frames: u32,
    /// The input channels.
    pub ch_in: u32,
    /// The output channels.
    pub ch_out: u32,
    /// Optional auxiliary (sidechain) input channels (`0` when absent, at most [`MAX_CHANNELS`]).
    pub aux_in_channels: u32,
    /// The most MIDI records of one block.
    pub max_midi: u32,
    /// The most parameter changes of one block.
    pub max_params: u32,
    /// The slot after which the tap sits ([`NO_TAP`]: none).
    pub tap_slot: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// Why a [`Geometry`] is refused: its `Display` names the bound it breaks.
pub struct GeometryError(&'static str);

impl GeometryError {
    /// The bound the geometry breaks.
    pub fn bound(&self) -> &'static str {
        self.0
    }
}

impl std::fmt::Display for GeometryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the geometry breaks its bound: {}", self.0)
    }
}

impl std::error::Error for GeometryError {}

impl Geometry {
    /// The common stereo chain: 2 / 2 channels, 0 auxiliary inputs, 1,024 MIDI records, 256 params, no tap.
    pub fn stereo(max_frames: u32) -> Geometry {
        Geometry {
            max_frames,
            ch_in: 2,
            ch_out: 2,
            aux_in_channels: 0,
            max_midi: MAX_MIDI,
            max_params: MAX_PARAMS,
            tap_slot: NO_TAP,
        }
    }

    /// [`Geometry::stereo`] with `max_frames` rounded up to a multiple of 32 (minimum 32).
    pub fn stereo_rounded(max_frames: u32) -> Geometry {
        Geometry::stereo(round_max_frames(max_frames))
    }

    /// Returns a copy of this geometry with `max_frames` rounded up to a multiple of 32 (minimum 32).
    pub const fn with_rounded_frames(mut self) -> Geometry {
        self.max_frames = round_max_frames(self.max_frames);
        self
    }

    /// The geometry's limits: an error names the first one broken.
    pub fn validate(&self) -> Result<(), GeometryError> {
        if self.max_frames == 0
            || !self.max_frames.is_multiple_of(32)
            || self.max_frames > MAX_FRAMES
        {
            return Err(GeometryError(
                "maxFrames must be a multiple of 32 in 32..=8192",
            ));
        }
        if self.ch_in > MAX_CHANNELS
            || self.ch_out == 0
            || self.ch_out > MAX_CHANNELS
            || self.aux_in_channels > MAX_CHANNELS
        {
            return Err(GeometryError(
                "chIn <= 16, 1 <= chOut <= 16, auxInChannels <= 16",
            ));
        }
        if self.max_midi > MAX_MIDI || self.max_params > MAX_PARAMS {
            return Err(GeometryError("maxMidi <= 1024, maxParams <= 256"));
        }
        if self.tap_slot != NO_TAP && self.tap_slot as usize >= MAX_SLOTS {
            return Err(GeometryError("tapSlot < 32 or none"));
        }
        Ok(())
    }

    /// The plane offsets from a slot's base.
    #[inline]
    pub fn in_off(&self) -> usize {
        PLANES
    }

    #[inline]
    /// The output plane's offset from a slot's base.
    pub fn out_off(&self) -> usize {
        PLANES + (self.ch_in * self.max_frames) as usize * 4
    }

    #[inline]
    /// The auxiliary (sidechain) input plane's offset from a slot's base.
    pub fn aux_in_off(&self) -> usize {
        self.out_off() + (self.ch_out * self.max_frames) as usize * 4
    }

    #[inline]
    /// The MIDI plane's offset from a slot's base.
    pub fn midi_off(&self) -> usize {
        self.aux_in_off() + (self.aux_in_channels * self.max_frames) as usize * 4
    }

    #[inline]
    /// The parameter plane's offset from a slot's base.
    pub fn param_off(&self) -> usize {
        self.midi_off() + self.max_midi as usize * MIDI_RECORD
    }

    #[inline]
    /// The per-note expression plane's offset from a slot's base (8-byte aligned).
    pub fn note_expr_off(&self) -> usize {
        (self.param_off() + self.max_params as usize * PARAM_RECORD).div_ceil(8) * 8
    }

    #[inline]
    /// The bounded SysEx plane's offset from a slot's base.
    pub fn sysex_off(&self) -> usize {
        self.note_expr_off() + MAX_NOTE_EXPRESSIONS as usize * NOTE_EXPR_RECORD
    }

    /// The total bytes of one slot, rounded up to a 128-byte cache line.
    #[inline]
    pub fn slot_bytes(&self) -> usize {
        (self.sysex_off() + MAX_SYSEX as usize * SYSEX_RECORD).div_ceil(LINE) * LINE
    }

    #[inline]
    /// Slot `k`'s offset in the region (by `k`'s parity: two slots).
    pub fn slot_off(&self, k: usize) -> usize {
        SLOTS_BASE + (k & 1) * self.slot_bytes()
    }

    /// 384 + 2 × slotBytes (the header's `regionBytes`).
    #[inline]
    pub fn region_bytes(&self) -> usize {
        SLOTS_BASE + 2 * self.slot_bytes()
    }

    /// The mapped size: `region_bytes` rounded up to 16 KiB pages.
    #[inline]
    pub fn mapped_bytes(&self) -> usize {
        self.region_bytes().div_ceil(CHILD_PAGE_BYTES) * CHILD_PAGE_BYTES
    }
}

/// What a C field is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A `u16`.
    U16,
    /// A `u32`.
    U32,
    /// A `u64`.
    U64,
    /// An `f32` stored as its bits.
    F32Bits,
    /// An `f64` stored as its bits.
    F64Bits,
    /// Raw bytes.
    Bytes,
    /// A reserved `u32`, written 0.
    Reserved32,
    /// A reserved `u64`, written 0.
    Reserved64,
}

impl Kind {
    /// The field's width in bytes.
    pub fn width(self) -> usize {
        match self {
            Kind::U16 => 2,
            Kind::U32 | Kind::F32Bits | Kind::Reserved32 => 4,
            Kind::U64 | Kind::F64Bits | Kind::Reserved64 => 8,
            Kind::Bytes => 1,
        }
    }
}

/// A struct of the C header: a name, its size, and its fields (offsets within the struct).
#[derive(Clone, Copy, Debug)]
pub struct Section {
    /// The struct's neutral tag (a generator adds its own prefix).
    pub tag: &'static str,
    /// The struct's size in bytes.
    pub size: usize,
    /// Its fields, in order.
    pub fields: &'static [Field],
    /// A one-line description.
    pub doc: &'static str,
}

#[derive(Clone, Copy, Debug)]
/// One field of a [`Section`].
pub struct Field {
    /// The field's name.
    pub name: &'static str,
    /// Its offset within the struct.
    pub offset: usize,
    /// Its kind.
    pub kind: Kind,
    /// The number of elements (1 for a scalar).
    pub count: usize,
    /// A one-line description (may be empty).
    pub doc: &'static str,
}

const fn f(
    name: &'static str,
    offset: usize,
    kind: Kind,
    count: usize,
    doc: &'static str,
) -> Field {
    Field {
        name,
        offset,
        kind,
        count,
        doc,
    }
}

use Kind::*;

/// The header line's fields.
pub const HEADER_FIELDS: &[Field] = &[
    f("magic", H_MAGIC, U32, 1, "0x43534153 \"SASC\""),
    f("abi_version", H_ABI, U32, 1, "major<<16 | minor; 3.1"),
    f(
        "region_bytes",
        H_REGION_BYTES,
        U32,
        1,
        "384 + 2 x slot_bytes",
    ),
    f("flags", H_FLAGS, U32, 1, "bit 0 render set, bit 1 ack wake"),
    f(
        "chain_key",
        H_CHAIN_KEY,
        U64,
        1,
        "the control-assigned chain key",
    ),
    f(
        "instance_id",
        H_INSTANCE_ID,
        U64,
        1,
        "a random id per region, also in chain.load",
    ),
    f("sample_rate", H_SAMPLE_RATE, F64Bits, 1, "f64 bits"),
    f(
        "max_frames",
        H_MAX_FRAMES,
        U32,
        1,
        "<= 8192, a multiple of 32",
    ),
    f("ch_in", H_CH_IN, U32, 1, "<= 16"),
    f("ch_out", H_CH_OUT, U32, 1, "<= 16"),
    f("max_midi", H_MAX_MIDI, U32, 1, "<= 1024"),
    f("max_params", H_MAX_PARAMS, U32, 1, "<= 256"),
    f(
        "tap_slot",
        H_TAP_SLOT,
        U32,
        1,
        "the slot after which the tap sits; ~0 = none",
    ),
    f(
        "slot_bytes",
        H_SLOT_BYTES,
        U32,
        1,
        "round128(sysex_off + 16 x 264)",
    ),
    f("slot_off0", H_SLOT_OFF0, U32, 1, "384"),
    f("slot_off1", H_SLOT_OFF1, U32, 1, "384 + slot_bytes"),
    f(
        "in_off",
        H_IN_OFF,
        U32,
        1,
        "plane offsets from a slot's base",
    ),
    f("out_off", H_OUT_OFF, U32, 1, ""),
    f("midi_off", H_MIDI_OFF, U32, 1, ""),
    f("param_off", H_PARAM_OFF, U32, 1, ""),
    f("aux_in_channels", H_AUX_IN_CH, U32, 1, "<= 16"),
    f("aux_in_off", H_AUX_IN_OFF, U32, 1, ""),
    f("note_expr_off", H_NOTE_EXPR_OFF, U32, 1, ""),
    f("sysex_off", H_SYSEX_OFF, U32, 1, ""),
    f("reserved", H_RESERVED, Reserved32, 5, "0"),
];

/// The doorbell line's fields.
pub const DOORBELL_FIELDS: &[Field] = &[
    f(
        "seq",
        D_SEQ - DOORBELL_LINE,
        U64,
        1,
        "the last published block (callback; Release). Parked and render chains wait on it",
    ),
    f(
        "ping",
        D_PING - DOORBELL_LINE,
        U64,
        1,
        "the wedge detector's nonce (supervisor); 0 = none",
    ),
    f("reserved", D_RESERVED - DOORBELL_LINE, Reserved64, 14, "0"),
];

/// The ack line's fields.
pub const ACK_FIELDS: &[Field] = &[
    f(
        "ack",
        A_ACK - ACK_LINE,
        U64,
        1,
        "the seq of the last completed block (Release)",
    ),
    f(
        "processed_blocks",
        A_PROCESSED - ACK_LINE,
        U64,
        1,
        "cumulative",
    ),
    f(
        "pong",
        A_PONG - ACK_LINE,
        U64,
        1,
        "the last ping the CHAIN THREAD answered (Release)",
    ),
    f(
        "in_slot",
        A_IN_SLOT - ACK_LINE,
        U32,
        1,
        "slot + 1 while inside a plugin's processBlock, else 0",
    ),
    f(
        "group",
        A_GROUP - ACK_LINE,
        U32,
        1,
        "the ring group, written by the child's READER (Release; the hub switch); the host never reads it for the exchange",
    ),
    f(
        "process_hist",
        A_HIST - ACK_LINE,
        U32,
        HIST_BUCKETS,
        "block counts by processNs/period in 1/20 steps; 15 = >= 75 %",
    ),
    f("reserved", A_RESERVED - ACK_LINE, Reserved64, 4, "0"),
];

/// A slot's request and response lines' fields.
pub const REQUEST_FIELDS: &[Field] = &[
    f(
        "block_seq",
        S_BLOCK_SEQ,
        U64,
        1,
        "the seq this slot holds (host)",
    ),
    f("frames", S_FRAMES, U32, 1, "<= max_frames"),
    f(
        "block_flags",
        S_BLOCK_FLAGS,
        U32,
        1,
        "transport bits 0-4; bit 8 reset; bit 9 discontinuity",
    ),
    f("midi_count", S_MIDI_COUNT, U32, 1, "<= max_midi"),
    f("param_count", S_PARAM_COUNT, U32, 1, "<= max_params"),
    f("time_sig", S_TIME_SIG, U32, 1, "num | den << 16"),
    f("note_expr_count", S_NOTE_EXPR_COUNT, U32, 1, "<= 256"),
    f("ppq", S_PPQ, F64Bits, 1, ""),
    f("bpm", S_BPM, F64Bits, 1, ""),
    f("time_seconds", S_TIME_SECONDS, F64Bits, 1, ""),
    f("time_samples", S_TIME_SAMPLES, U64, 1, "i64 bits"),
    f("loop_start_ppq", S_LOOP_START_PPQ, F64Bits, 1, ""),
    f("loop_end_ppq", S_LOOP_END_PPQ, F64Bits, 1, ""),
    f("bar_start_ppq", S_BAR_START_PPQ, F64Bits, 1, ""),
    f("output_host_time", S_OUTPUT_HOST_TIME, U64, 1, "host ticks"),
    f("sysex_count", S_SYSEX_COUNT, U32, 1, "<= 16"),
    f("reserved1", S_RESERVED1, Reserved32, 7, "0"),
    f(
        "echo_seq",
        R_ECHO,
        U64,
        1,
        "child: the seq it processed into this slot",
    ),
    f(
        "status",
        R_STATUS,
        U32,
        1,
        "bit 0 processed, bit 1 skipped (busy), bit 2 a plugin threw, bit 3 a hosted slot passed through",
    ),
    f(
        "reserved_latency",
        R_RESERVED_LATENCY,
        Reserved32,
        1,
        "3.0's latencyFrames, removed; written 0, never read, never reused",
    ),
    f(
        "process_ns",
        R_PROCESS_NS,
        U32,
        1,
        "the child's time for this block",
    ),
    f(
        "tap_peak_l",
        R_TAP_PEAK_L,
        F32Bits,
        1,
        "the pre-insert block peak",
    ),
    f("tap_peak_r", R_TAP_PEAK_R, F32Bits, 1, ""),
    f(
        "tap_sumsq_l",
        R_TAP_SUMSQ_L,
        F32Bits,
        1,
        "pre-insert sum of x^2",
    ),
    f("tap_sumsq_r", R_TAP_SUMSQ_R, F32Bits, 1, ""),
    f("reserved2", R_RESERVED, Reserved32, 23, "0"),
];

/// A MIDI record's fields.
pub const MIDI_FIELDS: &[Field] = &[
    f("offset", 0, U32, 1, "frame offset in the block"),
    f("bytes", 4, U32, 1, "<= 16"),
    f("data", 8, Bytes, 16, "the MIDI bytes"),
];

/// A parameter change's fields.
pub const PARAM_FIELDS: &[Field] = &[
    f("id", 0, U32, 1, "slot << 24 | index"),
    f("value", 4, F32Bits, 1, "0..1"),
    f("offset", 8, U32, 1, "frame offset in the block"),
];

/// A per-note expression record's fields.
pub const NOTE_EXPR_FIELDS: &[Field] = &[
    f("offset", 0, U32, 1, "frame offset in the block"),
    f("kind", 4, U16, 1, "NoteExpressionKind code"),
    f("channel", 6, Bytes, 1, "MIDI channel 0..15"),
    f("key", 7, Bytes, 1, "MIDI note 0..127 (0xff = any)"),
    f("note_id", 8, U32, 1, "i32 note identifier bits"),
    f("flags", 12, Reserved32, 1, "0"),
    f("value", 16, F64Bits, 1, "expression value as f64 bits"),
];

/// A bounded SysEx record's fields.
pub const SYSEX_FIELDS: &[Field] = &[
    f("offset", 0, U32, 1, "frame offset in the block"),
    f("bytes", 4, U32, 1, "<= 256"),
    f("data", 8, Bytes, MAX_SYSEX_BYTES, "the SysEx bytes"),
];

/// The child page's fields.
pub const CHILD_PAGE_FIELDS: &[Field] = &[
    f(
        "hub0",
        P_HUB[0],
        U64,
        1,
        "ring group 0 hub word (host; Release): a count of the group's rings, new at every ring; only compared",
    ),
    f(
        "ring_stamp0",
        8,
        U64,
        1,
        "DIAGNOSTIC ONLY, NOT part of the child contract: host ticks of the group's last ring, a Relaxed store by the callback (the wake-to-run measure); a child must not depend on it",
    ),
    f("reserved_hub0", 16, Reserved64, 14, ""),
    f("hub1", P_HUB[1], U64, 1, "ring group 1"),
    f(
        "ring_stamp1",
        136,
        U64,
        1,
        "DIAGNOSTIC ONLY, NOT part of the child contract: host ticks of the group's last ring, a Relaxed store by the callback (the wake-to-run measure); a child must not depend on it",
    ),
    f("reserved_hub1", 144, Reserved64, 14, ""),
    f("hub2", P_HUB[2], U64, 1, "ring group 2"),
    f(
        "ring_stamp2",
        264,
        U64,
        1,
        "DIAGNOSTIC ONLY, NOT part of the child contract: host ticks of the group's last ring, a Relaxed store by the callback (the wake-to-run measure); a child must not depend on it",
    ),
    f("reserved_hub2", 272, Reserved64, 14, ""),
    f(
        "hub3",
        P_HUB[3],
        U64,
        1,
        "ring group 3 (may span several levels; rung after the deepest)",
    ),
    f(
        "ring_stamp3",
        392,
        U64,
        1,
        "DIAGNOSTIC ONLY, NOT part of the child contract: host ticks of the group's last ring, a Relaxed store by the callback (the wake-to-run measure); a child must not depend on it",
    ),
    f("reserved_hub3", 400, Reserved64, 14, ""),
    f("reserved_host", 512, Reserved64, 64, ""),
    f(
        "op",
        P_OP,
        U32,
        1,
        "the message-thread op in progress (OP_*), 0 = none",
    ),
    f("slot", P_SLOT, U32, 1, ""),
    f("chain_key", P_CHAIN_KEY, U64, 1, ""),
    f(
        "op_start_ticks",
        P_OP_START_TICKS,
        U64,
        1,
        "host ticks; 0 when the op ends",
    ),
    f(
        "name",
        P_NAME,
        Bytes,
        P_NAME_BYTES,
        "the plugin's name, UTF-8, NUL padded",
    ),
    f("reserved_status", P_NAME + P_NAME_BYTES, Reserved64, 5, ""),
    f(
        "spurious_wakes",
        P_SPURIOUS_WAKES,
        U64,
        1,
        "chain-thread wakes that found seq unchanged",
    ),
    f(
        "workgroup_fallbacks",
        P_WG_FALLBACKS,
        U64,
        1,
        "joins that fell back to time-constraint only",
    ),
    f(
        "workgroup_joined",
        P_WG_JOINED,
        U64,
        1,
        "chain threads joined now",
    ),
];

/// The frame header's `kind` field comment: a code from the frame-kind catalogue (`codec::KINDS`).
pub const FRAME_KIND_DOC: &str = "the frame kind's code (K_*)";

/// The control frame header's fields.
pub const FRAME_FIELDS: &[Field] = &[
    f(
        "frame_len",
        F_FRAME_LEN,
        U32,
        1,
        "bytes after this field = 20 + meta_len + blob_len",
    ),
    f("kind", F_KIND, U16, 1, FRAME_KIND_DOC),
    f(
        "flags",
        F_FLAGS,
        U16,
        1,
        "bit 0 reply, bit 1 event, bit 2 error, bit 3 carries fds",
    ),
    f(
        "id",
        F_ID,
        U64,
        1,
        "request id from 1; replies echo it; events use 0",
    ),
    f("meta_len", F_META_LEN, U32, 1, "<= 64 KiB of UTF-8 JSON"),
    f("blob_len", F_BLOB_LEN, U32, 1, "<= 64 MiB of raw bytes"),
];

/// Every struct of the layout, in region order.
pub const SECTIONS: &[Section] = &[
    Section {
        tag: "header",
        size: LINE,
        fields: HEADER_FIELDS,
        doc: "Region [0, 128): written by the host once",
    },
    Section {
        tag: "doorbell",
        size: LINE,
        fields: DOORBELL_FIELDS,
        doc: "Region [128, 256): host -> child",
    },
    Section {
        tag: "ack",
        size: LINE,
        fields: ACK_FIELDS,
        doc: "Region [256, 384): child -> host",
    },
    Section {
        tag: "slot_lines",
        size: PLANES,
        fields: REQUEST_FIELDS,
        doc: "A slot's request line (host) and response line (child); planes follow at +256",
    },
    Section {
        tag: "midi",
        size: MIDI_RECORD,
        fields: MIDI_FIELDS,
        doc: "One MIDI record of the MIDI plane",
    },
    Section {
        tag: "param",
        size: PARAM_RECORD,
        fields: PARAM_FIELDS,
        doc: "One parameter change of the param plane",
    },
    Section {
        tag: "note_expr",
        size: NOTE_EXPR_RECORD,
        fields: NOTE_EXPR_FIELDS,
        doc: "One per-note expression record of the note_expr plane",
    },
    Section {
        tag: "sysex",
        size: SYSEX_RECORD,
        fields: SYSEX_FIELDS,
        doc: "One bounded SysEx record of the sysex plane",
    },
    Section {
        tag: "child_page",
        size: P_WG_JOINED + 8,
        fields: CHILD_PAGE_FIELDS,
        doc: "The child page (16 KiB mapping): hubs (host), status record and counters (child). ring_stamp* are diagnostic words, NOT part of the child contract",
    },
    Section {
        tag: "frame_header",
        size: FRAME_HEADER,
        fields: FRAME_FIELDS,
        doc: "The control frame header (fd-3 stream socket), little-endian",
    },
];

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types)]
mod tests {
    use super::*;

    #[test]
    fn the_adr_sizes_hold() {
        let g = Geometry::stereo(512);
        assert_eq!(g.slot_bytes(), 46_464);
        assert_eq!(g.region_bytes(), 93_312);
        assert_eq!(g.mapped_bytes(), 96 * 1024);
        let big = Geometry {
            max_frames: 8192,
            ch_in: 16,
            ch_out: 16,
            ..Geometry::stereo(8192)
        };
        assert_eq!(big.slot_bytes(), 1_086_848);
        assert_eq!(big.region_bytes(), 2_174_080);
        assert_eq!(big.mapped_bytes(), 2128 * 1024);
        assert!(g.out_off().is_multiple_of(128) && g.midi_off().is_multiple_of(128));
    }

    #[test]
    fn every_section_tiles_without_gaps_or_overlaps() {
        for s in SECTIONS {
            let mut at = 0;
            for fl in s.fields {
                assert_eq!(fl.offset, at, "{}.{} offset", s.tag, fl.name);
                assert!(
                    fl.offset.is_multiple_of(fl.kind.width()),
                    "{}.{} alignment",
                    s.tag,
                    fl.name
                );
                at += fl.kind.width() * fl.count;
            }
            assert_eq!(at, s.size, "{} size", s.tag);
        }
    }

    #[test]
    fn bad_geometries_are_refused() {
        assert!(Geometry::stereo(100).validate().is_err());
        assert!(Geometry::stereo_rounded(100).validate().is_ok());
        assert_eq!(round_max_frames(0), 32);
        assert_eq!(round_max_frames(1), 32);
        assert_eq!(round_max_frames(32), 32);
        assert_eq!(round_max_frames(33), 64);
        assert_eq!(round_max_frames(100), 128);
        assert!(Geometry::stereo(16384).validate().is_err());
        assert!(
            Geometry {
                ch_out: 16,
                aux_in_channels: 2,
                ..Geometry::stereo(512)
            }
            .validate()
            .is_ok()
        );
        assert!(
            Geometry {
                ch_out: 17,
                ..Geometry::stereo(512)
            }
            .validate()
            .is_err()
        );
        assert!(
            Geometry {
                aux_in_channels: 17,
                ..Geometry::stereo(512)
            }
            .validate()
            .is_err()
        );
        assert!(Geometry::stereo(64).validate().is_ok());
    }

    #[test]
    fn wire_records_round_trip() {
        let p = ParamChange::for_slot(3, 255, 0.75, 47);
        assert_eq!(p.slot(), 3);
        assert_eq!(p.index(), 255);
        assert_eq!(ParamChange::from_words(p.to_words()), p);

        let expr = NoteExpression::with_note_id(19, NoteExpressionKind::Tuning, 2, 60, 42, -3.5);
        assert_eq!(NoteExpression::from_words(expr.to_words()), Some(expr));
        assert_eq!(dry_latency_for_rate(48_000.0), 48_000);
        assert_eq!(dry_latency_for_rate(384_000.0), 384_000);

        let pkt = SysExPacket::from_bytes(11, &[0xf0, 0x7e, 0x7f, 0x09, 0x01, 0xf7]);
        assert_eq!(pkt.offset, 11);
        assert_eq!(pkt.payload(), &[0xf0, 0x7e, 0x7f, 0x09, 0x01, 0xf7]);
    }
}
