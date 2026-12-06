package dev.phonedriver.agent;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.UiAutomation;
import android.graphics.Rect;
import android.graphics.RectF;
import android.os.Build;
import android.os.Bundle;
import android.os.HandlerThread;
import android.os.Looper;
import android.os.Parcelable;
import android.os.SystemClock;
import android.view.Display;
import android.view.FrameStats;
import android.view.WindowContentFrameStats;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityNodeInfo.AccessibilityAction;
import android.view.accessibility.AccessibilityWindowInfo;
import com.genymobile.scrcpy.display.DisplayInfo;
import com.genymobile.scrcpy.wrappers.ServiceManager;
import java.io.File;
import java.io.IOException;
import java.lang.reflect.Method;
import java.util.List;
import org.json.JSONArray;
import org.json.JSONObject;

final class Accessibility {
    private static final int FIRST_WINDOWS_RETRIES = 10;
    private static final int EMPTY_TREE_RETRIES = 40;
    private static final int SHADE_WAIT_MS = 5000;
    // Without UNINTERRUPTIBLE the next getChild cancels the prefetch in flight, so every node past the root's
    // first batch costs its own IPC: Settings main (155 nodes) took 78 to 103 ms in getChild alone, 41 to 46 ms with it.
    private static final int PREFETCH = AccessibilityNodeInfo.FLAG_PREFETCH_DESCENDANTS_DEPTH_FIRST
            | AccessibilityNodeInfo.FLAG_PREFETCH_UNINTERRUPTIBLE;
    private static final String SYSTEM_UI = "com.android.systemui";

    private static UiAutomation automation;
    private static Method sourceNodeId;
    private static boolean kicked;
    private static boolean afterWake;
    private static volatile boolean sawWindows;
    private static final java.util.Set<String> waitedWebViews = new java.util.HashSet<>();
    private static final int WEBVIEW_WAIT_MS = 2500;
    private static final int REGISTER_WAIT_MS = 3000;
    private static final int REGISTER_STEP_MS = 100;

    static void connect() throws Exception {
        HandlerThread thread = new HandlerThread("uiautomation");
        thread.start();
        // The start command kills the agent before this one just before running it, and Android hears of that death a
        // little later (458 ms in one API 37 logcat). Until then it refuses a second registration, and the end of its
        // clean-up can drop one it has just taken, which then has no service info (D581).
        long until = SystemClock.uptimeMillis() + REGISTER_WAIT_MS;
        AccessibilityServiceInfo info;
        while (true) {
            boolean last = SystemClock.uptimeMillis() >= until;
            try {
                automation = register(thread.getLooper());
                info = automation.getServiceInfo();
                if (info != null) {
                    break;
                }
                if (last) {
                    throw new IllegalStateException("every UiAutomation registration was dropped");
                }
                System.err.println("accessibility: the registration was dropped as it was taken");
            } catch (IllegalStateException e) {
                if (last || !String.valueOf(e.getMessage()).contains("already registered")) {
                    throw e;
                }
            }
            SystemClock.sleep(REGISTER_STEP_MS);
        }
        info.flags |= AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS
                | AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS
                | AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS;
        info.eventTypes = AccessibilityEvent.TYPES_ALL_MASK;
        automation.setServiceInfo(info);
        automation.setOnAccessibilityEventListener(Accessibility::onEvent);
        try {
            sourceNodeId = AccessibilityNodeInfo.class.getDeclaredMethod("getSourceNodeId");
            sourceNodeId.setAccessible(true);
        } catch (NoSuchMethodException e) {
            System.err.println("getSourceNodeId unavailable, refs will not survive recycling");
        }
    }

    private static UiAutomation register(Looper looper) throws Exception {
        Object connection = Class.forName("android.app.UiAutomationConnection")
                .getDeclaredConstructor().newInstance();
        UiAutomation registering = UiAutomation.class
                .getDeclaredConstructor(Looper.class, Class.forName("android.app.IUiAutomationConnection"))
                .newInstance(looper, connection);
        Method connect = UiAutomation.class.getDeclaredMethod("connect", int.class);
        connect.setAccessible(true);
        try {
            connect.invoke(registering, UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES);
        } catch (java.lang.reflect.InvocationTargetException e) {
            if (e.getCause() instanceof IllegalStateException) {
                throw (IllegalStateException) e.getCause();
            }
            throw e;
        }
        return registering;
    }

