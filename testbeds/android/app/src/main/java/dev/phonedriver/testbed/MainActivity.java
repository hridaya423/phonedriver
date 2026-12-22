package dev.phonedriver.testbed;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;

public final class MainActivity extends androidx.activity.ComponentActivity {
    private static final String[] TABS = {
        "taps", "text", "list", "gestures", "busy", "secure", "dialogs", "web", "settle", "wait", "compose", "checkout", "form", "signup", "shop", "relay", "relaylog", "drain", "loop", "carousel", "shimmer", "l10n", "draft", "register", "drawn", "faint", "hold", "departures", "until"
    };

    private FrameLayout content;
    private View tabs;
    private String current;
    private View panel;
    private boolean touches;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setOnApplyWindowInsetsListener(
                (v, insets) -> {
                    if ("edgebars".equals(current)) {
                        v.setPadding(0, 0, 0, 0);
                        return insets;
                    }
                    v.setPadding(
                            insets.getSystemWindowInsetLeft(),
                            insets.getSystemWindowInsetTop(),
                            insets.getSystemWindowInsetRight(),
                            insets.getSystemWindowInsetBottom());
                    return WindowInsets.CONSUMED;
                });

        HorizontalScrollView scroller = new HorizontalScrollView(this);
        scroller.setHorizontalScrollBarEnabled(false);
        LinearLayout bar = new LinearLayout(this);
        bar.setOrientation(LinearLayout.HORIZONTAL);
        for (String tab : TABS) {
            Button b = new Button(this);
            b.setText(label(tab));
            b.setAllCaps(false);
            b.setOnClickListener(v -> select(tab, -1));
            bar.addView(b);
        }
        scroller.addView(bar);
        tabs = scroller;
        root.addView(scroller, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        content = new FrameLayout(this);
        root.addView(content, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        setContentView(root);
        notifyFrom(getIntent());
        Mutate.mode = getIntent() == null ? null : getIntent().getStringExtra("mutate");
        Qr.fromIntent(getIntent());
        Tone.fromIntent(getIntent());
        touches = touchesFrom(getIntent());
        turnFrom(getIntent());
        product(getIntent());
        Peer.listenOn(getIntent());
        select(tabFrom(getIntent()), rowFrom(getIntent()));
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(code, permissions, results);
        boolean granted = results.length > 0 && results[0] == android.content.pm.PackageManager.PERMISSION_GRANTED;
        Events.emit(Events.put(Events.event("permission"), "granted", granted));
    }

    @Override
    public boolean dispatchTouchEvent(android.view.MotionEvent e) {
        int a = e.getActionMasked();
        if (current != null && (current.startsWith("edge") || touches)
                && (a == android.view.MotionEvent.ACTION_DOWN || a == android.view.MotionEvent.ACTION_UP
                        || a == android.view.MotionEvent.ACTION_CANCEL)) {
            String what = a == android.view.MotionEvent.ACTION_DOWN ? "down"
                    : a == android.view.MotionEvent.ACTION_UP ? "up" : "cancel";
            View s = current.startsWith("edge") ? scroller(content) : tabs;
            Events.emit(Events.put(Events.put(Events.put(Events.put(Events.put(Events.event("touch"), "a", what),
                    "x", Math.round(e.getRawX())), "y", Math.round(e.getRawY())),
                    "sx", s == null ? 0 : s.getScrollX()), "sy", s == null ? 0 : s.getScrollY()));
        }
        return super.dispatchTouchEvent(e);
    }

    /** In a debug build every key event the window receives is logged, so a test counts presses and repeats. */
    @Override
    public boolean dispatchKeyEvent(android.view.KeyEvent e) {
        if ((getApplicationInfo().flags & android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
            Events.emit(Events.put(Events.put(Events.put(Events.put(Events.put(Events.put(Events.event("key"),
                    "a", e.getAction() == android.view.KeyEvent.ACTION_DOWN ? "down" : "up"),
                    "code", e.getKeyCode()), "rep", e.getRepeatCount()), "t", e.getEventTime()),
                    "dt", e.getDownTime()), "fl", Integer.toHexString(e.getFlags())));
        }
        return super.dispatchKeyEvent(e);
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        notifyFrom(intent);
        Mutate.mode = intent == null ? null : intent.getStringExtra("mutate");
        Qr.fromIntent(intent);
        Tone.fromIntent(intent);
        touches = touchesFrom(intent);
        turnFrom(intent);
        product(intent);
        Peer.listenOn(intent);
        select(tabFrom(intent), rowFrom(intent));
    }

    /** `dev.phonedriver.testbed://product/<id>`: the planted crash, an id that is not a number (or none) throws. */
    private static void product(Intent intent) {
        Uri u = intent == null ? null : intent.getData();
        if (u == null || !"product".equals(u.getHost())) {
            return;
        }
        long id = Long.parseLong(u.getPathSegments().get(0));
        Events.emit(Events.put(Events.event("product"), "id", id));
    }

    private void notifyFrom(Intent intent) {
        String text = intent == null ? null : intent.getStringExtra("notify");
        if (text == null) {
            return;
        }
        NotificationManager nm = getSystemService(NotificationManager.class);
        boolean headsUp = intent.getBooleanExtra("headsup", false);
        String channel = headsUp ? "testbed-high" : "testbed";
        nm.createNotificationChannel(
                new NotificationChannel(
                        channel,
                        "Testbed",
                        headsUp
                                ? NotificationManager.IMPORTANCE_HIGH
                                : NotificationManager.IMPORTANCE_DEFAULT));
        String tag = intent.getStringExtra("notify_tag");
        String title = intent.getStringExtra("notify_title");
        Notification built = new Notification.Builder(this, channel)
                .setSmallIcon(android.R.drawable.ic_dialog_info)
                .setContentTitle(title == null ? "phonedriver" : title)
                .setContentText(text)
                .setStyle(new Notification.BigTextStyle().bigText(text))
                .build();
        String opPackage = intent.getStringExtra("notify_as");
        if (opPackage == null) {
            nm.notify(tag, 1, built);
        } else {
            postAs(opPackage, tag, built);
        }
    }

    // Android 8 and 9 do not check a post's `opPkg`, and no public call sets it.
    private void postAs(String opPackage, String tag, Notification notification) {
        try {
            Object service = NotificationManager.class.getMethod("getService").invoke(null);
            Class.forName("android.app.INotificationManager")
                    .getMethod("enqueueNotificationWithTag", String.class, String.class, String.class,
                            int.class, Notification.class, int.class)
                    .invoke(service, getPackageName(), opPackage, tag, 1, notification,
                            android.os.Process.myUid() / 100000);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    /** `?turn=side` on a deep link holds the testbed on its side while it is in front, with no system setting changed,
     * for a phone whose settings are its owner's. A link without it gives the choice back to the system. */
    private void turnFrom(Intent intent) {
        Uri u = intent == null ? null : intent.getData();
        boolean side = u != null && "side".equals(u.getQueryParameter("turn"));
        setRequestedOrientation(side
                ? android.content.pm.ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
                : android.content.pm.ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED);
    }

    /** `?touches=1` on a deep link logs touches, with the scroll offset of the tab row, on screens other than the edges. */
    private static boolean touchesFrom(Intent intent) {
        Uri u = intent == null ? null : intent.getData();
        return u != null && "1".equals(u.getQueryParameter("touches"));
    }

    private static View scroller(View v) {
        if (v instanceof android.widget.ScrollView || v instanceof HorizontalScrollView) {
            return v;
        }
        if (v instanceof ViewGroup) {
            ViewGroup g = (ViewGroup) v;
            for (int i = 0; i < g.getChildCount(); i++) {
                View s = scroller(g.getChildAt(i));
                if (s != null) {
                    return s;
                }
            }
        }
        return null;
    }

    private static String tabFrom(Intent intent) {
        if (rowFrom(intent) >= 0) {
            return "list";
        }
        String t = intent == null ? null : intent.getStringExtra("tab");
        Uri u = intent == null ? null : intent.getData();
        if (t == null && u != null && "tab".equals(u.getHost()) && !u.getPathSegments().isEmpty()) {
            t = u.getPathSegments().get(0);
        }
        return t == null ? "taps" : t;
    }

    private static int rowFrom(Intent intent) {
        Uri u = intent == null ? null : intent.getData();
        if (u == null || !"list".equals(u.getHost()) || u.getPathSegments().isEmpty()) {
            return -1;
        }
        try {
            return Integer.parseInt(u.getPathSegments().get(0));
        } catch (NumberFormatException e) {
            return -1;
        }
    }

    static String label(String tab) {
        return Character.toUpperCase(tab.charAt(0)) + tab.substring(1);
    }

    private void select(String tab, int row) {
        if (tab.equals(current) && row < 0) {
            return;
        }
        current = tab;
        if (panel != null) {
            if (panel.isAttachedToWindow()) {
                getWindowManager().removeView(panel);
            }
            panel = null;
        }
        getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE);
        content.removeAllViews();
        tabs.setVisibility(tab.startsWith("edge") ? View.GONE : View.VISIBLE);
        View screen;
        switch (tab) {
            case "text": screen = Screens.text(this); break;
            case "enter": screen = Screens.enter(this); break;
            case "leaving": screen = Screens.leaving(this); break;
            case "behind": screen = Screens.behind(this); break;
            case "opens": screen = Screens.opens(this); break;
            case "list": screen = Screens.list(this, row); break;
            case "reorder": screen = Screens.reorder(this); break;
            case "gestures": screen = Screens.gestures(this); break;
            case "busy": screen = Screens.busy(this); break;
            case "secure":
                getWindow().setFlags(
                        WindowManager.LayoutParams.FLAG_SECURE,
                        WindowManager.LayoutParams.FLAG_SECURE);
                screen = Screens.secure(this);
                break;
            case "dialogs": screen = Screens.dialogs(this); break;
            case "biometric": screen = Screens.biometric(this); break;
            case "web": screen = Screens.web(this); break;
            case "webopaque": screen = Screens.web(this, false); break;
            case "webbars": screen = Screens.webBars(this, ""); break;
            case "webtopbar": screen = Screens.webBars(this, "#top"); break;
            case "webtopscrolled": screen = Screens.webBars(this, "#top-scrolled"); break;
            case "settle": screen = Screens.settle(this); break;
            case "wait": screen = Screens.waiting(this); break;
            case "checkout": screen = Screens.checkout(this); break;
            case "overlay": screen = Screens.overlay(this); break;
            case "signup": screen = Buggy.signup(this); break;
            case "register": screen = Register.screen(this); break;
            case "drawn": screen = Drawn.screen(this); break;
            case "faint": screen = Drawn.faint(this); break;
            case "departures": screen = Departures.screen(this, getIntent()); break;
            case "hold": screen = Hold.screen(this); break;
            case "shop": screen = Buggy.shop(this); break;
            case "feedback": screen = Buggy.feedback(this); break;
            case "hang": screen = Buggy.hang(this); break;
            case "relay": screen = Buggy.relay(this, true); break;
            case "relaylog": screen = Buggy.relay(this, false); break;
            case "drain": screen = Buggy.drain(this); break;
            case "loop": screen = Ambient.loop(this); break;
            case "carousel": screen = Ambient.carousel(this); break;
            case "shimmer": screen = Ambient.shimmer(this); break;
            case "skeleton": screen = Ambient.skeleton(this); break;
            case "sheets": screen = Ambient.sheets(this); break;
            case "net": screen = Net.screen(this); break;
            case "qr": screen = Qr.screen(this); break;
            case "scan": screen = Scan.screen(this); break;
            case "map": screen = MapScreen.screen(this); break;
            case "reach": screen = Reach.screen(this); break;
            case "tone": screen = Tone.screen(this); break;
            case "peer": screen = Peer.screen(this); break;
            case "nochange": screen = NoChange.screen(this); break;
            case "until": screen = Until.screen(this); break;
            case "release": screen = Release.screen(this); break;
            case "perf": screen = Perf.screen(this); break;
            case "ghost": screen = Ghost.screen(this); break;
            case "storage": screen = Storage.screen(this); break;
            case "tree": screen = TreeScreen.screen(this); break;
            case "treesecure":
                getWindow().setFlags(
                        WindowManager.LayoutParams.FLAG_SECURE,
                        WindowManager.LayoutParams.FLAG_SECURE);
                screen = TreeScreen.screen(this);
                break;
            case "treeweb": screen = TreeScreen.web(this); break;
            case "treecompose": screen = ComposeScreen.later(this); break;
            case "l10n": screen = L10n.screen(this); break;
            case "draft": screen = Draft.screen(this); break;
            case "compose": screen = ComposeScreen.create(this); break;
            case "layout": screen = getLayoutInflater().inflate(R.layout.sight_views, null); break;
            case "latefocus": screen = Screens.lateFocus(this); break;
            case "pickers": screen = Pickers.screen(this); break;
            case "form": screen = Forms.screen(this); break;
            case "stubborn": screen = Screens.stubborn(this); break;
            case "icons": screen = Screens.icons(this); break;
            case "edgeleft": screen = Edges.screen(this, "left"); break;
            case "edgeright": screen = Edges.screen(this, "right"); break;
            case "edgetop": screen = Edges.screen(this, "top"); break;
            case "edgebottom": screen = Edges.screen(this, "bottom"); break;
            case "edgebars": screen = Edges.bars(this); break;
            case "hollow":
                screen = new View(this);
                panel = Screens.hollow(this, content);
                break;
            default: screen = Screens.taps(this); break;
        }
        content.addView(screen, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT,
                Gravity.TOP));
        ((View) content.getParent()).requestApplyInsets();
        Events.emit(Events.put(Events.event("tab"), "name", tab));
    }
}
