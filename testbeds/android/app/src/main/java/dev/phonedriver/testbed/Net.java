package dev.phonedriver.testbed;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.view.View;
import android.webkit.WebView;
import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;

/**
 * The `net` screen: a web page served by a server inside this app on 127.0.0.1, whose buttons make requests that
 * answer 200, 422, 500, after 4 s, or never. The server logs each answer as {"ev":"net",...}.
 */
final class Net {
    private static int port;

    private static final String PAGE = "<!doctype html><html><head>"
            + "<meta name='viewport' content='width=device-width,initial-scale=1'>"
            + "<style>body{font:18px sans-serif;margin:16px}button{display:block;width:100%;margin:10px 0;"
            + "padding:14px;font-size:18px}</style></head><body>"
            + "<h1>Network</h1>"
            + "<button onclick=\"go('GET','/api/orders')\">Load orders</button>"
            + "<button onclick=\"go('POST','/api/address')\">Save address</button>"
            + "<button onclick=\"go('GET','/api/feed')\">Refresh feed</button>"
            + "<button onclick=\"go('POST','/api/sync')\">Sync now</button>"
            + "<button onclick=\"go('GET','/api/ping')\">Ping server</button>"
            + "<input id='q' aria-label='Code' type='password'>"
            + "<button onclick=\"go('GET','/api/code/'+encodeURIComponent(q.value)+'?code='+"
            + "encodeURIComponent(q.value))\">Check code</button>"
            + "<p id='out'></p>"
            + "<script>function go(m,p){fetch(p,{method:m}).then(function(r){"
            + "if(r.status==200&&p=='/api/orders'){out.textContent='3 orders';}"
            + "if(r.status==200&&p=='/api/sync'){out.textContent='Synced';}}).catch(function(){});}</script>"
            + "</body></html>";

    private static final String GHOST_PAGE = "<!doctype html><html><head>"
            + "<meta name='viewport' content='width=device-width,initial-scale=1'>"
            + "<style>body{font:16px sans-serif;margin:8px 16px}button{display:block;width:100%;margin:6px 0;"
            + "padding:10px;font-size:16px}p{margin:6px 0}</style></head><body>"
            + "<button onclick=\"order()\">Place order</button>"
            + "<button onclick=\"cart()\">Add to cart</button>"
            + "<button onclick=\"fetch('/api/address',{method:'POST'})\">Save address</button>"
            + "<button onclick=\"coupon()\">Apply coupon</button>"
            + "<p id='out'>Cart empty</p>"
            + "<script>var n=0,o=0;"
            + "function order(){o++;var p=function(){return fetch('/api/order',{method:'POST'})};"
            + "p();p().then(function(){out.textContent='Order placed '+o;});}"
            + "function cart(){fetch('/api/cart',{method:'POST'}).then(function(){out.textContent='Added '+(++n);});}"
            + "var c=0;function coupon(){fetch('/api/coupon',{method:'POST'}).then(function(){"
            + "out.textContent='Coupon rejected '+(++c);});}"
            + "</script></body></html>";

    static View screen(Activity a) {
        return web(a, "/");
    }

    @SuppressLint("SetJavaScriptEnabled")
    static View web(Activity a, String path) {
        WebView w = new WebView(a);
        w.setId(Screens.id(a, "web"));
        w.getSettings().setJavaScriptEnabled(true);
        w.loadUrl("http://127.0.0.1:" + start() + path);
        return w;
    }

    private static synchronized int start() {
        if (port != 0) {
            return port;
        }
        try {
            ServerSocket server = new ServerSocket(0, 16, InetAddress.getByName("127.0.0.1"));
            port = server.getLocalPort();
            Thread t = new Thread(() -> {
                while (true) {
                    try {
                        Socket s = server.accept();
                        new Thread(() -> serve(s)).start();
                    } catch (IOException e) {
                        return;
                    }
                }
            }, "testbed-net");
            t.setDaemon(true);
            t.start();
        } catch (IOException e) {
            throw new IllegalStateException(e);
        }
        return port;
    }

    private static void serve(Socket s) {
        try (Socket c = s) {
            BufferedReader in = new BufferedReader(
                    new InputStreamReader(c.getInputStream(), StandardCharsets.UTF_8));
            String line = in.readLine();
            if (line == null) {
                return;
            }
            String[] parts = line.split(" ");
            String method = parts[0];
            String path = parts.length > 1 ? parts[1] : "/";
            while ((line = in.readLine()) != null && !line.isEmpty()) {
                continue;
            }
            String bare = path.split("\\?")[0];
            int status;
            String body = "{}";
            String type = "application/json";
            if (bare.equals("/")) {
                status = 200;
                body = PAGE;
                type = "text/html";
            } else if (bare.equals("/ghost")) {
                status = 200;
                body = GHOST_PAGE;
                type = "text/html";
            } else if (bare.equals("/api/order") || bare.equals("/api/cart")) {
                status = 200;
            } else if (bare.equals("/api/coupon")) {
                status = 422;
            } else if (bare.equals("/api/orders")) {
                status = 200;
            } else if (bare.equals("/api/address")) {
                status = 422;
            } else if (bare.equals("/api/feed")) {
                status = 500;
            } else if (bare.equals("/api/sync")) {
                Thread.sleep(4000);
                status = 200;
            } else if (bare.equals("/api/ping")) {
                Events.emit(Events.put(Events.put(Events.event("net"), "method", method), "path", bare));
                Thread.sleep(60_000);
                return;
            } else if (bare.startsWith("/api/code/")) {
                status = 401;
                bare = "/api/code";
            } else {
                status = 204;
                body = "";
            }
            byte[] bytes = body.getBytes(StandardCharsets.UTF_8);
            OutputStream out = c.getOutputStream();
            out.write(("HTTP/1.1 " + status + " X\r\nContent-Type: " + type + "\r\nContent-Length: " + bytes.length
                    + "\r\nConnection: close\r\n\r\n").getBytes(StandardCharsets.UTF_8));
            out.write(bytes);
            out.flush();
            if (!bare.equals("/") && !bare.equals("/ghost") && !bare.equals("/favicon.ico")) {
                Events.emit(Events.put(Events.put(Events.put(Events.event("net"), "method", method), "path", bare),
                        "status", status));
            }
        } catch (IOException | InterruptedException e) {
            return;
        }
    }

    private Net() {}
}
