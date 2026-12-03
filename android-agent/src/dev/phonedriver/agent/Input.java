package dev.phonedriver.agent;

import android.os.Build;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.InputEvent;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import com.genymobile.scrcpy.wrappers.InputManager;
import com.genymobile.scrcpy.wrappers.ServiceManager;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.TreeSet;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

final class Input {
    private static final int ASYNC = InputManager.INJECT_INPUT_EVENT_MODE_ASYNC;
    private static final int FINISH = InputManager.INJECT_INPUT_EVENT_MODE_WAIT_FOR_FINISH;

    /** How long an app waits for the keyboard to answer a key before it handles the key itself; it handles the key
     * again when the keyboard answers (decision D319). */
    static final long KEYBOARD_TURN_MS = 2500;

    private static final ThreadLocal<long[]> slowest = new ThreadLocal<>();

    /** Forgets the keys this thread has sent. */
    static void startKeys() {
        slowest.remove();
    }

    /** The longest a key this thread sent since `startKeys` took from its DOWN to its UP being handled, in ms, or -1
     * when it sent none. */
    static long slowestKeyMs() {
        long[] s = slowest.get();
        return s == null ? -1 : s[0];
    }

    private static void sent(long downAt) {
        long ms = SystemClock.uptimeMillis() - downAt;
        long[] s = slowest.get();
        if (s == null) {
            slowest.set(new long[] {ms});
        } else {
            s[0] = Math.max(s[0], ms);
        }
    }

    private static void aim(InputEvent e) {
        // Before Android 10 an event cannot name a display, and each try left a stack trace in logcat (API 26).
        if (Build.VERSION.SDK_INT >= 29) {
            InputManager.setDisplayId(e, Hidden.displayId());
        }
    }

    private static void inject(InputEvent e, int mode) {
        Stop.refuseIfStopped();
        aim(e);
        if (!ServiceManager.getInputManager().injectInputEvent(e, mode)) {
            throw new IllegalStateException("the system rejected an input event");
        }
    }

    static void key(int keycode, String action) {
        if (Hidden.active() && (keycode == KeyEvent.KEYCODE_POWER || keycode == KeyEvent.KEYCODE_SLEEP
                || keycode == KeyEvent.KEYCODE_WAKEUP)) {
            throw new IllegalStateException("the hidden display has no power button; the phone's own screen is left as it is");
        }
        long now = SystemClock.uptimeMillis();
        if (!"up".equals(action)) {
            inject(new KeyEvent(now, now, KeyEvent.ACTION_DOWN, keycode, 0), "down".equals(action) ? FINISH : ASYNC);
        }
        if (!"down".equals(action)) {
            inject(new KeyEvent(now, now, KeyEvent.ACTION_UP, keycode, 0), FINISH);
        }
        sent(now);
    }

    static void selectAll() {
        long now = SystemClock.uptimeMillis();
        inject(new KeyEvent(now, now, KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_A, 0, KeyEvent.META_CTRL_ON), ASYNC);
        inject(new KeyEvent(now, now, KeyEvent.ACTION_UP, KeyEvent.KEYCODE_A, 0, KeyEvent.META_CTRL_ON), FINISH);
        sent(now);
    }

    static void collapsePanels() {
        if (Hidden.active()) {
            return;
        }
        ServiceManager.getStatusBarManager().collapsePanels();
    }

    static void expandNotifications() {
        if (Hidden.active()) {
            throw new IllegalStateException("the hidden display has no notification shade");
        }
        ServiceManager.getStatusBarManager().expandNotificationsPanel();
    }

    private static final class Pointer {
        int id;
        int[] t;
        float[] x;
        float[] y;
        float curX;
        float curY;
    }

    private static Pointer[] parse(JSONArray pointers, TreeSet<Integer> times) throws JSONException {
        Pointer[] ps = new Pointer[pointers.length()];
        for (int i = 0; i < ps.length; i++) {
            JSONObject o = pointers.getJSONObject(i);
            JSONArray path = o.getJSONArray("path");
            Pointer p = new Pointer();
            p.id = o.optInt("id", i);
            p.t = new int[path.length()];
            p.x = new float[path.length()];
            p.y = new float[path.length()];
            for (int k = 0; k < path.length(); k++) {
                JSONObject pt = path.getJSONObject(k);
                p.t[k] = pt.getInt("t_ms");
                p.x[k] = (float) pt.getDouble("x");
                p.y[k] = (float) pt.getDouble("y");
                times.add(p.t[k]);
            }
            ps[i] = p;
        }
        return ps;
    }

    // An agent can end with fingers down: a reset of the adb connection ends it, and Android keeps them down and refuses
    // the touches that follow as an inconsistent stream (API 37). The mark tells the next agent which to cancel.
    private static final File FINGERS_MARK = new File("/data/local/tmp/phonedriver-fingers");

    private static void markFingers(Pointer[] ps) {
        // A hidden display goes with its agent, and its fingers with it.
        if (Hidden.active()) {
            return;
        }
        Pointer[] inOrder = ps.clone();
        Arrays.sort(inOrder, (a, b) -> Integer.compare(a.t[0], b.t[0]));
        StringBuilder ids = new StringBuilder();
        for (Pointer p : inOrder) {
            ids.append(p.id).append(' ');
        }
        try {
            Files.write(FINGERS_MARK.toPath(), ids.toString().getBytes(StandardCharsets.US_ASCII));
        } catch (IOException e) {
            System.err.println("fingers mark: " + e);
        }
    }

