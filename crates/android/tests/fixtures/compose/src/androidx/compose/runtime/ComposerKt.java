package androidx.compose.runtime;

public final class ComposerKt {
    public static void sourceInformation(Composer composer, String information) {}

    public static void sourceInformationMarkerStart(Composer composer, int key, String information) {}

    public static void traceEventStart(int key, int dirty1, int dirty2, String info) {}

    public static void sourceInformationMarkerEnd(Composer composer) {}
}
