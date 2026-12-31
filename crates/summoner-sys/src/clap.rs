//! Clean-room MIT CLAP 1.2 C ABI definitions and safe owned hosting handles.
//!
//! All `unsafe` FFI and dynamic library loading (`dlopen` / `dlsym` on Unix, `LoadLibraryExW` /
//! `GetProcAddress` on Windows) lives here behind [`Bundle::check`] and [`LoadCheck`], so
//! `summoner-format-clap` stays `#![forbid(unsafe_code)]`.

use crate::bundle::{Bundle, Format, LoadCheck};
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::io;
#[cfg(any(target_os = "linux", windows))]
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

// ---------------------------------------------------------------------------
// Clean-room MIT CLAP 1.2 C ABI
// ---------------------------------------------------------------------------

/// A CLAP identifier (`uint32_t`).
#[allow(non_camel_case_types)]
pub type clap_id = u32;

/// Sentinel invalid CLAP identifier (`UINT32_MAX`).
pub const CLAP_INVALID_ID: clap_id = u32::MAX;

/// Fixed buffer capacity for CLAP short names (`256` bytes including NUL).
pub const CLAP_NAME_SIZE: usize = 256;

/// Fixed buffer capacity for CLAP module paths (`1024` bytes including NUL).
pub const CLAP_PATH_SIZE: usize = 1024;

/// Fixed-point musical beat time (`round(beats * 2^31)`).
#[allow(non_camel_case_types)]
pub type clap_beattime = i64;

/// Fixed-point seconds time (`round(seconds * 2^31)`).
#[allow(non_camel_case_types)]
pub type clap_sectime = i64;

/// Scaling factor for [`clap_beattime`].
pub const CLAP_BEATTIME_FACTOR: i64 = 1i64 << 31;

/// Scaling factor for [`clap_sectime`].
pub const CLAP_SECTIME_FACTOR: i64 = 1i64 << 31;

/// CLAP semantic version triple (`major.minor.revision`).
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct clap_version_t {
    /// ABI-breaking version number.
    pub major: u32,
    /// ABI-compatible feature version number.
    pub minor: u32,
    /// Patch version number.
    pub revision: u32,
}

/// CLAP 1.2.2 version constant advertised by this host.
pub const CLAP_VERSION: clap_version_t = clap_version_t {
    major: 1,
    minor: 2,
    revision: 2,
};

/// Returns whether a plugin or entry `clap_version` is ABI-compatible with CLAP 1.x.
#[inline]
pub const fn clap_version_is_compatible(v: clap_version_t) -> bool {
    v.major >= 1
}

/// Exported `clap_entry` symbol structure at the root of every `.clap` shared library.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_plugin_entry_t {
    /// CLAP ABI version of this module.
    pub clap_version: clap_version_t,
    /// Module-wide initializer taking the bundle/file UTF-8 path.
    pub init: Option<unsafe extern "C" fn(plugin_path: *const c_char) -> bool>,
    /// Module-wide deinitializer.
    pub deinit: Option<unsafe extern "C" fn()>,
    /// Queries a module factory by its ASCII identifier (such as `"clap.plugin-factory"`).
    pub get_factory: Option<unsafe extern "C" fn(factory_id: *const c_char) -> *const c_void>,
}

// SAFETY: `clap_plugin_entry_t` is a static C function-pointer table defined by the CLAP ABI.
unsafe impl Send for clap_plugin_entry_t {}
// SAFETY: `clap_plugin_entry_t` holds only immutable function pointers and version integers.
unsafe impl Sync for clap_plugin_entry_t {}

/// Standard CLAP plugin factory identifier (`"clap.plugin-factory"`).
pub const CLAP_PLUGIN_FACTORY_ID: &CStr = c"clap.plugin-factory";

/// Static metadata describing one CLAP plugin in a factory.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_plugin_descriptor_t {
    /// CLAP ABI version this plugin targets.
    pub clap_version: clap_version_t,
    /// Stable reverse-DNS or unique UTF-8 plugin ID.
    pub id: *const c_char,
    /// Display name (UTF-8).
    pub name: *const c_char,
    /// Vendor name (UTF-8, optional).
    pub vendor: *const c_char,
    /// Homepage URL (UTF-8, optional).
    pub url: *const c_char,
    /// Manual URL (UTF-8, optional).
    pub manual_url: *const c_char,
    /// Support URL (UTF-8, optional).
    pub support_url: *const c_char,
    /// Version string (UTF-8, optional).
    pub version: *const c_char,
    /// Short description (UTF-8, optional).
    pub description: *const c_char,
    /// Null-terminated array of UTF-8 feature tags (`"instrument"`, `"audio-effect"`, `"stereo"`, ...).
    pub features: *const *const c_char,
}

// SAFETY: static C descriptor pointers owned by the loaded module or static test fixture.
unsafe impl Send for clap_plugin_descriptor_t {}
// SAFETY: read-only C descriptor pointers.
unsafe impl Sync for clap_plugin_descriptor_t {}

/// Standard `"clap.plugin-factory"` function table.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_plugin_factory_t {
    /// Number of plugins exposed by this factory.
    pub get_plugin_count:
        Option<unsafe extern "C" fn(factory: *const clap_plugin_factory_t) -> u32>,
    /// Descriptor at `index` (`0..count`).
    pub get_plugin_descriptor: Option<
        unsafe extern "C" fn(
            factory: *const clap_plugin_factory_t,
            index: u32,
        ) -> *const clap_plugin_descriptor_t,
    >,
    /// Creates an uninitialized plugin instance matching `plugin_id`.
    pub create_plugin: Option<
        unsafe extern "C" fn(
            factory: *const clap_plugin_factory_t,
            host: *const clap_host_t,
            plugin_id: *const c_char,
        ) -> *const clap_plugin_t,
    >,
}

/// Host callback table passed to `create_plugin`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_host_t {
    /// CLAP version implemented by the host.
    pub clap_version: clap_version_t,
    /// Opaque host pointer.
    pub host_data: *mut c_void,
    /// Host application name (UTF-8).
    pub name: *const c_char,
    /// Host vendor name (UTF-8).
    pub vendor: *const c_char,
    /// Host URL (UTF-8).
    pub url: *const c_char,
    /// Host version string (UTF-8).
    pub version: *const c_char,
    /// Queries a host extension table by UTF-8 identifier.
    pub get_extension: Option<
        unsafe extern "C" fn(
            host: *const clap_host_t,
            extension_id: *const c_char,
        ) -> *const c_void,
    >,
    /// Asks the host to deactivate and reactivate the plugin (thread-safe).
    pub request_restart: Option<unsafe extern "C" fn(host: *const clap_host_t)>,
    /// Asks the host to wake processing (thread-safe).
    pub request_process: Option<unsafe extern "C" fn(host: *const clap_host_t)>,
    /// Asks the host to invoke `plugin.on_main_thread` on the main thread (thread-safe).
    pub request_callback: Option<unsafe extern "C" fn(host: *const clap_host_t)>,
}

/// Status returned by `clap_plugin_t::process`.
#[allow(non_camel_case_types)]
pub type clap_process_status = i32;
/// Processing failed.
pub const CLAP_PROCESS_ERROR: clap_process_status = 0;
/// Continue processing blocks.
pub const CLAP_PROCESS_CONTINUE: clap_process_status = 1;
/// Continue if outputs are non-quiet.
pub const CLAP_PROCESS_CONTINUE_IF_NOT_QUIET: clap_process_status = 2;
/// Tail active; keep clocking until tail decays.
pub const CLAP_PROCESS_TAIL: clap_process_status = 3;
/// Output quiet and no tail; host may sleep the plugin.
pub const CLAP_PROCESS_SLEEP: clap_process_status = 4;

/// Core CLAP plugin instance vtable.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_plugin_t {
    /// Static descriptor pointer for this plugin.
    pub desc: *const clap_plugin_descriptor_t,
    /// Opaque plugin state pointer.
    pub plugin_data: *mut c_void,
    /// Main-thread initialization called once after `create_plugin`.
    pub init: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t) -> bool>,
    /// Main-thread destruction called once when deactivated.
    pub destroy: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t)>,
    /// Main-thread audio configuration before processing starts.
    pub activate: Option<
        unsafe extern "C" fn(
            plugin: *const clap_plugin_t,
            sample_rate: f64,
            min_frames_count: u32,
            max_frames_count: u32,
        ) -> bool,
    >,
    /// Main-thread deactivation after processing stops.
    pub deactivate: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t)>,
    /// Audio-thread start notification before the first `process` call.
    pub start_processing: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t) -> bool>,
    /// Audio-thread stop notification before deactivation.
    pub stop_processing: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t)>,
    /// Audio-thread state clear (voices, delay lines, envelopes).
    pub reset: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t)>,
    /// Audio-thread block callback.
    pub process: Option<
        unsafe extern "C" fn(
            plugin: *const clap_plugin_t,
            process: *const clap_process_t,
        ) -> clap_process_status,
    >,
    /// Queries a plugin extension vtable by UTF-8 identifier.
    pub get_extension: Option<
        unsafe extern "C" fn(plugin: *const clap_plugin_t, id: *const c_char) -> *const c_void,
    >,
    /// Main-thread callback requested via `clap_host_t::request_callback`.
    pub on_main_thread: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t)>,
}

/// Audio port buffer descriptor for one input or output port.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_audio_buffer_t {
    /// Non-interleaved 32-bit float channel pointers (`null` when 64-bit is used).
    pub data32: *mut *mut f32,
    /// Non-interleaved 64-bit float channel pointers (`null` when 32-bit is used).
    pub data64: *mut *mut f64,
    /// Number of channels in this port.
    pub channel_count: u32,
    /// Latency from/to the audio interface in frames.
    pub latency: u32,
    /// Bitmask of channels whose first sample repeats across the entire block.
    pub constant_mask: u64,
}

/// Core CLAP event space identifier.
pub const CLAP_CORE_EVENT_SPACE_ID: u16 = 0;
/// Event flag indicating live user performance input.
pub const CLAP_EVENT_IS_LIVE: u32 = 1 << 0;
/// Event flag indicating automation should not be recorded.
pub const CLAP_EVENT_DONT_RECORD: u32 = 1 << 1;

/// Note-on event (`clap_event_note_t`).
pub const CLAP_EVENT_NOTE_ON: u16 = 0;
/// Note-off event (`clap_event_note_t`).
pub const CLAP_EVENT_NOTE_OFF: u16 = 1;
/// Note-choke event (`clap_event_note_t`).
pub const CLAP_EVENT_NOTE_CHOKE: u16 = 2;
/// Note-end output event (`clap_event_note_t`).
pub const CLAP_EVENT_NOTE_END: u16 = 3;
/// Per-note MPE/CLAP expression event (`clap_event_note_expression_t`).
pub const CLAP_EVENT_NOTE_EXPRESSION: u16 = 4;
/// Sample-accurate parameter value event (`clap_event_param_value_t`).
pub const CLAP_EVENT_PARAM_VALUE: u16 = 5;
/// Sample-accurate parameter modulation event.
pub const CLAP_EVENT_PARAM_MOD: u16 = 6;
/// Parameter edit gesture begin event (`clap_event_param_gesture_t`).
pub const CLAP_EVENT_PARAM_GESTURE_BEGIN: u16 = 7;
/// Parameter edit gesture end event (`clap_event_param_gesture_t`).
pub const CLAP_EVENT_PARAM_GESTURE_END: u16 = 8;
/// Musical transport event (`clap_event_transport_t`).
pub const CLAP_EVENT_TRANSPORT: u16 = 9;
/// Raw 3-byte MIDI 1.0 event (`clap_event_midi_t`).
pub const CLAP_EVENT_MIDI: u16 = 10;
/// Raw MIDI SysEx buffer event (`clap_event_midi_sysex_t`).
pub const CLAP_EVENT_MIDI_SYSEX: u16 = 11;
/// Raw MIDI 2.0 UMP event.
pub const CLAP_EVENT_MIDI2: u16 = 12;

/// Common 16-byte header prefix of every CLAP event.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct clap_event_header_t {
    /// Event struct size in bytes including this header.
    pub size: u32,
    /// Sample offset within the current block (`0..frames_count`).
    pub time: u32,
    /// Event space ID (`CLAP_CORE_EVENT_SPACE_ID = 0`).
    pub space_id: u16,
    /// Event type discriminant (`CLAP_EVENT_*`).
    pub type_: u16,
    /// Bitwise `CLAP_EVENT_*` flags.
    pub flags: u32,
}

