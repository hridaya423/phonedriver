package dev.phonedriver.testbed;

import android.app.Activity;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.view.Choreographer;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import java.util.ArrayList;
import java.util.List;

/**
 * The `perf` screen: Smooth moves a box for 12 frames, Jank moves it for 25 frames and sleeps 50 ms on the UI thread
 * in each, Grow holds 24 MB more. Each tap logs {"ev":"perf",...}.
 */
final class Perf {
    private static final List<byte[]> HELD = new ArrayList<>();

    private static final class Box extends View {
        private final Paint paint = new Paint();
        private int step;

        Box(Context c) {
            super(c);
            paint.setColor(0xFF1565C0);
            setContentDescription("Box");
        }

        void move() {
            step++;
            invalidate();
        }

        @Override
        protected void onDraw(Canvas canvas) {
            float x = 40 + (step * 24) % Math.max(1, getWidth() - 200);
            canvas.drawRect(x, 40, x + 120, 160, paint);
        }
    }

    private static void run(Box box, int frames, long sleepMs, Runnable done) {
        int[] left = {frames};
        Choreographer.FrameCallback step = new Choreographer.FrameCallback() {
            @Override
            public void doFrame(long nanos) {
                if (sleepMs > 0) {
                    try {
                        Thread.sleep(sleepMs);
                    } catch (InterruptedException e) {
                        Thread.currentThread().interrupt();
                    }
                }
                box.move();
                if (--left[0] > 0) {
                    Choreographer.getInstance().postFrameCallback(this);
                } else {
                    done.run();
                }
            }
        };
        Choreographer.getInstance().postFrameCallback(step);
    }

    private static void log(String tap, Object value) {
        Events.emit(Events.put(Events.put(Events.event("perf"), "tap", tap), "value", value));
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
        Box box = new Box(a);
        root.addView(button(a, "Smooth", v -> {
            log("smooth", "start");
            run(box, 12, 0, () -> log("smooth", "done"));
        }));
        root.addView(button(a, "Jank", v -> {
            log("jank", "start");
            run(box, 25, 50, () -> log("jank", "done"));
        }));
        root.addView(button(a, "Grow", v -> {
            byte[] block = new byte[24 * 1024 * 1024];
            java.util.Arrays.fill(block, (byte) 1);
            HELD.add(block);
            log("grow", HELD.size());
        }));
        root.addView(box, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 220));
        return root;
    }

    private Perf() {}
}
