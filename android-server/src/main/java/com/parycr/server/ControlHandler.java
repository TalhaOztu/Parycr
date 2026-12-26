package com.parycr.server;

import android.os.SystemClock;
import android.view.InputDevice;
import android.view.InputEvent;
import android.view.KeyEvent;
import android.view.MotionEvent;

import java.io.DataInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.reflect.Method;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Control socket dispatcher handling key/touch/scroll injection, atomic clipboard paste with ACK,
 * dynamic bitrate/IDR adjustments, display power, and RTT pings.
 */
public final class ControlHandler {
    private static final int INJECT_MODE_ASYNC = 0;

    private final DataInputStream in;
    private final OutputStream out;
    private final VideoEncoder videoEncoder;
    private final ClipboardWatcher clipboard;
    private final AtomicBoolean running = new AtomicBoolean(true);

    private Object inputManager;
    private Method injectMethod;

    public ControlHandler(
            InputStream in,
            OutputStream out,
            VideoEncoder videoEncoder,
            ClipboardWatcher clipboard) {
        this.in = new DataInputStream(in);
        this.out = out;
        this.videoEncoder = videoEncoder;
        this.clipboard = clipboard;
        resolveInputManager();
    }

    public void runLoop() throws IOException {
        while (running.get()) {
            Protocol.ControlMsg msg = Protocol.readControlMessage(in);
            if (msg == null) {
                break;
            }
            switch (msg.tag) {
                case Protocol.CTRL_INJECT_KEYCODE:
                    injectKey(msg.action, msg.keycode, msg.repeat, msg.metastate);
                    break;
                case Protocol.CTRL_INJECT_TEXT:
                    injectText(msg.text);
                    break;
                case Protocol.CTRL_INJECT_TOUCH:
                    injectTouch(msg);
                    break;
                case Protocol.CTRL_INJECT_SCROLL:
                    injectScroll(msg);
                    break;
                case Protocol.CTRL_SET_CLIPBOARD:
                    clipboard.setRemoteClipboard(msg.contentHash, msg.text);
                    if (msg.paste) {
                        injectKey(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_PASTE, 0, 0);
                        injectKey(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_PASTE, 0, 0);
                    }
                    if (msg.sequence != 0L) {
                        Protocol.writeAckClipboard(out, msg.sequence);
                    }
                    break;
                case Protocol.CTRL_REQUEST_KEYFRAME:
                    videoEncoder.requestKeyFrame();
                    break;
                case Protocol.CTRL_SET_BITRATE:
                    videoEncoder.setBitrate(msg.bitrateBps);
                    break;
                case Protocol.CTRL_SET_DISPLAY_POWER:
                    setDisplayPower(msg.action);
                    break;
                case Protocol.CTRL_BACK_OR_SCREEN_ON:
                    injectKey(msg.action, KeyEvent.KEYCODE_BACK, 0, 0);
                    break;
                case Protocol.CTRL_PING:
                    Protocol.writePong(
                            out, msg.timestampUs, SystemClock.elapsedRealtimeNanos() / 1000L);
                    break;
                default:
                    break;
            }
        }
    }

    public void stop() {
        running.set(false);
    }

    private void resolveInputManager() {
        try {
            Class<?> im = Class.forName("android.hardware.input.InputManagerGlobal");
            inputManager = im.getMethod("getInstance").invoke(null);
            injectMethod = im.getMethod("injectInputEvent", InputEvent.class, int.class);
        } catch (ReflectiveOperationException ignored) {
            try {
                Class<?> im = Class.forName("android.hardware.input.InputManager");
                inputManager = im.getMethod("getInstance").invoke(null);
                injectMethod = im.getMethod("injectInputEvent", InputEvent.class, int.class);
            } catch (ReflectiveOperationException ignoredFallback) {
                inputManager = null;
                injectMethod = null;
            }
        }
    }

