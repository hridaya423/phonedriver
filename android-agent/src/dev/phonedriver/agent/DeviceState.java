package dev.phonedriver.agent;

import android.view.accessibility.AccessibilityWindowInfo;
import com.genymobile.scrcpy.wrappers.ContentProvider;
import com.genymobile.scrcpy.wrappers.ServiceManager;
import java.util.List;
import org.json.JSONObject;

final class DeviceState {
    static JSONObject state() {
        boolean imeVisible = false;
        String foreground = null;
        boolean topSeen = false;
        List<AccessibilityWindowInfo> windows = Accessibility.windows();
        for (AccessibilityWindowInfo w : windows) {
            if (w.getType() == AccessibilityWindowInfo.TYPE_INPUT_METHOD) {
                imeVisible = true;
            }
            if (w.getType() != AccessibilityWindowInfo.TYPE_APPLICATION) {
                continue;
            }
            // isActive() is one flag for the whole phone: with two lanes open, only the display touched last had an
            // active window and the other lane read no app in front (API 37). A display's windows come topmost first.
            if (Hidden.active() ? !topSeen : foreground == null && w.isActive()) {
                foreground = Accessibility.packageOf(w);
            }
            topSeen = true;
        }
        JSONObject r = new JSONObject();
        Json.put(r, "screen_on", Hidden.active() || ServiceManager.getPowerManager().isScreenOn(0));
        Json.put(r, "locked", Keyguard.locked());
        Json.put(r, "secure_keyguard", Keyguard.secure());
        Json.put(r, "ime_visible", imeVisible);
        Json.put(r, "foreground", foreground == null ? JSONObject.NULL : foreground);
        return r;
    }

    /** The settings that decide the system's gesture areas: the navigation mode and the Back sensitivity (D264). */
    static JSONObject navigation() throws Exception {
        JSONObject r = new JSONObject();
        try (ContentProvider p = ServiceManager.getActivityManager().createSettingsProvider()) {
            for (String key : new String[] {
                "navigation_mode", "back_gesture_inset_scale_left", "back_gesture_inset_scale_right"
            }) {
                String v = p.getValue(ContentProvider.TABLE_SECURE, key);
                Json.put(r, key, v == null ? JSONObject.NULL : v);
            }
        }
        return r;
    }

    static JSONObject power() {
        JSONObject r = new JSONObject();
        Json.put(r, "screen_on", Hidden.active() || ServiceManager.getPowerManager().isScreenOn(0));
        Json.put(r, "locked", Keyguard.locked());
        Json.put(r, "secure_keyguard", Keyguard.secure());
        boolean focused = false;
        for (AccessibilityWindowInfo w : Accessibility.windows()) {
            focused |= w.isFocused();
        }
        Json.put(r, "focused", focused);
        return r;
    }

    private DeviceState() {}
}