/// Note on/off/choke/end event (`CLAP_EVENT_NOTE_*`).
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug)]
pub struct clap_event_note_t {
    /// Common event header.
    pub header: clap_event_header_t,
    /// Specific note identifier, or `-1` wildcard.
    pub note_id: i32,
    /// Target note port index, or `-1` wildcard.
    pub port_index: i16,
    /// MIDI channel `0..15`, or `-1` wildcard.
    pub channel: i16,
    /// MIDI key `0..127`, or `-1` wildcard.
    pub key: i16,
    /// Normalized note velocity (`0.0..=1.0`).
    pub velocity: f64,
}

/// Note expression target selector (`int32_t`).
#[allow(non_camel_case_types)]
pub type clap_note_expression = i32;
/// Volume multiplier (`0..4`, `1.0 = 0 dB`).
pub const CLAP_NOTE_EXPRESSION_VOLUME: clap_note_expression = 0;
/// Stereo pan (`0.0 = left`, `0.5 = center`, `1.0 = right`).
pub const CLAP_NOTE_EXPRESSION_PAN: clap_note_expression = 1;
/// Relative tuning offset in semitones (`-120..+120`).
pub const CLAP_NOTE_EXPRESSION_TUNING: clap_note_expression = 2;
/// Vibrato depth (`0..1`).
pub const CLAP_NOTE_EXPRESSION_VIBRATO: clap_note_expression = 3;
/// Expression depth (`0..1`).
pub const CLAP_NOTE_EXPRESSION_EXPRESSION: clap_note_expression = 4;
/// Brightness / MPE timbre (`0..1`).
pub const CLAP_NOTE_EXPRESSION_BRIGHTNESS: clap_note_expression = 5;
/// Per-note pressure (`0..1`).
pub const CLAP_NOTE_EXPRESSION_PRESSURE: clap_note_expression = 6;

/// Per-note expression event (`CLAP_EVENT_NOTE_EXPRESSION`).
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug)]
pub struct clap_event_note_expression_t {
    /// Common event header.
    pub header: clap_event_header_t,
    /// Expression kind (`CLAP_NOTE_EXPRESSION_*`).
    pub expression_id: clap_note_expression,
    /// Specific note identifier, or `-1` wildcard.
    pub note_id: i32,
    /// Target note port index, or `-1` wildcard.
    pub port_index: i16,
    /// MIDI channel `0..15`, or `-1` wildcard.
    pub channel: i16,
    /// MIDI key `0..127`, or `-1` wildcard.
    pub key: i16,
    /// Plain CLAP expression value.
    pub value: f64,
}

/// Sample-accurate parameter automation event (`CLAP_EVENT_PARAM_VALUE`).
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_event_param_value_t {
    /// Common event header (`header.time` is the sample offset in the block).
    pub header: clap_event_header_t,
    /// Target parameter ID (`clap_param_info_t::id`).
    pub param_id: clap_id,
    /// `clap_param_info_t::cookie` cached from parameter discovery.
    pub cookie: *mut c_void,
    /// Target note ID (`-1` for global parameter changes).
    pub note_id: i32,
    /// Target note port (`-1` for global parameter changes).
    pub port_index: i16,
    /// Target MIDI channel (`-1` for global parameter changes).
    pub channel: i16,
    /// Target MIDI key (`-1` for global parameter changes).
    pub key: i16,
    /// Plain parameter value in `min_value..=max_value`.
    pub value: f64,
}

/// Parameter gesture begin/end event (`CLAP_EVENT_PARAM_GESTURE_*`).
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug)]
pub struct clap_event_param_gesture_t {
    /// Common event header.
    pub header: clap_event_header_t,
    /// Edited parameter ID.
    pub param_id: clap_id,
}

/// Raw 3-byte MIDI 1.0 event (`CLAP_EVENT_MIDI`).
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug)]
pub struct clap_event_midi_t {
    /// Common event header.
    pub header: clap_event_header_t,
    /// Target note port index.
    pub port_index: u16,
    /// Raw 3-byte MIDI message.
    pub data: [u8; 3],
}

/// Raw MIDI SysEx event (`CLAP_EVENT_MIDI_SYSEX`).
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_event_midi_sysex_t {
    /// Common event header.
    pub header: clap_event_header_t,
    /// Target note port index.
    pub port_index: u16,
    /// Pointer to SysEx payload bytes (valid for the duration of `process`).
    pub buffer: *const u8,
    /// Payload length in bytes.
    pub size: u32,
}

/// Transport flag: `tempo` is valid.
pub const CLAP_TRANSPORT_HAS_TEMPO: u32 = 1 << 0;
/// Transport flag: `song_pos_beats` is valid.
pub const CLAP_TRANSPORT_HAS_BEATS_TIMELINE: u32 = 1 << 1;
/// Transport flag: `song_pos_seconds` is valid.
pub const CLAP_TRANSPORT_HAS_SECONDS_TIMELINE: u32 = 1 << 2;
/// Transport flag: `tsig_num` / `tsig_denom` are valid.
pub const CLAP_TRANSPORT_HAS_TIME_SIGNATURE: u32 = 1 << 3;
/// Transport flag: transport is playing.
pub const CLAP_TRANSPORT_IS_PLAYING: u32 = 1 << 4;
/// Transport flag: transport is recording.
pub const CLAP_TRANSPORT_IS_RECORDING: u32 = 1 << 5;
/// Transport flag: loop/cycle is active.
pub const CLAP_TRANSPORT_IS_LOOP_ACTIVE: u32 = 1 << 6;

/// Musical transport snapshot for a block (`CLAP_EVENT_TRANSPORT`).
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, Default)]
pub struct clap_event_transport_t {
    /// Common event header.
    pub header: clap_event_header_t,
    /// Bitmask of `CLAP_TRANSPORT_*` flags.
    pub flags: u32,
    /// Position in beats (`CLAP_BEATTIME_FACTOR`).
    pub song_pos_beats: clap_beattime,
    /// Position in seconds (`CLAP_SECTIME_FACTOR`).
    pub song_pos_seconds: clap_sectime,
    /// Tempo in beats per minute.
    pub tempo: f64,
    /// Tempo increment per sample.
    pub tempo_inc: f64,
    /// Loop start in beats.
    pub loop_start_beats: clap_beattime,
    /// Loop end in beats.
    pub loop_end_beats: clap_beattime,
    /// Loop start in seconds.
    pub loop_start_seconds: clap_sectime,
    /// Loop end in seconds.
    pub loop_end_seconds: clap_sectime,
    /// Bar start position in beats.
    pub bar_start: clap_beattime,
    /// Bar number.
    pub bar_number: i32,
    /// Time signature numerator.
    pub tsig_num: u16,
    /// Time signature denominator.
    pub tsig_denom: u16,
}

/// Ordered input event list passed to `process` and `params.flush`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_input_events_t {
    /// Opaque host list context.
    pub ctx: *mut c_void,
    /// Number of events in the list.
    pub size: Option<unsafe extern "C" fn(list: *const clap_input_events_t) -> u32>,
    /// Pointer to the event header at `index` (sorted by ascending `header.time`).
    pub get: Option<
        unsafe extern "C" fn(
            list: *const clap_input_events_t,
            index: u32,
        ) -> *const clap_event_header_t,
    >,
}

/// Output event sink passed to `process` and `params.flush`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_output_events_t {
    /// Opaque host sink context.
    pub ctx: *mut c_void,
    /// Appends one plugin-generated output event to the host queue.
    pub try_push: Option<
        unsafe extern "C" fn(
            list: *const clap_output_events_t,
            event: *const clap_event_header_t,
        ) -> bool,
    >,
}

/// Block render arguments passed to `clap_plugin_t::process`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_process_t {
    /// Monotonic sample counter (`-1` if unavailable).
    pub steady_time: i64,
    /// Number of audio frames in this block.
    pub frames_count: u32,
    /// Musical transport snapshot at frame 0 (or `null`).
    pub transport: *const clap_event_transport_t,
    /// Array of `audio_inputs_count` input port buffers.
    pub audio_inputs: *const clap_audio_buffer_t,
    /// Array of `audio_outputs_count` output port buffers.
    pub audio_outputs: *mut clap_audio_buffer_t,
    /// Input audio port count.
    pub audio_inputs_count: u32,
    /// Output audio port count.
    pub audio_outputs_count: u32,
    /// Input event list sorted by sample `time`.
    pub in_events: *const clap_input_events_t,
    /// Output event sink.
    pub out_events: *const clap_output_events_t,
}

// --- Standard CLAP Extensions ----------------------------------------------

/// Extension ID for parameter discovery, formatting, and flushing (`"clap.params"`).
pub const CLAP_EXT_PARAMS: &CStr = c"clap.params";
/// Parameter flag: discrete integer values.
pub const CLAP_PARAM_IS_STEPPED: u32 = 1 << 0;
/// Parameter flag: periodic / wrapping value.
pub const CLAP_PARAM_IS_PERIODIC: u32 = 1 << 1;
/// Parameter flag: hidden from generic UIs.
pub const CLAP_PARAM_IS_HIDDEN: u32 = 1 << 2;
/// Parameter flag: read-only meter/status parameter.
pub const CLAP_PARAM_IS_READONLY: u32 = 1 << 3;
/// Parameter flag: plugin bypass switch.
pub const CLAP_PARAM_IS_BYPASS: u32 = 1 << 4;
/// Parameter flag: host automation supported.
pub const CLAP_PARAM_IS_AUTOMATABLE: u32 = 1 << 5;
/// Parameter flag: polyphonic per-note-ID automation supported.
pub const CLAP_PARAM_IS_AUTOMATABLE_PER_NOTE_ID: u32 = 1 << 6;
/// Parameter flag: polyphonic per-key automation supported.
pub const CLAP_PARAM_IS_AUTOMATABLE_PER_KEY: u32 = 1 << 7;
/// Parameter flag: per-channel automation supported.
pub const CLAP_PARAM_IS_AUTOMATABLE_PER_CHANNEL: u32 = 1 << 8;
/// Parameter flag: per-port automation supported.
pub const CLAP_PARAM_IS_AUTOMATABLE_PER_PORT: u32 = 1 << 9;
/// Parameter flag: non-destructive modulation supported.
pub const CLAP_PARAM_IS_MODULATABLE: u32 = 1 << 10;
/// Parameter flag: changes require an active `process` or `flush` call.
pub const CLAP_PARAM_REQUIRES_PROCESS: u32 = 1 << 15;

/// Descriptor for one CLAP parameter (`"clap.params"`).
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_param_info_t {
    /// Stable parameter ID.
    pub id: clap_id,
    /// Bitmask of `CLAP_PARAM_*` flags.
    pub flags: u32,
    /// Opaque fast-access pointer passed back in `clap_event_param_value_t::cookie`.
    pub cookie: *mut c_void,
    /// UTF-8 parameter title.
    pub name: [c_char; CLAP_NAME_SIZE],
    /// UTF-8 slash-delimited module hierarchy path (such as `"Filter/Cutoff"`).
    pub module: [c_char; CLAP_PATH_SIZE],
    /// Minimum plain value.
    pub min_value: f64,
    /// Maximum plain value.
    pub max_value: f64,
    /// Default plain value.
    pub default_value: f64,
}

/// Plugin side of `"clap.params"`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_plugin_params_t {
    /// Returns the number of parameters on the main thread.
    pub count: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t) -> u32>,
    /// Populates `param_info` for `param_index` (`0..count`).
    pub get_info: Option<
        unsafe extern "C" fn(
            plugin: *const clap_plugin_t,
            param_index: u32,
            param_info: *mut clap_param_info_t,
        ) -> bool,
    >,
    /// Reads the current plain value of `param_id`.
    pub get_value: Option<
        unsafe extern "C" fn(
            plugin: *const clap_plugin_t,
            param_id: clap_id,
            out_value: *mut f64,
        ) -> bool,
    >,
    /// Formats plain `value` as human-readable UTF-8 text.
    pub value_to_text: Option<
        unsafe extern "C" fn(
            plugin: *const clap_plugin_t,
            param_id: clap_id,
            value: f64,
            out_buffer: *mut c_char,
            out_buffer_capacity: u32,
        ) -> bool,
    >,
    /// Parses human-readable UTF-8 text into a plain value.
    pub text_to_value: Option<
        unsafe extern "C" fn(
            plugin: *const clap_plugin_t,
            param_id: clap_id,
            param_value_text: *const c_char,
            out_value: *mut f64,
        ) -> bool,
    >,
    /// Flushes parameter events when not actively processing audio.
    pub flush: Option<
        unsafe extern "C" fn(
            plugin: *const clap_plugin_t,
            in_: *const clap_input_events_t,
            out: *const clap_output_events_t,
        ),
    >,
}

