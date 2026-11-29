package dev.phonedriver.agent;

import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.List;
import java.util.concurrent.CopyOnWriteArrayList;

/**
 * The device's own input stream, as the kernel delivers it to every reader: hardware keys and touches from the phone,
 * whatever app is in front. The shell user is in the {@code input} group, so {@code /dev/input/event*} opens without
 * root. Readers do not take the events away from Android (no {@code EVIOCGRAB}), so a key still does what it does.
 */
final class RawInput {
    static final int EV_KEY = 1;

    interface Listener {
        /** One event; {@code timeUs} is the kernel's timestamp of it. */
        void event(int type, int code, int value, long timeUs);
    }

    private static final List<Listener> LISTENERS = new CopyOnWriteArrayList<>();
    private static boolean started;

    static synchronized void listen(Listener l) {
        LISTENERS.add(l);
        if (started) {
            return;
        }
        started = true;
        File[] devices = new File("/dev/input").listFiles((dir, name) -> name.startsWith("event"));
        if (devices == null || devices.length == 0) {
            System.err.println("raw input: /dev/input lists no event devices");
            return;
        }
        for (File f : devices) {
            Thread t = new Thread(() -> read(f), "input " + f.getName());
            t.setDaemon(true);
            t.start();
        }
    }

    // struct input_event is a struct timeval then u16 type, u16 code, s32 value: 24 bytes for a 64-bit process,
    // 16 for a 32-bit one (an API 26 x86 image runs 32-bit app_process).
    private static void read(File f) {
        boolean wide = android.os.Process.is64Bit();
        int size = wide ? 24 : 16;
        byte[] b = new byte[size];
        try (InputStream in = new FileInputStream(f)) {
            while (true) {
                int got = 0;
                while (got < size) {
                    int n = in.read(b, got, size - got);
                    if (n < 0) {
                        return;
                    }
                    got += n;
                }
                long sec = wide ? le64(b, 0) : le32(b, 0);
                long usec = wide ? le64(b, 8) : le32(b, 4);
                int at = wide ? 16 : 8;
                int type = (b[at] & 0xff) | (b[at + 1] & 0xff) << 8;
                int code = (b[at + 2] & 0xff) | (b[at + 3] & 0xff) << 8;
                int value = (int) le32(b, at + 4);
                for (Listener l : LISTENERS) {
                    l.event(type, code, value, sec * 1_000_000 + usec);
                }
            }
        } catch (IOException | SecurityException e) {
            System.err.println("raw input: " + f + ": " + e);
        }
    }

    private static long le32(byte[] b, int at) {
        return (b[at] & 0xffL) | (b[at + 1] & 0xffL) << 8 | (b[at + 2] & 0xffL) << 16 | (long) b[at + 3] << 24;
    }

    private static long le64(byte[] b, int at) {
        return (le32(b, at) & 0xffffffffL) | le32(b, at + 4) << 32;
    }

    private RawInput() {}
}
