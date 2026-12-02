package com.aps.memorylivefixture;

import android.app.Application;
import android.os.Debug;
import android.os.Process;
import android.os.SystemClock;
import android.system.ErrnoException;
import android.system.Os;
import android.util.Log;
import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;
import leakcanary.KeyedWeakReference;
import leakcanary.ObjectWatcher;
import org.json.JSONException;
import org.json.JSONObject;
import shark.AndroidMetadataExtractor;
import shark.AndroidObjectInspectors;
import shark.AndroidReferenceMatchers;
import shark.HeapAnalysis;
import shark.HeapAnalysisSuccess;
import shark.HeapAnalyzer;
import shark.KeyedWeakReferenceFinder;

final class LiveMemoryAgent {
    private static final String TAG = "ApsMemoryLive";
    private static final String PREFIX = "aps-memory-agent-v1-";
    private static final long MAX_HEAP_BYTES = 128L * 1024 * 1024;

    private final String packageName;
    private final String processName;
    private final int pid = Process.myPid();
    private final long startTicks;
    private final String sessionId = java.util.UUID.randomUUID().toString().replace("-", "");
    private final File receipt;
    private final File cache;
    private final ObjectWatcher watcher;
    private final ExecutorService analyzer = Executors.newSingleThreadExecutor();
    private final AtomicReference<Result> result = new AtomicReference<>(new Result(null, null));
    private volatile boolean publisherHealthy = true;
    // Accessed only on the publisher's dedicated thread.
    private long sequence;

    LiveMemoryAgent(Application application, ObjectWatcher watcher) throws IOException {
        packageName = application.getPackageName();
        processName = processName();
        startTicks = processStartTicks(pid);
        File files = application.getFilesDir();
        cache = application.getCacheDir();
        // This fixture has only one process. Prune only its own generated state
        // at cold start so repeatedly restarting it cannot accumulate reports.
        pruneGeneratedFiles(files, PREFIX + "[0-9]+\\.json(?:\\.pending)?");
        pruneGeneratedFiles(cache, "aps-live-agent-[0-9]+\\.hprof");
        receipt = new File(files, PREFIX + pid + ".json");
        this.watcher = watcher;
        Executors.newSingleThreadScheduledExecutor()
                .scheduleWithFixedDelay(this::publish, 0, 1, TimeUnit.SECONDS);
    }

    private void publish() {
        final Result snapshot = result.get();
        final int retained = watcher.getRetainedObjectCount();
        try {
            JSONObject data = new JSONObject()
                    .put("protocolVersion", 1)
                    .put("packageName", packageName)
                    .put("processName", processName)
                    .put("pid", pid)
                    .put("startTicks", startTicks)
                    .put("sessionId", sessionId)
                    .put("sequence", ++sequence)
                    .put("status", status(snapshot, retained))
                    .put("retainedCount", retained)
                    .put("report", snapshot.report == null ? JSONObject.NULL : snapshot.report);
            File pending = new File(receipt.getPath() + ".pending");
            try (FileOutputStream out = new FileOutputStream(pending)) {
                Os.chmod(pending.getPath(), 0600);
                out.write(data.toString().getBytes(StandardCharsets.UTF_8));
            }
            // Same directory; readers see either the whole prior update or
            // the whole new update. There is no append-only sensitive log.
            Os.rename(pending.getPath(), receipt.getPath());
            publisherHealthy = true;
        } catch (IOException | ErrnoException | JSONException exception) {
            if (publisherHealthy) {
                Log.w(TAG, "Could not publish the live bridge receipt");
            }
            publisherHealthy = false;
        }
    }

    int retainedCount() {
        return watcher.getRetainedObjectCount();
    }

    boolean isAnalyzing() {
        return "analyzing".equals(result.get().status);
    }

