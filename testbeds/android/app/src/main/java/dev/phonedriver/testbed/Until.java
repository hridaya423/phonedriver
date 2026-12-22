package dev.phonedriver.testbed;

import android.app.Activity;
import android.app.AlertDialog;
import android.os.SystemClock;
import android.util.TypedValue;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.LinearLayout;
import android.widget.Switch;
import android.widget.TextView;
import org.json.JSONObject;

/**
 * Four native switches whose state a caller can ask about, one shape each: `plain` toggles at once and keeps it,
 * `rollback` toggles and goes back after 150 ms, `refused` takes the tap and gives the state back in the same frame,
 * and `modal` toggles under an alert dialog that is up before the change listener returns. Every finger down and up
 * inside a switch, every state change and every dialog appearance logs one `until` line with the switch name, what
 * happened and how long after that switch's last down, so a reply that guesses a state can be compared with the app.
 */
final class Until {
    private static final int PLAIN = 0;
    private static final int ROLLBACK = 1;
    private static final int REFUSED = 2;
    private static final int MODAL = 3;

    private static final long ROLLBACK_MS = 150;

    /** One `until` line: the switch it is about, what happened, and its offset from that switch's last down. */
    private static JSONObject line(String name, String at, long downAt) {
        JSONObject o = Events.put(Events.event("until"), "switch", name);
        Events.put(o, "at", at);
        if (downAt >= 0) {
            Events.put(o, "since_down_ms", SystemClock.uptimeMillis() - downAt);
        }
        return o;
    }

    private static float dp(View v, float px) {
        return px / v.getResources().getDisplayMetrics().density;
    }

    private static View toggle(Activity a, String name, String label, int kind) {
        Switch s = new Switch(a);
        s.setId(Screens.id(a, "until_" + name));
        s.setText(label);
        s.setTextSize(TypedValue.COMPLEX_UNIT_SP, 18);
        long[] downAt = {-1};
        boolean[] ours = {false};
        s.setOnTouchListener(
                (v, e) -> {
                    int action = e.getActionMasked();
                    if (action != MotionEvent.ACTION_DOWN && action != MotionEvent.ACTION_UP) {
                        return false;
                    }
                    boolean down = action == MotionEvent.ACTION_DOWN;
                    if (down) {
                        downAt[0] = SystemClock.uptimeMillis();
                    }
                    JSONObject o = line(name, down ? "down" : "up", downAt[0]);
                    Events.put(o, "x_dp", dp(v, e.getRawX()));
                    Events.put(o, "y_dp", dp(v, e.getRawY()));
                    Events.emit(o);
                    return false;
                });
        s.setOnCheckedChangeListener(
                (v, on) -> {
                    if (ours[0]) {
                        return;
                    }
                    JSONObject o = line(name, "state", downAt[0]);
                    Events.put(o, "checked", on);
                    Events.put(o, "by", "tap");
                    Events.emit(o);
                    switch (kind) {
                        case ROLLBACK:
                            v.postDelayed(() -> checked((Switch) v, ours, name, !on, downAt[0]), ROLLBACK_MS);
                            break;
                        case REFUSED:
                            checked((Switch) v, ours, name, !on, downAt[0]);
                            break;
                        case MODAL:
                            dialog(a, name, label, downAt[0]);
                            break;
                        default:
                            break;
                    }
                });
        return s;
    }

    /**
     * The app's own set. `CompoundButton` draws it and tells accessibility but delivers no `onCheckedChanged` when the
     * call is nested inside a broadcast, so this logs the state itself, guards the flag through the nested case as
     * well as the next-loop one, and leaves nothing set for the following tap.
     */
    private static void checked(Switch s, boolean[] ours, String name, boolean on, long downAt) {
        if (s.isChecked() == on) {
            return;
        }
        ours[0] = true;
        try {
            s.setChecked(on);
        } finally {
            ours[0] = false;
        }
        JSONObject o = line(name, "state", downAt);
        Events.put(o, "checked", on);
        Events.put(o, "by", "app");
        Events.emit(o);
    }

    /** Up before the change listener returns, so the first observation of the new state is already under it. */
    private static void dialog(Activity a, String name, String label, long downAt) {
        String[] button = {"back"};
        AlertDialog d = new AlertDialog.Builder(a)
                .setTitle("Enable " + label + "?")
                .setMessage("This changes what every app can see.")
                .setPositiveButton("Allow", (x, w) -> button[0] = "allow")
                .setNegativeButton("Cancel", (x, w) -> button[0] = "cancel")
                .create();
        d.setOnDismissListener(
                x -> {
                    JSONObject gone = line(name, "dialog", downAt);
                    Events.put(gone, "shown", false);
                    Events.put(gone, "button", button[0]);
                    Events.emit(gone);
                });
        d.show();
        if (!d.isShowing()) {
            return;
        }
        JSONObject shown = line(name, "dialog", downAt);
        Events.put(shown, "shown", true);
        Events.emit(shown);
    }

    private static View spacer(Activity a) {
        View v = new View(a);
        v.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        v.setLayoutParams(
                new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        return v;
    }

    static View screen(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        TextView heading = new TextView(a);
        heading.setText("Switch timing");
        heading.setTextSize(TypedValue.COMPLEX_UNIT_SP, 20);
        root.addView(heading);
        root.addView(toggle(a, "plain", "Wi-Fi", PLAIN));
        root.addView(toggle(a, "rollback", "Bluetooth", ROLLBACK));
        root.addView(toggle(a, "refused", "Airplane mode", REFUSED));
        root.addView(spacer(a));
        root.addView(toggle(a, "modal", "Location", MODAL));
        root.addView(spacer(a));
        return root;
    }

    private Until() {}
}
