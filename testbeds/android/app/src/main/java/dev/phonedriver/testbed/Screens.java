package dev.phonedriver.testbed;

import android.Manifest;
import android.animation.ValueAnimator;
import android.annotation.SuppressLint;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.hardware.biometrics.BiometricPrompt;
import android.os.Build;
import android.os.CancellationSignal;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.JavascriptInterface;
import android.webkit.WebView;
import android.widget.FrameLayout;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.Switch;
import android.widget.TextView;
import androidx.recyclerview.widget.ItemTouchHelper;
import androidx.recyclerview.widget.LinearLayoutManager;
import androidx.recyclerview.widget.RecyclerView;
import org.json.JSONArray;
import org.json.JSONObject;

final class Screens {
    /** `-Pgen=N` at build time: from build 2 on the Taps screen's switch is called "Night mode", as a release might rename it. */
    private static int generation(Context c) {
        int res = c.getResources().getIdentifier("gen", "string", c.getPackageName());
        try {
            return res == 0 ? 1 : Integer.parseInt(c.getString(res));
        } catch (NumberFormatException e) {
            return 1;
        }
    }

    static int id(Context c, String name) {
        return c.getResources().getIdentifier(name, "id", c.getPackageName());
    }

    private static float dp(View v, float px) {
        return px / v.getResources().getDisplayMetrics().density;
    }

    private static LinearLayout column(Context c) {
        LinearLayout l = new LinearLayout(c);
        l.setOrientation(LinearLayout.VERTICAL);
        return l;
    }

    @SuppressLint("ClickableViewAccessibility")
    static View taps(Activity a) {
        LinearLayout root = column(a);
        Switch toggle = new Switch(a);
        toggle.setId(id(a, "toggle"));
        toggle.setText(generation(a) >= 2 ? "Night mode" : "Dark theme");
        toggle.setTextSize(TypedValue.COMPLEX_UNIT_SP, 18);
        toggle.setOnCheckedChangeListener(
                (v, on) -> Events.emit(Events.put(Events.event("toggle"), "on", on)));
        root.addView(toggle, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        for (int row = 0; row < 6; row++) {
            LinearLayout line = new LinearLayout(a);
            line.setOrientation(LinearLayout.HORIZONTAL);
            for (int col = 0; col < 4; col++) {
                int n = row * 4 + col;
                String name = "b" + n;
                Button b = new Button(a);
                b.setId(id(a, name));
                b.setText(name);
                b.setAllCaps(false);
                b.setOnTouchListener(
                        (v, ev) -> {
                            if (ev.getActionMasked() == MotionEvent.ACTION_UP) {
                                JSONObject o = Events.event("tap");
                                Events.put(o, "id", name);
                                Events.put(o, "x_dp", dp(v, ev.getRawX()));
                                Events.put(o, "y_dp", dp(v, ev.getRawY()));
                                Events.emit(o);
                            }
                            return false;
                        });
                line.addView(b, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1f));
            }
            root.addView(line, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        }
        return Mutate.apply(a, root);
    }

    private static EditText field(Activity a, String name, int type, boolean multiline) {
        EditText e = new EditText(a);
        e.setId(id(a, name));
        e.setHint(name);
        e.setInputType(type);
        if (multiline) {
            e.setMinLines(3);
            e.setGravity(android.view.Gravity.TOP);
        }
        e.addTextChangedListener(
                new TextWatcher() {
                    @Override
                    public void beforeTextChanged(CharSequence s, int st, int c, int af) {}

                    @Override
                    public void onTextChanged(CharSequence s, int st, int b, int c) {}

                    @Override
                    public void afterTextChanged(Editable s) {
                        JSONObject o = Events.event("text");
                        Events.put(o, "field", name);
                        if (name.equals("password")) {
                            Events.put(o, "len", s.length());
                        } else {
                            Events.put(o, "value", s.toString());
                        }
                        Events.emit(o);
                    }
                });
        return e;
    }

    static View text(Activity a) {
        LinearLayout root = column(a);
        root.addView(field(a, "plain", InputType.TYPE_CLASS_TEXT, false));
        root.addView(field(a, "multiline",
                InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE, true));
        root.addView(field(a, "password",
                InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD, false));
        Button send = new Button(a);
        send.setId(id(a, "send"));
        send.setText("Send");
        send.setAllCaps(false);
        send.setOnClickListener(
                v -> Events.emit(Events.put(Events.event("click"), "id", "send")));
        android.widget.FrameLayout frame = new android.widget.FrameLayout(a);
        frame.addView(root);
        frame.addView(send, new android.widget.FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM));
        return frame;
    }