    // AccessibilityEvent.getDisplayId() is API 34. Before it an event cannot be told from another lane's, so every
    // lane hears it, which only lengthens a settle.
    private static int displayOf(AccessibilityEvent event) {
        return Build.VERSION.SDK_INT >= 34 ? event.getDisplayId() : Display.INVALID_DISPLAY;
    }

    private static void onEvent(AccessibilityEvent event) {
        int display = displayOf(event);
        int type = event.getEventType();
        boolean windows = type == AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED || type == AccessibilityEvent.TYPE_WINDOWS_CHANGED;
        JSONObject e = null;
        for (Lane lane : Lane.all()) {
            if (display != Display.INVALID_DISPLAY && display != lane.displayId()) {
                continue;
            }
            // The status and navigation bars are not in the tree, and the status bar redraws its text on its own.
            if (type != AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED || !lane.barWindows.contains(event.getWindowId())) {
                lane.stir();
            }
            Control c = lane.control;
            if (!windows || c == null) {
                continue;
            }
            if (e == null) {
                e = Json.put(new JSONObject(), "ev", "window_changed");
                Json.put(e, "w", event.getWindowId());
                if (event.getPackageName() != null) {
                    Json.put(e, "pkg", event.getPackageName().toString());
                }
                Json.put(e, "t", event.getEventTime());
            }
            c.event(e);
        }
    }

    private static void clearCache() throws Exception {
        if (Build.VERSION.SDK_INT >= 34) {
            automation.clearCache();
            return;
        }
        Class<?> cls = Class.forName("android.view.accessibility.AccessibilityInteractionClient");
        Object client = cls.getMethod("getInstance").invoke(null);
        // API 33 (HONOR TFY-LX2) has only clearCache(int connectionId); API 26 and API 31 (Huawei TAS-AL00, issue #7)
        // have only clearCache().
        Method perConnection;
        try {
            perConnection = cls.getMethod("clearCache", int.class);
        } catch (NoSuchMethodException e) {
            cls.getMethod("clearCache").invoke(client);
            return;
        }
        java.lang.reflect.Field id = automation.getClass().getDeclaredField("mConnectionId");
        id.setAccessible(true);
        perConnection.invoke(client, id.getInt(automation));
    }

    /** The phone's own screen is off or dozing, whichever display this lane draws on. */
    static boolean dark() {
        return !ServiceManager.getPowerManager().isScreenOn(0);
    }

    private static List<AccessibilityWindowInfo> displayWindows() {
        // A connection made while the screen is off is given no window, and each request for them waits 5 s in
        // Android before it says so (API 37): `state`'s eleven outlasted the host's 30 s limit (D580).
        if (!sawWindows && dark()) {
            return java.util.Collections.emptyList();
        }
        List<AccessibilityWindowInfo> windows = Hidden.active()
                ? automation.getWindowsOnAllDisplays().get(Hidden.displayId())
                : automation.getWindows();
        if (windows == null) {
            return java.util.Collections.emptyList();
        }
        sawWindows |= !windows.isEmpty();
        return windows;
    }

    /**
     * When the newest frame any window on this lane's display presented reached the screen, in microseconds of
     * System.nanoTime, the clock of the video's frame times; 0 when no window says (decision D284).
     */
    static long lastPresentedUs() {
        long last = 0;
        for (AccessibilityWindowInfo w : displayWindows()) {
            WindowContentFrameStats stats;
            try {
                stats = automation.getWindowContentFrameStats(w.getId());
            } catch (RuntimeException e) {
                continue;
            }
            if (stats == null) {
                continue;
            }
            for (int i = stats.getFrameCount() - 1; i >= 0; i--) {
                long t = stats.getFramePresentedTimeNano(i);
                if (t != FrameStats.UNDEFINED_TIME_NANO) {
                    last = Math.max(last, t / 1000);
                    break;
                }
            }
        }
        return last;
    }

    static List<AccessibilityWindowInfo> windows() {
        List<AccessibilityWindowInfo> windows = displayWindows();
        // spike A1: the first getWindows() right after connect can be empty for about 20 ms
        for (int i = 0; windows.isEmpty() && i < FIRST_WINDOWS_RETRIES && !Hidden.active(); i++) {
            SystemClock.sleep(20);
            windows = displayWindows();
        }
        return windows;
    }

