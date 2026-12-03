# Compose source lines through a JVMTI agent (Source Sight #33, #40)

2026-12-03. API 37 emulator (`emulator-5570`, `Pixel_API_37_e`, 1080x2424 at 420 dpi) on `win-pc`, `shell` user, the native testbed (`dev.phonedriver.testbed`, debug build, Compose BOM 2025.10.01: `runtime` and `ui` 1.9.4) built from this branch. The probe was a 7 KB native agent (`libpdtap.so`, x86_64, NDK 27.1) and an 8.9 KB dex read in the app's process, driven by a shell script and a PowerShell client over `adb forward`. Decision D864.

## Question

Can phonedriver read the file and line of each composable on screen in a debuggable app, the way Android Studio's Layout Inspector does, without the failures that ended the JDWP route (D497: the main thread held 338 to 549 ms per read, reads hanging after about 40, nodes placed at the line of the `Column(` around them)?

Kill gates from the brief: right lines, a read under about 150 ms once attached, no hang in 100 reads.

## What Compose keeps, and when

- The compiler writes a `sourceInformation` string for each composable group, for example `C64@2787L13,64@2746L55,66@2856L82,65@2818L233,…:ComposeScreen.kt#puuhs2`: the function's name, then the 0-based line, offset and length of each composable call it makes, in call order, then the file and a hash of its package.
- Compose 1.9.4 stores those strings only for groups inserted after `Composer.collectParameterInformation()`. `WrappedComposition` calls it while composing the root of a `ComposeView` that carries the tag `R.id.inspection_slot_table_set`, and `doSetContent` adds that tag only while the top-level `isDebugInspectorInfoEnabled` is `true`. Nothing in the app sets it; the inspector sets it by reflection. A composition that already ran keeps no strings: 0 groups were readable after attaching to a running app, until the screen was composed again.
- Android Studio covers already-composed views with `HotReloader.saveStateAndDispose` and `loadStateAndCompose`. That keeps `rememberSaveable` state and drops `remember` state, so phonedriver does not do it.
- The package hash is `abs(String.hashCode(package))` in base 36: `dev.phonedriver.testbed` is `puuhs2`, `androidx.compose.material3` is `uh7d8r`, `androidx.compose.runtime` is `9igjgp`, each as it appears in the dump.

## Getting code into the app

| Step | Result |
|---|---|
| `cmd activity attach-agent dev.phonedriver.testbed <code_cache>/libpdtap.so=<code_cache>/pdtap.dex` on the running app | 175 ms for the command; the agent ran on the main thread 433 ms after the command started. |
| The same agent with `am start -S -W … --attach-agent` | The agent is attached before `bindApplication`: `ActivityThread.currentApplication()` is null, the log says `Attaching agent with null`, and Compose classes are not found (`ClassNotFoundException: InspectableValueKt`). |
| The agent waits for JVMTI `ClassPrepare` of `androidx.compose.ui.platform.AndroidComposeView`, takes that class's loader, sets the flag, and starts the reader | Every launch started the reader before the first composition; the first `ComposeView` had its slot table, with no second composition. |
| Cold launch time (`am start -S -W`, `TotalTime`), with and without the agent, taken in turn | 3,917, 3,692, 3,676, 4,015 ms with it; 3,743, 3,516, 3,349 ms without. About 250 ms more, inside the noise of a host running 9 build processes. |
| `run-as com.google.android.apps.maps id` | `run-as: package not debuggable`. The emulator has `ro.debuggable=1`, so `attach-agent` alone would also attach to a release build: the check has to be phonedriver's own. |

The native library and the dex have to be in the app's own `code_cache` (`run-as <app> cp`) for the app to load them; on API 34 and later the dex must be read-only (`chmod 444`).

## Reads

The reader posts one `Runnable` to the main looper, walks every `AndroidComposeView` that `WindowInspector.getGlobalWindowViews()` lists, and writes each group's depth, its `sourceInformation`, and for a layout node the window bounds of the union of the node's coordinates and its modifiers' coordinates. The compose tab gives 1,640 groups, 1,327 with source information, 90.6 KB.

| Block | Main thread held (in the app) | Round trip (client on win-pc) | Guest load at start, end |
|---|---|---|---|
| 100 reads, agent attached at run time | median 11.9 ms, p90 23.6 ms, max 34.9 ms | median 17.9 ms, p90 26.3 ms, max 95.6 ms | 3.28, 3.28 |
| 100 reads, agent attached at launch | first read 76 ms (classes loading); then about 9 ms | median 44.2 ms, p90 66.6 ms, max 141.0 ms (the first read) | 0.91, 1.00 |

- No hang: 303 reads in two processes, every one answered, the app's pid unchanged.
- Memory: the app's PSS went from 77,217 to 78,018 KB over 100 reads (run-time attach) and from 73,991 to 73,799 KB (launch attach).
- The first timing loop through Git Bash (`/dev/tcp`, `date`) read a median of 263 ms; that was the shell's process starts, not the read.

## Lines

Each call's line is the location its caller's `sourceInformation` lists at the call's index among the caller's call groups, as `ui-tooling-data`'s `SlotTree` reads it. Every call of the two Compose screens came out at its own line in `ComposeScreen.kt`:

| Screen | Calls read |
|---|---|
| `compose` | `Column` 64, `Text("Compose title")` 65, `Button` 66, `Text("Compose button")` 69, `Row` 70, `Switch` 73 (three), `BasicTextField` 86, `LazyColumn` 96, the item `Text` 98 (each visible item) |
| `treecompose` | `LaunchedEffect` 118, `Column` 126, `Button` 127, `Text("Compose later")` 127, `Text("Composed $n")` 128 |

Matching a call to an element by its bounds: `LayoutInfo.coordinates` is the node's innermost box, without padding or the 48 dp touch target, so the Button's node read 322 to 427 px where the accessibility tree says 312 to 437. With the union over the modifiers' coordinates the Button reads 311 to 437. The accessibility box still differs where Compose widens it on its own: the list items sit 9 px lower and 32 px wider (overlap 0.80 of the union), the field is taller (0.78), the second and third switches are cut at the field (0.84). An element therefore takes the app's call whose box overlaps it most, at least half of the two boxes' union; on the compose screen that gave the Button 66, each Switch 73, the field 86, the list 96, each item 98 and the title 65.

## Why D497's failures do not apply

No debugger attaches and no thread is suspended: the read is a `Runnable` on the app's own main looper, held 9 to 35 ms. The app keeps answering because nothing in it waits on phonedriver. The line comes from the compiler's per-call location list, which names each call, and not from group keys joined to strings in the dex, which placed nodes at their parent's line.

## Result

The route holds: right lines, reads of 18 to 44 ms at the median, no hang in 303 reads, no memory growth. It needs a debuggable app, Android 10 (API 29) or later (`WindowInspector`; `attach-agent` itself is API 28), and the app started with the agent, which restarts it. The probe was deleted; the reader is built into `launch --source` and `snapshot --source` (D864 to D868).
