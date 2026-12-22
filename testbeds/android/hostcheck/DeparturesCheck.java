package dev.phonedriver.testbed;

import java.util.ArrayList;
import java.util.List;

/**
 * The board's final signal, held to the board it publishes: a rival whose repaint has not run must keep `dep_final`
 * from naming an order the drawn text contradicts, on a match as well as on a no-match board, and a fresh board must
 * open on the plan's own clock whatever uptime the device has.
 *
 * Every board is built from one production `Plan` per seed and read only through the production `fareFor`, `seatsFor`,
 * `settled`, `candidate` and `ranked`, so no arithmetic is transcribed here. `readable` rebuilds the answer a person
 * ranks from the strings those writes drew, which is what the gate has to agree with. Six boards per seed: one where
 * every row repainted at the mark its text ends on, three where the sold-out rival's or the shifting rival's repaint is
 * missing, one where the sold-out rival never painted, and one where every row was last written at its bind mark.
 * `settled(winner)` is the winner-only test `qualified` publishes on: it is true on every stale board the gate now
 * refuses, and that is the gap this check closes. The frame rule is checked on its own, because the board can reach
 * its final state on a frame the duplicate window is there to drop.
 */
final class DeparturesCheck {
    private static final int FROM = 0;
    private static final int TO = 13;
    private static final long UPTIME = 3_456_000_000L;
    private static final String[] SCENARIOS =
            {"final", "old_stale", "move_stale", "both_stale", "unpainted", "bind_only"};

    private static final List<String> fails = new ArrayList<>();
    private static int published;
    private static int refused;
    private static int winnerOnly;
    private static int misread;

    private DeparturesCheck() {}

    public static void main(String[] args) throws Exception {
        long device = Departures.now();
        for (int seed = FROM; seed <= TO; seed++) {
            boards(new Departures.Plan(seed));
        }
        clock(device, Math.max(device, UPTIME));
        frames();
        System.out.println("seeds " + FROM + " to " + TO + ", " + SCENARIOS.length + " boards each: "
                + (TO - FROM + 1) * SCENARIOS.length);
        System.out.println("published: " + published + " of the " + (TO - FROM + 1) + " ordinary boards plus "
                + (published - (TO - FROM + 1)) + " no-match boards; refused: " + refused
                + "; of those, the winner-only test passed: " + winnerOnly
                + "; boards whose drawn text names a different row: " + misread);
        System.out.println("failures: " + fails.size());
        for (int i = 0; i < Math.min(20, fails.size()); i++) {
            System.out.println("  " + fails.get(i));
        }
        System.exit(fails.isEmpty() ? 0 : 1);
    }

    /**
     * The six boards of one seed, each judged by what it drew: a board may be published only when the row a person
     * ranks off the drawn strings is the plan's answer, and the ordinary board must still be published.
     */
    private static void boards(Departures.Plan plan) {
        String answer = plan.finalKey == null ? "-" : plan.finalKey;
        String settles = key(Departures.answer(plan, plan.settleAt));
        check(answer.equals(settles),
                "seed " + plan.seed + ": the plan's answer at settle is " + settles + ", finalKey is " + answer);
        int winner = index(plan, plan.finalKey);
        for (String scenario : SCENARIOS) {
            long[] written = written(plan, scenario);
            boolean ranked = Departures.ranked(plan, plan.settleAt, written);
            String reads = readable(plan, written);
            boolean right = reads.equals(answer);
            boolean winnerReady = winner >= 0
                    && Departures.settled(plan.rows.get(winner), written[winner], plan.settleAt);
            String tag = "seed " + plan.seed + " " + scenario;
            check(!ranked || right,
                    tag + ": published while the drawn board reads " + reads + " and the plan says " + answer);
            if (!right) {
                misread++;
            }
            if ("final".equals(scenario)) {
                published++;
                check(ranked, tag + ": the ordinary board does not publish");
                continue;
            }
            if ("unpainted".equals(scenario)) {
                check(!ranked, tag + ": published while a rival has never drawn a price");
            }
            if (plan.finalKey != null) {
                check(!ranked, tag + ": published while a rival is not showing the text it ends on");
                if (winnerReady) {
                    winnerOnly++;
                }
            }
            if (ranked) {
                published++;
            } else {
                refused++;
            }
        }
    }

