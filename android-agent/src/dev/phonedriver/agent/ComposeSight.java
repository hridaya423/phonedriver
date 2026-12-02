package dev.phonedriver.agent;

import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Map;

/**
 * Reads, inside a debuggable app's own process, the tree of Compose groups that made each semantics node on a view
 * (decision D497): each group's key, and which semantics node is made by which group. It only reads: no field is set,
 * no method with an effect is called. Compose's classes are reached by reflection, because the app brings its own
 * copy, and the line behind a key is worked out on the machine that reads the app's dex files.
 */
public final class ComposeSight {
    private static final int MAX_DEPTH = 400;

    private final Object view;
    private final Map<Class<?>, Map<String, Method>> methods = new HashMap<>();

    private ComposeSight(Object view) {
        this.view = view;
    }

    /** One JSON object: `{"groups":[[depth,key,0|1],...],"nodes":[{"b":[l,t,r,b],"g":index}]}` or `{"error":"..."}`. */
    public static String read(Object view) {
        try {
            return new ComposeSight(view).run();
        } catch (Throwable t) {
            return "{\"error\":" + quote(t.getClass().getName() + ": " + t.getMessage()) + "}";
        }
    }

    private static final class Group {
        Object key;
        Object layout;
        boolean wanted;
        int index = -1;
        final List<Group> kids = new ArrayList<>();
    }

    private String run() throws Exception {
        Object owner = call(view, "getSemanticsOwner");
        Object root = call(owner, "getRootSemanticsNode");
        IdentityHashMap<Object, Boolean> wanted = new IdentityHashMap<>();
        collect(root, wanted);
        List<Group> tops = new ArrayList<>();
        for (Object table : tables()) {
            for (Object g : (Iterable<?>) call(table, "getCompositionGroups")) {
                tops.add(walk(g, 0, wanted));
            }
        }
        IdentityHashMap<Object, Integer> placed = new IdentityHashMap<>();
        StringBuilder groups = new StringBuilder("[");
        int[] count = {0};
        for (Group top : tops) {
            if (top.wanted) {
                emit(top, 0, groups, placed, count);
            }
        }
        int[] at = new int[2];
        view.getClass().getMethod("getLocationOnScreen", int[].class).invoke(view, (Object) at);
        StringBuilder nodes = new StringBuilder("[");
        boolean[] first = {true};
        node(root, at, nodes, first, placed);
        return "{\"groups\":" + groups.append(']') + ",\"nodes\":" + nodes.append(']') + "}";
    }

    private void collect(Object semantics, IdentityHashMap<Object, Boolean> out) throws Exception {
        Object layout = call(semantics, "getLayoutInfo");
        if (layout != null) {
            out.put(layout, Boolean.TRUE);
        }
        for (Object child : (Iterable<?>) call(semantics, "getChildren")) {
            collect(child, out);
        }
    }

    private Group walk(Object group, int depth, IdentityHashMap<Object, Boolean> wanted) throws Exception {
        Group g = new Group();
        g.key = call(group, "getKey");
        Object node = call(group, "getNode");
        if (node != null && wanted.containsKey(node)) {
            g.wanted = true;
            g.layout = node;
        }
        if (depth < MAX_DEPTH) {
            for (Object c : (Iterable<?>) call(group, "getCompositionGroups")) {
                Group kid = walk(c, depth + 1, wanted);
                g.kids.add(kid);
                if (kid.wanted) {
                    g.wanted = true;
                }
            }
        }
        return g;
    }

    private void emit(Group g, int depth, StringBuilder out, IdentityHashMap<Object, Integer> placed, int[] count) {
        g.index = count[0]++;
        if (g.layout != null) {
            placed.put(g.layout, g.index);
        }
        if (g.index > 0) {
            out.append(',');
        }
        out.append('[').append(depth).append(',');
        if (g.key instanceof Integer) {
            out.append(g.key);
        } else {
            out.append(quote(String.valueOf(g.key)));
        }
        out.append(',').append(g.wanted ? 1 : 0).append(']');
        for (Group kid : g.kids) {
            if (kid.wanted) {
                emit(kid, depth + 1, out, placed, count);
            } else {
                leaf(kid, depth + 1, out, count);
            }
        }
    }

    private void leaf(Group g, int depth, StringBuilder out, int[] count) {
        count[0]++;
        out.append(",[").append(depth).append(',');
        if (g.key instanceof Integer) {
            out.append(g.key);
        } else {
            out.append(quote(String.valueOf(g.key)));
        }
        out.append(",0]");
    }

    private void node(
            Object semantics, int[] at, StringBuilder out, boolean[] first, IdentityHashMap<Object, Integer> placed)
            throws Exception {
        Object bounds = call(semantics, "getBoundsInRoot");
        float l = (Float) call(bounds, "getLeft");
        float t = (Float) call(bounds, "getTop");
        float r = (Float) call(bounds, "getRight");
        float b = (Float) call(bounds, "getBottom");
        String tag = null;
        for (Object entry : (Iterable<?>) call(semantics, "getConfig")) {
            Map.Entry<?, ?> e = (Map.Entry<?, ?>) entry;
            if ("TestTag".equals(String.valueOf(call(e.getKey(), "getName")))) {
                tag = String.valueOf(e.getValue());
            }
        }
        Integer group = placed.get(call(semantics, "getLayoutInfo"));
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
        if (group != null) {
            out.append(",\"g\":").append(group);
        }
        out.append('}');
        for (Object child : (Iterable<?>) call(semantics, "getChildren")) {
            node(child, at, out, first, placed);
        }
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
