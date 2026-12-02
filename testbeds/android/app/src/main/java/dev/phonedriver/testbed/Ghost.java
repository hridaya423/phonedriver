package dev.phonedriver.testbed;

import android.app.Activity;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.os.SystemClock;
import android.view.MotionEvent;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

/**
 * The `ghost` screen: planted silent bugs beside controls that behave. Native: Recalculate runs 60 frames that each
 * sleep 50 ms on the UI thread and logs {"ev":"recalculated","ms":...} when they are done, Smooth runs 12 that do not, Help does nothing, Crash throws. Web (`/ghost` of the
 * `net` screen's server): Place order posts twice, Add to cart once, Save address is answered 422 with nothing shown,
 * Apply coupon is answered 422 and says so. Pad turns at each finger down and logs {"ev":"draw","ms":...}, the time
 * from the touch's own time to the commit of the frame it drew.
 */
final class Ghost {
    private static final class Pad extends View {
        private int turns;

        Pad(Context c) {
            super(c);
            setContentDescription("Pad");
        }

        @Override
        public boolean onTouchEvent(MotionEvent e) {
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN) {
                turns++;
                long touched = e.getEventTime();
                if (android.os.Build.VERSION.SDK_INT >= 29) {
                    getViewTreeObserver().registerFrameCommitCallback(() -> Events.emit(Events.put(
                            Events.event("draw"), "ms", SystemClock.uptimeMillis() - touched)));
                }
                invalidate();
            }
            return true;
        }

        @Override
        protected void onDraw(Canvas canvas) {
            canvas.drawColor(turns % 2 == 0 ? Color.rgb(21, 101, 192) : Color.rgb(187, 222, 251));
        }
    }

    private static void log(String tap) {
        Events.emit(Events.put(Events.event("ghost"), "tap", tap));
    }

    private static Button button(Context c, String text, View.OnClickListener l) {
        Button b = new Button(c);
        b.setAllCaps(false);
        b.setText(text);
        b.setOnClickListener(l);
        return b;
    }

    static View screen(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        TextView total = new TextView(a);
        total.setText("Total ready");
        Perf.Box box = new Perf.Box(a);
        int[] done = {0};
        root.addView(button(a, "Recalculate", v -> {
            log("recalculate");
            long began = SystemClock.uptimeMillis();
            Perf.run(box, 60, 50, () -> {
                total.setText("Total recalculated " + ++done[0]);
                Events.emit(Events.put(Events.event("recalculated"), "ms", SystemClock.uptimeMillis() - began));
            });
        }));
        root.addView(button(a, "Smooth total", v -> {
            log("smooth");
            Perf.run(box, 12, 0, () -> total.setText("Total smoothed " + ++done[0]));
        }));
        root.addView(button(a, "Help", v -> log("help")));
        root.addView(button(a, "Crash", v -> {
            log("crash");
            throw new IllegalStateException("planted crash");
        }));
        root.addView(total);
        root.addView(box, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 180));
        float dp = a.getResources().getDisplayMetrics().density;
        root.addView(new Pad(a), new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, Math.round(72 * dp)));
        root.addView(Net.web(a, "/ghost"), new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));
        return root;
    }

    private Ghost() {}
}
