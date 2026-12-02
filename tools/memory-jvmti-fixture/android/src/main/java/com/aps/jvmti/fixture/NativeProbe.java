package com.aps.jvmti.fixture;

/** Deliberately fixture-private; there is no target/attach transport API. */
final class NativeProbe {
    static {
        // Also used in the uninstrumented baseline so all modes invoke AllocObject.
        System.loadLibrary("apsjvmti");
    }

    private NativeProbe() {}

    static void load() {}
    static native String start(int mode, Class<?>[] types, int eventBudget);
    static native Object newJni(Class<?> clazz);
    static native String stop();
}
