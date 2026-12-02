package com.aps.jvmti.fixture;

import android.app.Activity;
import android.os.Bundle;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicBoolean;

/** Local one-shot controls; launching the activity alone never records or attaches. */
public final class MainActivity extends Activity {
    private final AtomicBoolean cancelled = new AtomicBoolean();
    private final Button[] modes = new Button[Experiment.Mode.values().length];
    private TextView status;

    @Override public void onCreate(Bundle savedInstance) {
        super.onCreate(savedInstance);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(32, 32, 32, 32);
        setContentView(root);
        status = new TextView(this);
        status.setText("Explicit, one-shot JVMTI lab. Choose one mode; use a fresh fixture process for each repeat.");
        root.addView(status);
        for (Experiment.Mode mode : Experiment.Mode.values()) {
            Button button = new Button(this);
            modes[mode.ordinal()] = button;
            button.setText(mode.token);
            button.setOnClickListener(view -> start(mode));
            root.addView(button);
        }
        Button stop = new Button(this);
        stop.setText("Cancel recording");
        stop.setOnClickListener(view -> cancelled.set(true));
        root.addView(stop);
    }

    private void start(Experiment.Mode mode) {
        if (!hasWindowFocus()) {
            return;
        }
        for (Button button : modes) {
            button.setEnabled(false);
        }
        status.setText("Running " + mode.token);
        new Thread(() -> {
            String message;
            try {
                String nonce = UUID.randomUUID().toString().replace("-", "");
                Experiment.run(getApplicationContext(), this, mode, Experiment.DEFAULT_BATCHES,
                        Experiment.DEFAULT_PER_BATCH, Experiment.DEFAULT_BUDGET, nonce, cancelled);
                message = "Saved private report: " + Experiment.REPORT_FILE;
            } catch (Exception | LinkageError failure) {
                message = "Run did not complete. Use a fresh fixture process and retry.";
            }
            String summary = message;
            runOnUiThread(() -> status.setText(summary));
        }, "aps-jvmti-fixture").start();
    }

    @Override public void onStop() {
        cancelled.set(true);
        super.onStop();
    }
}
