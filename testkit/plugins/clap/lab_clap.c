/* Clean-room MIT CLAP 1.2 C ABI test fixture for Summoner.
 *
 * Exports `clap_entry` with two deterministic plugins:
 *   1. "org.summoner.lab.clap.gain" ("Summoner Lab CLAP Gain"):
 *      - Main stereo input + auxiliary stereo sidechain input + main stereo output (32-bit f32)
 *      - Note input supporting CLAP + MIDI + MPE dialects
 *      - Sample-accurate CLAP_EVENT_PARAM_VALUE automation at header.time > 0
 *      - MPE CLAP_EVENT_NOTE_EXPRESSION (Volume, Pan, Tuning, Brightness, Pressure)
 *      - Bounded CLAP_EVENT_MIDI_SYSEX inspection ([0xF0, 0x7D, tag, 0xF7])
 *      - Latency ("clap.latency", configurable via parameter 2) and tail ("clap.tail", 16 frames)
 *      - Binary state save/load ("clap.state")
 *   2. "org.summoner.lab.clap.spatial16" ("Summoner Lab CLAP Spatial 16"):
 *      - 16-channel main input + 16-channel main output preferring 64-bit f64 (`data64`)
 */
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#define LAB_CLAP_EXPORT __declspec(dllexport)
#else
#define LAB_CLAP_EXPORT __attribute__((visibility("default")))
#endif

typedef uint32_t clap_id;
#define CLAP_INVALID_ID UINT32_MAX
#define CLAP_NAME_SIZE 256
#define CLAP_PATH_SIZE 1024

typedef struct clap_version {
    uint32_t major;
    uint32_t minor;
    uint32_t revision;
} clap_version_t;

typedef struct clap_plugin_entry {
    clap_version_t clap_version;
    bool (*init)(const char *plugin_path);
    void (*deinit)(void);
    const void *(*get_factory)(const char *factory_id);
} clap_plugin_entry_t;

typedef struct clap_plugin_descriptor {
    clap_version_t clap_version;
    const char *id;
    const char *name;
    const char *vendor;
    const char *url;
    const char *manual_url;
    const char *support_url;
    const char *version;
    const char *description;
    const char *const *features;
} clap_plugin_descriptor_t;

typedef struct clap_host clap_host_t;
typedef struct clap_plugin clap_plugin_t;
typedef struct clap_process clap_process_t;

struct clap_host {
    clap_version_t clap_version;
    void *host_data;
    const char *name;
    const char *vendor;
    const char *url;
    const char *version;
    const void *(*get_extension)(const clap_host_t *host, const char *extension_id);
    void (*request_restart)(const clap_host_t *host);
    void (*request_process)(const clap_host_t *host);
    void (*request_callback)(const clap_host_t *host);
};

typedef int32_t clap_process_status;
enum {
    CLAP_PROCESS_ERROR = 0,
    CLAP_PROCESS_CONTINUE = 1
};

struct clap_plugin {
    const clap_plugin_descriptor_t *desc;
    void *plugin_data;
    bool (*init)(const clap_plugin_t *plugin);
    void (*destroy)(const clap_plugin_t *plugin);
    bool (*activate)(const clap_plugin_t *plugin, double sample_rate, uint32_t min_frames, uint32_t max_frames);
    void (*deactivate)(const clap_plugin_t *plugin);
    bool (*start_processing)(const clap_plugin_t *plugin);
    void (*stop_processing)(const clap_plugin_t *plugin);
    void (*reset)(const clap_plugin_t *plugin);
    clap_process_status (*process)(const clap_plugin_t *plugin, const clap_process_t *process);
    const void *(*get_extension)(const clap_plugin_t *plugin, const char *id);
    void (*on_main_thread)(const clap_plugin_t *plugin);
};

typedef struct clap_plugin_factory {
    uint32_t (*get_plugin_count)(const struct clap_plugin_factory *factory);
    const clap_plugin_descriptor_t *(*get_plugin_descriptor)(const struct clap_plugin_factory *factory, uint32_t index);
    const clap_plugin_t *(*create_plugin)(const struct clap_plugin_factory *factory, const clap_host_t *host, const char *plugin_id);
} clap_plugin_factory_t;

