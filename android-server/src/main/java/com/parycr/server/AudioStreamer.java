package com.parycr.server;

import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.MediaCodec;
import android.media.MediaFormat;
import android.media.MediaRecorder;
import android.os.SystemClock;

import java.io.IOException;
import java.io.OutputStream;
import java.nio.ByteBuffer;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Low-latency internal audio capture ({@code REMOTE_SUBMIX}, {@code 2 * minBufferSize}) feeding a
 * single-loop Opus {@code MediaCodec} encoder (10 ms or 20 ms frames) with monotonic PTS correction.
 */
public final class AudioStreamer {
    public static final int SAMPLE_RATE = 48_000;
    public static final int CHANNELS = 2;
    private static final int BYTES_PER_SAMPLE = 2; // PCM-16
    private static final long TIMEOUT_US = 10_000L;

    private final Options options;
    private final OutputStream audioOut;
    private final AtomicBoolean running = new AtomicBoolean(true);
    private final byte[] headerScratch = new byte[16];

    private AudioRecord recorder;
    private MediaCodec encoder;

    public AudioStreamer(Options options, OutputStream audioOut) {
        this.options = options;
        this.audioOut = audioOut;
    }

    public void run() throws IOException {
        int frameMs = options.audioFrameMs == 10 ? 10 : 20;
        int frameSamples = (SAMPLE_RATE * frameMs) / 1000;
        int frameBytes = frameSamples * CHANNELS * BYTES_PER_SAMPLE;
        int channelMask = AudioFormat.CHANNEL_IN_STEREO;
        int minBuf = AudioRecord.getMinBufferSize(
                SAMPLE_RATE, channelMask, AudioFormat.ENCODING_PCM_16BIT);
        if (minBuf <= 0) {
            throw new IOException("AudioRecord.getMinBufferSize failed: " + minBuf);
        }
        int ringBytes = Math.max(frameBytes * 2, minBuf * 2);

        recorder = new AudioRecord(
                MediaRecorder.AudioSource.REMOTE_SUBMIX,
                SAMPLE_RATE,
                channelMask,
                AudioFormat.ENCODING_PCM_16BIT,
                ringBytes);
        if (recorder.getState() != AudioRecord.STATE_INITIALIZED) {
            throw new IOException("AudioRecord REMOTE_SUBMIX failed to initialize");
        }

        encoder = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS);
        boolean recreatePts = "c2.android.opus.encoder".equals(encoder.getCanonicalName());
        MediaFormat fmt = MediaFormat.createAudioFormat(
                MediaFormat.MIMETYPE_AUDIO_OPUS, SAMPLE_RATE, CHANNELS);
        fmt.setInteger(MediaFormat.KEY_BIT_RATE, options.audioBitrate);
        fmt.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, frameBytes);
        encoder.configure(fmt, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
        encoder.start();
        recorder.startRecording();

        byte[] pcmBuf = new byte[frameBytes];
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        long frameDurationUs = frameMs * 1000L;

        try {
            while (running.get()) {
                int read = recorder.read(pcmBuf, 0, frameBytes, AudioRecord.READ_BLOCKING);
                if (read > 0) {
                    int inIdx = encoder.dequeueInputBuffer(TIMEOUT_US);
                    if (inIdx >= 0) {
                        ByteBuffer inBuf = encoder.getInputBuffer(inIdx);
                        if (inBuf != null) {
                            inBuf.clear();
                            inBuf.put(pcmBuf, 0, read);
                            long ptsUs = SystemClock.elapsedRealtimeNanos() / 1000L;
                            encoder.queueInputBuffer(inIdx, 0, read, ptsUs, 0);
                        }
                    }
                }
                drainOutput(info, frameMs, frameDurationUs, recreatePts);
            }
        } finally {
            release();
        }
    }

    private void drainOutput(
            MediaCodec.BufferInfo info, int frameMs, long frameDurationUs, boolean recreatePts)
            throws IOException {
        while (running.get()) {
            int outIdx = encoder.dequeueOutputBuffer(info, 0);
            if (outIdx < 0) {
                break;
            }
            try {
                if (info.size > 0) {
                    ByteBuffer outBuf = encoder.getOutputBuffer(outIdx);
                    if (outBuf != null) {
                        outBuf.position(info.offset);
                        outBuf.limit(info.offset + info.size);
                        int flags = 0;
                        if ((info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0) {
                            flags |= Protocol.PACKET_FLAG_CONFIG;
                        }
                        long ptsUs = recreatePts
                                ? Math.max(0L, (SystemClock.elapsedRealtimeNanos() / 1000L) - frameDurationUs)
                                : info.presentationTimeUs;
                        Protocol.writeMediaPacket(
                                audioOut, headerScratch, ptsUs, flags, frameMs, outBuf, info.size);
                    }
                }
            } finally {
                encoder.releaseOutputBuffer(outIdx, false);
            }
        }
    }

    public void stop() {
        running.set(false);
    }

    public void release() {
        running.set(false);
        if (recorder != null) {
            try {
                recorder.stop();
            } catch (IllegalStateException ignored) {
                // Already stopped.
            }
            recorder.release();
            recorder = null;
        }
        if (encoder != null) {
            try {
                encoder.stop();
            } catch (IllegalStateException ignored) {
                // Already stopped.
            }
            encoder.release();
            encoder = null;
        }
    }
}
