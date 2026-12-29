// The VST3 host shim (summoner_vst3_shim.h): glue between summoner-sys and the pinned SDK. Every exported function catches
// every exception (SUMMONER_VST3_THREW); nothing here computes audio, chooses policy or transforms state bytes.
#include "summoner_vst3_shim.h"
#include "module.h"
#include "pluginterfaces/gui/iplugview.h"

#include "pluginterfaces/base/ibstream.h"
#include "pluginterfaces/base/ipluginbase.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivstcomponent.h"
#include "pluginterfaces/vst/ivsteditcontroller.h"
#include "pluginterfaces/vst/ivstevents.h"
#include "pluginterfaces/vst/ivstmessage.h"
#include "pluginterfaces/vst/ivstmidicontrollers.h"
#include "pluginterfaces/vst/ivstparameterchanges.h"
#include "pluginterfaces/vst/ivstprocesscontext.h"
#include "pluginterfaces/vst/ivstunits.h"
#include "public.sdk/source/common/memorystream.h"
#include "public.sdk/source/vst/hosting/eventlist.h"
#include "public.sdk/source/vst/hosting/hostclasses.h"

#include "fill_event.h"

#include <atomic>
#include <new>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

using namespace Steinberg;
using namespace Steinberg::Vst;


namespace {

void setErr(char* err, size_t cap, const std::string& msg) noexcept {
    if (err == nullptr || cap == 0)
        return;
    const size_t n = std::min(cap - 1, msg.size());
    std::memcpy(err, msg.data(), n);
    err[n] = 0;
}

void copyStr(char* dst, size_t cap, const char* src) noexcept {
    size_t i = 0;
    for (; src != nullptr && i + 1 < cap && src[i] != 0; ++i)
        dst[i] = src[i];
    dst[i] = 0;
}

// A String128 (at most 128 UTF-16 units, to its terminator) to UTF-8, as the host application expects a VST3 title
// (decoded from UTF-16, a surrogate pair one code point; a 64-character name request ignores its length; written as
// UTF-8). A lone surrogate is U+FFFD here (a declared divergence: it is not written as the invalid 3-byte form of its
// own value). Never cuts a character: one that does
// not fit `cap` (with the terminator) ends the copy; 128 units need at most 384 bytes.
void copyStr16(char* dst, size_t cap, const char16* src, size_t units) noexcept {
    size_t o = 0;
    auto put = [&](uint32_t c) {
        char b[4];
        size_t n = 0;
        if (c < 0x80) {
            b[n++] = char(c);
        } else if (c < 0x800) {
            b[n++] = char(0xC0 | (c >> 6));
            b[n++] = char(0x80 | (c & 0x3F));
        } else if (c < 0x10000) {
            b[n++] = char(0xE0 | (c >> 12));
            b[n++] = char(0x80 | ((c >> 6) & 0x3F));
            b[n++] = char(0x80 | (c & 0x3F));
        } else {
            b[n++] = char(0xF0 | (c >> 18));
            b[n++] = char(0x80 | ((c >> 12) & 0x3F));
            b[n++] = char(0x80 | ((c >> 6) & 0x3F));
            b[n++] = char(0x80 | (c & 0x3F));
        }
        if (o + n + 1 > cap)
            return false;
        std::memcpy(dst + o, b, n);
        o += n;
        return true;
    };
    for (size_t i = 0; src != nullptr && i < units && src[i] != 0; ++i) {
        uint32_t c = uint16_t(src[i]);
        if (c >= 0xD800 && c <= 0xDBFF && i + 1 < units && uint16_t(src[i + 1]) >= 0xDC00
            && uint16_t(src[i + 1]) <= 0xDFFF) {
            c = 0x10000 + ((c - 0xD800) << 10) + (uint16_t(src[i + 1]) - 0xDC00);
            ++i;
        } else if (c >= 0xD800 && c <= 0xDFFF) {
            c = 0xFFFD;
        }
        if (!put(c))
            break;
    }
    if (cap > 0)
        dst[o] = 0;
}

// Run `f`, mapping exceptions to SUMMONER_VST3_THREW.
template <typename F>
int guarded(F&& f) noexcept {
    try {
        return f();
    } catch (...) {
        return SUMMONER_VST3_THREW;
    }
}

#include "editor.h"



// The host's IComponentHandler. Restarts are recorded. An edit (performEdit, from the controller: its editor, or
// the plugin on its own) goes to the processor by value (IComponentHandler::performEdit): its value rounded to a
// float, into a fixed ring the chain thread drains before its next block (GUI -> audio by value only), the edit
// counted (the message thread's poll moves childGen), and the controller set to it when its own value differs. A full
// ring drops the edit and counts the drop. Producers are any thread but the chain thread's, serialized by a mutex
// the chain thread never takes; the one consumer (the chain thread) is lock-free.
class ComponentHandler final : public IComponentHandler {
public:
    static constexpr uint32_t kRing = 1024;
    struct Edit {
        ParamID id;
        double value;
    };
    std::atomic<int32> restart{0};
    IEditController* controller = nullptr;  // set with setComponentHandler, cleared before the controller goes
    Edit ring[kRing] = {};
    std::atomic<uint32_t> head{0};  // written by producers (under `push`)
    std::atomic<uint32_t> tail{0};  // written by the consumer
    std::atomic<uint32_t> floor{0};  // edits before it are void: a component state replaced them (`replaced`)
    std::mutex push;
    std::atomic<uint64_t> edits{0};
    std::atomic<uint64_t> dropped{0};

    // The plugin's own begin and end of an edit, counted: a hand is on a control between them.
    std::atomic<uint64_t> begun{0};
    std::atomic<uint64_t> ended{0};