    static void liftFingersLeftByAnEndedAgent() {
        if (!FINGERS_MARK.exists()) {
            return;
        }
        try {
            List<Pointer> left = new ArrayList<>();
            String ids = new String(Files.readAllBytes(FINGERS_MARK.toPath()), StandardCharsets.US_ASCII);
            for (String id : ids.trim().split(" ")) {
                Pointer p = new Pointer();
                p.id = Integer.parseInt(id);
                left.add(p);
            }
            // A cancel has to name exactly the fingers that are down, and a later one may not have landed yet.
            while (!left.isEmpty() && !cancel(left, SystemClock.uptimeMillis())) {
                left.remove(left.size() - 1);
            }
        } catch (IOException | NumberFormatException e) {
            System.err.println("fingers mark: " + e);
        }
        FINGERS_MARK.delete();
    }

    static void gesture(JSONArray pointers) throws JSONException {
        TreeSet<Integer> times = new TreeSet<>();
        Pointer[] ps = parse(pointers, times);
        markFingers(ps);
        List<Pointer> active = new ArrayList<>();
        long start = SystemClock.uptimeMillis();
        long downTime = 0;
        int lastT = times.last();
        for (int t : times) {
            long wait = start + t - SystemClock.uptimeMillis();
            if (wait > 0 ? Stop.waitUnlessStopped(wait) : Stop.stopped) {
                lift(active, downTime);
                Stop.refuseIfStopped();
            }
            for (Pointer p : ps) {
                if (p.t[0] != t) {
                    continue;
                }
                p.curX = p.x[0];
                p.curY = p.y[0];
                active.add(p);
                if (active.size() == 1) {
                    downTime = SystemClock.uptimeMillis();
                    // React Native's Android list flings by the velocity of the touches' event times: moves the agent
                    // sent late and back to back, stamped when sent, read as thousands of points a second, and the
                    // list went on past a screen or back after the finger held still (testbed, API 37 emulator,
                    // decision D310). So the plan restarts at the real down and every event carries its planned time.
                    start = downTime - t;
                    send(MotionEvent.ACTION_DOWN, active, downTime, downTime, false);
                } else {
                    send(MotionEvent.ACTION_POINTER_DOWN | ((active.size() - 1) << 8), active, downTime, start + t,
                            false);
                }
            }
            boolean moved = false;
            for (Pointer p : active) {
                for (int k = 1; k < p.t.length - 1; k++) {
                    if (p.t[k] == t) {
                        p.curX = p.x[k];
                        p.curY = p.y[k];
                        moved = true;
                    }
                }
            }
            if (moved) {
                send(MotionEvent.ACTION_MOVE, active, downTime, start + t, false);
            }
            for (Pointer p : ps) {
                int last = p.t.length - 1;
                if (p.t[last] != t || !active.contains(p)) {
                    continue;
                }
                if (last > 0) {
                    p.curX = p.x[last];
                    p.curY = p.y[last];
                }
                boolean finish = active.size() == 1 && t == lastT;
                int action = active.size() == 1
                        ? MotionEvent.ACTION_UP
                        : MotionEvent.ACTION_POINTER_UP | (active.indexOf(p) << 8);
                send(action, active, downTime, start + t, finish);
                active.remove(p);
            }
        }
        FINGERS_MARK.delete();
    }

    /** Takes every finger still down off the glass, past the stop: it ends what was already there. */
    private static void lift(List<Pointer> active, long downTime) {
        if (active.isEmpty()) {
            return;
        }
        cancel(active, downTime);
        active.clear();
        FINGERS_MARK.delete();
    }

    private static boolean cancel(List<Pointer> fingers, long downTime) {
        MotionEvent ev = motion(MotionEvent.ACTION_CANCEL, fingers, downTime, SystemClock.uptimeMillis());
        try {
            aim(ev);
            return ServiceManager.getInputManager().injectInputEvent(ev, FINISH);
        } finally {
            ev.recycle();
        }
    }

    private static void send(int action, List<Pointer> active, long downTime, long at, boolean finish) {
        MotionEvent ev = motion(action, active, downTime, at);
        try {
            inject(ev, finish ? FINISH : ASYNC);
        } finally {
            ev.recycle();
        }
    }

    private static MotionEvent motion(int action, List<Pointer> active, long downTime, long at) {
        int n = active.size();
        MotionEvent.PointerProperties[] props = new MotionEvent.PointerProperties[n];
        MotionEvent.PointerCoords[] coords = new MotionEvent.PointerCoords[n];
        for (int i = 0; i < n; i++) {
            Pointer p = active.get(i);
            props[i] = new MotionEvent.PointerProperties();
            props[i].id = p.id;
            props[i].toolType = MotionEvent.TOOL_TYPE_FINGER;
            coords[i] = new MotionEvent.PointerCoords();
            coords[i].x = p.curX;
            coords[i].y = p.curY;
            coords[i].pressure = action == MotionEvent.ACTION_UP ? 0f : 1f;
            coords[i].size = 1f;
        }
        return MotionEvent.obtain(downTime, at, action, n, props, coords,
                0, 0, 1f, 1f, 0, 0, InputDevice.SOURCE_TOUCHSCREEN, 0);
    }

    static void keys(String text) {
        KeyCharacterMap map = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD);
        List<KeyEvent[]> all = new ArrayList<>();
        for (int i = 0; i < text.length(); ) {
            int cp = text.codePointAt(i);
            KeyEvent[] events = map.getEvents(Character.toChars(cp));
            if (events == null) {
                throw new IllegalArgumentException("unmappable character U+" + Integer.toHexString(cp).toUpperCase() + " at " + i);
            }
            all.add(events);
            i += Character.charCount(cp);
        }
        for (KeyEvent[] events : all) {
            long at = SystemClock.uptimeMillis();
            for (int k = 0; k < events.length; k++) {
                inject(events[k], k == events.length - 1 ? FINISH : ASYNC);
            }
            sent(at);
        }
    }

    private Input() {}
}
