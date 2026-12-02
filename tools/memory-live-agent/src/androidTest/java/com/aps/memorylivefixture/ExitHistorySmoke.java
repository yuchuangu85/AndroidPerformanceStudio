package com.aps.memorylivefixture;

import android.content.Context;
import android.os.Build;
import android.os.Process;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.nio.charset.StandardCharsets;
import org.json.JSONArray;
import org.json.JSONObject;

/** Optional fixture-only checks; no production hook and no remote exit trigger. */
final class ExitHistorySmoke {
    private ExitHistorySmoke() {}

    static String run(Context context, String mode, String priorPid) throws Exception {
        require(Build.VERSION.SDK_INT >= 30, "Requires Android 11 or later");
        byte[] stamp = ExitHistory.encode(12, ExitHistory.Scene.RETAINED, 0);
        ExitHistory.Stamp decoded = ExitHistory.decode(stamp);
        require(decoded != null && decoded.version == 12 && decoded.scene == ExitHistory.Scene.RETAINED
                && decoded.retainedCandidates != null && decoded.retainedCandidates == 0,
                "Exit stamp does not round-trip");
        require(ExitHistory.decode(null) == null && ExitHistory.decode(new byte[128]) == null,
                "Accepted unknown or malformed stamp");
        require(ExitHistory.memoryValue(0) == JSONObject.NULL
                && Long.valueOf(1024).equals(ExitHistory.memoryValue(1024)),
                "Missing memory and observed memory must stay separate");

        if ("mark".equals(mode)) {
            // Test-only equivalent of an explicit UI mark.
            ExitHistory.mark(context, ExitHistory.Scene.RETAINED, 2);
            return "Marked fixture process PID " + Process.myPid();
        }
        require("export".equals(mode), "Only mark or export are supported");
        int count = ExitHistory.export(context);
        File file = new File(context.getFilesDir(), ExitHistory.FILE);
        require(file.length() > 0 && file.length() <= 64 * 1024, "Private export length invalid");
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        try (FileInputStream in = new FileInputStream(file)) {
            byte[] buffer = new byte[4096];
            for (int read; (read = in.read(buffer)) != -1; ) {
                require(bytes.size() <= 64 * 1024 - read, "Private export exceeds budget");
                bytes.write(buffer, 0, read);
            }
        }
        JSONObject report = new JSONObject(new String(bytes.toByteArray(), StandardCharsets.UTF_8));
        require("aps-memory-exit-history".equals(report.getString("format"))
                && report.getInt("schemaVersion") == 1
                && context.getPackageName().equals(report.getString("packageName"))
                && report.getInt("androidApi") == Build.VERSION.SDK_INT
                && report.getLong("producerVersionCode") > 0
                && report.getInt("requestedRecords") == ExitHistory.LIMIT,
                "Invalid export metadata");
        JSONArray rows = report.getJSONArray("records");
        require(rows.length() == count && count <= ExitHistory.LIMIT, "Invalid row count");
        int expectedPid = priorPid == null ? 0 : Integer.parseInt(priorPid);
        boolean foundTaggedPid = false;
        for (int i = 0; i < rows.length(); i++) {
            JSONObject row = rows.getJSONObject(i);
            require(row.length() == 10
                    && row.getInt("pid") > 0
                    && row.getLong("timestampMs") > 0
                    && row.getInt("reasonCode") >= 0
                    && (row.isNull("pssKiB") || row.getLong("pssKiB") > 0)
                    && (row.isNull("rssKiB") || row.getLong("rssKiB") > 0),
                    "Export contains unsupported or missing row fields");
            if (expectedPid == row.getInt("pid")) {
                foundTaggedPid |= "retained_activity".equals(row.optString("scene"))
                        && row.getInt("retainedCandidateCount") == 2
                        && row.getLong("observedVersionCode") == report.getLong("producerVersionCode");
            }
        }
        require(expectedPid == 0 || foundTaggedPid, "Prior tagged process not in Android's record buffer");
        return "Validated " + count + " private ApplicationExitInfo rows"
                + (foundTaggedPid ? " including prior tagged fixture process" : "");
    }

    private static void require(boolean condition, String message) {
        if (!condition) {
            throw new IllegalStateException(message);
        }
    }
}