    static String packageOf(AccessibilityWindowInfo w) {
        AccessibilityNodeInfo root = w.getRoot();
        return root == null || root.getPackageName() == null ? null : root.getPackageName().toString();
    }

    static AccessibilityNodeInfo focusedInput() throws Exception {
        clearCache();
        if (!Hidden.active()) {
            return automation.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
        }
        for (AccessibilityWindowInfo w : displayWindows()) {
            AccessibilityNodeInfo root = w.getRoot();
            AccessibilityNodeInfo focus = root == null ? null : root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
            if (focus != null) {
                return focus;
            }
        }
        return null;
    }

    /**
     * The package that would get the keys when it is not {@code app}: that of the window holding {@code focus}, or of
     * the focused window when no field has input focus. Null when it is {@code app}, or when nothing says.
     */
    static String keysElsewhere(String app, AccessibilityNodeInfo focus) {
        String to = null;
        if (focus != null) {
            AccessibilityWindowInfo w = focus.getWindow();
            to = w == null ? null : packageOf(w);
            if (to == null && focus.getPackageName() != null) {
                to = focus.getPackageName().toString();
            }
        }
        for (AccessibilityWindowInfo w : to != null ? java.util.Collections.<AccessibilityWindowInfo>emptyList() : displayWindows()) {
            if (w.isFocused() && w.getType() != AccessibilityWindowInfo.TYPE_INPUT_METHOD
                    && w.getType() != AccessibilityWindowInfo.TYPE_ACCESSIBILITY_OVERLAY) {
                to = packageOf(w);
                break;
            }
        }
        return to == null || to.equals(app) ? null : to;
    }

    /**
     * The id of the window that holds input focus, when it is one that was beside the field's ({@code aimed.beside})
     * while the field's window ({@code aimed.id}) is still listed: the keys would go there and not to the field. -1
     * otherwise, as for a window that came up since, which a tap on the field may have opened.
     */
    static int heldBeside(JSONObject aimed, AccessibilityNodeInfo focus) throws org.json.JSONException {
        int held = focus == null ? -1 : focus.getWindowId();
        boolean listed = false;
        for (AccessibilityWindowInfo w : displayWindows()) {
            listed |= w.getId() == aimed.getInt("id");
            if (focus == null && w.isFocused() && w.getType() == AccessibilityWindowInfo.TYPE_APPLICATION) {
                held = w.getId();
            }
        }
        if (!listed) {
            return -1;
        }
        JSONArray beside = aimed.getJSONArray("beside");
        for (int i = 0; i < beside.length(); i++) {
            if (beside.getInt(i) == held) {
                return held;
            }
        }
        return -1;
    }

    /**
     * Where the focused field draws its caret: {@code {x, top, bottom}} in pixels from the place of the character
     * beside it, or {@code {empty: bounds}} for a field with no character to ask about. Nothing for a selection, and
     * nothing for a field that gives no character places.
     */
    static JSONObject caret() throws Exception {
        JSONObject out = new JSONObject();
        AccessibilityNodeInfo n = focusedInput();
        if (n == null || !n.isEditable()) {
            return out;
        }
        CharSequence text = n.getText();
        if (n.isShowingHintText() || text == null || text.length() == 0) {
            Rect b = new Rect();
            n.getBoundsInScreen(b);
            return out.put("empty", rect(b));
        }
        int at = n.getTextSelectionEnd();
        if (at < 0 || at > text.length() || n.getTextSelectionStart() != at) {
            return out;
        }
        // After a line break the caret leads the next line, so the character it stands before places it.
        boolean before = at == 0 || text.charAt(at - 1) == '\n';
        int beside = before ? at : at - 1;
        if (beside >= text.length()) {
            return out;
        }
        Bundle which = new Bundle();
        which.putInt(AccessibilityNodeInfo.EXTRA_DATA_TEXT_CHARACTER_LOCATION_ARG_START_INDEX, beside);
        which.putInt(AccessibilityNodeInfo.EXTRA_DATA_TEXT_CHARACTER_LOCATION_ARG_LENGTH, 1);
        RectF place = null;
        // On API 37 a request for a field just typed into came back true with no places once; the next one had them.
        for (int i = 0; place == null && i < 3 && n.refreshWithExtraData(AccessibilityNodeInfo.EXTRA_DATA_TEXT_CHARACTER_LOCATION_KEY, which); i++) {
            Parcelable[] places = n.getExtras().getParcelableArray(AccessibilityNodeInfo.EXTRA_DATA_TEXT_CHARACTER_LOCATION_KEY);
            place = places != null && places.length > 0 && places[0] instanceof RectF ? (RectF) places[0] : null;
        }
        if (place == null) {
            return out;
        }
        byte way = Character.getDirectionality(text.charAt(beside));
        boolean leftward = way == Character.DIRECTIONALITY_RIGHT_TO_LEFT || way == Character.DIRECTIONALITY_RIGHT_TO_LEFT_ARABIC;
        return out.put("x", before != leftward ? place.left : place.right).put("top", place.top).put("bottom", place.bottom);
    }

