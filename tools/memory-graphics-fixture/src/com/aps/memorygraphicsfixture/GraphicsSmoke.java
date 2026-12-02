package com.aps.memorygraphicsfixture;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Intent;
import android.os.Bundle;
import android.os.Process;
import android.os.SystemClock;
import android.os.Trace;

import java.util.concurrent.atomic.AtomicReference;

public final class GraphicsSmoke extends Instrumentation {
    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int code = Activity.RESULT_CANCELED;
        GraphicsActivity activity = null;
        try {
            if (!Trace.isEnabled()) {
                throw new IllegalStateException("Start the fixture Perfetto capture first");
            }
            Intent intent = new Intent(getTargetContext(), GraphicsActivity.class)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            activity = (GraphicsActivity) startActivitySync(intent);
            final GraphicsActivity scene = activity;
            if (!scene.awaitSurface()) {
                throw new IllegalStateException("Fixture window never acquired a SurfaceControl");
            }
            onUi(scene::open);
            SystemClock.sleep(3000);
            onUi(scene::close);
            SystemClock.sleep(850);
            result.putString("stream", "Completed graphics fixture: token=" + scene.token
                    + " pid=" + Process.myPid() + "\n");
            code = Activity.RESULT_OK;
        } catch (RuntimeException failure) {
            result.putString("stream", "Fixture failed: " + failure + "\n");
        } finally {
            if (activity != null) {
                final GraphicsActivity scene = activity;
                runOnMainSync(scene::finish);
            }
            finish(code, result);
        }
    }

    private void onUi(Runnable action) {
        AtomicReference<RuntimeException> failure = new AtomicReference<>();
        runOnMainSync(() -> {
            try {
                action.run();
            } catch (RuntimeException error) {
                failure.set(error);
            }
        });
        if (failure.get() != null) {
            throw failure.get();
        }
    }
}
