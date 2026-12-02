package dev.phonedriver.agent;

import android.media.AudioFormat;
import android.media.AudioRecord;
import android.util.Base64;
import com.genymobile.scrcpy.FakeContext;
import com.genymobile.scrcpy.Workarounds;
import java.io.ByteArrayOutputStream;
import java.lang.reflect.Method;
import org.json.JSONObject;

final class Audio {
    private static final int REMOTE_SUBMIX = 8;
    private static final int MIC = 1;
    private static final long MAX_MS = 30_000;

    private static AudioRecord current;
    private static Thread reader;
    private static ByteArrayOutputStream pcm;
    private static int rate;
    private static volatile boolean running;
    private static String failure;

    static synchronized void start(String source, int sampleRate) throws Exception {
        if (current != null) {
            throw new IllegalStateException("already listening: stop it first");
        }
        int preset = source.equals("mic") ? MIC : REMOTE_SUBMIX;
        AudioRecord record = create(preset, sampleRate);
        if (record.getState() != AudioRecord.STATE_INITIALIZED) {
            record.release();
            throw new IllegalStateException("the audio input did not start");
        }
        record.startRecording();
        current = record;
        rate = sampleRate;
        pcm = new ByteArrayOutputStream();
        failure = null;
        running = true;
        ByteArrayOutputStream sink = pcm;
        reader = new Thread(() -> {
            byte[] chunk = new byte[sampleRate / 5 * 2];
            long end = System.currentTimeMillis() + MAX_MS;
            while (running && System.currentTimeMillis() < end) {
                int n = record.read(chunk, 0, chunk.length);
                if (n < 0) {
                    failure = "the audio input stopped: " + n;
                    return;
                }
                synchronized (sink) {
                    sink.write(chunk, 0, n);
                }
            }
        }, "audio-reader");
        reader.start();
    }

    static synchronized JSONObject stop() throws Exception {
        if (current == null) {
            throw new IllegalStateException("not listening: start it first");
        }
        running = false;
        reader.join(2000);
        AudioRecord record = current;
        current = null;
        try {
            record.stop();
        } finally {
            record.release();
        }
        if (failure != null) {
            throw new IllegalStateException(failure);
        }
        byte[] bytes;
        synchronized (pcm) {
            bytes = pcm.toByteArray();
        }
        JSONObject r = new JSONObject();
        Json.put(r, "rate", rate);
        Json.put(r, "bytes", bytes.length);
        Json.put(r, "pcm_b64", Base64.encodeToString(bytes, Base64.NO_WRAP));
        return r;
    }

    static JSONObject capture(String source, long millis, int sampleRate) throws Exception {
        if (millis < 100 || millis > MAX_MS) {
            throw new IllegalArgumentException("millis must be 100 to " + MAX_MS);
        }
        start(source, sampleRate);
        Thread.sleep(millis);
        return stop();
    }

    // scrcpy's reflection into AudioRecord fails on Android 17 (no field mChannelCount); there the builder takes the
    // agent's fake context. On older releases the builder has no setContext and the reflection is the way in.
    private static AudioRecord create(int preset, int rate) throws Exception {
        Method setContext = null;
        for (Method m : AudioRecord.Builder.class.getDeclaredMethods()) {
            if (m.getName().equals("setContext")) {
                setContext = m;
            }
        }
        if (setContext == null) {
            return Workarounds.createAudioRecord(preset, rate, AudioFormat.CHANNEL_IN_MONO, 1,
                    AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT);
        }
        AudioRecord.Builder builder = new AudioRecord.Builder();
        setContext.invoke(builder, FakeContext.get());
        return builder.setAudioSource(preset)
                .setAudioFormat(new AudioFormat.Builder().setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(rate).setChannelMask(AudioFormat.CHANNEL_IN_MONO).build())
                .build();
    }

    private Audio() {}
}
