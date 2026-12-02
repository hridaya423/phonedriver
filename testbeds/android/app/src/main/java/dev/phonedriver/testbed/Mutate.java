package dev.phonedriver.testbed;

import android.app.Activity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.Switch;
import org.json.JSONObject;

/**
 * `--es mutate <mode>` on the launch intent changes the Taps grid the way an app's next release might, so a test
 * can tell whether a saved run still finds the control it meant. The control is `b7`: it logs its taps as `b7`
 * whatever it is called or numbered now, and the controls that are not it log their own names.
 */
final class Mutate {
    static String mode;

    private Mutate() {}

    static View apply(Activity a, LinearLayout root) {
        if (mode == null) {
            return root;
        }
        LinearLayout row = (LinearLayout) root.getChildAt(2);
        Button b7 = (Button) row.getChildAt(3);
        switch (mode) {
            case "rename":
                b7.setText("Seven");
                break;
            case "newid":
                b7.setId(Screens.id(a, "q7"));
                break;
            case "onechar":
                b7.setText("b8");
                break;
            case "renameid":
                b7.setText("Seven");
                b7.setId(Screens.id(a, "q7"));
                break;
            case "reorder":
                reverse(row);
                break;
            case "swap":
                swap(root, row, b7);
                break;
            case "renameid_moved":
                b7.setText("Seven");
                b7.setId(Screens.id(a, "q7"));
                swap(root, row, b7);
                break;
            case "role": {
                Switch s = new Switch(a);
                s.setId(b7.getId());
                s.setText("b7");
                s.setOnCheckedChangeListener((v, on) -> {
                    JSONObject o = Events.event("tap");
                    Events.put(o, "id", "b7-as-a-switch");
                    Events.emit(o);
                });
                int at = row.indexOfChild(b7);
                ViewGroup.LayoutParams lp = b7.getLayoutParams();
                row.removeView(b7);
                row.addView(s, at, lp);
                break;
            }
            case "remove":
                row.removeView(b7);
                break;
            case "twin": {
                b7.setId(Screens.id(a, "q7"));
                LinearLayout last = (LinearLayout) root.getChildAt(6);
                Button twin = (Button) last.getChildAt(3);
                twin.setText("b7");
                twin.setId(Screens.id(a, "q8"));
                break;
            }
            case "pay":
                b7.setText("Pay now");
                b7.setId(Screens.id(a, "q7"));
                break;
            default:
                break;
        }
        return root;
    }

    private static void reverse(LinearLayout row) {
        int n = row.getChildCount();
        View[] all = new View[n];
        for (int i = 0; i < n; i++) {
            all[i] = row.getChildAt(i);
        }
        row.removeAllViews();
        for (int i = n - 1; i >= 0; i--) {
            row.addView(all[i], all[i].getLayoutParams());
        }
    }

    private static void swap(LinearLayout root, LinearLayout row, Button b7) {
        LinearLayout other = (LinearLayout) root.getChildAt(6);
        View partner = other.getChildAt(0);
        int mine = row.indexOfChild(b7);
        ViewGroup.LayoutParams a = b7.getLayoutParams();
        ViewGroup.LayoutParams b = partner.getLayoutParams();
        row.removeView(b7);
        other.removeView(partner);
        row.addView(partner, mine, b);
        other.addView(b7, 0, a);
    }
}
