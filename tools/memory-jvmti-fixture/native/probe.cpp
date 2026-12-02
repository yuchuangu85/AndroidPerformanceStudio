// Bounded ART TI experiment for one explicitly opted-in debug fixture process.
// No app instrumentation, transport, heap walk, or persistent receiver.
#include <jni.h>
// OpenJDK's generated JVMTI header includes its neighbouring jni.h using
// quotes. Keep the NDK JNI types and calling conventions on Android.
#ifdef __ANDROID__
#define _JAVASOFT_JNI_H_
#endif
#include <jvmti.h>

#include <algorithm>

#include <array>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <cstring>
#include <mutex>
#include <sstream>
#include <string>
#include <thread>

namespace {
constexpr std::size_t kTypes = 4;
constexpr std::size_t kStackDepth = 8;
constexpr std::size_t kMethodNameBytes = 96;
constexpr jint kMaxBudget = 1048576;
constexpr uint32_t kClosed = 1u << 31;
constexpr uint32_t kReaderMask = kClosed - 1;
static_assert(sizeof(jvmtiCapabilities) == 16, "Unexpected JVMTI v1.2 capability ABI");
static_assert(std::atomic<uint64_t>::is_always_lock_free, "GC callbacks require lock-free counters");

struct Bucket {
    std::atomic<uint64_t> observed{};
    std::atomic<uint64_t> recorded{};
    std::atomic<uint64_t> bytes{};
    std::atomic<uint64_t> tags{};
    std::atomic<uint64_t> frees{};
    std::atomic<uint64_t> stacks{};
    std::atomic<uint64_t> stack_errors{};
    std::atomic<uint64_t> tag_errors{};
    std::atomic<uint64_t> budget_drops{};
    std::atomic<uint64_t> depth_limited{};
    std::atomic_flag first_claimed{};
    std::array<std::array<char, kMethodNameBytes + 1>, kStackDepth> first_names{};
    size_t first_count = 0;
};

// Lifecycle is one-shot. There can be late native callback entries even after
// disabling notification; the closed bit and active-reader count share one
// atomic so stop() can drain without a lock in ObjectFree or GC callbacks.
std::mutex g_control;
std::atomic<uint32_t> g_gate{kClosed};
jvmtiEnv* g_jvmti = nullptr;
std::array<jclass, kTypes> g_types{};
std::array<Bucket, kTypes> g_buckets;
std::atomic<uint64_t> g_gc_starts{};
std::atomic<uint64_t> g_gc_finishes{};
std::atomic<uint64_t> g_claimed{};
std::atomic<uint64_t> g_reentrant{};
bool g_ever_started = false;
bool g_running = false;
bool g_free_events = false;
bool g_gc_events = false;
jint g_mode = 0;
uint64_t g_budget = 0;
thread_local bool g_in_alloc = false;

class ReadGate {
  public:
    ReadGate() {
        uint32_t value = g_gate.load(std::memory_order_relaxed);
        while ((value & kClosed) == 0 && value != kReaderMask) {
            if (g_gate.compare_exchange_weak(value, value + 1, std::memory_order_acquire,
                                             std::memory_order_relaxed)) {
                acquired_ = true;
                break;
            }
        }
    }
    ~ReadGate() {
        if (acquired_) {
            g_gate.fetch_sub(1, std::memory_order_release);
        }
    }
    explicit operator bool() const { return acquired_; }
    ReadGate(const ReadGate&) = delete;
    ReadGate& operator=(const ReadGate&) = delete;

