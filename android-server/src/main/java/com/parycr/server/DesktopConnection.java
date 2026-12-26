package com.parycr.server;

import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.net.LocalSocketAddress;

import java.io.Closeable;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;

/**
 * Manages dedicated video, optional audio, and control {@code LocalSocket} channels.
 */
public final class DesktopConnection implements Closeable {
    private static final int SOCKET_TIMEOUT_MS = 5000;

    private final LocalSocket videoSocket;
    private final LocalSocket audioSocket;
    private final LocalSocket controlSocket;

    private DesktopConnection(
            LocalSocket videoSocket, LocalSocket audioSocket, LocalSocket controlSocket) {
        this.videoSocket = videoSocket;
        this.audioSocket = audioSocket;
        this.controlSocket = controlSocket;
    }

    public static DesktopConnection open(String socketName, boolean tunnelForward, boolean audio)
            throws IOException {
        LocalSocket video = null;
        LocalSocket aud = null;
        LocalSocket control = null;
        try {
            if (tunnelForward) {
                try (LocalServerSocket server = new LocalServerSocket(socketName)) {
                    video = server.accept();
                    if (audio) {
                        aud = server.accept();
                    }
                    control = server.accept();
                }
            } else {
                video = connect(socketName);
                if (audio) {
                    aud = connect(socketName);
                }
                control = connect(socketName);
            }
            if (video != null) {
                video.setSoTimeout(SOCKET_TIMEOUT_MS);
            }
            if (aud != null) {
                aud.setSoTimeout(SOCKET_TIMEOUT_MS);
            }
            if (control != null) {
                control.setSoTimeout(SOCKET_TIMEOUT_MS);
            }
            return new DesktopConnection(video, aud, control);
        } catch (IOException | RuntimeException e) {
            closeQuietly(video);
            closeQuietly(aud);
            closeQuietly(control);
            throw e;
        }
    }

    private static LocalSocket connect(String socketName) throws IOException {
        LocalSocket socket = new LocalSocket();
        socket.connect(new LocalSocketAddress(socketName, LocalSocketAddress.Namespace.ABSTRACT));
        return socket;
    }

    public OutputStream videoOutput() throws IOException {
        return videoSocket.getOutputStream();
    }

    public OutputStream audioOutput() throws IOException {
        return audioSocket != null ? audioSocket.getOutputStream() : null;
    }

    public InputStream controlInput() throws IOException {
        return controlSocket.getInputStream();
    }

    public OutputStream controlOutput() throws IOException {
        return controlSocket.getOutputStream();
    }

    @Override
    public void close() {
        closeQuietly(videoSocket);
        closeQuietly(audioSocket);
        closeQuietly(controlSocket);
    }

    private static void closeQuietly(Closeable c) {
        if (c != null) {
            try {
                c.close();
            } catch (IOException ignored) {
                // Best-effort close on teardown.
            }
        }
    }
}