    String displayStatus() {
        int retained = watcher.getRetainedObjectCount();
        return "Status: " + status(result.get(), retained) + " · watched retention candidates: "
                + retained + (publisherHealthy ? "" : " · bridge write unavailable");
    }

    void requestAnalysis() {
        final Result previous = result.get();
        if ("analyzing".equals(previous.status) ||
                !result.compareAndSet(previous, new Result("analyzing", null))) {
            return;
        }
        analyzer.execute(this::analyze);
    }

    private void analyze() {
        File heap = null;
        try {
            if (cache.getUsableSpace() < MAX_HEAP_BYTES) {
                throw new IOException("Low space");
            }
            heap = File.createTempFile("aps-live-agent-", ".hprof", cache);
            // Heap dumping may pause the app. This happens only after the
            // local user presses Capture and analyze heap, never on polling.
            Runtime.getRuntime().gc();
            KeyedWeakReference.setHeapDumpUptimeMillis(SystemClock.uptimeMillis());
            Debug.dumpHprofData(heap.getAbsolutePath());
            if (heap.length() == 0 || heap.length() > MAX_HEAP_BYTES) {
                throw new IOException("Empty heap or exceeds the analysis budget");
            }
            HeapAnalysis analysis = new HeapAnalyzer(step -> {}).analyze(heap,
                    KeyedWeakReferenceFinder.INSTANCE, AndroidReferenceMatchers.getAppDefaults(),
                    true, AndroidObjectInspectors.Companion.getAppDefaults(),
                    AndroidMetadataExtractor.INSTANCE, null);
            if (analysis instanceof HeapAnalysisSuccess) {
                result.set(new Result("completed", SharkProjection.report((HeapAnalysisSuccess) analysis)));
            } else {
                result.set(new Result("failed", null));
            }
        } catch (IOException | JSONException | RuntimeException | OutOfMemoryError exception) {
            result.set(new Result("failed", null));
        } finally {
            if (heap != null && !heap.delete()) {
                Log.w(TAG, "Could not remove a temporary heap");
            }
        }
    }

    private static void pruneGeneratedFiles(File directory, String pattern) {
        File[] stale = directory.listFiles((parent, name) -> name.matches(pattern));
        if (stale != null) {
            for (File path : stale) {
                if (!path.delete()) {
                    Log.w(TAG, "Could not remove old fixture data");
                }
            }
        }
    }

    private static String status(Result snapshot, int retained) {
        return snapshot.status != null ? snapshot.status : retained > 0 ? "retained" : "watching";
    }

    private static long processStartTicks(int pid) throws IOException {
        try (BufferedReader reader = new BufferedReader(new InputStreamReader(
                new FileInputStream("/proc/self/stat"), StandardCharsets.UTF_8))) {
            String stat = reader.readLine();
            if (stat != null && stat.startsWith(pid + " (")) {
                int endComm = stat.lastIndexOf(") ");
                if (endComm > 0) {
                    String[] fields = stat.substring(endComm + 2).split("\\s+");
                    if (fields.length > 19) {
                        long ticks = Long.parseLong(fields[19]);
                        if (ticks > 0) {
                            return ticks;
                        }
                    }
                }
            }
        } catch (NumberFormatException invalid) {
            // Fall through to the same fail-closed status.
        }
        throw new IOException("Cannot read Linux process start identity");
    }

    private static String processName() throws IOException {
        try (FileInputStream stream = new FileInputStream("/proc/self/cmdline")) {
            byte[] name = new byte[256];
            int size = 0;
            while (size < name.length) {
                int value = stream.read();
                if (value == 0 || value == -1) {
                    if (size > 0) {
                        return new String(name, 0, size, StandardCharsets.UTF_8);
                    }
                    break;
                }
                name[size++] = (byte) value;
            }
        }
        throw new IOException("Cannot read Android process name");
    }

    private static final class Result {
        final String status;
        final String report;

        Result(String status, String report) {
            this.status = status;
            this.report = report;
        }
    }
}
