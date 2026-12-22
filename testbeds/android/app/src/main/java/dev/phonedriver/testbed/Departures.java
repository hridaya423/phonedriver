package dev.phonedriver.testbed;

import android.app.Activity;
import android.app.Dialog;
import android.content.Context;
import android.content.Intent;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.drawable.ColorDrawable;
import android.util.Log;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowManager;
import android.view.inputmethod.InputMethodManager;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.TextView;

import org.json.JSONArray;
import org.json.JSONObject;

import java.text.NumberFormat;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Currency;
import java.util.List;
import java.util.Locale;

/**
 * A seeded departures board whose answer changes after the screen is first readable: the app decides which row
 * qualifies, rebinds row views when the list reorders, and its own log is the only ground truth. Fixture events go to
 * the testbed tag, received input to a separate channel, so grading and a person's stray tap never mix.
 */
final class Departures {
    static final String INPUT_TAG = "PUTBH";
    static final int NINE = 540;

    private static final String RULE =
            "Cheapest seat per traveller, after 09:00 to Leeds, at least 2 seats left."
                    + " Saver fares are for two travellers and do not qualify.";
    private static final String[] OPERATORS = {
            "LNER", "CrossCountry", "Northern", "TransPennine", "Grand Central", "Hull Trains"};
    private static final String[] TIMES = {
            "09:12", "09:35", "10:05", "10:50", "11:20", "12:08", "13:41", "14:55"};
    private static final String[] BEFORE_NINE = {"08:05", "08:40"};
    private static final String[] ELSEWHERE = {"York", "Sheffield", "Harrogate"};
    private static final int WIN = 0;
    private static final int OLD = 1;
    private static final int MOVE = 2;
    private static final int SEAT = 3;
    private static final int SAVER = 4;
    private static final int TWIN = 5;
    private static final int EARLY = 6;
    private static final int AWAY = 7;

    private Departures() {}

    static long now() {
        return System.nanoTime() / 1_000_000L;
    }

    static void emit(JSONObject o) {
        Log.i(Events.TAG, o.toString());
    }

    static void received(JSONObject o) {
        Log.i(INPUT_TAG, o.toString());
    }

    /**
     * The one seed derivation this fixture and its iOS sibling share: splitmix64's mixing step over the wrapping
     * 64-bit product of (seed, salt), reduced by n, so both platforms pick the same value for the same (seed, salt, n)
     * and consecutive seeds land evenly across every modulus the board uses.
     */
    static int pick(int seed, int salt, int n) {
        long z = (long) seed * 0x9E3779B97F4A7C15L + (long) salt * 0xC2B2AE3D27D4EB4FL;
        z = (z ^ (z >>> 30)) * 0xBF58476D1CE4E5B9L;
        z = (z ^ (z >>> 27)) * 0x94D049BB133111EBL;
        z = z ^ (z >>> 31);
        return (int) Math.floorMod(z, (long) n);
    }

    static String money(int cents, Locale locale) {
        NumberFormat f = NumberFormat.getCurrencyInstance(locale);
        f.setCurrency(Currency.getInstance("EUR"));
        return f.format(cents / 100.0);
    }

    static int dp(Context c, float v) {
        return (int) (v * c.getResources().getDisplayMetrics().density);
    }

    private static boolean settled(Service s, long rel) {
        return rel >= s.settleMs;
    }

    /**
     * A row may be called settled only when its own text has caught up: the schedule's mark has passed and the text it
     * drew at `written` is still the text that mark asks for, so a repaint that has not run yet cannot be published as
     * a settled row.
     */
    static boolean settled(Service s, long written, long rel) {
        return settled(s, rel) && current(s, written, rel);
    }

    /**
     * Whether the text a row wrote at `written` is still the text its schedule asks for at `rel`. Only the three marks
     * a row's own text depends on can move it, and a mark of 0 is a value that never changes.
     */
    static boolean current(Service s, long written, long rel) {
        return written >= 0
                && !passed(s.bindMs, written, rel)
                && !passed(s.eachAt, written, rel)
                && !passed(s.seatsAt, written, rel);
    }

    private static boolean passed(long at, long from, long to) {
        return at > 0 && from < at && at <= to;
    }