typedef struct clap_audio_buffer {
    float **data32;
    double **data64;
    uint32_t channel_count;
    uint32_t latency;
    uint64_t constant_mask;
} clap_audio_buffer_t;

typedef struct clap_event_header {
    uint32_t size;
    uint32_t time;
    uint16_t space_id;
    uint16_t type;
    uint32_t flags;
} clap_event_header_t;

enum {
    CLAP_EVENT_NOTE_ON = 0,
    CLAP_EVENT_NOTE_OFF = 1,
    CLAP_EVENT_NOTE_EXPRESSION = 4,
    CLAP_EVENT_PARAM_VALUE = 5,
    CLAP_EVENT_MIDI = 10,
    CLAP_EVENT_MIDI_SYSEX = 11
};

enum {
    CLAP_NOTE_EXPRESSION_VOLUME = 0,
    CLAP_NOTE_EXPRESSION_PAN = 1,
    CLAP_NOTE_EXPRESSION_TUNING = 2,
    CLAP_NOTE_EXPRESSION_VIBRATO = 3,
    CLAP_NOTE_EXPRESSION_EXPRESSION = 4,
    CLAP_NOTE_EXPRESSION_BRIGHTNESS = 5,
    CLAP_NOTE_EXPRESSION_PRESSURE = 6
};

typedef struct clap_event_note {
    clap_event_header_t header;
    int32_t note_id;
    int16_t port_index;
    int16_t channel;
    int16_t key;
    double velocity;
} clap_event_note_t;

typedef struct clap_event_note_expression {
    clap_event_header_t header;
    int32_t expression_id;
    int32_t note_id;
    int16_t port_index;
    int16_t channel;
    int16_t key;
    double value;
} clap_event_note_expression_t;

typedef struct clap_event_param_value {
    clap_event_header_t header;
    clap_id param_id;
    void *cookie;
    int32_t note_id;
    int16_t port_index;
    int16_t channel;
    int16_t key;
    double value;
} clap_event_param_value_t;

typedef struct clap_event_midi_sysex {
    clap_event_header_t header;
    uint16_t port_index;
    const uint8_t *buffer;
    uint32_t size;
} clap_event_midi_sysex_t;

typedef struct clap_input_events {
    void *ctx;
    uint32_t (*size)(const struct clap_input_events *list);
    const clap_event_header_t *(*get)(const struct clap_input_events *list, uint32_t index);
} clap_input_events_t;

typedef struct clap_output_events {
    void *ctx;
    bool (*try_push)(const struct clap_output_events *list, const clap_event_header_t *event);
} clap_output_events_t;

struct clap_process {
    int64_t steady_time;
    uint32_t frames_count;
    const void *transport;
    const clap_audio_buffer_t *audio_inputs;
    clap_audio_buffer_t *audio_outputs;
    uint32_t audio_inputs_count;
    uint32_t audio_outputs_count;
    const clap_input_events_t *in_events;
    const clap_output_events_t *out_events;
};

enum {
    CLAP_PARAM_IS_STEPPED = 1 << 0,
    CLAP_PARAM_IS_AUTOMATABLE = 1 << 5
};

typedef struct clap_param_info {
    clap_id id;
    uint32_t flags;
    void *cookie;
    char name[CLAP_NAME_SIZE];
    char module[CLAP_PATH_SIZE];
    double min_value;
    double max_value;
    double default_value;
} clap_param_info_t;

typedef struct clap_plugin_params {
    uint32_t (*count)(const clap_plugin_t *plugin);
    bool (*get_info)(const clap_plugin_t *plugin, uint32_t param_index, clap_param_info_t *param_info);
    bool (*get_value)(const clap_plugin_t *plugin, clap_id param_id, double *out_value);
    bool (*value_to_text)(const clap_plugin_t *plugin, clap_id param_id, double value, char *out_buf, uint32_t cap);
    bool (*text_to_value)(const clap_plugin_t *plugin, clap_id param_id, const char *text, double *out_value);
    void (*flush)(const clap_plugin_t *plugin, const clap_input_events_t *in_ev, const clap_output_events_t *out_ev);
} clap_plugin_params_t;