    tresult PLUGIN_API beginEdit(ParamID) override {
        begun.fetch_add(1, std::memory_order_acq_rel);
        return kResultOk;
    }
    tresult PLUGIN_API performEdit(ParamID id, ParamValue v) override {
        const double value = double(float(v));
        {
            std::lock_guard<std::mutex> g(push);
            const uint32_t h = head.load(std::memory_order_relaxed);
            if (h - tail.load(std::memory_order_acquire) >= kRing) {
                dropped.fetch_add(1, std::memory_order_relaxed);
            } else {
                ring[h % kRing] = Edit{id, value};
                head.store(h + 1, std::memory_order_release);
            }
        }
        edits.fetch_add(1, std::memory_order_acq_rel);
        if (controller != nullptr && controller->getParamNormalized(id) != v)
            return controller->setParamNormalized(id, v);
        return kResultOk;
    }
    // The chain thread's pop: true and the oldest edit, or false when there is none. Never blocks.
    bool pop(Edit& out) {
        uint32_t t = tail.load(std::memory_order_relaxed);
        const uint32_t from = floor.load(std::memory_order_acquire);
        if (int32_t(from - t) > 0) {
            t = from;
            tail.store(t, std::memory_order_release);
        }
        if (t == head.load(std::memory_order_acquire))
            return false;
        out = ring[t % kRing];
        tail.store(t + 1, std::memory_order_release);
        return true;
    }
    // Whether an edit waits for the chain thread's next block. Any thread; at the instant it is asked.
    bool waiting() const {
        const uint32_t h = head.load(std::memory_order_acquire);
        return int32_t(h - tail.load(std::memory_order_acquire)) > 0 &&
               int32_t(h - floor.load(std::memory_order_acquire)) > 0;
    }
    // A component state replaced everything edited before `at` (a `head`, read before the state was set).
    void replaced(uint32_t at) { floor.store(at, std::memory_order_release); }
    tresult PLUGIN_API endEdit(ParamID) override {
        ended.fetch_add(1, std::memory_order_acq_rel);
        return kResultOk;
    }
    tresult PLUGIN_API restartComponent(int32 flags) override {
        restart.fetch_or(flags, std::memory_order_acq_rel);
        return kResultOk;
    }
    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IComponentHandler::iid) || FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = static_cast<IComponentHandler*>(this);
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return 1; }  // owned by the plugin record, outlives the plugin
    uint32 PLUGIN_API release() override { return 1; }
};

// The block's OUTPUT parameter changes, the plugin's own, fixed-capacity: queues sized at prepare, each
// keeping its first kPts points (later ones replace the last). After the block, each queue's last value goes into
// `OutRing` for the message thread, which hands it to the controller (summoner_vst3_plugin_flush_outputs): the plugin's
// outputParameterChanges reach its controller.
class OutQueue final : public IParamValueQueue {
public:
    static constexpr int32 kPts = 16;
    ParamID id = 0;
    int32 count = 0;
    struct Pt {
        int32 offset;
        ParamValue value;
    } pts[kPts] = {};
    ParamID PLUGIN_API getParameterId() override { return id; }
    int32 PLUGIN_API getPointCount() override { return count; }
    tresult PLUGIN_API getPoint(int32 index, int32& offset, ParamValue& value) override {
        if (index < 0 || index >= count)
            return kResultFalse;
        offset = pts[index].offset;
        value = pts[index].value;
        return kResultOk;
    }
    tresult PLUGIN_API addPoint(int32 offset, ParamValue value, int32& index) override {
        index = count < kPts ? count++ : kPts - 1;
        pts[index] = Pt{offset, value};
        return kResultOk;
    }
    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IParamValueQueue::iid) || FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = static_cast<IParamValueQueue*>(this);
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return 1; }
    uint32 PLUGIN_API release() override { return 1; }
};

class OutChanges final : public IParameterChanges {
public:
    // Placed at prepare in the caller's wired memory (rtLayout), never grown after.
    OutQueue* queues = nullptr;
    int32 cap = 0;
    int32 used = 0;
    void place(void* mem, int32 n) {
        queues = static_cast<OutQueue*>(mem);
        cap = n;
        for (int32 i = 0; i < n; ++i)
            new (&queues[i]) OutQueue{};
        used = 0;
    }
    int32 PLUGIN_API getParameterCount() override { return used; }
    IParamValueQueue* PLUGIN_API getParameterData(int32 index) override {
        return index >= 0 && index < used ? &queues[index] : nullptr;
    }
    IParamValueQueue* PLUGIN_API addParameterData(const ParamID& id, int32& index) override {
        for (int32 i = 0; i < used; ++i)
            if (queues[i].id == id) {
                index = i;
                return &queues[i];
            }
        if (used == cap)
            return nullptr;
        index = used;
        OutQueue& q = queues[used++];
        q.id = id;
        q.count = 0;
        return &q;
    }
    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IParameterChanges::iid) || FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = static_cast<IParameterChanges*>(this);
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return 1; }
    uint32 PLUGIN_API release() override { return 1; }
};

// The output changes' last values, chain thread -> message thread: single producer (the chain thread, after its
// block), single consumer (the message thread's flush), lock-free both sides. A full ring drops and counts.
struct OutRing {
    static constexpr uint32_t kRing = 1024;
    struct Value {
        ParamID id;
        double value;
    } ring[kRing] = {};
    std::atomic<uint32_t> head{0}, tail{0};
    std::atomic<uint64_t> dropped{0};
    void push(ParamID id, double v) {
        const uint32_t h = head.load(std::memory_order_relaxed);
        if (h - tail.load(std::memory_order_acquire) >= kRing) {
            dropped.fetch_add(1, std::memory_order_relaxed);
            return;
        }
        ring[h % kRing] = Value{id, v};
        head.store(h + 1, std::memory_order_release);
    }
    bool pop(Value& out) {
        const uint32_t t = tail.load(std::memory_order_relaxed);
        if (t == head.load(std::memory_order_acquire))
            return false;
        out = ring[t % kRing];
        tail.store(t + 1, std::memory_order_release);
        return true;
    }
};

// The block's parameter changes, fixed-capacity (the SDK's host ParameterChanges grows a queue past 5 points, an
// allocation on the audio thread): one pool of points and one table of queues, both sized at prepare. The host passes
// the block's points sorted by id, stably, so each queue is a contiguous run of the pool.
class Queue final : public IParamValueQueue {
public:
    ParamID id = 0;
    const summoner_vst3_point* first = nullptr;
    int32 count = 0;
    ParamID PLUGIN_API getParameterId() override { return id; }
    int32 PLUGIN_API getPointCount() override { return count; }
    tresult PLUGIN_API getPoint(int32 index, int32& offset, ParamValue& value) override {
        if (index < 0 || index >= count)
            return kResultFalse;
        offset = first[index].offset;
        value = first[index].value;
        return kResultOk;
    }
    tresult PLUGIN_API addPoint(int32, ParamValue, int32&) override { return kResultFalse; }  // input only
    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IParamValueQueue::iid) || FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = static_cast<IParamValueQueue*>(this);
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return 1; }  // owned by the plugin record
    uint32 PLUGIN_API release() override { return 1; }
};

