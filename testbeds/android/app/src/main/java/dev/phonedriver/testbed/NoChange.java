package dev.phonedriver.testbed;

import android.app.Activity;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;

/** Taps that change no text: a dead button, a disabled one, a covered one, one under glass, a canvas, and one that works. */
final class NoChange {
    private static int dp(Context c, float v) {
        return (int) (v * c.getResources().getDisplayMetrics().density);
    }

    private static void log(String key, Object value) {
        Events.emit(Events.put(Events.event("nochange"), key, value));
    }

    /** Logs every finger that comes down inside it, so the log says where a tap went even when nothing takes it. */
    private static final class Row extends FrameLayout {
        private final String name;

        Row(Context c, String name) {
            super(c);
            this.name = name;
        }

        @Override
        public boolean dispatchTouchEvent(MotionEvent e) {
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN) {
                log("down", name);
            }
            return super.dispatchTouchEvent(e);
        }
    }

    private static final class Dot extends View {
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private boolean on;

        Dot(Context c) {
            super(c);
            setContentDescription("Canvas");
            setOnClickListener(v -> {
                on = !on;
                invalidate();
                Events.emit(Events.put(Events.put(Events.event("nochange"), "tap", "canvas"), "on", on));
            });
        }

        @Override
        protected void onDraw(Canvas canvas) {
            paint.setColor(on ? 0xFF2E7D32 : 0xFFB0BEC5);
            float r = Math.min(getWidth(), getHeight()) / 2f * 0.8f;
            canvas.drawCircle(getWidth() / 2f, getHeight() / 2f, r, paint);
        }
    }

    private static Button button(Activity a, String label, boolean counts) {
        Button b = new Button(a);
        b.setAllCaps(false);
        b.setText(label);
        int[] n = {0};
        b.setOnClickListener(v -> {
            log("tap", label.toLowerCase());
            if (counts) {
                n[0]++;
                b.setText(label + " " + n[0]);
            }
        });
        return b;
    }

    private static View cover(Activity a, String label, boolean takesTaps) {
        View v = new View(a);
        v.setElevation(dp(a, 12));
        if (takesTaps) {
            v.setContentDescription(label);
            v.setOnClickListener(x -> log("tap", "cover"));
        } else {
            v.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        }
        return v;
    }

    private static Row row(Activity a, String name, int heightDp, View... views) {
        Row r = new Row(a, name);
        for (View v : views) {
            boolean whole = !(v instanceof Button);
            r.addView(v, new FrameLayout.LayoutParams(
                    whole ? ViewGroup.LayoutParams.MATCH_PARENT : dp(a, 220),
                    whole ? ViewGroup.LayoutParams.MATCH_PARENT : dp(a, 56),
                    Gravity.CENTER));
        }
        r.setLayoutParams(new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(a, heightDp)));
        return r;
    }

    static View screen(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        Button disabled = button(a, "Disabled", false);
        disabled.setEnabled(false);
        Dot dot = new Dot(a);
        root.addView(row(a, "dead", 80, button(a, "Dead", false)));
        root.addView(row(a, "disabled", 80, disabled));
        root.addView(row(a, "covered", 80, button(a, "Covered", false), cover(a, "Cookie notice", true)));
        root.addView(row(a, "glass", 80, button(a, "Glass", true), cover(a, "", false)));
        Row canvas = new Row(a, "canvas");
        canvas.addView(dot, new FrameLayout.LayoutParams(dp(a, 120), dp(a, 120), Gravity.CENTER));
        canvas.setLayoutParams(new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(a, 140)));
        root.addView(canvas);
        root.addView(row(a, "works", 80, button(a, "Works", true)));
        return root;
    }

    private NoChange() {}
}
