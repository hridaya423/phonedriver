package dev.phonedriver.testbed;

import android.app.Activity;
import android.text.InputType;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.view.View;
import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

/**
 * The `peer` screen (`dev.phonedriver.testbed://tab/peer`), for a scene on two devices: "Send to peer" writes the
 * field's text as one line to 127.0.0.1:7101 and counts it sent when the receiver answers `ok`, and every line that arrives on 127.0.0.1:7100 is listed under
 * "Received". adb joins two devices through the host: `adb -s <sender> reverse tcp:7101 tcp:<port>` and
 * `adb -s <receiver> forward tcp:<port> tcp:7100`. Logs {"ev":"peer_sent"}, {"ev":"peer_send_failed"} and
 * {"ev":"peer_got"} with the text.
 */
final class Peer {
    private static final int LISTEN = 7100;
    private static final int SEND = 7101;
    private static final List<String> got = new ArrayList<>();
    private static ServerSocket server;
    private static Activity shown;
    private static LinearLayout list;

    static View screen(Activity a) {
        listen();
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        EditText field = new EditText(a);
        field.setHint("Message");
        field.setInputType(InputType.TYPE_CLASS_TEXT);
        root.addView(field);
        TextView status = new TextView(a);
        Button send = new Button(a);
        send.setText("Send to peer");
        send.setAllCaps(false);
        send.setOnClickListener(v -> {
            String text = field.getText().toString();
            new Thread(() -> {
                boolean sent = send(text);
                Events.emit(Events.put(Events.event(sent ? "peer_sent" : "peer_send_failed"), "text", text));
                a.runOnUiThread(() -> {
                    if (sent) {
                        field.setText("");
                        status.setText("Sent");
                    } else {
                        status.setText("Not sent");
                    }
                });
            }, "testbed-peer-send").start();
        });
        root.addView(send);
        root.addView(status);
        TextView heading = new TextView(a);
        heading.setText("Received");
        root.addView(heading);
        LinearLayout rows = new LinearLayout(a);
        rows.setOrientation(LinearLayout.VERTICAL);
        synchronized (got) {
            shown = a;
            list = rows;
            for (String line : got) {
                rows.addView(row(a, line));
            }
        }
        root.addView(rows);
        return root;
    }

    private static TextView row(Activity a, String text) {
        TextView t = new TextView(a);
        t.setText(text);
        return t;
    }

    /** Waits for the receiver's `ok`: adb's forward and reverse drop a line whose socket closes before adb has
     * connected the other end. */
    private static boolean send(String text) {
        try (Socket s = new Socket(InetAddress.getByName("127.0.0.1"), SEND)) {
            s.setSoTimeout(5000);
            OutputStream out = s.getOutputStream();
            out.write((text + "\n").getBytes(StandardCharsets.UTF_8));
            out.flush();
            BufferedReader in = new BufferedReader(
                    new InputStreamReader(s.getInputStream(), StandardCharsets.UTF_8));
            return "ok".equals(in.readLine());
        } catch (IOException e) {
            return false;
        }
    }

    private static synchronized void listen() {
        if (server != null) {
            return;
        }
        try {
            server = new ServerSocket(LISTEN, 16, InetAddress.getByName("127.0.0.1"));
        } catch (IOException e) {
            Events.emit(Events.put(Events.event("peer_listen_failed"), "error", e.toString()));
            return;
        }
        Thread t = new Thread(() -> {
            while (true) {
                Socket c;
                try {
                    c = server.accept();
                } catch (IOException e) {
                    return;
                }
                try (Socket open = c) {
                    BufferedReader in = new BufferedReader(
                            new InputStreamReader(open.getInputStream(), StandardCharsets.UTF_8));
                    String line = in.readLine();
                    if (line != null) {
                        received(line);
                        OutputStream out = open.getOutputStream();
                        out.write("ok\n".getBytes(StandardCharsets.UTF_8));
                        out.flush();
                    }
                } catch (IOException e) {
                    Events.emit(Events.put(Events.event("peer_read_failed"), "error", e.toString()));
                }
            }
        }, "testbed-peer");
        t.setDaemon(true);
        t.start();
    }

    private static void received(String line) {
        Events.emit(Events.put(Events.event("peer_got"), "text", line));
        synchronized (got) {
            got.add(line);
            Activity a = shown;
            LinearLayout rows = list;
            if (a != null && rows != null) {
                a.runOnUiThread(() -> rows.addView(row(a, line)));
            }
        }
    }

    private Peer() {}
}
