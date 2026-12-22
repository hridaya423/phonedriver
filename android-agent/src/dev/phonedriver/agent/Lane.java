package dev.phonedriver.agent;

import android.net.LocalSocket;
import android.os.SystemClock;
import java.io.IOException;
import com.genymobile.scrcpy.display.DisplayInfo;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentLinkedQueue;
import java.util.concurrent.atomic.AtomicLong;

/**
 * One screen a host connection works on: the phone's own, or a hidden display of its own (decision D73). A thread
 * belongs to the lane of the thread that started it, so everything a connection runs acts on that connection's screen.
 */
final class Lane {
    static final Lane MAIN = new Lane("", null);
    private static final long TAKEOVER_NS = 3_000_000_000L;
    private static final long VIDEO_TAKEOVER_NS = 10_000_000_000L;

    private static final InheritableThreadLocal<Lane> HERE = new InheritableThreadLocal<Lane>() {
        @Override
        protected Lane initialValue() {
            return MAIN;
        }
    };
    private static final Map<String, Lane> HIDDEN = new HashMap<>();
    private static final Set<String> OPENING = new HashSet<>();
    private static final Object ONE_OPEN = new Object();

    final String name;
    final Hidden hidden;
    volatile Control control;
    volatile boolean syncRequested;
    final ConcurrentLinkedQueue<long[]> barriers = new ConcurrentLinkedQueue<>();
    /** The stream whose frame writer is running on this lane, or null between two encoders. */
    volatile Video pumping;
    volatile long videoLagUs;
    volatile boolean videoTimed;
    volatile boolean fullSize;
    /** The frames a second a recording asked the stream for, and what the running encoder was set up with; 0 is the
     * stream's own rate. */
    volatile int askedFps;
    volatile int streamFps;
    volatile int streamW;
    volatile int streamH;
    volatile boolean streamFits;
    volatile boolean streamFull;
    volatile boolean closed;
    /** A hidden lane's monitor runs from its first control connection until the lane closes (D1266). */
    boolean monitored;
    int screenW;
    int screenH;
    private boolean controlTaken;
    /** The host said goodbye on the control stream that holds the lane. */
    volatile boolean leaving;
    /** When the lane's host connection went without a goodbye, and 0 while it has one or left (decision D820). */
    private long lostAt;
    private LocalSocket controlSocket;
    private LocalSocket videoSocket;
    volatile boolean videoEvicted;
    private boolean videoTaken;
    final TreeCache tree = new TreeCache();
    volatile boolean dark;
    volatile Set<Integer> barWindows = Collections.emptySet();
    private final AtomicLong stirs = new AtomicLong();
    private volatile long stirredAt = System.nanoTime();
    private Sentinel sentinel;
    private boolean unwatchable;

    private Lane(String name, Hidden hidden) {
        this.name = name;
        this.hidden = hidden;
    }

    /** Something on this lane's display may have changed. */
    void stir() {
        stirredAt = System.nanoTime();
        stirs.incrementAndGet();
    }

    /**
     * The compositor drew a frame on this lane's display, so what it showed a moment ago says nothing about what it
     * shows now and every held tree is stale.
     */
    void painted() {
        stirredAt = System.nanoTime();
        stirs.incrementAndGet();
    }

    long stirs() {
        return stirs.get();
    }

    long stirredAt() {
        return stirredAt;
    }

    synchronized boolean watched() {
        return sentinel != null;
    }

    synchronized void watch(DisplayInfo di) {
        if (unwatchable || (sentinel != null && sentinel.fits(di))) {
            return;
        }
        unwatch();
        try {
            sentinel = Sentinel.open(this, di);
        } catch (Exception e) {
            unwatchable = true;
            System.err.println("tree: no mirror of display " + displayId() + ", so every read walks it: " + e);
        }
        stir();
    }

    private synchronized void unwatch() {
        if (sentinel != null) {
            sentinel.close();
            sentinel = null;
        }
    }

    static Lane here() {
        return HERE.get();
    }

    void enter() {
        HERE.set(this);
    }

    int displayId() {
        return hidden == null ? 0 : hidden.id;
    }

