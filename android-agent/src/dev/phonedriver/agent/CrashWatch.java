package dev.phonedriver.agent;

import android.app.IActivityController;
import android.content.Intent;
import android.os.SystemClock;
import java.io.BufferedReader;
import java.io.FileReader;
import java.io.FileWriter;
import java.io.IOException;
import java.io.InputStreamReader;
import java.lang.reflect.Method;
import java.util.List;
import java.util.concurrent.CopyOnWriteArrayList;
import org.json.JSONObject;

/**
 * Android's activity controller, which system_server calls as an app crashes or stops answering (decision D681).
 * There is one for the whole device, setting it replaces whoever holds it without telling them, and it is only taken
 * while `dumpsys` shows none. Android calls only the controller it holds, so each call says it is still this one.
 */
final class CrashWatch {
    // `dumpsys activity processes` is written while system_server holds its locks, 250 to 870 ms on a loaded API 37
    // emulator, so it is read only after a long silence.
    private static final long SILENT_CHECK_MS = 60_000;
    private static final long HELD_CHECK_MS = 15_000;
    private static final long HOST_IDLE_MS = 60_000;
    private static final long TICK_MS = 500;
    private static final int STACK_FRAMES = 128;
    private static final int LINE_CHARS = 2_000;
    private static final String WRITTEN = "/data/local/tmp/phonedriver-controller";

    private static final List<Control> HOSTS = new CopyOnWriteArrayList<>();
    private static volatile boolean known;
    private static volatile boolean live;
    private static volatile long heardAt;
    /** Uptime at which this agent's controller became the one Android calls, and has been since. */
    private static volatile long liveSince;
    private static volatile long slowestNs;
    private static String ours;
    private static boolean released;

    private static final IActivityController.Stub CONTROLLER = new IActivityController.Stub() {
        // system_server holds its global locks across these calls and waits for each to return, and each answer lets
        // Android go on as it would with no controller. Nothing on their way takes a lock or writes to a stream:
        // another thread may hold either while it waits for system_server, which the watchdog then kills.
        @Override
        public boolean activityStarting(Intent intent, String pkg) {
            long began = System.nanoTime();
            heard();
            took(began);
            return true;
        }

        @Override
        public boolean activityResuming(String pkg) {
            long began = System.nanoTime();
            heard();
            took(began);
            return true;
        }

        @Override
        public boolean appCrashed(String processName, int pid, String shortMsg, String longMsg, long timeMillis,
                String stackTrace) {
            long began = System.nanoTime();
            try {
                JSONObject e = event("crashed", processName);
                Json.put(e, "short", line(shortMsg));
                Json.put(e, "long", line(longMsg));
                send(Json.put(e, "stack", frames(stackTrace)));
            } catch (Throwable ignored) {
            }
            took(began);
            return true;
        }

        @Override
        public int appEarlyNotResponding(String processName, int pid, String annotation) {
            long began = System.nanoTime();
            try {
                send(Json.put(event("not_responding", processName), "what", line(annotation)));
            } catch (Throwable ignored) {
            }
            took(began);
            return 0;
        }

        @Override
        public int appNotResponding(String processName, int pid, String processStats) {
            return 0;
        }

        @Override
        public int systemNotResponding(String msg) {
            // Zero or more keeps a hung system alive; -1 lets its watchdog restart it.
            return -1;
        }
    };

    /** True only on QEMU-backed Android emulators, never on a physical phone tunneled onto localhost:5555. */
    static boolean isEmulator() {
        return "1".equals(property("ro.boot.qemu")) || "1".equals(property("ro.kernel.qemu"));
    }

    private static String property(String key) {
        try {
            Class<?> c = Class.forName("android.os.SystemProperties");
            return (String) c.getMethod("get", String.class, String.class).invoke(null, key, "");
        } catch (ReflectiveOperationException | RuntimeException e) {
            return "";
        }
    }

    static void start() {
        Thread t = new Thread(CrashWatch::loop, "crash-watch");
        t.setDaemon(true);
        t.start();
    }

    /** Tells a control stream that has just opened whether faults are being pushed, once that is known. */
    static void tell(Control control) {
        HOSTS.add(control);
        if (known) {
            control.offer(state());
        }
    }

    static void gone(Control control) {
        HOSTS.remove(control);
    }

    private static void took(long beganNs) {
        slowestNs = Math.max(slowestNs, System.nanoTime() - beganNs);
    }

    private static void heard() {
        try {
            heardAt = SystemClock.uptimeMillis();
            set(true);
        } catch (Throwable ignored) {
        }
    }

    private static JSONObject event(String name, String process) {
        return Json.put(Json.put(new JSONObject(), "ev", name), "process", process);
    }

    private static JSONObject state() {
        JSONObject state = Json.put(Json.put(new JSONObject(), "ev", "fault_watch"), "live", live);
        // How long this agent has held the controller without a break: a host that hears of it only now still knows
        // the call it is judging was watched from before it began.
        Json.put(state, "live_ms", live ? SystemClock.uptimeMillis() - liveSince : 0);
        // The longest a call Android waited on has been held here.
        return Json.put(state, "slowest_us", slowestNs / 1_000);
    }

    private static void send(JSONObject event) {
        for (Control c : HOSTS) {
            c.offer(event);
        }
    }