typedef struct clap_istream {
    void *ctx;
    int64_t (*read)(const struct clap_istream *stream, void *buffer, uint64_t size);
} clap_istream_t;

typedef struct clap_ostream {
    void *ctx;
    int64_t (*write)(const struct clap_ostream *stream, const void *buffer, uint64_t size);
} clap_ostream_t;

typedef struct clap_plugin_state {
    bool (*save)(const clap_plugin_t *plugin, const clap_ostream_t *stream);
    bool (*load)(const clap_plugin_t *plugin, const clap_istream_t *stream);
} clap_plugin_state_t;

enum {
    CLAP_AUDIO_PORT_IS_MAIN = 1 << 0,
    CLAP_AUDIO_PORT_SUPPORTS_64BITS = 1 << 1,
    CLAP_AUDIO_PORT_PREFERS_64BITS = 1 << 2,
    CLAP_AUDIO_PORT_REQUIRES_COMMON_SAMPLE_SIZE = 1 << 3
};

typedef struct clap_audio_port_info {
    clap_id id;
    char name[CLAP_NAME_SIZE];
    uint32_t flags;
    uint32_t channel_count;
    const char *port_type;
    clap_id in_place_pair;
} clap_audio_port_info_t;

typedef struct clap_plugin_audio_ports {
    uint32_t (*count)(const clap_plugin_t *plugin, bool is_input);
    bool (*get)(const clap_plugin_t *plugin, uint32_t index, bool is_input, clap_audio_port_info_t *info);
} clap_plugin_audio_ports_t;

enum {
    CLAP_NOTE_DIALECT_CLAP = 1 << 0,
    CLAP_NOTE_DIALECT_MIDI = 1 << 1,
    CLAP_NOTE_DIALECT_MIDI_MPE = 1 << 2
};

typedef struct clap_note_port_info {
    clap_id id;
    uint32_t supported_dialects;
    uint32_t preferred_dialect;
    char name[CLAP_NAME_SIZE];
} clap_note_port_info_t;

typedef struct clap_plugin_note_ports {
    uint32_t (*count)(const clap_plugin_t *plugin, bool is_input);
    bool (*get)(const clap_plugin_t *plugin, uint32_t index, bool is_input, clap_note_port_info_t *info);
} clap_plugin_note_ports_t;

typedef struct clap_plugin_latency {
    uint32_t (*get)(const clap_plugin_t *plugin);
} clap_plugin_latency_t;

typedef struct clap_plugin_tail {
    uint32_t (*get)(const clap_plugin_t *plugin);
} clap_plugin_tail_t;

/* --- Instance data ------------------------------------------------------- */

typedef struct lab_clap_instance {
    clap_plugin_t plugin;
    const clap_host_t *host;
    bool spatial16;
    double gain;
    double sc_mix;
    uint32_t latency_frames;
    double note_vel;
    double expr_brightness;
    double expr_pressure;
    double expr_tuning;
    uint32_t sysex_tag;
} lab_clap_instance_t;

static const char *const k_gain_features[] = { "audio-effect", "stereo", NULL };
static const char *const k_spatial_features[] = { "audio-effect", "ambisonic", "surround", NULL };

static const clap_plugin_descriptor_t k_gain_desc = {
    { 1, 2, 2 },
    "org.summoner.lab.clap.gain",
    "Summoner Lab CLAP Gain",
    "Summoner Lab",
    "https://signalsandsorcery.com",
    "",
    "",
    "1.0.0",
    "Clean-room CLAP 1.2 test effect with sidechain, MPE expressions, and SysEx",
    k_gain_features
};

static const clap_plugin_descriptor_t k_spatial_desc = {
    { 1, 2, 2 },
    "org.summoner.lab.clap.spatial16",
    "Summoner Lab CLAP Spatial 16",
    "Summoner Lab",
    "https://signalsandsorcery.com",
    "",
    "",
    "1.0.0",
    "16-channel 64-bit spatial CLAP test effect",
    k_spatial_features
};

