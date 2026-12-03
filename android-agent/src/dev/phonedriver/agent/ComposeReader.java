package dev.phonedriver.agent;

import android.net.Credentials;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import android.view.View;
import android.view.ViewGroup;
import android.view.inspector.WindowInspector;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.Set;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * Runs inside a debuggable app that {@code phonedriver launch --source} started (decisions D864 and D865): the JVMTI
 * agent calls {@link #start} before the app's first composition, with the app's class loader. Each read posts one
 * walk of the app's Compose views to the main thread and answers with every composition group's depth, its
 * {@code sourceInformation}, its place in the slot table and, for a layout node, its box in the window with and
 * without its modifiers. Asked {@code changes}, it answers how many times the app's recomposers have applied changes
 * and a fingerprint of where its layout nodes are, {@code count:layout}; a read starts with the same two, taken as it
 * walks (decision D908). No text and no parameter value is sent.
 */
public final class ComposeReader {
    private static final String COMPOSE_VIEW = "androidx.compose.ui.platform.AndroidComposeView";
    private static final long READ_LIMIT_MS = 3000;
    /** Under the 1 s the daemon gives a count. */
    private static final long LAYOUT_LIMIT_MS = 800;
    private static final int SHELL_UID = 2000;

    private static int slotTable;
    private static Method groups, groupsOf, sourceInfo, node, placed, coordinates, modifierInfo, modifierCoordinates;
    private static Method boundsInWindow, left, top, right, bottom;
    private static Class<?> layoutInfo;
    private static Object recomposers;
    private static Method running, changeCount;
    private static final java.util.Map<Class<?>, Method> slot = new java.util.HashMap<>();

    private ComposeReader() {}

    /** Called once, by the agent, when the app first prepares {@code AndroidComposeView}. */
    public static void start(ClassLoader app) throws Exception {
        Class<?> inspectable = Class.forName("androidx.compose.ui.platform.InspectableValueKt", true, app);
        Field enabled = inspectable.getDeclaredField("isDebugInspectorInfoEnabled");
        enabled.setAccessible(true);
        enabled.setBoolean(null, true);
        slotTable = Class.forName("androidx.compose.ui.R$id", true, app).getField("inspection_slot_table_set").getInt(null);
        groups = Class.forName("androidx.compose.runtime.tooling.CompositionData", true, app).getMethod("getCompositionGroups");
        Class<?> group = Class.forName("androidx.compose.runtime.tooling.CompositionGroup", true, app);
        groupsOf = group.getMethod("getCompositionGroups");
        sourceInfo = group.getMethod("getSourceInfo");
        node = group.getMethod("getNode");
        layoutInfo = Class.forName("androidx.compose.ui.layout.LayoutInfo", true, app);
        placed = layoutInfo.getMethod("isPlaced");
        coordinates = layoutInfo.getMethod("getCoordinates");
        modifierInfo = layoutInfo.getMethod("getModifierInfo");
        modifierCoordinates = Class.forName("androidx.compose.ui.layout.ModifierInfo", true, app).getMethod("getCoordinates");
        Class<?> layoutCoordinates = Class.forName("androidx.compose.ui.layout.LayoutCoordinates", true, app);
        boundsInWindow = Class.forName("androidx.compose.ui.layout.LayoutCoordinatesKt", true, app)
                .getMethod("boundsInWindow", layoutCoordinates);
        Class<?> rect = Class.forName("androidx.compose.ui.geometry.Rect", true, app);
        left = rect.getMethod("getLeft");
        top = rect.getMethod("getTop");
        right = rect.getMethod("getRight");
        bottom = rect.getMethod("getBottom");
        Class<?> recomposer = Class.forName("androidx.compose.runtime.Recomposer", true, app);
        Object companion = recomposer.getField("Companion").get(null);
        recomposers = companion.getClass().getMethod("getRunningRecomposers").invoke(companion);
        running = Class.forName("kotlinx.coroutines.flow.StateFlow", true, app).getMethod("getValue");
        changeCount = Class.forName("androidx.compose.runtime.RecomposerInfo", true, app).getMethod("getChangeCount");
        Thread serve = new Thread(ComposeReader::serve, "phonedriver-compose");
        serve.setDaemon(true);
        serve.start();
    }

    private static void serve() {
        try (LocalServerSocket server = new LocalServerSocket("phonedriver_compose_" + Process.myPid())) {
            while (true) {
                try (LocalSocket s = server.accept()) {
                    Credentials peer = s.getPeerCredentials();
                    if (peer.getUid() != SHELL_UID && peer.getUid() != 0) continue;
                    InputStream in = s.getInputStream();
                    StringBuilder ask = new StringBuilder();
                    int c;
                    while ((c = in.read()) != '\n' && c != -1 && ask.length() < 16) ask.append((char) c);
                    OutputStream out = s.getOutputStream();
                    String reply = ask.toString().equals("changes") ? changes() + ":" + layout() + "\n" : read();
                    out.write(reply.getBytes(StandardCharsets.UTF_8));
                    out.flush();
                } catch (Exception e) {
                    android.util.Log.w("phonedriver", "Compose reader", e);
                }
            }
        } catch (Exception e) {
            android.util.Log.w("phonedriver", "Compose reader stopped", e);
        }
    }

    /** How many times the app's running recomposers have applied changes, read without the main thread. */
    private static long changes() throws Exception {
        long n = 0;
        for (Object r : (Set<?>) running.invoke(recomposers)) n += (Long) changeCount.invoke(r);
        return n;
    }

    /** A fingerprint of every placed layout node's box, walked on the main thread; {@code ?} when it did not run. */
    private static String layout() throws InterruptedException {
        final String[] reply = {"?"};
        final CountDownLatch done = new CountDownLatch(1);
        new Handler(Looper.getMainLooper()).post(() -> {
            try {
                long[] h = {1};
                for (View root : WindowInspector.getGlobalWindowViews()) views(root, null, h);
                reply[0] = Long.toString(h[0]);
            } catch (Throwable e) {
                android.util.Log.w("phonedriver", "Compose reader layout", e);
            }
            done.countDown();
        });
        done.await(LAYOUT_LIMIT_MS, TimeUnit.MILLISECONDS);
        return reply[0];
    }

    private static String read() throws InterruptedException {
        final String[] reply = {"E the app's main thread did not run the read within " + READ_LIMIT_MS + " ms\n"};
        final CountDownLatch done = new CountDownLatch(1);
        new Handler(Looper.getMainLooper()).post(() -> {
            StringBuilder out = new StringBuilder(64 << 10);
            try {
                float density = android.content.res.Resources.getSystem().getDisplayMetrics().density;
                long count = changes();
                long[] h = {1};
                for (View root : WindowInspector.getGlobalWindowViews()) views(root, out, h);
                reply[0] = "compose density=" + density + " changes=" + count + " layout=" + h[0] + "\n" + out;
            } catch (Throwable e) {
                reply[0] = "E " + e + "\n";
            }
            done.countDown();
        });
        done.await(READ_LIMIT_MS, TimeUnit.MILLISECONDS);
        return reply[0];
    }

    /** Walks the app's Compose views: into {@code out} when given, and every placed node's box into {@code h}. */
    private static void views(View v, StringBuilder out, long[] h) throws Exception {
        if (v.getClass().getName().equals(COMPOSE_VIEW)) {
            Object tables = v.getTag(slotTable);
            if (!(tables instanceof Set)) return;
            int[] screen = new int[2], window = new int[2];
            v.getLocationOnScreen(screen);
            v.getLocationInWindow(window);
            if (out != null) {
                out.append("V ").append(screen[0] - window[0]).append(' ').append(screen[1] - window[1]).append('\n');
            }
            h[0] = h[0] * 31 + screen[0] * 7919L + screen[1];
            for (Object data : (Set<?>) tables) {
                for (Object g : (Iterable<?>) groups.invoke(data)) group(g, 0, out, h);
            }
            return;
        }
        if (v instanceof ViewGroup) {
            ViewGroup g = (ViewGroup) v;
            for (int i = 0; i < g.getChildCount(); i++) views(g.getChildAt(i), out, h);
        }
    }

    private static void group(Object g, int depth, StringBuilder out, long[] h) throws Exception {
        Object n = node.invoke(g);
        if (out != null) {
            String info = (String) sourceInfo.invoke(g);
            out.append(depth).append('\t');
            if (info != null) out.append(info);
            place(g, out);
        }
        if (n != null && layoutInfo.isInstance(n) && (Boolean) placed.invoke(n)) {
            float[] inner = box(coordinates.invoke(n), null);
            for (float e : inner) h[0] = h[0] * 31 + Math.round(e);
            if (out != null) {
                float[] b = inner;
                for (Object m : (List<?>) modifierInfo.invoke(n)) b = box(modifierCoordinates.invoke(m), b);
                out.append('\t');
                edges(b, out);
                out.append("\t=");
                edges(inner, out);
            }
        }
        if (out != null) out.append('\n');
        for (Object child : (Iterable<?>) groupsOf.invoke(g)) group(child, depth + 1, out, h);
    }

    /**
     * A real group's index in the slot table, which is the order the app made the groups in: Compose lists a group
     * that a recomposition inserts before the group it follows, and outside an inline lambda's group (D900). A
     * group the source information made up has none. {@code #?} says the runtime keeps its groups another way (its
     * link buffer), where the index is not the order.
     */
    private static void place(Object g, StringBuilder out) throws Exception {
        Class<?> c = g.getClass();
        String name = c.getName();
        if (name.endsWith("SourceInformationSlotTableGroup")) return;
        if (!name.equals("androidx.compose.runtime.SlotTableGroup")
                && !name.equals("androidx.compose.runtime.composer.gapbuffer.SlotTableGroup")) {
            out.append("\t#?");
            return;
        }
        Method m = slot.get(c);
        if (m == null) {
            m = c.getMethod("getGroup");
            slot.put(c, m);
        }
        out.append("\t#").append(m.invoke(g));
    }

    private static void edges(float[] b, StringBuilder out) {
        out.append(Math.round(b[0])).append(',').append(Math.round(b[1]))
                .append(',').append(Math.round(b[2])).append(',').append(Math.round(b[3]));
    }

    /** The node's box with its modifiers': the node's own coordinates leave out padding and touch-target sizes. */
    private static float[] box(Object coords, float[] union) throws Exception {
        Object r = boundsInWindow.invoke(null, coords);
        float l = (Float) left.invoke(r), t = (Float) top.invoke(r), rr = (Float) right.invoke(r), b = (Float) bottom.invoke(r);
        if (union == null) return new float[] {l, t, rr, b};
        return new float[] {Math.min(union[0], l), Math.min(union[1], t), Math.max(union[2], rr), Math.max(union[3], b)};
    }
}
