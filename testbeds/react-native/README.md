# React Native testbed

React Native 0.88.1 (new architecture, Hermes), React 19.3.0, created with `@react-native-community/cli` 21.0.0. Libraries: `@react-native-picker/picker` 2.13.1, `@react-native-community/slider` 5.2.2, `react-native-webview` 14.0.1, `react-native-safe-area-context` 5.11.1. Node 24, JDK 17 or later, Android SDK 36 with NDK 27.1.12297006. Package `dev.phonedriver.testbed.rn`.

The debug APK carries its JavaScript bundle (`debuggableVariants = []`) and has dev support off (`useDevSupport = false`), so it starts without Metro: with dev support on it waited 10 to 12 s for a Metro server before it ran the bundle. React Native's debug manifest asks for `ACCESS_LOCAL_NETWORK` to reach Metro, and on Android 17 the prompt for it came up at every start and held the first render; the app's manifest removes it.

## Windows

```
cd testbeds\react-native
npm ci
cd android
gradlew.bat --no-daemon assembleDebug
```

## macOS

```
cd testbeds/react-native
npm ci
cd android
./gradlew --no-daemon assembleDebug
```

Set `NPM_CONFIG_UPDATE_NOTIFIER=false` to keep npm from checking for a newer npm. The APK is `android/app/build/outputs/apk/debug/app-debug.apk`. Every press, change, scroll end and screen change is a JSON line under the logcat tag `PUTB`.
