package androidx.compose.runtime;

public interface Composer {
    Composer startRestartGroup(int key);

    void startReplaceGroup(int key);

    void startMovableGroup(int key, Object dataKey);

    void endReplaceGroup();
}
