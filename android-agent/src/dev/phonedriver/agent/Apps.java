package dev.phonedriver.agent;

import android.app.ActivityOptions;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.ApplicationInfo;
import android.content.pm.LauncherApps;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.content.pm.ShortcutInfo;
import android.net.Uri;
import android.os.Bundle;
import android.os.Process;
import com.genymobile.scrcpy.FakeContext;
import com.genymobile.scrcpy.wrappers.ServiceManager;
import java.lang.reflect.Constructor;
import java.util.List;
import org.json.JSONArray;
import org.json.JSONObject;

final class Apps {
    private static PackageManager packages() {
        return FakeContext.get().getPackageManager();
    }

    private static JSONObject app(String pkg, CharSequence label, boolean system) {
        JSONObject o = new JSONObject();
        Json.put(o, "package", pkg);
        Json.put(o, "label", label.toString());
        Json.put(o, "system", system);
        return o;
    }

    static JSONArray list(boolean all) {
        PackageManager pm = packages();
        JSONArray out = new JSONArray();
        if (all) {
            for (ApplicationInfo ai : pm.getInstalledApplications(0)) {
                out.put(app(ai.packageName, ai.loadLabel(pm), (ai.flags & ApplicationInfo.FLAG_SYSTEM) != 0));
            }
            return out;
        }
        Intent launcher = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER);
        for (ResolveInfo ri : pm.queryIntentActivities(launcher, 0)) {
            ApplicationInfo ai = ri.activityInfo.applicationInfo;
            out.put(app(ai.packageName, ri.loadLabel(pm), (ai.flags & ApplicationInfo.FLAG_SYSTEM) != 0));
        }
        return out;
    }

    private static Bundle onOurDisplay() {
        return Hidden.active() ? ActivityOptions.makeBasic().setLaunchDisplayId(Hidden.displayId()).toBundle() : null;
    }

    private static void start(Intent intent, Integer user) throws ReflectiveOperationException {
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_NO_ANIMATION);
        Bundle options = onOurDisplay();
        int result = user == null
                ? ServiceManager.getActivityManager().startActivity(intent, options)
                : ServiceManager.getActivityManager().startActivityAsUser(intent, options, user);
        if (result < 0) {
            throw new IllegalStateException("startActivity failed with " + result);
        }
    }

    static void launch(String pkg, boolean fresh, Integer user) throws ReflectiveOperationException {
        Intent intent = packages().getLaunchIntentForPackage(pkg);
        if (intent == null) {
            throw new IllegalArgumentException("no launcher activity for " + pkg);
        }
        if (fresh) {
            // A screen another package put in the app's task outlives a force-stop of the app, and a plain start
            // brings that task back with it on top: Settings' search (settings.intelligence) and Default apps
            // (permissioncontroller) stayed in front of every restart of Settings on API 37 (issue #51).
            intent.addFlags(Intent.FLAG_ACTIVITY_CLEAR_TASK);
        } else {
            // A browser opened by a link is not the task a launcher starts, so a plain start put a blank page over it.
            intent.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        }
        start(intent, user);
    }

    // LauncherApps' constructor over a context is hidden. Built over this one, its calls name com.android.shell, which
    // holds ACCESS_SHORTCUTS.
    private static LauncherApps launcherApps() throws ReflectiveOperationException {
        Constructor<LauncherApps> make = LauncherApps.class.getDeclaredConstructor(Context.class);
        make.setAccessible(true);
        return make.newInstance(FakeContext.get());
    }

    static JSONArray shortcuts(String pkg) throws ReflectiveOperationException {
        LauncherApps.ShortcutQuery query = new LauncherApps.ShortcutQuery()
                .setPackage(pkg)
                .setQueryFlags(LauncherApps.ShortcutQuery.FLAG_MATCH_MANIFEST
                        | LauncherApps.ShortcutQuery.FLAG_MATCH_DYNAMIC);
        JSONArray out = new JSONArray();
        List<ShortcutInfo> found = launcherApps().getShortcuts(query, Process.myUserHandle());
        if (found == null) {
            return out;
        }
        for (ShortcutInfo s : found) {
            JSONObject o = new JSONObject();
            Json.put(o, "id", s.getId());
            Json.put(o, "name", String.valueOf(s.getShortLabel()));
            if (s.getLongLabel() != null) {
                Json.put(o, "long", s.getLongLabel().toString());
            }
            Json.put(o, "enabled", s.isEnabled());
            if (s.getDisabledMessage() != null) {
                Json.put(o, "message", s.getDisabledMessage().toString());
            }
            Json.put(o, "manifest", s.isDeclaredInManifest());
            Json.put(o, "rank", s.getRank());
            out.put(o);
        }
        return out;
    }

    static void startShortcut(String pkg, String id) throws ReflectiveOperationException {
        launcherApps().startShortcut(pkg, id, null, onOurDisplay(), Process.myUserHandle());
    }

    /**
     * Opens the page of `pkg` that has this title of its own, as Settings declares its pages, and says whether it did.
     * Not when two pages have it: one of them is often an app's own and takes the app's name.
     */
    static boolean openPage(String pkg, String title) throws Exception {
        PackageManager pm = packages();
        PackageInfo found = pm.getPackageInfo(pkg, PackageManager.GET_ACTIVITIES | PackageManager.GET_META_DATA);
        ActivityInfo page = null;
        for (ActivityInfo a : found.activities) {
            String shows = a.metaData == null ? null : a.metaData.getString("com.android.settings.FRAGMENT_CLASS");
            boolean opens = shows != null && a.exported && a.enabled && a.permission == null && a.labelRes != 0;
            if (!opens || !plain(a.loadLabel(pm)).equals(plain(title))) {
                continue;
            }
            if (page != null) {
                return false;
            }
            page = a;
        }
        if (page != null) {
            start(new Intent(Intent.ACTION_MAIN).setClassName(pkg, page.name), null);
        }
        return page != null;
    }

    private static String plain(CharSequence text) {
        return text.toString().replace('\u2011', '-').trim().toLowerCase(java.util.Locale.ROOT);
    }

    static String openUrl(String url, String pkg, Integer user)
            throws java.net.URISyntaxException, ReflectiveOperationException {
        Intent intent = url.startsWith("intent:")
                ? Intent.parseUri(url, Intent.URI_INTENT_SCHEME)
                : new Intent(Intent.ACTION_VIEW, Uri.parse(url));
        // A browser opens each VIEW intent in a new tab (an emulator reached 19 Chrome tabs) unless the intent names
        // the app that sent it; then it reuses that app's tab and leaves the user's tabs alone.
        intent.putExtra(android.provider.Browser.EXTRA_APPLICATION_ID, "dev.phonedriver");
        boolean named = pkg != null && !pkg.isEmpty();
        if (named) {
            // An explicit component is started whatever package is set, so naming an app would not keep the link in it.
            if (intent.getSelector() != null
                    || (intent.getComponent() != null && !pkg.equals(intent.getComponent().getPackageName()))) {
                throw new IllegalArgumentException(url + " names an activity outside " + pkg);
            }
            intent.setPackage(pkg);
        }
        ResolveInfo ri = packages().resolveActivity(intent, 0);
        if (ri == null) {
            throw new IllegalArgumentException("no app handles " + url);
        }
        if (named && !pkg.equals(ri.activityInfo.packageName)) {
            throw new IllegalArgumentException(url + " opens in " + ri.activityInfo.packageName + ", not " + pkg);
        }
        start(intent, user);
        return ri.activityInfo.packageName;
    }

    private Apps() {}
}