static void apply_input_event(lab_clap_instance_t *inst, const clap_event_header_t *hdr) {
    if (hdr == NULL || hdr->space_id != 0) {
        return;
    }
    if (hdr->type == CLAP_EVENT_PARAM_VALUE && hdr->size >= sizeof(clap_event_param_value_t)) {
        const clap_event_param_value_t *ev = (const clap_event_param_value_t *)hdr;
        if (ev->param_id == 0) {
            inst->gain = ev->value;
        } else if (ev->param_id == 1) {
            inst->sc_mix = ev->value;
        } else if (ev->param_id == 2) {
            if (ev->value >= 0.0 && ev->value <= 64.0) {
                inst->latency_frames = (uint32_t)(ev->value + 0.5);
            }
        }
    } else if (hdr->type == CLAP_EVENT_NOTE_ON && hdr->size >= sizeof(clap_event_note_t)) {
        const clap_event_note_t *ev = (const clap_event_note_t *)hdr;
        inst->note_vel = ev->velocity;
    } else if (hdr->type == CLAP_EVENT_NOTE_OFF && hdr->size >= sizeof(clap_event_note_t)) {
        inst->note_vel = 0.0;
    } else if (hdr->type == CLAP_EVENT_NOTE_EXPRESSION && hdr->size >= sizeof(clap_event_note_expression_t)) {
        const clap_event_note_expression_t *ev = (const clap_event_note_expression_t *)hdr;
        if (ev->expression_id == CLAP_NOTE_EXPRESSION_BRIGHTNESS) {
            inst->expr_brightness = ev->value;
        } else if (ev->expression_id == CLAP_NOTE_EXPRESSION_PRESSURE) {
            inst->expr_pressure = ev->value;
        } else if (ev->expression_id == CLAP_NOTE_EXPRESSION_TUNING) {
            inst->expr_tuning = ev->value;
        }
    } else if (hdr->type == CLAP_EVENT_MIDI_SYSEX && hdr->size >= sizeof(clap_event_midi_sysex_t)) {
        const clap_event_midi_sysex_t *ev = (const clap_event_midi_sysex_t *)hdr;
        if (ev->buffer != NULL && ev->size >= 4 && ev->buffer[0] == 0xF0 && ev->buffer[1] == 0x7D) {
            inst->sysex_tag = (uint32_t)ev->buffer[2];
        }
    }
}

/* --- Extensions ---------------------------------------------------------- */

static uint32_t params_count(const clap_plugin_t *plugin) {
    const lab_clap_instance_t *inst = (const lab_clap_instance_t *)plugin->plugin_data;
    return inst->spatial16 ? 1u : 3u;
}

static void copy_str(char *dst, size_t cap, const char *src) {
    size_t len = strlen(src);
    if (len >= cap) {
        len = cap - 1;
    }
    memcpy(dst, src, len);
    dst[len] = '\0';
}

static bool params_get_info(const clap_plugin_t *plugin, uint32_t index, clap_param_info_t *info) {
    const lab_clap_instance_t *inst = (const lab_clap_instance_t *)plugin->plugin_data;
    if (info == NULL) {
        return false;
    }
    memset(info, 0, sizeof(*info));
    if (index == 0) {
        info->id = 0;
        info->flags = CLAP_PARAM_IS_AUTOMATABLE;
        copy_str(info->name, CLAP_NAME_SIZE, "Gain");
        copy_str(info->module, CLAP_PATH_SIZE, "Main");
        info->min_value = 0.0;
        info->max_value = 2.0;
        info->default_value = 1.0;
        return true;
    }
    if (inst->spatial16) {
        return false;
    }
    if (index == 1) {
        info->id = 1;
        info->flags = CLAP_PARAM_IS_AUTOMATABLE;
        copy_str(info->name, CLAP_NAME_SIZE, "Sidechain Mix");
        copy_str(info->module, CLAP_PATH_SIZE, "Sidechain");
        info->min_value = 0.0;
        info->max_value = 1.0;
        info->default_value = 0.0;
        return true;
    }
    if (index == 2) {
        info->id = 2;
        info->flags = CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED;
        copy_str(info->name, CLAP_NAME_SIZE, "Latency Frames");
        copy_str(info->module, CLAP_PATH_SIZE, "Engine");
        info->min_value = 0.0;
        info->max_value = 64.0;
        info->default_value = 8.0;
        return true;
    }
    return false;
}

