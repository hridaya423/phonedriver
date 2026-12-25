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
    /** How long after a request, and how many times, the screen is read ahead of the next one (D1363). */
    private static final long AHEAD_FOR_NS = 60_000_000_000L;
    private static final int AHEAD_READS = 40;
    private static final long AHEAD_LOOK_MS = 50;
    private static final long AHEAD_AGE_NS = 1_500_000_000L;
    /** How old a walk may be and still answer a request for a fresh one, on a screen with nothing heard or drawn since. */
    private static final long FRESH_NS = 2_000_000_000L;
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
    private JSONArray distrusted;
    private volatile long askedAt;
    private volatile int aheadLeft;
    private Thread ahead;
    private long aheadAt;

    /**
     * Reads the screen once it has gone quiet, so the next request finds a tree it can trust instead of waiting for a
     * walk: the last one a reply made was of a screen that had just moved.
     */
    private void readAhead(Lane lane) {
        askedAt = System.nanoTime();
        aheadLeft = AHEAD_READS;
        if (ahead != null && ahead.isAlive()) {
            return;
        }
        ahead = new Thread(() -> {
            while (!lane.closed && System.nanoTime() - askedAt < AHEAD_FOR_NS) {
                SystemClock.sleep(AHEAD_LOOK_MS);
                try {
                    refresh(lane);
                } catch (Exception e) {
                    System.err.println("read ahead: " + e);
                    return;
                }
            }
        }, "read-ahead");
        ahead.setDaemon(true);
        ahead.start();
    }

    private boolean eligible(Lane lane) {
        long now = System.nanoTime();
        long stirred = lane.stirredAt();
        if (held == null || aheadLeft <= 0 || lane.dark || now - stirred < QUIET_NS
                || now - held.at < QUIET_NS
                || aheadAt - stirred >= QUIET_NS && now - aheadAt < AHEAD_AGE_NS
                || held.at - stirred >= QUIET_NS && now - held.at < AHEAD_AGE_NS) {
            return false;
        }
        aheadLeft--;
        return true;
    }

    private void refresh(Lane lane) throws Exception {
        Walk was;
        long request;
        long stirs;
        boolean trusted;
        Accessibility.Read snapshot;
        synchronized (this) {
            stirs = lane.stirs();
            if (!eligible(lane)) {
                return;
            }
            was = held;
            trusted = holds(lane, was);
            if (android.os.Build.VERSION.SDK_INT < 33) {
                publish(lane, was, walk(lane), trusted);
                return;
            }
            request = askedAt;
            aheadAt = System.nanoTime();
            snapshot = new Accessibility.Read(lane.screenW, lane.screenH);
        }
        Accessibility.Read read = Accessibility.ahead(lane, snapshot,
                () -> askedAt == request && lane.stirs() == stirs && !lane.closed && !lane.dark);
        Walk walk = read == null ? null : encode(read, stirs, aheadAt, true);
        synchronized (this) {
            if (held != was || askedAt != request || lane.stirs() != stirs || lane.closed || lane.dark) {
                return;
            }
            if (walk == null) {
                was.steady = false;
                return;
            }
            if (!trusted || walk.sameTree(was)) {
                publish(lane, was, walk, false);
                return;
            }
            was.steady = false;
        }
        if (silently(lane, was, walk)) {
            synchronized (this) {
                if (lane.stirs() == stirs && !lane.closed && !lane.dark) {
                    distrusted = distrust(was, walk);
                    if (held == was && askedAt == request) {
                        publish(lane, was, walk, false);
                    }
                }
            }
        }
    }

    private void publish(Lane lane, Walk was, Walk walk, boolean trusted) throws Exception {
        if (!walk.sameTree(was)) {
            if (trusted && silently(lane, was, walk)) {
                distrusted = distrust(was, walk);
            }
            generation = GENERATIONS.incrementAndGet();
        }
        unchanged = 0;
        held = walk;
    }

    synchronized JSONObject read(Lane lane, JSONObject q) throws Exception {
        readAhead(lane);
        long have = q.optLong("have", -1);
        boolean audit = q.optBoolean("audit");
        boolean sample = false;
        if (held != null && (have == generation || !audit) && holds(lane, held)) {
            sample = unchanged >= SAMPLE_EVERY - 1
                    || System.nanoTime() - held.at > (q.optBoolean("fresh") ? FRESH_NS : WALK_HOLDS_NS);
            if (!sample) {
                unchanged++;
                if (have != generation) {
                    JSONObject r = Json.put(new JSONObject(), "gen", generation);
                    whole(r, held);
                    return r;
                }
                JSONObject r = Json.put(Json.put(new JSONObject(), "gen", generation), "same", true);
                if (audit) {
                    long before = lane.stirs();
                    JSONObject fresh = Accessibility.tree(
                            ServiceManager.getDisplayManager().getDisplayInfo(Hidden.displayId())).tree;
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
        if (distrusted != null) {
            r.put("distrusted", distrusted);
            distrusted = null;
        }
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
        long stirs = lane.stirs();
        long at = System.nanoTime();
        boolean quiet = at - lane.stirredAt() >= QUIET_NS;
        return encode(Accessibility.tree(di), stirs, at, quiet);
    }

    private static Walk encode(Accessibility.Read read, long stirs, long startedAt, boolean quiet) throws Exception {
        Walk w = new Walk();
        w.stirs = stirs;
        w.at = startedAt;
        w.tree = read.tree;
        JSONArray windows = w.tree.getJSONArray("windows");
        JSONArray nodes = w.tree.getJSONArray("nodes");
        w.head = windows.toString() + w.tree.optInt("bar");
        w.bodies = new String[nodes.length()];
        w.parents = new int[nodes.length()];
        w.nodes = new JSONObject[nodes.length()];
        // The key names of one node, reused for the next: a body is the node's fields without its parent, which
        // travels in the `p` array, and copying them costs an array of names per node otherwise.
        String[] names = new String[0];
        for (int i = 0; i < nodes.length(); i++) {
            JSONObject n = nodes.getJSONObject(i);
            w.parents[i] = n.getInt("p");
            int width = n.length() - 1;
            if (names.length != width) {
                names = new String[width];
            }
            int at = 0;
            for (java.util.Iterator<String> keys = n.keys(); keys.hasNext(); ) {
                String k = keys.next();
                if (!"p".equals(k)) {
                    names[at++] = k;
                }
            }
            JSONObject body = new JSONObject(n, names);
            w.nodes[i] = body;
            w.bodies[i] = body.toString();
        }
        for (int i = 0; i < windows.length(); i++) {
            String p = windows.getJSONObject(i).optString("package", null);
            if (p != null) {
                w.packages.add(p);
            }
        }
        w.steady = quiet && nodes.length() > windows.length() && !read.unannounced();
        return w;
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
