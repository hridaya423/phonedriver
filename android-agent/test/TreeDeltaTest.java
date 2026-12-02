package dev.phonedriver.agent;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Random;

/** Run by `test.sh`: checks the patch planner on a desktop JVM and, with `--fixtures`, writes the cases the host's
 * tests apply. */
public final class TreeDeltaTest {
    private static int failures;

    private static void check(boolean ok, String what) {
        if (!ok) {
            failures++;
            System.out.println("FAIL " + what);
        }
    }

    private static String[] apply(String[] old, String[] now, List<int[]> plan) {
        List<String> out = new ArrayList<>();
        for (int[] s : plan) {
            if (s[0] < 0) {
                out.add(now[s[1]]);
            } else {
                for (int i = 0; i < s[1]; i++) {
                    out.add(old[s[0] + i]);
                }
            }
        }
        return out.toArray(new String[0]);
    }

    private static String node(int n) {
        return "{\"id\":\"n" + n + "\",\"text\":\"item " + n + " of the list\"}";
    }

    private static String[] mutate(Random r, String[] old) {
        List<String> now = new ArrayList<>(Arrays.asList(old));
        for (int k = r.nextInt(5); k >= 0; k--) {
            int kind = r.nextInt(6);
            int at = now.isEmpty() ? 0 : r.nextInt(now.size());
            if (kind == 0 || now.isEmpty()) {
                now.add(at, node(1000 + r.nextInt(1000)));
            } else if (kind == 1) {
                now.remove(at);
            } else if (kind == 2) {
                now.set(at, node(1000 + r.nextInt(1000)));
            } else if (kind == 3) {
                int len = 1 + r.nextInt(now.size() - at);
                List<String> block = new ArrayList<>(now.subList(at, at + len));
                now.subList(at, at + len).clear();
                now.addAll(r.nextInt(now.size() + 1), block);
            } else if (kind == 4) {
                now.add(at, now.get(r.nextInt(now.size())));
            } else {
                java.util.Collections.reverse(now);
            }
        }
        return now.toArray(new String[0]);
    }

    private static String wire(String[] now, List<int[]> plan) {
        StringBuilder s = new StringBuilder("[");
        for (int[] seg : plan) {
            if (s.length() > 1) {
                s.append(',');
            }
            if (seg[0] < 0) {
                s.append(now[seg[1]]);
            } else {
                s.append('[').append(seg[0]).append(',').append(seg[1]).append(']');
            }
        }
        return s.append(']').toString();
    }

    private static String array(String[] a) {
        return "[" + String.join(",", a) + "]";
    }

    public static void main(String[] args) {
        String[] ten = new String[10];
        for (int i = 0; i < ten.length; i++) {
            ten[i] = node(i);
        }
        String[] changed = ten.clone();
        changed[4] = node(99);
        List<int[]> plan = TreeDelta.plan(ten, changed);
        check(plan != null && plan.size() == 3, "one changed node is two runs and one node, got " + (plan == null ? "none" : "" + plan.size()));
        check(plan != null && Arrays.equals(apply(ten, changed, plan), changed), "one changed node rebuilds");
        check(TreeDelta.plan(ten, new String[] {node(50), node(51)}) == null, "nothing in common: no patch");
        check(TreeDelta.plan(new String[0], ten) == null, "nothing held: no patch");
        List<int[]> same = TreeDelta.plan(ten, ten);
        check(same != null && same.size() == 1 && same.get(0)[1] == 10, "an unchanged list is one run");

        Random r = new Random(7);
        List<String> cases = new ArrayList<>();
        int patched = 0;
        for (int round = 0; round < 4000; round++) {
            String[] old = new String[r.nextInt(30)];
            for (int i = 0; i < old.length; i++) {
                old[i] = node(r.nextInt(20));
            }
            String[] now = mutate(r, old);
            List<int[]> p = TreeDelta.plan(old, now);
            if (p == null) {
                continue;
            }
            patched++;
            check(Arrays.equals(apply(old, now, p), now), "round " + round + " rebuilds");
            check(wire(now, p).length() < array(now).length(), "round " + round + " is smaller than the whole tree");
            if (cases.size() < 24 && p.size() > 1) {
                cases.add("{\"old\":" + array(old) + ",\"patch\":" + wire(now, p) + ",\"now\":" + array(now) + "}");
            }
        }
        check(patched > 2000, "most small edits are worth a patch, got " + patched);
        if (args.length > 1 && args[0].equals("--fixtures")) {
            try {
                java.nio.file.Files.write(java.nio.file.Paths.get(args[1]), cases);
            } catch (java.io.IOException e) {
                throw new RuntimeException(e);
            }
        }
        System.out.println(failures == 0 ? "ok: " + patched + " patches rebuilt" : failures + " failures");
        System.exit(failures == 0 ? 0 : 1);
    }
}
