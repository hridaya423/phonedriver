package dev.phonedriver.agent;

import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Map;

/**
 * Reads, inside a debuggable app's own process, which line of the app's code made each Compose semantics node on a
 * view (decision D497). It only reads: no field is set, no method with an effect is called. Compose's classes are
 * reached by reflection, because the app brings its own copy.
 */
public final class ComposeSight {
    private static final int MAX_DEPTH = 400;
    private static final int MAX_CHAIN = 40;

    private final Object view;
    private final List<String> mine;
    private final Map<String, Parsed> parsed = new HashMap<>();
    private final Map<Class<?>, Map<String, Method>> methods = new HashMap<>();
    private final IdentityHashMap<Object, Rec> nodes = new IdentityHashMap<>();
    private int groups;

    private ComposeSight(Object view, String mine) {
        this.view = view;
        this.mine = new ArrayList<>();
        if (mine != null) {
            for (String h : mine.split(",")) {
                if (!h.isEmpty()) {
                    this.mine.add(h);
                }
            }
        }
    }

    /** One JSON object: `{"nodes":[...],"groups":N}` or `{"error":"..."}`. */
    public static String read(Object view, String packageHashes) {
        try {
            return new ComposeSight(view, packageHashes).run();
        } catch (Throwable t) {
            return "{\"error\":" + quote(t.getClass().getName() + ": " + t.getMessage()) + "}";
        }
    }

    private static final class Parsed {
        boolean call;
        String name;
        String file;
        String hash;
        int[] lines = new int[0];
        int repeat = -1;
    }

    private static final class Rec {
        Rec parent;
        Parsed info;
        int calls;
        String file;
        String hash;
        int line = -1;
        String name;
    }

    private String run() throws Exception {
        Object owner = call(view, "getSemanticsOwner");
        Object root = call(owner, "getRootSemanticsNode");
        for (Object table : tables()) {
            Iterable<?> top = (Iterable<?>) call(table, "getCompositionGroups");
            for (Object g : top) {
                walk(g, null, 0, 0);
            }
        }
        int[] at = new int[2];
        view.getClass().getMethod("getLocationOnScreen", int[].class).invoke(view, (Object) at);
        StringBuilder out = new StringBuilder("{\"nodes\":[");
        boolean[] first = {true};
        emit(root, at, out, first);
        return out.append("],\"groups\":").append(groups).append('}').toString();
    }

    private List<Object> tables() throws Exception {
        List<Object> out = new ArrayList<>();
        int id = ((android.view.View) view)
                .getResources()
                .getIdentifier("wrapped_composition_tag", "id", ((android.view.View) view).getContext().getPackageName());
        Object wrapped = ((android.view.View) view).getTag(id);
        if (wrapped == null) {
            throw new IllegalStateException("the view has no composition");
        }
        Object original = field(wrapped, "original");
        addTable(out, original);
        Object parent = original == null ? null : field(original, "parent");
        for (int i = 0; parent != null && i < 8; i++) {
            if (parent.getClass().getName().equals("androidx.compose.runtime.Recomposer")) {
                Object known = field(parent, "knownCompositions");
                if (known instanceof Iterable) {
                    for (Object c : (Iterable<?>) known) {
                        addTable(out, c);
                    }
                }
                break;
            }
            Object up = field(parent, "parentContext");
            if (up == null) {
                up = field(parent, "parent");
            }
            if (up == null) {
                up = field(parent, "this$0");
            }
            parent = up;
        }
        return out;
    }

    private void addTable(List<Object> out, Object composition) throws Exception {
        if (composition == null) {
            return;
        }
        Object table = field(composition, "slotTable");
        if (table != null) {
            for (Object seen : out) {
                if (seen == table) {
                    return;
                }
            }
            out.add(table);
        }
    }

    private boolean walk(Object group, Rec parent, int callIndex, int depth) throws Exception {
        if (depth > MAX_DEPTH) {
            return false;
        }
        groups++;
        String info = (String) call(group, "getSourceInfo");
        Rec rec = new Rec();
        rec.parent = parent;
        if (info != null) {
            rec.info = parse(info);
            rec.name = rec.info.name;
        }
        if (parent != null && parent.info != null) {
            Parsed p = parent.info;
            int[] lines = p.lines;
            int at = callIndex;
            if (at >= lines.length && p.repeat >= 0 && p.repeat < lines.length) {
                at = (callIndex - p.repeat) % (lines.length - p.repeat) + p.repeat;
            }
            if (at < lines.length) {
                rec.line = lines[at];
                Rec holder = parent;
                while (holder != null && (holder.info == null || holder.info.file == null)) {
                    holder = holder.parent;
                }
                if (holder != null) {
                    rec.file = holder.info.file;
                    rec.hash = holder.info.hash;
                }
            }
        }
        Object node = call(group, "getNode");
        if (node != null) {
            nodes.put(node, rec);
        }
        for (Object c : (Iterable<?>) call(group, "getCompositionGroups")) {
            if (walk(c, rec, rec.calls, depth + 1)) {
                rec.calls++;
            }
        }
        return info != null && info.startsWith("C");
    }