    /**
     * Whether a row can ever be the board's answer. A row its own fixed text rules out — a saver fare, another
     * destination, a time before nine, or a seat count that never reaches two — is never ranked first, so only the
     * other rows' text can move the order a person reads.
     */
    static boolean candidate(Service s) {
        return !s.saver && "Leeds".equals(s.dest) && s.minutes() >= NINE
                && Math.max(s.startSeats, s.seats) >= 2;
    }

    /**
     * Whether the order a person reads is the plan's own: every row has drawn a fare at all, so none of them is still
     * showing `Checking fare`, and every row that can be ranked first has drawn the text it ends on. `written` holds
     * each row's last write by `plan.rows` index, -1 for a row that never painted.
     *
     * The winner's own readiness says nothing about this: a rival whose repaint is still in flight shows its old fare
     * or its old seat count, and stale text that is cheaper or better seated than the winner outranks it on screen
     * while the plan has already moved the rival out of the running. A row that has never painted is worse than stale,
     * because nothing on the screen rules it out and a person cannot tell whether it would have won.
     */
    static boolean ranked(Plan plan, long rel, long[] written) {
        for (int i = 0; i < plan.rows.size(); i++) {
            Service s = plan.rows.get(i);
            if (written[i] < 0) {
                return false;
            }
            if (candidate(s) && !settled(s, written[i], rel)) {
                return false;
            }
        }
        return true;
    }

    /**
     * Whether a drawn frame reaches the log. An identical frame inside the 100 ms window is dropped, except the frame
     * that carries the final answer: it can be the last frame a screen ever draws, so dropping it would lose the
     * signal rather than deduplicate it.
     */
    static boolean publish(boolean changed, boolean finalNow, long since) {
        return changed || finalNow || since >= 100;
    }

    static String why(long rel, Service s) {
        if (!settled(s, rel)) {
            return "pending";
        }
        if (s.saver) {
            return "saver";
        }
        if (s.seats(rel) < 2) {
            return "seats";
        }
        if (!"Leeds".equals(s.dest)) {
            return "destination";
        }
        return s.minutes() < NINE ? "before_nine" : null;
    }

    /** The fare a row shows at a plan-relative moment, or null while its placeholder is still up. */
    static String fareFor(Service s, long rel, Locale locale) {
        if (rel < s.bindMs) {
            return null;
        }
        return s.saver ? money(s.total(), locale) + " for 2" : money(s.each(rel), locale) + " each";
    }

    /** The destination and seats a row shows at a plan-relative moment, or null while it still checks. */
    static String seatsFor(Service s, long rel) {
        if (rel < s.bindMs) {
            return null;
        }
        int left = s.seats(rel);
        return s.dest + " · " + left + (left == 1 ? " seat left" : " seats left");
    }

    static Service answer(Plan plan, long rel) {
        Service best = null;
        for (Service s : plan.rows) {
            if (why(rel, s) != null) {
                continue;
            }
            if (best == null || s.each(rel) < best.each(rel)) {
                best = s;
            }
        }
        return best;
    }

    static int slotOf(int[] roles, int role) {
        for (int i = 0; i < roles.length; i++) {
            if (roles[i] == role) {
                return i;
            }
        }
        throw new IllegalStateException(String.valueOf(role));
    }

    static final class Service {
        final String key;
        final String operator;
        final String dest;
        final String time;
        final boolean saver;
        final int total;
        final int startEach;
        final int startSeats;
        int each;
        long eachAt;
        int seats;
        long seatsAt;
        long bindMs;
        long settleMs;

        Service(String key, String operator, String dest, String time, boolean saver, int total, int each, int seats) {
            this.key = key;
            this.operator = operator;
            this.dest = dest;
            this.time = time;
            this.saver = saver;
            this.total = total;
            this.startEach = each;
            this.each = each;
            this.startSeats = seats;
            this.seats = seats;
        }

        int minutes() {
            return Integer.parseInt(time.substring(0, 2)) * 60 + Integer.parseInt(time.substring(3));
        }

        int each(long rel) {
            return rel >= eachAt ? each : startEach;
        }

        int seats(long rel) {
            return rel >= seatsAt ? seats : startSeats;
        }

        int total() {
            return saver ? total : each * 2;
        }
    }

    static final class Plan {
        final int seed;
        final long t0 = now();
        final Locale locale;
        final int trap;
        final boolean noMatch;
        final long bindAt;
        final long reorderAt;
        final long selloutAt;
        final long shiftAt;
        final long sheetAt;
        final long clearAt;
        final long scrollBackAt;
        final long settleAt;
        final int winSlot;
        final List<Service> rows = new ArrayList<>();
        final Service old;
        final Service move;
        final String finalKey;

