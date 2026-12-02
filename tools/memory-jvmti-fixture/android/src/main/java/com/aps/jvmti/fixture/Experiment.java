package com.aps.jvmti.fixture;

import android.app.Activity;
import android.content.Context;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInfo;
import android.os.Build;
import android.os.Debug;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.os.Process;
import android.os.SystemClock;
import android.system.Os;
import android.view.Choreographer;
import android.view.FrameMetrics;
import android.view.Window;
import java.io.BufferedReader;
import java.io.File;
import java.io.FileOutputStream;
import java.io.FileReader;
import java.lang.reflect.Constructor;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;
import org.json.JSONArray;
import org.json.JSONObject;

/** Measurement isolated to the test app's own process and explicit finite window. */
final class Experiment {
    static final String REPORT_FILE = "aps-jvmti-experiment.json";
    static final int DEFAULT_BATCHES = 40;
    static final int DEFAULT_PER_BATCH = 128;
    static final int DEFAULT_BUDGET = 1_048_576;
    private static final int CONTROL_ALLOCATIONS = 16;
    private static final int MAX_REPORT = 64 * 1024;
    private static final AtomicBoolean RAN = new AtomicBoolean();
    private static volatile Object[] escape;

    enum Mode {
        OFF("off", 0),
        ALLOCATIONS("allocations", 1),
        STACKS_TAGS("stacks-tags", 2);

        final String token;
        final int nativeMode;

        Mode(String token, int nativeMode) {
            this.token = token;
            this.nativeMode = nativeMode;
        }

        static Mode parse(String value) {
            for (Mode mode : values()) {
                if (mode.token.equals(value)) {
                    return mode;
                }
            }
            throw new IllegalArgumentException("Select off, allocations or stacks-tags");
        }
    }

    // Four exact fixture classes disambiguate allocation paths. Non-fixture
    // allocations and compiler/JNI work are intentionally not a denominator.
    public static final class DirectObject { int seed; }
    public static final class WatchedArrayElement {}
    public static final class ReflectiveObject {
        int seed;
        public ReflectiveObject() {}
    }
    public static final class JniObject { int seed; }

    private static final Class<?>[] TYPES = {
        DirectObject.class, WatchedArrayElement[].class, ReflectiveObject.class, JniObject.class
    };

    private Experiment() {}

