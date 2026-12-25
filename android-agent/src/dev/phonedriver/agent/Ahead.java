package dev.phonedriver.agent;

import android.os.Bundle;
import android.util.SparseArray;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;
import java.lang.reflect.Method;
import java.util.List;
import java.util.function.BooleanSupplier;

final class Ahead {
    private final BooleanSupplier current;
    private final Object client;
    private final int connection;
    private final Method find;
    private final Method childId;
    private final long rootId;
    private final long leashed;
    final List<AccessibilityWindowInfo> windows;

    @SuppressWarnings("unchecked")
    Ahead(int connection, int display, BooleanSupplier current) throws ReflectiveOperationException {
        this.current = current;
        this.connection = connection;
        Class<?> type = Class.forName("android.view.accessibility.AccessibilityInteractionClient");
        client = type.getMethod("getInstance").invoke(null);
        find = type.getMethod("findAccessibilityNodeInfoByAccessibilityId", int.class, int.class,
                long.class, boolean.class, int.class, Bundle.class);
        childId = AccessibilityNodeInfo.class.getMethod("getChildId", int.class);
        rootId = AccessibilityNodeInfo.class.getField("ROOT_NODE_ID").getLong(null);
        leashed = AccessibilityNodeInfo.class.getField("LEASHED_NODE_ID").getLong(null);
        Method get = type.getMethod("getConnection", int.class);
        Object service = get.invoke(null, connection);
        // getWindowsOnAllDisplays populates the connection's shared window cache even after a foreground clear.
        SparseArray<List<AccessibilityWindowInfo>> all = (SparseArray<List<AccessibilityWindowInfo>>)
                get.getReturnType().getMethod("getWindows").invoke(service);
        windows = all == null ? null : all.get(display);
    }

    AccessibilityNodeInfo root(int window) throws ReflectiveOperationException {
        return node(window, rootId);
    }

    AccessibilityNodeInfo child(AccessibilityNodeInfo parent, int index) throws ReflectiveOperationException {
        long id = (long) childId.invoke(parent, index);
        return id == leashed ? null : node(parent.getWindowId(), id);
    }

    private AccessibilityNodeInfo node(int window, long id) throws ReflectiveOperationException {
        if (!current.getAsBoolean()) {
            return null;
        }
        // bypassCache also prevents a late callback from filling the foreground reader's node cache.
        return (AccessibilityNodeInfo) find.invoke(client, connection, window, id, true, 0, null);
    }
}
