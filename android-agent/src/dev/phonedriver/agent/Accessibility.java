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
import android.view.accessibility.AccessibilityRecord;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityNodeInfo.AccessibilityAction;
import android.view.accessibility.AccessibilityWindowInfo;
import com.genymobile.scrcpy.display.DisplayInfo;
import com.genymobile.scrcpy.wrappers.ServiceManager;
import java.io.File;
import java.io.IOException;
import java.lang.reflect.Method;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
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
    // The platform batches a limited number of nodes, so a parent's later children may still cost one IPC each; SIBLINGS
    // pulls them into the same batch. Only getChild asks for it: a root has no siblings to read. A WebView's virtual
    // nodes answer it many times slower (D1535), so they go without.
    private static final int PREFETCH_CHILD = PREFETCH | AccessibilityNodeInfo.FLAG_PREFETCH_SIBLINGS;
    // Android caps a prefetch at 50 nodes, and the app answers each request past it between two of its frames, 40 ms
    // apart while a page slides in on an Honor X8: 8 to 15 requests in a row made a read of 350 ms (D1364).
    private static final ExecutorService CHILD_READS = Executors.newFixedThreadPool(8, r -> {
        Thread t = new Thread(r, "phonedriver-child");
        t.setDaemon(true);
        return t;
    });
    private static final String SYSTEM_UI = "com.android.systemui";
    // A WebView's tree is built behind its drawing, and a Compose view with no children is still being built, so a
    // read waits for both (task 3.1); the walk notes them where it reads the class instead of the list being scanned
    // again afterwards.
    private static final String WEB_VIEW = "android.webkit.WebView";
    private static final String COMPOSE = "androidx.compose.ui.platform.AndroidComposeView";

    private static UiAutomation automation;
    private static Method sourceNodeId;
    private static Method eventNodeId;
    private static boolean kicked;
    private static volatile boolean afterWake;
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
            eventNodeId = AccessibilityRecord.class.getDeclaredMethod("getSourceNodeId");
            eventNodeId.setAccessible(true);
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
            if (c != null && type == AccessibilityEvent.TYPE_VIEW_CLICKED) {
                c.event(clicked(event));
            }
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

    /** Which view the platform says took a click: its window, app and identity, never its text (decision D1830). */
    private static JSONObject clicked(AccessibilityEvent event) {
        JSONObject e = Json.put(new JSONObject(), "ev", "clicked");
        Json.put(e, "w", event.getWindowId());
        if (event.getPackageName() != null) {
            Json.put(e, "pkg", event.getPackageName().toString());
        }
        try {
            if (eventNodeId != null) {
                Json.put(e, "n", String.valueOf(eventNodeId.invoke(event)));
            }
        } catch (ReflectiveOperationException unnamed) {
            return e;
        }
        return e;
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
        // The search of Settings is a package of its own.
        boolean itsSearch = to != null && "com.android.settings".equals(app) && to.endsWith("android.settings.intelligence");
        return to == null || to.equals(app) || itsSearch ? null : to;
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

    // Decision D1328: a node action asked of the one node a caller named by its identity, instead of a finger on the
    // glass. The tree the caller read is not what the action is asked of: the walk below is live, every check runs on
    // that node itself, and the action is asked once. A refusal is a reply, never a fallback to a touch or a second
    // attempt. Decision D1357: `fill` asks it of each of several fields, so a form is written without a tap
    // between.
    private static final int NAMED_NODES = 10000;

    /** The node a request named, or the first check it failed; one of the two is null. */
    private static final class Named {
        final AccessibilityNodeInfo node;
        final String refused;

        Named(AccessibilityNodeInfo node, String refused) {
            this.node = node;
            this.refused = refused;
        }
    }

    /**
     * The one node of window {@code window} whose own identity is {@code node}, on a walk of that window taken now: in
     * {@code package}, with the class and the area it was read at, visible to the user, enabled, with an area, clear of
     * any window drawn over it, and offering {@code offered}.
     */
    private static Named named(JSONObject q, List<AccessibilityWindowInfo> windows, int offered) throws Exception {
        if (sourceNodeId == null) {
            return new Named(null, "identity");
        }
        long node = Long.parseLong(q.getString("node"));
        int window = q.getInt("window");
        String pkg = q.getString("package");
        String cls = q.getString("class");
        JSONArray area = q.getJSONArray("area");
        AccessibilityWindowInfo aimed = null;
        for (AccessibilityWindowInfo w : windows) {
            if (w.getId() == window) {
                aimed = w;
                break;
            }
        }
        AccessibilityNodeInfo root = aimed == null ? null : aimed.getRoot();
        if (root == null) {
            return new Named(null, "window");
        }
        if (root.getPackageName() == null || !pkg.contentEquals(root.getPackageName())) {
            return new Named(null, "package");
        }
        java.util.ArrayDeque<AccessibilityNodeInfo> queue = new java.util.ArrayDeque<>();
        queue.add(root);
        AccessibilityNodeInfo found = null;
        for (int seen = 0; !queue.isEmpty(); seen++) {
            if (seen >= NAMED_NODES) {
                return new Named(null, "limit");
            }
            AccessibilityNodeInfo n = queue.poll();
            Long id = identity(n);
            if (id == null) {
                return new Named(null, "identity");
            }
            if (id == node) {
                // Two nodes with one identity on the screen: which one the caller meant cannot be told, and asking
                // either would be a guess. A read's `n` stays one node only while the platform keeps the view alive.
                if (found != null) {
                    return new Named(null, "ambiguous");
                }
                found = n;
            }
            int count = n.getChildCount();
            for (int i = 0; i < count; i++) {
                AccessibilityNodeInfo child;
                try {
                    child = n.getChild(i);
                } catch (NullPointerException building) {
                    child = null;
                }
                if (child != null) {
                    queue.add(child);
                }
            }
        }
        if (found == null) {
            return new Named(null, "none");
        }
        if (found.getWindowId() != window) {
            return new Named(null, "window");
        }
        CharSequence owner = found.getPackageName();
        if (owner == null || !pkg.contentEquals(owner)) {
            return new Named(null, "package");
        }
        CharSequence kind = found.getClassName();
        if (kind == null || !cls.contentEquals(kind)) {
            return new Named(null, "class");
        }
        if (!found.isVisibleToUser()) {
            return new Named(null, "hidden");
        }
        if (!found.isEnabled()) {
            return new Named(null, "disabled");
        }
        Rect b = new Rect();
        found.getBoundsInScreen(b);
        if (!sameArea(b, area, density())) {
            return new Named(null, b.width() <= 0 || b.height() <= 0 ? "area" : "moved");
        }
        if (covered(windows, window, b)) {
            return new Named(null, "covered");
        }
        for (AccessibilityNodeInfo.AccessibilityAction a : found.getActionList()) {
            if (a.getId() == offered) {
                return new Named(found, null);
            }
        }
        return new Named(null, "unsupported");
    }

    /** Something else is where the list was, so a drag there would touch that instead. */
    static final class Covered extends Exception {
    }

    /** True once the platform was asked, including when it answered false. */
    static boolean scrollToRow(JSONObject q) throws Exception {
        int action = AccessibilityAction.ACTION_SCROLL_TO_POSITION.getId();
        Named named = named(q, displayWindows(), action);
        if ("covered".equals(named.refused) || "window".equals(named.refused) || "package".equals(named.refused)) {
            throw new Covered();
        }
        if (named.refused != null) {
            return false;
        }
        AccessibilityNodeInfo list = named.node;
        AccessibilityNodeInfo.CollectionInfo collection = list.getCollectionInfo();
        int target = q.getInt("row");
        int count = list.getChildCount();
        if (collection == null || collection.getColumnCount() != 1 || target < 0
                || target >= collection.getRowCount() || count < 3 || !list.isScrollable()) {
            return false;
        }
        String prefix = q.getString("prefix");
        int previous = -1;
        for (int i = 0; i < count; i++) {
            AccessibilityNodeInfo child = list.getChild(i);
            if (child == null || child.isPassword() || child.isScrollable()) {
                return false;
            }
            AccessibilityNodeInfo.CollectionItemInfo item = child.getCollectionItemInfo();
            if (item == null || item.getColumnIndex() != 0 || item.getColumnSpan() != 1
                    || item.getRowSpan() != 1 || item.isHeading()) {
                return false;
            }
            int row = item.getRowIndex();
            if (row < 0 || row >= collection.getRowCount() || (i > 0 && row != previous + 1)
                    || row == target || !(prefix + row).equals(text(child.getText()))) {
                return false;
            }
            previous = row;
        }
        Bundle args = new Bundle();
        args.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_ROW_INT, target);
        args.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_COLUMN_INT, 0);
        Stop.refuseIfStopped();
        list.performAction(action, args);
        return true;
    }

    /**
     * Asks {@code ACTION_LONG_CLICK} of the one node of window {@code window} whose own identity is {@code node}, in
     * {@code package}: {@code {dispatched: bool}} once the platform was asked, and {@code {refused: why}} with nothing
     * sent for each check that failed first.
     */
    static JSONObject longClick(JSONObject q) throws Exception {
        return act(q, AccessibilityNodeInfo.ACTION_LONG_CLICK);
    }

    /** As {@link #longClick}, for {@code ACTION_CLICK} (decision D1830). */
    static JSONObject click(JSONObject q) throws Exception {
        return act(q, AccessibilityNodeInfo.ACTION_CLICK);
    }

    private static JSONObject act(JSONObject q, int action) throws Exception {
        JSONObject r = new JSONObject();
        Named n = named(q, displayWindows(), action);
        if (n.refused != null) {
            return r.put("refused", n.refused);
        }
        return r.put("dispatched", n.node.performAction(action));
    }

    /**
     * Gives each of {@code fields} the input focus and writes it with {@code ACTION_SET_TEXT}, in the order given:
     * {@code {set: n, read: k}} when the first {@code n} were written and the first {@code k} of those held their text
     * before the next one took the focus, or {@code {set: n, read: k, refused: why}} where the field after them was gone, ambiguous, of another window or app, moved, hidden, disabled, covered, not offering a set, not
     * editable, or answered the action with false. Nothing is retried and nothing falls back to a touch.
     */
    static JSONObject fill(JSONObject q) throws Exception {
        JSONObject r = new JSONObject();
        JSONArray fields = q.getJSONArray("fields");
        List<AccessibilityWindowInfo> windows = displayWindows();
        int read = 0;
        for (int i = 0; i < fields.length(); i++) {
            r.put("read", read);
            JSONObject f = fields.getJSONObject(i);
            Named n = named(f, windows, AccessibilityNodeInfo.ACTION_SET_TEXT);
            // Text a person must not see: this op never writes it, so it is refused rather than set here (D16).
            if (n.refused == null && (f.optBoolean("sensitive") || n.node.isPassword())) {
                return r.put("set", i).put("refused", "sensitive");
            }
            if (n.refused != null) {
                return r.put("set", i).put("refused", n.refused);
            }
            if (!n.node.isEditable()) {
                return r.put("set", i).put("refused", "uneditable");
            }
            String text = f.getString("text");
            Bundle args = new Bundle();
            args.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text);
            n.node.performAction(AccessibilityNodeInfo.ACTION_FOCUS);
            if (!n.node.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)) {
                return r.put("set", i).put("refused", "declined");
            }
            if (read == i && n.node.refresh() && n.node.getText() != null && text.contentEquals(n.node.getText())) {
                read++;
            }
        }
        return r.put("set", fields.length()).put("read", read);
    }

    private static Long identity(AccessibilityNodeInfo n) {
        if (sourceNodeId == null) {
            return null;
        }
        try {
            return (Long) sourceNodeId.invoke(n);
        } catch (Exception e) {
            return null;
        }
    }

    // The host divides pixels by this density to read a tree in points, so multiplying here undoes it: a bound that
    // round trips within a pixel is the bound it was read at, and one that does not is a screen that moved under the
    // call. A view that was scrolled into another row keeps its identity and changes its bounds.
    private static boolean sameArea(Rect b, JSONArray area, float density) throws org.json.JSONException {
        float[] have = {b.left, b.top, b.right, b.bottom};
        for (int i = 0; i < 4; i++) {
            if (Math.abs(have[i] - area.getDouble(i) * density) > 1.0) {
                return false;
            }
        }
        return true;
    }

    private static float density() {
        return ServiceManager.getDisplayManager().getDisplayInfo(Hidden.displayId()).getDpi() / 160f;
    }

    // A window drawn over the node takes the action's effect elsewhere: the shade, a dialog of another app, an overlay,
    // the keyboard. The system's edge bars are not part of a read and are left out, as they are of `windowOutside`, and
    // so are the strips a phone keeps down its sides for the back swipe (MagicOS's `GestureNavLeft`, 45 px).
    private static boolean covered(List<AccessibilityWindowInfo> windows, int own, Rect b) {
        int layer = 0;
        for (AccessibilityWindowInfo w : windows) {
            if (w.getId() == own) {
                layer = w.getLayer();
            }
        }
        for (AccessibilityWindowInfo w : windows) {
            if (w.getId() == own || w.getType() == AccessibilityWindowInfo.TYPE_ACCESSIBILITY_OVERLAY) {
                continue;
            }
            Rect over = new Rect();
            w.getBoundsInScreen(over);
            if (w.getLayer() > layer && !isEdgeBar(w, over) && !sideStrip(w, over)
                    && Rect.intersects(over, b)) {
                return true;
            }
        }
        return false;
    }

    /**
     * One read of the tree and what the walk over it noticed, so that nothing which runs after the walk has to walk
     * the node list again: the frames a read takes carry two rectangles and a builder of their own, a WebView or
     * Compose view that may still be building, whether each node has a child, and how much of the tree each window
     * gave. One of these belongs to one caller on one thread.
     */
    static final class Read {
        JSONObject tree;
        private final int width;
        private final int height;

        Read(int width, int height) {
            this.width = width;
            this.height = height;
        }
        private final Rect bounds = new Rect();
        private final Rect own = new Rect();
        private final StringBuilder flags = new StringBuilder(16);
        /** The nodes of a WebView or a Compose view, by index: the only ones a read may have to wait for. */
        private final java.util.List<Integer> unmade = new java.util.ArrayList<>();
        private boolean webView;
        private final java.util.List<Integer> compose = new java.util.ArrayList<>();
        private boolean[] children = new boolean[128];
        private int[] windowIds = new int[8];
        private int[] counts = new int[8];
        private int windows;

        private void start() {
            unmade.clear();
            webView = false;
            compose.clear();
            windows = 0;
        }

        private void counted(int window, int nodes) {
            if (windows == counts.length) {
                windowIds = java.util.Arrays.copyOf(windowIds, windows * 2);
                counts = java.util.Arrays.copyOf(counts, windows * 2);
            }
            windowIds[windows] = window;
            counts[windows] = nodes;
            windows++;
        }

        /** How many nodes the window {@code id} gave, as the scan of the list's own {@code w} used to count them. */
        private int windowNodes(int id) {
            for (int i = 0; i < windows; i++) {
                if (windowIds[i] == id) {
                    return counts[i];
                }
            }
            return 0;
        }

        private void hasChild(int index) {
            if (index >= children.length) {
                children = java.util.Arrays.copyOf(children, Math.max(index + 1, children.length * 2));
            }
            children[index] = true;
        }

        private boolean childOf(int index) {
            return index < children.length && children[index];
        }

        private void webView(int index) {
            webView = true;
            unmade.add(Integer.valueOf(index));
        }

        private void composeView(int index) {
            compose.add(Integer.valueOf(index));
            unmade.add(Integer.valueOf(index));
        }

        /**
         * True when the walk met a tree that may still be being built (D636): a WebView anywhere, whose tree is built
         * behind its drawing, or a Compose view that has no children.
         */
        boolean unannounced() {
            if (webView) {
                return true;
            }
            for (Integer index : compose) {
                if (!childOf(index)) {
                    return true;
                }
            }
            return false;
        }
    }

    // Task 3.1: for 50 to 300 ms after a navigation (Back from a second activity, API 37) getWindows() lists only the
    // status bar, or the closing activity's window with a root that has no children left, so the read comes back
    // with at most one node per window. A real screen with nothing but one node per window costs these retries too.
    //
    // On API 26 a connection made while the screen animates forever (the testbed's Busy tab) can see no window at
    // all until the first window change, and neither waiting nor setServiceInfo again nor a tap or key changes
    // that. Opening and closing the notification shade is a window change, and it repairs the connection. It is
    // tried once per connection, because a hollow tree is also what a dark screen looks like.
    static Read tree(DisplayInfo di) throws Exception {
        clearCache();
        Lane lane = Lane.here();
        lane.screenW = di.getSize().getWidth();
        lane.screenH = di.getSize().getHeight();
        Read read = new Read(lane.screenW, lane.screenH);
        read(lane, read);
        if (dark()) {
            return read;
        }
        for (int i = 0; hollow(read, afterWake) && i < EMPTY_TREE_RETRIES; i++) {
            SystemClock.sleep(20);
            read(lane, read);
            if (i == EMPTY_TREE_RETRIES / 2 && !kicked) {
                kicked = true;
                kick();
            }
        }
        afterWake = false;
        java.util.Set<String> pending = emptyWebViews(read);
        for (int waited = 0; !pending.isEmpty() && waited < WEBVIEW_WAIT_MS; waited += 100) {
            SystemClock.sleep(100);
            read(lane, read);
            pending = emptyWebViews(read);
        }
        waitedWebViews.addAll(pending);
        return read;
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
    // for its children, at most WEBVIEW_WAIT_MS. The walk noted which nodes are the two classes and whether each has
    // a child, so this asks about those nodes and not about the whole list.
    private static java.util.Set<String> emptyWebViews(Read read) throws Exception {
        JSONArray nodes = read.tree.getJSONArray("nodes");
        java.util.Set<String> pending = new java.util.HashSet<>();
        for (Integer index : read.unmade) {
            JSONObject n = nodes.getJSONObject(index);
            String key = n.optString("n") + "@" + n.optInt("w");
            if (read.childOf(index)) {
                waitedWebViews.add(key);
            } else if (!waitedWebViews.contains(key)) {
                pending.add(key);
            }
        }
        return pending;
    }

    // Right after a wake an application window whose root has no children is hollow too: after the screen has been
    // off, API 26 lists the app's window with an empty root until the next window change. Only then, because a cold
    // start looks the same for a moment and the shade kick would cover the app. The nodes each window gave were
    // counted as it was read, so this does not scan the list for every window either.
    private static boolean hollow(Read read, boolean emptyAppWindowCounts) throws Exception {
        JSONArray windows = read.tree.getJSONArray("windows");
        JSONArray nodes = read.tree.getJSONArray("nodes");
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
            if (read.windowNodes(w.getInt("id")) <= 1) {
                return true;
            }
        }
        return false;
    }

    static void allowKick() {
        kicked = false;
        afterWake = true;
    }

    private static void read(Lane lane, Read read) {
        JSONArray windows = new JSONArray();
        JSONArray nodes = new JSONArray();
        tooLarge = false;
        int statusBar = 0;
        java.util.Set<Integer> bars = new java.util.HashSet<>();
        read.start();
        List<AccessibilityWindowInfo> listed = displayWindows();
        AccessibilityNodeInfo arrived = arrived(listed);
        boolean covers = false;
        if (arrived != null) {
            Rect b = new Rect();
            arrived.getBoundsInScreen(b);
            covers = b.width() == lane.screenW && b.height() == lane.screenH;
            int layer = 0;
            for (AccessibilityWindowInfo w : listed) {
                if (w.getType() == AccessibilityWindowInfo.TYPE_APPLICATION) {
                    layer = Math.max(layer, w.getLayer());
                }
            }
            if (covers) {
                b.offsetTo(0, 0);
            }
            window(windows, nodes, read, arrived.getWindowId(), "application", null, layer + 1, b, arrived);
            Json.put(windows.optJSONObject(0), "arriving", true);
        }
        for (AccessibilityWindowInfo w : listed) {
            Rect b = new Rect();
            w.getBoundsInScreen(b);
            // A keyboard's window is reported where it is in its slide, so while it comes up its lower part is off the
            // display; it is taken where it will rest (decision D1545).
            if (w.getType() == AccessibilityWindowInfo.TYPE_INPUT_METHOD && b.bottom > lane.screenH) {
                b.offset(0, lane.screenH - b.bottom);
            }
            if (isEdgeBar(w, b)) {
                if (b.top == 0) {
                    statusBar = b.bottom;
                }
                bars.add(w.getId());
                continue;
            }
            if (covers && w.getType() == AccessibilityWindowInfo.TYPE_APPLICATION) {
                continue;
            }
            AccessibilityNodeInfo root = Build.VERSION.SDK_INT >= 33
                    ? w.getRoot(PREFETCH)
                    : w.getRoot();
            window(windows, nodes, read, w.getId(), windowType(w.getType()), w.getTitle(), w.getLayer(), b, root);
        }
        lane.barWindows = bars;
        JSONObject tree = Json.put(Json.put(new JSONObject(), "windows", windows), "nodes", nodes);
        if (tooLarge) {
            Json.put(tree, "cut", true);
        }
        read.tree = statusBar > 0 ? Json.put(tree, "bar", statusBar) : tree;
    }

    static Read ahead(Lane lane, Read read, java.util.function.BooleanSupplier current) throws Exception {
        if (afterWake || !lane.watched()) {
            return null;
        }
        int connection = (int) UiAutomation.class.getMethod("getConnectionId").invoke(automation);
        Ahead ahead = new Ahead(connection, lane.displayId(), current);
        if (ahead.windows == null || ahead.windows.isEmpty()) {
            return null;
        }
        if (!Hidden.active()) {
            int active = AccessibilityWindowInfo.class.getField("ACTIVE_WINDOW_ID").getInt(null);
            AccessibilityNodeInfo focus = ahead.root(active);
            if (focus == null || arriving(ahead.windows, focus) != null) {
                return null;
            }
        }
        JSONArray windows = new JSONArray();
        JSONArray nodes = new JSONArray();
        int statusBar = 0;
        for (AccessibilityWindowInfo w : ahead.windows) {
            Rect b = new Rect();
            w.getBoundsInScreen(b);
            // The size is the last full read's. A window past it means that the display has turned since, or that a
            // keyboard is still coming up (decision D1546).
            if (b.right > read.width || b.bottom > read.height) {
                return null;
            }
            if (edgeBarShape(w, b, read.width, read.height)) {
                if (!lane.barWindows.contains(w.getId())) {
                    return null;
                }
                if (b.top == 0) {
                    statusBar = b.bottom;
                }
                continue;
            }
            AccessibilityNodeInfo root = ahead.root(w.getId());
            if (root == null) {
                return null;
            }
            addWindow(windows, w.getId(), windowType(w.getType()), w.getTitle(), w.getLayer(), b, root);
            int from = nodes.length();
            if (!walkAhead(ahead, root, -1, nodes, read)) {
                return null;
            }
            read.counted(w.getId(), nodes.length() - from);
        }
        read.tree = Json.put(Json.put(new JSONObject(), "windows", windows), "nodes", nodes);
        if (statusBar > 0) {
            Json.put(read.tree, "bar", statusBar);
        }
        return read.unannounced() || hollow(read, false) ? null : read;
    }

    private static boolean walkAhead(Ahead ahead, AccessibilityNodeInfo n, int parent, JSONArray nodes,
            Read read) throws ReflectiveOperationException {
        int index = nodes.length();
        if (index >= MAX_NODES) {
            return false;
        }
        nodes.put(node(n, parent, index, read));
        for (int i = 0; i < n.getChildCount(); i++) {
            AccessibilityNodeInfo child = ahead.child(n, i);
            if (child == null || !walkAhead(ahead, child, index, nodes, read)) {
                return false;
            }
            read.hasChild(index);
        }
        return true;
    }

    private static void addWindow(JSONArray windows, int id, String type, CharSequence title, int layer,
            Rect bounds, AccessibilityNodeInfo root) {
        JSONObject wj = new JSONObject();
        Json.put(wj, "id", id);
        Json.put(wj, "type", type);
        if (root != null && root.getPackageName() != null) {
            Json.put(wj, "package", root.getPackageName().toString());
        } else if (title != null) {
            Json.put(wj, "title", title.toString());
        }
        Json.put(wj, "layer", layer);
        Json.put(wj, "bounds", rect(bounds));
        windows.put(wj);
    }

    private static void window(JSONArray windows, JSONArray nodes, Read read, int id, String type,
            CharSequence title, int layer, Rect bounds, AccessibilityNodeInfo root) {
        addWindow(windows, id, type, title, layer, bounds, root);
        int from = nodes.length();
        if (root != null) {
            walk(Branch.of(root), -1, nodes, read);
        }
        read.counted(id, nodes.length() - from);
    }

    /**
     * The root of the window that has input focus while Android's window list does not hold it yet. Android 13 gives
     * the list out once no window has moved for 35 ms, or after 450 ms: a page that slid in was on the Honor X8's
     * screen at 170 ms and in the list at 510 ms (D1364).
     */
    private static AccessibilityNodeInfo arrived(List<AccessibilityWindowInfo> listed) {
        if (Build.VERSION.SDK_INT < 33 || Hidden.active() || listed.isEmpty()) {
            return null;
        }
        return arriving(listed, automation.getRootInActiveWindow());
    }

    private static AccessibilityNodeInfo arriving(List<AccessibilityWindowInfo> listed, AccessibilityNodeInfo root) {
        if (root == null || root.getPackageName() == null || SYSTEM_UI.contentEquals(root.getPackageName())) {
            return null;
        }
        for (AccessibilityWindowInfo w : listed) {
            if (w.getId() == root.getWindowId()) {
                return null;
            }
        }
        return root;
    }

    // Status and navigation bars are full-width system windows of at most a tenth of the screen's longer side on the
    // top or bottom edge. Walking them cost about 37 of 192 nodes on Settings (spike A1) and agents never act on them.
    // Another app's overlay window is reported as TYPE_SYSTEM too, so only the system UI's window of that shape is a
    // bar; the host's app scope relies on seeing every other one.
    private static boolean edgeBarShape(AccessibilityWindowInfo w, Rect b) {
        return edgeBarShape(w, b, Lane.here().screenW, Lane.here().screenH);
    }

    private static boolean edgeBarShape(AccessibilityWindowInfo w, Rect b, int width, int height) {
        return w.getType() == AccessibilityWindowInfo.TYPE_SYSTEM
                && b.width() == width && b.height() * 10 <= Math.max(width, height)
                && (b.top == 0 || b.bottom == height);
    }

    private static boolean sideStrip(AccessibilityWindowInfo w, Rect b) {
        int width = Lane.here().screenW;
        if (w.getType() != AccessibilityWindowInfo.TYPE_SYSTEM
                || b.width() * 10 > width || b.height() * 2 < Lane.here().screenH
                || (b.left != 0 && b.right != width)) {
            return false;
        }
        AccessibilityNodeInfo top = Build.VERSION.SDK_INT >= 33 ? w.getRoot(0) : w.getRoot();
        CharSequence owner = top == null ? null : top.getPackageName();
        // An installed app's package has a dot; MagicOS names its strips `gesture`.
        return owner != null && (owner.toString().indexOf('.') < 0 || SYSTEM_UI.contentEquals(owner));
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
        if (Lane.here().barWindows.contains(w.getId())) {
            return true;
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

    private static void walk(Branch b, int parent, JSONArray nodes, Read read) {
        int index = nodes.length();
        if (index >= MAX_NODES) {
            tooLarge = true;
            return;
        }
        nodes.put(node(b.node, parent, index, read));
        for (Branch kid : b.kids) {
            if (kid != null) {
                int before = nodes.length();
                walk(kid, index, nodes, read);
                if (nodes.length() > before) {
                    read.hasChild(index);
                }
            }
        }
    }

    /** A node and what is under it, every branch asked for at once, so a read waits for the depth of a page and not
     * for each of its rows in turn. */
    private static final class Branch {
        final AccessibilityNodeInfo node;
        final Branch[] kids;
        private final boolean web;

        private Branch(AccessibilityNodeInfo node, boolean web) {
            this.node = node;
            CharSequence cls = web ? null : node.getClassName();
            this.web = web || cls != null && WEB_VIEW.contentEquals(cls);
            this.kids = new Branch[node.getChildCount()];
        }

        static Branch of(AccessibilityNodeInfo root) {
            Branch top = new Branch(root, false);
            Growth growth = new Growth();
            growth.grow(top);
            growth.join();
            return top;
        }
    }

    private static final class Growth {
        private final java.util.concurrent.Phaser open = new java.util.concurrent.Phaser(1);
        private final java.util.concurrent.atomic.AtomicInteger nodes = new java.util.concurrent.atomic.AtomicInteger();
        private volatile RuntimeException failed;

        void grow(Branch b) {
            Branch last = b;
            while (last != null) {
                Branch at = last;
                last = null;
                for (int i = 0; i < at.kids.length && nodes.incrementAndGet() <= MAX_NODES; i++) {
                    AccessibilityNodeInfo child = childAt(at.node, i, at.web ? PREFETCH : PREFETCH_CHILD);
                    if (child == null) {
                        continue;
                    }
                    Branch kid = new Branch(child, at.web);
                    at.kids[i] = kid;
                    if (kid.kids.length == 0) {
                        continue;
                    }
                    if (last != null) {
                        spawn(last);
                    }
                    last = kid;
                }
            }
        }

        private void spawn(Branch b) {
            if (Build.VERSION.SDK_INT < 33) {
                grow(b);
                return;
            }
            open.register();
            CHILD_READS.execute(() -> {
                try {
                    grow(b);
                } catch (RuntimeException e) {
                    failed = e;
                } finally {
                    open.arriveAndDeregister();
                }
            });
        }

        void join() {
            open.arriveAndAwaitAdvance();
            if (nodes.get() > MAX_NODES) {
                tooLarge = true;
            }
            if (failed != null) {
                throw failed;
            }
        }
    }

    private static AccessibilityNodeInfo childAt(AccessibilityNodeInfo n, int i, int prefetch) {
        try {
            return Build.VERSION.SDK_INT >= 33 ? n.getChild(i, prefetch) : n.getChild(i);
        } catch (NullPointerException gone) {
            // API 37: a WebView that is still building its tree makes getChild throw from the platform's own
            // integrity check (AccessibilityInteractionClient) for about a second after the app starts.
            return null;
        }
    }

    private static void putText(JSONObject o, String key, CharSequence value) {
        if (value != null && value.length() > 0) {
            Json.put(o, key, value.toString());
        }
    }

    /** A node's class name as its own text, so it is asked of the node once and compared as the read's wait needs. */
    private static String text(CharSequence value) {
        return value == null ? null : value.toString();
    }

    private static JSONObject node(AccessibilityNodeInfo n, int parent, int index, Read read) {
        JSONObject o = new JSONObject();
        Json.put(o, "p", parent);
        Json.put(o, "w", n.getWindowId());
        if (n.getViewIdResourceName() != null) {
            Json.put(o, "id", n.getViewIdResourceName());
        }
        String cls = text(n.getClassName());
        putText(o, "cls", cls);
        if (WEB_VIEW.equals(cls)) {
            read.webView(index);
        } else if (COMPOSE.equals(cls)) {
            read.composeView(index);
        }
        putText(o, "text", n.getText());
        putText(o, "desc", n.getContentDescription());
        putText(o, "hint", n.getHintText());
        if (Build.VERSION.SDK_INT >= 30) {
            putText(o, "sd", n.getStateDescription());
        }
        if (n.getDrawingOrder() != 0) {
            Json.put(o, "z", n.getDrawingOrder());
        }
        Rect b = read.bounds;
        n.getBoundsInScreen(b);
        Json.put(o, "b", rect(b));
        // getBoundsInScreen is clipped to the screen, so a view past its side reads as ending at it;
        // the rectangle in parent keeps the view's own width.
        Rect own = read.own;
        n.getBoundsInParent(own);
        if (b.width() > 0 && own.width() > b.width() + 1) {
            Json.put(o, "ow", own.width());
        }
        StringBuilder f = read.flags;
        f.setLength(0);
        if (b.right > 0 && b.bottom > 0 && b.left < read.width && b.top < read.height && b.width() > 0 && b.height() > 0) {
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
        // Chromium's name for an HTML <label>, in every WebView.
        if (extras != null && "labelText".contentEquals(extras.getCharSequence("AccessibilityNodeInfo.chromeRole", ""))) {
            f.append('l');
        }
        JSONArray actions = null;
        for (AccessibilityAction a : n.getActionList()) {
            int id = a.getId();
            String action = null;
            if (id == AccessibilityNodeInfo.ACTION_CLICK) action = "tap";
            else if (id == AccessibilityNodeInfo.ACTION_LONG_CLICK) action = "long_tap";
            else if (id == AccessibilityNodeInfo.ACTION_SET_TEXT) action = "set_text";
            else if (id == AccessibilityNodeInfo.ACTION_SCROLL_FORWARD) action = "scroll_fwd";
            else if (id == AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD) action = "scroll_back";
            else if (id == AccessibilityAction.ACTION_SCROLL_UP.getId()) action = "scroll_up";
            else if (id == AccessibilityAction.ACTION_SCROLL_DOWN.getId()) action = "scroll_down";
            else if (id == AccessibilityAction.ACTION_SCROLL_LEFT.getId()) action = "scroll_left";
            else if (id == AccessibilityAction.ACTION_SCROLL_RIGHT.getId()) action = "scroll_right";
            else if (id == AccessibilityNodeInfo.ACTION_EXPAND) f.append('x');
            else if (id == AccessibilityNodeInfo.ACTION_COLLAPSE) f.append('X');
            if (action != null) {
                if (actions == null) {
                    actions = new JSONArray();
                }
                actions.put(action);
            }
        }
        Json.put(o, "f", f.toString());
        if (actions != null) {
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
                long id = (Long) sourceNodeId.invoke(n);
                Json.put(o, "n", Long.toString(id));
            } catch (ReflectiveOperationException e) {
                System.err.println("getSourceNodeId failed: " + e);
            }
        }
        return o;
    }

    private Accessibility() {}
}