/// Host side of `"clap.params"`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_host_params_t {
    /// Notifies the host that parameter values or metadata changed.
    pub rescan: Option<unsafe extern "C" fn(host: *const clap_host_t, flags: u32)>,
    /// Clears automation/modulation references to `param_id`.
    pub clear:
        Option<unsafe extern "C" fn(host: *const clap_host_t, param_id: clap_id, flags: u32)>,
    /// Requests a `clap_plugin_params_t::flush` call.
    pub request_flush: Option<unsafe extern "C" fn(host: *const clap_host_t)>,
}

/// Extension ID for binary state save/load (`"clap.state"`).
pub const CLAP_EXT_STATE: &CStr = c"clap.state";

/// Input byte stream passed to `clap_plugin_state_t::load`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_istream_t {
    /// Opaque stream context.
    pub ctx: *mut c_void,
    /// Reads up to `size` bytes into `buffer`; returns bytes read, `0` on EOF, `< 0` on error.
    pub read: Option<
        unsafe extern "C" fn(stream: *const clap_istream_t, buffer: *mut c_void, size: u64) -> i64,
    >,
}

/// Output byte stream passed to `clap_plugin_state_t::save`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_ostream_t {
    /// Opaque stream context.
    pub ctx: *mut c_void,
    /// Writes up to `size` bytes from `buffer`; returns bytes written, `< 0` on error.
    pub write: Option<
        unsafe extern "C" fn(
            stream: *const clap_ostream_t,
            buffer: *const c_void,
            size: u64,
        ) -> i64,
    >,
}

/// Plugin side of `"clap.state"`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_plugin_state_t {
    /// Serializes plugin state to `stream` on the main thread.
    pub save: Option<
        unsafe extern "C" fn(plugin: *const clap_plugin_t, stream: *const clap_ostream_t) -> bool,
    >,
    /// Restores plugin state from `stream` on the main thread.
    pub load: Option<
        unsafe extern "C" fn(plugin: *const clap_plugin_t, stream: *const clap_istream_t) -> bool,
    >,
}

/// Extension ID for audio port topology (`"clap.audio-ports"`).
pub const CLAP_EXT_AUDIO_PORTS: &CStr = c"clap.audio-ports";
/// Audio port flag: primary audio bus.
pub const CLAP_AUDIO_PORT_IS_MAIN: u32 = 1 << 0;
/// Audio port flag: 64-bit `f64` processing supported.
pub const CLAP_AUDIO_PORT_SUPPORTS_64BITS: u32 = 1 << 1;
/// Audio port flag: 64-bit `f64` processing preferred.
pub const CLAP_AUDIO_PORT_PREFERS_64BITS: u32 = 1 << 2;
/// Audio port flag: all ports must share the same sample size.
pub const CLAP_AUDIO_PORT_REQUIRES_COMMON_SAMPLE_SIZE: u32 = 1 << 3;
/// Standard mono port type string (`"mono"`).
pub const CLAP_PORT_MONO: &CStr = c"mono";
/// Standard stereo port type string (`"stereo"`).
pub const CLAP_PORT_STEREO: &CStr = c"stereo";
/// Standard surround port type string (`"surround"`).
pub const CLAP_PORT_SURROUND: &CStr = c"surround";
/// Standard ambisonic port type string (`"ambisonic"`).
pub const CLAP_PORT_AMBISONIC: &CStr = c"ambisonic";

/// Metadata for one audio input or output port (`"clap.audio-ports"`).
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_audio_port_info_t {
    /// Stable port ID.
    pub id: clap_id,
    /// UTF-8 display name.
    pub name: [c_char; CLAP_NAME_SIZE],
    /// Bitmask of `CLAP_AUDIO_PORT_*` flags.
    pub flags: u32,
    /// Number of channels in this port.
    pub channel_count: u32,
    /// Port layout string (`"mono"`, `"stereo"`, `"surround"`, `"ambisonic"`, or `null`).
    pub port_type: *const c_char,
    /// Paired port ID for in-place processing, or `CLAP_INVALID_ID`.
    pub in_place_pair: clap_id,
}

/// Plugin side of `"clap.audio-ports"`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_plugin_audio_ports_t {
    /// Number of input (`is_input = true`) or output (`is_input = false`) audio ports.
    pub count: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t, is_input: bool) -> u32>,
    /// Populates `info` for audio port `index`.
    pub get: Option<
        unsafe extern "C" fn(
            plugin: *const clap_plugin_t,
            index: u32,
            is_input: bool,
            info: *mut clap_audio_port_info_t,
        ) -> bool,
    >,
}

/// Extension ID for note/MIDI port topology (`"clap.note-ports"`).
pub const CLAP_EXT_NOTE_PORTS: &CStr = c"clap.note-ports";
/// Native CLAP note events (`CLAP_EVENT_NOTE_*` and `CLAP_EVENT_NOTE_EXPRESSION`).
pub const CLAP_NOTE_DIALECT_CLAP: u32 = 1 << 0;
/// MIDI 1.0 byte events (`CLAP_EVENT_MIDI`, `CLAP_EVENT_MIDI_SYSEX`).
pub const CLAP_NOTE_DIALECT_MIDI: u32 = 1 << 1;
/// MIDI MPE dialect.
pub const CLAP_NOTE_DIALECT_MIDI_MPE: u32 = 1 << 2;
/// MIDI 2.0 UMP dialect.
pub const CLAP_NOTE_DIALECT_MIDI2: u32 = 1 << 3;

/// Metadata for one note input or output port (`"clap.note-ports"`).
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_note_port_info_t {
    /// Stable port ID.
    pub id: clap_id,
    /// Bitmask of supported `CLAP_NOTE_DIALECT_*` dialects.
    pub supported_dialects: u32,
    /// Preferred `CLAP_NOTE_DIALECT_*` dialect.
    pub preferred_dialect: u32,
    /// UTF-8 display name.
    pub name: [c_char; CLAP_NAME_SIZE],
}

/// Plugin side of `"clap.note-ports"`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_plugin_note_ports_t {
    /// Number of input (`is_input = true`) or output (`is_input = false`) note ports.
    pub count: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t, is_input: bool) -> u32>,
    /// Populates `info` for note port `index`.
    pub get: Option<
        unsafe extern "C" fn(
            plugin: *const clap_plugin_t,
            index: u32,
            is_input: bool,
            info: *mut clap_note_port_info_t,
        ) -> bool,
    >,
}

/// Extension ID for plugin lookahead latency reporting (`"clap.latency"`).
pub const CLAP_EXT_LATENCY: &CStr = c"clap.latency";

/// Plugin side of `"clap.latency"`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_plugin_latency_t {
    /// Returns the plugin's latency in samples while active.
    pub get: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t) -> u32>,
}

/// Host side of `"clap.latency"`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_host_latency_t {
    /// Notifies the host on the main thread that latency changed.
    pub changed: Option<unsafe extern "C" fn(host: *const clap_host_t)>,
}

/// Extension ID for plugin tail length reporting (`"clap.tail"`).
pub const CLAP_EXT_TAIL: &CStr = c"clap.tail";

/// Plugin side of `"clap.tail"`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_plugin_tail_t {
    /// Returns tail length in samples (`u32::MAX` for infinite tail).
    pub get: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t) -> u32>,
}

/// Host side of `"clap.tail"`.
#[repr(C)]
#[allow(non_camel_case_types)]
#[derive(Clone, Copy)]
pub struct clap_host_tail_t {
    /// Notifies the host that tail length changed.
    pub changed: Option<unsafe extern "C" fn(host: *const clap_host_t)>,
}

// ---------------------------------------------------------------------------
// Safe Owned Hosting Wrappers
// ---------------------------------------------------------------------------

const MAX_CH: usize = summoner_proto::layout::MAX_CHANNELS as usize;

/// Safe snapshot of one CLAP plugin descriptor from a factory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Descriptor {
    /// Unique CLAP plugin identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Vendor string.
    pub vendor: String,
    /// Version string.
    pub version: String,
    /// Feature tags (`"instrument"`, `"audio-effect"`, `"stereo"`, ...).
    pub features: Vec<String>,
}

/// Safe snapshot of one CLAP parameter's metadata.
#[derive(Clone, Debug)]
pub struct ParamDesc {
    /// Stable parameter ID.
    pub id: clap_id,
    /// Bitmask of `CLAP_PARAM_*` flags.
    pub flags: u32,
    /// Opaque cookie pointer for fast block delivery (kept private to `summoner-sys`).
    cookie: usize,
    /// UTF-8 parameter name.
    pub name: String,
    /// UTF-8 module hierarchy path.
    pub module: String,
    /// Minimum plain value.
    pub min_value: f64,
    /// Maximum plain value.
    pub max_value: f64,
    /// Default plain value.
    pub default_value: f64,
}

impl ParamDesc {
    /// Converts a normalized `0.0..=1.0` value into this parameter's plain range.
    #[inline]
    pub fn denormalize(&self, norm: f64) -> f64 {
        let cl = norm.clamp(0.0, 1.0);
        let span = self.max_value - self.min_value;
        if !span.is_finite() || span <= 0.0 {
            self.min_value
        } else {
            let v = self.min_value + cl * span;
            if self.flags & CLAP_PARAM_IS_STEPPED != 0 {
                v.round().clamp(self.min_value, self.max_value)
            } else {
                v.clamp(self.min_value, self.max_value)
            }
        }
    }

    /// Converts a plain parameter value into normalized `0.0..=1.0`.
    #[inline]
    pub fn normalize(&self, plain: f64) -> f64 {
        let span = self.max_value - self.min_value;
        if !span.is_finite() || span <= 0.0 || !plain.is_finite() {
            0.0
        } else {
            ((plain - self.min_value) / span).clamp(0.0, 1.0)
        }
    }

    /// Discrete step count (`0` for continuous parameters).
    #[inline]
    pub fn step_count(&self) -> u32 {
        if self.flags & CLAP_PARAM_IS_STEPPED == 0 {
            return 0;
        }
        let span = (self.max_value - self.min_value).round();
        if span.is_finite() && span >= 1.0 && span <= f64::from(i32::MAX) {
            span as u32
        } else {
            0
        }
    }
}

/// Safe snapshot of an audio port's channel count and sample-size capabilities.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioPortLayout {
    /// Main input port channel count (`0` for pure instruments without audio input).
    pub main_inputs: u32,
    /// Optional auxiliary/sidechain input port channel count (`0` when absent).
    pub aux_inputs: u32,
    /// Main output port channel count.
    pub main_outputs: u32,
    /// Whether the plugin requires 64-bit `data64` audio buffers (`PREFERS_64BITS` without 32-bit).
    pub uses_f64: bool,
    /// Whether the plugin has at least one note input port.
    pub has_note_input: bool,
    /// Supported input note dialects (`CLAP_NOTE_DIALECT_*`).
    pub note_dialects: u32,
}

enum ModuleBacking {
    Dynamic(#[allow(dead_code)] Arc<DynamicLib>),
    Static {
        entry: &'static clap_plugin_entry_t,
        deinit_on_drop: bool,
    },
}

impl Drop for ModuleBacking {
    fn drop(&mut self) {
        if let ModuleBacking::Static {
            entry,
            deinit_on_drop: true,
        } = self
            && let Some(deinit) = entry.deinit
        {
            // SAFETY: paired with `entry.init` in `Module::from_static_entry`.
            unsafe { deinit() };
        }
    }
}

struct DynamicLib {
    #[cfg(unix)]
    handle: *mut c_void,
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HMODULE,
    entry: *const clap_plugin_entry_t,
}

// SAFETY: loaded shared library handle and static `clap_entry` table are process-wide and ref-counted.
unsafe impl Send for DynamicLib {}
// SAFETY: shared access only queries the immutable `clap_entry` factory table; `Drop` runs once.
unsafe impl Sync for DynamicLib {}

impl Drop for DynamicLib {
    fn drop(&mut self) {
        // SAFETY: `entry` came from `dlsym`/`GetProcAddress` on `handle`, which is still open.
        if let Some(deinit) = unsafe { (*self.entry).deinit } {
            // SAFETY: paired one-to-one with the successful `init` in `open_dynamic`.
            unsafe { deinit() };
        }
        #[cfg(unix)]
        {
            // SAFETY: `handle` is the non-null `dlopen` handle owned exclusively by this `DynamicLib`.
            unsafe {
                libc::dlclose(self.handle);
            }
        }
        #[cfg(windows)]
        {
            // SAFETY: `handle` is the non-null `LoadLibraryExW` handle owned exclusively by this `DynamicLib`.
            unsafe {
                windows_sys::Win32::Foundation::FreeLibrary(self.handle);
            }
        }
    }
}

static LIBS: OnceLock<Mutex<BTreeMap<PathBuf, Weak<DynamicLib>>>> = OnceLock::new();

fn resolve_binary(bundle: &Path) -> Result<PathBuf, crate::Error> {
    if bundle.is_file() {
        return Ok(bundle.to_path_buf());
    }
    #[cfg(target_os = "macos")]
    {
        let dir = bundle.join("Contents/MacOS");
        let files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map_err(|e| crate::Error::from(format!("{}: {e}", dir.display())))?
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.path())
            .collect();
        match files.as_slice() {
            [one] => Ok(one.clone()),
            _ => Err(crate::Error::from(format!(
                "{}: {} executables, not one",
                dir.display(),
                files.len()
            ))),
        }
    }
    #[cfg(target_os = "linux")]
    {
        let stem = bundle
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| crate::Error::from("CLAP bundle has no executable name"))?;
        let dir = bundle.join("Contents/x86_64-linux");
        let so = dir.join(format!("{stem}.so"));
        if so.is_file() {
            Ok(so)
        } else {
            Ok(dir.join(stem))
        }
    }
    #[cfg(windows)]
    {
        let name = bundle
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| crate::Error::from("CLAP bundle has no executable name"))?;
        Ok(bundle.join("Contents").join("x86_64-win").join(name))
    }
}