static bool params_get_value(const clap_plugin_t *plugin, clap_id param_id, double *out_value) {
    const lab_clap_instance_t *inst = (const lab_clap_instance_t *)plugin->plugin_data;
    if (out_value == NULL) {
        return false;
    }
    if (param_id == 0) {
        *out_value = inst->gain;
        return true;
    }
    if (!inst->spatial16 && param_id == 1) {
        *out_value = inst->sc_mix;
        return true;
    }
    if (!inst->spatial16 && param_id == 2) {
        *out_value = (double)inst->latency_frames;
        return true;
    }
    return false;
}

static bool params_value_to_text(const clap_plugin_t *plugin, clap_id param_id, double value, char *buf, uint32_t cap) {
    (void)plugin;
    (void)param_id;
    if (buf == NULL || cap == 0) {
        return false;
    }
    snprintf(buf, cap, "%.3f", value);
    return true;
}

static bool params_text_to_value(const clap_plugin_t *plugin, clap_id param_id, const char *text, double *out) {
    (void)plugin;
    (void)param_id;
    if (text == NULL || out == NULL) {
        return false;
    }
    char *end = NULL;
    double v = strtod(text, &end);
    if (end == text) {
        return false;
    }
    *out = v;
    return true;
}

static void params_flush(const clap_plugin_t *plugin, const clap_input_events_t *in_ev, const clap_output_events_t *out_ev) {
    (void)out_ev;
    lab_clap_instance_t *inst = (lab_clap_instance_t *)plugin->plugin_data;
    if (in_ev == NULL || in_ev->size == NULL || in_ev->get == NULL) {
        return;
    }
    uint32_t n = in_ev->size(in_ev);
    for (uint32_t i = 0; i < n; ++i) {
        apply_input_event(inst, in_ev->get(in_ev, i));
    }
}

static const clap_plugin_params_t k_ext_params = {
    params_count,
    params_get_info,
    params_get_value,
    params_value_to_text,
    params_text_to_value,
    params_flush
};

typedef struct lab_state_wire {
    uint8_t magic[4];
    double gain;
    double sc_mix;
    uint32_t latency_frames;
    uint32_t sysex_tag;
} lab_state_wire_t;

static bool state_save(const clap_plugin_t *plugin, const clap_ostream_t *stream) {
    const lab_clap_instance_t *inst = (const lab_clap_instance_t *)plugin->plugin_data;
    if (stream == NULL || stream->write == NULL) {
        return false;
    }
    lab_state_wire_t w;
    memset(&w, 0, sizeof(w));
    memcpy(w.magic, "SCLP", 4);
    w.gain = inst->gain;
    w.sc_mix = inst->sc_mix;
    w.latency_frames = inst->latency_frames;
    w.sysex_tag = inst->sysex_tag;
    const uint8_t *p = (const uint8_t *)&w;
    size_t left = sizeof(w);
    while (left > 0) {
        int64_t n = stream->write(stream, p, (uint64_t)left);
        if (n <= 0) {
            return false;
        }
        p += (size_t)n;
        left -= (size_t)n;
    }
    return true;
}

static bool state_load(const clap_plugin_t *plugin, const clap_istream_t *stream) {
    lab_clap_instance_t *inst = (lab_clap_instance_t *)plugin->plugin_data;
    if (stream == NULL || stream->read == NULL) {
        return false;
    }
    lab_state_wire_t w;
    uint8_t *p = (uint8_t *)&w;
    size_t left = sizeof(w);
    while (left > 0) {
        int64_t n = stream->read(stream, p, (uint64_t)left);
        if (n <= 0) {
            return false;
        }
        p += (size_t)n;
        left -= (size_t)n;
    }
    if (memcmp(w.magic, "SCLP", 4) != 0) {
        return false;
    }
    inst->gain = w.gain;
    inst->sc_mix = w.sc_mix;
    inst->latency_frames = w.latency_frames;
    inst->sysex_tag = w.sysex_tag;
    return true;
}

static const clap_plugin_state_t k_ext_state = {
    state_save,
    state_load
};

