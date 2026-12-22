package dev.phonedriver.testbed;

import android.app.Activity;
import android.content.Context;
import android.graphics.drawable.Drawable;
import android.os.SystemClock;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

import org.json.JSONArray;
import org.json.JSONObject;

/**
 * The surface a semantic long press is judged on: one row that advertises a long press and opens a contextual menu of
 * "Pin to top" and "Archive" over this screen's own fields, one row that advertises none, and a log that separates the
 * four cases by itself. A press the listener saw follows a touch stream that says how long it was held; a press the
 * platform dispatched as an action follows no touch at all; a click after a hold, and a second invocation of any step,
 * count higher than the first, so a duplicate cannot read as one effect.
 */
final class Hold {
    private static final String HOLD = "Hold row";
    private static final String QUIET = "Quiet row";
    private static final String PIN = "Pin to top";
    private static final String ARCHIVE = "Archive";
    private static final int NONE = 0;
    private static final int PINNED = 1;
    private static final int ARCHIVED = 2;
    private static final int MARK = 0xFFE8EAF6;

    private static int dp(Context c, float v) {
        return (int) (v * c.getResources().getDisplayMetrics().density);
    }

    private static String name(int at) {
        return at == PINNED ? PIN : at == ARCHIVED ? ARCHIVE : "none";
    }

    private static JSONObject event(String ev, String target, long t) {
        JSONObject o = Events.event(ev);
        Events.put(o, "t", t);
        Events.put(o, "target", target);
        return o;
    }

    private static LinearLayout.LayoutParams wide() {
        return new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
    }

    private static Button button(Activity a, String label) {
        Button b = new Button(a);
        b.setAllCaps(false);
        b.setText(label);
        return b;
    }

    /** One row's own press counters and its own down time, shared with nothing. The touch listener answers false, so
     * the platform still decides between a click and a long click and the log holds the finger as well as the decision. */
    private static final class Row {
        final Button view;
        final String label;
        final Drawable skin;
        int downs;
        int ups;
        int longs;
        int taps;
        long downAt = -1;

        Row(Activity a, String label) {
            this.label = label;
            view = button(a, label);
            view.setGravity(Gravity.CENTER_VERTICAL | Gravity.START);
            view.setPadding(dp(a, 16), dp(a, 12), dp(a, 16), dp(a, 12));
            skin = view.getBackground();
            view.setOnTouchListener((v, e) -> touch(e));
        }

        private boolean touch(MotionEvent e) {
            long t = SystemClock.uptimeMillis();
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN) {
                downAt = t;
                downs++;
                Events.emit(Events.put(event("hold_down", label, t), "n", downs));
            } else if (e.getActionMasked() == MotionEvent.ACTION_UP) {
                ups++;
                Events.emit(Events.put(
                        Events.put(event("hold_up", label, t), "n", ups),
                        "held", downAt < 0 ? -1 : t - downAt));
            }
            return false;
        }

        void select(boolean on) {
            view.setSelected(on);
            if (on) {
                view.setBackgroundColor(MARK);
            } else {
                view.setBackground(skin);
            }
        }
    }

    /** Everything the fixture remembers, in one screen's own fields: which action the row holds, whether its menu is
     * up, and how many times each step ran. Nothing here outlives the tab and nothing leaves the process. */
    private static final class Board {
        final Row hold;
        final Row quiet;
        final LinearLayout menu;
        final TextView state;
        final Button reset;
        int at = NONE;
        boolean open;
        int actions;
        int resets;

        Board(Activity a) {
            hold = new Row(a, HOLD);
            quiet = new Row(a, QUIET);

            Button pin = button(a, PIN);
            pin.setOnClickListener(v -> apply(PINNED, PIN));
            Button archive = button(a, ARCHIVE);
            archive.setOnClickListener(v -> apply(ARCHIVED, ARCHIVE));
            menu = new LinearLayout(a);
            menu.setOrientation(LinearLayout.VERTICAL);
            menu.addView(pin, wide());
            menu.addView(archive, wide());
            menu.setVisibility(View.GONE);

            state = new TextView(a);
            state.setText("state: none");

            reset = button(a, "Reset");
            reset.setOnClickListener(v -> reset());

            hold.view.setOnClickListener(v -> tapped(hold));
            hold.view.setOnLongClickListener(v -> longPress());
            quiet.view.setOnClickListener(v -> tapped(quiet));
            quiet.view.setLongClickable(false);
        }

        private void shut() {
            open = false;
            hold.select(false);
            menu.setVisibility(View.GONE);
            state.setText("state: " + name(at));
        }

        private void tapped(Row row) {
            row.taps++;
            boolean dismissed = row == hold && open;
            if (dismissed) {
                shut();
            }
            JSONObject o = event("hold_tap", row.label, SystemClock.uptimeMillis());
            Events.put(o, "n", row.taps);
            Events.put(o, "dismissed", dismissed);
            Events.emit(o);
        }

        private boolean longPress() {
            long t = SystemClock.uptimeMillis();
            boolean changed = !open;
            hold.longs++;
            open = true;
            hold.select(true);
            menu.setVisibility(View.VISIBLE);
            state.setText("state: " + name(at) + ", menu open");
            JSONObject o = event("hold_long", HOLD, t);
            Events.put(o, "n", hold.longs);
            Events.put(o, "held", hold.downAt < 0 ? -1 : t - hold.downAt);
            Events.put(o, "changed", changed);
            Events.emit(o);
            JSONArray items = new JSONArray();
            items.put(PIN);
            items.put(ARCHIVE);
            JSONObject m = event("hold_menu", HOLD, t);
            Events.put(m, "items", items);
            Events.put(m, "selected", hold.view.isSelected());
            Events.emit(m);
            return true;
        }

        private void apply(int action, String item) {
            long t = SystemClock.uptimeMillis();
            int before = at;
            at = action;
            actions++;
            shut();
            JSONObject o = event("hold_action", HOLD, t);
            Events.put(o, "item", item);
            Events.put(o, "before", name(before));
            Events.put(o, "state", name(at));
            Events.put(o, "changed", before != action);
            Events.put(o, "n", actions);
            Events.emit(o);
        }

        private void reset() {
            int before = at;
            at = NONE;
            resets++;
            shut();
            JSONObject o = Events.event("hold_reset");
            Events.put(o, "t", SystemClock.uptimeMillis());
            Events.put(o, "before", name(before));
            Events.put(o, "longs", hold.longs);
            Events.put(o, "taps", hold.taps);
            Events.put(o, "actions", actions);
            Events.put(o, "n", resets);
            Events.emit(o);
        }
    }

    static View screen(Activity a) {
        Board b = new Board(a);
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(dp(a, 16), dp(a, 16), dp(a, 16), dp(a, 16));
        root.addView(b.hold.view, wide());
        root.addView(b.menu, wide());
        root.addView(b.quiet.view, wide());
        root.addView(b.state, wide());
        root.addView(b.reset, wide());
        return root;
    }

    private Hold() {}
}