class Changes final : public IParameterChanges {
public:
    // Placed at prepare in the caller's wired memory (rtLayout), never grown after.
    Queue* queues = nullptr;
    int32 cap = 0;
    int32 used = 0;
    void place(void* mem, int32 n) {
        queues = static_cast<Queue*>(mem);
        cap = n;
        for (int32 i = 0; i < n; ++i)
            new (&queues[i]) Queue{};
        used = 0;
    }
    // Points sorted by id (stable): one queue per run. Returns false if a run would not fit (the caps are the host's).
    bool fill(const summoner_vst3_point* points, int32 n) {
        used = 0;
        for (int32 i = 0; i < n;) {
            int32 j = i + 1;
            while (j < n && points[j].id == points[i].id)
                ++j;
            if (used == cap)
                return false;
            Queue& q = queues[used++];
            q.id = points[i].id;
            q.first = points + i;
            q.count = j - i;
            i = j;
        }
        return true;
    }
    int32 PLUGIN_API getParameterCount() override { return used; }
    IParamValueQueue* PLUGIN_API getParameterData(int32 index) override {
        return index >= 0 && index < used ? &queues[index] : nullptr;
    }
    IParamValueQueue* PLUGIN_API addParameterData(const ParamID&, int32&) override { return nullptr; }  // input only
    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IParameterChanges::iid) || FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = static_cast<IParameterChanges*>(this);
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return 1; }
    uint32 PLUGIN_API release() override { return 1; }
};

}  // namespace

// The host context every plugin is initialized with: ONE for the process. The SDK's HostApplication is a singleton
// by design (its addRef and release both return 1, hostclasses.cpp): one per module, released through an IPtr, was
// never freed, a leak of 848 bytes per module open (`leaks` on a churned child showed one root per VST3 load).
// Function-local static: built once, thread-safely, never destroyed (plugins may still hold it at exit).
static HostApplication* sharedHost() {
    static HostApplication* const host = new HostApplication();
    return host;
}

struct summoner_vst3_module {
    Vst3Module module;
    IPtr<IPluginFactory> factory;
    HostApplication* host = sharedHost();
};

// The block's events, a fixed-capacity IEventList over memory placed at prepare (the SDK's EventList allocates its
// own array), never grown after.
class FixedEvents final : public IEventList {
public:
    Event* ev = nullptr;
    int32 cap = 0;
    int32 count = 0;
    void place(void* mem, int32 n) {
        ev = static_cast<Event*>(mem);
        cap = n;
        count = 0;
    }
    void clear() { count = 0; }
    int32 PLUGIN_API getEventCount() override { return count; }
    tresult PLUGIN_API getEvent(int32 index, Event& e) override {
        if (index < 0 || index >= count)
            return kResultFalse;
        e = ev[index];
        return kResultOk;
    }
    tresult PLUGIN_API addEvent(Event& e) override {
        if (count >= cap)
            return kResultFalse;
        ev[count++] = e;
        return kResultOk;
    }
    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IEventList::iid) || FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = static_cast<IEventList*>(this);
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return 1; }  // owned by the plugin record
    uint32 PLUGIN_API release() override { return 1; }
};

// Where prepare places the process call's state in the caller's memory: each part aligned to its type.
struct RtLayout {
    size_t queues, outQueues, events, ring, ptrs64, samples64, total;
};

static size_t alignUp(size_t x, size_t a) {
    return (x + a - 1) / a * a;
}

static RtLayout rtLayout(int32 points, int32 notes, int32 maxFrames, int32 f64Channels) {
    RtLayout l{};
    size_t at = 0;
    l.queues = alignUp(at, alignof(Queue));
    at = l.queues + sizeof(Queue) * size_t(points);
    l.outQueues = alignUp(at, alignof(OutQueue));
    at = l.outQueues + sizeof(OutQueue) * size_t(points);
    l.events = alignUp(at, alignof(Event));
    at = l.events + sizeof(Event) * size_t(notes);
    l.ring = alignUp(at, alignof(OutRing));
    at = l.ring + sizeof(OutRing);
    if (f64Channels > 0 && maxFrames > 0) {
        l.ptrs64 = alignUp(at, alignof(double*));
        at = l.ptrs64 + sizeof(double*) * size_t(f64Channels);
        l.samples64 = alignUp(at, alignof(double));
        at = l.samples64 + sizeof(double) * size_t(f64Channels) * size_t(maxFrames);
    } else {
        l.ptrs64 = at;
        l.samples64 = at;
    }
    l.total = at;
    return l;
}

struct summoner_vst3_plugin {
    summoner_vst3_module* module = nullptr;
    IPtr<IComponent> component;
    IPtr<IAudioProcessor> processor;
    IPtr<IEditController> controller;
    bool separateController = false;
    // The two connection points, connected to each other directly (no ConnectionProxy: it needs the SDK's
    // Objective-C++ thread checker, and the host already keeps every call on its message thread).
    IPtr<IConnectionPoint> componentCP, controllerCP;
    ComponentHandler handler;
    Vst3Editor editor;
    // The process call's queues, events and output ring live in the wired memory
    // the Rust side hands to prepare (a LockedRegion it owns for as long as this record); the record holds the views.
    Changes changes;
    OutChanges outChanges;
    OutRing* outRing = nullptr;
    FixedEvents events;
    ProcessContext context{};
    double rate = 48000.0;
    int32_t maxFrames = 0;
    // kOffline for a render set's slot (set by prepare), kRealtime for every live one. Kept for
    // reactivate and every process call.
    int32_t processMode = kRealtime;
    int32_t sampleSize = kSample32;
    int32_t numInChannels = 0;
    int32_t numAuxInChannels = 0;
    int32_t numOutChannels = 0;
    double** in64 = nullptr;
    double** auxIn64 = nullptr;
    double** out64 = nullptr;
    bool active = false;
};

