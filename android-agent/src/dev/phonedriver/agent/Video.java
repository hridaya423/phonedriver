package dev.phonedriver.agent;

import android.graphics.Rect;
import android.hardware.display.VirtualDisplay;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaFormat;
import android.os.Build;
import android.os.Bundle;
import android.os.IBinder;
import android.view.Surface;
import com.genymobile.scrcpy.display.DisplayInfo;
import com.genymobile.scrcpy.wrappers.ServiceManager;
import com.genymobile.scrcpy.wrappers.SurfaceControl;
import java.io.DataOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.util.concurrent.FutureTask;
import java.util.concurrent.locks.ReentrantLock;

final class Video {
    private static final int[] MAX_SIZE_FALLBACK = {2560, 1920, 1600, 1280, 1024, 800};
    private static final int FOURCC_H264 = 0x68323634;
    private static final long DISPLAY_POLL_NS = 100_000_000L;
    private static final int FLAG_BARRIER = 4;
    private static final int OUTPUT_WAIT_US = 10_000;
    // Each wait on the encoder is a round trip to the codec's threads, and 100 a second kept 4% of a core busy on a
    // still screen (D1470). An output still ends the wait at once.
    private static final int QUIET_OUTPUT_WAIT_US = 50_000;
    private static final long QUIET_AFTER_US = 1_000_000L;

    private static final int BIT_RATE = 8_000_000;
    static final int FPS = 30;
    private static final int DECLARED_FPS = 60;

    private static final long REPEAT_US = 100_000L;

    // On the API 37 emulator's software encoder, a stream 1280 pixels on its long side took the encoder from about 80
    // to 43 % of a core over 30 s of scrolling, with every reply the same (D320). A screenshot is one pixel a point,
    // which is under 1280 on a phone's screen. A recording asks for the full size (`size`).
    private static final int SOFTWARE_MAX_SIZE = 1280;
    private static final long SWITCH_WAIT_NS = 3_000_000_000L;

    // A phone whose display HAL fails a virtual display that renders straight into the encoder gives no output at
    // all (Galaxy A53, One UI 8, #22). A software encoder is left out: on a loaded API 37 emulator its first frame
    // came up to 5 s late.
    private static final long NO_OUTPUT_NS = 1_500_000_000L;
    private static volatile boolean relayFallback;

    // A frame's presentation time is the System.nanoTime at which the screen showed it: on the API 37 emulator every
    // frame left the encoder between 30 ms and 5 s after its own. An encoder whose times are further off than this
    // is on another clock; its frames are not timed, and a barrier then passes once the output on hand is written.
    private static final long CLOCK_LIMIT_US = 60_000_000L;

    private final DataOutputStream out;
    private final ReentrantLock writing = new ReentrantLock();
    private final Lane lane = Lane.here();
    private long wroteAtUs;
    private long wrotePtsUs;
    private boolean unsettled;
    private int maxSize;
    private final int bitRate;
    private final int fps;
    private boolean capped;
    private boolean cappedFull;
    private int setFps;

    /** An encoder of the main display, configured before a host asked for its stream (D1367). */
    private static final class Prepared {
        final MediaCodec codec = MediaCodec.createEncoderByType("video/avc");
        int maxSize;
        int[] size;

        Prepared() throws IOException {
            DisplayInfo di = ServiceManager.getDisplayManager().getDisplayInfo(0);
            int w = di.getSize().getWidth();
            int h = di.getSize().getHeight();
            MediaCodecInfo.VideoCapabilities caps =
                    codec.getCodecInfo().getCapabilitiesForType("video/avc").getVideoCapabilities();
            int align = Math.max(caps.getWidthAlignment(), caps.getHeightAlignment());
            boolean capped = software(codec);
            int max = 0;
            while (true) {
                int[] asked = fit(w, h, limit(max, capped), align);
                try {
                    codec.configure(format(caps, asked[0], asked[1], FPS), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
                    size = asked;
                    maxSize = max;
                    return;
                } catch (RuntimeException e) {
                    max = smaller(w, h, max, capped, align);
                    if (max == 0) {
                        codec.release();
                        throw e;
                    }
                    codec.reset();
                }
            }
        }
    }

    private static final long PREPARED_FOR_MS = 5_000;
    private static FutureTask<Prepared> prepared;

