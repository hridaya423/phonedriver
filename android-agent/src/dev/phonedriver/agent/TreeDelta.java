package dev.phonedriver.agent;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

final class TreeDelta {
    private static final int RUN_COST = 12;

    /**
     * Segments in order: {@code {start, count}} copies that run of {@code old}, {@code {-1, i}} sends {@code now[i]}.
     * Null when sending the segments would not be shorter than sending {@code now}.
     */
    static List<int[]> plan(String[] old, String[] now) {
        Map<String, Integer> first = new HashMap<>();
        for (int i = old.length - 1; i >= 0; i--) {
            first.put(old[i], i);
        }
        List<int[]> plan = new ArrayList<>();
        long sent = 0;
        long whole = 0;
        for (String body : now) {
            whole += body.length();
        }
        int expected = 0;
        int i = 0;
        while (i < now.length) {
            Integer from = expected < old.length && old[expected].equals(now[i]) ? Integer.valueOf(expected) : first.get(now[i]);
            if (from == null) {
                plan.add(new int[] {-1, i});
                sent += now[i].length();
                expected++;
                i++;
                continue;
            }
            int n = 1;
            while (i + n < now.length && from + n < old.length && old[from + n].equals(now[i + n])) {
                n++;
            }
            plan.add(new int[] {from, n});
            sent += RUN_COST;
            expected = from + n;
            i += n;
        }
        return sent < whole ? plan : null;
    }

    private TreeDelta() {}
}