    /** Single-line fields whose keyboard action is Send, Search, Next and Done, and a Compose field that sends, for
     * comparing Enter as a key with the keyboard's own Enter. Each logs what its editor-action listener got (`editor`:
     * the action id and the key, if any), a `submit` when it reacts as an app that sends on its action or on the
     * Enter key does, each field taking focus, and the keyboard showing or hiding. `keep_field` is an app that sends on
     * its Send action only and reports every call to its listener handled. */
    static View enter(Activity a) {
        LinearLayout root = column(a);
        root.addView(editor(a, "send_field", android.view.inputmethod.EditorInfo.IME_ACTION_SEND));
        root.addView(editor(a, "search_field", android.view.inputmethod.EditorInfo.IME_ACTION_SEARCH));
        root.addView(editor(a, "next_field", android.view.inputmethod.EditorInfo.IME_ACTION_NEXT));
        root.addView(editor(a, "done_field", android.view.inputmethod.EditorInfo.IME_ACTION_DONE));
        root.addView(editor(a, "keep_field", android.view.inputmethod.EditorInfo.IME_ACTION_SEND));
        root.addView(ComposeScreen.sendField(a));
        if (Build.VERSION.SDK_INT >= 30) {
            boolean[] shown = {false};
            root.setOnApplyWindowInsetsListener((v, insets) -> {
                boolean now = insets.isVisible(android.view.WindowInsets.Type.ime());
                if (now != shown[0]) {
                    shown[0] = now;
                    Events.emit(Events.put(Events.event("ime"), "shown", now));
                }
                return insets;
            });
        }
        return root;
    }

    /** A focused field with a dialog over it: `behind_ask` raises a dialog with a button alone, `behind_name` one
     * whose own field takes focus. `beside_ask` and `beside_name` raise the same two at the foot of the screen,
     * without taking the touches outside them, so the field behind stays in the accessibility tree. Each field logs
     * its text, and the dialogs log {"ev":"behind_dialog"} as they show and close. */
    static View behind(Activity a) {
        LinearLayout root = column(a);
        EditText field = editor(a, "behind_field", android.view.inputmethod.EditorInfo.IME_ACTION_DONE);
        root.addView(field);
        for (String name : new String[] {"behind_ask", "behind_name", "beside_ask", "beside_name"}) {
            android.widget.Button open = new android.widget.Button(a);
            open.setText(name);
            open.setAllCaps(false);
            open.setOnClickListener(v -> {
                android.app.AlertDialog.Builder asked = new android.app.AlertDialog.Builder(a)
                        .setMessage(name).setPositiveButton("OK", null);
                EditText own = name.endsWith("_name")
                        ? editor(a, "dialog_field", android.view.inputmethod.EditorInfo.IME_ACTION_DONE)
                        : null;
                if (own != null) {
                    asked.setView(own);
                }
                android.app.AlertDialog dialog = asked.create();
                if (name.startsWith("beside")) {
                    android.view.Window window = dialog.getWindow();
                    window.addFlags(android.view.WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL);
                    window.clearFlags(android.view.WindowManager.LayoutParams.FLAG_DIM_BEHIND);
                    window.setGravity(android.view.Gravity.BOTTOM);
                }
                dialog.setOnDismissListener(d -> Events.emit(Events.put(Events.event("behind_dialog"), "shown", false)));
                dialog.show();
                Events.emit(Events.put(Events.event("behind_dialog"), "shown", true));
                if (own != null) {
                    own.post(own::requestFocus);
                }
            });
            root.addView(open);
        }
        field.post(field::requestFocus);
        return root;
    }

