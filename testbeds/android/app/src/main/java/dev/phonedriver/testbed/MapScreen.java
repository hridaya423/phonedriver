package dev.phonedriver.testbed;

import android.Manifest;
import android.app.Activity;
import android.content.pm.PackageManager;
import android.location.Location;
import android.location.LocationListener;
import android.location.LocationManager;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.util.Locale;

/**
 * The `map` screen (`dev.phonedriver.testbed://tab/map`): shows the place the device says it is at and logs each
 * one as {"ev":"location","lat":...,"lon":...}. Needs the location permission.
 */
final class MapScreen {
    static View screen(Activity a) {
        LinearLayout root = new LinearLayout(a);
        root.setOrientation(LinearLayout.VERTICAL);
        TextView status = new TextView(a);
        status.setTextSize(20);
        root.addView(status);
        if (a.checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) != PackageManager.PERMISSION_GRANTED) {
            status.setText("Location permission needed");
            a.requestPermissions(new String[] {Manifest.permission.ACCESS_FINE_LOCATION}, 8);
            return root;
        }
        status.setText("Waiting for a location");
        LocationManager manager = a.getSystemService(LocationManager.class);
        LocationListener listener = new LocationListener() {
            @Override
            public void onLocationChanged(Location l) {
                Events.emit(Events.put(Events.put(Events.event("location"), "lat", l.getLatitude()),
                        "lon", l.getLongitude()));
                status.setText(String.format(Locale.US, "Location: %.5f,%.5f", l.getLatitude(), l.getLongitude()));
            }
        };
        manager.requestLocationUpdates(LocationManager.GPS_PROVIDER, 0, 0, listener);
        root.addOnAttachStateChangeListener(new View.OnAttachStateChangeListener() {
            @Override
            public void onViewAttachedToWindow(View v) {}

            @Override
            public void onViewDetachedFromWindow(View v) {
                manager.removeUpdates(listener);
            }
        });
        return root;
    }

    private MapScreen() {}
}
