package dev.phonedriver.agent;

import org.json.JSONObject;

final class Ops {
    private static final java.util.Set<String> ACTS = new java.util.HashSet<>(java.util.Arrays.asList(
            "gesture", "key", "text", "caret_end", "clipboard_set", "launch", "start_shortcut", "open_page", "open_url", "notifications",
            "shell", "wake", "long_click", "click", "fill"));

    private static JSONObject keyed(JSONObject r) throws org.json.JSONException {
        long ms = Input.slowestKeyMs();
        return ms < 0 ? r : r.put("key_ms", ms);
    }

    static JSONObject run(JSONObject q) throws Exception {
        String op = q.getString("op");
        if (!ACTS.contains(op)) {
            return answer(op, q);
        }
        Stop.refuseIfStopped();
        Lane.here().stir();
        try {
            return answer(op, q);
        } finally {
            Lane.here().stir();
        }
    }

    private static JSONObject answer(String op, JSONObject q) throws Exception {
        JSONObject r = new JSONObject();
        switch (op) {
            case "resume":
                Stop.resume();
                return r;
            case "tree": {
                JSONObject tree = Lane.here().tree.read(Lane.here(), q);
                if (Lane.here().hidden == null && !tree.optBoolean("same")) {
                    tree.put("nav", DeviceState.navigation());
                }
                if (Lane.here().hidden == null && Accessibility.dark()) {
                    tree.put("off", true);
                }
                return tree;
            }
            case "gesture":
                if (q.has("aim") && Accessibility.windowOutside(q.getJSONArray("aim"))) {
                    return r.put("aim_changed", true);
                }
                try {
                    if (q.has("position") && Accessibility.scrollToRow(q.getJSONObject("position"))) {
                        return r;
                    }
                } catch (Accessibility.Covered e) {
                    return r.put("aim_changed", true);
                }
                Input.gesture(q.getJSONArray("pointers"), q.optBoolean("rested"));
                return r;
            case "long_click":
                if (q.has("aim") && Accessibility.windowOutside(q.getJSONArray("aim"))) {
                    return r.put("aim_changed", true);
                }
                return Accessibility.longClick(q);
            case "click":
                if (q.has("aim") && Accessibility.windowOutside(q.getJSONArray("aim"))) {
                    return r.put("aim_changed", true);
                }
                return Accessibility.click(q);
            case "fill":
                if (q.has("aim") && Accessibility.windowOutside(q.getJSONArray("aim"))) {
                    return r.put("aim_changed", true);
                }
                return Accessibility.fill(q);
            case "key": {
                try {
                    TextInput.meantFor(q, q.has("app") ? Accessibility.focusedInput() : null);
                } catch (TextInput.Elsewhere e) {
                    return e.put(r);
                }
                Input.startKeys();
                Input.key(q.getInt("keycode"), q.optString("action", "press"));
                return keyed(r);
            }
            case "text":
                Input.startKeys();
                try {
                    TextInput.run(q.getString("mode"), q.getString("text"), q.optBoolean("sensitive"), q);
                } catch (TextInput.Elsewhere e) {
                    return e.put(r);
                } catch (TextInput.NoFocus e) {
                    return r.put("no_focus", true);
                }
                return keyed(r);
            case "caret_end":
                return r.put("moved", TextInput.caretToEnd(app(q)));
            case "clipboard_get":
                CharSequence text = TextInput.clipboardText();
                return Json.put(r, "text", text == null ? JSONObject.NULL : text.toString());
            case "clipboard_set":
                TextInput.setClipboardText(q.getString("text"), q.optBoolean("sensitive"));
                return r;
            case "apps":
                return Json.put(r, "apps", Apps.list(q.optBoolean("all")));
            case "launch":
                Input.collapsePanels();
                Apps.launch(q.getString("package"), q.optBoolean("fresh"), user(q));
                return r;
            case "shortcuts":
                return Json.put(r, "shortcuts", Apps.shortcuts(q.getString("package")));
            case "start_shortcut":
                Input.collapsePanels();
                Apps.startShortcut(q.getString("package"), q.getString("shortcut"));
                return r;
            case "open_page":
                Input.collapsePanels();
                return r.put("opened", Apps.openPage(q.getString("package"), q.getString("title")));
            case "open_url":
                Input.collapsePanels();
                return Json.put(r, "package", Apps.openUrl(q.getString("url"),
                        q.isNull("package") ? null : q.getString("package"), user(q)));
            case "notifications":
                Input.expandNotifications();
                return r;
            case "active_notifications":
                return Posted.read();
            case "calendar_names":
                return Names.of(q.isNull("package") ? null : q.getString("package"));
            case "caret":
                return Accessibility.caret();
            case "state":
                return DeviceState.state();
            case "power":
                return DeviceState.power();
            case "navigation":
                return DeviceState.navigation();
            case "shell":
                return Shell.run(q.getString("command"), q.optLong("timeout_ms", 30000));
            case "sync_frame":
                Video.requestSyncFrame();
                return r;
            case "video_size": {
                int[] size = Video.size(q.getBoolean("full"), q.optInt("fps", 0));
                r.put("width", size[0]);
                r.put("height", size[1]);
                return r;
            }
            case "video_barrier":
                r.put("wait_ms", Video.requestBarrier(q.getLong("barrier")));
                if (q.optBoolean("presented") && Lane.here().videoTimed) {
                    long drawn = Accessibility.lastPresentedUs();
                    if (drawn > 0) {
                        r.put("drawn_us", drawn);
                    }
                }
                return r;
            case "wake":
                if (!Hidden.active()) {
                    Accessibility.allowKick();
                    Input.key(android.view.KeyEvent.KEYCODE_WAKEUP, "press");
                }
                return r;
            default:
                throw new IllegalArgumentException("unknown op " + op);
        }
    }

    private Ops() {}

    /** The app a send of text or keys is meant for, or null when it may go to any. */
    private static String app(JSONObject q) throws org.json.JSONException {
        return q.isNull("app") ? null : q.getString("app");
    }

    /** The Android user a launch is for: a lane's profile, or null for the current user. */
    private static Integer user(JSONObject q) throws org.json.JSONException {
        return q.has("user") ? q.getInt("user") : null;
    }
}
