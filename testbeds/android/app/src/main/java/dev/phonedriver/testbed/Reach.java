package dev.phonedriver.testbed;

import android.app.Activity;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.net.InetSocketAddress;
import java.net.Socket;

/**
 * The `reach` screen (`dev.phonedriver.testbed://tab/reach`): "Reach host" connects out to 10.0.2.2:5037, the
 * computer that runs the emulator, and logs {"ev":"reach","ok":true|false}. A device with no network cannot. Android
 * 17 keeps an app off the local network until it holds ACCESS_LOCAL_NETWORK, so a test grants it first.
 */
final class Reach {
    static View screen(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        TextView status = new TextView(a);
        status.setTextSize(20);
        status.setText("Not tried");
        Button button = new Button(a);
        button.setText("Reach host");
        button.setOnClickListener(v -> {
            status.setText("Trying");
            new Thread(() -> {
                boolean ok;
                String why = "";
                try (Socket s = new Socket()) {
                    s.connect(new InetSocketAddress("10.0.2.2", 5037), 3000);
                    ok = true;
                } catch (java.io.IOException e) {
                    ok = false;
                    why = e.toString();
                }
                boolean reached = ok;
                Events.emit(Events.put(Events.put(Events.event("reach"), "ok", reached), "why", why));
                a.runOnUiThread(() -> status.setText(reached ? "Reached" : "Unreachable"));
            }, "testbed-reach").start();
        });
        root.addView(button);
        root.addView(status);
        return root;
    }

    private Reach() {}
}