static uint32_t audio_ports_count(const clap_plugin_t *plugin, bool is_input) {
    const lab_clap_instance_t *inst = (const lab_clap_instance_t *)plugin->plugin_data;
    if (inst->spatial16) {
        return 1u;
    }
    return is_input ? 2u : 1u;
}

static bool audio_ports_get(const clap_plugin_t *plugin, uint32_t index, bool is_input, clap_audio_port_info_t *info) {
    const lab_clap_instance_t *inst = (const lab_clap_instance_t *)plugin->plugin_data;
    if (info == NULL) {
        return false;
    }
    memset(info, 0, sizeof(*info));
    if (inst->spatial16) {
        if (index != 0) {
            return false;
        }
        info->id = is_input ? 0u : 1u;
        copy_str(info->name, CLAP_NAME_SIZE, is_input ? "Spatial In" : "Spatial Out");
        info->flags = CLAP_AUDIO_PORT_IS_MAIN | CLAP_AUDIO_PORT_SUPPORTS_64BITS | CLAP_AUDIO_PORT_PREFERS_64BITS
                      | CLAP_AUDIO_PORT_REQUIRES_COMMON_SAMPLE_SIZE;
        info->channel_count = 16u;
        info->port_type = "ambisonic";
        info->in_place_pair = CLAP_INVALID_ID;
        return true;
    }
    if (is_input) {
        if (index == 0) {
            info->id = 0u;
            copy_str(info->name, CLAP_NAME_SIZE, "Main In");
            info->flags = CLAP_AUDIO_PORT_IS_MAIN;
            info->channel_count = 2u;
            info->port_type = "stereo";
            info->in_place_pair = 0u;
            return true;
        }
        if (index == 1) {
            info->id = 1u;
            copy_str(info->name, CLAP_NAME_SIZE, "Sidechain In");
            info->flags = 0u;
            info->channel_count = 2u;
            info->port_type = "stereo";
            info->in_place_pair = CLAP_INVALID_ID;
            return true;
        }
        return false;
    }
    if (index == 0) {
        info->id = 0u;
        copy_str(info->name, CLAP_NAME_SIZE, "Main Out");
        info->flags = CLAP_AUDIO_PORT_IS_MAIN;
        info->channel_count = 2u;
        info->port_type = "stereo";
        info->in_place_pair = 0u;
        return true;
    }
    return false;
}

static const clap_plugin_audio_ports_t k_ext_audio_ports = {
    audio_ports_count,
    audio_ports_get
};

static uint32_t note_ports_count(const clap_plugin_t *plugin, bool is_input) {
    const lab_clap_instance_t *inst = (const lab_clap_instance_t *)plugin->plugin_data;
    if (inst->spatial16) {
        return 0u;
    }
    return is_input ? 1u : 0u;
}

static bool note_ports_get(const clap_plugin_t *plugin, uint32_t index, bool is_input, clap_note_port_info_t *info) {
    const lab_clap_instance_t *inst = (const lab_clap_instance_t *)plugin->plugin_data;
    if (inst->spatial16 || !is_input || index != 0 || info == NULL) {
        return false;
    }
    memset(info, 0, sizeof(*info));
    info->id = 0u;
    info->supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI | CLAP_NOTE_DIALECT_MIDI_MPE;
    info->preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
    copy_str(info->name, CLAP_NAME_SIZE, "Events");
    return true;
}

static const clap_plugin_note_ports_t k_ext_note_ports = {
    note_ports_count,
    note_ports_get
};

static uint32_t latency_get(const clap_plugin_t *plugin) {
    const lab_clap_instance_t *inst = (const lab_clap_instance_t *)plugin->plugin_data;
    return inst->spatial16 ? 0u : inst->latency_frames;
}

static const clap_plugin_latency_t k_ext_latency = { latency_get };

static uint32_t tail_get(const clap_plugin_t *plugin) {
    const lab_clap_instance_t *inst = (const lab_clap_instance_t *)plugin->plugin_data;
    return inst->spatial16 ? 0u : 16u;
}

static const clap_plugin_tail_t k_ext_tail = { tail_get };

/* --- Plugin lifecycle & process ------------------------------------------ */

static bool plugin_init(const clap_plugin_t *plugin) {
    (void)plugin;
    return true;
}

