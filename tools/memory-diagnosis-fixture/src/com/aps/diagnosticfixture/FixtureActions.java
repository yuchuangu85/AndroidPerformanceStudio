package com.aps.diagnosticfixture;

import android.app.Activity;
import android.content.Intent;

final class FixtureActions {
    static void openChild(Activity caller) {
        Intent launch = new Intent(caller, ScreenActivity.class);
        launch.putExtra("hold", caller.getIntent().getBooleanExtra("hold", false));
        caller.startActivity(launch);
    }
}