  private:
    bool acquired_ = false;
};

class AllocGuard {
  public:
    AllocGuard() { g_in_alloc = true; }
    ~AllocGuard() { g_in_alloc = false; }
    AllocGuard(const AllocGuard&) = delete;
    AllocGuard& operator=(const AllocGuard&) = delete;
};

void capture_stack(jvmtiEnv* jvmti, jthread thread, Bucket& bucket) {
    std::array<jvmtiFrameInfo, kStackDepth + 1> frames{};
    jint count = 0;
    if (jvmti->GetStackTrace(thread, 0, frames.size(), frames.data(), &count) != JVMTI_ERROR_NONE ||
        count <= 0 || count > static_cast<jint>(frames.size())) {
        bucket.stack_errors.fetch_add(1, std::memory_order_relaxed);
        return;
    }
    bucket.stacks.fetch_add(1, std::memory_order_relaxed);
    if (count > static_cast<jint>(kStackDepth)) {
        bucket.depth_limited.fetch_add(1, std::memory_order_relaxed);
    }
    if (bucket.first_claimed.test_and_set(std::memory_order_relaxed)) {
        return;
    }
    bucket.first_count = std::min(static_cast<std::size_t>(count), kStackDepth);
    for (size_t i = 0; i < bucket.first_count; ++i) {
        char* name = nullptr;
        if (jvmti->GetMethodName(frames[i].method, &name, nullptr, nullptr) == JVMTI_ERROR_NONE &&
            name != nullptr) {
            // Keep at most 96 safe ASCII bytes. No class/source path or object
            // contents, and no modified-UTF8 as output JSON.
            auto& sample_name = bucket.first_names[i];
            for (size_t j = 0; j < kMethodNameBytes && name[j] != '\0'; ++j) {
                const char ch = name[j];
                const bool safe = (ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z') ||
                                  (ch >= '0' && ch <= '9') || ch == '_' || ch == '$' ||
                                  ch == '<' || ch == '>';
                sample_name[j] = safe ? ch : '_';
            }
        }
        if (name != nullptr) {
            jvmti->Deallocate(reinterpret_cast<unsigned char*>(name));
        }
        if (bucket.first_names[i][0] == '\0') {
            constexpr char unavailable[] = "[unavailable]";
            std::memcpy(bucket.first_names[i].data(), unavailable, sizeof(unavailable));
        }
    }
}

void JNICALL on_alloc(jvmtiEnv* jvmti, JNIEnv* jni, jthread thread, jobject object,
                      jclass klass, jlong size) {
    ReadGate reader;
    if (!reader) {
        return;
    }
    if (g_in_alloc) {
        // The class of skipped recursive callbacks is deliberately not guessed.
        g_reentrant.fetch_add(1, std::memory_order_relaxed);
        return;
    }
    AllocGuard recursion;
    for (std::size_t index = 0; index < kTypes; ++index) {
        if (!jni->IsSameObject(klass, g_types[index])) {
            continue;
        }
        auto& bucket = g_buckets[index];
        bucket.observed.fetch_add(1, std::memory_order_relaxed);
        const uint64_t slot = g_claimed.fetch_add(1, std::memory_order_relaxed);
        if (slot >= g_budget) {
            bucket.budget_drops.fetch_add(1, std::memory_order_relaxed);
            return;
        }
        bucket.recorded.fetch_add(1, std::memory_order_relaxed);
        if (size >= 0) {
            bucket.bytes.fetch_add(static_cast<uint64_t>(size), std::memory_order_relaxed);
        }
        if (g_mode == 2) {
            capture_stack(jvmti, thread, bucket);
            if (g_free_events) {
                // Unique only inside this one process/session; no object held
                // by the probe. The low bits recover the watched category.
                const jlong tag = static_cast<jlong>(((slot + 1) << 3) | (index + 1));
                if (jvmti->SetTag(object, tag) == JVMTI_ERROR_NONE) {
                    bucket.tags.fetch_add(1, std::memory_order_relaxed);
                } else {
                    bucket.tag_errors.fetch_add(1, std::memory_order_relaxed);
                }
            }
        }
        return;
    }
}

void JNICALL on_free(jvmtiEnv*, jlong tag) {
    ReadGate reader;
    if (!reader || tag <= 0) {
        return;
    }
    const uint64_t value = static_cast<uint64_t>(tag);
    const uint64_t index = value & 7;
    if ((value >> 3) >= 1 && (value >> 3) <= g_budget && index >= 1 && index <= kTypes) {
        g_buckets[index - 1].frees.fetch_add(1, std::memory_order_relaxed);
    }
}

void JNICALL on_gc_start(jvmtiEnv*) {
    ReadGate reader;
    if (reader) {
        g_gc_starts.fetch_add(1, std::memory_order_relaxed);
    }
}

void JNICALL on_gc_finish(jvmtiEnv*) {
    ReadGate reader;
    if (reader) {
        g_gc_finishes.fetch_add(1, std::memory_order_relaxed);
    }
}

bool set_event(jvmtiEventMode mode, jvmtiEvent event) {
    return g_jvmti->SetEventNotificationMode(mode, event, nullptr) == JVMTI_ERROR_NONE;
}

void delete_classes(JNIEnv* jni) {
    for (auto& klass : g_types) {
        if (klass != nullptr) {
            jni->DeleteGlobalRef(klass);
            klass = nullptr;
        }
    }
}

void emit_array(std::ostringstream& out, const char* name,
                std::atomic<uint64_t> Bucket::*field) {
    out << ",\"" << name << "\":[";
    for (std::size_t i = 0; i < kTypes; ++i) {
        if (i != 0) {
            out << ',';
        }
        out << (g_buckets[i].*field).load(std::memory_order_relaxed);
    }
    out << ']';
}

jstring text(JNIEnv* jni, const char* message) {
    return jni->NewStringUTF(message);
}
}  // namespace

extern "C" JNIEXPORT jint JNICALL Agent_OnAttach(JavaVM* vm, char*, void*) {
    std::lock_guard<std::mutex> lock(g_control);
    if (g_jvmti != nullptr || g_ever_started) {
        return JNI_ERR;
    }
    void* tool = nullptr;
    if (vm->GetEnv(&tool, JVMTI_VERSION_1_2) != JNI_OK || tool == nullptr) {
        return JNI_ERR;
    }
    g_jvmti = static_cast<jvmtiEnv*>(tool);
    return JNI_OK;
}

extern "C" JNIEXPORT jobject JNICALL
Java_com_aps_jvmti_fixture_NativeProbe_newJni(JNIEnv* jni, jclass, jclass type) {
    return jni->AllocObject(type);
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_aps_jvmti_fixture_NativeProbe_start(JNIEnv* jni, jclass, jint mode,
                                           jobjectArray types, jint event_budget) {
    std::lock_guard<std::mutex> lock(g_control);
    if (g_jvmti == nullptr || g_ever_started) {
        return text(jni, "Requires one fresh JVMTI attachment in the fixture process");
    }
    if ((mode != 1 && mode != 2) || types == nullptr ||
        jni->GetArrayLength(types) != static_cast<jsize>(kTypes) ||
        event_budget <= 0 || event_budget > kMaxBudget) {
        return text(jni, "Invalid mode, class list, or budget");
    }

    for (size_t i = 0; i < kTypes; ++i) {
        jobject klass = jni->GetObjectArrayElement(types, static_cast<jsize>(i));
        if (klass != nullptr) {
            g_types[i] = static_cast<jclass>(jni->NewGlobalRef(klass));
            jni->DeleteLocalRef(klass);
        }
        if (g_types[i] == nullptr) {
            delete_classes(jni);
            return jni->ExceptionCheck() ? nullptr : text(jni, "Cannot retain watched class identity");
        }
        for (size_t j = 0; j < i; ++j) {
            if (jni->IsSameObject(g_types[i], g_types[j])) {
                delete_classes(jni);
                return text(jni, "Watched classes must be distinct");
            }
        }
    }

    g_ever_started = true;
    auto abort_start = [&](const char* message) {
        // The gate was never opened: no callback could have used the class
        // refs or counters. Dispose only this owned JVMTI environment.
        g_jvmti->DisposeEnvironment();
        g_jvmti = nullptr;
        delete_classes(jni);
        return text(jni, message);
    };
    jvmtiCapabilities potential{};
    jvmtiCapabilities required{};
    required.can_generate_vm_object_alloc_events = 1;
    if (g_jvmti->GetPotentialCapabilities(&potential) != JVMTI_ERROR_NONE ||
        !potential.can_generate_vm_object_alloc_events ||
        g_jvmti->AddCapabilities(&required) != JVMTI_ERROR_NONE) {
        return abort_start("VMObjectAlloc capability unavailable");
    }

    if (potential.can_generate_garbage_collection_events) {
        jvmtiCapabilities gc{};
        gc.can_generate_garbage_collection_events = 1;
        g_gc_events = g_jvmti->AddCapabilities(&gc) == JVMTI_ERROR_NONE;
    }
    if (mode == 2 && potential.can_tag_objects && potential.can_generate_object_free_events) {
        jvmtiCapabilities tags{};
        tags.can_tag_objects = 1;
        tags.can_generate_object_free_events = 1;
        g_free_events = g_jvmti->AddCapabilities(&tags) == JVMTI_ERROR_NONE;
    }

    jvmtiEventCallbacks callbacks{};
    callbacks.VMObjectAlloc = on_alloc;
    callbacks.ObjectFree = on_free;
    callbacks.GarbageCollectionStart = on_gc_start;
    callbacks.GarbageCollectionFinish = on_gc_finish;
    if (g_jvmti->SetEventCallbacks(&callbacks, sizeof(callbacks)) != JVMTI_ERROR_NONE) {
        return abort_start("Cannot install JVMTI callbacks");
    }
    if (g_gc_events && (!set_event(JVMTI_ENABLE, JVMTI_EVENT_GARBAGE_COLLECTION_START) ||
                        !set_event(JVMTI_ENABLE, JVMTI_EVENT_GARBAGE_COLLECTION_FINISH))) {
        const bool start_disabled = set_event(JVMTI_DISABLE, JVMTI_EVENT_GARBAGE_COLLECTION_START);
        const bool finish_disabled = set_event(JVMTI_DISABLE, JVMTI_EVENT_GARBAGE_COLLECTION_FINISH);
        if (!start_disabled || !finish_disabled) {
            return abort_start("Cannot roll back partial GC callback registration");
        }
        g_gc_events = false;
    }
    if (g_free_events) {
        g_free_events = set_event(JVMTI_ENABLE, JVMTI_EVENT_OBJECT_FREE);
    }
    if (!set_event(JVMTI_ENABLE, JVMTI_EVENT_VM_OBJECT_ALLOC)) {
        return abort_start("Cannot enable VMObjectAlloc callbacks");
    }
    g_budget = static_cast<uint64_t>(event_budget);
    g_mode = mode;
    g_running = true;
    g_gate.store(0, std::memory_order_release);
    return nullptr;
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_aps_jvmti_fixture_NativeProbe_stop(JNIEnv* jni, jclass) {
    std::lock_guard<std::mutex> lock(g_control);
    if (!g_running) {
        return nullptr;
    }
    g_running = false;
    g_gate.fetch_or(kClosed, std::memory_order_acq_rel);

    bool clean = set_event(JVMTI_DISABLE, JVMTI_EVENT_VM_OBJECT_ALLOC);
    if (g_free_events) {
        clean = set_event(JVMTI_DISABLE, JVMTI_EVENT_OBJECT_FREE) && clean;
    }
    if (g_gc_events) {
        clean = set_event(JVMTI_DISABLE, JVMTI_EVENT_GARBAGE_COLLECTION_START) && clean;
        clean = set_event(JVMTI_DISABLE, JVMTI_EVENT_GARBAGE_COLLECTION_FINISH) && clean;
    }
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(2);
    while ((g_gate.load(std::memory_order_acquire) & kReaderMask) != 0) {
        if (std::chrono::steady_clock::now() >= deadline) {
            // Never read mutable stack buffers or release class refs while a
            // reader still owns them. Fixture must abort this run.
            return nullptr;
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
    clean = g_jvmti->DisposeEnvironment() == JVMTI_ERROR_NONE && clean;
    g_jvmti = nullptr;
    delete_classes(jni);

    std::ostringstream out;
    out << std::boolalpha << "{\"version\":1,\"mode\":" << g_mode
        << ",\"allocationEvents\":true,\"objectFreeEvents\":" << g_free_events
        << ",\"gcEvents\":" << g_gc_events;
    emit_array(out, "observed", &Bucket::observed);
    emit_array(out, "recorded", &Bucket::recorded);
    emit_array(out, "allocationBytes", &Bucket::bytes);
    emit_array(out, "tagsApplied", &Bucket::tags);
    emit_array(out, "freeObserved", &Bucket::frees);
    emit_array(out, "stackCaptured", &Bucket::stacks);
    emit_array(out, "stackErrors", &Bucket::stack_errors);
    emit_array(out, "tagErrors", &Bucket::tag_errors);
    emit_array(out, "budgetDropped", &Bucket::budget_drops);
    emit_array(out, "stackDepthLimited", &Bucket::depth_limited);
    out << ",\"gcStarts\":" << g_gc_starts.load(std::memory_order_relaxed)
        << ",\"gcFinishes\":" << g_gc_finishes.load(std::memory_order_relaxed)
        << ",\"reentrantSkipped\":" << g_reentrant.load(std::memory_order_relaxed)
        << ",\"firstStack\":[";
    for (size_t i = 0; i < kTypes; ++i) {
        if (i != 0) {
            out << ',';
        }
        out << '[';
        for (size_t j = 0; j < g_buckets[i].first_count; ++j) {
            if (j != 0) {
                out << ',';
            }
            out << '"' << g_buckets[i].first_names[j].data() << '"';
        }
        out << ']';
    }
    out << "],\"stoppedCleanly\":" << clean << '}';
    return text(jni, out.str().c_str());
}
