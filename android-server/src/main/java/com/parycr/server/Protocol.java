package com.parycr.server;

import java.io.DataInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;

/**
 * Byte-for-byte mirror of Rust {@code parycr-protocol} v1 (pure JDK types for host parity testing).
 */
public final class Protocol {
    public static final int MAGIC = 0x50524352;
    public static final int VERSION = 1;

    public static final int HANDSHAKE_FLAG_AUDIO_ENABLED = 1 << 0;
    public static final int HANDSHAKE_FLAG_CONTROL_ENABLED = 1 << 1;
    public static final int HANDSHAKE_FLAG_COLORIMETRY_VALID = 1 << 2;
    public static final int HANDSHAKE_FLAG_LOW_LATENCY = 1 << 3;

    public static final int VIDEO_CODEC_H264 = 1;
    public static final int VIDEO_CODEC_H265 = 2;
    public static final int VIDEO_CODEC_AV1 = 3;

    public static final int AUDIO_CODEC_NONE = 0;
    public static final int AUDIO_CODEC_OPUS = 1;

    public static final int COLOR_MATRIX_BT709 = 1;
    public static final int COLOR_MATRIX_BT601 = 2;

    public static final int COLOR_RANGE_LIMITED = 0;
    public static final int COLOR_RANGE_FULL = 1;

    public static final int PACKET_FLAG_CONFIG = 1 << 0;
    public static final int PACKET_FLAG_KEY_FRAME = 1 << 1;
    public static final int PACKET_FLAG_SESSION_CHANGE = 1 << 2;
    public static final int PACKET_FLAG_DISCONTINUITY = 1 << 3;
    public static final int PACKET_FLAG_EOS = 1 << 4;

    public static final int CTRL_INJECT_KEYCODE = 0x01;
    public static final int CTRL_INJECT_TEXT = 0x02;
    public static final int CTRL_INJECT_TOUCH = 0x03;
    public static final int CTRL_INJECT_SCROLL = 0x04;
    public static final int CTRL_SET_CLIPBOARD = 0x05;
    public static final int CTRL_REQUEST_KEYFRAME = 0x06;
    public static final int CTRL_SET_BITRATE = 0x07;
    public static final int CTRL_SET_DISPLAY_POWER = 0x08;
    public static final int CTRL_BACK_OR_SCREEN_ON = 0x09;
    public static final int CTRL_PING = 0x0A;

    public static final int DEV_CLIPBOARD = 0x01;
    public static final int DEV_ACK_CLIPBOARD = 0x02;
    public static final int DEV_VIDEO_CONFIG_CHANGED = 0x03;
    public static final int DEV_PONG = 0x04;

    public static final int MAX_DEVICE_NAME_LEN = 128;
    public static final int MAX_INJECT_TEXT_LEN = 4096;
    public static final int MAX_CLIPBOARD_TEXT_LEN = 256 * 1024;

    private static final long FNV1A_64_OFFSET_BASIS = 0xcbf29ce484222325L;
    private static final long FNV1A_64_PRIME = 0x00000100000001b3L;

    private Protocol() {}

    public static long fnv1a64(byte[] bytes) {
        long hash = FNV1A_64_OFFSET_BASIS;
        for (byte b : bytes) {
            hash ^= (b & 0xffL);
            hash *= FNV1A_64_PRIME;
        }
        return hash;
    }

    public static long clipboardHash(String text) {
        return fnv1a64(text.getBytes(StandardCharsets.UTF_8));
    }

    public static void writeHandshake(
            OutputStream out,
            int flags,
            int videoCodec,
            int colorMatrix,
            int colorRange,
            int audioCodec,
            int width,
            int height,
            int maxFps,
            int audioChannels,
            int audioFrameMs,
            int audioSampleRate,
            String deviceName) throws IOException {
        byte[] nameBytes = deviceName.getBytes(StandardCharsets.UTF_8);
        int nameLen = Math.min(nameBytes.length, MAX_DEVICE_NAME_LEN);
        ByteBuffer buf = ByteBuffer.allocate(32 + nameLen);
        buf.putInt(MAGIC);
        buf.putShort((short) VERSION);
        buf.putShort((short) flags);
        buf.put((byte) videoCodec);
        buf.put((byte) colorMatrix);
        buf.put((byte) colorRange);
        buf.put((byte) audioCodec);
        buf.putInt(width);
        buf.putInt(height);
        buf.putShort((short) maxFps);
        buf.put((byte) audioChannels);
        buf.put((byte) audioFrameMs);
        buf.putInt(audioSampleRate);
        buf.putShort((short) 0);
        buf.putShort((short) nameLen);
        buf.put(nameBytes, 0, nameLen);
        synchronized (out) {
            out.write(buf.array());
            out.flush();
        }
    }

    public static void writeMediaPacket(
            OutputStream out,
            byte[] headerScratch,
            long ptsUs,
            int flags,
            int meta,
            ByteBuffer payload,
            int payloadLen) throws IOException {
        ByteBuffer hdr = ByteBuffer.wrap(headerScratch, 0, 16);
        hdr.putLong(ptsUs);
        hdr.putShort((short) flags);
        hdr.putShort((short) meta);
        hdr.putInt(payloadLen);
        byte[] body = new byte[payloadLen];
        payload.get(body, 0, payloadLen);
        synchronized (out) {
            out.write(headerScratch, 0, 16);
            if (payloadLen > 0) {
                out.write(body, 0, payloadLen);
            }
            out.flush();
        }
    }