/// Checks a CLAP bundle or flat shared library's architecture header before loading it (Linux ELF / Windows PE).
/// On macOS, `summoner-probe::macho` performs the Mach-O slice check directly.
pub fn check_executable(bundle: &Bundle) -> io::Result<()> {
    if bundle.format() != Format::Clap {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "expected a CLAP bundle",
        ));
    }
    let exe = resolve_binary(bundle.path())
        .map_err(|e| io::Error::new(io::ErrorKind::NotFound, e.to_string()))?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(if cfg!(mutant_elf_check_any_file) {
                0
            } else {
                libc::O_NONBLOCK
            })
            .open(&exe)?;
        if !cfg!(mutant_elf_check_any_file) && !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the executable is not a regular file; nothing read",
            ));
        }
        let mut head = [0u8; 20];
        file.read_exact(&mut head)?;
        let e_type = u16::from_le_bytes([head[16], head[17]]);
        let e_machine = u16::from_le_bytes([head[18], head[19]]);
        let ok = head[..7] == *b"\x7fELF\x02\x01\x01"
            && (cfg!(mutant_elf_any_type) || e_type == 3)
            && (cfg!(mutant_elf_any_machine) || e_machine == 62);
        if !ok {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a little-endian x86-64 ELF shared object; nothing loaded",
            ));
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        let mut head = Vec::with_capacity(4096);
        std::fs::File::open(&exe)?
            .take(4096)
            .read_to_end(&mut head)?;
        let u16_at = |at: usize| -> Option<u16> {
            Some(u16::from_le_bytes(head.get(at..at + 2)?.try_into().ok()?))
        };
        let u32_at = |at: usize| -> Option<u32> {
            Some(u32::from_le_bytes(head.get(at..at + 4)?.try_into().ok()?))
        };
        let ok = (|| -> Option<bool> {
            if head.get(..2)? != b"MZ" {
                return Some(false);
            }
            let pe = usize::try_from(u32_at(0x3c)?).ok()?;
            if head.get(pe..pe + 4)? != b"PE\0\0" {
                return Some(false);
            }
            let machine = u16_at(pe + 4)?;
            let characteristics = u16_at(pe + 22)?;
            let magic = u16_at(pe + 24)?;
            Some(
                (cfg!(mutant_pe_any_machine) || machine == 0x8664)
                    && (cfg!(mutant_pe_any_type) || characteristics & 0x2000 != 0)
                    && magic == 0x20b,
            )
        })()
        .unwrap_or(false);
        if !ok {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not an x86-64 DLL in the 64-bit PE format; nothing loaded",
            ));
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let _ = exe;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "macOS checks Mach-O headers in summoner-probe::macho",
        ))
    }
}

/// A loaded CLAP module (`.clap` bundle/library or static in-process `clap_entry` table).
pub struct Module {
    _backing: ModuleBacking,
    factory: *const clap_plugin_factory_t,
}

// SAFETY: `Module` holds a ref-counted library or `'static` entry and an immutable factory table.
unsafe impl Send for Module {}
// SAFETY: CLAP plugin factories allow concurrent read queries; `create_plugin` runs on the message thread.
unsafe impl Sync for Module {}

impl Module {
    /// Opens a `.clap` bundle or flat `.clap` shared library that passed [`Bundle::check`], verifies its
    /// post-load images with [`LoadCheck`], initializes `clap_entry`, and resolves `"clap.plugin-factory"`.
    pub fn open(bundle: &Bundle) -> Result<Module, crate::Error> {
        if bundle.format() != Format::Clap {
            return Err(crate::Error::from("not a CLAP bundle"));
        }
        let table = LIBS.get_or_init(|| Mutex::new(BTreeMap::new()));
        let mut guard = table.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(bundle.path()).and_then(Weak::upgrade) {
            let factory = lookup_factory(existing.entry)?;
            return Ok(Module {
                _backing: ModuleBacking::Dynamic(existing),
                factory,
            });
        }
        let binary = resolve_binary(bundle.path())?;
        let bundle_cstr = CString::new(
            bundle
                .path()
                .to_str()
                .ok_or_else(|| crate::Error::from("CLAP path is not UTF-8"))?,
        )
        .map_err(|_| crate::Error::from("CLAP path contains NUL"))?;

        let check = LoadCheck::begin()?;
        #[cfg(unix)]
        let (handle, entry) = {
            use std::os::unix::ffi::OsStrExt;
            let bin_cstr = CString::new(binary.as_os_str().as_bytes())
                .map_err(|_| crate::Error::from("CLAP binary path contains NUL"))?;
            // SAFETY: `bin_cstr` is a valid NUL-terminated path inside the checked bundle; `RTLD_NOW | RTLD_LOCAL`
            // keeps symbols isolated from the host process.
            let h = unsafe { libc::dlopen(bin_cstr.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if h.is_null() {
                // SAFETY: `dlerror` returns a thread-local C string (or null) after a failed `dlopen`.
                let msg = unsafe {
                    let p = libc::dlerror();
                    if p.is_null() {
                        "dlopen failed".to_string()
                    } else {
                        CStr::from_ptr(p).to_string_lossy().into_owned()
                    }
                };
                return Err(crate::Error::from(format!(
                    "could not load {}: {msg}",
                    binary.display()
                )));
            }
            // SAFETY: `h` is a live `dlopen` handle and `c"clap_entry"` is NUL-terminated.
            let sym = unsafe { libc::dlsym(h, c"clap_entry".as_ptr()) };
            if sym.is_null() {
                // SAFETY: closing the `dlopen` handle opened immediately above on symbol lookup failure.
                unsafe {
                    libc::dlclose(h);
                }
                return Err(crate::Error::from("missing clap_entry symbol"));
            }
            (h, sym.cast::<clap_plugin_entry_t>())
        };

        #[cfg(windows)]
        let (handle, entry) = {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Foundation::FreeLibrary;
            use windows_sys::Win32::System::LibraryLoader::{
                GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
                LoadLibraryExW,
            };
            let wide: Vec<u16> = binary
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
            // SAFETY: `wide` is a valid NUL-terminated UTF-16 path inside the checked bundle.
            let h = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), flags) };
            if h.is_null() {
                return Err(crate::Error::from(format!(
                    "LoadLibraryExW failed for {}",
                    binary.display()
                )));
            }
            // SAFETY: `h` is a live module handle and `c"clap_entry"` is NUL-terminated ASCII.
            let sym = unsafe { GetProcAddress(h, c"clap_entry".as_ptr().cast()) };
            let Some(sym) = sym else {
                // SAFETY: freeing `h` opened above on missing symbol.
                unsafe {
                    FreeLibrary(h);
                }
                return Err(crate::Error::from("missing clap_entry symbol"));
            };
            (h, (sym as usize as *const clap_plugin_entry_t))
        };

        if let Err(stop) = check.finish(bundle) {
            #[cfg(unix)]
            // SAFETY: closing `handle` before returning the post-load STOP refusal.
            unsafe {
                libc::dlclose(handle);
            }
            #[cfg(windows)]
            // SAFETY: freeing `handle` before returning the post-load STOP refusal.
            unsafe {
                windows_sys::Win32::Foundation::FreeLibrary(handle);
            }
            return Err(stop);
        }

        // SAFETY: `entry` points to the module's exported `clap_plugin_entry_t`.
        let ver = unsafe { (*entry).clap_version };
        if !clap_version_is_compatible(ver) {
            #[cfg(unix)]
            // SAFETY: closing `handle` on incompatible CLAP major version.
            unsafe {
                libc::dlclose(handle);
            }
            #[cfg(windows)]
            // SAFETY: freeing `handle` on incompatible CLAP major version.
            unsafe {
                windows_sys::Win32::Foundation::FreeLibrary(handle);
            }
            return Err(crate::Error::from(format!(
                "incompatible CLAP version {}.{}.{}",
                ver.major, ver.minor, ver.revision
            )));
        }
        // SAFETY: `entry` is valid and `bundle_cstr` is a valid NUL-terminated UTF-8 path.
        let entry_init_ok = unsafe {
            match (*entry).init {
                Some(init) => init(bundle_cstr.as_ptr()),
                None => true,
            }
        };
        if !entry_init_ok {
            #[cfg(unix)]
            // SAFETY: `init` returned false, so `deinit` must NOT be called; close the library handle.
            unsafe {
                libc::dlclose(handle);
            }
            #[cfg(windows)]
            // SAFETY: `init` returned false; free the library handle without calling `deinit`.
            unsafe {
                windows_sys::Win32::Foundation::FreeLibrary(handle);
            }
            return Err(crate::Error::from("clap_entry.init returned false"));
        }

