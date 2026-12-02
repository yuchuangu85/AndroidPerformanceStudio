package com.aps.memorylivefixture;

import android.app.Activity;
import android.os.Bundle;
import android.widget.TextView;

/** One known local test case: a destroyed Activity retained via a static field. */
public final class ScreenActivity extends Activity {
    static ScreenActivity retainedScreen;
    private final byte[] payload = new byte[2 * 1024 * 1024];

    @Override
    protected void onCreate(Bundle savedState) {
        super.onCreate(savedState);
        payload[0] = 1;
        if (getIntent().getBooleanExtra("hold", false)) {
            retainedScreen = this;
        }
        TextView view = new TextView(this);
        view.setText("Finishing test Activity");
        setContentView(view);
        view.post(this::finish);
    }
}
