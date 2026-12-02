package dev.phonedriver.testbed;

import android.app.Activity;
import android.text.TextUtils;
import android.util.TypedValue;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

/** A checkout in three languages: one label that German cuts short, one string German leaves in English, a brand. */
final class L10n {
    private L10n() {}

    static View screen(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        root.addView(text(a, a.getString(R.string.l10n_title), 24, false));
        root.addView(text(a, a.getString(R.string.l10n_brand), 16, false));
        TextView save = text(a, a.getString(R.string.l10n_save_card), 16, true);
        root.addView(save, new LinearLayout.LayoutParams(
                (int) TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, 150,
                        a.getResources().getDisplayMetrics()),
                ViewGroup.LayoutParams.WRAP_CONTENT));
        root.addView(button(a, a.getString(R.string.l10n_pay), "pay"));
        root.addView(button(a, a.getString(R.string.l10n_sign_out), "sign_out"));
        return root;
    }

    private static TextView text(Activity a, String s, int sp, boolean oneLine) {
        TextView t = new TextView(a);
        t.setText(s);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp);
        if (oneLine) {
            t.setSingleLine(true);
            t.setEllipsize(TextUtils.TruncateAt.END);
        }
        return t;
    }

    private static Button button(Activity a, String s, String name) {
        Button b = new Button(a);
        b.setText(s);
        b.setAllCaps(false);
        b.setOnClickListener(v -> Events.emit(Events.put(Events.event("click"), "id", name)));
        return b;
    }
}
