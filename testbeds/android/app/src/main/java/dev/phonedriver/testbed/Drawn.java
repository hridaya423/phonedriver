package dev.phonedriver.testbed;

import android.app.Activity;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Typeface;
import android.text.TextUtils;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;

/** One planted layout bug of each kind, and a few elements with nothing wrong, for `snapshot --layout`. */
final class Drawn {
    private Drawn() {}

    private static int px(Activity a, float dp) {
        return Math.round(dp * a.getResources().getDisplayMetrics().density);
    }

    private static void put(Activity a, FrameLayout root, View v, float x, float y, float w, float h) {
        FrameLayout.LayoutParams p = new FrameLayout.LayoutParams(
                w < 0 ? FrameLayout.LayoutParams.WRAP_CONTENT : px(a, w),
                h < 0 ? FrameLayout.LayoutParams.WRAP_CONTENT : px(a, h),
                Gravity.TOP | Gravity.LEFT);
        p.leftMargin = px(a, x);
        p.topMargin = px(a, y);
        root.addView(v, p);
    }

    private static TextView text(Activity a, String s, int color) {
        TextView t = new TextView(a);
        t.setText(s);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, 18);
        t.setTextColor(color);
        return t;
    }

    private static Button button(Activity a, String s) {
        Button b = new Button(a);
        b.setText(s);
        b.setAllCaps(false);
        return b;
    }

    /** Draws `drawn` and answers accessibility with its content description, so the two can be made to disagree. */
    private static final class Total extends View {
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final String drawn = "Total 10 EUR";

        Total(Activity a) {
            super(a);
            paint.setColor(Color.BLACK);
            paint.setTextSize(px(a, 28));
            setContentDescription(drawn);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            canvas.drawText(drawn, 0, -paint.ascent(), paint);
        }
    }

    private static TextView sized(Activity a, String s, int grey, int sp, boolean bold) {
        TextView t = text(a, s, Color.rgb(grey, grey, grey));
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp);
        t.setTypeface(Typeface.DEFAULT, bold ? Typeface.BOLD : Typeface.NORMAL);
        int gap = px(a, 14);
        t.setPadding(gap, gap, gap, 0);
        return t;
    }

    /** Greys on white on both sides of WCAG AA, which asks 4.5:1 of normal text and 3:1 of large. */
    static View faint(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(Color.WHITE);
        // 3.4:1: too faint under 18sp, enough from 18sp, or from 14sp when bold.
        root.addView(sized(a, "Terms apply to every order", 0x8A, 17, false));
        root.addView(sized(a, "Free returns for a month", 0x8A, 13, false));
        root.addView(sized(a, "Summer sale ends today", 0x8A, 20, false));
        root.addView(sized(a, "Members only deal", 0x8A, 15, true));
        // 1.9:1 is too faint at any size; 4.5:1 is enough at any size.
        root.addView(sized(a, "Last order tonight", 0xBB, 24, false));
        root.addView(sized(a, "Ships within two days", 0x76, 14, false));
        return root;
    }

    static View screen(Activity a) {
        FrameLayout root = new FrameLayout(a);
        root.setBackgroundColor(Color.WHITE);
        float screen = a.getResources().getDisplayMetrics().widthPixels / a.getResources().getDisplayMetrics().density;

        put(a, root, text(a, "Order summary", Color.BLACK), 16, 8, -1, -1);
        put(a, root, button(a, "Pay now"), 16, 48, 170, 56);
        put(a, root, button(a, "Cancel order"), 110, 80, 170, 56);
        put(a, root, text(a, "Delivery estimate", Color.BLACK), 16, 160, -1, -1);
        put(a, root, text(a, "Arrives Thursday", Color.BLACK), 70, 170, -1, -1);
        Button cut = button(a, "Continue to payment details");
        cut.setSingleLine(true);
        cut.setEllipsize(TextUtils.TruncateAt.END);
        put(a, root, cut, 16, 220, 150, 56);
        Button off = button(a, "Apply discount code");
        off.setSingleLine(true);
        put(a, root, off, screen - 110, 290, 220, 56);
        put(a, root, text(a, "Offer ends tonight", Color.rgb(0xBB, 0xBB, 0xBB)), 16, 370, -1, -1);
        Total total = new Total(a);
        put(a, root, total, 16, 420, 220, 44);
        Button update = button(a, "Update total");
        update.setOnClickListener(v -> {
            total.setContentDescription("Total 99 EUR");
            Events.emit(Events.put(Events.event("drawn"), "tap", "update"));
        });
        put(a, root, update, 16, 480, 180, 56);
        put(a, root, text(a, "Prices include tax", Color.rgb(0x44, 0x44, 0x44)), 16, 560, -1, -1);
        put(a, root, button(a, "Save for later"), 16, 600, 200, 56);
        return root;
    }
}