    static JSONObject run(Context context, Activity activity, Mode mode, int batches, int perBatch,
            int budget, String nonce, AtomicBoolean cancelled) throws Exception {
        if (!"com.aps.jvmti.fixture".equals(context.getPackageName())
                || (context.getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) == 0
                || Build.VERSION.SDK_INT < 28) {
            throw new IllegalStateException("The lab requires this debuggable fixture and Android 9+");
        }
        if (batches < 1 || batches > 120 || perBatch < 1 || perBatch > 512
                || budget < 1 || budget > DEFAULT_BUDGET
                || !nonce.matches("[0-9a-f]{32}")) {
            throw new IllegalArgumentException("Workload or event budget outside fixture limits");
        }
        if (!RAN.compareAndSet(false, true)) {
            throw new IllegalStateException("A fresh fixture process is required for each mode");
        }

        NativeProbe.load();
        int pid = Process.myPid();
        long startTicks = startTicks();
        Constructor<ReflectiveObject> constructor = ReflectiveObject.class.getConstructor();
        // Real allocations of all four types before attach; no compensation of
        // observed receipts with these allocations, nor with sampled data.
        long warmup = batch(constructor, CONTROL_ALLOCATIONS, 0);
        requestCollection(1);
        WindowFrames frames = activity == null ? null : WindowFrames.start(activity);
        JSONObject counters = null;
        boolean armed = false;
        RunMetrics work = null;
        JSONObject afterCollection = null;
        int gcRequests = 0;
        long drainWallMs = 0, drainCpuMs = 0;
        long armElapsedNs = 0, stopElapsedNs;
        try {
            if (mode.nativeMode != 0) {
                File library = new File(context.getApplicationInfo().nativeLibraryDir,
                        "libapsjvmti.so");
                if (!library.isFile()) {
                    throw new IllegalStateException("Fixture JVMTI library was not extracted");
                }
                // Android's randomized installation directories can contain
                // '='; the public API rejects '=' in its library argument.
                // Resolve the unambiguous library through our own class loader.
                Debug.attachJvmtiAgent("libapsjvmti.so", null, NativeProbe.class.getClassLoader());
                String error = NativeProbe.start(mode.nativeMode, TYPES, budget);
                if (error != null) {
                    throw new IllegalStateException(error);
                }
                armed = true;
                armElapsedNs = SystemClock.elapsedRealtimeNanos();
            }
            RunMetrics metrics = new RunMetrics(batches, perBatch, constructor, cancelled, frames);
            // Keep PSS/procfs reads off the main thread and outside the timed
            // window; they are snapshots, not a peak-memory measurement.
            metrics.memoryBefore = memorySample();
            if (activity == null) {
                while (metrics.step(0)) {}
            } else {
                metrics.runOnFrames(activity);
            }
            metrics.memoryAfter = memorySample();
            work = metrics;
            // Collection is requested after the allocation-workload timer. A
            // request is not proof of a GC or of a particular object's death.
            if (!cancelled.get()) {
                gcRequests = 3;
                long drainStart = SystemClock.elapsedRealtime();
                long drainCpu = Process.getElapsedCpuTime();
                requestCollection(gcRequests);
                drainWallMs = SystemClock.elapsedRealtime() - drainStart;
                drainCpuMs = Process.getElapsedCpuTime() - drainCpu;
            }
            afterCollection = memorySample();
        } finally {
            try {
                if (armed) {
                    String stopped = NativeProbe.stop();
                    if (stopped == null || stopped.length() > MAX_REPORT) {
                        throw new IllegalStateException("No bounded stop receipt from JVMTI");
                    }
                    counters = new JSONObject(stopped);
                }
            } finally {
                if (frames != null) {
                    frames.finish();
                }
            }
        }
        stopElapsedNs = SystemClock.elapsedRealtimeNanos();
        // Repeat the same allocations outside the stopped window and check
        // the main looper without claiming that the native library unloaded.
        long afterStop = batch(constructor, CONTROL_ALLOCATIONS, 0);
        CountDownLatch mainTick = new CountDownLatch(1);
        new Handler(Looper.getMainLooper()).post(mainTick::countDown);
        boolean mainResponsive = mainTick.await(3, TimeUnit.SECONDS);
        boolean sameProcess = pid == Process.myPid() && startTicks == startTicks();
        boolean controlsMatch = warmup == afterStop;
        boolean completed = work.completed == batches && !cancelled.get();
        JSONObject frameReport = frames == null ? null : frames.report();

        PackageInfo info = context.getPackageManager().getPackageInfo(context.getPackageName(), 0);
        JSONObject settings = new JSONObject()
                .put("batches", batches).put("perPathPerBatch", perBatch).put("eventBudget", budget)
                .put("execution", activity == null ? "headless-worker" : "visible-frame-workload");
        JSONObject measurements = new JSONObject()
                .put("allocationWallNs", work.endNs - work.beginNs)
                .put("allocationCpuMs", work.cpuMs)
                .put("memoryBefore", work.memoryBefore).put("memoryAfterWork", work.memoryAfter)
                .put("memoryAfterCollection", afterCollection).put("memoryAfterStop", memorySample())
                .put("collectionWallMs", drainWallMs).put("collectionCpuMs", drainCpuMs)
                .put("frames", frameReport == null ? JSONObject.NULL : frameReport);
        JSONObject health = new JSONObject()
                .put("sameProcess", sameProcess).put("mainThreadResponsive", mainResponsive)
                .put("postStopWorkloadPassed", controlsMatch)
                .put("recorderStopped", counters == null
                        ? mode == Mode.OFF : counters.optBoolean("stoppedCleanly", false));
        JSONObject result = new JSONObject()
                .put("format", "aps-memory-jvmti-experiment").put("schemaVersion", 1)
                .put("scope", "controlled-debug-fixture-only")
                .put("mode", mode.token).put("completed", completed).put("runNonce", nonce)
                .put("device", new JSONObject()
                        .put("api", Build.VERSION.SDK_INT)
                        .put("release", Build.VERSION.RELEASE)
                        .put("manufacturer", Build.MANUFACTURER)
                        .put("model", Build.MODEL)
                        .put("buildFingerprint", Build.FINGERPRINT)
                        .put("processAbi", processAbi())
                        .put("fixtureVersionCode", info.getLongVersionCode()))
                .put("process", new JSONObject().put("pid", pid).put("startTicks", startTicks))
                .put("settings", settings)
                .put("window", new JSONObject().put("kind", "allocation-workload")
                        .put("attachElapsedNs", armed ? armElapsedNs : JSONObject.NULL)
                        .put("stopElapsedNs", armed ? stopElapsedNs : JSONObject.NULL)
                        .put("startElapsedNs", work.beginNs).put("endElapsedNs", work.endNs)
                        .put("gcRequestsAfterWork", gcRequests))
                .put("expected", new JSONObject()
                        .put("paths", new JSONArray(Arrays.asList("javaNew", "objectArray", "reflection", "jniAllocObject")))
                        .put("perPath", work.completed * perBatch)
                        .put("batchesCompleted", work.completed)
                        .put("preWindowPerPath", CONTROL_ALLOCATIONS)
                        .put("postWindowPerPath", CONTROL_ALLOCATIONS))
                .put("measurements", measurements)
                .put("native", counters == null ? JSONObject.NULL : counters)
                .put("health", health);
        publish(context, result);
        return result;
    }