    private Parsed parse(String s) {
        Parsed cached = parsed.get(s);
        if (cached != null) {
            return cached;
        }
        Parsed p = new Parsed();
        try {
            int i = 0;
            if (s.startsWith("C")) {
                p.call = true;
                i = s.startsWith("CC") ? 2 : 1;
                if (i < s.length() && s.charAt(i) == '(') {
                    int depth = 0;
                    int j = i;
                    for (; j < s.length(); j++) {
                        char c = s.charAt(j);
                        if (c == '(') {
                            depth++;
                        } else if (c == ')' && --depth == 0) {
                            break;
                        }
                    }
                    p.name = s.substring(i + 1, j);
                    i = j + 1;
                }
            }
            while (i + 1 < s.length() && Character.isLetter(s.charAt(i)) && s.charAt(i + 1) == '(') {
                int depth = 0;
                int j = i + 1;
                for (; j < s.length(); j++) {
                    char c = s.charAt(j);
                    if (c == '(') {
                        depth++;
                    } else if (c == ')' && --depth == 0) {
                        break;
                    }
                }
                i = j + 1;
            }
            int colon = s.indexOf(':', i);
            if (colon < 0) {
                colon = s.length();
            }
            String locations = s.substring(i, colon);
            List<Integer> lines = new ArrayList<>();
            if (!locations.isEmpty()) {
                for (String loc : locations.split(",")) {
                    boolean rep = loc.startsWith("*");
                    if (rep) {
                        loc = loc.substring(1);
                        if (p.repeat < 0) {
                            p.repeat = lines.size();
                        }
                    }
                    int at = loc.indexOf('@');
                    lines.add(at > 0 ? Integer.parseInt(loc.substring(0, at)) + 1 : -1);
                }
            }
            p.lines = new int[lines.size()];
            for (int k = 0; k < p.lines.length; k++) {
                p.lines[k] = lines.get(k);
            }
            if (colon < s.length()) {
                String rest = s.substring(colon + 1);
                int hash = rest.indexOf('#');
                p.file = hash < 0 ? rest : rest.substring(0, hash);
                p.hash = hash < 0 ? null : rest.substring(hash + 1);
                if (p.file.isEmpty()) {
                    p.file = null;
                }
            }
        } catch (RuntimeException e) {
            p = new Parsed();
        }
        parsed.put(s, p);
        return p;
    }

    private void emit(Object semantics, int[] at, StringBuilder out, boolean[] first) throws Exception {
        Object bounds = call(semantics, "getBoundsInRoot");
        float l = (Float) call(bounds, "getLeft");
        float t = (Float) call(bounds, "getTop");
        float r = (Float) call(bounds, "getRight");
        float b = (Float) call(bounds, "getBottom");
        String tag = null;
        Object config = call(semantics, "getConfig");
        for (Object entry : (Iterable<?>) config) {
            Map.Entry<?, ?> e = (Map.Entry<?, ?>) entry;
            if ("TestTag".equals(String.valueOf(call(e.getKey(), "getName")))) {
                tag = String.valueOf(e.getValue());
            }
        }
        Rec rec = nodes.get(call(semantics, "getLayoutInfo"));
        String place = null;
        String callee = null;
        int hops = 0;
        for (Rec r2 = rec; r2 != null && hops < MAX_CHAIN; r2 = r2.parent, hops++) {
            if (r2.line < 0 || r2.file == null) {
                continue;
            }
            if (mine.isEmpty() || mine.contains(r2.hash)) {
                place = r2.file + ":" + r2.line;
                callee = r2.name;
                break;
            }
        }
        if (!first[0]) {
            out.append(',');
        }
        first[0] = false;
        out.append("{\"b\":[")
                .append(Math.round(l + at[0]))
                .append(',')
                .append(Math.round(t + at[1]))
                .append(',')
                .append(Math.round(r + at[0]))
                .append(',')
                .append(Math.round(b + at[1]))
                .append(']');
        if (tag != null) {
            out.append(",\"tag\":").append(quote(tag));
        }
        if (place != null) {
            out.append(",\"at\":").append(quote(place));
            if (callee != null) {
                out.append(",\"fn\":").append(quote(callee));
            }
        }
        out.append('}');
        for (Object child : (Iterable<?>) call(semantics, "getChildren")) {
            emit(child, at, out, first);
        }
    }

    private Object call(Object target, String name) throws Exception {
        Class<?> c = target.getClass();
        Map<String, Method> byName = methods.get(c);
        if (byName == null) {
            byName = new HashMap<>();
            methods.put(c, byName);
        }
        Method m = byName.get(name);
        if (m == null) {
            m = find(c, name);
            m.setAccessible(true);
            byName.put(name, m);
        }
        return m.invoke(target);
    }

    private static Method find(Class<?> c, String name) throws NoSuchMethodException {
        for (Class<?> k = c; k != null; k = k.getSuperclass()) {
            for (Method m : k.getDeclaredMethods()) {
                if (m.getName().equals(name) && m.getParameterTypes().length == 0) {
                    return m;
                }
            }
            for (Class<?> i : k.getInterfaces()) {
                try {
                    return find(i, name);
                } catch (NoSuchMethodException e) {
                    // the next interface
                }
            }
        }
        throw new NoSuchMethodException(c.getName() + "." + name);
    }

    private static Object field(Object target, String name) throws Exception {
        for (Class<?> k = target.getClass(); k != null; k = k.getSuperclass()) {
            for (Field f : k.getDeclaredFields()) {
                if (f.getName().equals(name)) {
                    f.setAccessible(true);
                    return f.get(target);
                }
            }
        }
        return null;
    }

    private static String quote(String s) {
        StringBuilder b = new StringBuilder("\"");
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c == '"' || c == '\\') {
                b.append('\\').append(c);
            } else if (c < 0x20) {
                b.append(String.format("\\u%04x", (int) c));
            } else {
                b.append(c);
            }
        }
        return b.append('"').toString();
    }
}