    static void prepare() {
        FutureTask<Prepared> making = new FutureTask<>(Prepared::new);
        prepared = making;
        Thread t = new Thread(() -> {
            making.run();
            android.os.SystemClock.sleep(PREPARED_FOR_MS);
            Prepared left = take(making);
            if (left != null) {
                left.codec.release();
            }
        }, "video-prepare");
        t.setDaemon(true);
        t.start();
    }

    private static Prepared take(FutureTask<Prepared> only) {
        FutureTask<Prepared> made;
        synchronized (Video.class) {
            made = prepared;
            if (made == null || only != null && made != only) {
                return null;
            }
            prepared = null;
        }
        try {
            return made.get();
        } catch (InterruptedException | java.util.concurrent.ExecutionException e) {
            System.err.println("video: no encoder was prepared: " + e);
            return null;
        }
    }

    private static int limit(int maxSize, boolean capped) {
        return capped && (maxSize == 0 || maxSize > SOFTWARE_MAX_SIZE) ? SOFTWARE_MAX_SIZE : maxSize;
    }

    /**
     * The next smaller size limit that changes the size asked for; 0 when there is none. An Honor X8's encoder takes
     * 1920 pixels and its screen has 2388: the limit of 2560 asked for the refused size again, 50 ms each connection.
     */
    private static int smaller(int w, int h, int maxSize, boolean capped, int align) {
        int[] refused = fit(w, h, limit(maxSize, capped), align);
        for (int next : MAX_SIZE_FALLBACK) {
            if ((maxSize == 0 || next < maxSize) && !java.util.Arrays.equals(refused, fit(w, h, limit(next, capped), align))) {
                return next;
            }
        }
        return 0;
    }

    Video(DataOutputStream out, int maxSize, int bitRate, int fps) {
        this.out = out;
        this.maxSize = maxSize;
        this.bitRate = bitRate > 0 ? bitRate : BIT_RATE;
        this.fps = fps > 0 ? fps : FPS;
    }

    static void requestSyncFrame() {
        Lane.here().syncRequested = true;
    }

    /**
     * With {@code full}, the stream at the size it was asked for, without a software encoder's cap; without, capped
     * again. {@code fps} above 0 sets the frames a second its encoder takes; 0 is the stream's own. A hidden
     * display's encoder keeps its rate. Returns the stream's size once its encoder runs as asked.
     */
    static int[] size(boolean full, int fps) throws InterruptedException {
        Lane lane = Lane.here();
        lane.fullSize = full;
        lane.askedFps = Hidden.active() ? 0 : fps;
        long until = System.nanoTime() + SWITCH_WAIT_NS;
        while (lane.streamW == 0 || !lane.streamFits && lane.streamFull != full || lane.streamFps != lane.askedFps) {
            if (System.nanoTime() > until) {
                throw new IllegalStateException("the video stream did not restart at the size asked for");
            }
            Thread.sleep(5);
        }
        return new int[] {lane.streamW, lane.streamH};
    }

    private void streamed(int w, int h, boolean fits, boolean full) {
        lane.streamFps = setFps;
        lane.streamFits = fits;
        lane.streamFull = full;
        lane.streamH = h;
        lane.streamW = w;
    }

    /** Milliseconds the barrier may take longer than usual, because the encoder is that far behind the screen. */
    static long requestBarrier(long id) {
        Lane lane = Lane.here();
        long askedUs = System.nanoTime() / 1000;
        Video pumping = lane.pumping;
        if (pumping == null || !pumping.passedAtOnce(id, askedUs)) {
            lane.barriers.add(new long[] {id, askedUs});
        }
        long lag = lane.videoLagUs;
        return lag > REPEAT_US ? (REPEAT_US + 2 * lag) / 1000 : 0;
    }

    // The frame writer looks for a barrier only between its waits on the encoder. On the API 37 emulator (2026-12-05)
    // each wait of 10 ms took 10.5 to 19.6 ms, and a screenshot of a still screen was held 1.4 to 19.5 ms for it. A
    // barrier the encoder need not be waited for is written by the thread that was asked, behind none that waits.
    // That thread never waits for a frame being written: the host gives the agent 1.5 s to answer (D656).
    private boolean passedAtOnce(long id, long askedUs) {
        if (!writing.tryLock()) {
            return false;
        }
        try {
            if (lane.pumping != this || !lane.barriers.isEmpty() || !encodedUpTo(askedUs)) {
                return false;
            }
            writeBarrier(id);
            return true;
        } catch (IOException e) {
            return false;
        } finally {
            writing.unlock();
        }
    }

