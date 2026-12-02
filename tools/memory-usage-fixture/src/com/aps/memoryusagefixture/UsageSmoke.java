package com.aps.memoryusagefixture;

import android.app.Activity;
import android.app.Instrumentation;
import android.graphics.Bitmap;
import android.os.Bundle;
import android.os.Process;
import android.os.SystemClock;

/** Own-process fixture. Does not request a heap dump or a device trace. */
public final class UsageSmoke extends Instrumentation {
    private static final int MIB = 1024 * 1024;
    private static final int PAYLOAD_BYTES = MIB / 4;
    private static final int MIN_STAGE_MS = 3_000;
    private static final int MAX_STAGE_MS = 60_000;
    private static volatile LargeJavaCache retainedCache;
    private static volatile Bitmap retainedBitmap;
    private Bundle options;

    public static final class LargeJavaCache {
        final byte[][] blocks;

        LargeJavaCache(int bytes) {
            blocks = new byte[bytes / PAYLOAD_BYTES][];
            for (int i = 0; i < blocks.length; i++) {
                byte[] block = new byte[PAYLOAD_BYTES];
                // Fault real pages in; allocation without touching does not
                // necessarily change process residency.
                for (int offset = 0; offset < block.length; offset += 4096) {
                    block[offset] = (byte) (i + 1);
                }
                blocks[i] = block;
            }
        }
    }

    private static native boolean holdNativePages(int bytes);
    private static native void releaseNativePages();

    @Override
    public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        options = arguments;
        start();
    }

    @Override
    public void onStart() {
        Bundle result = new Bundle();
        int code = Activity.RESULT_CANCELED;
        try {
            runOnMainSync(() -> {});
            String scenario = option("scenario", "");
            if (!"java".equals(scenario) && !"native".equals(scenario) && !"bitmap".equals(scenario)) {
                throw new IllegalArgumentException("Select scenario=java|native|bitmap");
            }
            String mode = option("mode", "before");
            if (!"before".equals(mode) && !"after".equals(mode)) {
                throw new IllegalArgumentException("Select mode=before|after");
            }
            int stageMs = Integer.parseInt(option("stageMs", "10000"));
            if (stageMs < MIN_STAGE_MS || stageMs > MAX_STAGE_MS) {
                throw new IllegalArgumentException("stageMs must be within 3000..60000");
            }
            if ("native".equals(scenario)) {
                System.loadLibrary("apsusage");
                nativeLoaded = true;

            }
            boolean before = mode.equals("before");
            milestone("baseline", scenario, mode, 0);
            SystemClock.sleep(stageMs);
            int requestedBytes = allocate(scenario, before);
            milestone("reproduce", scenario, mode, requestedBytes);
            SystemClock.sleep(stageMs);
            release();
            // Collection is requested for repeatability, not assumed complete.
            Runtime.getRuntime().gc();
            milestone("cooldown", scenario, mode, 0);
            SystemClock.sleep(stageMs);
            result.putString("stream", "Completed " + scenario + "/" + mode + "\n");
            code = Activity.RESULT_OK;
        } catch (RuntimeException | LinkageError failure) {
            result.putString("stream", "Fixture failed: " + failure.getClass().getSimpleName()
                    + (failure.getMessage() == null ? "" : ": " + failure.getMessage()) + "\n");
        } finally {
            release();
            finish(code, result);
        }
    }

    private static int allocate(String scenario, boolean before) {
        if ("java".equals(scenario)) {
            int bytes = (before ? 32 : 8) * MIB;
            retainedCache = new LargeJavaCache(bytes);
            return bytes;
        }
        if ("native".equals(scenario)) {
            int bytes = (before ? 32 : 8) * MIB;
            if (!holdNativePages(bytes)) {
                throw new IllegalStateException("Native allocation failed");
            }
            return bytes;
        }
        int width = before ? 3072 : 1536;
        int height = before ? 2048 : 1024;
        Bitmap image = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888);
        // CPU-side pixel storage only; the bitmap is never uploaded to a GPU.
        image.eraseColor(0xff527391);
        retainedBitmap = image;
        return image.getAllocationByteCount();
    }

    private static void release() {
        retainedCache = null;
        Bitmap image = retainedBitmap;
        retainedBitmap = null;
        if (image != null) {
            image.recycle();
        }
        // The native fixture library is optional in the other scenarios.
        if (nativeLoaded) {
            releaseNativePages();
        }
    }

    private static boolean nativeLoaded;

    private void milestone(String stage, String scenario, String mode, int requestedBytes) {
        Bundle data = new Bundle();
        data.putString("stage", stage);
        data.putString("scenario", scenario);
        data.putString("mode", mode);
        data.putInt("pid", Process.myPid());
        data.putLong("elapsedRealtimeMs", SystemClock.elapsedRealtime());
        data.putInt("fixturePayloadBytes", requestedBytes);
        sendStatus(0, data);
    }

    private String option(String key, String fallback) {
        String value = options == null ? null : options.getString(key);
        return value == null ? fallback : value;
    }
}