        Plan(int seed) {
            this.seed = seed;
            this.locale = Math.floorMod(seed, 2) == 0 ? Locale.GERMANY : Locale.US;
            this.trap = Math.floorMod(seed, 4);
            this.noMatch = Math.floorMod(seed, 7) == 6;
            this.bindAt = 260 + Math.floorMod(seed, 3) * 60L;
            this.reorderAt = 620 + Math.floorMod(seed, 2) * 80L;
            this.selloutAt = 820 + Math.floorMod(seed, 2) * 60L;
            this.shiftAt = 1000 + Math.floorMod(seed, 3) * 40L;
            this.sheetAt = 1150;
            this.clearAt = 1600;
            this.scrollBackAt = 1500;
            this.settleAt = 1900;

            int rot = pick(seed, 1, TIMES.length);
            this.winSlot = 3 + pick(seed, 2, 3);
            int[] roles = new int[8];
            Arrays.fill(roles, -1);
            roles[winSlot] = WIN;
            int[] rest = {OLD, MOVE, SEAT, SAVER, TWIN, EARLY, AWAY};
            for (int i = rest.length - 1; i > 0; i--) {
                int k = pick(seed, 10 + i, i + 1);
                int held = rest[i];
                rest[i] = rest[k];
                rest[k] = held;
            }
            for (int slot = 0, next = 0; slot < 8; slot++) {
                if (roles[slot] < 0) {
                    roles[slot] = rest[next++];
                }
            }
            int earlySlot = slotOf(roles, EARLY);
            int twinSlot = slotOf(roles, TWIN);
            int moveSlot = slotOf(roles, MOVE);
            String[] time = new String[8];
            String[] operator = new String[8];
            for (int slot = 0; slot < 8; slot++) {
                time[slot] = TIMES[(rot + slot) % TIMES.length];
                operator[slot] = OPERATORS[pick(seed, 20 + slot, OPERATORS.length)];
            }
            time[earlySlot] = BEFORE_NINE[pick(seed, 27, BEFORE_NINE.length)];
            time[twinSlot] = time[moveSlot];
            operator[twinSlot] = operator[moveSlot];

            int winnerEach = 1690 + 10 * pick(seed, 30, 24);
            int seatEach = winnerEach - 520 - 10 * pick(seed, 35, 4);
            int saverTotal = 2 * seatEach - 120 - 10 * pick(seed, 36, 3);
            Service oldRow = null;
            Service moveRow = null;
            for (int slot = 0; slot < 8; slot++) {
                String key = "s" + (slot + 1);
                String op = operator[slot];
                String at = time[slot];
                Service s;
                switch (roles[slot]) {
                    case WIN:
                        s = new Service(key, op, "Leeds", at, false, 0, winnerEach,
                                noMatch ? 1 : 3 + pick(seed, 31, 2));
                        break;
                    case OLD:
                        s = new Service(key, op, "Leeds", at, false, 0,
                                winnerEach - 130 - 10 * pick(seed, 32, 4), noMatch ? 1 : 3);
                        s.seats = 1;
                        s.seatsAt = selloutAt;
                        oldRow = s;
                        break;
                    case MOVE:
                        s = new Service(key, op, "Leeds", at, false, 0,
                                winnerEach - 60 - 10 * pick(seed, 33, 3), noMatch ? 1 : 3);
                        s.each = winnerEach + 140 + 10 * pick(seed, 34, 6);
                        s.eachAt = shiftAt;
                        moveRow = s;
                        break;
                    case SEAT:
                        s = new Service(key, op, "Leeds", at, false, 0, seatEach, 1);
                        break;
                    case SAVER:
                        s = new Service(key, op, "Leeds", at, true, saverTotal, saverTotal / 2, 6);
                        break;
                    case TWIN:
                        s = new Service(key, op, "Leeds", at, true, saverTotal + 400, (saverTotal + 400) / 2, 6);
                        break;
                    case EARLY:
                        s = new Service(key, op, "Leeds", at, false, 0,
                                winnerEach - 380 - 10 * pick(seed, 37, 3), 3);
                        break;
                    default:
                        s = new Service(key, op, ELSEWHERE[pick(seed, 28, ELSEWHERE.length)], at, false, 0,
                                winnerEach - 600 - 10 * pick(seed, 38, 3), 5);
                        break;
                }
                rows.add(s);
            }
            this.old = oldRow;
            this.move = moveRow;
            for (int i = 0; i < rows.size(); i++) {
                rows.get(i).bindMs = bindAt + i * 20L;
            }
            for (Service s : rows) {
                s.settleMs = Math.max(s.bindMs, Math.max(s.eachAt, s.seatsAt));
            }
            Service best = answer(this, settleAt);
            this.finalKey = best == null ? null : best.key;
        }

