package dev.phonedriver.testbed;

import android.app.Activity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.EditText;
import android.widget.LinearLayout;

/** A draft field that keeps nothing: it has no id, so a rotation that recreates the activity empties it. */
final class Draft {
    private Draft() {}

    static View screen(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        EditText draft = new EditText(a);
        draft.setHint("Draft");
        draft.setSingleLine(true);
        root.addView(draft, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        return root;
    }
}
