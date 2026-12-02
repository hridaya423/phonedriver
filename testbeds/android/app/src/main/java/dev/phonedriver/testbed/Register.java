package dev.phonedriver.testbed;

import android.app.Activity;
import android.text.InputType;
import android.util.TypedValue;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;

/** A sign-up form that logs each field exactly as it arrived, valid or not, for the persona runs to be counted against. */
final class Register {
    private Register() {}

    private static EditText field(Activity a, String hint, int type) {
        EditText e = new EditText(a);
        e.setHint(hint);
        e.setInputType(InputType.TYPE_CLASS_TEXT | type);
        return e;
    }

    static View screen(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(32, 32, 32, 32);
        TextView title = new TextView(a);
        title.setText("Register");
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 22);
        EditText name = field(a, "Full name", InputType.TYPE_TEXT_VARIATION_PERSON_NAME);
        EditText email = field(a, "Email", InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS);
        EditText birthday = field(a, "Birthday", 0);
        EditText bio = field(a, "About you", InputType.TYPE_TEXT_FLAG_MULTI_LINE);
        TextView status = new TextView(a);
        Button send = new Button(a);
        send.setText("Create profile");
        send.setAllCaps(false);
        send.setOnClickListener(v -> {
            String mail = email.getText().toString();
            boolean valid = mail.matches("[^@\\s]+@[^@\\s.]+(\\.[^@\\s.]+)+");
            status.setText(valid ? "Profile created" : "Check your email");
            Events.emit(Events.put(Events.put(Events.put(Events.put(Events.put(Events.put(
                    Events.event("register"),
                    "name", name.getText().toString()),
                    "email", mail),
                    "birthday", birthday.getText().toString()),
                    "bio", bio.getText().toString()),
                    "valid", valid),
                    "n", 1));
        });
        for (View v : new View[] {title, name, email, birthday, bio, send, status}) {
            root.addView(v);
        }
        return root;
    }
}