    /**
     * The plan's clock at this machine's uptime. A fresh board opens at its own rel 0 with every row still checking,
     * its clock follows real elapsed time, and the same production functions handed the device reading are already at
     * their final answer at launch, which is why every decision site takes `plan.relative()`.
     */
    private static void clock(long device, long uptime) throws Exception {
        int opened = 0;
        int collapsed = 0;
        for (int seed = FROM; seed <= TO; seed++) {
            Departures.Plan plan = new Departures.Plan(seed);
            long rel = plan.relative();
            check(rel >= 0 && rel < 1000,
                    "seed " + seed + ": a board opens at rel " + rel + " with the device at " + device);
            check(placeholders(plan, rel) == plan.rows.size(), "seed " + seed + ": " + placeholders(plan, rel)
                    + " of " + plan.rows.size() + " rows are still checking at rel " + rel);
            check("-".equals(key(Departures.answer(plan, rel))),
                    "seed " + seed + ": " + key(Departures.answer(plan, rel)) + " qualifies at rel " + rel);
            opened++;
            String atDevice = key(Departures.answer(plan, uptime));
            check(atDevice.equals(plan.finalKey == null ? "-" : plan.finalKey), "seed " + seed
                    + ": the same functions at device time " + uptime + " say " + atDevice
                    + ", the plan says " + plan.finalKey);
            check(placeholders(plan, uptime) == 0,
                    "seed " + seed + ": a row is still checking at device time " + uptime);
            collapsed++;
        }
        Departures.Plan plan = new Departures.Plan(FROM);
        long before = plan.relative();
        Thread.sleep(500);
        long after = plan.relative();
        check(before < 100, "the plan's clock starts at " + before);
        check(after - before >= 250, "the plan's clock advanced " + (after - before) + " ms in 500 ms");
        for (Departures.Service s : plan.rows) {
            check((Departures.fareFor(s, after, plan.locale) == null) == (after < s.bindMs),
                    "row " + s.key + ": " + (after < s.bindMs ? "bound" : "still checking") + " at rel " + after);
        }
        System.out.println("clock: device " + device + " ms, boards open at rel 0: " + opened
                + ", boards already final at device time " + uptime + ": " + collapsed
                + ", real time moved the plan " + (after - before) + " ms over 500 ms");
    }

    /**
     * The frame rule the final answer depends on. An identical frame inside the 100 ms window is dropped, except the
     * one that carries the final answer: a screen can stop drawing right after it, so dropping that frame loses the
     * signal instead of deduplicating it.
     */
    private static void frames() {
        check(Departures.publish(false, true, 40), "the final frame 40 ms after the last one is dropped");
        check(Departures.publish(false, true, 0), "the final frame at the same millisecond is dropped as a duplicate");
        check(Departures.publish(true, false, 0), "a changed frame is dropped");
        check(!Departures.publish(false, false, 40), "an identical frame inside the window is published");
        check(Departures.publish(false, false, 100), "an identical frame at the window's edge is still dropped");
    }

    /**
     * The write times one board is built from: the mark each row's text ends on, or one rival's last repaint held back
     * so its old fare or old seat count is what the board shows.
     */
    private static long[] written(Departures.Plan plan, String scenario) {
        long[] at = new long[plan.rows.size()];
        for (int i = 0; i < plan.rows.size(); i++) {
            Departures.Service s = plan.rows.get(i);
            boolean soldOut = s.seatsAt > 0;
            boolean shifted = s.eachAt > 0;
            switch (scenario) {
                case "old_stale":
                    at[i] = soldOut ? s.bindMs : s.settleMs;
                    break;
                case "move_stale":
                    at[i] = shifted ? s.bindMs : s.settleMs;
                    break;
                case "both_stale":
                    at[i] = soldOut || shifted ? s.bindMs : s.settleMs;
                    break;
                case "bind_only":
                    at[i] = s.bindMs;
                    break;
                case "unpainted":
                    at[i] = soldOut ? -1 : s.settleMs;
                    break;
                default:
                    at[i] = s.settleMs;
                    break;
            }
        }
        return at;
    }

    /** The row a person ranks first from the strings the board drew, or "-" when nothing reads as qualifying. */
    private static String readable(Departures.Plan plan, long[] written) {
        String best = "-";
        int cheapest = 0;
        for (int i = 0; i < plan.rows.size(); i++) {
            Departures.Service s = plan.rows.get(i);
            String fare = Departures.fareFor(s, written[i], plan.locale);
            String seats = Departures.seatsFor(s, written[i]);
            if (fare == null || seats == null || fare.endsWith(" for 2")) {
                continue;
            }
            if (!seats.startsWith("Leeds · ") || left(seats) < 2 || s.minutes() < Departures.NINE) {
                continue;
            }
            int each = cents(fare);
            if ("-".equals(best) || each < cheapest) {
                best = s.key;
                cheapest = each;
            }
        }
        return best;
    }

    private static int placeholders(Departures.Plan plan, long rel) {
        int up = 0;
        for (Departures.Service s : plan.rows) {
            if (Departures.fareFor(s, rel, plan.locale) == null) {
                up++;
            }
        }
        return up;
    }

    private static int index(Departures.Plan plan, String key) {
        for (int i = 0; key != null && i < plan.rows.size(); i++) {
            if (plan.rows.get(i).key.equals(key)) {
                return i;
            }
        }
        return -1;
    }

    private static int cents(String fare) {
        StringBuilder body = new StringBuilder();
        for (int i = 0; i < fare.length(); i++) {
            char c = fare.charAt(i);
            if (Character.isDigit(c)) {
                body.append(c);
            } else if (c == '.' || c == ',') {
                body.append('.');
            }
        }
        return Math.round(Float.parseFloat(body.toString()) * 100);
    }

    private static int left(String seats) {
        StringBuilder digits = new StringBuilder();
        for (int i = seats.indexOf('·'); i >= 0 && i < seats.length(); i++) {
            char c = seats.charAt(i);
            if (Character.isDigit(c)) {
                digits.append(c);
            } else if (digits.length() > 0) {
                break;
            }
        }
        return Integer.parseInt(digits.toString());
    }

    private static String key(Departures.Service s) {
        return s == null ? "-" : s.key;
    }

    private static void check(boolean ok, String failure) {
        if (!ok) {
            fails.add(failure);
        }
    }
}
