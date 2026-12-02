package dev.example;

import androidx.compose.runtime.Composer;
import androidx.compose.runtime.ComposerKt;

public final class Screen {
    public static void screen(Composer c, int x, Object tag) {
        c.startRestartGroup(-565217106);
        ComposerKt.sourceInformation(c, "C(Screen)12@300L10,13@340L9:Screen.kt#abc12");
        ComposerKt.sourceInformationMarkerStart(c, 123456, "CC(remember):Screen.kt#abc12");
        if (x > 3) {
            x = x * 2;
        }
        ComposerKt.sourceInformationMarkerEnd(c);
        c.startReplaceGroup(77);
        ComposerKt.sourceInformation(c, "*5@10L3");
        c.endReplaceGroup();
        c.startMovableGroup(88, tag);
        ComposerKt.sourceInformation(c, "C(Other)9@1L1:Screen.kt#abc12");
        c.startReplaceGroup(x + 1);
        ComposerKt.sourceInformation(c, "C(Computed)1@1L1:Screen.kt#abc12");
        long wide = x;
        wide = wide * 31 + 7;
        c.startReplaceGroup(99);
        ComposerKt.sourceInformation(c, "C(AfterWide)2@1L1:Screen.kt#abc12");
    }

    public static void lambdaBody(Composer c, int changed) {
        ComposerKt.sourceInformation(c, "C46@100L5,47@130L9:Screen.kt#abc12");
        if (changed > 1) {
            ComposerKt.traceEventStart(51907373, changed, -1, "dev.example.Screen.lambda (Screen.kt:45)");
        }
    }

    public static int table(int x) {
        switch (x) {
            case 1: return 5;
            case 2: return 7;
            case 9: return 11;
            default: return 0;
        }
    }
}