    /**
     * The lane a control connection asked for, with its display opened. Throws when the lane stays taken or the phone
     * gives no display. A connection that holds the lane is the host's own earlier one, because only the daemon that
     * launched this agent knows its token, so the newer hello takes the lane: the older connection is shut and the
     * lane is claimed once its thread has let go. Waiting for the host to close it did not hold: a daemon's dropped
     * device handle can stay open for as long as the daemon asks again (decision D515).
     */
    static Lane claimControl(boolean hidden, String name, LocalSocket socket) throws Exception {
        synchronized (Lane.class) {
            long until = System.nanoTime() + TAKEOVER_NS;
            while (hidden ? taken(name) || OPENING.contains(name) : MAIN.controlTaken) {
                long left = until - System.nanoTime();
                if (left <= 0) {
                    throw new IllegalStateException(
                            "lane in use: " + (!hidden ? "the phone's own screen" : name.isEmpty() ? "hidden" : name));
                }
                Lane held = hidden ? HIDDEN.get(name) : MAIN;
                if (held != null) {
                    shut(held.controlSocket);
                }
                Lane.class.wait(Math.min(left / 1_000_000L, 50L) + 1);
            }
            Lane kept = hidden ? HIDDEN.get(name) : MAIN;
            if (kept != null) {
                kept.controlTaken = true;
                kept.controlSocket = socket;
                kept.lostAt = 0;
                kept.leaving = false;
                return kept;
            }
            OPENING.add(name);
        }
        Lane lane = null;
        try {
            synchronized (ONE_OPEN) {
                lane = new Lane(name, Hidden.open(name));
            }
            lane.controlTaken = true;
            lane.controlSocket = socket;
            return lane;
        } finally {
            synchronized (Lane.class) {
                OPENING.remove(name);
                if (lane != null) {
                    HIDDEN.put(name, lane);
                }
                Lane.class.notifyAll();
            }
        }
    }

    private static boolean taken(String name) {
        Lane lane = HIDDEN.get(name);
        return lane != null && lane.controlTaken;
    }

    /** Whether some screen is still kept for a host that went without a goodbye. */
    static synchronized boolean awaited() {
        for (Lane lane : all()) {
            if (lane.lostAt != 0) {
                return true;
            }
        }
        return false;
    }

    private void drop() {
        lostAt = 0;
        if (hidden != null) {
            closed = true;
            HIDDEN.remove(name);
            hidden.close();
        }
    }

    private void expireAfter(long since) {
        Thread wait = new Thread(() -> {
            SystemClock.sleep(Main.LOST_HOST_MS);
            synchronized (Lane.class) {
                if (lostAt != since) {
                    return;
                }
                System.err.println("no host came back for lane " + (hidden == null ? "main" : "\"" + name + "\""));
                drop();
            }
            Main.maybeExit();
        });
        wait.setDaemon(true);
        wait.start();
    }

    private static void shut(LocalSocket s) {
        if (s == null) {
            return;
        }
        try {
            s.shutdownInput();
        } catch (IOException ignored) {
        }
        try {
            s.shutdownOutput();
        } catch (IOException ignored) {
        }
    }

    /**
     * The lane a video connection belongs to, or null when no such lane is open. A video connection that already holds
     * it is the host's own earlier one, as for control, and is ended first: left in place, the newer connection was
     * dropped here and its host never got a frame (decision D561). Null also when the older one has not let go in time.
     */
    static synchronized Lane claimVideo(boolean hidden, String name, LocalSocket socket) throws InterruptedException {
        long until = System.nanoTime() + VIDEO_TAKEOVER_NS;
        Lane lane = hidden ? HIDDEN.get(name) : MAIN;
        while (lane != null && lane.videoTaken) {
            long left = until - System.nanoTime();
            if (left <= 0) {
                return null;
            }
            lane.videoEvicted = true;
            shut(lane.videoSocket);
            Lane.class.wait(Math.min(left / 1_000_000L, 50L) + 1);
            lane = hidden ? HIDDEN.get(name) : MAIN;
        }
        if (lane != null) {
            lane.videoTaken = true;
            lane.videoEvicted = false;
            lane.videoSocket = socket;
        }
        return lane;
    }

    static synchronized void release(Lane lane, int kind) {
        if (kind == 'C') {
            lane.controlTaken = false;
            lane.controlSocket = null;
            lane.unwatch();
            Lane.class.notifyAll();
            if (lane.leaving) {
                lane.drop();
            } else {
                lane.lostAt = System.nanoTime();
                lane.expireAfter(lane.lostAt);
            }
        } else {
            lane.videoTaken = false;
            lane.videoSocket = null;
            Lane.class.notifyAll();
        }
    }

    static synchronized List<Lane> all() {
        List<Lane> lanes = new ArrayList<>(HIDDEN.values());
        lanes.add(MAIN);
        return lanes;
    }
}
