package dev.phonedriver.agent;

import android.os.IBinder;
import android.os.IInterface;
import java.lang.reflect.Method;
import org.json.JSONObject;

final class Keyguard {
    private static final int USER_SYSTEM = 0;
    private static final int DEVICE_DEFAULT = 0;
    private static IInterface windowManager;

    // KeyguardManager cannot be created from app_process on API 37 ("ApplicationSharedMemory not initialized"),
    // so ask IWindowManager directly.
    private static synchronized IInterface windowManager() throws ReflectiveOperationException {
        if (windowManager == null) {
            IBinder binder = (IBinder) Class.forName("android.os.ServiceManager")
                    .getDeclaredMethod("getService", String.class).invoke(null, "window");
            windowManager = (IInterface) Class.forName("android.view.IWindowManager$Stub")
                    .getMethod("asInterface", IBinder.class).invoke(null, binder);
        }
        return windowManager;
    }

    private static boolean call(String name) throws ReflectiveOperationException {
        IInterface wm = windowManager();
        for (Method m : wm.getClass().getMethods()) {
            if (!m.getName().equals(name)) {
                continue;
            }
            if (m.getParameterTypes().length == 0) {
                return (Boolean) m.invoke(wm);
            }
            if (m.getParameterTypes().length == 1 && m.getParameterTypes()[0] == int.class) {
                return (Boolean) m.invoke(wm, USER_SYSTEM);
            }
        }
        throw new NoSuchMethodException(name);
    }

    static boolean locked() {
        try {
            return call("isKeyguardLocked");
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    static boolean secure() {
        try {
            return call("isKeyguardSecure");
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    /**
     * Puts the lock state into a reply. While System UI restarts, WindowManager assumes a lock screen that is shown
     * and secure until the new one answers; the trust service reads from the lock settings whether one is set (D778).
     */
    static void put(JSONObject r) {
        boolean locked = locked();
        boolean secure = secure();
        boolean assumed = locked && secure && !set();
        Json.put(r, "locked", locked);
        Json.put(r, "secure_keyguard", secure && !assumed);
        Json.put(r, "lock_assumed", assumed);
    }

    private static boolean set() {
        try {
            IBinder binder = (IBinder) Class.forName("android.os.ServiceManager")
                    .getDeclaredMethod("getService", String.class).invoke(null, "trust");
            Object trust = Class.forName("android.app.trust.ITrustManager$Stub")
                    .getMethod("asInterface", IBinder.class).invoke(null, binder);
            for (Method m : trust.getClass().getMethods()) {
                if (!m.getName().equals("isDeviceSecure")) {
                    continue;
                }
                if (m.getParameterTypes().length == 1) {
                    return (Boolean) m.invoke(trust, USER_SYSTEM);
                }
                return (Boolean) m.invoke(trust, USER_SYSTEM, DEVICE_DEFAULT);
            }
        } catch (ReflectiveOperationException e) {
            System.err.println("cannot ask whether a lock is set: " + e);
        }
        return true;
    }

    private Keyguard() {}
}
