package com.parycr.server;

import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaFormat;
import android.os.Build;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.Surface;

import java.io.IOException;
import java.io.OutputStream;
import java.nio.ByteBuffer;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Low-latency {@code MediaCodec} surface encoder addressing verified {@code scrcpy 5.2} gaps:
 * explicit {@code KEY_BITRATE_MODE}, {@code KEY_OPERATING_RATE}, API 30+ {@code KEY_LOW_LATENCY},
 * shorter {@code KEY_I_FRAME_INTERVAL}, explicit BT.709 colorimetry, bounded poll timeout, and
 * runtime bitrate/IDR control.
 */
public final class VideoEncoder {
    private static final long DEQUEUE_TIMEOUT_US = 10_000L; // 10 ms bounded poll
    private static final long REPEAT_FRAME_DELAY_US = 100_000L;

    private final Options options;
    private final OutputStream videoOut;
    private final int width;
    private final int height;
    private final AtomicBoolean running = new AtomicBoolean(true);
    private final byte[] headerScratch = new byte[16];

    private MediaCodec codec;
    private Surface inputSurface;

    public VideoEncoder(Options options, OutputStream videoOut, int width, int height) {
        this.options = options;
        this.videoOut = videoOut;
        this.width = alignEven(width);
        this.height = alignEven(height);
    }

    public Surface prepare() throws IOException {
        codec = MediaCodec.createEncoderByType(options.videoMimeType());
        MediaFormat format = createFormat(codec.getCodecInfo(), options, width, height);
        codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
        inputSurface = codec.createInputSurface();
        codec.start();
        return inputSurface;
    }

    public void setBitrate(int bps) {
        MediaCodec c = codec;
        if (c == null || bps <= 0) {
            return;
        }
        Bundle params = new Bundle();
        params.putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bps);
        c.setParameters(params);
    }

    public void requestKeyFrame() {
        MediaCodec c = codec;
        if (c == null) {
            return;
        }
        Bundle params = new Bundle();
        params.putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0);
        c.setParameters(params);
    }

    public void runLoop() throws IOException {
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        while (running.get()) {
            int idx = codec.dequeueOutputBuffer(info, DEQUEUE_TIMEOUT_US);
            if (idx >= 0) {
                try {
                    if (info.size > 0) {
                        ByteBuffer buf = codec.getOutputBuffer(idx);
                        if (buf != null) {
                            buf.position(info.offset);
                            buf.limit(info.offset + info.size);
                            int flags = 0;
                            if ((info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0) {
                                flags |= Protocol.PACKET_FLAG_CONFIG;
                            }
                            if ((info.flags & MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0) {
                                flags |= Protocol.PACKET_FLAG_KEY_FRAME;
                            }
                            if ((info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) {
                                flags |= Protocol.PACKET_FLAG_EOS;
                            }
                            long ptsUs = info.presentationTimeUs > 0
                                    ? info.presentationTimeUs
                                    : SystemClock.elapsedRealtimeNanos() / 1000L;
                            Protocol.writeMediaPacket(
                                    videoOut, headerScratch, ptsUs, flags, 0, buf, info.size);
                        }
                    }
                    if ((info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) {
                        break;
                    }
                } finally {
                    codec.releaseOutputBuffer(idx, false);
                }
            }
        }
    }

    public void stop() {
        running.set(false);
    }

    public void release() {
        running.set(false);
        if (codec != null) {
            try {
                codec.stop();
            } catch (IllegalStateException ignored) {
                // Already stopped.
            }
            codec.release();
            codec = null;
        }
        if (inputSurface != null) {
            inputSurface.release();
            inputSurface = null;
        }
    }

    private static MediaFormat createFormat(
            MediaCodecInfo info, Options options, int width, int height) {
        String mime = options.videoMimeType();
        MediaFormat fmt = MediaFormat.createVideoFormat(mime, width, height);
        fmt.setInteger(
                MediaFormat.KEY_COLOR_FORMAT,
                MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
        fmt.setInteger(MediaFormat.KEY_BIT_RATE, options.videoBitrate);
        int targetFps = options.maxFps > 0 ? options.maxFps : 60;
        fmt.setInteger(MediaFormat.KEY_FRAME_RATE, targetFps);
        fmt.setInteger(MediaFormat.KEY_OPERATING_RATE, targetFps);
        fmt.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, Math.max(1, options.iFrameInterval));
        fmt.setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, REPEAT_FRAME_DELAY_US);
        fmt.setInteger(MediaFormat.KEY_PRIORITY, 0);
        fmt.setInteger(MediaFormat.KEY_LATENCY, 1);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            fmt.setInteger(MediaFormat.KEY_LOW_LATENCY, 1);
        }
        fmt.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709);
        fmt.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO);
        fmt.setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED);

        int desiredMode = parseBitrateMode(options.bitrateMode);
        MediaCodecInfo.EncoderCapabilities encCaps =
                info.getCapabilitiesForType(mime).getEncoderCapabilities();
        if (encCaps != null && encCaps.isBitrateModeSupported(desiredMode)) {
            fmt.setInteger(MediaFormat.KEY_BITRATE_MODE, desiredMode);
        }
        return fmt;
    }

    private static int parseBitrateMode(String mode) {
        switch (mode) {
            case "cbr":
                return MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR;
            case "cq":
                return MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CQ;
            default:
                return MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_VBR;
        }
    }

    private static int alignEven(int value) {
        return Math.max(2, value & ~1);
    }
}