    public static void writeDeviceClipboard(
            OutputStream out, long sequence, long contentHash, String text) throws IOException {
        byte[] utf8 = text.getBytes(StandardCharsets.UTF_8);
        if (utf8.length > MAX_CLIPBOARD_TEXT_LEN) {
            return;
        }
        ByteBuffer buf = ByteBuffer.allocate(21 + utf8.length);
        buf.put((byte) DEV_CLIPBOARD);
        buf.putLong(sequence);
        buf.putLong(contentHash);
        buf.putInt(utf8.length);
        buf.put(utf8);
        synchronized (out) {
            out.write(buf.array());
            out.flush();
        }
    }

    public static void writeAckClipboard(OutputStream out, long sequence) throws IOException {
        ByteBuffer buf = ByteBuffer.allocate(9);
        buf.put((byte) DEV_ACK_CLIPBOARD);
        buf.putLong(sequence);
        synchronized (out) {
            out.write(buf.array());
            out.flush();
        }
    }

    public static void writeVideoConfigChanged(
            OutputStream out,
            int width,
            int height,
            int rotation,
            int colorMatrix,
            int colorRange) throws IOException {
        ByteBuffer buf = ByteBuffer.allocate(12);
        buf.put((byte) DEV_VIDEO_CONFIG_CHANGED);
        buf.putInt(width);
        buf.putInt(height);
        buf.put((byte) rotation);
        buf.put((byte) colorMatrix);
        buf.put((byte) colorRange);
        synchronized (out) {
            out.write(buf.array());
            out.flush();
        }
    }

    public static void writePong(OutputStream out, long timestampUs, long serverTimeUs)
            throws IOException {
        ByteBuffer buf = ByteBuffer.allocate(17);
        buf.put((byte) DEV_PONG);
        buf.putLong(timestampUs);
        buf.putLong(serverTimeUs);
        synchronized (out) {
            out.write(buf.array());
            out.flush();
        }
    }

    public static ControlMsg readControlMessage(DataInputStream in) throws IOException {
        int tag;
        try {
            tag = in.readUnsignedByte();
        } catch (EOFException e) {
            return null;
        }
        ControlMsg msg = new ControlMsg(tag);
        switch (tag) {
            case CTRL_INJECT_KEYCODE:
                msg.action = in.readUnsignedByte();
                msg.keycode = in.readInt();
                msg.repeat = in.readInt();
                msg.metastate = in.readInt();
                return msg;
            case CTRL_INJECT_TEXT: {
                int len = in.readUnsignedShort();
                if (len > MAX_INJECT_TEXT_LEN) {
                    throw new IOException("InjectText too large: " + len);
                }
                byte[] bytes = new byte[len];
                in.readFully(bytes);
                msg.text = new String(bytes, StandardCharsets.UTF_8);
                return msg;
            }
            case CTRL_INJECT_TOUCH:
                msg.action = in.readUnsignedByte();
                msg.pointerId = in.readLong();
                msg.x = in.readInt();
                msg.y = in.readInt();
                msg.screenW = in.readUnsignedShort();
                msg.screenH = in.readUnsignedShort();
                msg.pressure = in.readUnsignedShort();
                msg.buttons = in.readInt();
                return msg;
            case CTRL_INJECT_SCROLL:
                msg.x = in.readInt();
                msg.y = in.readInt();
                msg.screenW = in.readUnsignedShort();
                msg.screenH = in.readUnsignedShort();
                msg.hscroll = in.readShort();
                msg.vscroll = in.readShort();
                msg.buttons = in.readInt();
                return msg;
            case CTRL_SET_CLIPBOARD: {
                msg.sequence = in.readLong();
                msg.contentHash = in.readLong();
                msg.paste = in.readUnsignedByte() != 0;
                int len = in.readInt();
                if (len < 0 || len > MAX_CLIPBOARD_TEXT_LEN) {
                    throw new IOException("SetClipboard too large: " + len);
                }
                byte[] bytes = new byte[len];
                in.readFully(bytes);
                msg.text = new String(bytes, StandardCharsets.UTF_8);
                return msg;
            }
            case CTRL_REQUEST_KEYFRAME:
                return msg;
            case CTRL_SET_BITRATE:
                msg.bitrateBps = in.readInt();
                return msg;
            case CTRL_SET_DISPLAY_POWER:
                msg.action = in.readUnsignedByte();
                return msg;
            case CTRL_BACK_OR_SCREEN_ON:
                msg.action = in.readUnsignedByte();
                return msg;
            case CTRL_PING:
                msg.timestampUs = in.readLong();
                return msg;
            default:
                throw new IOException("Unknown control tag: " + tag);
        }
    }

    public static final class ControlMsg {
        public final int tag;
        public int action;
        public int keycode;
        public int repeat;
        public int metastate;
        public long pointerId;
        public int x;
        public int y;
        public int screenW;
        public int screenH;
        public int pressure;
        public int hscroll;
        public int vscroll;
        public int buttons;
        public long sequence;
        public long contentHash;
        public boolean paste;
        public int bitrateBps;
        public long timestampUs;
        public String text;

        ControlMsg(int tag) {
            this.tag = tag;
        }
    }

    public static void main(String[] args) {
        String[] vectors = {"", "a", "foobar", "parycr-utf8-\u2713"};
        for (String v : vectors) {
            System.out.printf("%s=%016x%n", v, clipboardHash(v));
        }
    }
}
