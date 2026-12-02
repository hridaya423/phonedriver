package dev.phonedriver.testbed;

import android.app.Activity;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.net.Uri;
import android.util.DisplayMetrics;
import android.view.View;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;
import com.google.zxing.BarcodeFormat;
import com.google.zxing.WriterException;
import com.google.zxing.common.BitMatrix;
import com.google.zxing.qrcode.QRCodeWriter;

/**
 * The `qr` screen (`dev.phonedriver.testbed://tab/qr?text=...`): a QR code of the text, large, for another device's
 * camera to read. Logs {"ev":"qr_shown","text":...}.
 */
final class Qr {
    private static String text = "phonedriver://login/demo";

    static void fromIntent(Intent intent) {
        Uri u = intent == null ? null : intent.getData();
        String t = u == null ? null : u.getQueryParameter("text");
        if (t != null) {
            text = t;
        }
    }

    static View screen(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(Color.WHITE);
        TextView title = new TextView(a);
        title.setText("Sign in on another device");
        title.setTextSize(20);
        root.addView(title);
        ImageView image = new ImageView(a);
        image.setContentDescription("Login QR code");
        image.setImageBitmap(draw(a, text));
        root.addView(image);
        TextView shown = new TextView(a);
        shown.setText("Code: " + text);
        root.addView(shown);
        Events.emit(Events.put(Events.event("qr_shown"), "text", text));
        return root;
    }

    private static Bitmap draw(Activity a, String text) {
        try {
            BitMatrix m = new QRCodeWriter().encode(text, BarcodeFormat.QR_CODE, 0, 0);
            DisplayMetrics dm = a.getResources().getDisplayMetrics();
            int scale = Math.max(1, dm.widthPixels * 9 / 10 / m.getWidth());
            int side = m.getWidth() * scale;
            int[] pixels = new int[side * side];
            for (int y = 0; y < side; y++) {
                for (int x = 0; x < side; x++) {
                    pixels[y * side + x] = m.get(x / scale, y / scale) ? Color.BLACK : Color.WHITE;
                }
            }
            return Bitmap.createBitmap(pixels, side, side, Bitmap.Config.ARGB_8888);
        } catch (WriterException e) {
            throw new IllegalStateException(e);
        }
    }

    private Qr() {}
}