    private static long batch(Constructor<ReflectiveObject> constructor, int perPath, int seed)
            throws Exception {
        Object[] live = new Object[perPath * TYPES.length];
        long checksum = 0;
        // Retain the allocations across a volatile publication and use each
        // object, instead of relying on allocations an optimizer can remove.
        for (int index = 0; index < perPath; index++) {
            DirectObject direct = new DirectObject();
            direct.seed = seed + index;
            WatchedArrayElement[] array = new WatchedArrayElement[1 + (index & 1)];
            ReflectiveObject reflected = constructor.newInstance();
            reflected.seed = direct.seed ^ 73;
            JniObject jni = (JniObject) NativeProbe.newJni(JniObject.class);
            jni.seed = reflected.seed + array.length;
            int base = index * TYPES.length;
            live[base] = direct;
            live[base + 1] = array;
            live[base + 2] = reflected;
            live[base + 3] = jni;
            checksum += jni.seed;
        }
        escape = live;
        if (escape != live || escape.length != perPath * TYPES.length) {
            throw new IllegalStateException("Fixture allocation publication failed");
        }
        escape = null;
        return checksum;
    }

    private static void requestCollection(int repetitions) {
        for (int i = 0; i < repetitions; i++) {
            Runtime.getRuntime().gc();
            SystemClock.sleep(250);
        }
    }

    private static long startTicks() throws Exception {
        try (BufferedReader input = new BufferedReader(new FileReader("/proc/self/stat"))) {
            String line = input.readLine();
            int end = line == null ? -1 : line.lastIndexOf(") ");
            if (end <= 0) {
                throw new IllegalStateException("Cannot verify fixture process start ticks");
            }
            long ticks = Long.parseLong(line.substring(end + 2).split(" +")[19]);
            if (ticks <= 0) {
                throw new IllegalStateException("Cannot verify fixture process start ticks");
            }
            return ticks;
        }
    }

    private static String processAbi() {
        String arch = System.getProperty("os.arch", "unknown");
        switch (arch) {
            case "aarch64": return "arm64-v8a";
            case "amd64": return "x86_64";
            case "arm": return "armeabi-v7a";
            case "x86": case "i686": case "i386": return "x86";
            default: return arch;
        }
    }

    private static JSONObject memorySample() throws Exception {
        Object pss = JSONObject.NULL;
        Object rss = JSONObject.NULL;
        try {
            long value = Debug.getPss();
            if (value > 0) {
                pss = value;
            }
        } catch (RuntimeException notAvailable) {
            // Do not fabricate a measurement if the OS cannot supply one.
        }
        try (BufferedReader input = new BufferedReader(new FileReader("/proc/self/status"))) {
            for (String line; (line = input.readLine()) != null;) {
                if (line.startsWith("VmRSS:")) {
                    String[] fields = line.substring(6).trim().split("\\s+");
                    if (fields.length == 2 && "kB".equals(fields[1])) {
                        long value = Long.parseLong(fields[0]);
                        if (value > 0) {
                            rss = value;
                        }
                    }
                    break;
                }
            }
        } catch (Exception notAvailable) {
            // Debug.getPss and procfs are independent sources.
        }
        return new JSONObject().put("pssKiB", pss).put("rssKiB", rss);
    }

    private static void publish(Context context, JSONObject result) throws Exception {
        byte[] bytes = result.toString().getBytes(StandardCharsets.UTF_8);
        if (bytes.length > MAX_REPORT) {
            throw new IllegalStateException("Experiment report exceeds its bound");
        }
        File dir = context.getFilesDir();
        File temp = File.createTempFile("aps-jvmti-", ".tmp", dir);
        try {
            Os.chmod(temp.getAbsolutePath(), 0600);
            try (FileOutputStream output = new FileOutputStream(temp)) {
                output.write(bytes);
            }
            Os.rename(temp.getAbsolutePath(), new File(dir, REPORT_FILE).getAbsolutePath());
        } finally {
            temp.delete();
        }
    }

    private static final class RunMetrics {
        final int batches, perBatch;
        final Constructor<ReflectiveObject> constructor;
        final AtomicBoolean cancelled;
        final WindowFrames frames;
        long beginNs, endNs, firstCpuMs, cpuMs;
        JSONObject memoryBefore, memoryAfter;
        int completed;
        long checksum;

        RunMetrics(int batches, int perBatch, Constructor<ReflectiveObject> constructor,
                AtomicBoolean cancelled, WindowFrames frames) {
            this.batches = batches;
            this.perBatch = perBatch;
            this.constructor = constructor;
            this.cancelled = cancelled;
            this.frames = frames;
        }

