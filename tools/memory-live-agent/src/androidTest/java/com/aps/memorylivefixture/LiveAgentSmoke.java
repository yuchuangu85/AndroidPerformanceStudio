package com.aps.memorylivefixture;

import android.app.Activity;
import android.app.Instrumentation;
import android.os.Bundle;
import android.os.Process;
import android.os.SystemClock;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.lang.ref.WeakReference;
import java.nio.charset.StandardCharsets;
import leakcanary.AppWatcher;
import org.json.JSONArray;
import org.json.JSONObject;

/** Test-only runner: exercises the real watcher, heap dump, Shark, and receipt without unlocking. */
public final class LiveAgentSmoke extends Instrumentation {
    private static final long POLL_MS = 250;
    // A real static GC root path connects this controlled object to the report.
    private static volatile HeldPayload smokeHold;
    private Bundle arguments;

    @Override
    public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        this.arguments = arguments;
        start();
    }

    @Override
    public void onStart() {
        Bundle result = new Bundle();
        try {
            // Instrumentation starts before Application.onCreate returns.
            runOnMainSync(() -> {});
            String exitMode = arguments == null ? null : arguments.getString("exitHistory");
            if (exitMode != null) {
                String outcome = ExitHistorySmoke.run(getTargetContext(), exitMode,
                        arguments.getString("priorPid"));
                result.putString("stream", "\n" + outcome + "\n");
                finish(Activity.RESULT_OK, result);
                return;
            }
            FixtureApplication app = (FixtureApplication) getTargetContext().getApplicationContext();
            require(app.agent() != null, "Fixture did not initialize its debug agent");
            File receipt = new File(app.getFilesDir(), "aps-memory-agent-v1-" + Process.myPid() + ".json");
            JSONObject first = await(receipt, 10_000, r -> r.getLong("sequence") > 0);
            long firstSequence = first.getLong("sequence");
            JSONObject fresh = await(receipt, 10_000, r -> r.getLong("sequence") > firstSequence);
            require(first.getString("sessionId").equals(fresh.getString("sessionId")),
                    "Heartbeat session changed");
            require(first.getInt("pid") == Process.myPid(), "PID did not match runner");
            require(first.getLong("startTicks") > 0, "Missing process start identity");

            smokeHold = new HeldPayload();
            AppWatcher.INSTANCE.getObjectWatcher().expectWeaklyReachable(smokeHold, "APS smoke held");
            WeakReference<ReleasedPayload> released = watchReleased();
            long releaseDeadline = SystemClock.elapsedRealtime() + 10_000;
            while (released.get() != null && SystemClock.elapsedRealtime() < releaseDeadline) {
                Runtime.getRuntime().gc();
                SystemClock.sleep(POLL_MS);
            }
            require(released.get() == null, "Released control did not clear");
            JSONObject retained = await(receipt, 12_000, r -> "retained".equals(r.getString("status"))
                    && r.getInt("retainedCount") > 0 && r.isNull("report"));
            publishMilestone("retained", retained);
            SystemClock.sleep(delay("beforeAnalysisMs", 7_000));

            // The normal APK has no automation intent or command endpoint.
            // This packaged test explicitly calls the same method as its UI button.
            runOnMainSync(app.agent()::requestAnalysis);
            JSONObject completed = await(receipt, 90_000, r -> {
                String status = r.getString("status");
                return "completed".equals(status) || "failed".equals(status);
            });
            require("completed".equals(completed.getString("status")), "Real Shark analysis failed");
            require(retained.getString("sessionId").equals(completed.getString("sessionId")),
                    "Report arrived from a different session");
            require(completed.getLong("sequence") > retained.getLong("sequence"),
                    "Completed report did not advance sequence");

            JSONObject report = new JSONObject(completed.getString("report"));
            require("aps-shark-report".equals(report.getString("format"))
                    && report.getInt("schemaVersion") == 1
                    && "Shark".equals(report.getString("producer"))
                    && "2.14".equals(report.getString("producerVersion")), "Wrong report schema or producer");
            JSONArray findings = report.getJSONArray("findings");
            JSONObject coverage = report.getJSONObject("coverage");
            require(findings.length() == coverage.getInt("findingsIncluded")
                    && coverage.getInt("findingsTotal") >= findings.length(), "Invalid coverage");
            boolean heldPresent = false;
            boolean fieldPresent = false;
            for (int i = 0; i < findings.length(); i++) {
                JSONObject finding = findings.getJSONObject(i);
                String className = finding.getString("className");
                require(!ReleasedPayload.class.getName().equals(className), "Released control was reported");
                if (HeldPayload.class.getName().equals(className)) {
                    heldPresent = true;
                    JSONArray chain = finding.getJSONArray("chain");
                    for (int j = 0; j < chain.length(); j++) {
                        fieldPresent |= "smokeHold".equals(chain.getJSONObject(j).optString("fieldName"));
                    }
                }
            }
            require(heldPresent && fieldPresent, "Missing held control or its observed holding field");
            publishMilestone("completed", completed);
            SystemClock.sleep(delay("keepAliveMs", 10_000));
            result.putString("stream", "\nLive Agent: held object and field observed; released control absent.\n");
            finish(Activity.RESULT_OK, result);
        } catch (Exception exception) {
            result.putString("stream", "\nFixture smoke failed: " + exception.getMessage() + "\n");
            finish(Activity.RESULT_CANCELED, result);
        } finally {
            smokeHold = null;
        }
    }

    private long delay(String key, long defaultValue) {
        String value = arguments == null ? null : arguments.getString(key);
        return value == null ? defaultValue : Math.max(0, Math.min(60_000, Long.parseLong(value)));
    }

    private void publishMilestone(String status, JSONObject receipt) throws Exception {
        Bundle values = new Bundle();
        values.putString("status", status);
        values.putInt("pid", receipt.getInt("pid"));
        values.putLong("sequence", receipt.getLong("sequence"));
        sendStatus(0, values);
    }

    private static WeakReference<ReleasedPayload> watchReleased() {
        ReleasedPayload object = new ReleasedPayload();
        AppWatcher.INSTANCE.getObjectWatcher().expectWeaklyReachable(object, "APS smoke released");
        return new WeakReference<>(object);
    }

    private static JSONObject await(File receipt, long timeoutMs, Ready ready) throws Exception {
        long deadline = SystemClock.elapsedRealtime() + timeoutMs;
        while (SystemClock.elapsedRealtime() < deadline) {
            try (FileInputStream input = new FileInputStream(receipt)) {
                ByteArrayOutputStream bytes = new ByteArrayOutputStream();
                byte[] buffer = new byte[4096];
                for (int read; (read = input.read(buffer)) != -1; ) {
                    require(bytes.size() <= 512 * 1024 - read, "Receipt exceeded test bounds");
                    bytes.write(buffer, 0, read);
                }
                JSONObject data = new JSONObject(new String(bytes.toByteArray(), StandardCharsets.UTF_8));
                if (ready.check(data)) {
                    return data;
                }
            } catch (IOException notPublishedYet) {
                // It is valid for the first process-owned receipt not to exist yet.
            }
            SystemClock.sleep(POLL_MS);
        }
        throw new IOException("Timed out waiting for expected heartbeat or report");
    }

    private static void require(boolean condition, String error) {
        if (!condition) {
            throw new IllegalStateException(error);
        }
    }

    private interface Ready {
        boolean check(JSONObject data) throws Exception;
    }

    private static final class HeldPayload {
        final byte[] bytes = new byte[128 * 1024];
    }

    private static final class ReleasedPayload {
        final byte[] bytes = new byte[128 * 1024];
    }
}