    // Task 3.1: for 50 to 300 ms after a navigation (Back from a second activity, API 37) getWindows() lists only the
    // status bar, or the closing activity's window with a root that has no children left, so the read comes back
    // with at most one node per window. A real screen with nothing but one node per window costs these retries too.
    //
    // On API 26 a connection made while the screen animates forever (the testbed's Busy tab) can see no window at
    // all until the first window change, and neither waiting nor setServiceInfo again nor a tap or key changes
    // that. Opening and closing the notification shade is a window change, and it repairs the connection. It is
    // tried once per connection, because a hollow tree is also what a dark screen looks like.
    static JSONObject tree(DisplayInfo di) throws Exception {
        clearCache();
        Lane lane = Lane.here();
        lane.screenW = di.getSize().getWidth();
        lane.screenH = di.getSize().getHeight();
        JSONObject tree = read();
        if (dark()) {
            return tree;
        }
        for (int i = 0; hollow(tree, afterWake) && i < EMPTY_TREE_RETRIES; i++) {
            SystemClock.sleep(20);
            tree = read();
            if (i == EMPTY_TREE_RETRIES / 2 && !kicked) {
                kicked = true;
                kick();
            }
        }
        afterWake = false;
        java.util.Set<String> pending = emptyWebViews(tree);
        for (int waited = 0; !pending.isEmpty() && waited < WEBVIEW_WAIT_MS; waited += 100) {
            SystemClock.sleep(100);
            tree = read();
            pending = emptyWebViews(tree);
        }
        waitedWebViews.addAll(pending);
        return tree;
    }

    // An agent can end between the kick's two calls: a reset of the adb connection ends it, and the shade stayed over
    // the next launch, whose app drew nothing for 19 s (API 37). The mark tells the next agent to close it.
    private static final File KICK_MARK = new File("/data/local/tmp/phonedriver-shade-kick");

    private static void kick() {
        try {
            KICK_MARK.createNewFile();
        } catch (IOException e) {
            System.err.println("shade kick: " + e);
        }
        ServiceManager.getStatusBarManager().expandNotificationsPanel();
        closeKickedShade();
    }

    static void closeShadeLeftByAnEndedAgent() {
        if (KICK_MARK.exists()) {
            closeKickedShade();
        }
    }

    // A collapse sent on a timer was lost when System UI was stalled (a cold boot, M2 trial t16): the expand and the
    // collapse reached it back to back and the shade stayed open over the next fourteen scenarios. So the collapse
    // waits until the shade is seen open, and returns once it is seen closed.
    private static void closeKickedShade() {
        waitForShade(true);
        ServiceManager.getStatusBarManager().collapsePanels();
        waitForShade(false);
        KICK_MARK.delete();
    }

    private static void waitForShade(boolean open) {
        for (int waited = 0; shadeOpen() != open && waited < SHADE_WAIT_MS; waited += 50) {
            SystemClock.sleep(50);
        }
    }

    // The open shade is the system window that holds input focus (NotificationShade on API 37). A test for "a system
    // window larger than an edge bar" was true before the shade had moved, so the collapse went out early and was lost.
    // The window's root is not read, because that call blocks while System UI is stalled.
    private static boolean shadeOpen() {
        for (AccessibilityWindowInfo w : automation.getWindows()) {
            if (w.getType() == AccessibilityWindowInfo.TYPE_SYSTEM && w.isFocused()) {
                return true;
            }
        }
        return false;
    }

