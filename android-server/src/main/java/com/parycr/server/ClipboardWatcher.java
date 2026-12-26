package com.parycr.server;

import android.content.ClipData;
import android.os.IInterface;

import java.io.IOException;
import java.io.OutputStream;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Bidirectional clipboard manager using reflective {@code IClipboard} access and FNV-1a content
 * hashing to prevent echo loops even when Android dispatches clip callbacks asynchronously.
 */
public final class ClipboardWatcher {
    private static final String SHELL_PKG = "com.android.shell";

    private final OutputStream controlOut;
    private final boolean autosync;
    private final AtomicLong lastLocalHash = new AtomicLong(0);
    private final AtomicLong lastRemoteHash = new AtomicLong(0);
    private final AtomicLong sequence = new AtomicLong(1);
    private IInterface clipboardService;

    public ClipboardWatcher(OutputStream controlOut, boolean autosync) {
        this.controlOut = controlOut;
        this.autosync = autosync;
    }

    public void start() {
        clipboardService = resolveClipboardService();
        if (!autosync || clipboardService == null) {
            return;
        }
        try {
            Class<?> listenerClass =
                    Class.forName("android.content.IOnPrimaryClipChangedListener");
            Object proxy = Proxy.newProxyInstance(
                    listenerClass.getClassLoader(),
                    new Class<?>[] {listenerClass},
                    (p, method, args) -> {
                        if ("dispatchPrimaryClipChanged".equals(method.getName())) {
                            onLocalClipboardChanged();
                        }
                        return null;
                    });
            for (Method m : clipboardService.getClass().getMethods()) {
                if ("addPrimaryClipChangedListener".equals(m.getName())) {
                    Class<?>[] params = m.getParameterTypes();
                    if (params.length == 2) {
                        m.invoke(clipboardService, proxy, SHELL_PKG);
                        return;
                    }
                    if (params.length == 3) {
                        m.invoke(clipboardService, proxy, SHELL_PKG, 0);
                        return;
                    }
                }
            }
        } catch (ReflectiveOperationException ignored) {
            // Clipboard autosync degrades gracefully if hidden interface differs on OEM ROM.
        }
    }

    public void setRemoteClipboard(long contentHash, String text) {
        lastRemoteHash.set(contentHash);
        if (clipboardService == null) {
            return;
        }
        ClipData data = ClipData.newPlainText("parycr", text);
        try {
            for (Method m : clipboardService.getClass().getMethods()) {
                if ("setPrimaryClip".equals(m.getName())) {
                    Class<?>[] params = m.getParameterTypes();
                    if (params.length == 2) {
                        m.invoke(clipboardService, data, SHELL_PKG);
                        return;
                    }
                    if (params.length == 3) {
                        m.invoke(clipboardService, data, SHELL_PKG, 0);
                        return;
                    }
                }
            }
        } catch (ReflectiveOperationException ignored) {
            // Ignore hidden API mismatch rather than terminating session.
        }
    }

    private void onLocalClipboardChanged() {
        String text = readPrimaryClipText();
        if (text == null || text.isEmpty()) {
            return;
        }
        long hash = Protocol.clipboardHash(text);
        if (hash == lastRemoteHash.get() || hash == lastLocalHash.get()) {
            return;
        }
        lastLocalHash.set(hash);
        long seq = sequence.getAndIncrement();
        try {
            Protocol.writeDeviceClipboard(controlOut, seq, hash, text);
        } catch (IOException ignored) {
            // Connection shutdown will stop the session loop.
        }
    }

    private String readPrimaryClipText() {
        if (clipboardService == null) {
            return null;
        }
        try {
            ClipData clip = null;
            for (Method m : clipboardService.getClass().getMethods()) {
                if ("getPrimaryClip".equals(m.getName())) {
                    Class<?>[] params = m.getParameterTypes();
                    if (params.length == 1) {
                        clip = (ClipData) m.invoke(clipboardService, SHELL_PKG);
                        break;
                    }
                    if (params.length == 2) {
                        clip = (ClipData) m.invoke(clipboardService, SHELL_PKG, 0);
                        break;
                    }
                }
            }
            if (clip != null && clip.getItemCount() > 0) {
                CharSequence cs = clip.getItemAt(0).getText();
                return cs != null ? cs.toString() : null;
            }
        } catch (ReflectiveOperationException ignored) {
            return null;
        }
        return null;
    }

    private static IInterface resolveClipboardService() {
        try {
            Class<?> sm = Class.forName("android.os.ServiceManager");
            Object binder = sm.getMethod("getService", String.class).invoke(null, "clipboard");
            if (binder == null) {
                return null;
            }
            Class<?> stub = Class.forName("android.content.IClipboard$Stub");
            return (IInterface) stub.getMethod("asInterface", Class.forName("android.os.IBinder"))
                    .invoke(null, binder);
        } catch (ReflectiveOperationException ignored) {
            return null;
        }
    }
}
