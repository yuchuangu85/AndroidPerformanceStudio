#include <jni.h>
#include <stddef.h>
#include <stdlib.h>

static unsigned char *held_pages;

/* Keep an auditable, distinct allocation frame in the original ELF. */
__attribute__((noinline)) static unsigned char *allocate_fixture_native_pages(size_t size) {
    unsigned char *bytes = malloc(size);
    if (!bytes) {
        return NULL;
    }
    volatile unsigned char *touch = bytes;
    for (size_t i = 0; i < size; i += 4096) {
        touch[i] = (unsigned char)(i / 4096u);
    }
    touch[size - 1] = 1;
    return bytes;
}

JNIEXPORT jboolean JNICALL
Java_com_aps_memoryusagefixture_UsageSmoke_holdNativePages(JNIEnv *env, jclass clazz, jint bytes) {
    (void)env;
    (void)clazz;
    if (held_pages || bytes <= 0 || bytes > 32 * 1024 * 1024) {
        return JNI_FALSE;
    }
    held_pages = allocate_fixture_native_pages((size_t)bytes);
    return held_pages ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT void JNICALL
Java_com_aps_memoryusagefixture_UsageSmoke_releaseNativePages(JNIEnv *env, jclass clazz) {
    (void)env;
    (void)clazz;
    free(held_pages);
    held_pages = NULL;
}