static void plugin_destroy(const clap_plugin_t *plugin) {
    if (plugin != NULL && plugin->plugin_data != NULL) {
        free(plugin->plugin_data);
    }
}

static bool plugin_activate(const clap_plugin_t *plugin, double sr, uint32_t min_f, uint32_t max_f) {
    (void)plugin;
    return sr > 0.0 && min_f >= 1u && max_f >= min_f;
}

static void plugin_deactivate(const clap_plugin_t *plugin) {
    (void)plugin;
}

static bool plugin_start_processing(const clap_plugin_t *plugin) {
    (void)plugin;
    return true;
}

static void plugin_stop_processing(const clap_plugin_t *plugin) {
    (void)plugin;
}

static void plugin_reset(const clap_plugin_t *plugin) {
    lab_clap_instance_t *inst = (lab_clap_instance_t *)plugin->plugin_data;
    inst->note_vel = 0.0;
    inst->expr_brightness = 0.0;
    inst->expr_pressure = 0.0;
    inst->expr_tuning = 0.0;
}

static clap_process_status plugin_process(const clap_plugin_t *plugin, const clap_process_t *proc) {
    lab_clap_instance_t *inst = (lab_clap_instance_t *)plugin->plugin_data;
    if (proc == NULL || proc->audio_outputs_count == 0 || proc->audio_outputs == NULL) {
        return CLAP_PROCESS_ERROR;
    }
    const uint32_t frames = proc->frames_count;
    const uint32_t ev_count = (proc->in_events && proc->in_events->size) ? proc->in_events->size(proc->in_events) : 0u;
    uint32_t ev_idx = 0u;

    if (inst->spatial16) {
        if (proc->audio_inputs_count < 1 || proc->audio_inputs == NULL) {
            return CLAP_PROCESS_ERROR;
        }
        const clap_audio_buffer_t *in_buf = &proc->audio_inputs[0];
        clap_audio_buffer_t *out_buf = &proc->audio_outputs[0];
        if (in_buf->data64 == NULL || out_buf->data64 == NULL || out_buf->channel_count < 16u) {
            return CLAP_PROCESS_ERROR;
        }
        for (uint32_t f = 0; f < frames; ++f) {
            while (ev_idx < ev_count) {
                const clap_event_header_t *hdr = proc->in_events->get(proc->in_events, ev_idx);
                if (hdr != NULL && hdr->time > f) {
                    break;
                }
                apply_input_event(inst, hdr);
                ++ev_idx;
            }
            for (uint32_t c = 0; c < 16u; ++c) {
                const double x = (c < in_buf->channel_count) ? in_buf->data64[c][f] : 0.0;
                const double scale = inst->gain * ((double)(c + 1u) / 16.0);
                out_buf->data64[c][f] = x * scale;
            }
        }
        return CLAP_PROCESS_CONTINUE;
    }

    const clap_audio_buffer_t *main_in = (proc->audio_inputs_count >= 1) ? &proc->audio_inputs[0] : NULL;
    const clap_audio_buffer_t *aux_in = (proc->audio_inputs_count >= 2) ? &proc->audio_inputs[1] : NULL;
    clap_audio_buffer_t *main_out = &proc->audio_outputs[0];
    if (main_out->data32 == NULL) {
        return CLAP_PROCESS_ERROR;
    }

    for (uint32_t f = 0; f < frames; ++f) {
        while (ev_idx < ev_count) {
            const clap_event_header_t *hdr = proc->in_events->get(proc->in_events, ev_idx);
            if (hdr != NULL && hdr->time > f) {
                break;
            }
            apply_input_event(inst, hdr);
            ++ev_idx;
        }
        const double expr_offset = inst->expr_brightness
                                   + (inst->expr_pressure * 0.5)
                                   + (inst->expr_tuning / 120.0)
                                   + ((double)inst->sysex_tag / 100.0);
        for (uint32_t c = 0; c < main_out->channel_count; ++c) {
            double x = 0.0;
            if (main_in != NULL && main_in->data32 != NULL && c < main_in->channel_count) {
                x = (double)main_in->data32[c][f];
            }
            double sc = 0.0;
            if (aux_in != NULL && aux_in->data32 != NULL && c < aux_in->channel_count) {
                sc = (double)aux_in->data32[c][f];
            }
            main_out->data32[c][f] = (float)(x * inst->gain + sc * inst->sc_mix + expr_offset);
        }
    }
    while (ev_idx < ev_count) {
        apply_input_event(inst, proc->in_events->get(proc->in_events, ev_idx));
        ++ev_idx;
    }
    return CLAP_PROCESS_CONTINUE;
}