        boolean step(long vsync) throws Exception {
            if (completed == 0) {
                firstCpuMs = Process.getElapsedCpuTime();
                beginNs = SystemClock.elapsedRealtimeNanos();
                if (frames != null) {
                    frames.beginNs = vsync;
                }
            }
            if (!cancelled.get()) {
                checksum += batch(constructor, perBatch, completed * perBatch);
                completed++;
            }
            if (completed == batches || cancelled.get()) {
                if (frames != null) {
                    frames.endNs = vsync;
                }
                endNs = SystemClock.elapsedRealtimeNanos();
                cpuMs = Process.getElapsedCpuTime() - firstCpuMs;
                return false;
            }
            return true;
        }

        void runOnFrames(Activity activity) throws Exception {
            CountDownLatch done = new CountDownLatch(1);
            AtomicReference<Exception> failure = new AtomicReference<>();
            Handler handler = new Handler(Looper.getMainLooper());
            AtomicBoolean abandoned = new AtomicBoolean();
            activity.runOnUiThread(() -> {
                Choreographer choreographer = Choreographer.getInstance();
                choreographer.postFrameCallback(new Choreographer.FrameCallback() {
                    @Override public void doFrame(long vsync) {
                        if (abandoned.get()) {
                            done.countDown();
                            return;
                        }
                        try {
                            boolean continues = step(vsync);
                            activity.getWindow().getDecorView().postInvalidateOnAnimation();
                            if (continues) {
                                choreographer.postFrameCallback(this);
                            } else {
                                done.countDown();
                            }
                        } catch (Exception exception) {
                            failure.set(exception);
                            done.countDown();
                        }
                    }
                });
            });
            if (!done.await(20, TimeUnit.SECONDS)) {
                abandoned.set(true);
                // A main-looper barrier prevents stopping the native agent
                // while a fixture batch is still executing.
                CountDownLatch barrier = new CountDownLatch(1);
                handler.post(barrier::countDown);
                if (!barrier.await(3, TimeUnit.SECONDS)) {
                    throw new IllegalStateException("Fixture main looper did not drain");
                }
                throw new IllegalStateException("No complete visible frame workload; retry headless");
            }
            if (failure.get() != null) {
                throw failure.get();
            }
        }
    }

    private static final class WindowFrames implements Window.OnFrameMetricsAvailableListener {
        final HandlerThread worker = new HandlerThread("aps-jvmti-frame-metrics");
        final Activity activity;
        final long[] durationNs = new long[512];
        volatile long beginNs = Long.MAX_VALUE;
        volatile long endNs = Long.MAX_VALUE;
        int count, dropped, overBudget;
        boolean closed;

        private WindowFrames(Activity activity) {
            this.activity = activity;
        }

        static WindowFrames start(Activity activity) throws Exception {
            WindowFrames result = new WindowFrames(activity);
            result.worker.start();
            try {
                result.onMainThread(() -> activity.getWindow().addOnFrameMetricsAvailableListener(
                        result, new Handler(result.worker.getLooper())));
                return result;
            } catch (Exception failure) {
                result.worker.quitSafely();
                throw failure;
            }
        }

        private void onMainThread(Runnable action) throws Exception {
            FutureTask<Void> task = new FutureTask<>(action, null);
            activity.runOnUiThread(task);
            try {
                task.get(3, TimeUnit.SECONDS);
            } finally {
                task.cancel(false);
            }
        }

        @Override public synchronized void onFrameMetricsAvailable(
                Window window, FrameMetrics metrics, int dropCount) {
            long vsync = metrics.getMetric(FrameMetrics.INTENDED_VSYNC_TIMESTAMP);
            if (closed || vsync < beginNs || vsync > endNs) {
                return;
            }
            dropped += Math.max(0, dropCount);
            long duration = metrics.getMetric(FrameMetrics.TOTAL_DURATION);
            if (duration > 0) {
                if (count < durationNs.length) {
                    durationNs[count++] = duration;
                } else {
                    overBudget++;
                }
            }
        }

        void finish() throws Exception {
            try {
                onMainThread(() -> activity.getWindow().removeOnFrameMetricsAvailableListener(this));
            } finally {
                synchronized (this) {
                    closed = true;
                }
                worker.quitSafely();
            }
        }

        synchronized JSONObject report() throws Exception {
            if (count == 0) {
                return null;
            }
            Arrays.sort(durationNs, 0, count);
            return new JSONObject().put("source", "android.window.FrameMetrics.TOTAL_DURATION")
                    .put("observed", count).put("droppedCallbacks", dropped)
                    .put("overBudget", overBudget).put("p50Ns", durationNs[(count - 1) / 2])
                    .put("p95Ns", durationNs[(int) Math.ceil(count * 0.95) - 1])
                    .put("maxNs", durationNs[count - 1]);
        }
    }
}