    private void writeBarrier(long id) throws IOException {
        out.writeLong(0);
        out.writeByte(FLAG_BARRIER);
        out.writeInt(8);
        out.writeLong(id);
        out.flush();
    }

    // Two lanes on the API 37 emulator, both animating after a tap: the software encoder stood still for up to 611 ms
    // at a time, the frames queued, and each came out up to 1.45 s after the screen had shown it. A barrier written
    // then, after the output on hand, was followed by the frames of the tap, and four screenshots in five showed the
    // screen before it. An encoder that keeps up is not waited for. One that is behind is waited for until it gives
    // a frame shown after the barrier was asked for, which a screen that changed in the last second has, because
    // the last frame is repeated for about that long; or until it has given nothing for longer than it was behind.
    private boolean encodedUpTo(long askedUs) {
        long lag = lane.videoLagUs;
        return lag <= REPEAT_US
                || wrotePtsUs >= askedUs
                || System.nanoTime() / 1000 - wroteAtUs >= REPEAT_US + 2 * lag;
    }

    static int[] fit(int w, int h, int maxSize, int align) {
        if (maxSize > 0 && Math.max(w, h) > maxSize) {
            double s = (double) maxSize / Math.max(w, h);
            w = (int) Math.round(w * s);
            h = (int) Math.round(h * s);
        }
        return new int[] {w & ~(align - 1), h & ~(align - 1)};
    }

    /** The format of a hidden display's stream: its encoder starts before the video connection that could ask for less. */
    static MediaFormat format(MediaCodecInfo.VideoCapabilities caps, int w, int h, int fps) {
        return format(caps, w, h, BIT_RATE, fps, false);
    }

    // Told 60 frames a second at a size it takes only at fewer, the moto g57 power's encoder (c2.qti.avc.encoder,
    // 491520 blocks a second; 1080x2400 at 60 is 612000) accepts the format and fails once it is started.
    private static int declaredRate(MediaCodecInfo.VideoCapabilities caps, int w, int h) {
        return caps.areSizeAndRateSupported(w, h, DECLARED_FPS) ? DECLARED_FPS : FPS;
    }