static const void *plugin_get_extension(const clap_plugin_t *plugin, const char *id) {
    (void)plugin;
    if (id == NULL) {
        return NULL;
    }
    if (strcmp(id, "clap.params") == 0) {
        return &k_ext_params;
    }
    if (strcmp(id, "clap.state") == 0) {
        return &k_ext_state;
    }
    if (strcmp(id, "clap.audio-ports") == 0) {
        return &k_ext_audio_ports;
    }
    if (strcmp(id, "clap.note-ports") == 0) {
        return &k_ext_note_ports;
    }
    if (strcmp(id, "clap.latency") == 0) {
        return &k_ext_latency;
    }
    if (strcmp(id, "clap.tail") == 0) {
        return &k_ext_tail;
    }
    return NULL;
}

static void plugin_on_main_thread(const clap_plugin_t *plugin) {
    (void)plugin;
}

/* --- Factory & Entry ----------------------------------------------------- */

static uint32_t factory_get_plugin_count(const clap_plugin_factory_t *factory) {
    (void)factory;
    return 2u;
}

static const clap_plugin_descriptor_t *factory_get_plugin_descriptor(const clap_plugin_factory_t *factory, uint32_t idx) {
    (void)factory;
    if (idx == 0u) {
        return &k_gain_desc;
    }
    if (idx == 1u) {
        return &k_spatial_desc;
    }
    return NULL;
}

static const clap_plugin_t *factory_create_plugin(
    const clap_plugin_factory_t *factory,
    const clap_host_t *host,
    const char *plugin_id)
{
    (void)factory;
    if (host == NULL || plugin_id == NULL) {
        return NULL;
    }
    bool spatial = false;
    const clap_plugin_descriptor_t *desc = NULL;
    if (strcmp(plugin_id, k_gain_desc.id) == 0) {
        desc = &k_gain_desc;
    } else if (strcmp(plugin_id, k_spatial_desc.id) == 0) {
        desc = &k_spatial_desc;
        spatial = true;
    } else {
        return NULL;
    }
    lab_clap_instance_t *inst = (lab_clap_instance_t *)calloc(1, sizeof(lab_clap_instance_t));
    if (inst == NULL) {
        return NULL;
    }
    inst->host = host;
    inst->spatial16 = spatial;
    inst->gain = 1.0;
    inst->sc_mix = 0.0;
    inst->latency_frames = spatial ? 0u : 8u;
    inst->plugin.desc = desc;
    inst->plugin.plugin_data = inst;
    inst->plugin.init = plugin_init;
    inst->plugin.destroy = plugin_destroy;
    inst->plugin.activate = plugin_activate;
    inst->plugin.deactivate = plugin_deactivate;
    inst->plugin.start_processing = plugin_start_processing;
    inst->plugin.stop_processing = plugin_stop_processing;
    inst->plugin.reset = plugin_reset;
    inst->plugin.process = plugin_process;
    inst->plugin.get_extension = plugin_get_extension;
    inst->plugin.on_main_thread = plugin_on_main_thread;
    return &inst->plugin;
}

static const clap_plugin_factory_t k_factory = {
    factory_get_plugin_count,
    factory_get_plugin_descriptor,
    factory_create_plugin
};

static bool entry_init(const char *plugin_path) {
    return plugin_path != NULL && plugin_path[0] != '\0';
}

static void entry_deinit(void) {}

static const void *entry_get_factory(const char *factory_id) {
    if (factory_id != NULL && strcmp(factory_id, "clap.plugin-factory") == 0) {
        return &k_factory;
    }
    return NULL;
}

LAB_CLAP_EXPORT const clap_plugin_entry_t clap_entry = {
    { 1, 2, 2 },
    entry_init,
    entry_deinit,
    entry_get_factory
};
