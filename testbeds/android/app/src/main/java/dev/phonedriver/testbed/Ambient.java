package dev.phonedriver.testbed;

import android.app.Activity;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Shader;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;

final class Ambient {
    private static final int STAGE_DP = 240;

    private static float dp(Context c, float v) {
        return v * c.getResources().getDisplayMetrics().density;
    }

    private static Button button(Activity a, String id, String label) {
        Button b = new Button(a);
        b.setAllCaps(false);
        b.setText(label);
        int[] n = {0};
        b.setOnClickListener(
                v -> {
                    n[0]++;
                    b.setText(label + " " + n[0]);
                    Events.emit(Events.put(Events.event("click"), "id", id));
                });
        return b;
    }

    private static LinearLayout column(Activity a) {
        LinearLayout l = new LinearLayout(a);
        l.setOrientation(LinearLayout.VERTICAL);
        return l;
    }

    private abstract static class Moving extends View {
        Moving(Context c) {
            super(c);
            setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            draw2(canvas, (System.nanoTime() / 1_000_000L));
            postInvalidateOnAnimation();
        }

        abstract void draw2(Canvas canvas, long ms);
    }

    private static final class Stripes extends Moving {
        private final Paint paint = new Paint();

        Stripes(Context c) {
            super(c);
        }

        @Override
        void draw2(Canvas canvas, long ms) {
            float w = dp(getContext(), 24);
            float shift = (ms * dp(getContext(), 0.24f)) % (2 * w);
            canvas.drawColor(0xFFFFFFFF);
            paint.setColor(0xFF202020);
            for (float x = -2 * w + shift; x < getWidth(); x += 2 * w) {
                canvas.drawRect(x, 0, x + w, getHeight(), paint);
            }
        }
    }

    private static final class Marquee extends Moving {
        private final Paint paint = new Paint();
        private final int[] colors = {0xFFCC3333, 0xFF33AA55, 0xFF3366CC, 0xFFDDAA22};

        Marquee(Context c) {
            super(c);
        }

        @Override
        void draw2(Canvas canvas, long ms) {
            float slide = dp(getContext(), 200);
            float shift = (ms * dp(getContext(), 0.12f)) % (slide * colors.length);
            for (int i = -1; i <= colors.length; i++) {
                paint.setColor(colors[(i + colors.length) % colors.length]);
                float x = i * slide - shift;
                canvas.drawRect(x, 0, x + slide - dp(getContext(), 8), getHeight(), paint);
            }
        }
    }

    private static final class Shimmer extends Moving {
        private final Paint paint = new Paint();

        Shimmer(Context c) {
            super(c);
        }

        @Override
        void draw2(Canvas canvas, long ms) {
            float band = dp(getContext(), 100);
            float span = getWidth() + band;
            float at = (ms % 1200) / 1200f * span - band;
            paint.setShader(new LinearGradient(at, 0, at + band, 0,
                    new int[] {0xFF707070, 0xFFFFFFFF, 0xFF707070}, new float[] {0f, 0.5f, 1f},
                    Shader.TileMode.CLAMP));
            float pad = dp(getContext(), 16);
            float card = dp(getContext(), 110);
            float avatar = dp(getContext(), 56);
            float line = dp(getContext(), 14);
            for (float top = pad; top + card <= getHeight(); top += card) {
                canvas.drawCircle(pad + avatar / 2, top + avatar / 2, avatar / 2, paint);
                float x = pad * 2 + avatar;
                canvas.drawRect(x, top + line / 2, getWidth() - pad, top + line * 1.5f, paint);
                canvas.drawRect(x, top + line * 2.5f, getWidth() - pad * 4, top + line * 3.5f, paint);
                canvas.drawRect(pad, top + avatar + line, getWidth() - pad, top + avatar + line * 2, paint);
            }
        }
    }

    private static FrameLayout stage(Activity a, View moving) {
        FrameLayout f = new FrameLayout(a);
        f.addView(moving, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        return f;
    }

    static View loop(Activity a) {
        LinearLayout root = column(a);
        root.addView(button(a, "beside", "Beside"));
        FrameLayout stage = stage(a, new Stripes(a));
        Button inside = button(a, "inside", "Inside");
        inside.setBackgroundColor(0xFFFFFFFF);
        stage.addView(inside, new FrameLayout.LayoutParams(
                (int) dp(a, 140), (int) dp(a, 56), Gravity.CENTER));
        int[] hue = {0};
        View ghost = new View(a);
        ghost.setBackgroundColor(0x66FF0000);
        ghost.setOnClickListener(
                v -> {
                    hue[0]++;
                    ghost.setBackgroundColor(hue[0] % 2 == 0 ? 0x66FF0000 : 0x660000FF);
                    Events.emit(Events.put(Events.event("click"), "id", "ghost"));
                });
        ghost.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        stage.addView(ghost, new FrameLayout.LayoutParams(
                (int) dp(a, 80), (int) dp(a, 80), Gravity.TOP | Gravity.START));
        root.addView(stage, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, (int) dp(a, STAGE_DP)));
        return root;
    }