        let lib = Arc::new(DynamicLib { handle, entry });
        let factory = lookup_factory(lib.entry)?;
        guard.insert(bundle.path().to_path_buf(), Arc::downgrade(&lib));
        Ok(Module {
            _backing: ModuleBacking::Dynamic(lib),
            factory,
        })
    }

    /// Wraps an in-process static [`clap_plugin_entry_t`] (for clean-room unit and integration tests without dynamic
    /// library loading).
    pub fn from_static_entry(
        entry: &'static clap_plugin_entry_t,
        plugin_path: &str,
    ) -> Result<Module, crate::Error> {
        if !clap_version_is_compatible(entry.clap_version) {
            return Err(crate::Error::from(format!(
                "incompatible CLAP version {}.{}.{}",
                entry.clap_version.major, entry.clap_version.minor, entry.clap_version.revision
            )));
        }
        let c_path = CString::new(plugin_path)
            .map_err(|_| crate::Error::from("plugin_path contains NUL"))?;
        let mut deinit_on_drop = false;
        if let Some(init) = entry.init {
            // SAFETY: `c_path` is a live NUL-terminated C string; `entry.init` follows the CLAP C ABI.
            if !unsafe { init(c_path.as_ptr()) } {
                return Err(crate::Error::from("clap_entry.init returned false"));
            }
            deinit_on_drop = true;
        }
        let factory = lookup_factory(entry)?;
        Ok(Module {
            _backing: ModuleBacking::Static {
                entry,
                deinit_on_drop,
            },
            factory,
        })
    }

    /// Enumerates all plugin descriptors in `"clap.plugin-factory"`.
    pub fn descriptors(&self) -> Vec<Descriptor> {
        // SAFETY: `self.factory` was validated non-null in `lookup_factory` and stays valid for `self.backing`'s life.
        let f = unsafe { &*self.factory };
        let Some(count_fn) = f.get_plugin_count else {
            return Vec::new();
        };
        let Some(desc_fn) = f.get_plugin_descriptor else {
            return Vec::new();
        };
        // SAFETY: calling `get_plugin_count` with its own factory pointer.
        let count = unsafe { count_fn(self.factory) }.min(4096);
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            // SAFETY: `i < count` and `self.factory` is valid.
            let d = unsafe { desc_fn(self.factory, i) };
            if d.is_null() {
                continue;
            }
            // SAFETY: non-null descriptor pointer returned by the factory.
            let d = unsafe { &*d };
            if !clap_version_is_compatible(d.clap_version) || d.id.is_null() || d.name.is_null() {
                continue;
            }
            let id = read_cstr_ptr(d.id);
            if id.is_empty() {
                continue;
            }
            let mut features = Vec::new();
            if !d.features.is_null() {
                for k in 0..64usize {
                    // SAFETY: `d.features` is a NULL-terminated array of `const char*`; we stop at the first NULL.
                    let p = unsafe { *d.features.add(k) };
                    if p.is_null() {
                        break;
                    }
                    let s = read_cstr_ptr(p);
                    if !s.is_empty() {
                        features.push(s);
                    }
                }
            }
            out.push(Descriptor {
                id,
                name: read_cstr_ptr(d.name),
                vendor: read_cstr_ptr(d.vendor),
                version: read_cstr_ptr(d.version),
                features,
            });
        }
        out
    }

    /// Instantiates and calls `plugin.init()` on the plugin matching `plugin_id`.
    pub fn create(module: &Arc<Module>, plugin_id: &str) -> Result<Instance, crate::Error> {
        let id_cstr =
            CString::new(plugin_id).map_err(|_| crate::Error::from("CLAP plugin_id has NUL"))?;
        // SAFETY: `module.factory` is valid for `module`'s lifetime.
        let f = unsafe { &*module.factory };
        let create_fn = f
            .create_plugin
            .ok_or_else(|| crate::Error::from("CLAP factory has no create_plugin"))?;

        let host_box = Box::new(HostState::new());
        let host_raw = Box::into_raw(host_box);
        // SAFETY: `host_raw` was just allocated; initialize `host.host_data` to point back to `HostState`.
        unsafe {
            (*host_raw).host.host_data = host_raw.cast::<c_void>();
        }
        // SAFETY: `module.factory` is valid, `&(*host_raw).host` outlives the plugin instance, and `id_cstr` is NUL-terminated.
        let plugin_ptr = unsafe { create_fn(module.factory, &(*host_raw).host, id_cstr.as_ptr()) };
        if plugin_ptr.is_null() {
            // SAFETY: plugin creation failed; reclaim `host_raw` before returning.
            unsafe {
                drop(Box::from_raw(host_raw));
            }
            return Err(crate::Error::from(format!(
                "no CLAP plugin `{plugin_id}` in factory"
            )));
        }
        // SAFETY: `plugin_ptr` is a newly created `clap_plugin_t`; call `init` once on this main thread.
        let init_ok = unsafe {
            match (*plugin_ptr).init {
                Some(init) => init(plugin_ptr),
                None => true,
            }
        };
        if !init_ok {
            // SAFETY: `init` failed; destroy plugin if `destroy` is provided and reclaim `host_raw`.
            unsafe {
                if let Some(destroy) = (*plugin_ptr).destroy {
                    destroy(plugin_ptr);
                }
                drop(Box::from_raw(host_raw));
            }
            return Err(crate::Error::from(format!(
                "CLAP plugin `{plugin_id}` init() returned false"
            )));
        }

        let core = Arc::new(PluginCore {
            _module: Arc::clone(module),
            plugin: plugin_ptr,
            host: host_raw,
            active: AtomicBool::new(false),
            ext_params: query_ext::<clap_plugin_params_t>(plugin_ptr, CLAP_EXT_PARAMS),
            ext_state: query_ext::<clap_plugin_state_t>(plugin_ptr, CLAP_EXT_STATE),
            ext_audio_ports: query_ext::<clap_plugin_audio_ports_t>(
                plugin_ptr,
                CLAP_EXT_AUDIO_PORTS,
            ),
            ext_note_ports: query_ext::<clap_plugin_note_ports_t>(plugin_ptr, CLAP_EXT_NOTE_PORTS),
            ext_latency: query_ext::<clap_plugin_latency_t>(plugin_ptr, CLAP_EXT_LATENCY),
            ext_tail: query_ext::<clap_plugin_tail_t>(plugin_ptr, CLAP_EXT_TAIL),
        });
        let ports = core.discover_ports();
        let params = core.discover_params();
        // Probe initial latency & tail under CLAP's `[main-thread & active]` contract so `chain.loaded`
        // reports the plugin's initial PDC latency before `chain.prepare` runs.
        // SAFETY: newly initialized plugin on the main thread; briefly activated and deactivated to cache latency/tail.
        unsafe {
            let activated = match (*plugin_ptr).activate {
                Some(act) => act(plugin_ptr, 48_000.0, 1, 512),
                None => true,
            };
            if activated {
                core.refresh_latency_and_tail();
                if let Some(deact) = (*plugin_ptr).deactivate {
                    deact(plugin_ptr);
                }
            }
        }
        Ok(Instance {
            core,
            ports,
            params,
        })
    }
}

fn lookup_factory(
    entry: *const clap_plugin_entry_t,
) -> Result<*const clap_plugin_factory_t, crate::Error> {
    // SAFETY: `entry` was validated non-null and ABI-compatible by the caller.
    let get_factory = unsafe { (*entry).get_factory }
        .ok_or_else(|| crate::Error::from("clap_entry has no get_factory"))?;
    // SAFETY: `CLAP_PLUGIN_FACTORY_ID` is a static NUL-terminated C string.
    let raw = unsafe { get_factory(CLAP_PLUGIN_FACTORY_ID.as_ptr()) };
    if raw.is_null() {
        return Err(crate::Error::from(
            "clap_entry exposes no clap.plugin-factory",
        ));
    }
    Ok(raw.cast::<clap_plugin_factory_t>())
}

fn query_ext<T>(plugin: *const clap_plugin_t, id: &CStr) -> *const T {
    // SAFETY: `plugin` is an initialized `clap_plugin_t` on the main thread; `id` is NUL-terminated.
    unsafe {
        match (*plugin).get_extension {
            Some(get_ext) => get_ext(plugin, id.as_ptr()).cast::<T>(),
            None => std::ptr::null(),
        }
    }
}

fn read_cstr_ptr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: CLAP descriptor strings are NUL-terminated UTF-8 strings valid for the module's lifetime.
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

