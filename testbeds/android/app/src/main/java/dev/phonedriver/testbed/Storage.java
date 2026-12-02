package dev.phonedriver.testbed;

import android.app.Activity;
import android.content.ContentValues;
import android.content.Context;
import android.content.SharedPreferences;
import android.database.sqlite.SQLiteDatabase;
import android.text.InputType;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;

/**
 * The `storage` screen: each button writes one thing the app keeps on disk (a preference, a SQLite row, a file, a
 * token, the typed note) and logs {"ev":"storage","write":...}.
 */
final class Storage {
    private static final String PREFS = "settings";
    private static int writes;

    private static void log(String write, Object detail) {
        Events.emit(Events.put(Events.put(Events.event("storage"), "write", write), "detail", detail));
    }

    private static SQLiteDatabase db(Context c) {
        SQLiteDatabase d = c.openOrCreateDatabase("orders.db", Context.MODE_PRIVATE, null);
        d.execSQL("CREATE TABLE IF NOT EXISTS orders (id INTEGER PRIMARY KEY AUTOINCREMENT, item TEXT, qty INTEGER)");
        return d;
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
        SharedPreferences prefs = a.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        root.addView(button(a, "Write pref", v -> {
            boolean on = !prefs.getBoolean("dark_mode", false);
            prefs.edit().putBoolean("dark_mode", on).commit();
            log("pref", "dark_mode=" + on);
        }));
        root.addView(button(a, "Write row", v -> {
            try (SQLiteDatabase d = db(a)) {
                ContentValues row = new ContentValues();
                row.put("item", "tea");
                row.put("qty", ++writes);
                d.insert("orders", null, row);
            }
            log("row", writes);
        }));
        root.addView(button(a, "Write file", v -> {
            File f = new File(a.getFilesDir(), "receipt-" + (++writes) + ".txt");
            try (FileOutputStream o = new FileOutputStream(f)) {
                o.write("thanks\n".getBytes(StandardCharsets.UTF_8));
            } catch (IOException e) {
                throw new IllegalStateException(e);
            }
            log("file", f.getName());
        }));
        root.addView(button(a, "Write token", v -> {
            prefs.edit()
                    .putString("auth_token", "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.c2lnbmF0dXJlLWJ5dGVz")
                    .commit();
            log("token", "auth_token");
        }));
        EditText note = new EditText(a);
        note.setHint("Note");
        note.setContentDescription("Note");
        note.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
        root.addView(note);
        root.addView(button(a, "Save note", v -> {
            prefs.edit().putString("note", note.getText().toString()).commit();
            log("note", note.getText().length());
        }));
        return root;
    }

    private Storage() {}
}
