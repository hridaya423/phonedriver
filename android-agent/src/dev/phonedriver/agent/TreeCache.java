package dev.phonedriver.agent;

import android.os.SystemClock;
import com.genymobile.scrcpy.display.DisplayInfo;
import com.genymobile.scrcpy.wrappers.ServiceManager;
import java.util.Arrays;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import java.util.concurrent.atomic.AtomicLong;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * The last tree one lane walked, and the answers to a `tree` request that do not repeat it: `same`, or a patch
 * (decisions D635 to D637). Dirtiness is for the whole tree: a changed screen is walked whole and then compared, so
 * what the host rebuilds is what the walk saw.
 */
final class TreeCache {
    private static final long QUIET_NS = 300_000_000L;
    private static final long WALK_HOLDS_NS = 10_000_000_000L;
    private static final int SAMPLE_EVERY = 32;
    private static final long LATE_EVENT_MS = 250;
    private static final String WEB_VIEW = "android.webkit.WebView";
    private static final String COMPOSE = "androidx.compose.ui.platform.AndroidComposeView";
    private static final Set<String> SILENT = new HashSet<>();
    private static final AtomicLong GENERATIONS = new AtomicLong();

    private static final class Walk {
        JSONObject tree;
        String head;
        String[] bodies;
        int[] parents;
        JSONObject[] nodes;
        final Set<String> packages = new HashSet<>();
        long stirs;
        long at;
        boolean steady;

        boolean sameTree(Walk o) {
            return head.equals(o.head) && Arrays.equals(parents, o.parents) && Arrays.equals(bodies, o.bodies);
        }
    }

    private Walk held;
    private long generation;
    private int unchanged;

    synchronized JSONObject read(Lane lane, JSONObject q) throws Exception {
        long have = q.optLong("have", -1);
        boolean audit = q.optBoolean("audit");
        boolean sample = false;
        if (have == generation && held != null && holds(lane, held)) {
            sample = q.optBoolean("fresh") || unchanged >= SAMPLE_EVERY - 1
                    || System.nanoTime() - held.at > WALK_HOLDS_NS;
            if (!sample) {
                unchanged++;
                JSONObject r = Json.put(Json.put(new JSONObject(), "gen", generation), "same", true);
                if (audit) {
                    long before = lane.stirs();
                    JSONObject fresh = Accessibility.tree(
                            ServiceManager.getDisplayManager().getDisplayInfo(Hidden.displayId()));
                    r.put("audit", fresh).put("audit_stirred", lane.stirs() != before);
                }
                return r;
            }
        }
        Walk walk = walk(lane);
        Walk was = held;
        long wasGeneration = generation;
        boolean equal = was != null && walk.sameTree(was);
        JSONObject r = new JSONObject();
        if (sample && !equal && silently(lane, was, walk)) {
            r.put("distrusted", distrust(was, walk));
        }
        if (!equal) {
            generation = GENERATIONS.incrementAndGet();
        }
        held = walk;
        unchanged = 0;
        r.put("gen", generation);
        if (was != null && have == wasGeneration) {
            if (equal) {
                r.put("same", true);
            } else if (!patch(r, wasGeneration, was, walk)) {
                whole(r, walk);
            }
        } else {
            whole(r, walk);
        }
        if (audit) {
            r.put("audit", walk.tree).put("audit_stirred", false);
        }
        return r;
    }

    private static boolean holds(Lane lane, Walk walk) {
        if (!walk.steady || lane.dark || !lane.watched() || lane.stirs() != walk.stirs) {
            return false;
        }
        synchronized (SILENT) {
            for (String p : walk.packages) {
                if (SILENT.contains(p)) {
                    return false;
                }
            }
        }
        return true;
    }