    /**
     * A message's first line. A line too long to send is left at its first colon, which ends an exception's class
     * name: whole or not at all, since a cut line could end inside a secret.
     */
    private static String line(String text) {
        if (text == null) {
            return "";
        }
        int end = text.indexOf('\n');
        String first = end < 0 ? text : text.substring(0, end);
        if (first.length() <= LINE_CHARS) {
            return first;
        }
        int colon = first.indexOf(':');
        return colon < 0 || colon > LINE_CHARS ? "" : first.substring(0, colon);
    }

    /** The exception's line and its frames, whole lines only. */
    private static String frames(String stack) {
        if (stack == null) {
            return "";
        }
        StringBuilder kept = new StringBuilder();
        int frames = 0;
        for (String each : stack.split("\n")) {
            if (kept.length() == 0) {
                kept.append(line(each));
            } else if (each.trim().startsWith("at ") && frames++ < STACK_FRAMES) {
                kept.append('\n').append(line(each));
            }
        }
        return kept.toString();
    }

    private static void loop() {
        long checked = 0;
        while (true) {
            long now = SystemClock.uptimeMillis();
            long silent = now - Math.max(checked, heardAt);
            if (checked == 0 || (silent >= (live ? SILENT_CHECK_MS : HELD_CHECK_MS)
                    && hostUsedSince(now - HOST_IDLE_MS))) {
                checked = now;
                try {
                    check();
                } catch (Throwable t) {
                    System.err.println("crash watch: " + t);
                    set(false);
                }
            }
            SystemClock.sleep(TICK_MS);
        }
    }

    private static boolean hostUsedSince(long since) {
        for (Control c : HOSTS) {
            if (c.usedAt >= since) {
                return true;
            }
        }
        return false;
    }

    // `am monitor` and `monkey` set the controller to nothing when they end. An agent is ended with its shell stream,
    // before it can give the controller back (a shutdown hook that tried did not, API 37 emulator), so the controller
    // stays, dead, until Android next calls it: the next agent knows it by the line the last one wrote down.
    private static synchronized void check() throws Exception {
        if (released) {
            return;
        }
        String held = holder();
        if (ControllerSlot.mayClaim(held, ours, written())) {
            register(CONTROLLER);
            ours = holder();
            held = ours;
            if (ours != null) {
                write(ours);
            }
        }
        boolean holds = ours != null && ours.equals(held);
        if (!known || holds != live) {
            System.err.println(holds ? "crash watch: registered" : "crash watch: another tool holds the activity controller");
        }
        set(holds);
    }

    /**
     * Gives the controller back as the agent ends with no host left, so Android calls no dead controller and the next
     * tool finds the slot empty (D1146). Only the controller this agent set and still holds is cleared: one another tool
     * took since is left. Between the read and the clear another tool could take it, which `dumpsys` cannot rule out.
     */
    static synchronized void release() {
        if (ours == null || released) {
            return;
        }
        released = true;
        try {
            if (ControllerSlot.mayRelease(holder(), ours)) {
                register(null);
                new java.io.File(WRITTEN).delete();
                System.err.println("crash watch: gave the activity controller back");
            }
        } catch (Throwable t) {
            System.err.println("crash watch: not given back: " + t);
        }
        ours = null;
        live = false;
    }

    static synchronized void resume() {
        released = false;
    }

    private static String written() {
        try (BufferedReader r = new BufferedReader(new FileReader(WRITTEN))) {
            return r.readLine();
        } catch (IOException e) {
            return null;
        }
    }

    private static void write(String line) {
        try (FileWriter w = new FileWriter(WRITTEN)) {
            w.write(line);
        } catch (IOException e) {
            System.err.println("crash watch: " + e);
        }
    }

    /** Sent even when nothing changed: the host counts each as proof that nothing has been missed up to it. */
    private static void set(boolean now) {
        if (now && !live) {
            liveSince = SystemClock.uptimeMillis();
        }
        live = now;
        known = true;
        send(state());
    }

    /** The activity controller's line in `dumpsys activity processes`, or null when the device has none. */
    private static String holder() throws IOException, InterruptedException {
        Process p = new ProcessBuilder("dumpsys", "activity", "processes").redirectErrorStream(true).start();
        p.getOutputStream().close();
        String found = null;
        boolean whole = false;
        try (BufferedReader r = new BufferedReader(new InputStreamReader(p.getInputStream(), "UTF-8"))) {
            for (String line = r.readLine(); line != null; line = r.readLine()) {
                whole |= line.startsWith("ACTIVITY MANAGER RUNNING PROCESSES");
                if (line.startsWith("  mController=")) {
                    found = line.trim();
                }
            }
        }
        if (p.waitFor() != 0 || !whole) {
            throw new IOException("dumpsys activity processes gave no process list");
        }
        return found;
    }

    private static void register(IActivityController controller) throws Exception {
        Object am = Class.forName("android.app.ActivityManager").getDeclaredMethod("getService").invoke(null);
        Method set = am.getClass().getMethod("setActivityController", IActivityController.class, boolean.class);
        // `false`: a monkey controller would have every app told a monkey is driving it.
        set.invoke(am, controller, false);
    }

    private CrashWatch() {}
}
