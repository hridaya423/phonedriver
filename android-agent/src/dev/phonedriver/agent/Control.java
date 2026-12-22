package dev.phonedriver.agent;

import android.os.Build;
import android.os.Looper;
import android.os.SystemClock;
import com.genymobile.scrcpy.display.DisplayInfo;
import com.genymobile.scrcpy.wrappers.ServiceManager;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.atomic.AtomicLong;
import org.json.JSONObject;

final class Control {
    private static final int MAX_REQUEST_BYTES = 16 << 20;
    private static final byte[] CLOSE = new byte[0];

    private final DataInputStream in;
    private final DataOutputStream out;
    private final LinkedBlockingQueue<byte[]> outbox = new LinkedBlockingQueue<>();
    private final ExecutorService requests = Executors.newSingleThreadExecutor(Control::looperThread);
    private final ExecutorService gestures = Executors.newSingleThreadExecutor(Control::looperThread);
    private final ExecutorService shells = Executors.newCachedThreadPool();
    /** Frames waiting to be written, past which an offered event is dropped. */
    private static final int BEHIND = 64;
    private final AtomicLong dropped = new AtomicLong();
    /** When the host last asked for something, in ms of uptime. */
    volatile long usedAt = SystemClock.uptimeMillis();

    Control(DataInputStream in, DataOutputStream out) {
        // A request is a length and a body that arrive together: read on the raw stream, the four bytes of the length
        // cost four reads of the socket before the body's own, and each read is a syscall, on the way to the first
        // touch of a tap. Nothing else reads this stream (the hello came before, and the socket is only closed).
        this.in = new DataInputStream(new java.io.BufferedInputStream(in, 8192));
        this.out = out;
    }

    private static Thread looperThread(Runnable r) {
        return new Thread(() -> {
            Looper.prepare();
            r.run();
        });
    }

    // A screen tree is 20 KB or more of JSON, which is 240 ms of a 780 kbit/s link. A frame this long goes
    // deflated, with the top bit of its length set.
    private static final int DEFLATE_FROM = 1024;
    private static final int DEFLATED = 0x80000000;

    private static byte[] deflate(byte[] frame) {
        java.util.zip.Deflater d = new java.util.zip.Deflater(java.util.zip.Deflater.BEST_SPEED);
        d.setInput(frame);
        d.finish();
        java.io.ByteArrayOutputStream small = new java.io.ByteArrayOutputStream(frame.length / 4 + 64);
        byte[] chunk = new byte[8192];
        while (!d.finished()) {
            small.write(chunk, 0, d.deflate(chunk));
        }
        d.end();
        return small.toByteArray();
    }

    void event(JSONObject event) {
        outbox.add(Json.bytes(event));
    }

    /**
     * An event on the way of a call system_server waits for. It never waits: while the host is not keeping up it is
     * dropped, and every later one says how many were.
     */
    void offer(JSONObject event) {
        if (outbox.size() >= BEHIND) {
            dropped.incrementAndGet();
            return;
        }
        Json.put(event, "dropped", dropped.get());
        outbox.add(Json.bytes(event));
    }

    private void writer() {
        try {
            while (true) {
                byte[] frame = outbox.take();
                if (frame == CLOSE) {
                    return;
                }
                if (frame.length >= DEFLATE_FROM) {
                    byte[] small = deflate(frame);
                    out.writeInt(small.length | DEFLATED);
                    out.write(small);
                } else {
                    out.writeInt(frame.length);
                    out.write(frame);
                }
                out.flush();
            }
        } catch (IOException | InterruptedException e) {
            System.err.println("control writer ended: " + e);
        }
    }

    void run(JSONObject hello) throws IOException {
        if (!Main.version.equals(hello.optString("version"))) {
            Main.refuse(out, hello, "agent is version " + Main.version + ", host is " + hello.optString("version"));
            return;
        }
        Thread writer = new Thread(this::writer);
        writer.start();
        try {
            JSONObject reply = Json.put(new JSONObject(), "id", hello.optInt("id"));
            Lane lane = Lane.here();
            lane.control = this;
            if (lane.hidden != null && !lane.monitored) {
                lane.monitored = true;
                Monitor.start();
            }
            event(helloReply(reply));
            CrashWatch.tell(this);
            while (true) {
                int n = in.readInt();
                if (n < 0 || n > MAX_REQUEST_BYTES) {
                    throw new IOException("request length " + n);
                }
                byte[] frame = new byte[n];
                in.readFully(frame);
                usedAt = SystemClock.uptimeMillis();
                JSONObject q = Json.parse(frame);
                String op = q.optString("op");
                if ("bye".equals(op)) {
                    Lane.here().leaving = true;
                    continue;
                }
                // Listing the apps took 26 s on an emulator just booted, and every request behind it waited (D583).
                ExecutorService target = "gesture".equals(op) ? gestures
                        : "shell".equals(op) || "apps".equals(op) ? shells : requests;
                target.execute(() -> event(answer(q)));
            }
        } finally {
            CrashWatch.gone(this);
            Lane lane = Lane.here();
            if (lane.control == this) {
                lane.control = null;
            }
            requests.shutdownNow();
            gestures.shutdownNow();
            shells.shutdownNow();
            outbox.add(CLOSE);
        }
    }

    private static JSONObject helloReply(JSONObject reply) {
        DisplayInfo di = ServiceManager.getDisplayManager().getDisplayInfo(Hidden.displayId());
        JSONObject display = new JSONObject();
        Json.put(display, "w", di.getSize().getWidth());
        Json.put(display, "h", di.getSize().getHeight());
        Json.put(display, "rotation", di.getRotation());
        Json.put(reply, "ok", true);
        Json.put(reply, "api", Build.VERSION.SDK_INT);
        Json.put(reply, "model", Build.MODEL);
        Json.put(reply, "density", di.getDpi() / 160.0);
        Json.put(reply, "display", display);
        if (Hidden.active()) {
            Json.put(reply, "hidden_display", Hidden.displayId());
        }
        return reply;
    }

    private static JSONObject answer(JSONObject q) {
        JSONObject reply = Json.put(new JSONObject(), "id", q.optInt("id"));
        Json.put(reply, "now_us", System.nanoTime() / 1000);
        try {
            JSONObject result = Ops.run(q);
            Json.put(reply, "ok", true);
            for (java.util.Iterator<String> keys = result.keys(); keys.hasNext(); ) {
                String k = keys.next();
                Json.put(reply, k, result.opt(k));
            }
        } catch (Throwable t) {
            Json.put(reply, "ok", false);
            Json.put(reply, "error", t.toString());
        }
        return reply;
    }
}