    /** Fields whose tap opens Settings' search in a task of its own, as another app coming up under a tap does
     * (decision D924): `leave_away` never gets focus from it, `leave_held` had focus before it. Logs
     * {"ev":"leaving"} and each field's text. */
    static View leaving(Activity a) {
        LinearLayout root = column(a);
        EditText away = editor(a, "leave_away", android.view.inputmethod.EditorInfo.IME_ACTION_DONE);
        EditText held = editor(a, "leave_held", android.view.inputmethod.EditorInfo.IME_ACTION_DONE);
        for (EditText field : new EditText[] {away, held}) {
            field.setOnTouchListener((v, m) -> {
                if (m.getActionMasked() == android.view.MotionEvent.ACTION_UP) {
                    Events.emit(Events.event("leaving"));
                    a.startActivity(new android.content.Intent("android.settings.APP_SEARCH_SETTINGS")
                            .addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK));
                }
                return true;
            });
            root.addView(field);
        }
        held.post(held::requestFocus);
        return root;
    }

    /** Fields whose tap brings up another window with a field of its own, which takes focus: `open_screen` an
     * activity (field `screen_field`), `open_sheet` a dialog at the foot (`sheet_field`), `open_picker` a dialog in
     * the middle (`picker_field`), `open_popup` one that lets touches through, so the tapped field stays in the
     * accessibility tree (`popup_field`), and `open_filled` such a one whose field holds "kept", with the caret
     * before it (`filled_field`). `open_next` moves focus to `next_field`, which holds "kept", in the same window.
     * `dead_field` holds text, and a tap on it brings up nothing and gives no field focus. */
    static View opens(Activity a) {
        LinearLayout root = column(a);
        for (String kind : new String[] {"screen", "sheet", "picker", "popup", "filled"}) {
            EditText open = editor(a, "open_" + kind, android.view.inputmethod.EditorInfo.IME_ACTION_DONE);
            open.setFocusable(false);
            open.setOnClickListener(v -> {
                if (kind.equals("screen")) {
                    a.startActivity(new android.content.Intent(a, SecondActivity.class).putExtra("field", "screen_field"));
                    return;
                }
                android.app.AlertDialog dialog = new android.app.AlertDialog.Builder(a).setMessage(kind).create();
                EditText own = editor(a, kind + "_field", android.view.inputmethod.EditorInfo.IME_ACTION_DONE);
                dialog.setView(own);
                android.view.Window window = dialog.getWindow();
                if (!kind.equals("picker")) {
                    window.setGravity(android.view.Gravity.BOTTOM);
                }
                if (kind.equals("popup") || kind.equals("filled")) {
                    window.addFlags(android.view.WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL);
                    window.clearFlags(android.view.WindowManager.LayoutParams.FLAG_DIM_BEHIND);
                }
                if (kind.equals("filled")) {
                    own.setText("kept");
                }
                dialog.show();
                own.post(own::requestFocus);
            });
            root.addView(open);
        }
        EditText next = editor(a, "next_field", android.view.inputmethod.EditorInfo.IME_ACTION_DONE);
        next.setText("kept");
        EditText forward = editor(a, "open_next", android.view.inputmethod.EditorInfo.IME_ACTION_DONE);
        forward.setFocusable(false);
        forward.setOnClickListener(v -> {
            next.requestFocus();
            next.setSelection(next.length());
        });
        root.addView(forward);
        root.addView(next);
        EditText dead = editor(a, "dead_field", android.view.inputmethod.EditorInfo.IME_ACTION_DONE);
        dead.setText("held");
        dead.setFocusable(false);
        root.addView(dead);
        return root;
    }

    /** A screen with a field, which takes focus, over two buttons, below the status bar. */
    static View opened(Activity a, String name) {
        LinearLayout root = column(a);
        root.setFitsSystemWindows(true);
        EditText field = editor(a, name, android.view.inputmethod.EditorInfo.IME_ACTION_DONE);
        root.addView(field);
        for (String label : new String[] {"Recent", "Nearby"}) {
            android.widget.Button button = new android.widget.Button(a);
            button.setText(label);
            root.addView(button);
        }
        field.post(field::requestFocus);
        return root;
    }

    private static EditText editor(Activity a, String name, int action) {
        EditText e = new EditText(a);
        e.setId(id(a, name));
        e.setHint(name);
        e.setSingleLine(true);
        e.setInputType(InputType.TYPE_CLASS_TEXT);
        e.setImeOptions(action);
        e.addTextChangedListener(
                new TextWatcher() {
                    @Override
                    public void beforeTextChanged(CharSequence s, int st, int c, int af) {}

                    @Override
                    public void onTextChanged(CharSequence s, int st, int b, int c) {}

                    @Override
                    public void afterTextChanged(Editable s) {
                        Events.emit(Events.put(Events.put(Events.event("text"), "field", name), "value", s.toString()));
                    }
                });
        e.setOnFocusChangeListener((v, has) -> {
            if (has) {
                Events.emit(Events.put(Events.event("focus"), "field", name));
            }
        });
        e.setOnEditorActionListener((v, actionId, ev) -> {
            JSONObject o = Events.put(Events.put(Events.event("editor"), "field", name), "action", actionId);
            if (ev != null) {
                Events.put(o, "key", ev.getKeyCode() + (ev.getAction() == android.view.KeyEvent.ACTION_DOWN ? " down" : " up"));
            }
            Events.emit(o);
            boolean enterDown = ev != null && ev.getKeyCode() == android.view.KeyEvent.KEYCODE_ENTER
                    && ev.getAction() == android.view.KeyEvent.ACTION_DOWN;
            boolean sends = action == android.view.inputmethod.EditorInfo.IME_ACTION_SEND
                    || action == android.view.inputmethod.EditorInfo.IME_ACTION_SEARCH;
            if (name.equals("keep_field")) {
                if (actionId == action) {
                    Events.emit(Events.put(Events.event("submit"), "field", name));
                }
                return true;
            }
            if (sends && (actionId == action || enterDown)) {
                Events.emit(Events.put(Events.event("submit"), "field", name));
                return true;
            }
            return false;
        });
        return e;
    }

    static View stubborn(Activity a) {
        LinearLayout root = column(a);
        EditText e = field(a, "stubborn", InputType.TYPE_CLASS_PHONE, false);
        e.setText("+1");
        e.setAccessibilityDelegate(
                new View.AccessibilityDelegate() {
                    @Override
                    public boolean performAccessibilityAction(View host, int action, android.os.Bundle args) {
                        if (action == android.view.accessibility.AccessibilityNodeInfo.ACTION_SET_TEXT) {
                            return false;
                        }
                        return super.performAccessibilityAction(host, action, args);
                    }
                });
        root.addView(e);
        return root;
    }

    static View icons(Activity a) {
        LinearLayout root = column(a);
        TextView title = new TextView(a);
        title.setText("Photo editor");
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 20);
        root.addView(title);
        LinearLayout bar = new LinearLayout(a);
        bar.setOrientation(LinearLayout.HORIZONTAL);
        String[] names = {"share", "edit", "delete", "camera", "crop"};
        int[] drawables = {
            android.R.drawable.ic_menu_share,
            android.R.drawable.ic_menu_edit,
            android.R.drawable.ic_menu_delete,
            android.R.drawable.ic_menu_camera,
            android.R.drawable.ic_menu_crop
        };
        for (int i = 0; i < names.length; i++) {
            String name = names[i];
            android.widget.ImageButton b = new android.widget.ImageButton(a);
            b.setId(id(a, name));
            b.setImageResource(drawables[i]);
            b.setOnClickListener(
                    v -> Events.emit(Events.put(Events.event("icon"), "name", name)));
            int size = (int) TypedValue.applyDimension(
                    TypedValue.COMPLEX_UNIT_DIP, 56, a.getResources().getDisplayMetrics());
            bar.addView(b, new LinearLayout.LayoutParams(size, size));
        }
        root.addView(bar);
        Button done = new Button(a);
        done.setText("Done");
        done.setAllCaps(false);
        done.setOnClickListener(
                v -> Events.emit(Events.put(Events.event("icon"), "name", "done")));
        root.addView(done);
        return root;
    }

    static View lateFocus(Activity a) {
        LinearLayout root = column(a);
        View f = field(a, "late", InputType.TYPE_CLASS_TEXT, false);
        root.addView(f);
        f.postDelayed(f::requestFocus, 700);
        return root;
    }

    @SuppressLint("ClickableViewAccessibility")
    /** Thirty cards a long press picks up and a drag moves; logs `reorder_pick` and `reorder_drop` with the card. */
    static View reorder(Activity a) {
        java.util.List<Integer> cards = new java.util.ArrayList<>();
        for (int i = 0; i < 30; i++) {
            cards.add(i);
        }
        RecyclerView rv = new RecyclerView(a);
        rv.setId(id(a, "cards"));
        rv.setLayoutManager(new LinearLayoutManager(a));
        RecyclerView.Adapter<RecyclerView.ViewHolder> adapter =
                new RecyclerView.Adapter<RecyclerView.ViewHolder>() {
                    @Override
                    public RecyclerView.ViewHolder onCreateViewHolder(ViewGroup p, int type) {
                        TextView t = new TextView(p.getContext());
                        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, 20);
                        t.setPadding(48, 36, 48, 36);
                        t.setBackgroundColor(0xFFFFFFFF);
                        t.setLayoutParams(new RecyclerView.LayoutParams(
                                ViewGroup.LayoutParams.MATCH_PARENT,
                                ViewGroup.LayoutParams.WRAP_CONTENT));
                        return new RecyclerView.ViewHolder(t) {};
                    }

                    @Override
                    public void onBindViewHolder(RecyclerView.ViewHolder h, int pos) {
                        ((TextView) h.itemView).setText("Card " + cards.get(pos));
                    }

                    @Override
                    public int getItemCount() {
                        return cards.size();
                    }
                };
        rv.setAdapter(adapter);
        new ItemTouchHelper(
                        new ItemTouchHelper.SimpleCallback(ItemTouchHelper.UP | ItemTouchHelper.DOWN, 0) {
                            @Override
                            public boolean onMove(
                                    RecyclerView r, RecyclerView.ViewHolder from, RecyclerView.ViewHolder to) {
                                int i = from.getBindingAdapterPosition();
                                int j = to.getBindingAdapterPosition();
                                cards.add(j, cards.remove(i));
                                adapter.notifyItemMoved(i, j);
                                return true;
                            }

                            @Override
                            public void onSwiped(RecyclerView.ViewHolder h, int direction) {}

                            @Override
                            public void onSelectedChanged(RecyclerView.ViewHolder h, int state) {
                                super.onSelectedChanged(h, state);
                                if (state == ItemTouchHelper.ACTION_STATE_DRAG && h != null) {
                                    int at = h.getBindingAdapterPosition();
                                    JSONObject o = Events.event("reorder_pick");
                                    Events.put(o, "card", cards.get(at));
                                    Events.put(o, "at", at);
                                    Events.emit(o);
                                }
                            }

                            @Override
                            public void clearView(RecyclerView r, RecyclerView.ViewHolder h) {
                                super.clearView(r, h);
                                int at = h.getBindingAdapterPosition();
                                JSONObject o = Events.event("reorder_drop");
                                Events.put(o, "card", at < 0 ? -1 : cards.get(at));
                                Events.put(o, "at", at);
                                Events.emit(o);
                            }
                        })
                .attachToRecyclerView(rv);
        rv.addOnScrollListener(
                new RecyclerView.OnScrollListener() {
                    @Override
                    public void onScrollStateChanged(RecyclerView r, int state) {
                        Events.emit(Events.put(Events.event("scroll_state"), "state", state));
                    }
                });
        return rv;
    }

    static View list(Activity a, int row) {
        RecyclerView rv = new RecyclerView(a);
        rv.setId(id(a, "rows"));
        LinearLayoutManager lm = new LinearLayoutManager(a);
        rv.setLayoutManager(lm);
        rv.setAdapter(
                new RecyclerView.Adapter<RecyclerView.ViewHolder>() {
                    @Override
                    public RecyclerView.ViewHolder onCreateViewHolder(ViewGroup p, int type) {
                        TextView t = new TextView(p.getContext());
                        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, 20);
                        t.setPadding(48, 36, 48, 36);
                        t.setLayoutParams(new RecyclerView.LayoutParams(
                                ViewGroup.LayoutParams.MATCH_PARENT,
                                ViewGroup.LayoutParams.WRAP_CONTENT));
                        return new RecyclerView.ViewHolder(t) {};
                    }

                    @Override
                    public void onBindViewHolder(RecyclerView.ViewHolder h, int pos) {
                        TextView row = (TextView) h.itemView;
                        row.setText("Row " + pos);
                        row.setOnTouchListener(
                                (v, ev) -> {
                                    if (ev.getActionMasked() == MotionEvent.ACTION_UP) {
                                        Events.emit(Events.put(Events.event("row"), "n", pos));
                                    }
                                    return ev.getActionMasked() == MotionEvent.ACTION_DOWN
                                            || ev.getActionMasked() == MotionEvent.ACTION_UP;
                                });
                    }

                    @Override
                    public int getItemCount() {
                        return 1000;
                    }
                });
        if (row >= 0) {
            lm.scrollToPositionWithOffset(row, 0);
        }
        rv.addOnScrollListener(
                new RecyclerView.OnScrollListener() {
                    @Override
                    public void onScrollStateChanged(RecyclerView r, int state) {
                        JSONObject o = Events.event("scroll_state");
                        Events.put(o, "state", state);
                        Events.put(o, "first", lm.findFirstVisibleItemPosition());
                        Events.put(o, "last", lm.findLastVisibleItemPosition());
                        Events.emit(o);
                        if (state == RecyclerView.SCROLL_STATE_IDLE) {
                            JSONObject i = Events.event("scroll");
                            Events.put(i, "first", lm.findFirstVisibleItemPosition());
                            Events.put(i, "last", lm.findLastVisibleItemPosition());
                            Events.emit(i);
                        }
                    }
                });
        return rv;
    }

    @SuppressLint("ClickableViewAccessibility")
    static View gestures(Activity a) {
        TextView surface = new TextView(a);
        surface.setId(id(a, "gesture_surface"));
        surface.setText("Gesture surface");
        surface.setGravity(android.view.Gravity.CENTER);
        surface.setOnTouchListener(
                (v, ev) -> {
                    JSONObject o = Events.event("touch");
                    Events.put(o, "action", MotionEvent.actionToString(ev.getActionMasked()));
                    Events.put(o, "t", ev.getEventTime());
                    float ox = ev.getRawX() - ev.getX();
                    float oy = ev.getRawY() - ev.getY();
                    JSONArray ptrs = new JSONArray();
                    for (int i = 0; i < ev.getPointerCount(); i++) {
                        JSONObject p = new JSONObject();
                        Events.put(p, "id", ev.getPointerId(i));
                        Events.put(p, "x_dp", dp(v, ev.getX(i) + ox));
                        Events.put(p, "y_dp", dp(v, ev.getY(i) + oy));
                        ptrs.put(p);
                    }
                    Events.put(o, "ptrs", ptrs);
                    Events.put(o, "index", ev.getActionIndex());
                    Events.emit(o);
                    return true;
                });
        return surface;
    }

    static View busy(Activity a) {
        LinearLayout root = column(a);
        root.setGravity(android.view.Gravity.CENTER);
        ProgressBar bar = new ProgressBar(a);
        bar.setId(id(a, "busy_progress"));
        bar.setIndeterminate(true);
        root.addView(bar);
        TextView spinner = new TextView(a);
        spinner.setText("Spinning");
        spinner.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
        ValueAnimator anim = ValueAnimator.ofFloat(0f, 360f);
        anim.setDuration(1000);
        anim.setRepeatCount(ValueAnimator.INFINITE);
        anim.setInterpolator(new android.view.animation.LinearInterpolator());
        anim.addUpdateListener(x -> spinner.setRotation((float) x.getAnimatedValue()));
        root.addOnAttachStateChangeListener(
                new View.OnAttachStateChangeListener() {
                    @Override
                    public void onViewAttachedToWindow(View v) {
                        anim.start();
                    }

                    @Override
                    public void onViewDetachedFromWindow(View v) {
                        anim.cancel();
                    }
                });
        root.addView(spinner);
        TextView ticker = new TextView(a);
        ticker.setId(id(a, "ticker"));
        ticker.setTextSize(TypedValue.COMPLEX_UNIT_SP, 10);
        ticker.setGravity(android.view.Gravity.CENTER);
        float density = a.getResources().getDisplayMetrics().density;
        root.addView(ticker, new LinearLayout.LayoutParams((int) (40 * density), (int) (20 * density)));
        android.os.Handler tick = new android.os.Handler(android.os.Looper.getMainLooper());
        int[] n = {0};
        Runnable step = new Runnable() {
            @Override
            public void run() {
                ticker.setText("t" + (n[0]++ % 100));
                tick.postDelayed(this, 100);
            }
        };
        root.addOnAttachStateChangeListener(
                new View.OnAttachStateChangeListener() {
                    @Override
                    public void onViewAttachedToWindow(View v) {
                        tick.post(step);
                    }

                    @Override
                    public void onViewDetachedFromWindow(View v) {
                        tick.removeCallbacks(step);
                    }
                });
        return root;
    }

    private static Button flat(Activity a, String name, String label) {
        Button b = new Button(a);
        b.setId(id(a, name));
        b.setText(label);
        b.setAllCaps(false);
        b.setBackground(null);
        return b;
    }

    private static void flash(View area) {
        android.os.Handler h = new android.os.Handler(android.os.Looper.getMainLooper());
        int[] n = {0};
        Runnable step = new Runnable() {
            @Override
            public void run() {
                if (n[0] == 150) {
                    area.setBackgroundColor(0xFFE0E0E0);
                    Events.emit(Events.event("flash_end"));
                    return;
                }
                area.setBackgroundColor(n[0]++ % 2 == 0 ? 0xFF000000 : 0xFFFFFFFF);
                h.postDelayed(this, 80);
            }
        };
        Events.emit(Events.event("flash_start"));
        h.post(step);
    }

    static View settle(Activity a) {
        LinearLayout root = column(a);
        Button slow = flat(a, "slow_open", "Slow open");
        slow.setOnClickListener(
                v -> {
                    Events.emit(Events.put(Events.event("click"), "id", "slow_open"));
                    v.postDelayed(() -> a.startActivity(
                            new android.content.Intent(a, SecondActivity.class)), 400);
                });
        Button open = flat(a, "open_second", "Open second");
        open.setOnClickListener(
                v -> {
                    Events.emit(Events.put(Events.event("click"), "id", "open_second"));
                    a.startActivity(new android.content.Intent(a, SecondActivity.class));
                });
        Button nothing = flat(a, "nothing", "Do nothing");
        nothing.setOnClickListener(
                v -> Events.emit(Events.put(Events.event("click"), "id", "nothing")));
        Button animate = flat(a, "animate", "Animate");
        View box = new View(a);
        box.setId(id(a, "animation_box"));
        box.setBackgroundColor(0xFF3366CC);
        box.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        float density = a.getResources().getDisplayMetrics().density;
        animate.setOnClickListener(
                v -> {
                    Events.emit(Events.put(Events.event("click"), "id", "animate"));
                    ValueAnimator anim = ValueAnimator.ofFloat(0f, 140f * density);
                    anim.setDuration(400);
                    anim.addUpdateListener(x -> box.setTranslationX((float) x.getAnimatedValue()));
                    anim.addListener(
                            new android.animation.AnimatorListenerAdapter() {
                                @Override
                                public void onAnimationEnd(android.animation.Animator x) {
                                    box.setTranslationX(0);
                                    Events.emit(Events.event("animate_end"));
                                }
                            });
                    anim.start();
                });
        root.addView(slow);
        root.addView(open);
        root.addView(nothing);
        root.addView(animate);
        root.addView(box, new LinearLayout.LayoutParams((int) (160 * density), (int) (160 * density)));
        Button flash = flat(a, "flash", "Flash");
        View area = new View(a);
        area.setId(id(a, "flash_area"));
        area.setBackgroundColor(0xFFE0E0E0);
        area.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        flash.setOnClickListener(v -> flash(area));
        root.addView(flash);
        root.addView(area, new LinearLayout.LayoutParams((int) (200 * density), (int) (200 * density)));
        return root;
    }

    static View hollow(Activity a, View anchor) {
        View panel = new View(a);
        anchor.post(() -> {
            android.view.WindowManager.LayoutParams lp = new android.view.WindowManager.LayoutParams(
                    200, 200, android.view.WindowManager.LayoutParams.TYPE_APPLICATION_PANEL,
                    android.view.WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE, android.graphics.PixelFormat.TRANSLUCENT);
            lp.token = anchor.getWindowToken();
            a.getWindowManager().addView(panel, lp);
        });
        return panel;
    }

    static View waiting(Activity a) {
        LinearLayout root = column(a);
        TextView loading = new TextView(a);
        loading.setText("Loading");
        loading.setTextSize(TypedValue.COMPLEX_UNIT_SP, 20);
        root.addView(loading);
        TextView revealed = new TextView(a);
        revealed.setText("Revealed");
        revealed.setTextSize(TypedValue.COMPLEX_UNIT_SP, 20);
        revealed.setVisibility(View.GONE);
        root.addView(revealed);
        Button reveal = flat(a, "reveal", "Reveal");
        reveal.setOnClickListener(
                v -> v.postDelayed(
                        () -> {
                            revealed.setVisibility(View.VISIBLE);
                            Events.emit(Events.event("revealed"));
                        },
                        1500));
        root.addView(reveal);
        Button hide = flat(a, "hide", "Hide spinner");
        hide.setOnClickListener(
                v -> v.postDelayed(
                        () -> {
                            loading.setVisibility(View.GONE);
                            Events.emit(Events.event("loading_hidden"));
                        },
                        1000));
        root.addView(hide);
        return root;
    }

    static View secure(Activity a) {
        TextView t = new TextView(a);
        t.setId(id(a, "secret_label"));
        t.setText("SECRET code 123456");
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, 24);
        t.setGravity(android.view.Gravity.CENTER);
        return t;
    }

    /** A button that asks for a fingerprint with the system's own prompt, as an app does before a payment. */
    static View biometric(Activity a) {
        LinearLayout root = column(a);
        TextView result = new TextView(a);
        result.setId(id(a, "biometric_result"));
        result.setText("Not asked");
        result.setTextSize(TypedValue.COMPLEX_UNIT_SP, 18);
        Button ask = new Button(a);
        ask.setId(id(a, "biometric_ask"));
        ask.setText("Confirm with fingerprint");
        ask.setAllCaps(false);
        ask.setOnClickListener(v -> {
            if (Build.VERSION.SDK_INT < 28) {
                result.setText("No prompt before Android 9");
                return;
            }
            BiometricPrompt prompt = new BiometricPrompt.Builder(a)
                    .setTitle("Confirm payment")
                    .setSubtitle("Pad thai, $12.00")
                    .setNegativeButton("Use password", a.getMainExecutor(), (d, which) -> {
                        result.setText("Password asked");
                        Events.emit(Events.put(Events.event("biometric"), "result", "negative"));
                    })
                    .build();
            prompt.authenticate(
                    new CancellationSignal(),
                    a.getMainExecutor(),
                    new BiometricPrompt.AuthenticationCallback() {
                        @Override
                        public void onAuthenticationSucceeded(BiometricPrompt.AuthenticationResult r) {
                            result.setText("Payment confirmed");
                            Events.emit(Events.put(Events.event("biometric"), "result", "succeeded"));
                        }

                        @Override
                        public void onAuthenticationFailed() {
                            result.setText("Finger not recognized");
                            Events.emit(Events.put(Events.event("biometric"), "result", "failed"));
                        }

                        @Override
                        public void onAuthenticationError(int code, CharSequence message) {
                            result.setText("Error: " + message);
                            Events.emit(Events.put(
                                    Events.put(Events.event("biometric"), "result", "error"), "code", code));
                        }
                    });
        });
        root.addView(ask);
        root.addView(result);
        return root;
    }

    /** Buttons with others laid over them: "Chat" over the middle of "Order 12", "Upgrade" over the whole of "Save". */
    static View overlay(Activity a) {
        FrameLayout root = new FrameLayout(a);
        for (int i = 0; i < 3; i++) {
            over(a, root, "Order " + (11 + i), 0, 40 + 120 * i, 0, 100);
        }
        over(a, root, "Chat", 90, 180, 90, 60);
        over(a, root, "Save", 90, 440, 90, 50);
        over(a, root, "Upgrade", 0, 425, 0, 80);
        return root;
    }

    private static void over(Activity a, FrameLayout root, String name, int left, int top, int right, int height) {
        Button button = new Button(a);
        button.setText(name);
        button.setAllCaps(false);
        button.setOnClickListener(v -> Events.emit(Events.put(Events.event("overlay"), "name", name)));
        float d = a.getResources().getDisplayMetrics().density;
        FrameLayout.LayoutParams p = new FrameLayout.LayoutParams(-1, (int) (height * d));
        p.setMargins((int) (left * d), (int) (top * d), (int) (right * d), 0);
        root.addView(button, p);
    }

    static View checkout(Activity a) {
        LinearLayout root = column(a);
        for (String line : new String[] {"2 x Pad thai", "Deliver to 12 Elm St", "Total $12.00"}) {
            TextView t = new TextView(a);
            t.setText(line);
            t.setTextSize(TypedValue.COMPLEX_UNIT_SP, 18);
            root.addView(t);
        }
        Button back = new Button(a);
        back.setText("Back to menu");
        back.setAllCaps(false);
        back.setOnClickListener(v -> Events.emit(Events.put(Events.event("click"), "id", "back")));
        root.addView(back);
        Button order = new Button(a);
        order.setText("Place order \u00b7 $12.00");
        order.setAllCaps(false);
        order.setOnClickListener(
                v -> Events.emit(Events.put(Events.event("order"), "total", "12.00")));
        root.addView(order);
        return root;
    }

    static View dialogs(Activity a) {
        LinearLayout root = column(a);
        Button open = new Button(a);
        open.setId(id(a, "open_dialog"));
        open.setText("Open dialog");
        open.setAllCaps(false);
        open.setOnClickListener(
                v -> new AlertDialog.Builder(a)
                        .setTitle("Delete conversation?")
                        .setMessage("This cannot be undone.")
                        .setPositiveButton("Delete", (d, w) -> dialogResult("delete"))
                        .setNegativeButton("Cancel", (d, w) -> dialogResult("cancel"))
                        .show());
        Button ask = new Button(a);
        ask.setId(id(a, "ask_permission"));
        ask.setText("Ask permission");
        ask.setAllCaps(false);
        ask.setOnClickListener(
                v -> a.requestPermissions(new String[] {Manifest.permission.READ_CONTACTS}, 1));
        root.addView(open);
        root.addView(ask);
        return root;
    }

    private static void dialogResult(String button) {
        Events.emit(Events.put(Events.event("dialog"), "button", button));
    }

    static final class WebBridge {
        @JavascriptInterface
        public void log(String json) {
            Events.emitRaw(json);
        }
    }

    @SuppressLint({"SetJavaScriptEnabled", "JavascriptInterface"})
    static View web(Activity a) {
        return web(a, true);
    }

    /** A page that scrolls under a fixed bar, with a field in the open, under the keyboard and under the bar; `#top` adds a fixed top bar with a field under it. */
    @SuppressLint({"SetJavaScriptEnabled", "JavascriptInterface"})
    static View webBars(Activity a, String variant) {
        WebView w = new WebView(a);
        w.getSettings().setJavaScriptEnabled(true);
        w.addJavascriptInterface(new WebBridge(), "Testbed");
        w.loadUrl("file:///android_asset/bars.html" + variant);
        return w;
    }

    @SuppressLint({"SetJavaScriptEnabled", "JavascriptInterface"})
    static View web(Activity a, boolean accessible) {
        WebView w = accessible
                ? new WebView(a)
                : new WebView(a) {
                    @Override
                    public android.view.accessibility.AccessibilityNodeProvider
                            getAccessibilityNodeProvider() {
                        return null;
                    }
                };
        w.setId(id(a, "web"));
        w.getSettings().setJavaScriptEnabled(true);
        w.addJavascriptInterface(new WebBridge(), "Testbed");
        w.loadUrl("file:///android_asset/form.html");
        return w;
    }

    private Screens() {}
}
