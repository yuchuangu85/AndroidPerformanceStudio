package com.aps.jvmti.fixture;

import android.app.Activity;
import android.app.Instrumentation;
import android.app.KeyguardManager;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.os.PowerManager;
import java.util.concurrent.atomic.AtomicBoolean;

/** A bounded, headless-by-default, self-targeted test component. */
public final class AllocationSmoke extends Instrumentation {
    private Bundle arguments;

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        this.arguments = arguments;
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        Activity activity = null;
        int exit = Activity.RESULT_CANCELED;
        try {
            // Instrumentation can begin before the application main-looper is ready.
            runOnMainSync(() -> {});
            Context context = getTargetContext();
            String framesArg = arg("frames", "false");
            if (!"true".equals(framesArg) && !"false".equals(framesArg)) {
                throw new IllegalArgumentException("frames must be true or false");
            }
            if ("true".equals(framesArg)) {
                PowerManager power = context.getSystemService(PowerManager.class);
                KeyguardManager keyguard = context.getSystemService(KeyguardManager.class);
                if (power == null || !power.isInteractive() || keyguard == null || keyguard.isKeyguardLocked()) {
                    throw new IllegalStateException("Frame test requires an already visible unlocked screen; choose headless instead");
                }
                activity = startActivitySync(new Intent(context, MainActivity.class)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
                final Activity visible = activity;
                AtomicBoolean hasFocus = new AtomicBoolean();
                long end = android.os.SystemClock.elapsedRealtime() + 5_000;
                while (android.os.SystemClock.elapsedRealtime() < end && !hasFocus.get()) {
                    runOnMainSync(() -> hasFocus.set(visible.hasWindowFocus()));
                    if (!hasFocus.get()) {
                        android.os.SystemClock.sleep(100);
                    }
                }
                if (!hasFocus.get()) {
                    throw new IllegalStateException("The fixture window did not become visible");
                }
            }
            String report = Experiment.run(context, activity,
                    Experiment.Mode.parse(arg("mode", "")),
                    integer("batches", Experiment.DEFAULT_BATCHES),
                    integer("perBatch", Experiment.DEFAULT_PER_BATCH),
                    integer("budget", Experiment.DEFAULT_BUDGET),
                    arg("runNonce", ""),
                    new AtomicBoolean()).toString();
            result.putString("report", report);
            exit = Activity.RESULT_OK;
        } catch (Exception | LinkageError failure) {
            String message = failure.getMessage();
            StackTraceElement[] frames = failure.getStackTrace();
            String location = frames.length == 0 ? "" :
                    " (" + frames[0].getClassName() + "." + frames[0].getMethodName() + ")";
            String description = failure.getClass().getSimpleName() + location
                    + (message == null ? "" : ": " + message.replaceAll("[\\p{Cntrl}]", " "));
            result.putString("stream", "APS JVMTI fixture failed: "
                    + description.substring(0, Math.min(description.length(), 320)) + "\n");
        } finally {
            if (activity != null) {
                final Activity launched = activity;
                runOnMainSync(launched::finish);
            }
            finish(exit, result);
        }
    }

    private String arg(String key, String fallback) {
        if (arguments == null) {
            return fallback;
        }
        String value = arguments.getString(key);
        return value == null ? fallback : value;
    }

    private int integer(String key, int fallback) {
        return Integer.parseInt(arg(key, Integer.toString(fallback)));
    }
}
