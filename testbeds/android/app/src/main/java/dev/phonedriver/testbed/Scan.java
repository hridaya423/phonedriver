package dev.phonedriver.testbed;

import android.Manifest;
import android.app.Activity;
import android.content.Context;
import android.content.pm.PackageManager;
import android.graphics.ImageFormat;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.hardware.camera2.params.StreamConfigurationMap;
import android.media.Image;
import android.media.ImageReader;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Size;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.TextView;
import com.google.zxing.BinaryBitmap;
import com.google.zxing.DecodeHintType;
import com.google.zxing.PlanarYUVLuminanceSource;
import com.google.zxing.Result;
import com.google.zxing.common.HybridBinarizer;
import com.google.zxing.qrcode.QRCodeReader;
import java.nio.ByteBuffer;
import java.util.Collections;
import java.util.EnumMap;
import java.util.Map;

/**
 * The `scan` screen (`dev.phonedriver.testbed://tab/scan`): opens the camera when it appears, as a login scanner
 * does, reads QR codes from its frames and shows "Scanned: <text>". Logs {"ev":"camera_open"} and
 * {"ev":"qr_scanned","text":...}, and keeps the third frame it reads as `files/scan-frame.png`. Needs the camera permission.
 */
final class Scan {
    private static final int FRAME_WIDTH = 1280;

    @SuppressWarnings("deprecation")
    static View screen(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        TextView status = new TextView(a);
        status.setTextSize(20);
        root.addView(status);
        if (a.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            status.setText("Camera permission needed");
            a.requestPermissions(new String[] {Manifest.permission.CAMERA}, 7);
            return root;
        }
        status.setText("Point the camera at a QR code");
        HandlerThread thread = new HandlerThread("testbed-scan");
        thread.start();
        Handler handler = new Handler(thread.getLooper());
        CameraManager manager = (CameraManager) a.getSystemService(Context.CAMERA_SERVICE);
        CameraDevice[] opened = new CameraDevice[1];
        boolean[] done = new boolean[1];
        root.addOnAttachStateChangeListener(new View.OnAttachStateChangeListener() {
            @Override
            public void onViewAttachedToWindow(View v) {}

            @Override
            public void onViewDetachedFromWindow(View v) {
                done[0] = true;
                if (opened[0] != null) {
                    opened[0].close();
                }
                thread.quitSafely();
            }
        });
        try {
            String id = manager.getCameraIdList()[0];
            StreamConfigurationMap map = manager.getCameraCharacteristics(id)
                    .get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
            Size best = null;
            for (Size s : map.getOutputSizes(ImageFormat.YUV_420_888)) {
                if (s.getWidth() <= FRAME_WIDTH && (best == null || s.getWidth() > best.getWidth())) {
                    best = s;
                }
            }
            ImageReader reader = ImageReader.newInstance(best.getWidth(), best.getHeight(),
                    ImageFormat.YUV_420_888, 2);
            Map<DecodeHintType, Object> hints = new EnumMap<>(DecodeHintType.class);
            hints.put(DecodeHintType.TRY_HARDER, Boolean.TRUE);
            QRCodeReader qr = new QRCodeReader();
            int[] frames = new int[1];
            reader.setOnImageAvailableListener(r -> {
                Image image = r.acquireLatestImage();
                if (image == null) {
                    return;
                }
                try {
                    frames[0]++;
                    if (done[0] || frames[0] % 3 != 0) {
                        return;
                    }
                    if (frames[0] == 3) {
                        dump(a, image);
                    }
                    String text = decode(qr, hints, image);
                    if (text != null) {
                        done[0] = true;
                        Events.emit(Events.put(Events.event("qr_scanned"), "text", text));
                        a.runOnUiThread(() -> status.setText("Scanned: " + text));
                    }
                } finally {
                    image.close();
                }
            }, handler);
            manager.openCamera(id, new CameraDevice.StateCallback() {
                @Override
                public void onOpened(CameraDevice camera) {
                    opened[0] = camera;
                    Events.emit(Events.put(Events.put(Events.event("camera_open"), "w", reader.getWidth()),
                            "h", reader.getHeight()));
                    try {
                        CaptureRequest.Builder request = camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
                        request.addTarget(reader.getSurface());
                        camera.createCaptureSession(Collections.singletonList(reader.getSurface()),
                                new CameraCaptureSession.StateCallback() {
                                    @Override
                                    public void onConfigured(CameraCaptureSession session) {
                                        try {
                                            session.setRepeatingRequest(request.build(), null, handler);
                                        } catch (Exception e) {
                                            Events.emit(Events.put(Events.event("camera_failed"), "why", e.toString()));
                                        }
                                    }

                                    @Override
                                    public void onConfigureFailed(CameraCaptureSession session) {
                                        Events.emit(Events.put(Events.event("camera_failed"), "why", "configure"));
                                    }
                                }, handler);
                    } catch (Exception e) {
                        Events.emit(Events.put(Events.event("camera_failed"), "why", e.toString()));
                    }
                }

                @Override
                public void onDisconnected(CameraDevice camera) {
                    camera.close();
                }

                @Override
                public void onError(CameraDevice camera, int error) {
                    camera.close();
                    Events.emit(Events.put(Events.event("camera_failed"), "why", "error " + error));
                }
            }, handler);
        } catch (Exception e) {
            status.setText("Camera unavailable");
            Events.emit(Events.put(Events.event("camera_failed"), "why", e.toString()));
        }
        return root;
    }

    private static void dump(Activity a, Image image) {
        Image.Plane plane = image.getPlanes()[0];
        ByteBuffer buffer = plane.getBuffer();
        int w = image.getWidth();
        int h = image.getHeight();
        int[] pixels = new int[w * h];
        for (int row = 0; row < h; row++) {
            for (int col = 0; col < w; col++) {
                int y = buffer.get(row * plane.getRowStride() + col) & 0xff;
                pixels[row * w + col] = 0xff000000 | (y << 16) | (y << 8) | y;
            }
        }
        try (java.io.FileOutputStream out = new java.io.FileOutputStream(new java.io.File(a.getFilesDir(), "scan-frame.png"))) {
            android.graphics.Bitmap.createBitmap(pixels, w, h, android.graphics.Bitmap.Config.ARGB_8888)
                    .compress(android.graphics.Bitmap.CompressFormat.PNG, 100, out);
        } catch (java.io.IOException e) {
            Events.emit(Events.put(Events.event("camera_failed"), "why", e.toString()));
        }
    }

    private static String decode(QRCodeReader qr, Map<DecodeHintType, Object> hints, Image image) {
        Image.Plane plane = image.getPlanes()[0];
        ByteBuffer buffer = plane.getBuffer();
        int w = image.getWidth();
        int h = image.getHeight();
        int stride = plane.getRowStride();
        byte[] luma = new byte[w * h];
        for (int row = 0; row < h; row++) {
            buffer.position(row * stride);
            buffer.get(luma, row * w, Math.min(w, buffer.remaining()));
        }
        try {
            Result r = qr.decode(new BinaryBitmap(new HybridBinarizer(
                    new PlanarYUVLuminanceSource(luma, w, h, 0, 0, w, h, false))), hints);
            return r.getText();
        } catch (Exception e) {
            return null;
        } finally {
            qr.reset();
        }
    }

    private Scan() {}
}
