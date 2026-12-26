package com.parycr.server;

import android.os.Build;
import android.os.Looper;
import android.view.Surface;

import java.io.IOException;
import java.io.OutputStream;

/**
 * Entry point invoked by Android {@code app_process / com.parycr.server.Server}.
 */
public final class Server {
    private Server() {}

    public static void main(String[] args) throws Exception {
        Options options = Options.parse(args);
        if (Looper.myLooper() == null) {
            Looper.prepareMainLooper();
        }

        DisplayCapture capture = new DisplayCapture();
        int[] displayMeta = capture.queryDisplaySizeAndRotation(0);
        int[] scaled = computeMaxSize(displayMeta[0], displayMeta[1], options.maxSize);
        int width = scaled[0];
        int height = scaled[1];

        try (DesktopConnection conn =
                DesktopConnection.open(options.socketName, options.tunnelForward, options.audio)) {
            int flags = Protocol.HANDSHAKE_FLAG_CONTROL_ENABLED
                    | Protocol.HANDSHAKE_FLAG_COLORIMETRY_VALID;
            if (options.audio) {
                flags |= Protocol.HANDSHAKE_FLAG_AUDIO_ENABLED;
            }
            if (options.lowLatency) {
                flags |= Protocol.HANDSHAKE_FLAG_LOW_LATENCY;
            }
            String deviceName = Build.MODEL != null ? Build.MODEL : "Android";
            Protocol.writeHandshake(
                    conn.videoOutput(),
                    flags,
                    options.videoCodecCode(),
                    Protocol.COLOR_MATRIX_BT709,
                    Protocol.COLOR_RANGE_LIMITED,
                    options.audio ? Protocol.AUDIO_CODEC_OPUS : Protocol.AUDIO_CODEC_NONE,
                    width,
                    height,
                    options.maxFps,
                    options.audio ? AudioStreamer.CHANNELS : 0,
                    options.audio ? options.audioFrameMs : 0,
                    options.audio ? AudioStreamer.SAMPLE_RATE : 0,
                    deviceName);

            VideoEncoder videoEncoder = new VideoEncoder(options, conn.videoOutput(), width, height);
            Surface surface = videoEncoder.prepare();
            capture.attachSurface(width, height, surface);

            ClipboardWatcher clipboard =
                    new ClipboardWatcher(conn.controlOutput(), options.clipboardAutosync);
            clipboard.start();

            ControlHandler control =
                    new ControlHandler(conn.controlInput(), conn.controlOutput(), videoEncoder, clipboard);
            Thread controlThread = new Thread(() -> {
                try {
                    control.runLoop();
                } catch (IOException ignored) {
                    // Socket closed by host.
                } finally {
                    videoEncoder.stop();
                }
            }, "parycr-control");
            controlThread.setDaemon(true);
            controlThread.start();

            AudioStreamer audioStreamer = null;
            Thread audioThread = null;
            OutputStream audioOut = conn.audioOutput();
            if (options.audio && audioOut != null) {
                audioStreamer = new AudioStreamer(options, audioOut);
                AudioStreamer ref = audioStreamer;
                audioThread = new Thread(() -> {
                    try {
                        ref.run();
                    } catch (IOException ignored) {
                        // Audio channel closed or unavailable on device.
                    }
                }, "parycr-audio");
                audioThread.setDaemon(true);
                audioThread.start();
            }

            try {
                videoEncoder.runLoop();
            } finally {
                control.stop();
                if (audioStreamer != null) {
                    audioStreamer.stop();
                }
                videoEncoder.release();
                capture.release();
            }
        }
    }

    private static int[] computeMaxSize(int w, int h, int maxSize) {
        if (maxSize <= 0) {
            return new int[] {w & ~1, h & ~1};
        }
        int major = Math.max(w, h);
        if (major <= maxSize) {
            return new int[] {w & ~1, h & ~1};
        }
        double scale = (double) maxSize / major;
        int outW = Math.max(2, ((int) Math.round(w * scale)) & ~1);
        int outH = Math.max(2, ((int) Math.round(h * scale)) & ~1);
        return new int[] {outW, outH};
    }
}
