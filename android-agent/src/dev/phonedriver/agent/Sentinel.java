package dev.phonedriver.agent;

import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.hardware.display.VirtualDisplay;
import android.media.Image;
import android.media.ImageReader;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.view.Surface;
import com.genymobile.scrcpy.display.DisplayInfo;
import com.genymobile.scrcpy.wrappers.ServiceManager;
import com.genymobile.scrcpy.wrappers.SurfaceControl;

/**
 * A small mirror of one display that counts what the compositor draws on it. Compose, WebViews and views that swallow
 * their accessibility events change their trees and announce nothing (API 37 emulator, decision D635), but they draw.
 * Nothing here reads a pixel.
 */
final class Sentinel {
    private static final int SHRINK = 16;
    private static Handler handler;

    private final ImageReader reader;
    private final VirtualDisplay display;
    private final IBinder legacy;
    private final String shape;

    private Sentinel(ImageReader reader, VirtualDisplay display, IBinder legacy, String shape) {
        this.reader = reader;
        this.display = display;
        this.legacy = legacy;
        this.shape = shape;
    }

    static String shape(DisplayInfo di) {
        return di.getSize().getWidth() + "x" + di.getSize().getHeight() + "@" + di.getRotation();
    }

    boolean fits(DisplayInfo di) {
        return shape.equals(shape(di));
    }

    private static synchronized Handler handler() {
        if (handler == null) {
            HandlerThread thread = new HandlerThread("sentinel");
            thread.start();
            handler = new Handler(thread.getLooper());
        }
        return handler;
    }

    static Sentinel open(Lane lane, DisplayInfo di) throws Exception {
        int dw = di.getSize().getWidth();
        int dh = di.getSize().getHeight();
        int w = Math.max(1, dw / SHRINK);
        int h = Math.max(1, dh / SHRINK);
        ImageReader reader = ImageReader.newInstance(w, h, PixelFormat.RGBA_8888, 3);
        reader.setOnImageAvailableListener(r -> {
            Image image = r.acquireLatestImage();
            if (image != null) {
                image.close();
                lane.painted();
            }
        }, handler());
        Surface surface = reader.getSurface();
        try {
            VirtualDisplay display = ServiceManager.getDisplayManager()
                    .createVirtualDisplay("phonedriver-watch", w, h, lane.displayId(), surface);
            return new Sentinel(reader, display, null, shape(di));
        } catch (Exception modern) {
            IBinder legacy = SurfaceControl.createDisplay("phonedriver-watch", false);
            SurfaceControl.openTransaction();
            try {
                SurfaceControl.setDisplaySurface(legacy, surface);
                SurfaceControl.setDisplayProjection(legacy, 0, new Rect(0, 0, dw, dh), new Rect(0, 0, w, h));
                SurfaceControl.setDisplayLayerStack(legacy, di.getLayerStack());
            } finally {
                SurfaceControl.closeTransaction();
            }
            return new Sentinel(reader, null, legacy, shape(di));
        }
    }

    void close() {
        if (display != null) {
            display.release();
        }
        if (legacy != null) {
            SurfaceControl.destroyDisplay(legacy);
        }
        reader.close();
    }
}