    // Chromium builds a WebView's accessibility tree on the first query, which takes about a second (a page is a
    // leaf node until then), and Compose does the same for its host view, so the first read of each of them waits
    // for its children, at most WEBVIEW_WAIT_MS.
    private static java.util.Set<String> emptyWebViews(JSONObject tree) throws Exception {
        JSONArray nodes = tree.getJSONArray("nodes");
        java.util.Set<String> pending = new java.util.HashSet<>();
        for (int i = 0; i < nodes.length(); i++) {
            JSONObject n = nodes.getJSONObject(i);
            String cls = n.optString("cls");
            if (!"android.webkit.WebView".equals(cls) && !"androidx.compose.ui.platform.AndroidComposeView".equals(cls)) {
                continue;
            }
            boolean hasChild = false;
            for (int j = 0; j < nodes.length() && !hasChild; j++) {
                hasChild = nodes.getJSONObject(j).optInt("p", -1) == i;
            }
            String key = n.optString("n") + "@" + n.optInt("w");
            if (hasChild) {
                waitedWebViews.add(key);
            } else if (!waitedWebViews.contains(key)) {
                pending.add(key);
            }
        }
        return pending;
    }

    // Right after a wake an application window whose root has no children is hollow too: after the screen has been
    // off, API 26 lists the app's window with an empty root until the next window change. Only then, because a cold
    // start looks the same for a moment and the shade kick would cover the app.
    private static boolean hollow(JSONObject tree, boolean emptyAppWindowCounts) throws Exception {
        JSONArray windows = tree.getJSONArray("windows");
        JSONArray nodes = tree.getJSONArray("nodes");
        if (nodes.length() <= windows.length()) {
            return true;
        }
        if (!emptyAppWindowCounts) {
            return false;
        }
        for (int i = 0; i < windows.length(); i++) {
            JSONObject w = windows.getJSONObject(i);
            if (!"application".equals(w.getString("type"))) {
                continue;
            }
            int count = 0;
            for (int j = 0; j < nodes.length(); j++) {
                if (nodes.getJSONObject(j).optInt("w", -1) == w.getInt("id")) {
                    count++;
                }
            }
            if (count <= 1) {
                return true;
            }
        }
        return false;
    }

    static void allowKick() {
        kicked = false;
        afterWake = true;
    }

    private static JSONObject read() {
        JSONArray windows = new JSONArray();
        JSONArray nodes = new JSONArray();
        tooLarge = false;
        int statusBar = 0;
        java.util.Set<Integer> bars = new java.util.HashSet<>();
        for (AccessibilityWindowInfo w : displayWindows()) {
            Rect b = new Rect();
            w.getBoundsInScreen(b);
            if (isEdgeBar(w, b)) {
                if (b.top == 0) {
                    statusBar = b.bottom;
                }
                bars.add(w.getId());
                continue;
            }
            AccessibilityNodeInfo root = Build.VERSION.SDK_INT >= 33
                    ? w.getRoot(PREFETCH)
                    : w.getRoot();
            JSONObject wj = new JSONObject();
            Json.put(wj, "id", w.getId());
            Json.put(wj, "type", windowType(w.getType()));
            if (root != null && root.getPackageName() != null) {
                Json.put(wj, "package", root.getPackageName().toString());
            } else if (w.getTitle() != null) {
                Json.put(wj, "title", w.getTitle().toString());
            }
            Json.put(wj, "layer", w.getLayer());
            Json.put(wj, "bounds", rect(b));
            windows.put(wj);
            if (root != null) {
                walk(root, -1, nodes);
            }
        }
        Lane.here().barWindows = bars;
        JSONObject tree = Json.put(Json.put(new JSONObject(), "windows", windows), "nodes", nodes);
        if (tooLarge) {
            Json.put(tree, "cut", true);
        }
        return statusBar > 0 ? Json.put(tree, "bar", statusBar) : tree;
    }

    // Status and navigation bars are full-width system windows of at most a tenth of the screen's longer side on the
    // top or bottom edge. Walking them cost about 37 of 192 nodes on Settings (spike A1) and agents never act on them.
    // Another app's overlay window is reported as TYPE_SYSTEM too, so only the system UI's window of that shape is a
    // bar; the host's app scope relies on seeing every other one.
    private static boolean edgeBarShape(AccessibilityWindowInfo w, Rect b) {
        return w.getType() == AccessibilityWindowInfo.TYPE_SYSTEM
                && b.width() == Lane.here().screenW
                && b.height() * 10 <= Math.max(Lane.here().screenW, Lane.here().screenH)
                && (b.top == 0 || b.bottom == Lane.here().screenH);
    }

