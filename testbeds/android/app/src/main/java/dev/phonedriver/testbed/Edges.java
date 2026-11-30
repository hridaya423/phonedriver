package dev.phonedriver.testbed;

import android.app.Activity;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

/**
 * Something that scrolls against one edge of the screen, where a drag that phonedriver starts inside it can go down
 * in the system's gesture area (decision D264). The tab row is hidden on these screens: a tap's search looks along
 * the largest strip, and the tab row would be it. The left strip opens half way along, so a search goes both ways.
 * The right strip's eight words end 392 points along, within the 456 or so that six whole pulls of a search moved
 * it before D264 (76 each, the first 20 of a 96-point pull lost to the touch slop); the left strip's seven, opened
 * 224 along, need 328 in all, right to the end and back to the start. So a far end is found when the search reaches
 * as far as it did before. Every touch on these screens is logged, in pixels, as `touch`, with the scroll offset of
 * the strip or list (`sx`, `sy`) when it went down or up.
 */
final class Edges {
    /** Words that share no likeness, so a tap on one out of sight is searched for and not answered with another. */
    private static String[] names(String side) {
        switch (side) {
            case "right": return new String[] {"Anchor", "Beacon", "Candle", "Dagger", "Ember", "Falcon", "Glacier", "Harbor"};
            case "left": return new String[] {"Maple", "Nectar", "Orchid", "Pepper", "Quartz", "Raven", "Saddle"};
            case "top": return new String[] {"Acorn", "Bramble", "Clover", "Daisy", "Elder", "Fennel"};
            default: return new String[] {"Garnet", "Hazel", "Indigo", "Juniper", "Kelp", "Lotus"};
        }
    }

    static View screen(Activity a, String side) {
        FrameLayout root = new FrameLayout(a);
        String[] names = names(side);
        switch (side) {
            case "left":
            case "right": {
                HorizontalScrollView strip = new HorizontalScrollView(a);
                strip.setHorizontalScrollBarEnabled(false);
                LinearLayout row = new LinearLayout(a);
                row.setOrientation(LinearLayout.HORIZONTAL);
                for (String name : names) {
                    row.addView(item(a, name), new LinearLayout.LayoutParams(dp(a, 64), dp(a, 28)));
                }
                strip.addView(row);
                int edge = side.equals("left") ? Gravity.START : Gravity.END;
                root.addView(strip, new FrameLayout.LayoutParams(dp(a, 120), dp(a, 28), edge | Gravity.CENTER_VERTICAL));
                if (side.equals("left")) {
                    strip.post(() -> strip.scrollTo(row.getWidth() / 2, 0));
                }
                break;
            }
            default: {
                ScrollView list = new ScrollView(a);
                LinearLayout rows = new LinearLayout(a);
                rows.setOrientation(LinearLayout.VERTICAL);
                for (String name : names) {
                    rows.addView(item(a, name), new LinearLayout.LayoutParams(
                            ViewGroup.LayoutParams.MATCH_PARENT, dp(a, 40)));
                }
                list.addView(rows);
                int tall = side.equals("top") ? 80 : 60;
                int edge = side.equals("top") ? Gravity.TOP : Gravity.BOTTOM;
                root.addView(list, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(a, tall), edge));
                break;
            }
        }
        return root;
    }

    private static TextView item(Activity a, String name) {
        TextView t = new TextView(a);
        t.setText(name);
        t.setGravity(Gravity.CENTER);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        t.setOnClickListener(v -> Events.emit(Events.put(Events.event("edge"), "name", name)));
        return t;
    }

    private static int dp(Activity a, int v) {
        return (int) TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v, a.getResources().getDisplayMetrics());
    }

    private Edges() {}
}
