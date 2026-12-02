package dev.phonedriver.testbed;

import android.Manifest;
import android.app.Activity;
import android.app.DatePickerDialog;
import android.os.Build;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.view.View;
import android.view.ViewGroup;
import android.widget.AdapterView;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.SeekBar;
import android.widget.Spinner;
import android.widget.Switch;

import java.util.Locale;

/** A form with one control of each kind a `set` fills; each change is one `form` event with the field and value. "Notify me" asks for POST_NOTIFICATIONS when turned on; the answer is a `permission` event. */
final class Forms {
    private static void log(String field, Object value) {
        Events.emit(Events.put(Events.put(Events.event("form"), "field", field), "value", value));
    }

    private static EditText text(Activity a, String name, int type) {
        EditText e = new EditText(a);
        e.setHint(name);
        e.setInputType(type);
        e.addTextChangedListener(
                new TextWatcher() {
                    @Override
                    public void beforeTextChanged(CharSequence s, int st, int c, int af) {}

                    @Override
                    public void onTextChanged(CharSequence s, int st, int b, int c) {}

                    @Override
                    public void afterTextChanged(Editable s) {
                        log(name, (type & InputType.TYPE_TEXT_VARIATION_PASSWORD) != 0
                                ? "len " + s.length()
                                : s.toString());
                    }
                });
        return e;
    }

    private static SeekBar slider(Activity a, String name, int max, int start) {
        SeekBar s = new SeekBar(a);
        s.setContentDescription(name);
        s.setMax(max);
        s.setProgress(start);
        s.setOnSeekBarChangeListener(
                new SeekBar.OnSeekBarChangeListener() {
                    @Override
                    public void onProgressChanged(SeekBar b, int p, boolean user) {
                        if (user) {
                            log(name, p);
                        }
                    }

                    @Override
                    public void onStartTrackingTouch(SeekBar b) {}

                    @Override
                    public void onStopTrackingTouch(SeekBar b) {}
                });
        return s;
    }

    private static RadioButton radio(Activity a, String name, String field) {
        RadioButton r = new RadioButton(a);
        r.setId(View.generateViewId());
        r.setText(name);
        r.setOnCheckedChangeListener((v, on) -> {
            if (on) {
                log(field, name);
            }
        });
        return r;
    }

    private static void state(View v, CharSequence description) {
        if (Build.VERSION.SDK_INT >= 30) {
            v.setStateDescription(description);
        }
    }

    static View screen(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        root.addView(text(a, "Name", InputType.TYPE_CLASS_TEXT));
        root.addView(text(a, "Password", InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD));

        Switch dark = new Switch(a);
        dark.setText("Dark theme");
        dark.setOnCheckedChangeListener((v, on) -> log("dark", on));
        root.addView(dark);

        CheckBox terms = new CheckBox(a);
        terms.setText("Accept terms");
        terms.setOnCheckedChangeListener((v, on) -> log("terms", on));
        root.addView(terms);

        root.addView(slider(a, "Volume", 100, 30));
        root.addView(slider(a, "Brightness", 10, 3));

        Spinner plan = new Spinner(a, Spinner.MODE_DROPDOWN);
        String[] plans = {"Free", "Pro", "Team"};
        plan.setAdapter(new ArrayAdapter<>(a, android.R.layout.simple_spinner_dropdown_item, plans));
        plan.setContentDescription("Plan");
        state(plan, plans[0]);
        plan.setOnItemSelectedListener(
                new AdapterView.OnItemSelectedListener() {
                    boolean first = true;

                    @Override
                    public void onItemSelected(AdapterView<?> p, View v, int i, long id) {
                        state(plan, plans[i]);
                        if (first) {
                            first = false;
                            return;
                        }
                        log("plan", plans[i]);
                    }

                    @Override
                    public void onNothingSelected(AdapterView<?> p) {}
                });
        root.addView(plan);

        RadioGroup how = new RadioGroup(a);
        how.setOrientation(LinearLayout.HORIZONTAL);
        how.addView(radio(a, "Email me", "contact"));
        how.addView(radio(a, "Text me", "contact"));
        how.check(how.getChildAt(0).getId());
        root.addView(how);

        Button date = new Button(a);
        date.setText("Date");
        date.setAllCaps(false);
        state(date, "2026-01-15");
        date.setOnClickListener(
                v -> new DatePickerDialog(
                                a,
                                0,
                                (d, y, m, day) -> {
                                    String iso = String.format(Locale.ROOT, "%04d-%02d-%02d", y, m + 1, day);
                                    state(date, iso);
                                    log("date", iso);
                                },
                                2026,
                                0,
                                15)
                        .show());
        root.addView(date);

        Switch notify = new Switch(a);
        notify.setText("Notify me");
        notify.setOnCheckedChangeListener((v, on) -> {
            log("notify", on);
            if (on) {
                a.requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 2);
            }
        });
        root.addView(notify);
        for (int i = 0; i < root.getChildCount(); i++) {
            ViewGroup.LayoutParams lp = root.getChildAt(i).getLayoutParams();
            lp.width = ViewGroup.LayoutParams.MATCH_PARENT;
        }
        return root;
    }

    private Forms() {}
}
