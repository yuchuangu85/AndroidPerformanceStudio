package com.aps.memorylivefixture;

import android.app.Application;
import android.content.pm.ApplicationInfo;
import android.util.Log;
import java.io.IOException;
import leakcanary.AppWatcher;

/** The bridge lives only in this controlled test APK. */
public final class FixtureApplication extends Application {
    private LiveMemoryAgent agent;

    @Override
    public void onCreate() {
        super.onCreate();
        if ((getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) == 0) {
            return;
        }
        try {
            agent = new LiveMemoryAgent(this, AppWatcher.INSTANCE.getObjectWatcher());
        } catch (IOException exception) {
            // Never publish a receipt without a verifiable process identity.
            Log.w("ApsMemoryLive", "Cannot initialize the fixture's memory bridge");
        }
    }

    LiveMemoryAgent agent() {
        return agent;
    }
}