    private static MediaFormat format(MediaCodecInfo.VideoCapabilities caps, int w, int h, int bitRate, int fps,
            boolean constantRate) {
        MediaFormat f = new MediaFormat();
        f.setString(MediaFormat.KEY_MIME, "video/avc");
        f.setInteger(MediaFormat.KEY_BIT_RATE, bitRate);
        if (bitRate != BIT_RATE && constantRate) {
            f.setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR);
        }
        f.setInteger(MediaFormat.KEY_FRAME_RATE, declaredRate(caps, w, h));
        f.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
        f.setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED);
        f.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 10);
        f.setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, REPEAT_US);
        f.setInteger(MediaFormat.KEY_PRIORITY, 0);
        f.setInteger(MediaFormat.KEY_LATENCY, 1);
        f.setFloat("max-fps-to-encoder", (float) fps);
        f.setInteger(MediaFormat.KEY_WIDTH, w);
        f.setInteger(MediaFormat.KEY_HEIGHT, h);
        return f;
    }

    private void runHidden() throws Exception {
        out.writeInt(FOURCC_H264);
        out.writeInt(Hidden.width());
        out.writeInt(Hidden.height());
        out.flush();
        streamed(Hidden.width(), Hidden.height(), true, false);
        pump(Hidden.codec(), -1, 0, 0, 0, false);
    }

    void run() throws Exception {
        if (Hidden.active()) {
            runHidden();
            return;
        }
        Prepared made = take(null);
        MediaCodec codec = made != null ? made.codec : MediaCodec.createEncoderByType("video/avc");
        if (made != null && maxSize == 0) {
            maxSize = made.maxSize;
        }
        try {
            MediaCodecInfo.VideoCapabilities caps =
                    codec.getCodecInfo().getCapabilitiesForType("video/avc").getVideoCapabilities();
            int align = Math.max(caps.getWidthAlignment(), caps.getHeightAlignment());
            // Asked for 400 kbit/s without a rate mode, the HONOR X8's encoder sent 853 kbit/s of its lock screen.
            boolean constantRate = codec.getCodecInfo().getCapabilitiesForType("video/avc").getEncoderCapabilities()
                    .isBitrateModeSupported(MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR);
            capped = software(codec);
            lane.fullSize = false;
            lane.askedFps = 0;
            boolean first = true;
            while (true) {
                DisplayInfo di = ServiceManager.getDisplayManager().getDisplayInfo(0);
                int dw = di.getSize().getWidth();
                int dh = di.getSize().getHeight();
                int rotation = di.getRotation();
                cappedFull = lane.fullSize;
                setFps = lane.askedFps;
                int[] size = fit(dw, dh, limit(maxSize, capped && !cappedFull), align);
                Surface surface = null;
                GlRelay relay = null;
                VirtualDisplay display = null;
                IBinder legacyDisplay = null;
                boolean started = false;
                try {
                    boolean asMade = made != null && bitRate == BIT_RATE && fps == FPS && setFps == 0
                            && java.util.Arrays.equals(size, made.size);
                    if (!asMade) {
                        if (made != null) {
                            codec.reset();
                        }
                        codec.configure(format(caps, size[0], size[1], bitRate, setFps > 0 ? setFps : fps, constantRate),
                                null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
                    }
                    made = null;
                    surface = codec.createInputSurface();
                    if (relayFallback || GlRelay.wanted()) {
                        try {
                            relay = GlRelay.start(size[0], size[1], surface);
                        } catch (Exception e) {
                            System.err.println("video: no OpenGL relay, rendering straight to the encoder: " + e);
                        }
                    }
                    Surface target = relay != null ? relay.input() : surface;
                    try {
                        display = ServiceManager.getDisplayManager().createVirtualDisplay("phonedriver", size[0], size[1], 0, target);
                    } catch (Exception e) {
                        legacyDisplay = SurfaceControl.createDisplay("phonedriver", false);
                        SurfaceControl.openTransaction();
                        try {
                            SurfaceControl.setDisplaySurface(legacyDisplay, target);
                            SurfaceControl.setDisplayProjection(legacyDisplay, 0, new Rect(0, 0, dw, dh), new Rect(0, 0, size[0], size[1]));
                            SurfaceControl.setDisplayLayerStack(legacyDisplay, di.getLayerStack());
                        } finally {
                            SurfaceControl.closeTransaction();
                        }
                    }
                    codec.start();
                    started = true;
                    if (!first) {
                        out.writeLong(-1L);
                        out.writeByte(0);
                        out.writeInt(0);
                    }
                    first = false;
                    out.writeInt(FOURCC_H264);
                    out.writeInt(size[0]);
                    out.writeInt(size[1]);
                    out.flush();
                    streamed(size[0], size[1], !capped, cappedFull);
                    pump(codec, 0, dw, dh, rotation, relay == null && !capped);
                } catch (IOException e) {
                    throw e;
                } catch (Exception e) {
                    made = null;
                    int next = started ? 0 : smaller(dw, dh, maxSize, capped && !cappedFull, align);
                    if (next == 0) {
                        throw e;
                    }
                    maxSize = next;
                    System.err.println("encoder rejected " + size[0] + "x" + size[1] + ": " + e + "; retrying with max size " + maxSize);
                } finally {
                    try {
                        if (started) {
                            codec.stop();
                        }
                    } catch (Exception ignored) {
                    }
                    codec.reset();
                    if (display != null) {
                        display.release();
                    }
                    if (legacyDisplay != null) {
                        SurfaceControl.destroyDisplay(legacyDisplay);
                    }
                    if (relay != null) {
                        relay.release();
                    }
                    if (surface != null) {
                        surface.release();
                    }
                }
            }
        } finally {
            codec.release();
        }
    }

    // Android's own software codecs are named c2.android.* and OMX.google.*; from API 29 the platform also says
    // whether a vendor's codec runs on the CPU alone.
    private static boolean software(MediaCodec codec) {
        String name = codec.getName();
        return name.startsWith("c2.android.") || name.startsWith("OMX.google.")
                || Build.VERSION.SDK_INT >= 29 && codec.getCodecInfo().isSoftwareOnly();
    }

    private void pump(MediaCodec codec, int displayId, int dw, int dh, int rotation, boolean canRelay) throws IOException {
        lane.pumping = this;
        try {
            write(codec, displayId, dw, dh, rotation, canRelay);
        } finally {
            writing.lock();
            try {
                if (lane.pumping == this) {
                    lane.pumping = null;
                }
            } finally {
                writing.unlock();
            }
        }
    }

    private void write(MediaCodec codec, int displayId, int dw, int dh, int rotation, boolean canRelay) throws IOException {
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        long lastCheck = 0;
        long startedNs = System.nanoTime();
        boolean any = false;
        while (true) {
            if (lane.videoEvicted) {
                throw new IOException("a newer video connection took this lane");
            }
            if (lane.syncRequested) {
                lane.syncRequested = false;
                Bundle b = new Bundle();
                b.putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0);
                codec.setParameters(b);
            }
            if (!lane.barriers.isEmpty()) {
                int ready;
                while ((ready = codec.dequeueOutputBuffer(info, 0)) >= 0) {
                    writeOutput(codec, ready, info);
                }
                writing.lock();
                try {
                    long[] barrier;
                    while ((barrier = lane.barriers.peek()) != null && encodedUpTo(barrier[1])) {
                        lane.barriers.poll();
                        writeBarrier(barrier[0]);
                    }
                } finally {
                    writing.unlock();
                }
            }
            boolean quiet = lane.barriers.isEmpty() && System.nanoTime() / 1000 - wroteAtUs > QUIET_AFTER_US;
            int id = codec.dequeueOutputBuffer(info, quiet ? QUIET_OUTPUT_WAIT_US : OUTPUT_WAIT_US);
            if (capped && lane.fullSize != cappedFull || lane.askedFps != setFps) {
                if (id >= 0) {
                    codec.releaseOutputBuffer(id, false);
                }
                return;
            }
            long now = System.nanoTime();
            if (id >= 0) {
                any = true;
            } else if (canRelay && !any && now - startedNs > NO_OUTPUT_NS) {
                // A new display always draws once, so an encoder that has given nothing by now gets no frames.
                relayFallback = true;
                System.err.println("video: no frame from the encoder in " + NO_OUTPUT_NS / 1_000_000
                        + " ms; trying again through an OpenGL relay");
                return;
            }
            if (displayId >= 0 && now - lastCheck > DISPLAY_POLL_NS) {
                lastCheck = now;
                DisplayInfo d = ServiceManager.getDisplayManager().getDisplayInfo(displayId);
                if (d.getSize().getWidth() != dw || d.getSize().getHeight() != dh || d.getRotation() != rotation) {
                    if (id >= 0) {
                        codec.releaseOutputBuffer(id, false);
                    }
                    return;
                }
            }
            if (id < 0) {
                continue;
            }
            writeOutput(codec, id, info);
        }
    }

    // An idle screen gives the encoder no input, so a keyframe asked for then comes only when something moves. Asked
    // for at the first repeat after a change, it comes with the next repeat: the stream's last keyframe then shows
    // the still screen, and a recording started on it can open with that picture and nothing from before (D107).
    private void wrote(long ptsUs, boolean keyframe) {
        long now = System.nanoTime() / 1000;
        long lag = now - ptsUs;
        boolean timed = lag >= 0 && lag < CLOCK_LIMIT_US;
        lane.videoLagUs = timed ? lag : 0;
        lane.videoTimed = timed;
        boolean repeat = ptsUs - wrotePtsUs == REPEAT_US;
        if (!repeat) {
            unsettled = !keyframe;
        } else if (unsettled) {
            unsettled = false;
            lane.syncRequested = true;
        }
        wrotePtsUs = ptsUs;
        wroteAtUs = now;
    }

    private void writeOutput(MediaCodec codec, int id, MediaCodec.BufferInfo info) throws IOException {
        try {
            if (info.size > 0) {
                ByteBuffer buf = codec.getOutputBuffer(id);
                byte[] data = new byte[info.size];
                buf.position(info.offset);
                buf.get(data, 0, info.size);
                int flags = 0;
                if ((info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0) {
                    flags |= 1;
                }
                if ((info.flags & MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0) {
                    flags |= 2;
                }
                writing.lock();
                try {
                    out.writeLong(info.presentationTimeUs);
                    out.writeByte(flags);
                    out.writeInt(data.length);
                    out.write(data);
                    out.flush();
                    if ((flags & 1) == 0) {
                        wrote(info.presentationTimeUs, (flags & 2) != 0);
                    }
                } finally {
                    writing.unlock();
                }
            }
        } finally {
            codec.releaseOutputBuffer(id, false);
        }
    }
}
