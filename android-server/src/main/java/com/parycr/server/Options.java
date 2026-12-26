package com.parycr.server;

/**
 * Launch options parsed from {@code key=value} CLI arguments matching Rust {@code ServerLaunchConfig}.
 */
public final class Options {
    public final String socketName;
    public final boolean tunnelForward;
    public final String videoCodec;
    public final int videoBitrate;
    public final String bitrateMode;
    public final int maxSize;
    public final int maxFps;
    public final int iFrameInterval;
    public final boolean lowLatency;
    public final boolean audio;
    public final int audioBitrate;
    public final int audioFrameMs;
    public final boolean clipboardAutosync;

    private Options(
            String socketName,
            boolean tunnelForward,
            String videoCodec,
            int videoBitrate,
            String bitrateMode,
            int maxSize,
            int maxFps,
            int iFrameInterval,
            boolean lowLatency,
            boolean audio,
            int audioBitrate,
            int audioFrameMs,
            boolean clipboardAutosync) {
        this.socketName = socketName;
        this.tunnelForward = tunnelForward;
        this.videoCodec = videoCodec;
        this.videoBitrate = videoBitrate;
        this.bitrateMode = bitrateMode;
        this.maxSize = maxSize;
        this.maxFps = maxFps;
        this.iFrameInterval = iFrameInterval;
        this.lowLatency = lowLatency;
        this.audio = audio;
        this.audioBitrate = audioBitrate;
        this.audioFrameMs = audioFrameMs;
        this.clipboardAutosync = clipboardAutosync;
    }

    public static Options parse(String[] args) {
        String socketName = "parycr";
        boolean tunnelForward = false;
        String videoCodec = "h264";
        int videoBitrate = 12_000_000;
        String bitrateMode = "cbr";
        int maxSize = 0;
        int maxFps = 60;
        int iFrameInterval = 2;
        boolean lowLatency = false;
        boolean audio = true;
        int audioBitrate = 128_000;
        int audioFrameMs = 20;
        boolean clipboardAutosync = true;

        for (String arg : args) {
            int eq = arg.indexOf('=');
            if (eq <= 0) {
                throw new IllegalArgumentException("Invalid option (expected key=value): " + arg);
            }
            String key = arg.substring(0, eq);
            String value = arg.substring(eq + 1);
            switch (key) {
                case "socket_name":
                    socketName = value;
                    break;
                case "tunnel_forward":
                    tunnelForward = Boolean.parseBoolean(value);
                    break;
                case "video_codec":
                    videoCodec = value.toLowerCase();
                    break;
                case "video_bitrate":
                    videoBitrate = Integer.parseInt(value);
                    break;
                case "bitrate_mode":
                    bitrateMode = value.toLowerCase();
                    break;
                case "max_size":
                    maxSize = Integer.parseInt(value);
                    break;
                case "max_fps":
                    maxFps = Integer.parseInt(value);
                    break;
                case "i_frame_interval":
                    iFrameInterval = Integer.parseInt(value);
                    break;
                case "low_latency":
                    lowLatency = Boolean.parseBoolean(value);
                    break;
                case "audio":
                    audio = Boolean.parseBoolean(value);
                    break;
                case "audio_bitrate":
                    audioBitrate = Integer.parseInt(value);
                    break;
                case "audio_frame_ms":
                    audioFrameMs = Integer.parseInt(value);
                    break;
                case "clipboard_autosync":
                    clipboardAutosync = Boolean.parseBoolean(value);
                    break;
                default:
                    throw new IllegalArgumentException("Unknown option: " + key);
            }
        }
        return new Options(
                socketName,
                tunnelForward,
                videoCodec,
                videoBitrate,
                bitrateMode,
                maxSize,
                maxFps,
                iFrameInterval,
                lowLatency,
                audio,
                audioBitrate,
                audioFrameMs,
                clipboardAutosync);
    }

    public int videoCodecCode() {
        switch (videoCodec) {
            case "h264":
            case "avc":
                return Protocol.VIDEO_CODEC_H264;
            case "h265":
            case "hevc":
                return Protocol.VIDEO_CODEC_H265;
            case "av1":
                return Protocol.VIDEO_CODEC_AV1;
            default:
                throw new IllegalArgumentException("Unsupported video codec: " + videoCodec);
        }
    }

    public String videoMimeType() {
        switch (videoCodec) {
            case "h264":
            case "avc":
                return "video/avc";
            case "h265":
            case "hevc":
                return "video/hevc";
            case "av1":
                return "video/av01";
            default:
                throw new IllegalArgumentException("Unsupported video codec: " + videoCodec);
        }
    }
}
