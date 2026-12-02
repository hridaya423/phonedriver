package dev.phonedriver.testbed;

import android.app.Activity;
import android.content.Intent;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioTrack;
import android.net.Uri;
import android.view.View;
import android.widget.TextView;

/**
 * The `tone` screen (`dev.phonedriver.testbed://tab/tone?hz=440`): plays that sine tone for 6 s and logs
 * {"ev":"tone","hz":...} when it starts.
 */
final class Tone {
    private static final int RATE = 16000;
    private static int hz = 440;

    static void fromIntent(Intent intent) {
        Uri u = intent == null ? null : intent.getData();
        String t = u == null ? null : u.getQueryParameter("hz");
        if (t != null) {
            hz = Integer.parseInt(t);
        }
    }

    static View screen(Activity a) {
        TextView view = new TextView(a);
        view.setTextSize(20);
        view.setText("Playing " + hz + " Hz");
        int frames = RATE * 6;
        short[] pcm = new short[frames];
        for (int i = 0; i < frames; i++) {
            pcm[i] = (short) (Math.sin(2 * Math.PI * hz * i / RATE) * 12000);
        }
        AudioTrack track = new AudioTrack.Builder()
                .setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
                .setAudioFormat(new AudioFormat.Builder().setSampleRate(RATE)
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setChannelMask(AudioFormat.CHANNEL_OUT_MONO).build())
                .setBufferSizeInBytes(pcm.length * 2)
                .setTransferMode(AudioTrack.MODE_STATIC)
                .build();
        track.write(pcm, 0, pcm.length);
        track.play();
        Events.emit(Events.put(Events.event("tone"), "hz", hz));
        view.addOnAttachStateChangeListener(new View.OnAttachStateChangeListener() {
            @Override
            public void onViewAttachedToWindow(View v) {}

            @Override
            public void onViewDetachedFromWindow(View v) {
                track.release();
            }
        });
        return view;
    }

    private Tone() {}
}
