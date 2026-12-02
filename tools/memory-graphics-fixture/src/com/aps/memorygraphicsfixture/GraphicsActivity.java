package com.aps.memorygraphicsfixture;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.opengl.EGL14;
import android.opengl.EGLConfig;
import android.opengl.EGLContext;
import android.opengl.EGLDisplay;
import android.opengl.EGLSurface;
import android.opengl.GLES20;
import android.opengl.GLUtils;
import android.os.Bundle;
import android.os.Trace;
import android.view.AttachedSurfaceControl;
import android.view.Surface;
import android.view.SurfaceControl;
import android.view.View;

import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.FloatBuffer;
import java.security.SecureRandom;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/** Debug-only, one auditable bitmap → GL texture → named Surface chain. */
public final class GraphicsActivity extends Activity {
    private static final int SIZE = 320;
    final String token = newToken();
    private final CountDownLatch ready = new CountDownLatch(1);
    private AttachedSurfaceControl root;
    private SurfaceControl layer;
    private Surface surface;
    private Bitmap image;
    private EGLDisplay display = EGL14.EGL_NO_DISPLAY;
    private EGLSurface window = EGL14.EGL_NO_SURFACE;
    private EGLContext context = EGL14.EGL_NO_CONTEXT;
    private int texture;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        setShowWhenLocked(true);
        setTurnScreenOn(true);
        View view = new View(this);
        view.getViewTreeObserver().registerFrameCommitCallback(() -> {
            root = view.getRootSurfaceControl();
            ready.countDown();
        });
        setContentView(view);
    }

    boolean awaitSurface() {
        try {
            return ready.await(4, TimeUnit.SECONDS) && root != null;
        } catch (InterruptedException failure) {
            Thread.currentThread().interrupt();
            return false;
        }
    }

    void open() {
        if (layer != null || display != EGL14.EGL_NO_DISPLAY) {
            throw new IllegalStateException("Only one resource chain per run");
        }
        decodeImage();
        createSurface();
        initializeEgl();
        uploadTexture();
        submitFrame();
    }

    private void decodeImage() {
        try (InputStream input = getAssets().open("image.png")) {
            BitmapFactory.Options options = new BitmapFactory.Options();
            options.inPreferredConfig = Bitmap.Config.ARGB_8888;
            image = BitmapFactory.decodeStream(input, null, options);
        } catch (IOException error) {
            throw new IllegalStateException("Could not read fixture image", error);
        }
        if (image == null || image.getWidth() != 1024 || image.getHeight() != 1024) {
            throw new IllegalStateException("Fixture image did not decode at its original size");
        }
        record("decode", "decode_image");
    }

    private void createSurface() {
        layer = new SurfaceControl.Builder()
                .setName("APS-Gfx-" + token)
                .setBufferSize(SIZE, SIZE)
                .build();
        SurfaceControl.Transaction reparent = root.buildReparentTransaction(layer);
        if (reparent == null) {
            throw new IllegalStateException("The root SurfaceControl was detached");
        }
        try (SurfaceControl.Transaction change = reparent) {
            change.setVisibility(layer, true).setLayer(layer, 1).apply();
        }
        surface = new Surface(layer);
        if (!surface.isValid()) {
            throw new IllegalStateException("The Surface constructor did not create a producer");
        }
        record("surface_create", "create_surface");
    }

    private void initializeEgl() {
        display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY);
        requireEgl(display != EGL14.EGL_NO_DISPLAY && EGL14.eglInitialize(display, new int[2], 0,
                new int[2], 0), "Initialize EGL");
        int[] cfg = {EGL14.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT,
                EGL14.EGL_SURFACE_TYPE, EGL14.EGL_WINDOW_BIT,
                EGL14.EGL_RED_SIZE, 8, EGL14.EGL_GREEN_SIZE, 8, EGL14.EGL_BLUE_SIZE, 8,
                EGL14.EGL_NONE};
        EGLConfig[] configurations = new EGLConfig[1];
        int[] count = new int[1];
        requireEgl(EGL14.eglChooseConfig(display, cfg, 0, configurations, 0, 1, count, 0)
                && count[0] > 0, "Choose window config");
        context = EGL14.eglCreateContext(display, configurations[0], EGL14.EGL_NO_CONTEXT,
                new int[]{EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE}, 0);
        requireEgl(context != EGL14.EGL_NO_CONTEXT, "Create GLES context");
        window = EGL14.eglCreateWindowSurface(display, configurations[0], surface,
                new int[]{EGL14.EGL_NONE}, 0);
        requireEgl(window != EGL14.EGL_NO_SURFACE, "Create EGL window");
        requireEgl(EGL14.eglMakeCurrent(display, window, window, context), "Bind GLES context");
    }

    private void uploadTexture() {
        int[] id = new int[1];
        GLES20.glGenTextures(1, id, 0);
        texture = id[0];
        if (texture == 0) {
            throw new IllegalStateException("GL did not return a texture ID");
        }
        GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, texture);
        GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_LINEAR);
        GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, GLES20.GL_TEXTURE_MAG_FILTER, GLES20.GL_LINEAR);
        GLUtils.texImage2D(GLES20.GL_TEXTURE_2D, 0, image, 0);
        requireGl("Upload decoded image");
        record("texture_upload", "upload_texture");
    }

    private void submitFrame() {
        int vertex = compile(GLES20.GL_VERTEX_SHADER,
                "attribute vec2 p; attribute vec2 uv; varying vec2 t;"
                        + "void main(){gl_Position=vec4(p,0.0,1.0);t=uv;}");
        int fragment = compile(GLES20.GL_FRAGMENT_SHADER,
                "precision mediump float; varying vec2 t; uniform sampler2D tex;"
                        + "void main(){gl_FragColor=texture2D(tex,t);}");
        int program = GLES20.glCreateProgram();
        GLES20.glAttachShader(program, vertex);
        GLES20.glAttachShader(program, fragment);
        GLES20.glBindAttribLocation(program, 0, "p");
        GLES20.glBindAttribLocation(program, 1, "uv");
        GLES20.glLinkProgram(program);
        int[] linked = new int[1];
        GLES20.glGetProgramiv(program, GLES20.GL_LINK_STATUS, linked, 0);
        if (linked[0] == 0) {
            throw new IllegalStateException(GLES20.glGetProgramInfoLog(program));
        }
        GLES20.glUseProgram(program);
        int sampler = GLES20.glGetUniformLocation(program, "tex");
        GLES20.glUniform1i(sampler, 0);
        GLES20.glViewport(0, 0, SIZE, SIZE);
        FloatBuffer vertices = ByteBuffer.allocateDirect(16 * Float.BYTES)
                .order(ByteOrder.nativeOrder()).asFloatBuffer();
        vertices.put(new float[]{-1, -1, 0, 1, 1, -1, 1, 1, -1, 1, 0, 0, 1, 1, 1, 0});
        vertices.position(0);
        GLES20.glVertexAttribPointer(0, 2, GLES20.GL_FLOAT, false, 16, vertices);
        vertices.position(2);
        GLES20.glVertexAttribPointer(1, 2, GLES20.GL_FLOAT, false, 16, vertices);
        GLES20.glEnableVertexAttribArray(0);
        GLES20.glEnableVertexAttribArray(1);
        GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4);
        requireGl("Draw uploaded texture");
        requireEgl(EGL14.eglSwapBuffers(display, window), "Submit a Surface frame");
        record("surface_submit", "submit_frame");
        GLES20.glDeleteProgram(program);
        GLES20.glDeleteShader(vertex);
        GLES20.glDeleteShader(fragment);
    }

    void close() {
        if (display != EGL14.EGL_NO_DISPLAY) {
            if (context != EGL14.EGL_NO_CONTEXT && EGL14.eglGetCurrentContext().equals(context)
                    && texture != 0) {
                GLES20.glDeleteTextures(1, new int[]{texture}, 0);
            }
            texture = 0;
            EGL14.eglMakeCurrent(display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE,
                    EGL14.EGL_NO_CONTEXT);
            if (window != EGL14.EGL_NO_SURFACE) {
                EGL14.eglDestroySurface(display, window);
                window = EGL14.EGL_NO_SURFACE;
            }
            if (context != EGL14.EGL_NO_CONTEXT) {
                EGL14.eglDestroyContext(display, context);
                context = EGL14.EGL_NO_CONTEXT;
            }
            EGL14.eglTerminate(display);
            display = EGL14.EGL_NO_DISPLAY;
        }
        if (image != null) {
            image.recycle();
            image = null;
        }
        boolean hadProducer = surface != null;
        if (hadProducer) {
            surface.release();
            surface = null;
        }
        if (layer != null) {
            try (SurfaceControl.Transaction change = new SurfaceControl.Transaction()) {
                change.reparent(layer, null).apply();
            } finally {
                layer.release();
                layer = null;
            }
            if (hadProducer) {
                record("surface_destroy", "destroy_surface");
            }
        }
    }

    @Override protected void onDestroy() {
        close();
        super.onDestroy();
    }

    // The versioned IDs denote audited call sites in this fixture, not arbitrary
    // app-supplied source paths. Emit after success; slice duration is not API cost.
    private void record(String operation, String sourceSite) {
        Trace.beginSection("aps.gfx.v1:" + operation + ":" + token + ":" + sourceSite);
        Trace.endSection();
    }

    private static int compile(int type, String source) {
        int shader = GLES20.glCreateShader(type);
        GLES20.glShaderSource(shader, source);
        GLES20.glCompileShader(shader);
        int[] compiled = new int[1];
        GLES20.glGetShaderiv(shader, GLES20.GL_COMPILE_STATUS, compiled, 0);
        if (compiled[0] == 0) {
            throw new IllegalStateException(GLES20.glGetShaderInfoLog(shader));
        }
        return shader;
    }

    private static void requireGl(String operation) {
        int error = GLES20.glGetError();
        if (error != GLES20.GL_NO_ERROR) {
            throw new IllegalStateException(operation + " failed (GL error " + error + ")");
        }
    }

    private static void requireEgl(boolean success, String operation) {
        if (!success) {
            throw new IllegalStateException(operation + " failed (EGL error " + EGL14.eglGetError() + ")");
        }
    }

    private static String newToken() {
        byte[] bytes = new byte[8];
        new SecureRandom().nextBytes(bytes);
        StringBuilder value = new StringBuilder(16);
        for (byte b : bytes) {
            value.append(Character.forDigit((b & 0xff) >>> 4, 16));
            value.append(Character.forDigit(b & 15, 16));
        }
        return value.toString();
    }
}
