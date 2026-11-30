# Flutter testbed

Flutter 3.50.1 stable (Dart 3.14.0), created with `flutter create --empty --platforms android,ios`. `material_ui` as `pubspec.lock` pins it. Android SDK 36, JDK 17 or later. Package `dev.phonedriver.testbed.flutter`.

Turn the tool's reporting off before its first run: `flutter --disable-analytics`, or set `reporting=0` in `dart-flutter-telemetry.config` (under `%APPDATA%\.dart-tool` on Windows, `~/.dart-tool` on macOS), which sends no opt-out event.

## Windows

```
cd testbeds\flutter
<flutter>\bin\flutter.bat build apk --debug
```

## macOS

```
cd testbeds/flutter
<flutter>/bin/flutter build apk --debug
```

The APK is `build/app/outputs/flutter-apk/app-debug.apk`. Every press, change, scroll end and screen change is a JSON line under the logcat tag `PUTB`.
