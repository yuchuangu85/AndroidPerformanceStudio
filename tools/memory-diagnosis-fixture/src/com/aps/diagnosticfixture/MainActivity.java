package com.aps.diagnosticfixture;

import android.app.Activity;
import android.os.Bundle;

/** One launcher process. Repeatedly open the child, then wait for its finish. */
public final class MainActivity extends Activity {
    @Override
    public void onCreate(Bundle state) {
        super.onCreate(state);
        FixtureActions.openChild(this);
    }

    @Override
    public void onNewIntent(android.content.Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        FixtureActions.openChild(this);
    }
}