    /**
     * True when a window the daemon did not check a touch against has appeared since (decision D517): any window
     * outside `approved` (window ids) except the keyboard, the accessibility service's overlays and an edge bar. Reads
     * only the window list, which is in this process, so it costs no round trip.
     */
    static boolean windowOutside(JSONArray approved) {
        java.util.Set<Integer> ok = new java.util.HashSet<>();
        for (int i = 0; i < approved.length(); i++) {
            ok.add(approved.optInt(i));
        }
        for (AccessibilityWindowInfo w : displayWindows()) {
            int type = w.getType();
            if (type == AccessibilityWindowInfo.TYPE_INPUT_METHOD
                    || type == AccessibilityWindowInfo.TYPE_ACCESSIBILITY_OVERLAY
                    || ok.contains(w.getId())) {
                continue;
            }
            Rect b = new Rect();
            w.getBoundsInScreen(b);
            if (!edgeBarShape(w, b)) {
                return true;
            }
        }
        return false;
    }

    private static boolean isEdgeBar(AccessibilityWindowInfo w, Rect b) {
        if (!edgeBarShape(w, b)) {
            return false;
        }
        AccessibilityNodeInfo top = Build.VERSION.SDK_INT >= 33 ? w.getRoot(0) : w.getRoot();
        return top != null && top.getPackageName() != null && SYSTEM_UI.contentEquals(top.getPackageName());
    }

    private static JSONArray rect(Rect b) {
        return new JSONArray().put(b.left).put(b.top).put(b.right).put(b.bottom);
    }

    private static String windowType(int type) {
        switch (type) {
            case AccessibilityWindowInfo.TYPE_APPLICATION: return "application";
            case AccessibilityWindowInfo.TYPE_INPUT_METHOD: return "input_method";
            case AccessibilityWindowInfo.TYPE_SYSTEM: return "system";
            case AccessibilityWindowInfo.TYPE_ACCESSIBILITY_OVERLAY: return "accessibility_overlay";
            case AccessibilityWindowInfo.TYPE_SPLIT_SCREEN_DIVIDER: return "split_screen_divider";
            default: return "type" + type;
        }
    }

    // Decision D1205: the same limit as `raw::MAX_NODES` on the host. A tree past it is cut and says so.
    private static final int MAX_NODES = 10000;
    private static boolean tooLarge;

    private static void walk(AccessibilityNodeInfo n, int parent, JSONArray nodes) {
        int index = nodes.length();
        if (index >= MAX_NODES) {
            tooLarge = true;
            return;
        }
        nodes.put(node(n, parent));
        int count = n.getChildCount();
        for (int i = 0; i < count; i++) {
            AccessibilityNodeInfo child;
            try {
                child = Build.VERSION.SDK_INT >= 33 ? n.getChild(i, PREFETCH) : n.getChild(i);
            } catch (NullPointerException gone) {
                // API 37: a WebView that is still building its tree makes getChild throw from the platform's own
                // integrity check (AccessibilityInteractionClient) for about a second after the app starts.
                child = null;
            }
            if (child != null) {
                walk(child, index, nodes);
            }
        }
    }

    private static void putText(JSONObject o, String key, CharSequence value) {
        if (value != null && value.length() > 0) {
            Json.put(o, key, value.toString());
        }
    }

