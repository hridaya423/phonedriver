package dev.phonedriver.testbed;

import android.app.Activity;
import android.content.Context;
import android.view.View;
import android.view.ViewGroup;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityNodeInfo;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;

final class TreeScreen {
    private static final long LATER_MS = 3000;
    private static final long GHOST_MS = 9000;

    private static void log(String what, int n) {
        Events.emit(Events.put(Events.put(Events.put(Events.event("tree"), "what", what), "n", n),
                "t", android.os.SystemClock.uptimeMillis()));
    }

    private static final class Mute extends FrameLayout {
        Mute(Context c) {
            super(c);
        }

        @Override
        public boolean requestSendAccessibilityEvent(View child, AccessibilityEvent event) {
            return false;
        }

        @Override
        public void notifySubtreeAccessibilityStateChanged(View child, View source, int changeType) {}
    }

    private static final class Ghost extends View {
        int n;

        Ghost(Context c) {
            super(c);
            setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_YES);
            setBackgroundColor(0xFFCFD8DC);
        }

        @Override
        public void onInitializeAccessibilityNodeInfo(AccessibilityNodeInfo info) {
            super.onInitializeAccessibilityNodeInfo(info);
            info.setContentDescription("Ghost " + n);
        }
    }

    private static Button button(Activity a, String label, Runnable run) {
        Button b = new Button(a);
        b.setAllCaps(false);
        b.setText(label);
        b.setOnClickListener(v -> run.run());
        return b;
    }

    static View screen(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);

        TextView grown = new TextView(a);
        grown.setText("Grown 0");
        int[] g = {0};
        root.addView(button(a, "Grow", () -> {
            g[0]++;
            StringBuilder s = new StringBuilder("Grown " + g[0]);
            for (int i = 0; i < g[0]; i++) {
                s.append("\nline ").append(i);
            }
            grown.setText(s);
            log("grow", g[0]);
        }));

        Mute mute = new Mute(a);
        TextView muted = new TextView(a);
        muted.setText("Muted 0");
        mute.addView(muted);
        int[] m = {0};
        root.addView(button(a, "Mute change", () -> {
            m[0]++;
            muted.postDelayed(() -> {
                muted.setText("Muted " + m[0]);
                log("mute", m[0]);
            }, LATER_MS);
        }));

        TextView silent = new TextView(a);
        silent.setText("Silent 0");
        int[] s = {0};
        root.addView(button(a, "Silent change", () -> {
            s[0]++;
            silent.postDelayed(() -> {
                silent.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
                silent.setText("Silent " + s[0]);
                silent.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_AUTO);
                log("silent", s[0]);
            }, LATER_MS);
        }));

        Ghost ghost = new Ghost(a);
        root.addView(button(a, "Ghost later", () -> ghost.postDelayed(() -> {
            ghost.n++;
            log("ghost", ghost.n);
        }, GHOST_MS)));

        TextView slider = new TextView(a);
        slider.setText("Slider");
        int[] x = {0};
        root.addView(button(a, "Slide later", () -> slider.postDelayed(() -> {
            x[0] = x[0] == 0 ? 120 : 0;
            slider.setTranslationX(x[0] * a.getResources().getDisplayMetrics().density);
            log("slide", x[0]);
        }, LATER_MS)));

        int height = (int) (48 * a.getResources().getDisplayMetrics().density);
        ViewGroup.LayoutParams row = new ViewGroup.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT);
        root.addView(grown, row);
        root.addView(mute);
        root.addView(silent, new ViewGroup.LayoutParams(row));
        root.addView(ghost, new ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, height));
        root.addView(slider, new ViewGroup.LayoutParams(row));
        TextView below = new TextView(a);
        below.setText("Below everything");
        root.addView(below);
        android.widget.EditText field = new android.widget.EditText(a);
        field.setHint("Tree field");
        field.setSingleLine(true);
        root.addView(field);
        return root;
    }

    @android.annotation.SuppressLint("SetJavaScriptEnabled")
    static View web(Activity a) {
        android.webkit.WebView w = new android.webkit.WebView(a);
        w.getSettings().setJavaScriptEnabled(true);
        w.addJavascriptInterface(new Object() {
            @android.webkit.JavascriptInterface
            public void changed(int n) {
                log("web", n);
            }
        }, "Testbed");
        w.loadData("<meta name=viewport content='width=device-width'><button onclick='setTimeout(()=>{n++;"
                + "document.getElementById(\"v\").textContent=\"Webbed \"+n;Testbed.changed(n)},3000)'>Web later</button>"
                + "<p id=v>Webbed 0</p><script>var n=0</script>", "text/html", "utf-8");
        return w;
    }

    private TreeScreen() {}
}
