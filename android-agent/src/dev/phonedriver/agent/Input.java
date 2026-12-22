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
import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.TreeSet;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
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
        String ids;
        if (ps.length == 1) {
            ids = ps[0].id + " ";
        } else {
            Pointer[] inOrder = ps.clone();
            Arrays.sort(inOrder, (a, b) -> Integer.compare(a.t[0], b.t[0]));
            StringBuilder all = new StringBuilder();
            for (Pointer p : inOrder) {
                all.append(p.id).append(' ');
            }
            ids = all.toString();
        }
        try {
            Files.write(FINGERS_MARK.toPath(), ids.getBytes(StandardCharsets.US_ASCII));
        } catch (IOException e) {
            System.err.println("fingers mark: " + e);
        }
    }

    // An agent from before the mark left none, so the first agent that has run on a device asks Android, once, which
    // fingers injection still holds. `dumpsys input` takes 33 to 44 ms (API 37).
    private static final File FINGERS_ASKED = new File("/data/local/tmp/phonedriver-fingers-asked");
    private static final Pattern HELD = Pattern.compile("DeviceId\\(-1\\):\\[touchingPointers=\\[(.*?)\\]");
    private static final Pattern HELD_ID = Pattern.compile("Pointer\\(id=(\\d+)");

    static void liftFingersLeftByAnEndedAgent() {
        try {
            if (FINGERS_MARK.exists()) {
                String ids = new String(Files.readAllBytes(FINGERS_MARK.toPath()), StandardCharsets.US_ASCII);
                List<Integer> marked = new ArrayList<>();
                for (String id : ids.trim().split(" ")) {
                    marked.add(Integer.parseInt(id));
                }
                lift(marked);
                FINGERS_MARK.delete();
            } else if (!FINGERS_ASKED.exists()) {
                lift(heldByInjection());
            }
            FINGERS_ASKED.createNewFile();
        } catch (IOException | NumberFormatException e) {
            System.err.println("fingers left down: " + e);
        }
    }

    private static void lift(List<Integer> ids) {
        List<Pointer> left = new ArrayList<>();
        for (int id : ids) {
            Pointer p = new Pointer();
            p.id = id;
            left.add(p);
        }
        lift(left, SystemClock.uptimeMillis());
    }

    /** The pointers injected touches hold on the main display now, from the first touch state `dumpsys input` prints. */
    private static List<Integer> heldByInjection() throws IOException {
        Process dumpsys = new ProcessBuilder("dumpsys", "input").redirectErrorStream(true).start();
        TreeSet<Integer> ids = new TreeSet<>();
        try (BufferedReader out = new BufferedReader(
                new InputStreamReader(dumpsys.getInputStream(), StandardCharsets.UTF_8))) {
            boolean states = false;
            boolean main = false;
            for (String line = out.readLine(); line != null; line = out.readLine()) {
                if (line.contains("TouchStatesByDisplay:")) {
                    states = true;
                } else if (states && line.contains("CursorStatesByDisplay")) {
                    break;
                } else if (states && line.contains("LogicalDisplayId ")) {
                    main = line.trim().equals("LogicalDisplayId 0:");
                } else if (states && main) {
                    for (Matcher held = HELD.matcher(line); held.find();) {
                        for (Matcher id = HELD_ID.matcher(held.group(1)); id.find();) {
                            ids.add(Integer.parseInt(id.group(1)));
                        }
                    }
                }
            }
        } finally {
            dumpsys.destroy();
        }
        return new ArrayList<>(ids);
    }

    /**
     * With `rested`, the finger moves in real time and its rest before the lift is only stamped, not waited for: every
     * event is dated earlier by the rest's length, so the app reads the same path and speed (decision D1360).
     */
    static void gesture(JSONArray pointers, boolean rested) throws JSONException {
        TreeSet<Integer> times = new TreeSet<>();
        Pointer[] ps = parse(pointers, times);
        if (ps.length == 1 && ps[0].t.length == 2 && ps[0].t[0] == 0 && ps[0].t[1] >= 0) {
            downAndUp(ps[0]);
            return;
        }
        markFingers(ps);
        List<Pointer> active = new ArrayList<>();
        long downTime = 0;
        try {
            int lastT = times.last();
            int rest = rested ? lastT - lastMove(ps[0]) : 0;
            long start = SystemClock.uptimeMillis() - rest;
            for (int t : times) {
                long wait = t > lastT - rest ? 0 : start + rest + t - SystemClock.uptimeMillis();
                if (wait > 0 ? Stop.waitUnlessStopped(wait) : Stop.stopped) {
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
                        downTime = SystemClock.uptimeMillis() - rest;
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
        } finally {
            lift(active, downTime);
            FINGERS_MARK.delete();
        }
    }

    /** When the finger last moved: a rest's samples shake by half a pixel. */
    private static int lastMove(Pointer p) {
        int k = p.t.length - 1;
        while (k > 0 && Math.abs(p.x[k] - p.x[k - 1]) <= 1 && Math.abs(p.y[k] - p.y[k - 1]) <= 1) {
            k--;
        }
        return p.t[k];
    }

    /**
     * One finger put down and taken up with nothing between: a tap, and a press held for its plan's length. The events,
     * their stamps and their modes are the ones the plan above gives a single finger with two points that starts now,
     * without a time set, a list of fingers or the plan's walks over them.
     */
    private static void downAndUp(Pointer p) {
        List<Pointer> one = java.util.Collections.singletonList(p);
        p.curX = p.x[0];
        p.curY = p.y[0];
        markFingers(new Pointer[] {p});
        long downTime = 0;
        boolean down = false;
        boolean lifted = false;
        try {
            downTime = SystemClock.uptimeMillis();
            // The plan restarts at the real down (D310), so the up keeps its distance from the down's planned moment.
            long at = downTime + p.t[1] - p.t[0];
            Stop.refuseIfStopped();
            down = true;
            send(MotionEvent.ACTION_DOWN, one, downTime, downTime, false);
            // A plan with two moments checks for the stop before each of them; one with a single moment checks once.
            if (at > downTime) {
                long wait = at - SystemClock.uptimeMillis();
                if (wait > 0 ? Stop.waitUnlessStopped(wait) : Stop.stopped) {
                    Stop.refuseIfStopped();
                }
            }
            p.curX = p.x[1];
            p.curY = p.y[1];
            send(MotionEvent.ACTION_UP, one, downTime, at, true);
            lifted = true;
        } finally {
            if (down && !lifted) {
                cancel(one, downTime);
            }
            FINGERS_MARK.delete();
        }
    }

    /** Takes every finger still down off the glass, past the stop: it ends what was already there. */
    private static void lift(List<Pointer> active, long downTime) {
        // A cancel has to name exactly the fingers that are down, and the last one may not have landed: a later
        // finger not yet sent, or the one whose event the system rejected.
        while (!active.isEmpty() && !cancel(active, downTime)) {
            active.remove(active.size() - 1);
        }
        active.clear();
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
