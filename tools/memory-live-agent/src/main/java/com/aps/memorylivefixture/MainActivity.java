package com.aps.memorylivefixture;

import android.app.Activity;
import android.content.Intent;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

/** Controls belong to the application. An intent or a desktop read never runs analysis. */
public final class MainActivity extends Activity {
    private final Handler handler = new Handler(Looper.getMainLooper());
    private TextView status;
    private Button analyze;
    private LiveMemoryAgent agent;
    private ExitHistory.Scene currentScene = ExitHistory.Scene.IDLE;
    private TextView exitStatus;
    private Button exportExitHistory;

    @Override
    public void onCreate(Bundle savedState) {
        super.onCreate(savedState);
        final LinearLayout body = new LinearLayout(this);
        body.setOrientation(LinearLayout.VERTICAL);
        int padding = (int) (24 * getResources().getDisplayMetrics().density);
        body.setPadding(padding, padding * 2, padding, padding);
        TextView title = new TextView(this);
        title.setText("APS Memory Live Fixture");
        title.setTextSize(22);
        body.addView(title);
        status = new TextView(this);
        body.addView(status);
        Button held = new Button(this);
        held.setText("Reproduce retained Activity");
        held.setOnClickListener(view -> reproduce(true));
        body.addView(held);
        Button released = new Button(this);
        released.setText("Reproduce released Activity");
        released.setOnClickListener(view -> reproduce(false));
        body.addView(released);
        analyze = new Button(this);
        analyze.setText("Capture and analyze heap");
        analyze.setOnClickListener(view -> {
            if (agent != null) {
                agent.requestAnalysis();
                updateStatus();
            }
        });
        body.addView(analyze);
        addExitControls(body);
        ScrollView scroll = new ScrollView(this);
        scroll.addView(body);
        setContentView(scroll, new ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        agent = ((FixtureApplication) getApplication()).agent();
        updateStatus();
    }

    private void addExitControls(LinearLayout body) {
        exitStatus = new TextView(this);
        body.addView(exitStatus);
        if (Build.VERSION.SDK_INT < 30) {
            exitStatus.setText("Exit history requires Android 11 or later.");
            return;
        }
        exitStatus.setText("Exit history: no automatic collection or upload.");
        Button mark = new Button(this);
        mark.setText("Mark current scene for a future exit");
        mark.setOnClickListener(view -> {
            try {
                ExitHistory.mark(this, currentScene, agent == null ? null : agent.retainedCount());
                exitStatus.setText("Marked " + currentScene.token + " for a future exit of this process.");
            } catch (Exception error) {
                exitStatus.setText("Could not mark scene. Android may throttle repeated updates.");
            }
        });
        body.addView(mark);
        Button clear = new Button(this);
        clear.setText("Clear future exit context");
        clear.setOnClickListener(view -> {
            try {
                ExitHistory.clear(this);
                exitStatus.setText("Cleared this process's future context; existing exits are unchanged.");
            } catch (Exception error) {
                exitStatus.setText("Could not clear future exit context.");
            }
        });
        body.addView(clear);
        exportExitHistory = new Button(this);
        exportExitHistory.setText("Export recent exits to private JSON");
        exportExitHistory.setOnClickListener(view -> {
            exportExitHistory.setEnabled(false);
            exitStatus.setText("Reading Android exit history…");
            new Thread(() -> {
                String message;
                try {
                    int count = ExitHistory.export(getApplicationContext());
                    message = "Exported " + count + " Android exit records to " + ExitHistory.FILE + ".";
                } catch (Exception error) {
                    message = "Could not export Android exit history; any prior export is unchanged.";
                }
                final String result = message;
                runOnUiThread(() -> {
                    if (!isDestroyed()) {
                        exitStatus.setText(result);
                        exportExitHistory.setEnabled(true);
                    }
                });
            }, "aps-exit-history").start();
        });
        body.addView(exportExitHistory);
    }

    @Override
    protected void onStart() {
        super.onStart();
        handler.post(refresh);
    }

    @Override
    protected void onStop() {
        handler.removeCallbacks(refresh);
        super.onStop();
    }

    private final Runnable refresh = new Runnable() {
        @Override
        public void run() {
            updateStatus();
            handler.postDelayed(this, 500);
        }
    };

    private void updateStatus() {
        analyze.setEnabled(agent != null && !agent.isAnalyzing());
        status.setText(agent == null ? "Live bridge unavailable" : agent.displayStatus());
    }

    private void reproduce(boolean hold) {
        // Clearing the example field doesn't assert collection; use a fresh process
        // when measuring the negative control.
        if (!hold) {
            ScreenActivity.retainedScreen = null;
        }
        currentScene = hold ? ExitHistory.Scene.RETAINED : ExitHistory.Scene.RELEASED;
        startActivity(new Intent(this, ScreenActivity.class).putExtra("hold", hold));
    }
}