extern "C" {

int summoner_vst3_module_open(const char* abs_path, summoner_vst3_module** out, char* err, size_t cap) noexcept {
    return guarded([&] {
        *out = nullptr;
        // An absolute path of this OS: unix's starts with '/'; Windows' with a drive (`C:\`), which the module loader
        // checks again in full.
#if defined(_WIN32)
        const bool absolute = abs_path != nullptr &&
                              ((abs_path[0] >= 'A' && abs_path[0] <= 'Z') || (abs_path[0] >= 'a' && abs_path[0] <= 'z')) &&
                              abs_path[1] == ':' && abs_path[2] == '\\';
#else
        const bool absolute = abs_path != nullptr && abs_path[0] == '/';
#endif
        if (!absolute) {
            setErr(err, cap, "not an absolute path");
            return SUMMONER_VST3_REFUSED;
        }
        auto m = std::make_unique<summoner_vst3_module>();
        std::string why;
        if (auto* factory = m->module.open(abs_path, why)) {
            m->factory = owned(factory);
        } else {
            setErr(err, cap, why);
            return SUMMONER_VST3_FAILED;
        }
        *out = m.release();
        return SUMMONER_VST3_OK;
    });
}

void summoner_vst3_module_close(summoner_vst3_module* m) noexcept {
    if (m == nullptr)
        return;
    try {
        m->factory = nullptr;
        m->module.close();
    } catch (...) {
    }
    delete m;
}

int32_t summoner_vst3_class_count(const summoner_vst3_module* m) noexcept {
    try {
        return m != nullptr && m->factory ? m->factory->countClasses() : 0;
    } catch (...) {
        return 0;
    }
}

int summoner_vst3_class_get(const summoner_vst3_module* m, int32_t index, summoner_vst3_class* out) noexcept {
    return guarded([&] {
        std::memset(out, 0, sizeof(*out));
        PClassInfo info{};
        if (m->factory->getClassInfo(index, &info) != kResultOk)
            return SUMMONER_VST3_FAILED;
        std::memcpy(out->cid, info.cid, 16);
        out->cardinality = info.cardinality;
        copyStr(out->category, sizeof(out->category), info.category);
        copyStr(out->name, sizeof(out->name), info.name);
        FUnknownPtr<IPluginFactory2> f2(m->factory);
        PClassInfo2 i2{};
        if (f2 && f2->getClassInfo2(index, &i2) == kResultOk) {
            out->class_flags = i2.classFlags;
            copyStr(out->vendor, sizeof(out->vendor), i2.vendor);
            copyStr(out->version, sizeof(out->version), i2.version);
            copyStr(out->sdk_version, sizeof(out->sdk_version), i2.sdkVersion);
            copyStr(out->sub_categories, sizeof(out->sub_categories), i2.subCategories);
        }
        return SUMMONER_VST3_OK;
    });
}

int summoner_vst3_factory_vendor(const summoner_vst3_module* m, char* out, size_t cap) noexcept {
    return guarded([&] {
        if (cap > 0)
            out[0] = 0;
        PFactoryInfo info{};
        if (m->factory->getFactoryInfo(&info) != kResultOk)
            return SUMMONER_VST3_FAILED;
        copyStr(out, cap, info.vendor);
        return SUMMONER_VST3_OK;
    });
}

// --- The default channel count -----------------------------------------------
#include "default_channels.h"

int32_t summoner_vst3_plugin_default_channels(const summoner_vst3_plugin* p, int32_t dir) SUMMONER_NOEXCEPT
{
    // Null record or component: 0, and nothing is called.
    if (p == nullptr || p->component == nullptr)
        return 0;

    // Not run through `guarded`: an exception here must give 0, not SUMMONER_VST3_THREW.
    try {
        const Steinberg::Vst::BusDirection direction =
            dir == 0 ? Steinberg::Vst::kInput : Steinberg::Vst::kOutput;
        return clamp_channel_total(sum_default_active_audio(p->component, direction));
    } catch (...) {
        return 0;
    }
}

int summoner_vst3_plugin_create(summoner_vst3_module* m, const uint8_t cid[16], summoner_vst3_plugin** out, char* err,
                           size_t cap) noexcept {
    return guarded([&] {
        *out = nullptr;
        auto p = std::make_unique<summoner_vst3_plugin>();
        p->module = m;
        TUID id;
        std::memcpy(id, cid, 16);
        IComponent* c = nullptr;
        if (m->factory->createInstance(id, IComponent::iid, reinterpret_cast<void**>(&c)) != kResultOk || !c) {
            setErr(err, cap, "createInstance (IComponent) failed");
            return SUMMONER_VST3_FAILED;
        }
        p->component = owned(c);
        if (p->component->initialize(static_cast<IHostApplication*>(m->host)) != kResultOk) {
            setErr(err, cap, "IComponent::initialize failed");
            return SUMMONER_VST3_FAILED;
        }
        p->processor = FUnknownPtr<IAudioProcessor>(p->component);
        if (!p->processor) {
            p->component->terminate();
            setErr(err, cap, "not an IAudioProcessor");
            return SUMMONER_VST3_FAILED;
        }
        TUID ccid;
        if (p->component->getControllerClassId(ccid) == kResultOk && FUID::fromTUID(ccid).isValid()) {
            IEditController* ec = nullptr;
            if (m->factory->createInstance(ccid, IEditController::iid, reinterpret_cast<void**>(&ec)) == kResultOk
                && ec) {
                p->controller = owned(ec);
                p->separateController = true;
                if (p->controller->initialize(static_cast<IHostApplication*>(m->host)) != kResultOk) {
                    p->controller = nullptr;
                    p->separateController = false;
                }
            }
        }
        if (!p->controller)
            p->controller = FUnknownPtr<IEditController>(p->component);  // a single-component plugin
        if (p->controller) {
            p->handler.controller = p->controller.get();
            p->controller->setComponentHandler(&p->handler);
            if (p->separateController) {
                FUnknownPtr<IConnectionPoint> a(p->component), b(p->controller);
                if (a && b) {
                    p->componentCP = a;
                    p->controllerCP = b;
                    a->connect(b);
                    b->connect(a);
                }
            }
            // Sync the controller to the component's (default) state, as the SDK's PlugProvider does.
            MemoryStream s;
            if (p->component->getState(&s) == kResultOk) {
                s.seek(0, IBStream::kIBSeekSet, nullptr);
                p->controller->setComponentState(&s);
            }
        }
        *out = p.release();
        return SUMMONER_VST3_OK;
    });
}

void summoner_vst3_plugin_destroy(summoner_vst3_plugin* p) noexcept {
    if (p == nullptr)
        return;
    try {
        if (p->active) {
            p->processor->setProcessing(false);
            p->component->setActive(false);
        }
        if (p->componentCP && p->controllerCP) {
            p->componentCP->disconnect(p->controllerCP);
            p->controllerCP->disconnect(p->componentCP);
        }
        p->componentCP = nullptr;
        p->controllerCP = nullptr;
        if (p->controller) {
            p->controller->setComponentHandler(nullptr);
            p->handler.controller = nullptr;
            if (p->separateController)
                p->controller->terminate();
        }
        p->controller = nullptr;
        p->processor = nullptr;
        if (p->component)
            p->component->terminate();
        p->component = nullptr;
    } catch (...) {
    }
    delete p;
}

static SpeakerArrangement speakerArrFor(int32_t n) noexcept {
    switch (n) {
        case 0: return SpeakerArr::kEmpty;
        case 1: return SpeakerArr::kMono;
        case 2: return SpeakerArr::kStereo;
        case 3: return SpeakerArr::k30Cine;
        case 4: return SpeakerArr::k40Cine;
        case 5: return SpeakerArr::k50;
        case 6: return SpeakerArr::k51;
        case 7: return SpeakerArr::k70Cine;
        case 8: return SpeakerArr::k71Cine;
        case 12: return SpeakerArr::k71_4;
        case 16: return SpeakerArr::kAmbi3rdOrderACN;
        default:
            if (n > 0 && n < 64)
                return (SpeakerArrangement(1) << n) - 1;
            return SpeakerArr::kEmpty;
    }
}

static int32_t preferredSampleSize(IAudioProcessor* proc) noexcept {
    if (proc == nullptr)
        return -1;
    if (proc->canProcessSampleSize(kSample32) == kResultTrue)
        return kSample32;
    if (proc->canProcessSampleSize(kSample64) == kResultTrue)
        return kSample64;
    return -1;
}

int summoner_vst3_plugin_buses_aux(summoner_vst3_plugin* p, int32_t in_ch, int32_t aux_in_ch, int32_t out_ch,
                              int32_t* got_in, int32_t* got_aux_in, int32_t* got_out,
                              int32_t* has_events) noexcept {
    return guarded([&] {
        const int32 nIn = p->component->getBusCount(kAudio, kInput);
        const int32 nOut = p->component->getBusCount(kAudio, kOutput);
        SpeakerArrangement ins[2] = {speakerArrFor(in_ch), speakerArrFor(aux_in_ch)};
        SpeakerArrangement outs[1] = {speakerArrFor(out_ch)};
        const int32 wantIns = (aux_in_ch > 0 && nIn >= 2) ? 2 : (nIn > 0 ? 1 : 0);
        if (wantIns == 2) {
            if (p->processor->setBusArrangements(ins, 2, outs, nOut > 0 ? 1 : 0) != kResultTrue)
                p->processor->setBusArrangements(ins, 1, outs, nOut > 0 ? 1 : 0);
        } else {
            p->processor->setBusArrangements(ins, wantIns, outs, nOut > 0 ? 1 : 0);
        }
        auto channels = [&](BusDirection d, int32 idx) -> int32_t {
            if (p->component->getBusCount(kAudio, d) <= idx)
                return 0;
            SpeakerArrangement a = 0;
            p->processor->getBusArrangement(d, idx, a);
            p->component->activateBus(kAudio, d, idx, true);
            return SpeakerArr::getChannelCount(a);
        };
        *got_in = channels(kInput, 0);
        if (aux_in_ch > 0 && nIn >= 2) {
            *got_aux_in = channels(kInput, 1);
        } else {
            if (nIn >= 2)
                p->component->activateBus(kAudio, kInput, 1, false);
            *got_aux_in = 0;
        }
        *got_out = channels(kOutput, 0);
        p->numInChannels = *got_in;
        p->numAuxInChannels = *got_aux_in;
        p->numOutChannels = *got_out;
        *has_events = p->component->getBusCount(kEvent, kInput) > 0 ? 1 : 0;
        if (*has_events)
            p->component->activateBus(kEvent, kInput, 0, true);
        return SUMMONER_VST3_OK;
    });
}

int summoner_vst3_plugin_buses(summoner_vst3_plugin* p, int32_t in_ch, int32_t out_ch, int32_t* got_in, int32_t* got_out,
                          int32_t* has_events) noexcept {
    int32_t got_aux = 0;
    return summoner_vst3_plugin_buses_aux(p, in_ch, 0, out_ch, got_in, &got_aux, got_out, has_events);
}

int32_t summoner_vst3_plugin_sample_size(summoner_vst3_plugin* p) noexcept {
    try {
        if (p == nullptr || !p->processor)
            return -1;
        return preferredSampleSize(p->processor);
    } catch (...) {
        return -1;
    }
}

int32_t summoner_vst3_shim_abi(void) noexcept {
    return SUMMONER_VST3_SHIM_ABI;
}

size_t summoner_vst3_rt_bytes(int32_t max_points, int32_t max_events, int32_t max_frames, int32_t f64_channels) noexcept {
    return rtLayout(std::max(max_points, 1), std::max(max_events, 1), std::max(max_frames, 0),
                    std::max(f64_channels, 0))
        .total;
}

int summoner_vst3_plugin_prepare(summoner_vst3_plugin* p, double rate, int32_t max_frames, int32_t max_points,
                            int32_t max_events, int32_t offline, void* rt, size_t rt_len) noexcept {
    return guarded([&] {
        const int32_t sampleSize = preferredSampleSize(p->processor);
        if (sampleSize < 0)
            return SUMMONER_VST3_FAILED;
        const int32_t nIn = std::max<int32_t>(p->numInChannels, 0);
        const int32_t nAux = std::max<int32_t>(p->numAuxInChannels, 0);
        const int32_t nOut = std::max<int32_t>(p->numOutChannels, 0);
        const int32_t f64Ch = sampleSize == kSample64 ? (nIn + nAux + nOut) : 0;
        const RtLayout lay = rtLayout(std::max(max_points, 1), std::max(max_events, 1), std::max(max_frames, 1), f64Ch);
        if (rt == nullptr || rt_len < lay.total)
            return SUMMONER_VST3_REFUSED;  // nothing placed: the record still points at its previous memory
        if (p->active) {
            p->processor->setProcessing(false);
            p->component->setActive(false);
            p->active = false;
        }
        // The output values still in the old ring reach the controller before the ring moves (main thread).
        if (p->outRing != nullptr) {
            OutRing::Value v{};
            while (p->outRing->pop(v))
                if (p->controller)
                    p->controller->setParamNormalized(v.id, v.value);
        }
        auto* base = static_cast<uint8_t*>(rt);
        p->changes.place(base + lay.queues, std::max(max_points, 1));
        p->outChanges.place(base + lay.outQueues, std::max(max_points, 1));
        p->events.place(base + lay.events, std::max(max_events, 1));
        p->outRing = new (base + lay.ring) OutRing{};
        p->in64 = nullptr;
        p->auxIn64 = nullptr;
        p->out64 = nullptr;
        if (f64Ch > 0 && max_frames > 0) {
            auto** ptrs = reinterpret_cast<double**>(base + lay.ptrs64);
            auto* samples = reinterpret_cast<double*>(base + lay.samples64);
            for (int32_t c = 0; c < f64Ch; ++c)
                ptrs[c] = samples + size_t(c) * size_t(max_frames);
            p->in64 = nIn > 0 ? ptrs : nullptr;
            p->auxIn64 = nAux > 0 ? (ptrs + nIn) : nullptr;
            p->out64 = nOut > 0 ? (ptrs + nIn + nAux) : nullptr;
        }
        const int32_t mode = offline ? kOffline : kRealtime;
        ProcessSetup setup{mode, sampleSize, max_frames, rate};
        if (p->processor->setupProcessing(setup) != kResultOk)
            return SUMMONER_VST3_FAILED;
        p->rate = rate;
        p->maxFrames = max_frames;
        p->processMode = mode;
        p->sampleSize = sampleSize;
        if (p->component->setActive(true) != kResultOk)
            return SUMMONER_VST3_FAILED;
        p->active = true;
        p->processor->setProcessing(true);  // kNotImplemented is allowed
        return SUMMONER_VST3_OK;
    });
}

// --- The load-time processing setup ------------------------------------------
int summoner_vst3_plugin_setup_only(summoner_vst3_plugin* p, double rate, int32_t max_frames) SUMMONER_NOEXCEPT
{
    return guarded([&]() -> int {
        if (p->active)
            return SUMMONER_VST3_FAILED;

        const int32_t sampleSize = preferredSampleSize(p->processor);
        if (sampleSize < 0)
            return SUMMONER_VST3_FAILED;

        Steinberg::Vst::ProcessSetup setup {};
        setup.processMode        = Steinberg::Vst::kRealtime;
        setup.symbolicSampleSize = sampleSize;
        setup.maxSamplesPerBlock = max_frames;
        setup.sampleRate         = rate;

        const Steinberg::tresult r = p->processor->setupProcessing(setup);
        return r == Steinberg::kResultOk ? SUMMONER_VST3_OK : SUMMONER_VST3_FAILED;
    });
}

int summoner_vst3_plugin_release(summoner_vst3_plugin* p) noexcept {
    return guarded([&] {
        if (p->active) {
            p->processor->setProcessing(false);
            p->component->setActive(false);
            p->active = false;
        }
        return SUMMONER_VST3_OK;
    });
}

int summoner_vst3_plugin_reactivate(summoner_vst3_plugin* p) noexcept {
    return guarded([&] {
        if (p->maxFrames <= 0)
            return SUMMONER_VST3_FAILED;
        if (p->active) {
            p->processor->setProcessing(false);
            p->component->setActive(false);
            p->active = false;
        }
        ProcessSetup setup{p->processMode, p->sampleSize, p->maxFrames, p->rate};
        if (p->processor->setupProcessing(setup) != kResultOk || p->component->setActive(true) != kResultOk)
            return SUMMONER_VST3_FAILED;
        p->active = true;
        p->processor->setProcessing(true);
        return SUMMONER_VST3_OK;
    });
}

int summoner_vst3_plugin_process(summoner_vst3_plugin* p, const summoner_vst3_block* b) noexcept {
    return guarded([&] {
        if (b->frames < 0 || b->frames > p->maxFrames)
            return SUMMONER_VST3_FAILED;
        if (!p->changes.fill(b->points, b->num_points))
            return SUMMONER_VST3_FAILED;
        p->events.clear();
        // Merge notes, per-note expressions, and SysEx in ascending sampleOffset order (notes before expressions at
        // equal sampleOffset, as VST3 requires NoteOn before NoteExpressionValueEvent).
        int32_t ni = 0, ei = 0, si = 0;
        while (ni < b->num_notes || ei < b->num_exprs || si < b->num_sysex) {
            const int32_t no = ni < b->num_notes ? b->notes[ni].offset : INT32_MAX;
            const int32_t eo = ei < b->num_exprs ? b->exprs[ei].offset : INT32_MAX;
            const int32_t so = si < b->num_sysex ? b->sysex[si].offset : INT32_MAX;
            Event e{};
            if (ni < b->num_notes && no <= eo && no <= so) {
                fill_event(b->notes[ni++], e);
            } else if (ei < b->num_exprs && eo <= so) {
                fill_note_expr(b->exprs[ei++], e);
            } else {
                fill_sysex(b->sysex[si++], e);
            }
            p->events.addEvent(e);
        }
        const auto& t = *b->transport;
        ProcessContext& c = p->context;
        c = ProcessContext{};
        c.sampleRate = p->rate;
        c.projectTimeSamples = t.project_samples;
        c.projectTimeMusic = t.ppq;
        c.state = ProcessContext::kProjectTimeMusicValid;
        if (t.playing) c.state |= ProcessContext::kPlaying;
        if (t.cycle_active) c.state |= ProcessContext::kCycleActive;
        if (t.recording) c.state |= ProcessContext::kRecording;
        if (t.tempo_valid) { c.state |= ProcessContext::kTempoValid; c.tempo = t.tempo; }
        if (t.time_sig_valid) {
            c.state |= ProcessContext::kTimeSigValid;
            c.timeSigNumerator = t.time_sig_num;
            c.timeSigDenominator = t.time_sig_den;
        }
        if (t.bar_valid) { c.state |= ProcessContext::kBarPositionValid; c.barPositionMusic = t.bar_ppq; }
        if (t.cycle_valid) {
            c.state |= ProcessContext::kCycleValid;
            c.cycleStartMusic = t.cycle_start_ppq;
            c.cycleEndMusic = t.cycle_end_ppq;
        }
        if (t.system_time_valid) { c.state |= ProcessContext::kSystemTimeValid; c.systemTime = t.system_time_ns; }

        const int32_t frames = b->frames;
        AudioBusBuffers ins[2] = {};
        AudioBusBuffers out = {};
        const bool hasMainIn = b->num_inputs > 0;
        const bool hasAuxIn = b->num_aux_inputs > 0 && p->numAuxInChannels > 0;
        const int32_t numInputBuses = hasAuxIn ? 2 : (hasMainIn ? 1 : 0);

        if (p->sampleSize == kSample64) {
            for (int32_t ch = 0; ch < p->numInChannels; ++ch) {
                double* dst = p->in64[ch];
                if (ch < b->num_inputs && b->inputs != nullptr && b->inputs[ch] != nullptr) {
                    const float* src = b->inputs[ch];
                    for (int32_t f = 0; f < frames; ++f)
                        dst[f] = double(src[f]);
                } else {
                    std::memset(dst, 0, size_t(frames) * sizeof(double));
                }
            }
            for (int32_t ch = 0; ch < p->numAuxInChannels; ++ch) {
                double* dst = p->auxIn64[ch];
                if (ch < b->num_aux_inputs && b->aux_inputs != nullptr && b->aux_inputs[ch] != nullptr) {
                    const float* src = b->aux_inputs[ch];
                    for (int32_t f = 0; f < frames; ++f)
                        dst[f] = double(src[f]);
                } else {
                    std::memset(dst, 0, size_t(frames) * sizeof(double));
                }
            }
            for (int32_t ch = 0; ch < p->numOutChannels; ++ch)
                std::memset(p->out64[ch], 0, size_t(frames) * sizeof(double));

            ins[0].numChannels = p->numInChannels;
            ins[0].channelBuffers64 = p->in64;
            ins[1].numChannels = p->numAuxInChannels;
            ins[1].channelBuffers64 = p->auxIn64;
            out.numChannels = p->numOutChannels;
            out.channelBuffers64 = p->out64;
        } else {
            ins[0].numChannels = b->num_inputs;
            ins[0].channelBuffers32 = const_cast<float**>(b->inputs);
            ins[1].numChannels = b->num_aux_inputs;
            ins[1].channelBuffers32 = const_cast<float**>(b->aux_inputs);
            out.numChannels = b->num_outputs;
            out.channelBuffers32 = const_cast<float**>(b->outputs);
        }

        ProcessData d{};
        d.processMode = p->processMode;
        d.symbolicSampleSize = p->sampleSize;
        d.numSamples = frames;
        d.numInputs = numInputBuses;
        d.numOutputs = (p->sampleSize == kSample64 ? p->numOutChannels : b->num_outputs) > 0 ? 1 : 0;
        d.inputs = numInputBuses > 0 ? ins : nullptr;
        d.outputs = d.numOutputs > 0 ? &out : nullptr;
        d.inputParameterChanges = &p->changes;
        d.outputParameterChanges = &p->outChanges;
        d.inputEvents = &p->events;
        d.processContext = &c;
        p->outChanges.used = 0;
        const tresult r = p->processor->process(d);
        if (p->sampleSize == kSample64 && r == kResultOk) {
            const int32_t copyOut = std::min(b->num_outputs, p->numOutChannels);
            for (int32_t ch = 0; ch < copyOut; ++ch) {
                float* dst = b->outputs[ch];
                const double* src = p->out64[ch];
                for (int32_t f = 0; f < frames; ++f)
                    dst[f] = float(src[f]);
            }
        }
        for (int32 i = 0; i < p->outChanges.used; ++i) {
            const OutQueue& q = p->outChanges.queues[i];
            if (q.count > 0)
                p->outRing->push(q.id, double(float(q.pts[q.count - 1].value)));  // rounded to a float
        }
        return r == kResultOk ? SUMMONER_VST3_OK : SUMMONER_VST3_FAILED;
    });
}

uint32_t summoner_vst3_plugin_latency(summoner_vst3_plugin* p) noexcept {
    try {
        return p->processor->getLatencySamples();
    } catch (...) {
        return 0;
    }
}

int32_t summoner_vst3_plugin_take_restart(summoner_vst3_plugin* p) noexcept {
    return p->handler.restart.exchange(0, std::memory_order_acq_rel);
}

int summoner_vst3_plugin_restart_raised(const summoner_vst3_plugin* p) noexcept {
    return p->handler.restart.load(std::memory_order_acquire);
}

int summoner_vst3_controller_set_param(summoner_vst3_plugin* p, uint32_t id, double value) noexcept {
    return guarded([&] {
        if (!p->controller)
            return SUMMONER_VST3_FAILED;
        return p->controller->setParamNormalized(ParamID(id), value) == kResultOk ? SUMMONER_VST3_OK : SUMMONER_VST3_FAILED;
    });
}

int summoner_vst3_editor_create(summoner_vst3_plugin* p, int32_t* w, int32_t* h, int32_t* resizable) noexcept {
    return p->editor.create(p->controller.get(), w, h, resizable);
}

int summoner_vst3_editor_attach(summoner_vst3_plugin* p, void* parent, void* set_size, void* get_size, void* window) noexcept {
    return p->editor.attach(parent, set_size, get_size, window);
}

int summoner_vst3_editor_user_resize(void* ctx, int phase, double* w, double* h) noexcept {
    return static_cast<summoner_vst3_plugin*>(ctx)->editor.resize(phase, w, h);
}

int summoner_vst3_editor_close(summoner_vst3_plugin* p) noexcept {
    return p->editor.close();
}

int32_t summoner_vst3_plugin_flush_outputs(summoner_vst3_plugin* p) noexcept {
    int32_t n = 0;
    try {
        OutRing::Value v{};
        if (p->outRing == nullptr)
            return 0;  // never prepared: no ring yet
        while (p->outRing->pop(v)) {
            if (p->controller)
                p->controller->setParamNormalized(v.id, v.value);
            ++n;
        }
    } catch (...) {
        return -1;
    }
    return n;
}

uint64_t summoner_vst3_plugin_edit_count(summoner_vst3_plugin* p) noexcept {
    return p->handler.edits.load(std::memory_order_acquire);
}

int summoner_vst3_plugin_edit_waiting(const summoner_vst3_plugin* p) noexcept {
    return p->handler.waiting() ? 1 : 0;
}

uint64_t summoner_vst3_plugin_edits_begun(summoner_vst3_plugin* p) noexcept {
    return p->handler.begun.load(std::memory_order_acquire);
}

uint64_t summoner_vst3_plugin_edits_ended(summoner_vst3_plugin* p) noexcept {
    return p->handler.ended.load(std::memory_order_acquire);
}

uint32_t summoner_vst3_plugin_edits_queued(const summoner_vst3_plugin* p) noexcept {
    return p->handler.head.load(std::memory_order_acquire);
}

uint32_t summoner_vst3_plugin_edits_taken(const summoner_vst3_plugin* p) noexcept {
    return p->handler.tail.load(std::memory_order_acquire);
}

int summoner_vst3_plugin_take_edit(summoner_vst3_plugin* p, uint32_t* id, double* value) noexcept {
    ComponentHandler::Edit e{};
    if (!p->handler.pop(e))
        return 0;
    *id = e.id;
    *value = e.value;
    return 1;
}

int32_t summoner_vst3_param_count(summoner_vst3_plugin* p) noexcept {
    try {
        return p->controller ? p->controller->getParameterCount() : 0;
    } catch (...) {
        return 0;
    }
}

int summoner_vst3_param_get(summoner_vst3_plugin* p, int32_t index, summoner_vst3_param* out) noexcept {
    return guarded([&] {
        std::memset(out, 0, sizeof(*out));
        ParameterInfo info{};
        if (!p->controller || p->controller->getParameterInfo(index, info) != kResultOk)
            return SUMMONER_VST3_FAILED;
        out->id = info.id;
        copyStr16(out->title, sizeof(out->title), info.title, sizeof(info.title) / sizeof(info.title[0]));
        out->default_normalized = info.defaultNormalizedValue;
        out->step_count = info.stepCount;
        out->flags = info.flags;
        copyStr16(out->units, sizeof(out->units), info.units, sizeof(info.units) / sizeof(info.units[0]));
        out->unit_id = info.unitId;
        return SUMMONER_VST3_OK;
    });
}

int32_t summoner_vst3_unit_count(summoner_vst3_plugin* p) noexcept {
    try {
        FUnknownPtr<IUnitInfo> ui(p->controller);
        return ui ? ui->getUnitCount() : 0;
    } catch (...) {
        return 0;
    }
}

int summoner_vst3_unit_get(summoner_vst3_plugin* p, int32_t index, int32_t* id, int32_t* parent) noexcept {
    return guarded([&] {
        *id = 0;
        *parent = 0;
        FUnknownPtr<IUnitInfo> ui(p->controller);
        UnitInfo u{};
        if (!ui || ui->getUnitInfo(index, u) != kResultOk)
            return SUMMONER_VST3_FAILED;
        *id = u.id;
        *parent = u.parentUnitId;
        return SUMMONER_VST3_OK;
    });
}

int summoner_vst3_controller_get_param(summoner_vst3_plugin* p, uint32_t id, double* value) noexcept {
    return guarded([&] {
        *value = 0.0;
        if (!p->controller)
            return SUMMONER_VST3_FAILED;
        *value = p->controller->getParamNormalized(ParamID(id));
        return SUMMONER_VST3_OK;
    });
}

int summoner_vst3_midi_mapping(summoner_vst3_plugin* p, int16_t channel, int16_t cc, uint32_t* id) noexcept {
    return guarded([&] {
        FUnknownPtr<IMidiMapping> mm(p->controller);
        ParamID pid = 0;
        if (!mm || mm->getMidiControllerAssignment(0, channel, CtrlNumber(cc), pid) != kResultTrue)
            return SUMMONER_VST3_FAILED;
        *id = pid;
        return SUMMONER_VST3_OK;
    });
}

int summoner_vst3_state_get(summoner_vst3_plugin* p, int32_t which, uint8_t** data, size_t* len) noexcept {
    return guarded([&] {
        *data = nullptr;
        *len = 0;
        MemoryStream s;
        tresult r = kResultFalse;
        if (which == 0)
            r = p->component->getState(&s);
        else if (p->controller)
            r = p->controller->getState(&s);
        if (r != kResultOk)
            return SUMMONER_VST3_FAILED;
        const size_t n = size_t(s.getSize());
        auto* buf = static_cast<uint8_t*>(std::malloc(n > 0 ? n : 1));
        if (buf == nullptr)
            return SUMMONER_VST3_FAILED;
        if (n > 0)
            std::memcpy(buf, s.getData(), n);
        *data = buf;
        *len = n;
        return SUMMONER_VST3_OK;
    });
}

int summoner_vst3_state_set(summoner_vst3_plugin* p, int32_t which, const uint8_t* data, size_t len) noexcept {
    return guarded([&] {
        MemoryStream s(const_cast<uint8_t*>(data), TSize(len));
        if (which == 0) {
            const uint32_t edited = p->handler.head.load(std::memory_order_acquire);
            if (p->component->setState(&s) != kResultOk)
                return SUMMONER_VST3_REFUSED;
            // An edit of the window that no block has taken yet is older than this state: the processor must not get it
            // after it. One that the plugin makes from `setComponentState` below is newer, and stays.
            p->handler.replaced(edited);
            if (p->controller) {
                s.seek(0, IBStream::kIBSeekSet, nullptr);
                p->controller->setComponentState(&s);
            }
            return SUMMONER_VST3_OK;
        }
        if (!p->controller)
            return SUMMONER_VST3_FAILED;
        if (which == 2) {
            p->controller->setComponentState(&s);
            return SUMMONER_VST3_OK;
        }
        return p->controller->setState(&s) == kResultOk ? SUMMONER_VST3_OK : SUMMONER_VST3_REFUSED;
    });
}

void summoner_vst3_free(void* data) noexcept {
    std::free(data);
}

}  // extern "C"
