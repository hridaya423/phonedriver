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
                    held.dropControl();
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

    private void dropControl() {
        LocalSocket s = controlSocket;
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

    /** The lane a video connection belongs to, or null when it has none open or already has its video. */
    static synchronized Lane claimVideo(boolean hidden, String name) {
        Lane lane = hidden ? HIDDEN.get(name) : MAIN;
        if (lane == null || lane.videoTaken) {
            return null;
        }
        lane.videoTaken = true;
        return lane;
    }

    static synchronized void release(Lane lane, int kind) {
        if (kind == 'C') {
            lane.controlTaken = false;
            lane.controlSocket = null;
            Lane.class.notifyAll();
            if (lane.hidden != null) {
                lane.closed = true;
                HIDDEN.remove(lane.name);
                lane.hidden.close();
            }
        } else {
            lane.videoTaken = false;
        }
    }

    static synchronized List<Lane> all() {
        List<Lane> lanes = new ArrayList<>(HIDDEN.values());
        lanes.add(MAIN);
        return lanes;
    }
}