fn read_cstr_buf(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

// --- Host callbacks --------------------------------------------------------

static HOST_NAME: &CStr = c"Summoner";
static HOST_VENDOR: &CStr = c"Signals & Sorcery";
static HOST_URL: &CStr = c"https://signalsandsorcery.com/components/summoner-plugin-host/";
static HOST_VERSION: &CStr = c"0.4.3";

static HOST_PARAMS_EXT: clap_host_params_t = clap_host_params_t {
    rescan: Some(host_params_rescan),
    clear: Some(host_params_clear),
    request_flush: Some(host_params_request_flush),
};

static HOST_LATENCY_EXT: clap_host_latency_t = clap_host_latency_t {
    changed: Some(host_latency_changed),
};

static HOST_TAIL_EXT: clap_host_tail_t = clap_host_tail_t {
    changed: Some(host_tail_changed),
};

struct HostState {
    host: clap_host_t,
    restart_requested: AtomicBool,
    flush_requested: AtomicBool,
    callback_requested: AtomicBool,
    latency_changed: AtomicBool,
    tail_changed: AtomicBool,
    edits_count: AtomicU64,
    gestures_begun: AtomicU64,
    gestures_ended: AtomicU64,
    cached_latency: AtomicU32,
    cached_tail: AtomicU32,
}

impl HostState {
    fn new() -> HostState {
        HostState {
            host: clap_host_t {
                clap_version: CLAP_VERSION,
                host_data: std::ptr::null_mut(),
                name: HOST_NAME.as_ptr(),
                vendor: HOST_VENDOR.as_ptr(),
                url: HOST_URL.as_ptr(),
                version: HOST_VERSION.as_ptr(),
                get_extension: Some(host_get_extension),
                request_restart: Some(host_request_restart),
                request_process: Some(host_request_process),
                request_callback: Some(host_request_callback),
            },
            restart_requested: AtomicBool::new(false),
            flush_requested: AtomicBool::new(false),
            callback_requested: AtomicBool::new(false),
            latency_changed: AtomicBool::new(false),
            tail_changed: AtomicBool::new(false),
            edits_count: AtomicU64::new(0),
            gestures_begun: AtomicU64::new(0),
            gestures_ended: AtomicU64::new(0),
            cached_latency: AtomicU32::new(0),
            cached_tail: AtomicU32::new(0),
        }
    }

    unsafe fn from_host<'a>(host: *const clap_host_t) -> Option<&'a HostState> {
        if host.is_null() {
            return None;
        }
        // SAFETY: `host` is a `clap_host_t` embedded in `HostState`, with `host_data` pointing to that `HostState`.
        let data = unsafe { (*host).host_data.cast::<HostState>() };
        if data.is_null() {
            None
        } else {
            // SAFETY: `data` stays live until `PluginCore::drop` after `plugin.destroy`.
            Some(unsafe { &*data })
        }
    }
}

unsafe extern "C" fn host_get_extension(
    _host: *const clap_host_t,
    extension_id: *const c_char,
) -> *const c_void {
    if extension_id.is_null() {
        return std::ptr::null();
    }
    // SAFETY: CLAP requires `extension_id` to be a valid NUL-terminated ASCII string for the duration of the call.
    let id = unsafe { CStr::from_ptr(extension_id) };
    if id == CLAP_EXT_PARAMS {
        (&raw const HOST_PARAMS_EXT).cast::<c_void>()
    } else if id == CLAP_EXT_LATENCY {
        (&raw const HOST_LATENCY_EXT).cast::<c_void>()
    } else if id == CLAP_EXT_TAIL {
        (&raw const HOST_TAIL_EXT).cast::<c_void>()
    } else {
        std::ptr::null()
    }
}

unsafe extern "C" fn host_request_restart(host: *const clap_host_t) {
    // SAFETY: `host` is the `clap_host_t` passed to `create_plugin` (or null).
    if let Some(st) = unsafe { HostState::from_host(host) } {
        st.restart_requested.store(true, Ordering::Release);
    }
}

unsafe extern "C" fn host_request_process(_host: *const clap_host_t) {}

unsafe extern "C" fn host_request_callback(host: *const clap_host_t) {
    // SAFETY: `host` is the `clap_host_t` passed to `create_plugin` (or null).
    if let Some(st) = unsafe { HostState::from_host(host) } {
        st.callback_requested.store(true, Ordering::Release);
    }
}

unsafe extern "C" fn host_params_rescan(host: *const clap_host_t, _flags: u32) {
    // SAFETY: `host` is the `clap_host_t` passed to `create_plugin` (or null).
    if let Some(st) = unsafe { HostState::from_host(host) } {
        st.edits_count.fetch_add(1, Ordering::AcqRel);
    }
}

unsafe extern "C" fn host_params_clear(_host: *const clap_host_t, _param_id: clap_id, _flags: u32) {
}

unsafe extern "C" fn host_params_request_flush(host: *const clap_host_t) {
    // SAFETY: `host` is the `clap_host_t` passed to `create_plugin` (or null).
    if let Some(st) = unsafe { HostState::from_host(host) } {
        st.flush_requested.store(true, Ordering::Release);
    }
}

unsafe extern "C" fn host_latency_changed(host: *const clap_host_t) {
    // SAFETY: `host` is the `clap_host_t` passed to `create_plugin` (or null).
    if let Some(st) = unsafe { HostState::from_host(host) } {
        st.latency_changed.store(true, Ordering::Release);
        st.restart_requested.store(true, Ordering::Release);
    }
}

unsafe extern "C" fn host_tail_changed(host: *const clap_host_t) {
    // SAFETY: `host` is the `clap_host_t` passed to `create_plugin` (or null).
    if let Some(st) = unsafe { HostState::from_host(host) } {
        st.tail_changed.store(true, Ordering::Release);
    }
}

// --- Core plugin lifetime --------------------------------------------------

struct PluginCore {
    _module: Arc<Module>,
    plugin: *const clap_plugin_t,
    host: *mut HostState,
    active: AtomicBool,
    ext_params: *const clap_plugin_params_t,
    ext_state: *const clap_plugin_state_t,
    ext_audio_ports: *const clap_plugin_audio_ports_t,
    ext_note_ports: *const clap_plugin_note_ports_t,
    ext_latency: *const clap_plugin_latency_t,
    ext_tail: *const clap_plugin_tail_t,
}

// SAFETY: `Instance` owns main-thread calls and `Processor` owns audio-thread calls under CLAP's thread split.
unsafe impl Send for PluginCore {}
// SAFETY: concurrent reads hit only atomics on `HostState`; C plugin calls are partitioned by main vs audio thread.
unsafe impl Sync for PluginCore {}

impl Drop for PluginCore {
    fn drop(&mut self) {
        if self.active.swap(false, Ordering::AcqRel) {
            // SAFETY: deactivating active plugin before `destroy` on teardown.
            unsafe {
                if let Some(deactivate) = (*self.plugin).deactivate {
                    deactivate(self.plugin);
                }
            }
        }
        // SAFETY: `self.plugin` was initialized in `Module::create` and is destroyed once here before `host` and `_module`.
        unsafe {
            if let Some(destroy) = (*self.plugin).destroy {
                destroy(self.plugin);
            }
            drop(Box::from_raw(self.host));
        }
    }
}

impl PluginCore {
    fn host_state(&self) -> &HostState {
        // SAFETY: `self.host` is valid until `PluginCore::drop`.
        unsafe { &*self.host }
    }

    fn refresh_latency_and_tail(&self) {
        if !self.ext_latency.is_null() {
            // SAFETY: `ext_latency` was queried from `self.plugin`.
            if let Some(get) = unsafe { (*self.ext_latency).get } {
                // SAFETY: querying latency on the main thread when active.
                let lat = unsafe { get(self.plugin) };
                self.host_state()
                    .cached_latency
                    .store(lat, Ordering::Release);
            }
        }
        if !self.ext_tail.is_null() {
            // SAFETY: `ext_tail` was queried from `self.plugin`.
            if let Some(get) = unsafe { (*self.ext_tail).get } {
                // SAFETY: querying tail on the main thread.
                let tail = unsafe { get(self.plugin) };
                self.host_state().cached_tail.store(tail, Ordering::Release);
            }
        }
    }

    fn discover_ports(&self) -> AudioPortLayout {
        let mut layout = AudioPortLayout::default();
        let mut prefers_64 = false;
        if !self.ext_audio_ports.is_null() {
            // SAFETY: `ext_audio_ports` was queried from `self.plugin` on the main thread.
            let ap = unsafe { &*self.ext_audio_ports };
            if let (Some(count_fn), Some(get_fn)) = (ap.count, ap.get) {
                // SAFETY: main-thread audio input port enumeration.
                let in_count = unsafe { count_fn(self.plugin, true) }.min(16);
                for idx in 0..in_count {
                    // SAFETY: zero-initialized `clap_audio_port_info_t` is plain C data.
                    let mut info: clap_audio_port_info_t = unsafe { std::mem::zeroed() };
                    // SAFETY: `idx < in_count` and `&mut info` is a valid out-pointer.
                    if unsafe { get_fn(self.plugin, idx, true, &mut info) } {
                        let ch = info.channel_count.min(MAX_CH as u32);
                        if idx == 0
                            || (info.flags & CLAP_AUDIO_PORT_IS_MAIN != 0
                                && layout.main_inputs == 0)
                        {
                            layout.main_inputs = ch;
                            if info.flags & CLAP_AUDIO_PORT_PREFERS_64BITS != 0 {
                                prefers_64 = true;
                            }
                        } else if layout.aux_inputs == 0 {
                            layout.aux_inputs = ch;
                        }
                    }
                }
                // SAFETY: main-thread audio output port enumeration.
                let out_count = unsafe { count_fn(self.plugin, false) }.min(16);
                for idx in 0..out_count {
                    // SAFETY: zero-initialized `clap_audio_port_info_t` is plain C data.
                    let mut info: clap_audio_port_info_t = unsafe { std::mem::zeroed() };
                    // SAFETY: `idx < out_count` and `&mut info` is a valid out-pointer.
                    if unsafe { get_fn(self.plugin, idx, false, &mut info) }
                        && (idx == 0
                            || (info.flags & CLAP_AUDIO_PORT_IS_MAIN != 0
                                && layout.main_outputs == 0))
                    {
                        layout.main_outputs = info.channel_count.min(MAX_CH as u32);
                        if info.flags & CLAP_AUDIO_PORT_PREFERS_64BITS != 0 {
                            prefers_64 = true;
                        }
                    }
                }
            }
        }
        layout.uses_f64 = prefers_64;
        if !self.ext_note_ports.is_null() {
            // SAFETY: `ext_note_ports` was queried from `self.plugin` on the main thread.
            let np = unsafe { &*self.ext_note_ports };
            if let (Some(count_fn), Some(get_fn)) = (np.count, np.get) {
                // SAFETY: main-thread note input port enumeration.
                let n = unsafe { count_fn(self.plugin, true) }.min(16);
                for idx in 0..n {
                    // SAFETY: zero-initialized `clap_note_port_info_t` is plain C data.
                    let mut info: clap_note_port_info_t = unsafe { std::mem::zeroed() };
                    // SAFETY: `idx < n` and `&mut info` is a valid out-pointer.
                    if unsafe { get_fn(self.plugin, idx, true, &mut info) } {
                        layout.has_note_input = true;
                        layout.note_dialects |= info.supported_dialects;
                    }
                }
            }
        }
        layout
    }

    fn discover_params(&self) -> Vec<Option<ParamDesc>> {
        if self.ext_params.is_null() {
            return Vec::new();
        }
        // SAFETY: `ext_params` was queried from `self.plugin` on the main thread.
        let pm = unsafe { &*self.ext_params };
        let (Some(count_fn), Some(get_info)) = (pm.count, pm.get_info) else {
            return Vec::new();
        };
        // SAFETY: main-thread parameter count query.
        let count = unsafe { count_fn(self.plugin) }.min(16_384);
        (0..count)
            .map(|idx| {
                // SAFETY: zero-initialized `clap_param_info_t` is plain C data.
                let mut info: clap_param_info_t = unsafe { std::mem::zeroed() };
                // SAFETY: `idx < count` and `&mut info` is a valid out-pointer.
                if !unsafe { get_info(self.plugin, idx, &mut info) } {
                    return None;
                }
                Some(ParamDesc {
                    id: info.id,
                    flags: info.flags,
                    cookie: info.cookie as usize,
                    name: read_cstr_buf(&info.name),
                    module: read_cstr_buf(&info.module),
                    min_value: info.min_value,
                    max_value: info.max_value,
                    default_value: info.default_value,
                })
            })
            .collect()
    }
}

/// An instantiated CLAP plugin on the host's main/message thread.
pub struct Instance {
    core: Arc<PluginCore>,
    ports: AudioPortLayout,
    params: Vec<Option<ParamDesc>>,
}

impl Instance {
    /// Discovered audio and note port layout.
    pub fn ports(&self) -> AudioPortLayout {
        self.ports
    }

    /// Discovered parameter metadata entries (`None` where `get_info` failed).
    pub fn params(&self) -> &[Option<ParamDesc>] {
        &self.params
    }

    /// Current lookahead latency in samples (`"clap.latency"`).
    pub fn latency(&self) -> u32 {
        if self.core.active.load(Ordering::Acquire) {
            self.core.refresh_latency_and_tail();
        }
        self.core
            .host_state()
            .cached_latency
            .load(Ordering::Acquire)
    }

    /// Current tail length in samples (`"clap.tail"`).
    pub fn tail(&self) -> u32 {
        self.core.refresh_latency_and_tail();
        self.core.host_state().cached_tail.load(Ordering::Acquire)
    }

    /// Takes and clears any pending restart request (`request_restart` / `latency.changed`).
    pub fn take_restart(&self) -> bool {
        let st = self.core.host_state();
        let _ = st.latency_changed.swap(false, Ordering::AcqRel);
        if st.callback_requested.swap(false, Ordering::AcqRel) {
            // SAFETY: invoking `on_main_thread` on the main thread when requested by the plugin.
            unsafe {
                if let Some(cb) = (*self.core.plugin).on_main_thread {
                    cb(self.core.plugin);
                }
            }
        }
        st.restart_requested.swap(false, Ordering::AcqRel)
    }

    /// Whether a restart/latency notice is waiting without consuming it.
    pub fn restart_waiting(&self) -> bool {
        self.core
            .host_state()
            .restart_requested
            .load(Ordering::Acquire)
    }

    /// Total plugin-initiated parameter edit events observed so far.
    pub fn edit_count(&self) -> u64 {
        self.core.host_state().edits_count.load(Ordering::Acquire)
    }

    /// Plugin-initiated parameter gestures `(begun, ended)`.
    pub fn gestures(&self) -> (u64, u64) {
        let st = self.core.host_state();
        let ended = st.gestures_ended.load(Ordering::Acquire);
        let begun = st.gestures_begun.load(Ordering::Acquire);
        (begun, ended)
    }

    /// Reads the current plain value of `param_id` via `"clap.params"`.
    pub fn get_param_plain(&self, param_id: clap_id) -> Option<f64> {
        if self.core.ext_params.is_null() {
            return None;
        }
        // SAFETY: `ext_params` is valid on the main thread.
        let get_val = unsafe { (*self.core.ext_params).get_value }?;
        let mut out = 0.0f64;
        // SAFETY: `self.core.plugin` is initialized and `&mut out` is a live out-pointer.
        unsafe { get_val(self.core.plugin, param_id, &mut out) }.then_some(out)
    }

    /// Flushes a single plain parameter change on the main thread when inactive (`params.flush`).
    pub fn flush_param_plain(&self, param_index: usize, plain_value: f64) -> bool {
        if self.core.active.load(Ordering::Acquire) || self.core.ext_params.is_null() {
            return false;
        }
        let Some(Some(desc)) = self.params.get(param_index) else {
            return false;
        };
        // SAFETY: `ext_params` is valid on the main thread.
        let Some(flush_fn) = (unsafe { (*self.core.ext_params).flush }) else {
            return false;
        };
        let ev = InputEvent::Param(clap_event_param_value_t {
            header: clap_event_header_t {
                size: std::mem::size_of::<clap_event_param_value_t>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: CLAP_EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id: desc.id,
            cookie: desc.cookie as *mut c_void,
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: plain_value,
        });
        let events = [ev];
        let mut ctx = InputListCtx {
            events: events.as_ptr(),
            len: 1,
        };
        let in_list = clap_input_events_t {
            ctx: (&raw mut ctx).cast::<c_void>(),
            size: Some(input_events_size),
            get: Some(input_events_get),
        };
        let out_list = clap_output_events_t {
            ctx: self.core.host.cast::<c_void>(),
            try_push: Some(output_events_push),
        };
        // SAFETY: inactive main-thread `params.flush` with valid single-event input list and output sink.
        unsafe {
            flush_fn(self.core.plugin, &in_list, &out_list);
        }
        true
    }

    /// Saves binary plugin state via `"clap.state"`. Plugins without `"clap.state"` save an empty byte vector.
    pub fn save_state(&self) -> Result<Vec<u8>, crate::Error> {
        if self.core.ext_state.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: `ext_state` was queried from `self.core.plugin`.
        let Some(save_fn) = (unsafe { (*self.core.ext_state).save }) else {
            return Ok(Vec::new());
        };
        let mut buf: Vec<u8> = Vec::new();
        let stream = clap_ostream_t {
            ctx: (&raw mut buf).cast::<c_void>(),
            write: Some(ostream_write),
        };
        // SAFETY: main-thread `state.save` with live `stream` writing into `buf`.
        if unsafe { save_fn(self.core.plugin, &stream) } {
            Ok(buf)
        } else {
            Err(crate::Error::from("clap.state save() returned false"))
        }
    }

    /// Loads binary plugin state via `"clap.state"`.
    pub fn load_state(&self, bytes: &[u8]) -> Result<(), crate::Error> {
        if self.core.ext_state.is_null() {
            return if bytes.is_empty() {
                Ok(())
            } else {
                Err(crate::Error::from(
                    "plugin does not implement clap.state for non-empty state",
                ))
            };
        }
        // SAFETY: `ext_state` was queried from `self.core.plugin`.
        let Some(load_fn) = (unsafe { (*self.core.ext_state).load }) else {
            return Err(crate::Error::from("clap.state has no load()"));
        };
        let mut reader = SliceReader {
            data: bytes,
            pos: 0,
        };
        let stream = clap_istream_t {
            ctx: (&raw mut reader).cast::<c_void>(),
            read: Some(istream_read),
        };
        // SAFETY: main-thread `state.load` with live `stream` reading from `bytes`.
        if unsafe { load_fn(self.core.plugin, &stream) } {
            self.core.refresh_latency_and_tail();
            Ok(())
        } else {
            Err(crate::Error::from("clap.state load() returned false"))
        }
    }

    /// Activates the plugin on the main thread for `sample_rate` and `max_frames` (rounded up to a multiple of 32)
    /// and returns the audio-thread [`Processor`] with all scratch buffers pre-allocated in wired memory.
    pub fn activate(&self, sample_rate: f64, max_frames: u32) -> Result<Processor, crate::Error> {
        if self.core.active.swap(true, Ordering::AcqRel) {
            return Err(crate::Error::from(
                "CLAP plugin already has an active processor",
            ));
        }
        let rounded_frames = summoner_proto::layout::round_max_frames(max_frames);
        // SAFETY: calling `activate` on the main thread while no audio processor exists.
        let ok = unsafe {
            match (*self.core.plugin).activate {
                Some(act) => act(self.core.plugin, sample_rate, 1, rounded_frames),
                None => true,
            }
        };
        if !ok {
            self.core.active.store(false, Ordering::Release);
            return Err(crate::Error::from("CLAP activate() returned false"));
        }
        self.core.refresh_latency_and_tail();

        let mf = rounded_frames as usize;
        let max_events = (summoner_proto::layout::MAX_PARAMS as usize)
            + (summoner_proto::layout::MAX_MIDI as usize)
            + (summoner_proto::layout::MAX_NOTE_EXPRESSIONS as usize)
            + (summoner_proto::layout::MAX_SYSEX as usize)
            + 32;

        let mut in32 = Vec::with_capacity(MAX_CH);
        let mut aux32 = Vec::with_capacity(MAX_CH);
        let mut out32 = Vec::with_capacity(MAX_CH);
        let mut in64 = Vec::with_capacity(MAX_CH);
        let mut aux64 = Vec::with_capacity(MAX_CH);
        let mut out64 = Vec::with_capacity(MAX_CH);
        for _ in 0..MAX_CH {
            in32.push(runecraft_rt::os::prefaulted(0.0f32, mf));
            aux32.push(runecraft_rt::os::prefaulted(0.0f32, mf));
            out32.push(runecraft_rt::os::prefaulted(0.0f32, mf));
            if self.ports.uses_f64 {
                in64.push(runecraft_rt::os::prefaulted(0.0f64, mf));
                aux64.push(runecraft_rt::os::prefaulted(0.0f64, mf));
                out64.push(runecraft_rt::os::prefaulted(0.0f64, mf));
            }
        }
        let events = (0..max_events).map(|_| InputEvent::Empty).collect();
        let param_meta: Vec<Option<(clap_id, usize, ParamDesc)>> = self
            .params
            .iter()
            .map(|p| p.as_ref().map(|d| (d.id, d.cookie, d.clone())))
            .collect();

        Ok(Processor {
            core: Arc::clone(&self.core),
            ports: self.ports,
            max_frames: mf,
            started: false,
            steady_time: 0,
            param_meta,
            in32,
            aux32,
            out32,
            in64,
            aux64,
            out64,
            in_ptrs32: [std::ptr::null_mut(); MAX_CH],
            aux_ptrs32: [std::ptr::null_mut(); MAX_CH],
            out_ptrs32: [std::ptr::null_mut(); MAX_CH],
            in_ptrs64: [std::ptr::null_mut(); MAX_CH],
            aux_ptrs64: [std::ptr::null_mut(); MAX_CH],
            out_ptrs64: [std::ptr::null_mut(); MAX_CH],
            events,
        })
    }
}

struct SliceReader<'a> {
    data: &'a [u8],
    pos: usize,
}

unsafe extern "C" fn ostream_write(
    stream: *const clap_ostream_t,
    buffer: *const c_void,
    size: u64,
) -> i64 {
    if stream.is_null() || (buffer.is_null() && size > 0) {
        return -1;
    }
    if size == 0 {
        return 0;
    }
    let n = (size.min(16 * 1024 * 1024)) as usize;
    // SAFETY: `stream.ctx` is `&mut Vec<u8>` created in `Instance::save_state`; `buffer` holds `n` readable bytes.
    unsafe {
        let out = &mut *((*stream).ctx.cast::<Vec<u8>>());
        if out.len().saturating_add(n) > summoner_proto::codec::MAX_BLOB {
            return -1;
        }
        let slice = std::slice::from_raw_parts(buffer.cast::<u8>(), n);
        out.extend_from_slice(slice);
    }
    n as i64
}

unsafe extern "C" fn istream_read(
    stream: *const clap_istream_t,
    buffer: *mut c_void,
    size: u64,
) -> i64 {
    if stream.is_null() || (buffer.is_null() && size > 0) {
        return -1;
    }
    if size == 0 {
        return 0;
    }
    // SAFETY: `stream.ctx` is `&mut SliceReader` created in `Instance::load_state`; `buffer` holds `size` writable bytes.
    unsafe {
        let reader = &mut *((*stream).ctx.cast::<SliceReader<'_>>());
        let rem = reader.data.len().saturating_sub(reader.pos);
        if rem == 0 {
            return 0;
        }
        let take = rem.min(size.min(usize::MAX as u64) as usize);
        std::ptr::copy_nonoverlapping(
            reader.data.as_ptr().add(reader.pos),
            buffer.cast::<u8>(),
            take,
        );
        reader.pos += take;
        take as i64
    }
}

// --- Zero-Allocation Realtime Event List & Audio-Thread Processor ----------

#[derive(Clone, Copy)]
enum InputEvent {
    Empty,
    Note(clap_event_note_t),
    NoteExpr(clap_event_note_expression_t),
    Param(clap_event_param_value_t),
    Midi(clap_event_midi_t),
    SysEx(clap_event_midi_sysex_t),
}

impl InputEvent {
    #[inline]
    fn time(&self) -> u32 {
        match self {
            InputEvent::Empty => u32::MAX,
            InputEvent::Note(e) => e.header.time,
            InputEvent::NoteExpr(e) => e.header.time,
            InputEvent::Param(e) => e.header.time,
            InputEvent::Midi(e) => e.header.time,
            InputEvent::SysEx(e) => e.header.time,
        }
    }

    #[inline]
    fn header_ptr(&self) -> *const clap_event_header_t {
        match self {
            InputEvent::Empty => std::ptr::null(),
            InputEvent::Note(e) => &raw const e.header,
            InputEvent::NoteExpr(e) => &raw const e.header,
            InputEvent::Param(e) => &raw const e.header,
            InputEvent::Midi(e) => &raw const e.header,
            InputEvent::SysEx(e) => &raw const e.header,
        }
    }
}

struct InputListCtx {
    events: *const InputEvent,
    len: usize,
}

unsafe extern "C" fn input_events_size(list: *const clap_input_events_t) -> u32 {
    if list.is_null() {
        return 0;
    }
    // SAFETY: `list.ctx` points to a live `InputListCtx` for the duration of `process` / `flush`.
    let ctx = unsafe { &*((*list).ctx.cast::<InputListCtx>()) };
    ctx.len as u32
}

unsafe extern "C" fn input_events_get(
    list: *const clap_input_events_t,
    index: u32,
) -> *const clap_event_header_t {
    if list.is_null() {
        return std::ptr::null();
    }
    // SAFETY: `list.ctx` points to a live `InputListCtx` whose `events` array has `ctx.len` items.
    let ctx = unsafe { &*((*list).ctx.cast::<InputListCtx>()) };
    let idx = index as usize;
    if idx >= ctx.len {
        return std::ptr::null();
    }
    // SAFETY: `idx < ctx.len` within `ctx.events`.
    unsafe { (*ctx.events.add(idx)).header_ptr() }
}

unsafe extern "C" fn output_events_push(
    list: *const clap_output_events_t,
    event: *const clap_event_header_t,
) -> bool {
    if list.is_null() || event.is_null() {
        return false;
    }
    // SAFETY: `list.ctx` points to `HostState`, and `event` points to a valid `clap_event_header_t`.
    unsafe {
        let host_ptr = (*list).ctx.cast::<HostState>();
        if host_ptr.is_null() {
            return false;
        }
        let st = &*host_ptr;
        let hdr = &*event;
        if hdr.space_id == CLAP_CORE_EVENT_SPACE_ID {
            match hdr.type_ {
                CLAP_EVENT_PARAM_GESTURE_BEGIN => {
                    st.gestures_begun.fetch_add(1, Ordering::AcqRel);
                }
                CLAP_EVENT_PARAM_GESTURE_END => {
                    st.gestures_ended.fetch_add(1, Ordering::AcqRel);
                }
                CLAP_EVENT_PARAM_VALUE => {
                    st.edits_count.fetch_add(1, Ordering::AcqRel);
                }
                _ => {}
            }
        }
    }
    true
}

/// Compact MIDI 1.0 event for [`Processor::process`].
#[derive(Clone, Copy, Debug, Default)]
pub struct MidiMsg {
    /// 0-indexed sample offset within the current block.
    pub offset: u32,
    /// Number of valid bytes (`1..=16`).
    pub len: u8,
    /// MIDI message bytes.
    pub data: [u8; 16],
}

impl runecraft_rt::arena::RtMem for MidiMsg {}
impl runecraft_rt::arena::RtMem for ParamEvent {}

/// Sample-accurate parameter automation point for [`Processor::process`].
#[derive(Clone, Copy, Debug)]
pub struct ParamEvent {
    /// 0-based parameter index in [`Instance::params`].
    pub param_index: u32,
    /// Normalized parameter value (`0.0..=1.0`).
    pub normalized: f32,
    /// 0-indexed sample offset within the current audio block.
    pub offset: u32,
}

/// Transport state for [`Processor::process`].
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessTransport {
    /// Bitmask of `CLAP_TRANSPORT_*` flags.
    pub flags: u32,
    /// Musical position in quarter-note beats.
    pub ppq: f64,
    /// Position in seconds.
    pub seconds: f64,
    /// Tempo in BPM.
    pub bpm: f64,
    /// Loop start in beats.
    pub loop_start_ppq: f64,
    /// Loop end in beats.
    pub loop_end_ppq: f64,
    /// Bar start in beats.
    pub bar_start_ppq: f64,
    /// Time signature numerator.
    pub tsig_num: u16,
    /// Time signature denominator.
    pub tsig_denom: u16,
}

/// Audio-thread CLAP processor handle. Dropping stops processing and deactivates the plugin.
pub struct Processor {
    core: Arc<PluginCore>,
    ports: AudioPortLayout,
    max_frames: usize,
    started: bool,
    steady_time: i64,
    param_meta: Vec<Option<(clap_id, usize, ParamDesc)>>,
    in32: Vec<Box<[f32]>>,
    aux32: Vec<Box<[f32]>>,
    out32: Vec<Box<[f32]>>,
    in64: Vec<Box<[f64]>>,
    aux64: Vec<Box<[f64]>>,
    out64: Vec<Box<[f64]>>,
    in_ptrs32: [*mut f32; MAX_CH],
    aux_ptrs32: [*mut f32; MAX_CH],
    out_ptrs32: [*mut f32; MAX_CH],
    in_ptrs64: [*mut f64; MAX_CH],
    aux_ptrs64: [*mut f64; MAX_CH],
    out_ptrs64: [*mut f64; MAX_CH],
    events: Vec<InputEvent>,
}

// SAFETY: `Processor` is owned exclusively by the audio/chain thread (`!Sync`).
unsafe impl Send for Processor {}

impl Drop for Processor {
    fn drop(&mut self) {
        if self.started {
            self.started = false;
            // SAFETY: stopping audio processing before deactivation.
            unsafe {
                if let Some(stop) = (*self.core.plugin).stop_processing {
                    stop(self.core.plugin);
                }
            }
        }
        if self.core.active.swap(false, Ordering::AcqRel) {
            // SAFETY: deactivating plugin when its single `Processor` is dropped.
            unsafe {
                if let Some(deactivate) = (*self.core.plugin).deactivate {
                    deactivate(self.core.plugin);
                }
            }
        }
    }
}

impl Processor {
    /// Port layout this processor was activated with.
    pub fn ports(&self) -> AudioPortLayout {
        self.ports
    }

    /// Maximum frames per sub-block this processor was activated for.
    pub fn max_frames(&self) -> usize {
        self.max_frames
    }

    /// Resets plugin voice/delay state on the audio thread.
    pub fn reset(&mut self) {
        // SAFETY: audio-thread `reset` on an active CLAP plugin.
        unsafe {
            if let Some(r) = (*self.core.plugin).reset {
                r(self.core.plugin);
            }
        }
    }

    /// Processes one block (`frames <= max_frames`) with zero heap allocations.
    #[allow(clippy::too_many_arguments)]
    pub fn process<S, A>(
        &mut self,
        frames: usize,
        channels: &mut [S],
        aux_in: &[A],
        activate_aux: bool,
        params: &[ParamEvent],
        midi: &[MidiMsg],
        note_exprs: &[summoner_proto::layout::NoteExpression],
        sysex: &[summoner_proto::layout::SysExPacket],
        transport: Option<&ProcessTransport>,
    ) -> bool
    where
        S: std::ops::DerefMut<Target = [f32]>,
        A: std::ops::Deref<Target = [f32]>,
    {
        if frames == 0 {
            return true;
        }
        let n = frames.min(self.max_frames);
        if !self.started {
            // SAFETY: audio-thread `start_processing` called once before the first `process` call.
            let ok = unsafe {
                match (*self.core.plugin).start_processing {
                    Some(start) => start(self.core.plugin),
                    None => true,
                }
            };
            if !ok {
                return false;
            }
            self.started = true;
        }

        // 1. Build sorted input event list in pre-allocated `self.events` (zero allocations).
        let cap = self.events.len();
        let mut count = 0usize;
        let max_off = (n as u32).saturating_sub(1);

        for p in params {
            if count >= cap {
                break;
            }
            let Some(Some((id, cookie, desc))) = self.param_meta.get(p.param_index as usize) else {
                continue;
            };
            let plain = desc.denormalize(f64::from(p.normalized));
            self.events[count] = InputEvent::Param(clap_event_param_value_t {
                header: clap_event_header_t {
                    size: std::mem::size_of::<clap_event_param_value_t>() as u32,
                    time: p.offset.min(max_off),
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    type_: CLAP_EVENT_PARAM_VALUE,
                    flags: 0,
                },
                param_id: *id,
                cookie: *cookie as *mut c_void,
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                value: plain,
            });
            count += 1;
        }

        let prefer_clap_notes = self.ports.note_dialects == 0
            || (self.ports.note_dialects & CLAP_NOTE_DIALECT_CLAP != 0);

        for m in midi {
            if count >= cap || m.len == 0 {
                break;
            }
            let t = m.offset.min(max_off);
            let status = m.data[0] & 0xf0;
            let ch = i16::from(m.data[0] & 0x0f);
            if prefer_clap_notes && m.len >= 3 && (status == 0x90 || status == 0x80) {
                let key = i16::from(m.data[1] & 0x7f);
                let vel_byte = m.data[2] & 0x7f;
                let is_on = status == 0x90 && vel_byte > 0;
                let note_id = (i32::from(ch) << 8) | i32::from(key);
                self.events[count] = InputEvent::Note(clap_event_note_t {
                    header: clap_event_header_t {
                        size: std::mem::size_of::<clap_event_note_t>() as u32,
                        time: t,
                        space_id: CLAP_CORE_EVENT_SPACE_ID,
                        type_: if is_on {
                            CLAP_EVENT_NOTE_ON
                        } else {
                            CLAP_EVENT_NOTE_OFF
                        },
                        flags: 0,
                    },
                    note_id,
                    port_index: 0,
                    channel: ch,
                    key,
                    velocity: f64::from(vel_byte) / 127.0,
                });
                count += 1;
            } else if m.len <= 3 {
                self.events[count] = InputEvent::Midi(clap_event_midi_t {
                    header: clap_event_header_t {
                        size: std::mem::size_of::<clap_event_midi_t>() as u32,
                        time: t,
                        space_id: CLAP_CORE_EVENT_SPACE_ID,
                        type_: CLAP_EVENT_MIDI,
                        flags: 0,
                    },
                    port_index: 0,
                    data: [m.data[0], m.data[1], m.data[2]],
                });
                count += 1;
            }
        }

        for ne in note_exprs {
            if count >= cap {
                break;
            }
            use summoner_proto::layout::NoteExpressionKind;
            let expr_id = match ne.kind {
                NoteExpressionKind::Volume => CLAP_NOTE_EXPRESSION_VOLUME,
                NoteExpressionKind::Pan => CLAP_NOTE_EXPRESSION_PAN,
                NoteExpressionKind::Tuning => CLAP_NOTE_EXPRESSION_TUNING,
                NoteExpressionKind::Vibrato => CLAP_NOTE_EXPRESSION_VIBRATO,
                NoteExpressionKind::Expression => CLAP_NOTE_EXPRESSION_EXPRESSION,
                NoteExpressionKind::Brightness => CLAP_NOTE_EXPRESSION_BRIGHTNESS,
                NoteExpressionKind::Pressure => CLAP_NOTE_EXPRESSION_PRESSURE,
            };
            let key_i16 = if ne.key <= 127 { i16::from(ne.key) } else { -1 };
            let resolved_note_id = if ne.note_id >= 0 {
                ne.note_id
            } else if key_i16 >= 0 {
                (i32::from(ne.channel & 0x0f) << 8) | i32::from(key_i16)
            } else {
                -1
            };
            self.events[count] = InputEvent::NoteExpr(clap_event_note_expression_t {
                header: clap_event_header_t {
                    size: std::mem::size_of::<clap_event_note_expression_t>() as u32,
                    time: ne.offset.min(max_off),
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    type_: CLAP_EVENT_NOTE_EXPRESSION,
                    flags: 0,
                },
                expression_id: expr_id,
                note_id: resolved_note_id,
                port_index: 0,
                channel: i16::from(ne.channel & 0x0f),
                key: key_i16,
                value: ne.value.clamp(-120.0, 120.0),
            });
            count += 1;
        }

        for sx in sysex {
            if count >= cap || sx.len == 0 {
                break;
            }
            let bytes = sx.payload();
            self.events[count] = InputEvent::SysEx(clap_event_midi_sysex_t {
                header: clap_event_header_t {
                    size: std::mem::size_of::<clap_event_midi_sysex_t>() as u32,
                    time: sx.offset.min(max_off),
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    type_: CLAP_EVENT_MIDI_SYSEX,
                    flags: 0,
                },
                port_index: 0,
                buffer: bytes.as_ptr(),
                size: bytes.len() as u32,
            });
            count += 1;
        }

        // Stable in-place insertion sort by `header.time` (zero allocations).
        for i in 1..count {
            let mut j = i;
            while j > 0 && self.events[j - 1].time() > self.events[j].time() {
                self.events.swap(j - 1, j);
                j -= 1;
            }
        }

        // 2. Stage input, auxiliary sidechain, and output buffers (32-bit or 64-bit).
        let main_in_ch = (self.ports.main_inputs as usize).min(MAX_CH);
        let aux_in_ch = if activate_aux {
            (self.ports.aux_inputs as usize).min(MAX_CH)
        } else {
            0
        };
        let main_out_ch = (self.ports.main_outputs.max(1) as usize).min(MAX_CH);

        let mut in_ports = [clap_audio_buffer_t {
            data32: std::ptr::null_mut(),
            data64: std::ptr::null_mut(),
            channel_count: 0,
            latency: 0,
            constant_mask: 0,
        }; 2];
        let mut in_port_count = 0u32;

        let mut out_port = clap_audio_buffer_t {
            data32: std::ptr::null_mut(),
            data64: std::ptr::null_mut(),
            channel_count: main_out_ch as u32,
            latency: 0,
            constant_mask: 0,
        };

        if self.ports.uses_f64 {
            for ch in 0..main_in_ch {
                let dst = &mut self.in64[ch][..n];
                if let Some(src) = channels.get(ch) {
                    let s = &src[..n];
                    for i in 0..n {
                        dst[i] = f64::from(s[i]);
                    }
                } else {
                    dst.fill(0.0);
                }
                self.in_ptrs64[ch] = dst.as_mut_ptr();
            }
            for ch in 0..aux_in_ch {
                let dst = &mut self.aux64[ch][..n];
                if let Some(src) = aux_in.get(ch) {
                    let copy = src.len().min(n);
                    for i in 0..copy {
                        dst[i] = f64::from(src[i]);
                    }
                    dst[copy..n].fill(0.0);
                } else {
                    dst.fill(0.0);
                }
                self.aux_ptrs64[ch] = dst.as_mut_ptr();
            }
            for ch in 0..main_out_ch {
                let dst = &mut self.out64[ch][..n];
                dst.fill(0.0);
                self.out_ptrs64[ch] = dst.as_mut_ptr();
            }
            if main_in_ch > 0 {
                in_ports[0].data64 = self.in_ptrs64.as_mut_ptr();
                in_ports[0].channel_count = main_in_ch as u32;
                in_port_count = 1;
            }
            if aux_in_ch > 0 {
                let slot = in_port_count as usize;
                in_ports[slot].data64 = self.aux_ptrs64.as_mut_ptr();
                in_ports[slot].channel_count = aux_in_ch as u32;
                in_port_count += 1;
            }
            out_port.data64 = self.out_ptrs64.as_mut_ptr();
        } else {
            for ch in 0..main_in_ch {
                let dst = &mut self.in32[ch][..n];
                if let Some(src) = channels.get(ch) {
                    dst.copy_from_slice(&src[..n]);
                } else {
                    dst.fill(0.0);
                }
                self.in_ptrs32[ch] = dst.as_mut_ptr();
            }
            for ch in 0..aux_in_ch {
                let dst = &mut self.aux32[ch][..n];
                if let Some(src) = aux_in.get(ch) {
                    let copy = src.len().min(n);
                    dst[..copy].copy_from_slice(&src[..copy]);
                    dst[copy..n].fill(0.0);
                } else {
                    dst.fill(0.0);
                }
                self.aux_ptrs32[ch] = dst.as_mut_ptr();
            }
            for ch in 0..main_out_ch {
                let dst = &mut self.out32[ch][..n];
                dst.fill(0.0);
                self.out_ptrs32[ch] = dst.as_mut_ptr();
            }
            if main_in_ch > 0 {
                in_ports[0].data32 = self.in_ptrs32.as_mut_ptr();
                in_ports[0].channel_count = main_in_ch as u32;
                in_port_count = 1;
            }
            if aux_in_ch > 0 {
                let slot = in_port_count as usize;
                in_ports[slot].data32 = self.aux_ptrs32.as_mut_ptr();
                in_ports[slot].channel_count = aux_in_ch as u32;
                in_port_count += 1;
            }
            out_port.data32 = self.out_ptrs32.as_mut_ptr();
        }

        let tr_event = transport.map(|t| clap_event_transport_t {
            header: clap_event_header_t {
                size: std::mem::size_of::<clap_event_transport_t>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: CLAP_EVENT_TRANSPORT,
                flags: 0,
            },
            flags: t.flags,
            song_pos_beats: (t.ppq * (CLAP_BEATTIME_FACTOR as f64)).round() as clap_beattime,
            song_pos_seconds: (t.seconds * (CLAP_SECTIME_FACTOR as f64)).round() as clap_sectime,
            tempo: t.bpm,
            tempo_inc: 0.0,
            loop_start_beats: (t.loop_start_ppq * (CLAP_BEATTIME_FACTOR as f64)).round()
                as clap_beattime,
            loop_end_beats: (t.loop_end_ppq * (CLAP_BEATTIME_FACTOR as f64)).round()
                as clap_beattime,
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: (t.bar_start_ppq * (CLAP_BEATTIME_FACTOR as f64)).round() as clap_beattime,
            bar_number: 0,
            tsig_num: t.tsig_num,
            tsig_denom: t.tsig_denom,
        });

        let mut list_ctx = InputListCtx {
            events: self.events.as_ptr(),
            len: count,
        };
        let in_events = clap_input_events_t {
            ctx: (&raw mut list_ctx).cast::<c_void>(),
            size: Some(input_events_size),
            get: Some(input_events_get),
        };
        let out_events = clap_output_events_t {
            ctx: self.core.host.cast::<c_void>(),
            try_push: Some(output_events_push),
        };

        let proc_data = clap_process_t {
            steady_time: self.steady_time,
            frames_count: n as u32,
            transport: tr_event
                .as_ref()
                .map_or(std::ptr::null(), |tr| &raw const *tr),
            audio_inputs: if in_port_count > 0 {
                in_ports.as_ptr()
            } else {
                std::ptr::null()
            },
            audio_outputs: &raw mut out_port,
            audio_inputs_count: in_port_count,
            audio_outputs_count: 1,
            in_events: &raw const in_events,
            out_events: &raw const out_events,
        };

        // SAFETY: `self.core.plugin` is active and `start_processing` succeeded; all buffer and event pointers in
        // `proc_data` reference pre-allocated memory owned by `self` or borrowed slices valid for this call.
        let status = unsafe {
            match (*self.core.plugin).process {
                Some(process_fn) => process_fn(self.core.plugin, &raw const proc_data),
                None => CLAP_PROCESS_CONTINUE,
            }
        };
        self.steady_time = self.steady_time.wrapping_add(n as i64);

        if status == CLAP_PROCESS_ERROR {
            for ch in channels.iter_mut() {
                ch[..n].fill(0.0);
            }
            return false;
        }

        if self.ports.uses_f64 {
            for (ch, dst) in channels.iter_mut().enumerate() {
                let d = &mut dst[..n];
                if ch < main_out_ch {
                    let s = &self.out64[ch][..n];
                    for i in 0..n {
                        d[i] = s[i] as f32;
                    }
                } else {
                    d.fill(0.0);
                }
            }
        } else {
            for (ch, dst) in channels.iter_mut().enumerate() {
                let d = &mut dst[..n];
                if ch < main_out_ch {
                    d.copy_from_slice(&self.out32[ch][..n]);
                } else {
                    d.fill(0.0);
                }
            }
        }

        true
    }
}
