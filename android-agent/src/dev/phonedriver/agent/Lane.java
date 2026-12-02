package dev.phonedriver.agent;

import android.net.LocalSocket;
import java.io.IOException;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentLinkedQueue;

/**
 * One screen a host connection works on: the phone's own, or a hidden display of its own (decision D73). A thread
 * belongs to the lane of the thread that started it, so everything a connection runs acts on that connection's screen.
 */
final class Lane {
    static final Lane MAIN = new Lane("", null);
    private static final long TAKEOVER_NS = 3_000_000_000L;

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
    volatile long videoLagUs;
    volatile boolean videoTimed;
    volatile boolean fullSize;
    volatile int streamW;
    volatile int streamH;
    volatile boolean streamFits;
    volatile boolean streamFull;
    volatile boolean closed;
    int screenW;
    int screenH;
    private boolean controlTaken;
    private LocalSocket controlSocket;
    private boolean videoTaken;
    private volatile LocalSocket videoSocket;

    private Lane(String name, Hidden hidden) {
        this.name = name;
        this.hidden = hidden;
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
            while (hidden ? HIDDEN.containsKey(name) || OPENING.contains(name) : MAIN.controlTaken) {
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
            if (!hidden) {
                MAIN.controlTaken = true;
                MAIN.controlSocket = socket;
                return MAIN;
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
     * The lane a video connection belongs to, or null when it has none open. A video the lane already has is the
     * host's own earlier one, as for control: on a still screen its encoder gives nothing, so it never finds its
     * socket closed. The newer one takes the lane once the older thread has let go.
     */
    static synchronized Lane claimVideo(boolean hidden, String name, LocalSocket socket) throws InterruptedException {
        Lane lane = hidden ? HIDDEN.get(name) : MAIN;
        if (lane == null) {
            return null;
        }
        if (lane.videoTaken) {
            LocalSocket older = lane.videoSocket;
            lane.videoSocket = socket;
            shut(older);
            long until = System.nanoTime() + TAKEOVER_NS;
            while (lane.videoTaken) {
                long left = until - System.nanoTime();
                if (left <= 0) {
                    return null;
                }
                Lane.class.wait(Math.min(left / 1_000_000L, 50L) + 1);
            }
        }
        lane.videoTaken = true;
        lane.videoSocket = socket;
        return lane;
    }

    /** False once a newer video connection has asked for this lane. */
    boolean holdsVideo(LocalSocket socket) {
        return videoSocket == socket;
    }

    static synchronized void release(Lane lane, int kind) {
        if (kind == 'C') {
            lane.controlTaken = false;
            lane.controlSocket = null;
            if (lane.hidden != null) {
                lane.closed = true;
                HIDDEN.remove(lane.name);
                lane.hidden.close();
            }
        } else {
            lane.videoTaken = false;
        }
        Lane.class.notifyAll();
    }

    static synchronized List<Lane> all() {
        List<Lane> lanes = new ArrayList<>(HIDDEN.values());
        lanes.add(MAIN);
        return lanes;
    }
}