    static View carousel(Activity a) {
        LinearLayout root = column(a);
        root.addView(button(a, "beside", "Beside"));
        FrameLayout stage = stage(a, new Marquee(a));
        Button next = button(a, "next", "Next");
        next.setBackgroundColor(0xFFFFFFFF);
        stage.addView(next, new FrameLayout.LayoutParams(
                (int) dp(a, 120), (int) dp(a, 56), Gravity.CENTER));
        root.addView(stage, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, (int) dp(a, 160)));
        return root;
    }

    static View skeleton(Activity a) {
        LinearLayout root = column(a);
        FrameLayout slot = new FrameLayout(a);
        Button load = new Button(a);
        load.setAllCaps(false);
        load.setText("Load");
        load.setOnClickListener(
                v -> {
                    Events.emit(Events.put(Events.event("click"), "id", "load"));
                    slot.removeAllViews();
                    slot.addView(new Shimmer(a), new FrameLayout.LayoutParams(
                            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
                    v.postDelayed(
                            () -> {
                                slot.removeAllViews();
                                TextView t = new TextView(a);
                                t.setText("Loaded content");
                                t.setTextSize(24);
                                slot.addView(t);
                                Events.emit(Events.event("skeleton_resolved"));
                            },
                            1500);
                });
        root.addView(load);
        root.addView(slot, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, (int) dp(a, 360)));
        return root;
    }

    static View shimmer(Activity a) {
        LinearLayout root = column(a);
        root.addView(button(a, "beside", "Beside"));
        FrameLayout slot = new FrameLayout(a);
        slot.addView(new Shimmer(a), new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        root.addView(slot, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, (int) dp(a, 360)));
        Button load = new Button(a);
        load.setAllCaps(false);
        load.setText("Load");
        load.setOnClickListener(
                v -> {
                    Events.emit(Events.put(Events.event("click"), "id", "load"));
                    v.postDelayed(
                            () -> {
                                slot.removeAllViews();
                                TextView t = new TextView(a);
                                t.setText("Loaded content");
                                t.setTextSize(24);
                                slot.addView(t);
                                Events.emit(Events.event("skeleton_resolved"));
                            },
                            300);
                });
        root.addView(load);
        return root;
    }

    static View sheets(Activity a) {
        FrameLayout root = new FrameLayout(a);
        LinearLayout buttons = column(a);
        root.addView(buttons, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.TOP));
        LinearLayout sheet = column(a);
        sheet.setBackgroundColor(0xFFE0E7FF);
        sheet.setPadding((int) dp(a, 16), (int) dp(a, 16), (int) dp(a, 16), (int) dp(a, 16));
        sheet.setVisibility(View.GONE);
        TextView title = new TextView(a);
        title.setTextSize(22);
        sheet.addView(title);
        Button close = new Button(a);
        close.setAllCaps(false);
        close.setText("Close sheet");
        close.setOnClickListener(
                v -> {
                    sheet.setVisibility(View.GONE);
                    Events.emit(Events.event("sheet_closed"));
                });
        sheet.addView(close);
        root.addView(sheet, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, (int) dp(a, 280), Gravity.BOTTOM));
        for (String kind : new String[] {"Sheet", "Quiet"}) {
            for (int delay : new int[] {0, 300, 600, 1000, 1250, 1500, -1}) {
                if (kind.equals("Quiet") && delay == 0) {
                    continue;
                }
                String label = kind + " " + (delay < 0 ? "nothing" : String.valueOf(delay));
                String id = label.toLowerCase().replace(' ', '_');
                TextView b;
                if (kind.equals("Sheet")) {
                    Button button = new Button(a);
                    button.setAllCaps(false);
                    b = button;
                } else {
                    b = new TextView(a);
                    b.setTextSize(16);
                    b.setPadding((int) dp(a, 16), (int) dp(a, 10), (int) dp(a, 16), (int) dp(a, 10));
                }
                b.setText(label);
                b.setOnClickListener(
                        v -> {
                            Events.emit(Events.put(Events.event("click"), "id", id));
                            if (delay < 0) {
                                return;
                            }
                            v.postDelayed(
                                    () -> {
                                        title.setText("Sheet after " + delay + " ms");
                                        sheet.setTranslationY(dp(a, 280));
                                        sheet.setVisibility(View.VISIBLE);
                                        sheet.animate().translationY(0).setDuration(250).start();
                                        Events.emit(Events.put(Events.put(Events.event("sheet_shown"), "delay", delay), "id", id));
                                    },
                                    delay);
                        });
                buttons.addView(b);
            }
        }
        return root;
    }

    private Ambient() {}
}
