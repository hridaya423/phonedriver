package dev.phonedriver.testbed;

import android.app.Activity;
import android.content.res.Configuration;
import android.os.Bundle;
import android.widget.TextView;

/**
 * The fold screen (`dev.phonedriver.testbed://fold`): shows the window's size in dp and logs each one as
 * {"ev":"posture","w":...,"h":...}. It handles the size change itself, so a foldable that opens or closes does not
 * restart it.
 */
public final class FoldActivity extends Activity {
    private TextView view;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        view = new TextView(this);
        view.setTextSize(20);
        setContentView(view);
        report(getResources().getConfiguration());
    }

    @Override
    public void onConfigurationChanged(Configuration c) {
        super.onConfigurationChanged(c);
        report(c);
    }

    private void report(Configuration c) {
        Events.emit(Events.put(Events.put(Events.event("posture"), "w", c.screenWidthDp), "h", c.screenHeightDp));
        view.setText("Window " + c.screenWidthDp + "x" + c.screenHeightDp + " dp");
    }
}