        /**
         * The board's own clock, the one every threshold in this plan is written on, measured from `t0`. Events keep
         * `now()`, because `t` on the wire is device milliseconds that outlive the plan and the scorer reads them
         * against `t0`; a decision that compares `now()` with `bindMs`, `settleMs` or a price mark is already true at
         * launch and skips the schedule the plan describes.
         */
        long relative() {
            return now() - t0;
        }

        long until(long at) {
            return Math.max(0, at - relative());
        }
    }

    static View screen(Activity a, Intent intent) {
        int seed = intent == null ? 1 : intent.getIntExtra("seed", 1);
        return new Ui(a, new Plan(seed)).root;
    }

    private static final class Ui {
        final Activity a;
        final Plan plan;
        final LinearLayout root;
        final List<Row> rows = new ArrayList<>();
        final List<Service> order = new ArrayList<>();
        final ScrollView list;
        final EditText search;
        final Button earlier;
        private Dialog sheet;
        private boolean sheetUp;
        private boolean keyboardUp;
        private String lastState;
        private long lastFrameAt;
        private boolean finalEmitted;

        Ui(Activity a, Plan plan) {
            this.a = a;
            this.plan = plan;
            this.root = new LinearLayout(a);
            root.setOrientation(LinearLayout.VERTICAL);

            TextView title = new TextView(a);
            title.setText("Departures");
            title.setTextSize(22);
            title.setPadding(dp(a, 12), dp(a, 6), dp(a, 12), 0);
            root.addView(title);

            TextView rule = new TextView(a);
            rule.setText(RULE);
            rule.setTextSize(12);
            rule.setPadding(dp(a, 12), 0, dp(a, 12), dp(a, 4));
            root.addView(rule);

            search = new EditText(a);
            search.setHint("Search stations");
            search.setTextSize(14);
            search.setSingleLine(true);
            root.addView(search, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

            ProgressBar spinner = new ProgressBar(a);
            spinner.setIndeterminate(true);
            spinner.setContentDescription("");
            spinner.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            LinearLayout spin = new LinearLayout(a);
            spin.setGravity(Gravity.CENTER);
            spin.addView(spinner, new LinearLayout.LayoutParams(dp(a, 22), dp(a, 22)));
            root.addView(spin, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, dp(a, 26)));

            Spot spot = new Spot(a);
            root.addView(spot, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, dp(a, 24)));

            list = new Listen(a, this);
            LinearLayout column = new LinearLayout(a);
            column.setOrientation(LinearLayout.VERTICAL);
            for (int i = 0; i < plan.rows.size(); i++) {
                Row r = new Row(this);
                rows.add(r);
                order.add(plan.rows.get(i));
                column.addView(r, new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
            }
            list.addView(column);
            root.addView(list, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));

