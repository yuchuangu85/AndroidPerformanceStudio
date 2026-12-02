package com.aps.diagnosticfixture;

import android.app.Activity;
import android.os.Bundle;
import android.util.Log;

/** A controlled positive case; the hold=false control does not write the field. */
public final class ScreenActivity extends Activity {
    static ScreenActivity retainedScreen;
    private final byte[] payload = new byte[2 * 1024 * 1024];

    @Override
    public void onCreate(Bundle state) {
        super.onCreate(state);
        payload[0] = 1;
        if (getIntent().getBooleanExtra("hold", false)) {
            retainedScreen = this;
        }
        getWindow().getDecorView().post(this::finish);
    }

    @Override
    public void onDestroy() {
        super.onDestroy();
        Log.i("ApsMemoryFixture", "Screen destroyed; hold=" +
                getIntent().getBooleanExtra("hold", false));
    }
}
