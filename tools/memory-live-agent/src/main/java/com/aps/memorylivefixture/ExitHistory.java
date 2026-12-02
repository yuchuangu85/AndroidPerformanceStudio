package com.aps.memorylivefixture;

import android.app.ActivityManager;
import android.app.ApplicationExitInfo;
import android.content.Context;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.Process;
import android.system.ErrnoException;
import android.system.Os;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Debug fixture's explicitly requested, private ApplicationExitInfo projection.
 *
 * No exit is initiated here. The OS owns its finite history and the sampled
 * memory values; metadata is only decoded from this fixture's tiny stamp.
 */
final class ExitHistory {
    static final String FILE = "aps-memory-exit-history.json";
    static final int LIMIT = 32;
    private static final int STAMP_MAGIC = 0x41505358; // APSX
    private static final byte STAMP_VERSION = 1;
    private static final int STAMP_BYTES = Integer.BYTES + 2 + Long.BYTES + Integer.BYTES;
    private static final int MAX_EXPORT_BYTES = 64 * 1024;

    enum Scene {
        IDLE(1, "fixture_idle"),
        RETAINED(2, "retained_activity"),
        RELEASED(3, "released_activity");

        final int id;
        final String token;

        Scene(int id, String token) {
            this.id = id;
            this.token = token;
        }
    }

    private ExitHistory() {}

    /** Explicit opt-in for this process. Replaces, rather than appends, the latest stamp. */
    static void mark(Context context, Scene scene, Integer retainedCandidates)
            throws IOException, PackageManager.NameNotFoundException {
        requireApi();
        manager(context).setProcessStateSummary(
                encode(producerVersion(context), scene, retainedCandidates));
    }

    static void clear(Context context) throws IOException {
        requireApi();
        manager(context).setProcessStateSummary(null);
    }

    /** Only called after the user requests export; changes just one private local file. */
    static int export(Context context)
            throws IOException, PackageManager.NameNotFoundException, JSONException, ErrnoException {
        requireApi();
        String packageName = context.getPackageName();
        int uid = Process.myUid();
        JSONArray records = new JSONArray();
        for (ApplicationExitInfo record :
                manager(context).getHistoricalProcessExitReasons(packageName, 0, LIMIT)) {
            if (records.length() >= LIMIT) {
                break;
            }
            // Android can include a bound external service. Exclude external
            // defining UIDs; isolated processes defined by this app may remain.
            if (record.getPackageUid() != uid || record.getDefiningUid() != uid
                    || record.getPid() <= 0 || record.getTimestamp() <= 0
                    || record.getReason() < 0 || !validProcess(record.getProcessName())) {
                continue;
            }
            Stamp stamp = decode(record.getProcessStateSummary());
            records.put(new JSONObject()
                    .put("processName", record.getProcessName())
                    .put("pid", record.getPid())
                    .put("timestampMs", record.getTimestamp())
                    .put("reasonCode", record.getReason())
                    .put("status", record.getStatus())
                    .put("pssKiB", memoryValue(record.getPss()))
                    .put("rssKiB", memoryValue(record.getRss()))
                    .put("observedVersionCode", stamp == null ? JSONObject.NULL : stamp.version)
                    .put("scene", stamp == null ? JSONObject.NULL : stamp.scene.token)
                    .put("retainedCandidateCount",
                            stamp == null || stamp.retainedCandidates == null
                                    ? JSONObject.NULL : stamp.retainedCandidates));
        }
        JSONObject export = new JSONObject()
                .put("format", "aps-memory-exit-history")
                .put("schemaVersion", 1)
                .put("packageName", packageName)
                .put("producerVersionCode", producerVersion(context))
                .put("exportedAtMs", System.currentTimeMillis())
                .put("androidApi", Build.VERSION.SDK_INT)
                .put("lowMemoryKillReportSupported", ActivityManager.isLowMemoryKillReportSupported())
                .put("requestedRecords", LIMIT)
                .put("records", records);
        byte[] bytes = export.toString().getBytes(StandardCharsets.UTF_8);
        if (bytes.length > MAX_EXPORT_BYTES) {
            throw new IOException("Exit history projection is too large");
        }
        File out = new File(context.getFilesDir(), FILE);
        File temp = File.createTempFile("aps-exit-history-", ".pending", context.getCacheDir());
        try {
            // Internal cache and files directories share this application's
            // filesystem; atomic rename leaves the prior complete export on error.
            try (FileOutputStream stream = new FileOutputStream(temp)) {
                Os.chmod(temp.getAbsolutePath(), 0600);
                stream.write(bytes);
            }
            Os.rename(temp.getAbsolutePath(), out.getAbsolutePath());
        } finally {
            // After rename temp no longer exists; otherwise discard our own stage.
            temp.delete();
        }
        return records.length();
    }

    static Object memoryValue(long value) {
        // ApplicationExitInfo uses 0 when the system had not obtained a sample.
        return value > 0 ? Long.valueOf(value) : JSONObject.NULL;
    }

    static byte[] encode(long version, Scene scene, Integer retainedCandidates) {
        if (version <= 0 || (retainedCandidates != null && retainedCandidates < 0)) {
            throw new IllegalArgumentException("Invalid exit stamp");
        }
        return ByteBuffer.allocate(STAMP_BYTES)
                .putInt(STAMP_MAGIC)
                .put(STAMP_VERSION)
                .putLong(version)
                .put((byte) scene.id)
                .putInt(retainedCandidates == null ? -1 : retainedCandidates)
                .array();
    }

    static Stamp decode(byte[] value) {
        if (value == null || value.length != STAMP_BYTES) {
            return null;
        }
        ByteBuffer input = ByteBuffer.wrap(value);
        if (input.getInt() != STAMP_MAGIC || input.get() != STAMP_VERSION) {
            return null;
        }
        long version = input.getLong();
        int sceneId = input.get();
        int count = input.getInt();
        if (version <= 0 || count < -1) {
            return null;
        }
        for (Scene scene : Scene.values()) {
            if (scene.id == sceneId) {
                return new Stamp(version, scene, count == -1 ? null : count);
            }
        }
        return null;
    }

    static final class Stamp {
        final long version;
        final Scene scene;
        final Integer retainedCandidates;

        Stamp(long version, Scene scene, Integer retainedCandidates) {
            this.version = version;
            this.scene = scene;
            this.retainedCandidates = retainedCandidates;
        }
    }

    private static boolean validProcess(String name) {
        return name != null && !name.isEmpty() && name.length() <= 256
                && name.matches("[A-Za-z0-9_.:]+");
    }

    @SuppressWarnings("deprecation") // API 30+ fixture still supports API 24 elsewhere.
    private static long producerVersion(Context context) throws PackageManager.NameNotFoundException {
        return context.getPackageManager().getPackageInfo(context.getPackageName(), 0)
                .getLongVersionCode();
    }

    private static ActivityManager manager(Context context) throws IOException {
        ActivityManager manager = context.getSystemService(ActivityManager.class);
        if (manager == null) {
            throw new IOException("Activity service not available");
        }
        return manager;
    }

    private static void requireApi() throws IOException {
        if (Build.VERSION.SDK_INT < 30) {
            throw new IOException("Exit history requires Android 11 or later");
        }
    }
}
