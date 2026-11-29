package dev.phonedriver.agent;

import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;
import org.json.JSONObject;

/**
 * The person's stop (decision D238): Volume Down pressed twice within 400 ms on the phone. From then on the agent
 * injects nothing, lifts a gesture it is in the middle of, and refuses every op that acts, until the host sends
 * {@code resume}.
 */
final class Stop {
    static final String REFUSED = "the person stopped the agent at ";
    private static final int KEY_VOLUMEDOWN = 114;
    private static final long WITHIN_US = 400_000;
    private static final Object LOCK = new Object();

    static volatile boolean stopped;
    private static volatile String at = "";
    private static long lastDownUs = Long.MIN_VALUE / 2;

    static void start() {
        RawInput.listen((type, code, value, timeUs) -> {
            if (type == RawInput.EV_KEY && code == KEY_VOLUMEDOWN && value == 1) {
                pressed(timeUs);
            }
        });
    }

    private static void pressed(long timeUs) {
        boolean twice;
        synchronized (LOCK) {
            twice = timeUs - lastDownUs <= WITHIN_US;
            lastDownUs = twice ? Long.MIN_VALUE / 2 : timeUs;
            if (!twice || stopped) {
                return;
            }
            at = new SimpleDateFormat("HH:mm:ss", Locale.ROOT).format(new Date());
            stopped = true;
            LOCK.notifyAll();
        }
        System.err.println("stopped by Volume Down twice at " + at);
        JSONObject e = Json.put(Json.put(new JSONObject(), "ev", "stopped"), "at", at);
        for (Lane lane : Lane.all()) {
            Control c = lane.control;
            if (c != null) {
                c.event(e);
            }
        }
    }

    static void resume() {
        synchronized (LOCK) {
            stopped = false;
        }
    }

    static void refuseIfStopped() {
        if (stopped) {
            throw new IllegalStateException(REFUSED + at);
        }
    }

    /** Waits {@code ms}, or less when the person stops the agent meanwhile; true when they did. */
    static boolean waitUnlessStopped(long ms) {
        long until = android.os.SystemClock.uptimeMillis() + ms;
        synchronized (LOCK) {
            while (!stopped) {
                long left = until - android.os.SystemClock.uptimeMillis();
                if (left <= 0) {
                    return false;
                }
                try {
                    LOCK.wait(left);
                } catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                    return stopped;
                }
            }
            return true;
        }
    }

    private Stop() {}
}