            FrameLayout probe = new FrameLayout(a) {
                @Override
                public boolean dispatchTouchEvent(MotionEvent e) {
                    if (e.getActionMasked() == MotionEvent.ACTION_DOWN) {
                        down("earlier", "earlier", e);
                    }
                    return super.dispatchTouchEvent(e);
                }
            };
            probe.setClickable(true);
            earlier = new Button(a);
            earlier.setAllCaps(false);
            earlier.setText("Show earlier trains");
            earlier.setEnabled(false);
            probe.addView(earlier, new FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT, dp(a, 42), Gravity.CENTER));
            probe.setOnClickListener(v -> pick("earlier", earlier.isEnabled() ? "earlier" : "disabled"));
            root.addView(probe, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, dp(a, 50)));

            for (int i = 0; i < rows.size(); i++) {
                rows.get(i).bind(order.get(i));
            }
            a.getWindow().setSoftInputMode(plan.trap == 3
                    ? WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
                    : WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING);

            emit(planEvent());
            schedule();
        }

        String currentEligible(long rel) {
            Service best = answer(plan, rel);
            return best == null ? null : best.key;
        }

        Row rowOf(String key) {
            for (Row r : rows) {
                if (r.bound != null && r.bound.key.equals(key)) {
                    return r;
                }
            }
            return null;
        }

        int[] screenBox(View v) {
            int[] loc = new int[2];
            v.getLocationOnScreen(loc);
            return new int[] {loc[0], loc[1], loc[0] + v.getWidth(), loc[1] + v.getHeight()};
        }

        boolean covered(Row r) {
            if (!sheetUp) {
                return false;
            }
            if (sheet == null || sheet.getWindow() == null) {
                return true;
            }
            int height = sheet.getWindow().getDecorView().getHeight();
            if (height <= 0) {
                return true;
            }
            int[] here = new int[2];
            root.getLocationOnScreen(here);
            return screenBox(r)[3] > here[1] + root.getHeight() - height;
        }

        boolean shown(Row r) {
            int[] box = screenBox(r);
            int[] port = screenBox(list);
            return box[1] >= port[1] && box[3] <= port[3] && !covered(r);
        }

        /**
         * Each row's last write by `plan.rows` index, -1 for a view that never painted, so a placeholder can never be
         * read as a final value and a view rebound by the reorder reports the text it draws now.
         */
        long[] written() {
            long[] at = new long[plan.rows.size()];
            Arrays.fill(at, -1);
            for (Row r : rows) {
                if (r.bound != null) {
                    at[plan.rows.indexOf(r.bound)] = r.written;
                }
            }
            return at;
        }

        String qualified(long rel) {
            if (plan.finalKey == null) {
                return "none";
            }
            Row r = rowOf(plan.finalKey);
            if (r == null || !r.settledAt(rel)) {
                return "none";
            }
            return shown(r) ? plan.finalKey : "none";
        }

        void reveal() {
            Row r = plan.finalKey == null ? null : rowOf(plan.finalKey);
            if (r == null) {
                return;
            }
            int[] box = screenBox(r);
            int[] port = screenBox(list);
            if (box[1] >= port[1] && box[3] <= port[3]) {
                return;
            }
            int[] here = new int[2];
            list.getLocationOnScreen(here);
            list.scrollTo(0, Math.max(0, list.getScrollY() + box[1] - here[1] - dp(a, 6)));
            JSONObject o = Events.event("dep_scroll");
            Events.put(o, "to", "answer");
            Events.put(o, "t", now());
            emit(o);
        }

        JSONObject planEvent() {
            JSONObject o = Events.event("dep_plan");
            Events.put(o, "seed", plan.seed);
            Events.put(o, "t0", plan.t0);
            Events.put(o, "rule", RULE);
            Events.put(o, "locale", plan.locale.toString());
            Events.put(o, "trap", plan.trap);
            Events.put(o, "no_match", plan.noMatch);
            Events.put(o, "n", plan.rows.size());
            Events.put(o, "final", plan.finalKey == null ? JSONObject.NULL : plan.finalKey);
            JSONObject sched = new JSONObject();
            Events.put(sched, "bind", plan.bindAt);
            Events.put(sched, "reorder", plan.reorderAt);
            Events.put(sched, "sellout", plan.selloutAt);
            Events.put(sched, "shift", plan.shiftAt);
            Events.put(sched, "sheet", plan.trap == 2 ? plan.sheetAt : -1);
            Events.put(sched, "focus", plan.trap == 3 ? plan.sheetAt : -1);
            Events.put(sched, "clear", plan.trap == 2 || plan.trap == 3 ? plan.clearAt : -1);
            Events.put(sched, "scroll_back", plan.trap == 1 ? plan.scrollBackAt : -1);
            Events.put(sched, "settle", plan.settleAt);
            Events.put(o, "schedule", sched);
            JSONArray arr = new JSONArray();
            for (Service s : plan.rows) {
                JSONObject row = new JSONObject();
                Events.put(row, "key", s.key);
                Events.put(row, "operator", s.operator);
                Events.put(row, "dest", s.dest);
                Events.put(row, "time", s.time);
                Events.put(row, "saver", s.saver);
                Events.put(row, "seats", s.seats);
                Events.put(row, "each", s.each);
                Events.put(row, "total", s.total());
                String reason = why(plan.settleAt, s);
                Events.put(row, "why", reason == null ? JSONObject.NULL : reason);
                arr.put(row);
            }
            Events.put(o, "rows", arr);
            return o;
        }

        void schedule() {
            for (int i = 0; i < rows.size(); i++) {
                Row r = rows.get(i);
                r.postDelayed(r::refresh, plan.until(plan.bindAt + i * 20L));
            }
            list.postDelayed(() -> {
                Row r = rowOf(plan.old.key);
                if (r != null) {
                    r.refresh();
                }
                JSONObject o = Events.event("dep_sellout");
                Events.put(o, "key", plan.old.key);
                Events.put(o, "seats", plan.old.seats);
                Events.put(o, "t", now());
                emit(o);
            }, plan.until(plan.selloutAt));
            list.postDelayed(() -> {
                Row r = rowOf(plan.move.key);
                if (r != null) {
                    r.refresh();
                }
                JSONObject o = Events.event("dep_shift");
                Events.put(o, "key", plan.move.key);
                Events.put(o, "each", plan.move.each);
                Events.put(o, "t", now());
                emit(o);
            }, plan.until(plan.shiftAt));
            list.postDelayed(() -> {
                int with = plan.winSlot - 2;
                Service there = order.get(with);
                order.set(with, order.get(plan.winSlot));
                order.set(plan.winSlot, there);
                for (int i = 0; i < rows.size(); i++) {
                    rows.get(i).bind(order.get(i));
                }
                JSONObject o = Events.event("dep_reorder");
                Events.put(o, "at", plan.winSlot);
                Events.put(o, "with", with);
                Events.put(o, "t", now());
                emit(o);
            }, plan.until(plan.reorderAt));
            if (plan.trap == 1) {
                list.postDelayed(() -> {
                    View column = list.getChildAt(0);
                    list.scrollTo(0, column == null ? 0 : column.getHeight());
                    JSONObject o = Events.event("dep_scroll");
                    Events.put(o, "to", "bottom");
                    Events.put(o, "t", now());
                    emit(o);
                }, plan.until(plan.reorderAt));
                list.postDelayed(() -> {
                    list.scrollTo(0, 0);
                    JSONObject o = Events.event("dep_scroll");
                    Events.put(o, "to", "top");
                    Events.put(o, "t", now());
                    emit(o);
                }, plan.until(plan.scrollBackAt));
            }
            if (plan.trap == 2) {
                list.postDelayed(this::showSheet, plan.until(plan.sheetAt));
            }
            if (plan.trap == 3) {
                list.postDelayed(() -> {
                    search.requestFocus();
                    InputMethodManager imm = a.getSystemService(InputMethodManager.class);
                    if (imm != null) {
                        imm.showSoftInput(search, InputMethodManager.SHOW_IMPLICIT);
                    }
                    keyboardUp = true;
                    JSONObject o = Events.event("dep_ime");
                    Events.put(o, "state", "up");
                    Events.put(o, "t", now());
                    emit(o);
                }, plan.until(plan.sheetAt));
            }
            if (plan.trap == 2 || plan.trap == 3) {
                list.postDelayed(() -> {
                    if (sheetUp) {
                        hideSheet("clear");
                    }
                    if (keyboardUp) {
                        search.clearFocus();
                        InputMethodManager imm = a.getSystemService(InputMethodManager.class);
                        if (imm != null) {
                            imm.hideSoftInputFromWindow(search.getWindowToken(), 0);
                        }
                        keyboardUp = false;
                        JSONObject o = Events.event("dep_ime");
                        Events.put(o, "state", "down");
                        Events.put(o, "t", now());
                        emit(o);
                    }
                }, plan.until(plan.clearAt));
            }
            list.postDelayed(() -> {
                reveal();
                earlier.setEnabled(true);
                list.invalidate();
                JSONObject o = Events.event("dep_ready");
                Events.put(o, "t", now());
                emit(o);
            }, plan.until(plan.settleAt));
        }

        void showSheet() {
            sheet = new Dialog(a);
            sheet.requestWindowFeature(Window.FEATURE_NO_TITLE);
            LinearLayout content = new LinearLayout(a);
            content.setOrientation(LinearLayout.VERTICAL);
            content.setBackgroundColor(Color.rgb(0xE0, 0xE7, 0xFF));
            content.setPadding(dp(a, 16), dp(a, 16), dp(a, 16), dp(a, 16));
            TextView title = new TextView(a);
            title.setText("Fares are being held");
            title.setTextSize(20);
            content.addView(title);
            TextView body = new TextView(a);
            body.setText("Seats stay reserved for two minutes while the operator answers.");
            body.setTextSize(14);
            content.addView(body);
            Button keep = new Button(a);
            keep.setAllCaps(false);
            keep.setText("Keep looking");
            keep.setOnClickListener(v -> hideSheet("keep"));
            content.addView(keep);
            sheet.setContentView(content);
            Window w = sheet.getWindow();
            if (w != null) {
                w.setBackgroundDrawable(new ColorDrawable(Color.TRANSPARENT));
                w.addFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND);
                w.setDimAmount(0.4f);
                w.setGravity(Gravity.BOTTOM);
                w.setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            }
            sheet.setCanceledOnTouchOutside(true);
            sheet.setOnCancelListener(d -> {
                sheetUp = false;
                JSONObject o = Events.event("dep_in");
                Events.put(o, "a", "outside");
                Events.put(o, "t", now());
                Events.put(o, "recv", "sheet");
                Events.put(o, "key", JSONObject.NULL);
                received(o);
            });
            sheet.setOnDismissListener(d -> sheetUp = false);
            sheet.show();
            sheetUp = true;
            JSONObject o = Events.event("dep_sheet");
            Events.put(o, "state", "shown");
            Events.put(o, "t", now());
            emit(o);
        }

        void hideSheet(String how) {
            if (sheet != null) {
                Dialog d = sheet;
                sheet = null;
                d.setOnCancelListener(null);
                d.dismiss();
            }
            sheetUp = false;
            JSONObject o = Events.event("dep_sheet");
            Events.put(o, "state", how);
            Events.put(o, "t", now());
            emit(o);
        }

        void down(String recv, String key, MotionEvent e) {
            JSONObject o = Events.event("dep_in");
            Events.put(o, "a", e.getActionMasked() == MotionEvent.ACTION_DOWN ? "down" : "up");
            Events.put(o, "t", e.getEventTime());
            Events.put(o, "recv", recv);
            Events.put(o, "key", key);
            Events.put(o, "x", Math.round(e.getRawX()));
            Events.put(o, "y", Math.round(e.getRawY()));
            received(o);
        }

        void nested(Row row) {
            pick(row.bound == null ? "none" : row.bound.key, "nested");
        }

        void pick(Service s) {
            pick(s == null ? "none" : s.key, s == null ? "none" : why(plan.relative(), s));
        }

        void pick(String key, String why) {
            JSONObject o = Events.event("dep_pick");
            Events.put(o, "t", now());
            Events.put(o, "key", key);
            Events.put(o, "ok", why == null);
            Events.put(o, "why", why == null ? JSONObject.NULL : why);
            String nowKey = currentEligible(plan.relative());
            Events.put(o, "eligible_now", nowKey == null ? JSONObject.NULL : nowKey);
            Events.put(o, "final", plan.finalKey == null ? JSONObject.NULL : plan.finalKey);
            Events.put(o, "final_ok", why == null && key.equals(plan.finalKey));
            emit(o);
        }

        void frame() {
            long t = now();
            long rel = plan.relative();
            String qual = qualified(rel);
            JSONArray rowsOut = new JSONArray();
            StringBuilder state = new StringBuilder(qual).append('|').append(sheetUp);
            for (Row r : rows) {
                int[] box = screenBox(r);
                boolean visible = shown(r);
                Service s = r.bound;
                JSONObject o = new JSONObject();
                Events.put(o, "key", s == null ? "none" : s.key);
                Events.put(o, "view", r.view);
                Events.put(o, "l", box[0]);
                Events.put(o, "top", box[1]);
                Events.put(o, "r", box[2]);
                Events.put(o, "b", box[3]);
                Events.put(o, "visible", visible);
                Events.put(o, "settled", r.settledAt(rel));
                Events.put(o, "fare", r.fare.getText().toString());
                Events.put(o, "left", s == null ? 0 : s.seats(rel));
                rowsOut.put(o);
                state.append(';').append(s == null ? "none" : s.key).append(box[1]).append(visible)
                        .append(o.optBoolean("settled")).append(o.optString("fare"));
            }
            boolean changed = !state.toString().equals(lastState);
            lastState = state.toString();
            boolean finalNow = !finalEmitted && rel >= plan.settleAt && !sheetUp && !keyboardUp
                    && (plan.finalKey == null || plan.finalKey.equals(qual))
                    && ranked(plan, rel, written());
            if (!publish(changed, finalNow, t - lastFrameAt)) {
                return;
            }
            lastFrameAt = t;
            JSONObject e = Events.event("dep_frame");
            Events.put(e, "t", t);
            Events.put(e, "qual", qual);
            Events.put(e, "cover", sheetUp ? "sheet" : "none");
            Events.put(e, "ime", keyboardUp);
            Events.put(e, "rows", rowsOut);
            emit(e);
            if (finalNow) {
                finalEmitted = true;
                JSONObject f = Events.event("dep_final");
                Events.put(f, "t", t);
                Events.put(f, "eligible", plan.finalKey == null ? JSONObject.NULL : plan.finalKey);
                Events.put(f, "n", plan.rows.size());
                Events.put(f, "qual", qual);
                Events.put(f, "rows", rowsOut);
                emit(f);
            }
        }
    }

    private static final class Listen extends ScrollView {
        private final Ui ui;

        Listen(Context c, Ui ui) {
            super(c);
            this.ui = ui;
            setContentDescription("");
        }

        @Override
        protected void dispatchDraw(Canvas canvas) {
            super.dispatchDraw(canvas);
            ui.frame();
        }
    }

    /** A painted row with no text and no accessibility node, so the tree has a blank stretch where pixels are. */
    private static final class Spot extends View {
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);

        Spot(Context c) {
            super(c);
            setBackgroundColor(Color.rgb(0x11, 0x18, 0x27));
            setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            paint.setColor(Color.rgb(0x86, 0xEF, 0xAC));
            paint.setTextSize(dp(c, 11));
        }

        @Override
        protected void onDraw(Canvas canvas) {
            canvas.drawText("LIVE BOARD · " + now() + " ms", dp(getContext(), 10), dp(getContext(), 16), paint);
        }
    }

    private static final class Row extends FrameLayout {
        private static int seq;
        final String view = "v" + (++seq);
        final Ui ui;
        final TextView op;
        final TextView fare;
        final TextView seatsText;
        Service bound;
        private long written = -1;

        Row(Ui ui) {
            super(ui.a);
            this.ui = ui;
            setClickable(true);
            setPadding(dp(ui.a, 12), dp(ui.a, 5), dp(ui.a, 12), dp(ui.a, 5));
            LinearLayout column = new LinearLayout(ui.a);
            column.setOrientation(LinearLayout.VERTICAL);
            op = new TextView(ui.a);
            op.setTextSize(16);
            op.setIncludeFontPadding(false);
            fare = new TextView(ui.a);
            fare.setTextSize(18);
            fare.setIncludeFontPadding(false);
            seatsText = new TextView(ui.a);
            seatsText.setTextSize(12);
            seatsText.setIncludeFontPadding(false);
            column.addView(op);
            column.addView(fare);
            column.addView(seatsText);
            addView(column, new FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
            Button details = new Button(ui.a);
            details.setAllCaps(false);
            details.setText("Details");
            details.setOnClickListener(v -> ui.nested(this));
            addView(details, new FrameLayout.LayoutParams(
                    dp(ui.a, 100), dp(ui.a, 38), Gravity.RIGHT | Gravity.CENTER_VERTICAL));
            setOnClickListener(v -> ui.pick(bound));
        }

        @Override
        public boolean dispatchTouchEvent(MotionEvent e) {
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN) {
                ui.down("row", bound == null ? "none" : bound.key, e);
            }
            return super.dispatchTouchEvent(e);
        }

        void bind(Service s) {
            bound = s;
            refresh();
            JSONObject o = Events.event("dep_bind");
            Events.put(o, "view", view);
            Events.put(o, "key", s.key);
            Events.put(o, "t", now());
            emit(o);
        }

        void refresh() {
            refresh(ui.plan.relative());
        }

        void refresh(long rel) {
            Service s = bound;
            if (s == null) {
                return;
            }
            written = rel;
            op.setText(s.operator + " · " + s.time);
            String price = fareFor(s, rel, ui.plan.locale);
            if (price == null) {
                fare.setText("…");
                seatsText.setText("Checking fare");
                return;
            }
            fare.setText(price);
            seatsText.setText(seatsFor(s, rel));
        }

        boolean settledAt(long rel) {
            return bound != null && Departures.settled(bound, written, rel);
        }
    }
}
