package com.parycr.server;

import android.graphics.Rect;
import android.hardware.display.VirtualDisplay;
import android.os.IBinder;
import android.view.Surface;

import java.lang.reflect.Method;

/**
 * Non-root display capture using {@code DisplayManager.createVirtualDisplay()} with reflective
 * {@code SurfaceControl} fallback. Avoids intermediate GL filter passes when unrotated.
 */
public final class DisplayCapture {
    private static final int VIRTUAL_DISPLAY_FLAG_PUBLIC = 1 << 0;
    private static final int VIRTUAL_DISPLAY_FLAG_PRESENTATION = 1 << 1;

    private VirtualDisplay virtualDisplay;
    private IBinder legacyDisplayToken;

    public int[] queryDisplaySizeAndRotation(int displayId) {
        try {
            Class<?> dmg = Class.forName("android.hardware.display.DisplayManagerGlobal");
            Object instance = dmg.getMethod("getInstance").invoke(null);
            Object info = dmg.getMethod("getDisplayInfo", int.class).invoke(instance, displayId);
            if (info != null) {
                int w = info.getClass().getField("logicalWidth").getInt(info);
                int h = info.getClass().getField("logicalHeight").getInt(info);
                int rot = info.getClass().getField("rotation").getInt(info);
                if (w > 0 && h > 0) {
                    return new int[] {w, h, rot};
                }
            }
        } catch (ReflectiveOperationException ignored) {
            // Fall through to default size.
        }
        return new int[] {1080, 1920, 0};
    }

    public void attachSurface(int width, int height, Surface surface) throws ReflectiveOperationException {
        try {
            Class<?> dmClass = Class.forName("android.hardware.display.DisplayManager");
            Method create = dmClass.getMethod(
                    "createVirtualDisplay",
                    String.class,
                    int.class,
                    int.class,
                    int.class,
                    Surface.class);
            virtualDisplay = (VirtualDisplay) create.invoke(
                    null, "parycr", width, height, 0, surface);
            if (virtualDisplay != null) {
                return;
            }
        } catch (ReflectiveOperationException ignored) {
            // Fall back to SurfaceControl on older or restricted builds.
        }

        Class<?> scClass = Class.forName("android.view.SurfaceControl");
        Method createDisplay = scClass.getMethod("createDisplay", String.class, boolean.class);
        IBinder token = (IBinder) createDisplay.invoke(null, "parycr", false);
        Rect rect = new Rect(0, 0, width, height);
        scClass.getMethod("openTransaction").invoke(null);
        try {
            scClass.getMethod("setDisplaySurface", IBinder.class, Surface.class)
                    .invoke(null, token, surface);
            scClass.getMethod("setDisplayProjection", IBinder.class, int.class, Rect.class, Rect.class)
                    .invoke(null, token, 0, rect, rect);
            scClass.getMethod("setDisplayLayerStack", IBinder.class, int.class)
                    .invoke(null, token, VIRTUAL_DISPLAY_FLAG_PUBLIC | VIRTUAL_DISPLAY_FLAG_PRESENTATION);
        } finally {
            scClass.getMethod("closeTransaction").invoke(null);
        }
        legacyDisplayToken = token;
    }

    public void release() {
        if (virtualDisplay != null) {
            virtualDisplay.release();
            virtualDisplay = null;
        }
        if (legacyDisplayToken != null) {
            try {
                Class<?> scClass = Class.forName("android.view.SurfaceControl");
                scClass.getMethod("destroyDisplay", IBinder.class).invoke(null, legacyDisplayToken);
            } catch (ReflectiveOperationException ignored) {
                // Best-effort teardown.
            }
            legacyDisplayToken = null;
        }
    }
}