    private void injectEvent(InputEvent event) {
        if (inputManager == null || injectMethod == null) {
            return;
        }
        try {
            injectMethod.invoke(inputManager, event, INJECT_MODE_ASYNC);
        } catch (ReflectiveOperationException ignored) {
            // Avoid tearing down the control channel on a rejected event.
        }
    }

    private void injectKey(int action, int keycode, int repeat, int metastate) {
        long now = SystemClock.uptimeMillis();
        KeyEvent ev = new KeyEvent(
                now, now, action, keycode, repeat, metastate, -1, 0, 0, InputDevice.SOURCE_KEYBOARD);
        injectEvent(ev);
    }

    private void injectText(String text) {
        if (text == null || text.isEmpty()) {
            return;
        }
        android.view.KeyCharacterMap map =
                android.view.KeyCharacterMap.load(android.view.KeyCharacterMap.VIRTUAL_KEYBOARD);
        KeyEvent[] events = map.getEvents(text.toCharArray());
        if (events == null) {
            return;
        }
        for (KeyEvent event : events) {
            injectEvent(event);
        }
    }

    private void injectTouch(Protocol.ControlMsg msg) {
        long now = SystemClock.uptimeMillis();
        MotionEvent.PointerProperties[] props = new MotionEvent.PointerProperties[1];
        props[0] = new MotionEvent.PointerProperties();
        props[0].id = (int) (msg.pointerId & 0x7fffffffL);
        props[0].toolType = MotionEvent.TOOL_TYPE_FINGER;

        MotionEvent.PointerCoords[] coords = new MotionEvent.PointerCoords[1];
        coords[0] = new MotionEvent.PointerCoords();
        coords[0].x = msg.x;
        coords[0].y = msg.y;
        coords[0].pressure = msg.pressure / 65535.0f;
        coords[0].size = 1.0f;

        MotionEvent ev = MotionEvent.obtain(
                now,
                now,
                msg.action,
                1,
                props,
                coords,
                0,
                msg.buttons,
                1.0f,
                1.0f,
                0,
                0,
                InputDevice.SOURCE_TOUCHSCREEN,
                0);
        try {
            injectEvent(ev);
        } finally {
            ev.recycle();
        }
    }

    private void injectScroll(Protocol.ControlMsg msg) {
        long now = SystemClock.uptimeMillis();
        MotionEvent.PointerProperties[] props = new MotionEvent.PointerProperties[1];
        props[0] = new MotionEvent.PointerProperties();
        props[0].id = 0;
        props[0].toolType = MotionEvent.TOOL_TYPE_MOUSE;

        MotionEvent.PointerCoords[] coords = new MotionEvent.PointerCoords[1];
        coords[0] = new MotionEvent.PointerCoords();
        coords[0].x = msg.x;
        coords[0].y = msg.y;
        coords[0].setAxisValue(MotionEvent.AXIS_HSCROLL, msg.hscroll / 16.0f);
        coords[0].setAxisValue(MotionEvent.AXIS_VSCROLL, msg.vscroll / 16.0f);

        MotionEvent ev = MotionEvent.obtain(
                now,
                now,
                MotionEvent.ACTION_SCROLL,
                1,
                props,
                coords,
                0,
                msg.buttons,
                1.0f,
                1.0f,
                0,
                0,
                InputDevice.SOURCE_MOUSE,
                0);
        try {
            injectEvent(ev);
        } finally {
            ev.recycle();
        }
    }

    private void setDisplayPower(int mode) {
        try {
            Class<?> sc = Class.forName("android.view.SurfaceControl");
            Object token = sc.getMethod("getInternalDisplayToken").invoke(null);
            if (token != null) {
                sc.getMethod("setDisplayPowerMode", Class.forName("android.os.IBinder"), int.class)
                        .invoke(null, token, mode);
            }
        } catch (ReflectiveOperationException ignored) {
            // Optional hidden API; ignore gracefully if unavailable.
        }
    }
}