    private static JSONObject node(AccessibilityNodeInfo n, int parent) {
        JSONObject o = new JSONObject();
        Json.put(o, "p", parent);
        Json.put(o, "w", n.getWindowId());
        if (n.getViewIdResourceName() != null) {
            Json.put(o, "id", n.getViewIdResourceName());
        }
        putText(o, "cls", n.getClassName());
        putText(o, "text", n.getText());
        putText(o, "desc", n.getContentDescription());
        putText(o, "hint", n.getHintText());
        if (Build.VERSION.SDK_INT >= 30) {
            putText(o, "sd", n.getStateDescription());
        }
        if (n.getDrawingOrder() != 0) {
            Json.put(o, "z", n.getDrawingOrder());
        }
        Rect b = new Rect();
        n.getBoundsInScreen(b);
        Json.put(o, "b", rect(b));
        // getBoundsInScreen is clipped to the screen, so a view past its side reads as ending at it;
        // the rectangle in parent keeps the view's own width.
        Rect own = new Rect();
        n.getBoundsInParent(own);
        if (b.width() > 0 && own.width() > b.width() + 1) {
            Json.put(o, "ow", own.width());
        }
        StringBuilder f = new StringBuilder();
        if (b.right > 0 && b.bottom > 0 && b.left < Lane.here().screenW && b.top < Lane.here().screenH && b.width() > 0 && b.height() > 0) {
            f.append('v');
        }
        if (n.isVisibleToUser()) f.append('V');
        Bundle extras = n.getExtras();
        CharSequence roleDescription = extras == null ? null : extras.getCharSequence("AccessibilityNodeInfo.roleDescription");
        if (roleDescription != null && roleDescription.length() > 0) {
            Json.put(o, "rd", roleDescription.toString());
        }
        if (n.isCheckable()) f.append('c');
        if (n.isChecked()) f.append('C');
        if (n.isEnabled()) f.append('e');
        if (n.isEditable()) f.append('E');
        if (n.isFocused()) f.append('F');
        if (n.isSelected()) f.append('s');
        if (n.isPassword()) f.append('P');
        if (n.isScrollable()) f.append('S');
        if (Build.VERSION.SDK_INT >= 28 && n.isHeading()) f.append('H');
        if (n.isShowingHintText()) f.append('h');
        JSONArray actions = new JSONArray();
        for (AccessibilityAction a : n.getActionList()) {
            int id = a.getId();
            if (id == AccessibilityNodeInfo.ACTION_CLICK) actions.put("tap");
            else if (id == AccessibilityNodeInfo.ACTION_LONG_CLICK) actions.put("long_tap");
            else if (id == AccessibilityNodeInfo.ACTION_SET_TEXT) actions.put("set_text");
            else if (id == AccessibilityNodeInfo.ACTION_SCROLL_FORWARD) actions.put("scroll_fwd");
            else if (id == AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD) actions.put("scroll_back");
            else if (id == AccessibilityAction.ACTION_SCROLL_UP.getId()) actions.put("scroll_up");
            else if (id == AccessibilityAction.ACTION_SCROLL_DOWN.getId()) actions.put("scroll_down");
            else if (id == AccessibilityAction.ACTION_SCROLL_LEFT.getId()) actions.put("scroll_left");
            else if (id == AccessibilityAction.ACTION_SCROLL_RIGHT.getId()) actions.put("scroll_right");
            else if (id == AccessibilityNodeInfo.ACTION_EXPAND) f.append('x');
            else if (id == AccessibilityNodeInfo.ACTION_COLLAPSE) f.append('X');
        }
        Json.put(o, "f", f.toString());
        if (actions.length() > 0) {
            Json.put(o, "a", actions);
        }
        AccessibilityNodeInfo.RangeInfo r = n.getRangeInfo();
        if (r != null) {
            JSONObject rj = new JSONObject();
            Json.put(rj, "min", r.getMin());
            Json.put(rj, "max", r.getMax());
            Json.put(rj, "cur", r.getCurrent());
            Json.put(rj, "type", r.getType() == AccessibilityNodeInfo.RangeInfo.RANGE_TYPE_INT ? "int"
                    : r.getType() == AccessibilityNodeInfo.RangeInfo.RANGE_TYPE_PERCENT ? "percent" : "float");
            Json.put(o, "range", rj);
        }
        // API 26 Settings: the platform reports an unknown count or index as a negative number (-2 seen).
        AccessibilityNodeInfo.CollectionInfo ci = n.getCollectionInfo();
        if (ci != null) {
            Json.put(o, "coll", Json.put(Json.put(new JSONObject(), "rows", Math.max(0, ci.getRowCount())), "cols", Math.max(0, ci.getColumnCount())));
        }
        AccessibilityNodeInfo.CollectionItemInfo ii = n.getCollectionItemInfo();
        if (ii != null) {
            Json.put(o, "item", Json.put(Json.put(new JSONObject(), "row", Math.max(0, ii.getRowIndex())), "col", Math.max(0, ii.getColumnIndex())));
        }
        if (sourceNodeId != null) {
            try {
                Json.put(o, "n", Long.toString((Long) sourceNodeId.invoke(n)));
            } catch (ReflectiveOperationException e) {
                System.err.println("getSourceNodeId failed: " + e);
            }
        }
        return o;
    }

    private Accessibility() {}
}