    private static Walk walk(Lane lane) throws Exception {
        DisplayInfo di = ServiceManager.getDisplayManager().getDisplayInfo(Hidden.displayId());
        lane.watch(di);
        Walk w = new Walk();
        w.stirs = lane.stirs();
        w.at = System.nanoTime();
        boolean quiet = w.at - lane.stirredAt() >= QUIET_NS;
        w.tree = Accessibility.tree(di);
        JSONArray windows = w.tree.getJSONArray("windows");
        JSONArray nodes = w.tree.getJSONArray("nodes");
        w.head = windows.toString() + w.tree.optInt("bar");
        w.bodies = new String[nodes.length()];
        w.parents = new int[nodes.length()];
        w.nodes = new JSONObject[nodes.length()];
        boolean[] parent = new boolean[nodes.length()];
        for (int i = 0; i < nodes.length(); i++) {
            JSONObject n = nodes.getJSONObject(i);
            w.parents[i] = n.getInt("p");
            if (w.parents[i] >= 0) {
                parent[w.parents[i]] = true;
            }
            JSONObject body = new JSONObject(n, names(n));
            w.nodes[i] = body;
            w.bodies[i] = body.toString();
        }
        for (int i = 0; i < windows.length(); i++) {
            String p = windows.getJSONObject(i).optString("package", null);
            if (p != null) {
                w.packages.add(p);
            }
        }
        w.steady = quiet && nodes.length() > windows.length() && !unannounced(nodes, parent);
        return w;
    }

    private static String[] names(JSONObject n) throws JSONException {
        java.util.List<String> names = new java.util.ArrayList<>();
        for (java.util.Iterator<String> keys = n.keys(); keys.hasNext(); ) {
            String k = keys.next();
            if (!"p".equals(k)) {
                names.add(k);
            }
        }
        return names.toArray(new String[0]);
    }

    /**
     * A WebView's tree is built behind its drawing, so a walk right after a frame can be old with nothing left to say
     * so; a Compose view with no children is still being built.
     */
    private static boolean unannounced(JSONArray nodes, boolean[] parent) throws JSONException {
        for (int i = 0; i < nodes.length(); i++) {
            String cls = nodes.getJSONObject(i).optString("cls");
            if (WEB_VIEW.equals(cls) || (COMPOSE.equals(cls) && !parent[i])) {
                return true;
            }
        }
        return false;
    }

    private static void whole(JSONObject r, Walk w) throws JSONException {
        r.put("windows", w.tree.getJSONArray("windows")).put("nodes", w.tree.getJSONArray("nodes"));
        if (w.tree.has("bar")) {
            r.put("bar", w.tree.getInt("bar"));
        }
        if (w.tree.optBoolean("cut")) {
            r.put("cut", true);
        }
    }

    private static boolean patch(JSONObject r, long from, Walk was, Walk now) throws JSONException {
        List<int[]> plan = TreeDelta.plan(was.bodies, now.bodies);
        if (plan == null) {
            return false;
        }
        JSONArray items = new JSONArray();
        for (int[] s : plan) {
            items.put(s[0] < 0 ? now.nodes[s[1]] : new JSONArray().put(s[0]).put(s[1]));
        }
        JSONArray parents = new JSONArray();
        for (int p : now.parents) {
            parents.put(p);
        }
        r.put("from", from).put("patch", items).put("p", parents);
        r.put("windows", now.tree.getJSONArray("windows"));
        if (now.tree.has("bar")) {
            r.put("bar", now.tree.getInt("bar"));
        }
        if (now.tree.optBoolean("cut")) {
            r.put("cut", true);
        }
        return true;
    }

    private static boolean silently(Lane lane, Walk was, Walk now) {
        if (now.stirs != was.stirs || lane.stirs() != was.stirs) {
            return false;
        }
        SystemClock.sleep(LATE_EVENT_MS);
        return lane.stirs() == was.stirs;
    }

    private static JSONArray distrust(Walk was, Walk now) throws JSONException {
        Set<String> changed = new HashSet<>();
        JSONArray windows = now.tree.getJSONArray("windows");
        for (int i = 0; i < windows.length(); i++) {
            JSONObject w = windows.getJSONObject(i);
            String p = w.optString("package", null);
            if (p != null && !of(was, w.getInt("id")).equals(of(now, w.getInt("id")))) {
                changed.add(p);
            }
        }
        if (changed.isEmpty()) {
            changed.addAll(now.packages);
        }
        synchronized (SILENT) {
            changed.removeAll(SILENT);
            SILENT.addAll(changed);
        }
        return new JSONArray(changed);
    }

    private static String of(Walk w, int window) {
        String mark = "\"w\":" + window + ",";
        StringBuilder s = new StringBuilder();
        for (String body : w.bodies) {
            if (body.contains(mark)) {
                s.append(body);
            }
        }
        return s.toString();
    }
}
