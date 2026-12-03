package dev.phonedriver.agent;

import android.app.Notification;
import android.content.ComponentName;
import android.os.Binder;
import android.os.IBinder;
import android.os.Parcel;
import android.service.notification.StatusBarNotification;
import com.genymobile.scrcpy.FakeContext;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.List;
import org.json.JSONArray;
import org.json.JSONObject;

// `dumpsys notification` prints a notification's own words unmarked, so a sender can write another app's record into
// it (decision D788). These are the service's objects.
final class Posted {
    private static final int ALL_USERS = -1;
    private static final int WHOLE = 0;
    private static final String LISTENER_TYPE = "android.service.notification.INotificationListener";

    // system_server holds a proxy for every binder it is handed, so there is one for the life of the agent.
    private static final Binder LISTENER = new Binder() {
        {
            // Android 8 throws on asking a Binder with no descriptor for an interface.
            attachInterface(null, LISTENER_TYPE);
        }

        @Override
        protected boolean onTransact(int code, Parcel data, Parcel reply, int flags)
                throws android.os.RemoteException {
            return code <= IBinder.LAST_CALL_TRANSACTION || super.onTransact(code, data, reply, flags);
        }
    };

    static synchronized JSONObject read() throws Exception {
        IBinder binder = (IBinder) Class.forName("android.os.ServiceManager")
                .getMethod("getService", String.class).invoke(null, "notification");
        Object service = asInterface("android.app.INotificationManager", binder);
        Object listener = asInterface(LISTENER_TYPE, LISTENER);
        Class<?> api = Class.forName("android.app.INotificationManager");
        try {
            call(api, service, "registerListener", listener,
                    new ComponentName(FakeContext.PACKAGE_NAME, Posted.class.getName()), ALL_USERS);
        } catch (SecurityException e) {
            return new JSONObject().put("refused", true).put("device_ms", System.currentTimeMillis());
        }
        try {
            Object slice = call(api, service, "getActiveNotificationsFromListener", listener, null, WHOLE);
            List<?> active = (List<?>) slice.getClass().getMethod("getList").invoke(slice);
            JSONArray out = new JSONArray();
            for (Object o : active) {
                out.put(one((StatusBarNotification) o));
            }
            return new JSONObject().put("device_ms", System.currentTimeMillis()).put("posted", out);
        } finally {
            call(api, service, "unregisterListener", listener, ALL_USERS);
        }
    }

    private static JSONObject one(StatusBarNotification s) throws org.json.JSONException {
        Notification n = s.getNotification();
        return new JSONObject()
                .put("key", s.getKey())
                .put("package", s.getPackageName())
                .put("title", words(n, Notification.EXTRA_TITLE))
                .put("text", words(n, Notification.EXTRA_TEXT))
                .put("big_text", words(n, Notification.EXTRA_BIG_TEXT))
                // The sender chooses `when`; the service sets this.
                .put("posted_ms", s.getPostTime())
                .put("ongoing", (n.flags & Notification.FLAG_ONGOING_EVENT) != 0)
                .put("group_summary", (n.flags & Notification.FLAG_GROUP_SUMMARY) != 0);
    }

    private static String words(Notification n, String key) {
        CharSequence value = n.extras == null ? null : n.extras.getCharSequence(key);
        return value == null ? null : value.toString();
    }

    private static Object asInterface(String type, IBinder binder) throws ReflectiveOperationException {
        return Class.forName(type + "$Stub").getMethod("asInterface", IBinder.class).invoke(null, binder);
    }

    private static Object call(Class<?> api, Object target, String name, Object... args) throws Exception {
        for (Method m : api.getMethods()) {
            if (m.getName().equals(name) && m.getParameterTypes().length == args.length) {
                try {
                    return m.invoke(target, args);
                } catch (InvocationTargetException e) {
                    throw e.getCause() instanceof Exception ? (Exception) e.getCause() : e;
                }
            }
        }
        throw new NoSuchMethodException(name);
    }

    private Posted() {}
}
