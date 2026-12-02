package dev.phonedriver.testbed;

import android.app.Activity;
import android.graphics.Color;
import android.os.SystemClock;
import android.util.TypedValue;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

/**
 * Two builds of one screen, for `diff-builds`: the new one (`-PdiffNew`) renames the pay button, holds the UI thread
 * 150 ms before the total shows, and greys the small print until it is hard to read.
 */
final class Release {
    private Release() {}

    private static TextView line(Activity a, String text, int size, int color) {
        TextView v = new TextView(a);
        v.setText(text);
        v.setTextSize(TypedValue.COMPLEX_UNIT_SP, size);
        v.setTextColor(color);
        return v;
    }

    private static Button button(Activity a, String text) {
        Button b = new Button(a);
        b.setText(text);
        b.setAllCaps(false);
        return b;
    }

    private static void log(String did) {
        Events.emit(Events.put(Events.event(did), "new", BuildConfig.DIFF_NEW));
    }

    static View screen(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(32, 32, 32, 32);
        root.setBackgroundColor(Color.WHITE);
        TextView total = line(a, "No total yet", 20, Color.BLACK);
        Button load = button(a, "Load total");
        load.setOnClickListener(v -> {
            if (BuildConfig.DIFF_NEW) {
                SystemClock.sleep(150);
            }
            total.setText("Total 42.00");
            log("release_load");
        });
        Button pay = button(a, BuildConfig.DIFF_NEW ? "Pay now" : "Pay");
        pay.setOnClickListener(v -> log("release_pay"));
        root.addView(line(a, "Cart", 22, Color.BLACK));
        root.addView(load);
        root.addView(total);
        root.addView(pay);
        root.addView(line(a, "Prices include tax", 16, BuildConfig.DIFF_NEW ? 0xFFBDBDBD : 0xFF333333));
        return root;
    }
}
