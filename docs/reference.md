# Reference

Moved out of the README. Commands use the current binary name, `phonedriver`.

## Install

One line gets you the prebuilt binary. Each artifact has the Android agent inside.

The shortest route is `npx`. The `phonedriver` npm package is a small launcher: on first run it downloads the binary for your platform from GitHub Releases, checks its SHA-256, caches it and runs it. It contacts GitHub only for that download and sends no telemetry.

```sh
npx -y phonedriver init                                   # add it to every agent on this machine, then check the devices
npx -y phonedriver --version                              # try it
claude mcp add phonedriver -- npx -y phonedriver mcp      # or add it to Claude Code by hand
```

### One command: `start`

`phonedriver start` takes a machine from nothing to a phone that answers, or stops at the one thing you must do. It runs the existing commands in order and prints one line each, a mark and the fact: `✓` done, `·` noted, `!` a warning, `✗` a failure with `fix:` under it, `?` a question.

1. The device list. With a device connected, the next step is 4.
2. `doctor`'s checks of adb and Xcode, and its offer to download adb when none is installed (asked only where there is no Xcode: on a Mac only Android needs adb).
3. `boot` of the first device that can be started: a Simulator on a Mac, an Android virtual device elsewhere. `--device <name>` starts that one. The Simulator start was run on a Mac with nothing connected; on Android a virtual device named with `--device` was run from its saved state, and a start with nothing named or from a cold boot was not proven.
4. `init`'s agents: each agent found gets the server, as `init --register-only` does.
5. One snapshot. When it fails, `doctor`'s checks of that device follow with their fixes.

```console
$ phonedriver start
phonedriver 0.2.0
  ✓ Xcode 27.0
  · no phone connected, starting iPhone 17 (Simulator)… 22 s
  ✓ Claude Code knows phonedriver; restart it (added, for every project)
  ✓ iPhone 17 · iOS 26.5 · SpringBoard · 13 elements · 5.0 s

  try   phonedriver snapshot
        phonedriver tap "Maps"
        phonedriver live
```

With a device connected and every agent already set up, `start` says so in three lines, the last with the time it took.

Anything that downloads, pairs, signs or changes a setting is asked first, `[y/N]`, one question at a time; anything but yes does nothing. Without a terminal (an agent running it) nothing is asked: `start` stops at the first question with exit code 3 and names the command that answers it, for example `phonedriver doctor --install-adb` after the person accepts Google's terms. `--yes` answers only the questions listed as safe below, and none is: it never answers a download, and never a question that changes how a phone is reached or set up. Decision D521. Exit codes are the other commands': 0 ready, 3 a person must act, 4 no device connected or none to start. Decisions D232 and D233.

The questions `start` asks:

| Question | When | `--yes` | Without a terminal |
|---|---|---|---|
| Install adb (Google's Platform-Tools, D146) | no adb and no working Xcode | never | stops, exit 3, names `phonedriver doctor --install-adb` |
| Keep an iPhone on Wi-Fi (`ios wifi on`, D47) | an iPhone on the cable, the first time `start` sees it | never: not asked either, a `·` line names the command (D521) | a `·` line names the command; `start` goes on |
| Keep an Android phone on Wi-Fi (`pair`) | an Android 11 or later phone on USB, the first time | never: a person scans the QR code | a `·` line names the command; `start` goes on |

The Wi-Fi offer is a convenience, not a step to a phone that answers, so without a terminal it does not stop `start`. A person's answer to it is kept per phone in `<home>/start-wifi` (one `<id> yes|no` line each) and not asked again; delete the line to be asked again. `ios wifi off` takes an iPhone off Wi-Fi.

`start` keeps the id of the device it ended on in `<home>/default-device` (`<home>` is `PHONEDRIVER_HOME`, else `~/.phonedriver`). With several devices connected, a command that names none takes that device when it is one of them; `--device` and `PHONEDRIVER_DEVICE` always win. Delete the file to clear it; the next `start` writes it again. Decision D234.

`init` looks for five agents and prints one line for each:

```console
$ npx -y phonedriver init
Claude Code  added, for every project
Codex        already there
Cursor       added to /Users/you/.cursor/mcp.json
VS Code      not found
Gemini CLI   not found

Restart your agent so that it loads phonedriver, then ask it: Open Settings and turn on dark mode.
```

The doctor checks follow (`--register-only` leaves them out, `--dry-run` changes nothing). Claude Code and Codex are asked through their own `mcp add` (Claude Code with `--scope user`). Cursor (`~/.cursor/mcp.json`), VS Code (the user profile's `mcp.json`) and Gemini CLI (`~/.gemini/settings.json`) get the entry in their file; the file's other keys are kept, and its keys come back in alphabetical order. A file that is not plain JSON, or that already has another `phonedriver` entry, is not touched: the line says why and prints the entry to paste. Started through `npx`, the entry is `npx -y phonedriver mcp` (`cmd /c npx ...` on Windows); started as an installed binary, it is `phonedriver mcp`, or the binary's full path when that name is not on `PATH`.

`init --skill` also puts [`SKILL.md`](../SKILL.md) where each agent it found reads a person's own skills: `~/.claude/skills/phonedriver/` for Claude Code, `~/.copilot/skills/phonedriver/` for VS Code, and `~/.agents/skills/phonedriver/` for Codex, Cursor and Gemini CLI, which share that folder. Each line then ends with what became of it:

```console
$ npx -y phonedriver init --skill
Claude Code  added, for every project · skill written to /Users/you/.claude/skills/phonedriver/SKILL.md
Codex        already there · skill written to /Users/you/.agents/skills/phonedriver/SKILL.md
Cursor       added to /Users/you/.cursor/mcp.json · skill already at /Users/you/.agents/skills/phonedriver/SKILL.md
```

A `SKILL.md` that is already there with other text is left as it is, and the line says to delete it first. Plain `init` installs no skill, because beside the MCP server it costs more than it saves: the server already sends its instructions to every agent, and in our runs an installed skill was opened in 2 of 6 and used about 8% more tokens. It is for an agent that drives the `phonedriver` command line with no MCP server, which has no other guide, and for anyone who wants it.

The installers below put a permanent `phonedriver` on your `PATH` instead.

```sh
# macOS and Linux
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/hridaya423/phonedriver/releases/latest/download/phonedriver-installer.sh | sh

# Homebrew (macOS and Linux)
brew install hridaya423/tap/phonedriver
```

```powershell
# Windows
powershell -ExecutionPolicy Bypass -c "irm https://github.com/hridaya423/phonedriver/releases/latest/download/phonedriver-installer.ps1 | iex"
```

The shell and PowerShell installers put `phonedriver` in `$CARGO_HOME/bin` (`~/.cargo/bin`) and add it to your `PATH`. The iOS Simulator runner needs no download: its sources are inside the binary, and the first command that needs it builds it on your Mac with Xcode.

To build from source instead, use Rust 1.99 or later.

```sh
cargo build --release
```

The build packs the Android agent, so it needs the Android SDK with build-tools **37.0.0** and platform **android-37.0** (`ANDROID_HOME`, falling back to `ANDROID_SDK_ROOT`, then `/opt/homebrew/share/android-commandlinetools`), `d8` and JDK 17. Override the versions with `ANDROID_BUILD_TOOLS` and `ANDROID_PLATFORM`. If anything is missing the build says exactly what and how to get it. To skip that step, set `PHONEDRIVER_AGENT_JAR` to a built `phonedriver-agent.jar` (`bash android-agent/build.sh` makes one; none is published yet).

**iOS only, no Android toolchain:**

```sh
cargo build --release -p phonedriver --no-default-features
```

That binary has no Android support (`phonedriver doctor` skips the Android checks). Run the tests with the default features. The binary is `target/release/phonedriver`.

```console
$ target/release/phonedriver version
phonedriver 0.1.8
```

To use a binary you built instead of the npm package, register it with your client by its full path: `claude mcp add phonedriver -- "$PWD/target/release/phonedriver" mcp`.

Run `phonedriver doctor`. It checks adb, each Android device, the agent, UiAutomation, the video stream, Xcode, the simulators, and the permissions of the daemon socket. Each line says `ok`, `warn` or `fail`, and a fix follows every line that is not `ok`. Android allows one UiAutomation client, so while phonedriver's agent runs, `adb shell uiautomator dump` and other UiAutomation tools are killed (exit 137); the `uiautomation` line says so, and `phonedriver daemon stop` frees it. Without `--device` it checks the host and lists every device, and it probes (starts the agent or the runner on) only emulators and Simulators that no live session holds; a physical phone or tablet, and any device another live session holds, is listed with one `not probed` line that says why and gives `phonedriver doctor --device <id>`. `--all-devices` probes physical devices too, still skipping devices another live session holds. `--device <id>` probes that device and nothing else, even if a session holds it. On each Simulator it probes, the `touch` line checks that a touch arrives: from the home screen it swipes down, which opens Spotlight, then brings back the app that was in front. When nothing opens, the line fails with `touches are not reaching this Simulator` and says to shut the Simulator down and boot it; in a terminal `doctor` offers to do that, `[y/N]` (D246). Devices the [device list](#devices-an-agent-must-not-touch) hides are not shown. `phonedriver init` runs the default form.

With no adb installed (none on the `PATH`, in the SDK `ANDROID_HOME` names or in Android Studio's), `doctor` and `init` in a terminal offer to download Google's Android Platform-Tools 37.0.3 (16.6 MB on macOS) into `<home>/platform-tools`, after you accept Google's [Android SDK License Agreement](https://developer.android.com/studio/terms). The file is checked against a pinned SHA-256, and an adb installed elsewhere always wins. An agent has no terminal to ask in: `doctor` then prints `adb  not installed`, and the agent asks you before it runs `phonedriver doctor --install-adb`. Decision D146.

```console
$ phonedriver doctor
ok    adb server       0029 at 127.0.0.1:5037
warn  android devices  none connected
      fix: Connect a phone with USB debugging on, or start an emulator; `adb devices` lists what adb sees.
ok    xcode            Xcode 27.0, Build version 27A266a
warn  simulators       none booted
      fix: `phonedriver boot` lists the ones that can be started; `phonedriver boot <name>` starts one.
ok    daemon socket    /Users/you/.phonedriver/run/daemon.sock mode 600 in a directory of mode 700
```

On a machine with a phone attached, the phone's line is `warn  agent android:R5CT123  not probed: a physical device, which doctor leaves alone unless asked`, followed by `fix: Run `phonedriver doctor --device android:R5CT123` to probe it.`

The CLI runs the same loop. `phonedriver skill` prints [`SKILL.md`](../SKILL.md), the instructions an agent reads before it uses the tools.

```sh
phonedriver devices
phonedriver snapshot
phonedriver tap "Dark theme"
phonedriver wait settled
```

### Start a simulator or an emulator

With nothing running, phonedriver starts an iOS simulator (Xcode installed) or an Android virtual device (one made in Android Studio):

```console
$ phonedriver boot
ID                                        MODEL      OS
sim:E02FE8A6-5F1E-405E-A263-2E828218BE5F  iPhone 17  iOS 26.5
$ phonedriver boot "iphone 17"
booted sim:E02FE8A6-5F1E-405E-A263-2E828218BE5F · iPhone 17 · iOS 26.5
```

The name is the model in any case, or the id; when several simulators have the name, the one with the newest system starts. It boots without a window (`open -a Simulator` shows it). A Simulator that is shut down while phonedriver holds it answers the next call `disconnected` at once with the hint to `boot` it, and stays off (decisions D797, D844, D846). Over MCP it is `devices` with `boot: "iPhone 17"`. An iOS 27 Simulator read in the first seconds after a boot names no app in front until phonedriver restarts its `CoreSimulatorBridge`, which it does by itself: that first read takes about 10 to 20 s. Status bar overrides made before the restart stay on screen, though `simctl status_bar list` no longer shows them (decision D850). When nothing is connected, every command's error names what can be started (`no device is connected; can be started: iPhone 17 (iOS 26.5)`), so an agent can start one and go on. Decision D77.

Android virtual devices are in the same list, and start the same way:

```console
$ phonedriver boot
ID                       MODEL                OS
avd:Pixel_API_37         Pixel_API_37         Android API 37
avd:Pixel_Tablet_API_37  Pixel_Tablet_API_37  Android API 37
avd:Pixel_API_31         Pixel_API_31         Android API 31
avd:Pixel_API_26         Pixel_API_26         Android API 26
$ phonedriver boot pixel_api_37
booted android:emulator-5554 · Pixel_API_37 · Android API 37
```

phonedriver runs the SDK's `emulator` program (from `ANDROID_HOME`, `ANDROID_SDK_ROOT`, the folder Android Studio installs to, or the `PATH`) and returns when Android says it has booted. The emulator keeps running after phonedriver's daemon stops; `adb -s emulator-5554 emu kill` stops it. A first boot can take minutes, and on a slow or busy machine the first command after it may still fail while Android settles; a later boot resumes from the emulator's saved state in seconds. With `ADB_SERVER_SOCKET` set (adb on another machine), no virtual device is listed. Decision D79.

### Copy a Simulator

`fork` makes copies of an iOS Simulator that holds an app with its state, so many agents can start from it:

```console
$ phonedriver fork "iPhone 17" -n 2
ok forked iPhone 17 into 2 · 36.3 s
sim:F1A2…  iPhone 17 (fork 1)  booted
sim:9C0D…  iPhone 17 (fork 2)  booted
$ phonedriver fork list
sim:F1A2…  iPhone 17 (fork 1)  of sim:E02F…  booted  held by agent1
$ phonedriver fork rm --all
ok removed 2 forks
```

Each copy is a device of its own: `devices` lists it, a session leases it, and an app's data in one copy is not the source's or another copy's. A copy carries what is on the source's disk (apps, their data, `UserDefaults`, settings, keychain files) and boots cold, so nothing that was running comes with it. The source has to be shut down; for one that is on, `fork --stop` shuts it down for the copy and starts it again, and refuses while a session holds it. Copies are named `<source> (fork N)`, kept in their own device set (`sims` under the phonedriver home), so Xcode's and `simctl`'s device lists do not show them, and recorded in `forks.json`; `fork rm` deletes only those, and refuses one a session holds. On a quiet Mac mini (iPhone 17; `docs/spikes/ios.md`, F1) `simctl clone` made each copy in 3.3 s and 7.5 MB, four booted together in 19.6 s, and a booted copy took about 1.2 GB of memory; on a busy one `fork` made two in 36 to 54 s. `fork` is a command, not an MCP tool. Decisions D159, D191.

### Save an app's data and go back to it

```console
$ phonedriver checkpoint signed-in --app Shop
ok checkpoint "signed-in" · Shop's data, 238 KB · 1.3 s · the app was started again
$ phonedriver rewind signed-in
ok rewound Shop's data to "signed-in" (saved 12 minutes ago, 238 KB) · 2.5 s
app dev.example.shop (Shop)
...the screen after the rewind, as launch gives it...
$ phonedriver checkpoint list
$ phonedriver checkpoint rm signed-in
```

`checkpoint <name> --app Shop` stops the app, copies its data folder (a copy-on-write clone on a Simulator, a `tar` on Android), keeps it under the phonedriver home and starts the app again. Without `--app`, an Android emulator saves its **whole state** (disk, memory, every running app; about 320 MB on an API 31 image, in 2 s), and a Simulator saves the app in front. `rewind <name>` replaces the app's data with the saved copy, so what the app holds now is gone, then starts it on its first screen and prints the screen. A checkpoint belongs to the device it was made on. The data is the app's own files, databases and preferences; what the system keeps for the app elsewhere (the Simulator's keychain, a granted permission, an account on the device) is not in it. On a Simulator any app's data is taken; the runs used the testbed. On an Android emulator the app has to be a debug build (`run-as`) or the image has to give root (a Google APIs image does, a Play Store one does not); a release app on a phone cannot be read, and the reply says so. On a physical phone only an app phonedriver installed is saved or replaced, as for `apps clear`. A rewind is refused while another session holds the device. `rewind` of a whole-device checkpoint loads the emulator's saved state in about 4 s and prints the saved screen; every ref read before it is stale. The emulator's own snapshots (`default_boot` and the person's) are never touched: phonedriver's are called `pd-<name>`. Decisions D160, D161.

### iPhone or iPad

A physical iOS device needs the runner signed with your Apple developer team (a free Apple ID is meant to work, not run here, see [#69](https://github.com/hridaya423/phonedriver/issues/69); its signature lasts 7 days, and the next command after that signs the runner again by itself). Plug the device in, unlock it, then:

```sh
phonedriver ios setup                  # signing team, pairing, Developer Mode, developer disk image, then the runner
phonedriver --device ios:<udid> snapshot
```

phonedriver reads the team from this Mac's Apple Development certificate. To make one, sign in under Xcode > Settings > Accounts, choose Manage Certificates and add an Apple Development certificate. With certificates for several teams, set `PHONEDRIVER_TEAM` to the ID of the one to use. The ID is the certificate's organizational unit. It is not the ID in parentheses that `security find-identity` prints after your name.

The runner is signed as `dev.phonedriver.runner.<team ID>`, so each team registers an app ID of its own (a free account can register ten a week, and this one is registered once). To sign it as another ID, set `PHONEDRIVER_BUNDLE_ID`. If macOS holds your certificate and will not sign with it, `phonedriver ios setup` says why: `CSSMERR_TP_NOT_TRUSTED` most often means Apple's "Worldwide Developer Relations - G3" intermediate certificate is missing from the keychain, and [Apple's certificate page](https://www.apple.com/certificateauthority/) has it.

Without a team, the command stops with exit code 3 and says so. If the device has never been used with that team, the command stops with exit code 3 and asks for `phonedriver ios register`, which lets Xcode add the device to the team's Apple developer account (an account holds 100 iPhones a year). With a booted Simulator and an iPhone that has no team, the Simulator is the default device. If you set `PHONEDRIVER_TEAM` or `PHONEDRIVER_BUNDLE_ID`, run `phonedriver daemon stop` afterwards: the daemon reads them when it starts.

#### iPhone without the cable

After the setup above, with the device still on the cable:

```sh
phonedriver ios wifi on
```

Unplug it. While the device and the Mac are on the same Wi-Fi network, `phonedriver devices` still lists it and most verbs work; `launch --net` and, from a Mac, `clipboard` need the cable. An iPhone over Wi-Fi has not been run on 0.2.0. `phonedriver doctor` says `over Wi-Fi` or `over USB`. The device answers only computers it already trusts. `phonedriver ios wifi off` stops it.

On a Mac over Wi-Fi, what phonedriver sends to the runner on the phone and what the runner sends back, screens and typed text included (`--secret` text too), crosses the network unencrypted. Only phonedriver can drive the runner, because it must prove the token the runner was started with (decision D106), but anyone who can read the network's traffic can read that stream. Use the cable for secrets, or a network you trust. Off a Mac, the runner's traffic goes through the Wi-Fi pairing's encrypted tunnel, and phonedriver checks that the device on the network is the one it paired with on the cable. A pairing made before 0.1.7 cannot be checked: plug the phone in once and run `phonedriver ios wifi on` again.

Tested on an iPhone 13 Pro Max (iOS 27.0.1) on one network. An iPhone 14 Plus (iOS 26.1) was found and answered over Wi-Fi; taps on it were not run. A sleeping device stops answering on Wi-Fi until it wakes. phonedriver does not unlock an iPhone. From 0.1.4 it keeps an iPhone awake for 10 minutes after each use and stops on `phonedriver release`; in 0.1.3, set Settings > Display & Brightness > Auto-Lock to Never for a long task. The experimental CoreDevice tier was run on the cable only.  See decision D47.

## Environment variables

| Name | Default | Meaning |
|---|---|---|
| `PHONEDRIVER_HOME` | `~/.phonedriver` | Where the daemon keeps its socket (`run/`), `daemon.log`, `traces/`, `tmp/` and the iOS `runner/` builds. Set it to run a separate daemon. On macOS the socket path must stay under about 100 bytes. |
| `PHONEDRIVER_SOCKET` | under `PHONEDRIVER_HOME` (else `$XDG_RUNTIME_DIR/phonedriver`) | The daemon's socket or named pipe. Point it at an `ssh -L` forward to use a remote machine's devices. |
| `PHONEDRIVER_DEVICE` | none | The device to use when `--device` is not given. Also read by `phonedriver mcp`. `<id>+<name>` is a lane of an Android device ([several agents on one phone](#several-agents-on-one-android-phone)). |
| `PHONEDRIVER_DISPLAY` | `main` | `hidden` makes the Android agent work on a second screen the person holding the phone cannot see (Android 13 and later; `--display hidden` does the same). Read by the CLI, `phonedriver mcp` and `doctor`. A call in the other mode reconnects, which takes a few seconds. Tested on an emulator and a HONOR X8 (Android 13); some makers' builds may refuse it. The phone has to be unlocked: on a locked phone the call fails with "The device is locked" and the phone stays asleep. While the agent works, the phone's own screen is kept on, so the phone does not lock under it (D86). |
| `PHONEDRIVER_SESSION` | `default` | The session name, as `--session`. |
| `PHONEDRIVER_TEAM` | the team of this Mac's Apple Development certificate | Apple developer team ID that signs the iOS runner on a physical device. Needed only with certificates for several teams. |
| `PHONEDRIVER_BUNDLE_ID` | `dev.phonedriver.runner.<team ID>` | The bundle ID the iOS runner is signed as for a physical device, on a Mac. Needed only when your team must use an ID of its own. The app on the device is this ID with `.xctrunner` after it. |
| `PHONEDRIVER_IOS_TIER` | unset | `coredevice` drives an iOS 27 device through its developer services with nothing installed, `runner` through the runner. Unset: the runner, or nothing installed when no runner can be had (no signing team on a Mac, none installed off one; D145). The no-install tier is experimental; when it was chosen this way, a session's first device line ends `nothing installed, the experimental route: \`phonedriver ios setup\` installs the runner` (D261). A screen the phone's accessibility service gave no elements for is read from its picture, and the reply says why in a `hint:` line once per app: the app did not answer, or the service answers for no app, and what brings reads back (D265). |
| `PHONEDRIVER_SIM_HID` | on | `0` sends a Simulator's touches through the iOS runner, as a physical iPhone's go, instead of through the Simulator's own input port. A tap then starts the runner. For proving the path an iPhone takes without one (decision D670). |
| `PHONEDRIVER_SIM_RUNNER` | off | `1` starts the iOS runner with every Simulator and reads its tree, presses its buttons and takes its screenshots through it, as before 0.2.0. Without it a Simulator is read through simio and the runner starts when text, several fingers, a web page or a list that scrolls needs it. Read when the daemon starts. Use it to tell whether a difference on a Simulator comes from simio. |
| `PHONEDRIVER_GUARD` | on | `off` stops phonedriver asking the human before a tap that spends money or cannot be undone (`Place order`, `Pay`, `Delete account`), and lifts every check on a physical device as `force` does: `shell` runs `input`, call intents, wipes and deletes from the storage root, `setting` writes what the device asks its user to confirm, and `open` takes a link that places a call. Set it for `phonedriver mcp` or the CLI only when you grant the agent full autonomy. See [The approval guard](#the-approval-guard). |
| `PHONEDRIVER_ASK` | none | A comma list of more kinds of tap to ask the human about, besides payments and account deletion: `send` (Send, Reply, Post, Share), `delete` (Delete, Remove, Erase, Clear all) and `install` (Install, Uninstall). For example `PHONEDRIVER_ASK=send,delete`. Read by `phonedriver mcp` and the CLI; a name that is not one of these stops the command with exit code 2. `PHONEDRIVER_GUARD=off` and `autonomous: true` skip these questions too. See [The approval guard](#the-approval-guard). |
| `PHONEDRIVER_NOTIFY` | on | `off` stops the daemon raising a desktop notification when a phone needs a person: a locked device, a prompt only a person answers, an approval the guard holds, a `wait human`. The daemon sends none without a desktop session either (Linux with no `DISPLAY`, `WAYLAND_DISPLAY` or `DBUS_SESSION_BUS_ADDRESS`; Windows in session 0, as an ssh logon or a service is). Read where the daemon starts: run `phonedriver daemon stop` after changing it. |
| `PHONEDRIVER_ALLOW_DEVICES` | none | A comma list of devices the daemon may use, for example `android:emulator-5554,android:R5CT123`. Every other device behaves as if it were not connected. See [Devices an agent must not touch](#devices-an-agent-must-not-touch). The daemon reads it when it starts: run `phonedriver daemon stop` first if one is running. |
| `PHONEDRIVER_DENY_DEVICES` | none | A comma list of devices the daemon never lists, connects to or pushes the agent to, even with `--force`. Same entries and same rules as the allow list; a device named here is hidden even when the allow list names it too. |
| `PHONEDRIVER_APPS_UNDER_TEST` | none | A comma list of package names, such as `com.example.app,com.example.other`: apps of yours that Gradle or Android Studio installed, not phonedriver. On a physical Android phone `apps clear`, `uninstall`, `grant`, `revoke` and `launch --grant` touch only apps phonedriver installed; the packages listed here count as installed by you. The daemon reads it when it starts, so set it in the environment of the command that starts it (for an MCP client, the server's `env`; see [Claude Code](/docs/claude-code/#an-app-you-are-developing)) and run `phonedriver daemon stop` first if a daemon is running. It is the person's setting and there is no tool argument for it, so an agent cannot add an app to the list. |
| `PHONEDRIVER_APP_SCOPE` | none | A comma list of package names, such as `com.example.app`: the only apps the agent may read or act in (see [App scope](#app-scope)). Not the same as `PHONEDRIVER_APPS_UNDER_TEST`, which says which apps phonedriver may clear or uninstall on a physical phone and restricts nothing else. The daemon reads it when it starts; a client that sets a scope the running daemon was not started with is refused until `phonedriver daemon stop`. There is no tool argument for it, so an agent cannot set or clear it. |
| `PHONEDRIVER_HOST_SHELL` | off | `1` lets `shell` act on this computer as well as the device: on an iOS Simulator it runs any program (without it only `defaults` and `log show|stream`, with no file named) and the `simctl` forms that read or write a Mac file, on an Android emulator it sends any console command. Read when the daemon starts; see [Shell](#shell) and decision D108. |
| `PHONEDRIVER_EMULATOR_ARGS` | none | Extra flags, separated by spaces, that `boot` puts after the ones it sets when it starts an Android emulator (`-no-window -no-audio` on a machine with no display). Read when the daemon starts. See [A camera and a place for the device](#a-camera-and-a-place-for-the-device-emulator-simulator). |
| `PHONEDRIVER_FILES` | none | The one folder on the machine with the device that `files` copies from and to (an absolute path). Without it every transfer and every listing is refused. For the MCP server, set it in the server's `env`. |
| `PHONEDRIVER_SECRET` | none | The text for `type --secret`, instead of stdin. The daemon shows it as `•••` wherever it later appears on a screen it reads or in a command's output, until the daemon stops; a screenshot still shows what the phone shows. |
| `PHONEDRIVER_SIM_SECRET_KEYS` | off | `1` types a Simulator's secrets as keys instead of setting them on their field, for a web page's field or a multi-line view, which cannot be set. Keys go to whatever has the keyboard, so an app that comes to the front meanwhile can receive some of the secret. Read when the daemon connects the Simulator; there is no tool argument for it (D625). |
| `PHONEDRIVER_REPLAY_SECRET_ANY_FIELD` | off | `1` lets `replay` type a secret it reads from `PHONEDRIVER_SECRET_*` into any field. Without it a replayed secret goes only into a password or one-time code field (D105). Read by the process that replays: the CLI, or the MCP server. |
| `PHONEDRIVER_TRACE_FULL` | off | `1` keeps observation text and the text of text targets in the traced requests (the daemon reads it at start). Replies are traced as returned either way: a summary or an error can name an element, as in `tapped @e6 "Busy"` or `no element matches "Pay"`. On an iPhone with nothing installed it also writes every message to and from the accessibility service to `daemon.log` as `ax <ms> …` lines, and why the video stream ended (D265): its time and direction, kind, selector, request, attribute, notification and error, elements as process and object numbers, the kind of each answer and its size in bytes, and the bundle id of the app in front. They hold nothing an element shows. On a Simulator it writes one `ax <ms> simio <op> <n> ms` or `ax <ms> runner <op> <n> ms, <w> ms waiting` line per request to simio or the runner, and on an iPhone or iPad driven through the runner the latter, which tells how many reads a call made, through which route, and how long each took (D285). `w` is the part of `n` spent waiting for the request in front of it, often a polled screenshot (D771). |
| `PHONEDRIVER_CRASH_PUSH` | off | `1` has Android tell phonedriver of an app's crash or hang as it happens, through the activity controller. A stall there can restart the phone's system; no physical phone has run it. See [Logs and crashes](#logs-and-crashes) and D685. Read when the daemon starts. |
| `PHONEDRIVER_TREE_AUDIT` | off | Android: `1` has every tree read come with a whole walk of the screen and writes to `daemon.log` whether the answer matched it, without the tree's text (D638). It doubles the work of a read. Read when the daemon starts. |
| `PHONEDRIVER_TRACE_SCREENS` | off | `1` copies every screenshot next to its trace file. |
| `PHONEDRIVER_AGENT_JAR` | built by `android-agent/build.sh` | Build time only: use this prebuilt Android agent jar. |
| `ADB_SERVER_SOCKET` | `tcp:127.0.0.1:5037` | The adb server to use, for example a tunnel to another machine. |
| `PHONEDRIVER_TEST_DEVICE`, `PHONEDRIVER_TEST_IOS_UDID`, `PHONEDRIVER_BENCH`, `PHONEDRIVER_BIN` | none | Tests and benchmarks only. |

The runner's own `PHONEDRIVER_PORT`, `PHONEDRIVER_BUILD` and `PHONEDRIVER_UDID` are set by phonedriver for the iOS runner and are not for you.

### A device that does not answer

`devices` asks each Android device for its system once per connection, and waits 5 s. One that accepts the command and answers nothing (an emulator on its way out, a wedged USB link) is listed with `not answering` in the OS column and a line under the table, `android:emulator-5562 is not answering: emulator-5562 did not answer `adb shell` within 5 s and is not asked again for 30 s` (`--json` and the MCP reply carry the same as `not_answering`). Restart that device, or leave it: calls about other devices do not wait for it.

`--device` takes an id from `devices`, the part after its colon, or the name `devices` prints beside a Simulator, in any case, as `boot` and `fork` do; when two Simulators have the name, the command is refused with their ids (D793). A phone or an emulator is named by id.

A command asks only the devices it is about. `devices --device X` lists every connected id and asks `X` alone; a command that names a device, or a name no device has, asks no other device anything; and a device the device list below refuses by its id is never asked. An AVD's name is asked of the running emulators only when the name you gave is an AVD on this computer, or by `boot`, and is kept for the connection.

### A connection adb drops

adb sometimes drops a device and takes the connection up again: the device reads `offline`, or is not listed, for a moment. A command for a device the daemon has been using waits up to 10 s for it to come back. If the drop ended a call, one that only reads (`snapshot`, `screenshot`, `find`, `where`, `wait`, `check`, `assert`, and each look of `watch-phone`) or a `launch --restart` is then run once more, and a line says so; a call in which the approval guard, or a standing order under `autonomous`, had let a tap through is not (D825). Nothing that may change the device is run again: a cut `record`, `demo`, `env`, `snapshot rm` or `profile rm` fails `interrupted` (D927). A `type` is answered by what its field shows once the device is back: text that landed is not sent again (a `--submit` not yet sent is, unless the approval guard holds it on that screen), a field that still shows what it showed before gets the text once more, and the reply says which. A password or a `--secret` is never typed again: it counts as landed only when a field that was empty shows one dot for each character. A tap or any other action that was in flight is not sent again. Where nothing can be told, the call fails `interrupted` and exit code 4, says the action may or may not have landed, and a replay says which `--from` to run for either case. A device that stays away is waited for once; later commands fail at once.

### Devices an agent must not touch

On a shared adb server (a rack of test phones, a staff phone left charging) the fence is a device list the daemon enforces. A device the list does not allow, or denies, behaves as if it were not connected: `devices` does not list it, `doctor` does not probe it, every call that names it (`--device`, `PHONEDRIVER_DEVICE`, `devices {use}`, a replay or the GitHub Action) gets the same "no device" error as for a typo, `--force` does not change that, and the agent is never pushed to it.

Entries are the ids `phonedriver devices` shows (`android:emulator-5554`, `android:192.168.1.20:5555`, `ios:<udid>`, `sim:<udid>`), with or without the prefix, or an Android phone's hardware serial (`ro.serialno`, the number in `adb devices` over USB), so one rule hits the same phone over USB and over Wi-Fi. (Emulators from one system image share a serial: name an emulator by its id.) The serial is read from the phone only when an entry could name it and the id did not already settle the question: one read-only `getprop`, and nothing is pushed. A device that the ids alone settle, because a deny entry names it or an allow list holds only ids and not its own, is not asked anything, not even its Android version. A read that fails, comes back empty or gets no answer in 5 s hides the phone from a deny list and does not admit it to an allow list; a failed read is asked again on the next call, and a phone that gave no answer after 30 s.

A Simulator the list hides is not offered by `boot` and is never started. An AVD gets its id only once it runs, so before a boot only `deny avd:<name>` hides it; once it runs, it is judged by its id like any other device. When a source cannot be asked (no Xcode, no adb server), the "no device" error lists only the devices the list shows. When the daemon cannot say what the list hides (the file has an error), `doctor --device` probes nothing.

Three places set the list, and they combine as follows: a device is hidden when any deny entry from any place names it, and, for each place that has an allow list, when that list does not name it. So a machine-wide file's allow list cannot be widened by an MCP client's `env`.

- `PHONEDRIVER_ALLOW_DEVICES` and `PHONEDRIVER_DENY_DEVICES` in the environment that starts the daemon (for an MCP client, the server's `env`).
- The file `devices` in the phonedriver home (`~/.phonedriver/devices`, or under `PHONEDRIVER_HOME`), for a setting that holds for every agent on the machine. It is read again whenever it changes, so adding a `deny` line takes effect on the next call.

```
# the lab rack
allow android:emulator-5554
allow android:R5CT123
deny  android:0123456789ABCDEF   # Maria's phone
```

A line that is not `allow <id>` or `deny <id>` makes every device unavailable and the error names the file and the line: a list that cannot be read must not leave a phone open. `phonedriver devices` on a terminal ends with `1 device hidden by the device list`, followed by `(1 because it did not answer, so the list could not read its serial)` when that is why; the MCP `devices` reply says nothing about hidden devices. When the list hides every connected device, `devices` says `no devices` and the count, and does not list what could be started.

The list covers what goes through the daemon. `pair`, `untether` and `ios setup`, `ios wifi` and `ios register` are commands a person runs on a device by name, and they talk to the device without it. The list is the person's setting, as with `PHONEDRIVER_APPS_UNDER_TEST` (D100): an agent with a shell on the computer can start its own daemon without it.

## App scope

`PHONEDRIVER_APP_SCOPE=com.example.app,com.example.other` limits the daemon to those apps, so a phone that is signed in to real accounts can be handed to an agent that tests one app (decision D102). The daemon enforces it under every verb; it is the person's setting in the environment the daemon starts with (for an MCP client, the server's `env`), and no tool argument sets or clears it. It differs from `PHONEDRIVER_APPS_UNDER_TEST`: that variable lets phonedriver clear or uninstall apps Gradle installed, and restricts nothing the agent can read or tap. Use both for an app under test on a real phone.

**In scope without being listed:** the system's permission, installer, VPN consent and crash dialogs that phonedriver already recognises as alerts, the keyboard window, and the status and navigation bars of the system UI (`com.android.systemui`; never read, so no notification text). Another app's window shaped like a bar is outside the scope.

**A screen with no app in the scope.** A tree that shows no window of an app in the scope (an empty tree, which is also what a dark screen or a tree read too early looks like) counts as outside: input and screenshots are refused until a tree names the app.

**Reads.** `snapshot`, `find`, `wait`, `page`, OCR, `compare` and the replies of actions show nothing from a window of an app outside the scope. The header says `app <package> (outside the app scope)` and lists no elements. The home screen is such an app: it lists apps and may carry widgets, so its content is never shown, while `press home` still works. `screenshot` is refused while any window of another app is on screen (a notification shade, a share sheet, a split-screen app, a picture-in-picture window): the picture cannot be cut by window, so it is refused, not blanked. The check runs before and after the capture. Traces, saved steps and `replay --screens` come from these replies and screenshots, so they hold nothing else.

**Actions.** `tap`, `type`, `clear`, `swipe`, `scroll`, `gesture`, `drag`, `pinch`, `press` keys, `clipboard set`, batch steps and `then` paths are refused while a window of an app outside the scope is on screen. `press back`, `press home`, `press lock` and `launch` of an app in the scope are allowed, so the agent can get back. `press recents` and `press notifications` are refused. `launch` and `open` of an app outside the scope are refused. `open <url>` needs `--app <package>` with a package in the scope, because a link can open any app. An `intent:` URL that names a component or a selector is refused, since Android starts that activity whatever app is named, and the agent refuses an `open` whose link would open in another app. `clipboard get` is refused, since the clipboard may hold what was copied in another app.

**Pages.** `page` reads the web page of the app in the scope that the check found on screen, not whatever app is in front a moment later.

**Apps, logs, network, settings.** `apps` lists only apps in the scope, and `stop`, `clear`, `uninstall`, `grant`, `revoke` and `notify` on any other app are refused as if it did not exist. `logs` and `wait log` read only an app in the scope; `wait log` without `--app` uses the scope's only package and is refused when the scope names several. On the Simulator the log is filtered by the app's own container folder, so another app whose bundle has the same name is not read. `network` is allowed (it shows device state, not app content), with the owner of a VPN outside the scope shown as "an app outside the app scope". `setting` is allowed: it reads and writes typed system settings, not app content. `apps install` is allowed; it adds or updates an app, and the app cannot be used unless it is in the scope. `checkpoint` saves and rewinds the data of an app in the scope; on an emulator, where it would otherwise save the whole device, it saves the app in front instead, and rewinding to a whole-device checkpoint saved without the scope is refused, because that puts back every app's data.

**Refused whole.** `shell` is refused: `am start`, `input` and `content query` go around every rule above. `record` and `snapshot --capture` are refused: a video and the raw tree hold every window.

**iPhone and iPad.** The runner reports the front app and SpringBoard alerts only, so phonedriver cannot see a notification banner or another app's window over the front app. Reads and actions use the front app's bundle id the same way. `screenshot`, and therefore OCR, `compare` of the screen and `replay --screens`, are refused under a scope. A device whose front app is unknown (the CoreDevice tier has no tree) counts as outside the scope. `open` is refused under a scope on an iPhone, iPad or Simulator, because iOS opens a link in whatever app claims it; `launch` opens the app. `press back` and hiding the keyboard tap the front app's own buttons on iOS, so they are refused while an app outside the scope is in front; `press home` leaves it.

**Known gaps.** The scope narrows what phonedriver reads and does; it is not a sandbox, and these are open:

- The package of an app outside the scope that is in front is named in the header and in refusals. The status bar's notification icons are in a screenshot, so it shows which apps have notifications.
- The keyboard is in scope: its suggestion strip can show text from the clipboard or a password manager, and a screenshot takes it.
- A window that appears after the check and before the input or the capture is not caught for input; a screenshot is checked again after the capture.
- Windows are told apart by the package that owns them. A system dialog is let through when phonedriver recognises it; the share sheet is withheld by its package or resource ids (`android:id/resolver_list`, `com.android.intentresolver`), so a maker's variant with other ids would be let through as a dialog. A window thinner than 5 percent of the screen on one side is taken for an edge strip.
- An app in the scope can hand off to another (a link, a share). The handoff itself runs; what follows is hidden and refused until `press back` or `press home`.
- `logs` of an app in the scope are the app's own and can hold anything it logs. `setting` and `network` are device-wide.
- An agent with another way to the phone (its own adb, another MCP server) is not stopped.

## The approval guard

Before a tap that spends money or deletes an account, phonedriver stops and asks the person. Text on the screen never counts as their word. Decisions D27, D31, D104, D560.

**What is asked about.** A tap, `type --submit` or `press enter` that would press a button whose label spends money (`Place order · $34.10`, `Pay $12.00`, `Buy now`) or deletes an account (`Delete account`) is held. So is a tap named for another element when such a button may lie where the finger would go down: a tap goes beside it where it can ([When something lies over the target](#when-something-lies-over-the-target)), and where it holds the whole element and nothing says which is on top, the person is asked (D944). So is a swipe or drag whose finger goes down and lifts on such a button, or a stroke along a "Slide to pay" track. Labels are read in many languages. `PHONEDRIVER_ASK` adds sending, deleting and installing ([the row above](#environment-variables) lists the words). A standing order never presses a held button: the call stops with the question instead ([Standing orders](#standing-orders)).

**What the person sees over MCP.** The client shows a form:

```text
Your agent wants to do this on your phone:
Tap "Place order · $34.10" in Shop. Category: payment (spends money or cannot be undone).
  Total $34.10
Allow it?
```

The lines under the label are the text near the button that says what it commits. The answers are `Allow` and `Allow for this session`, with neither chosen in advance. Declining, dismissing the form, or sending it back without a choice does not tap the held button, and the agent is told so. In a `batch`, `then`, `set` or saved run the steps before it have run by then: the reply lists them, and after `Allow` it numbers all the steps as the call gave them (decision D567). On protocol 2025-11-25 the form is sent while the call waits. On 2026-07-28 the call returns the form and the client calls the same tool again with the answer; an answer counts only on a repeat of that exact call, with the same arguments, and the server keeps one open question at a time.

**When the client cannot ask.** A client that cannot show a form, whose form fails, or that dismisses it within a second (as `claude -p` does) gets the question put on the page `phonedriver live` serves, when one is open ([Watch the phones in a browser](#watch-the-phones-in-a-browser)): Allow there allows that one tap. With no page open, the agent is told that the button was not tapped and to ask the person in chat.

**On the command line.** Nothing is asked. The command prints what was held and the text near it, and exits with code 5. The agent asks the person in chat and runs the same command again with `--autonomous` only once they say yes.

**What an answer covers.** `Allow` covers the one tap it was asked for, and that tap is sent at most once: after a dropped or moved connection the call fails `interrupted` instead of running again, a button back on screen for a standing order is asked about again, and a replayed Simulator tap you allowed that seems dropped is not tapped again (D825). `Allow for this session` covers later taps of the same kind (payments, say) in the same session until the daemon stops, and no other kind. A file copied to or from a phone is asked about each time, whatever the answer was for the last one ([Files to and from the device](#files-to-and-from-the-device)), and letting a stopped agent go on offers `Allow` alone. After the person answers, the screen is read again before the tap; if the button's label or the text near it changed, nothing is tapped: a single call answers with what the button now says, and a batch asks again. If another app is in front by then, nothing is sent at all, no tap and no scroll looking for the button, and the call says which app the person approved it in and which is in front (D560).

**Several steps in one call.** In a `batch`, or a `tap` or `type` with `then`, the steps before the held one run once, the question is asked at the held step, and after `Allow` the call goes on from that step, with the answer covering that step alone. `set` is asked the same way when one field's tap is held; the fields before it stay set. A run exposed as a tool (`phonedriver expose`) replays the approved step alone and the steps after it without the approval.

**Turning it off.** `autonomous: true` on a tool call, `--autonomous` on a command, or `PHONEDRIVER_GUARD=off` for the whole process skips every question. Use them only when the person has granted the agent full autonomy.

## A touch that would land elsewhere

Before a touch, phonedriver checks what it would land on. It sends nothing, and says `an incoming call took the screen (System UI); nothing was sent` or `another app took the screen (<app>); nothing was sent`, when another app is in front that the call was not aimed at, a call's screen is in front, or a window over the app holds a point of the touch (a call's heads-up pill, an alarm's banner). A tap on a control of the pill itself is sent. The keyboard, a permission dialog, the status and navigation bars and the app's own popups never stop a touch. The person answers or declines the call, then the same command runs again. `nothing more was sent` says earlier touches of the same call went (a search that scrolled before the call came). A `wait` that ends with another app in front says what took the screen after its timeout, and `snapshot` ends with a `hint:` line while a window of another app is over part of the screen. On Android the agent checks the window list again just before it injects and, when a window the check did not know has appeared, sends nothing; the call runs once more, and ends `a window appeared over the touch; nothing was sent` if it happens again (decision D517). A target that is not found while a system window lies over the app is answered `no element matches "Text"; a System UI banner covers the top of the screen, so the element may be under it: wait or dismiss it` (decision D568). A drag the device rejects because another app came in front under it ends the same way. On an iOS Simulator a touch that starts in the top 200 points waits for a notification banner over it to leave, up to 8 s (a banner that stays is an error, and nothing is touched). It looks twice, 150 ms apart, so a touch there is made about 0.2 s after the call; the reply waits for the screen from when the touch was made (D879, D882). A window down one side of the screen with nothing in it (MagicOS's gesture areas) covers nothing. Decisions D362 and D517; proved on an emulator and, for D362, on the Honor X8.

On an iPhone or Simulator, `type --into` and `clear` also look after their tap that the field has focus in the app they were aimed at, and send nothing otherwise: `focus moved to <app>; nothing more was sent` (a notification banner that arrived under the tap opens its app), or `@e4 did not take focus after the tap, so nothing was typed; look at the screen, then type again`. The refusal for another app is proven on Simulators and, with nothing installed, on a physical iPhone (13 Pro Max, iOS 27.0.1). A field that already had focus is typed into or cleared without that tap, after one read that shows it still focused; a field in a web page and an addition are tapped, and wait a second. Android types into such a field without a tap too, web pages included, when it is the only field that reads as focused and in the window on top; for an addition the agent first puts the caret after the last character. A field beside a dialog that lets touches through cannot take keys while the dialog is up: nothing is sent, and the refusal names that window (`input focus is in another window of …`). A window that came up after the call aimed at the field takes the keys. When the tap for the field brought it up with a field of its own focused, as a search screen, a sheet or a popup does, that field is the one typed into: a replace empties it, `--append` adds after what it holds, the reply's `verified` is about it, and plain text stays out of it if it takes a password. On Android a text that did not land is not sent a second time while another field reads as focused. `type` with no `--into` reads the same way right before its keys and sends nothing when another app is in front or no field has focus. On Android the agent itself checks, right before each send of text and of `type`'s own Enter, that the app it is meant for still holds input focus, and sends nothing otherwise (`focus moved to <app>`; `press enter` is not checked, and focus that moves during a long keys text is not seen); a screen of another package in the app's own task, as Settings' search is, counts as the app.

On Android, each send of text or Enter names the app it is meant for, and the agent sends nothing when another app would get the keys: `focus moved to <app>; nothing was sent` (`nothing more` after a tap). A screen of another app inside the same task goes through, as Settings' search does. Proven on an API 37 emulator and an Honor X8 (Android 13). Two limits seen on the Honor X8: for a few seconds after a tap on a field that holds text, `snapshot` says `a dialog is in front`, because the caret's handle is a small window of the app; and where the keyboard lies over a button of a dialog that lets touches through while the dialog holds input focus, the Back that `tap` presses to hide the keyboard closes the dialog, and the reply says the button is no longer on screen. On its side, the Honor X8 still lists its three navigation buttons as the app's, and replies say `another app (gesture) is over the screen`; taps and typing reach the app. Chrome gives a number input's label as its text, so `type` into one answers `NOT verified` although the page took the value; read the page before typing again (API 37 emulator; 0.1.8 does the same).

## A screen that comes back

A reply after an action prints only what changed. When the screen is a new one, but is one you were shown 2 to 8 calls ago, it says so instead of printing it again:

```
ok tapped @e27 "Taps"
screen from 4 calls ago ("Last tap: none") is back, except:
- @e1
+ @e69 text "Last tap: none"
```

The refs of that screen hold again, apart from the lines listed. The closing of a dialog or a step back to the page just left still reads `the screen before the last one is back`. The reply is shortened only when at most a quarter of the new screen's lines differ, in the same app. `snapshot` always prints the whole screen, and `snapshot --diff` compares with the screen before only. A screen you saw through `--interactive`, `--within` or `--max-lines` is not remembered. Decisions D546, D547.

A list's size is part of what a reply compares: a list that grew or shrank reads `~ @e1 list 12 rows → 13 rows`, whether or not its new rows are on the screen (decision D571).

## Debugging

When something does not work:

- `phonedriver doctor` checks the toolchain, devices and the socket, and says how to fix each problem.
- `$PHONEDRIVER_HOME/daemon.log` (default `~/.phonedriver/daemon.log`) holds the daemon's own messages and startup errors; past 4 MiB it is moved to `daemon.log.1` when the next daemon starts.
- `$PHONEDRIVER_HOME/traces/<id>.jsonl` has one line per request: method, parameters, the device a device call went to, whether it reached another screen, the reply's summary, `ms` and settle time. Typed text is recorded only as a length, and so is the text of a text target. The reply's summary and an error's message are recorded as returned, so they can name elements from the screen (`tapped @e6 "Busy"`, `no element matches "Pay €49.99"`, an approval refusal's `On screen:` lines): read trace lines before you share them. Start the daemon with `PHONEDRIVER_TRACE_FULL=1` to keep observation text and text targets, and `PHONEDRIVER_TRACE_SCREENS=1` to keep screenshots. A running daemon keeps its options: `phonedriver daemon stop` first.
- iOS: `$PHONEDRIVER_HOME/runner/<udid>.log` is the runner's output, and `runner/<hash>/build.log` is its first build.
- `phonedriver daemon stop` stops the daemon and the iOS runners it started, and waits up to 5 s for its process to end, on Windows too; if it has not ended, it says so and exits 1 instead of reporting success (D909). The next command starts a new one. A runner a killed daemon left running (`kill -9`) is ended by the next `daemon stop`, which says so.
- Ctrl-C of a `wait` ends the wait in the daemon too, so the next call does not stand behind it. Ctrl-C of a `scroll --until` or `scroll --collect` ends it after the drag in progress (D523; it used to go on for up to 30 drags, and the next call waited 13 s behind them); a tap, `type`, `set`, `batch` or replay that has begun runs to its end. A daemon that is killed during a call that may have touched the device says so (`The call may have acted before it stopped: run phonedriver snapshot before you repeat it`); a read such as `snapshot` or `find` does not, and so does `disconnected` on a Simulator that was shut down. A call that waited 2 s or more behind another ends its summary `· waited 4.0 s for the wait before it on this device` (D354); a read such as `snapshot` or `find`, which has no summary, ends with the line `waited 10.0 s for the wait before it on this device`, and the JSON reply of every such call has `waited_ms` and `waited_for`. A call that did not queue is unchanged.

Exit codes: `0` done, `1` the command failed, `2` the command line is wrong, `3` a person must act on the device (unlock, trust, allow, or resume an agent they stopped), `4` no matching device or it was disconnected, `5` an action that spends money or cannot be undone needs the human's approval (add `--autonomous` only when the user has granted full autonomy; see [The approval guard](#the-approval-guard)). On a terminal, a first command that takes more than a second says what it is doing (building the runner, starting the agent).

## Device on another machine, Wi-Fi and shell

### Use a device on another machine

Put each machine that has devices in a `phonedriver.toml` (the nearest one from the working directory upward, else the one in phonedriver's home) and run `phonedriver up`. It needs the same `phonedriver` version on every machine and `ssh` that works without a prompt; nothing listens on any machine, and there is no tunnel to make:

```toml
[hosts.winbox]
ssh = "me@winbox"
binary = "C:/tools/phonedriver.exe"
home = "C:/tools/pd-home"
adb_server = "tcp:127.0.0.1:5037"
sdk = "D:/Android/Sdk"

[hosts.minibox]
ssh = "minibox"
```

Only `ssh` is needed; `binary` is the host's path to phonedriver (default `phonedriver`), `home` its `PHONEDRIVER_HOME`, `adb_server` and `sdk` its `ADB_SERVER_SOCKET` and `ANDROID_HOME`, and `shell` (`sh`, `cmd` or `powershell`) lets a path hold a space.

```sh
phonedriver up
phonedriver devices
phonedriver --device winbox/android:emulator-5554 snapshot
phonedriver status
phonedriver down
```

`up` connects every host at once and prints a row each: `up`, its version and how many devices, or `down` and why. `devices` lists every host's devices as `host/id`. A bare id works when only one host has it. Every command that works through the daemon takes a device of a host as it takes a local one (`doctor`, `init`, `start`, `pair`, `untether`, `ios`, `boot` and `fork` work on the machine they run on, and say so for a `host/device`; `beam` takes no host's device and says the same; D557): `screenshot -o`, `record`, `files`, `live`, `why`, `replay` and a scene (`--as alice=winbox/android:emulator-5554 --as bob=minibox/sim:UDID`). A path you give is on your machine: `record -o clip.mp4` writes `clip.mp4` here (the host also keeps its own copy under its `tmp` folder for a day, as for a local run), and a file over 256 MiB is refused before it is sent. Saved runs, scenes and pixel baselines are files on your machine.

If a link drops, the next call says `host winbox is down: <why>` (exit code 4) and the link comes back by itself after 1 s, then 2 s, up to 30 s; `phonedriver status` shows each host. A host on another version is refused and both versions are named; a host binary older than this feature says it is too old and what to install. Approvals, the stop switch and the live page work as for a local phone: the question reaches you, and your answer goes to the host that has the phone.

The old way still works for one device: forward the host's daemon socket yourself and point `PHONEDRIVER_SOCKET` at it.

```sh
ssh -N -L /tmp/phonedriver-mini.sock:/Users/you/.phonedriver/run/daemon.sock mini &
export PHONEDRIVER_SOCKET=/tmp/phonedriver-mini.sock
phonedriver snapshot
```

Two things differ from a local run. `phonedriver screenshot` prints a path on the machine that has the device; `phonedriver screenshot shot.png` (or `-o shot.png`) writes the file on your machine instead. The MCP `screenshot` tool returns the image itself, so it works unchanged.

### Several agents on one Android phone

Add `+` and a short name to a device id and the session works on a lane: a hidden screen of its own on that phone (Android 13 and later). Each lane has its own lease, so several agents use one phone or emulator at the same time, and the phone's own screen stays free:

```sh
PHONEDRIVER_SESSION=one phonedriver --device emulator-5554+a launch settings
PHONEDRIVER_SESSION=two phonedriver --device emulator-5554+b launch clock
phonedriver devices
```

```console
ID                       MODEL                OS                   TIER   LEASE          DISPLAY
android:emulator-5554    sdk_gphone64_x86_64  Android 17 (API 37)  agent  -              main
android:emulator-5554+a  sdk_gphone64_x86_64  Android 17 (API 37)  agent  one (idle 3s)  hidden (display 13)
android:emulator-5554+b  sdk_gphone64_x86_64  Android 17 (API 37)  agent  two (idle 3s)  hidden (display 12)
```

For MCP, give each agent its own lane in its config: `"env": { "PHONEDRIVER_DEVICE": "emulator-5554+a" }`. With one device connected, `+a` is enough. The name is 1 to 8 lowercase letters or digits. `press landscape` and `press portrait` are refused on a lane: they turn the phone's own screen (D936). A lane closes, and the apps on it with it, when its session releases it (`phonedriver release`) or has made no call for ten minutes.

On an emulator a lane's video is two pixels a point at 15 frames a second, because an emulator's encoder is software and falls behind at full size; screenshots and text read from pixels are the same as on the main screen, and a recording of a lane is that size.

An app runs in one place at a time. If two lanes launch the same app, it moves to the second one and the first is left on its home screen, so give each lane a different app, or give one of them a user of its own (below). The clipboard is one for the phone, so lanes take turns to paste. Tried on one emulator (API 37) with two lanes beside the main screen; not on a physical phone.

#### One app under several accounts (experimental)

A lane can run as an Android user of its own, so one app runs twice on one emulator, each with its own data and account:

```sh
phonedriver --device emulator-5554+b profile new --app dev.phonedriver.testbed
phonedriver --device emulator-5554+a launch dev.phonedriver.testbed
phonedriver --device emulator-5554+b launch dev.phonedriver.testbed
phonedriver release
```

`profile new` makes a clone profile of the main user, named `phonedriver-<lane>`, and installs the packages `--app` names into it; they must be installed on the device already. A device holds one clone profile, and a second lane's `profile new` makes a work (managed) profile; the reply says which. One app then has up to three accounts: the main user's, on any other lane or on the screen, and each profile's. `devices` shows the lane's user, and `launch` and `open` on it say `as Android user N`.

In a scene, `--profile` makes the profile for one run and removes it when the run ends, passes or fails:

```sh
phonedriver replay chat.steps --as alice=emulator-5554+a --as bob=emulator-5554+b --profile bob=dev.phonedriver.testbed
```

For a third account, bind another name to another lane and give it a `--profile` too: `--as carol=emulator-5554+c --profile carol=dev.phonedriver.testbed`.

The profile and everything in it are removed when the lane's holder runs `release` (or its MCP server exits), on `daemon stop`, when the daemon leaves after 15 idle minutes, and on `phonedriver --device <id>+<lane> profile rm`. A lane that has been idle for ten minutes keeps its profile until one of those. `daemon stop` during a `profile new` waits for it, up to 420 s. If a daemon is killed, the user stays on the device: the lane runs as it when next used, and `profile rm` removes it. A removal that the device does not carry out is said, and the command fails. A `profile new` that is refused lets go of a lane it was the first call on.

Making a profile is heavy for the emulator: `profile new` took 11 to 267 s (about 40 s on a quiet computer) on API 37 emulators on a Windows host, and Android's services stay busy with the new user for up to two minutes after. With one app running in it, a profile took 0.4 to 0.7 GB of a 6 GB emulator's memory, given back when it is removed. On a busy computer a scene has failed with apps that stopped answering or a lane that answered `disconnected`, and six times an emulator process exited: twice for a reason that was not found, and four times in the Windows host's NVIDIA graphics driver, each time on an emulator with profiles on it (D622, D624).

On a Windows computer with an NVIDIA graphics card, start an emulator that is to hold three accounts with its software renderer: `emulator -avd <name> -gpu swangle_indirect -feature -Vulkan`. Drawing on the card, the graphics driver ended the emulator, with Vulkan on and with it off; on the software renderer three accounts passed 6 of 6 runs with no fault, a small count, with replays about as long (D624).

On a profile lane, `launch`, `open`, `app stop`, `clear` and `uninstall`, `grant`, `revoke` and the app's logs act in the lane's user. `checkpoint --app`, `storage`, `perf`, `drain`, `files`, `setting`, `env`, `install`, `notifications`, `page`, `snapshot --source`, `launch --jump` and `listen` are refused there, because they would read or change the main user. `camera`, `location`, `network` and `posture` change the emulator's hardware, which every user shares. `shell` runs as the main user. A crash of the same package under the other user can be reported on the lane. The agent's paste reaches every profile, so the main user and the profiles see each other's clipboard.

Refused: a `--device` without a lane; a device whose `pm get-max-users` is 1; a third profile on one device; a physical phone without `--on-phone` (not proven on one); iOS. Decisions D615 to D624.

### Android over Wi-Fi

An Android 11 or later phone on the same network needs no cable. On the phone, turn on Developer options, then Wireless debugging. `phonedriver pair` shows a QR code in the terminal (the flow Android Studio uses):

```sh
phonedriver pair
```

On the phone choose Wireless debugging, then Pair device with QR code, and scan it. phonedriver finds the phone on the network, pairs, connects, and prints `connected: android:192.168.1.20:41233`. It waits 2 minutes for the scan. Exit code 3 means nobody scanned; 1 means adb's mDNS is unavailable or pairing failed, and the message says what to do. Tested on a HONOR X8 (Android 13).

If the QR does not work (the phone and computer are on different networks, a guest network, or a router that blocks mDNS), pair with the code instead. On the phone choose Pair device with pairing code. Then:

```sh
adb pair 192.168.1.20:37099
adb connect 192.168.1.20:41233
phonedriver devices
```

The first address and the six-digit code are on the pairing screen; the second address is on the Wireless debugging screen (the port changes each time wireless debugging is switched on). The phone then appears as `android:192.168.1.20:41233`. If it shows `offline`, `phonedriver doctor` says what to check.

#### Away from your Wi-Fi

Wireless debugging works only on the Wi-Fi it was switched on for. To use a phone from anywhere you can reach it, for example over [Tailscale](https://tailscale.com), switch the phone to classic adb over TCP while it is connected by cable or already over Wi-Fi:

```sh
phonedriver untether
```

It lists the phone's addresses (`wlan0 (Wi-Fi)`, `tun0 (Tailscale)`), stops if the phone is on mobile data only, runs `adb tcpip 5555`, connects to the first address that answers and prints `connected: android:<ip>:5555`. With more than one device pass `--device android:<serial>`. Tested on a HONOR X8 (Android 13). On a Mac, an adb server that macOS keeps off the local network is restarted by both commands. A phone connected in more than one way is one device: see [One phone, several connections](#one-phone-several-connections).

This is opt-in on purpose. adb then listens on port 5555 on every network the phone joins, until it reboots. A new computer still has to be allowed on the phone's screen, but do this only on networks you trust, or with Tailscale on both ends and the phone's other networks untrusted. `adb -s <ip>:5555 usb` or a reboot turns it off. See decision D30.

### One phone, several connections

A phone or emulator that adb lists more than once (a cable and Wi-Fi, the TLS port and port 5555, `emulator-5554` and `adb connect 127.0.0.1:5555`) is one line in `phonedriver devices`, with one lease:

```
ID                     MODEL                OS                   TIER   LEASE
android:emulator-5566  sdk_gphone64_x86_64  Android 17 (API 37)  agent  -
android:emulator-5566 is also connected as 127.0.0.1:5567
```

`--device` takes either name. The id is that of the first connection phonedriver opened, else the cable or the emulator's own name, then an address, and it does not change when that connection goes while another is listed (`devices` then says `is driven over ...`).

When the connection in use goes and another is there, the session carries on over it: refs, the lease and a lane's hidden screen with the apps on it are as they were, and the first reply afterwards ends with `moved from emulator-5566 to 127.0.0.1:5567` (`--json`: `moved`). A call that only looks, or that had sent the device nothing yet, is carried out over the other connection. One that may have reached the device is not sent twice: a `type` is answered by its field, as in [A connection adb drops](#a-connection-adb-drops), and anything else fails `interrupted` (exit code 4) and says so:

```
error: the connection to android:emulator-5558 dropped during this tap (device android:emulator-5558 disconnected): it may or may not have landed, and it is not sent again; moved from 127.0.0.1:5559 to emulator-5558
hint: Run `phonedriver snapshot` to see what landed, and run the call again only if it did not.
```

A `type` cut the same way answered:

```
ok typed into @e32 · the connection dropped, and the field already held the text · moved from emulator-5558 to 127.0.0.1:5559 · verified
```

A connection that stalls without closing, as Wi-Fi does when a phone walks away, is given up after about 5 s of a call waiting on it, when another connection of the phone still answers. The move waits for the new connection's first picture: on API 37 emulators on a Windows PC it took about 0.15 s on a quiet one and 1 to 2 s, once 9 s, with the guest load between 5 and 10. If the agent did not survive (more than 10 s with no connection), the line adds that the hidden screen is new and empty; when the agent is replaced over the same connection, a reply says `the agent on <connection> was replaced` (D930). With one connection nothing changes: a drop is retried as before.

A cut call says which command shows whether it landed (`files list` for a push), and a cut `batch` which steps ran (D933, D934). A `files` transfer on a stalled connection is given up like any call (D932). An answer to an approval question is not acted on when the agent was replaced since it was asked (D929).

Connections are folded only on proof: the same serial number, the same boot id, and a shell started over one found over the other. Emulators of one version share a serial number, and copies of one saved state share the boot id too, so the third is what tells two devices apart. Anything that cannot be asked stays a line of its own. Both connections have to be listed together once, by any command, before one can stand in for the other, and again after either of them dropped, since adb can take an address up again reaching another device (D928); the device list hides a connection it does not allow, so an allow list needs each name or the hardware serial. Android only, seen on emulators with two connections; with a phone's cable and Wi-Fi it is not proven. Decisions D817 to D824, D928 to D934.

### Settings by key

On Android 17, the Settings app answers the shell user's `cmd app_function` calls, and phonedriver uses them so an agent can change a setting without opening its screen:

```
phonedriver setting find dark theme                          # keys, what each accepts, and screens
phonedriver setting get dark_ui_mode/dark_ui_activated       # dark_ui_mode/dark_ui_activated = false
phonedriver setting set dark_ui_mode/dark_ui_activated true  # ok dark_ui_mode/dark_ui_activated = true
phonedriver setting find "dark theme|media volume"           # several searches in one call
phonedriver setting set <key> <value> <key> <value>          # several writes in one call
phonedriver setting open dark_ui_mode                        # shows that settings screen
phonedriver setting open "Dark theme"                        # the same screen, by the title it shows
phonedriver setting restore [<key>...]                       # writes back what your writes replaced
```

The API 37 emulator lists 182 settings on 196 screens; 105 can be written. A write answers with the value the device reports afterwards, and a refusal carries the device's reason. On a physical device, a setting the device marks as needing its user's confirmation (NFC, mobile data, the camera and microphone switches) answers `unsupported` without `--force`. Older Android, iOS and the Simulator answer that the device has no settings by key: use `shell` there. Decision D57.

**Putting settings back.** The first write of a key answers `ok <key> = true (was false)`, and the daemon keeps that first value in `settings-before/<device>.json` under its home, owner-only. `setting restore` writes every kept value back and prints a line for each: `ok <key> = false (was true)` for one it restored, `<key> = false already`, or `kept <key> = 2: someone changed it since phonedriver did (before that: 5)` when the value is no longer the one phonedriver left, which stays. `setting restore <key>` restores that key only. Nothing is restored on its own, because the change may be what you asked for: `release` lists what is still changed. The record is a file, so a restore still works after the agent or the daemon that made the change has died. Settings changed with `shell` or by tapping through screens are not recorded. Decision D120.

### Logs and crashes

On Android, `phonedriver logs` prints the last 40 log lines of the app in front (`logs <app>` for another, `--grep "error|warn"`, `--head 0` for all, `--since 300` to read five minutes back) and, first, its last crash. An action during which the app in front crashed carries the crash in its own reply, an `open` of an address included, also one that started an app which was not in front (D630, D632; `launch` has its own words, below):

```
ok tapped @e6 "Busy" · new screen
alert android: "phonedriver testbed keeps stopping"
...
crashed: dev.phonedriver.testbed stopped during this action: android.app.RemoteServiceException$CrashedByAdbException: shell-induced crash at android.app.ActivityThread.throwRemoteServiceException(ActivityThread.java:2581)
hint: `phonedriver logs dev.phonedriver.testbed` prints its last log lines
```

In a `batch` the lines stand under the step during which the app crashed, and `--json` has them as that step's `crashed` (D836). A `set` or a batch step that fails carries them with the failure.

**Pushed by the device, off by default (Android).** A daemon started with `PHONEDRIVER_CRASH_PUSH=1` in its environment (stop a running one first with `phonedriver daemon stop`) has Android tell it as it happens: the agent holds Android's activity controller, which the system calls when an app crashes or stops answering, so the reply needs no read of the log (D681, D682). The risk, and why it is off by default: Android waits for the controller at every activity start and resume while holding its own locks, so a stall there can end with Android's watchdog restarting the phone's system, apps and all. Hour-long soaks with it passed on emulators drawing in software; on an emulator drawing on a loaded host's graphics card the system was restarted, with it and without it; no physical phone has run it (D685). To turn it off again, stop the daemon (`phonedriver daemon stop`) and start it without the variable: the running daemon keeps the setting it started with.

With it on, an app that stops answering is named in `crashed:` too, and an `act` or `wait` still reading its screen ends there instead of when the app answers again. One declared between two calls is said by the next action:

```
ok tapped @e34 "Cancel" · no change: the app drew the press and nothing after it
not responding: dev.phonedriver.testbed stopped answering before this action, and no reply has said so: Input dispatching timed out
hint: `snapshot` shows what is in front now; if Android put its "isn't responding" dialog up, its buttons close the app or wait for it
```

A crash or hang that happened between two calls is said by the next action on that app, within a minute, as `before this action, and no reply has said so`: an action asks about the app in front before it, the app it launches and the app in front after it, and one that fails prints it after its hint. A `snapshot` or another read does not use it up (D835). A `batch` runs no step after one whose app stopped answering, and neither it nor a `set` reads that app again before it replies (D834). Android declares an app unanswering only when it leaves input or a broadcast waiting, so a blocked app that nothing was sent to is not named. There is one activity controller on a device: while another tool holds it (`am monitor`, `monkey`), phonedriver leaves it alone, reads crashes from the log after an action as before, names no hang, and `doctor` says so; it takes the controller within 15 s of the other tool's end. A tool that takes it while phonedriver holds it is noticed within 60 s. Until then a crash is still read from the log, since an app that gives way to another with no word from the system is checked, but a hang is not named.

On an iOS Simulator the reply says `crashed:` when an action leaves the home screen in front and the app's process is gone (D393). An iPhone's logs cannot be read. Decision D58.

A `launch` whose app is not in front once the screen has settled, or sits under Android's dialog for its crash, says so at the end of its first line. When the app's crash is in its crash log:

```
ok launched Clock, but Clock crashed at start (`logs com.google.android.deskclock` prints its last lines) · new screen
```

On an iOS Simulator the crash comes from the report macOS writes under `~/Library/Logs/DiagnosticReports` (the newest one for the app since the launch began): the exception and the first frame in the app's own code, with no `logs` to point at, since a Simulator's logs cannot be read:

```
ok launched Testbed, but Testbed crashed at start: EXC_BREAKPOINT (SIGTRAP) in AppDelegate.application(_:didFinishLaunchingWithOptions:) · new screen
```

macOS writes that report some seconds after the crash, so the reply reads the Simulator's own log first. An action or a launch whose app died on a crash signal says so at once, and `why` and `bug` add the function once the report is there (they wait up to 40 s after the action for it):

```
ok tapped @e37 "Send" · new screen
crashed: dev.phonedriver.testbed stopped during this action: exited on SIGTRAP (from the Simulator's log; macOS's report with the function is not written yet)
hint: `phonedriver why --text` names the function once macOS has written the report
```

A replayed step carries the same words (`3. tapped @e37 "Send" · crashed: exited on SIGTRAP (…)`). An app the log says is alive, was force-quit (`simctl terminate`, the app switcher) or ended by calling `exit` is not called crashed, and no report is waited for (D660). One that ended some other way (a SIGKILL) and is gone from `launchctl list` is called crashed with `the app's process ended during this step; macOS had written no crash report yet` (D393). The app of a `why` report is then the app that crashed. A physical iPhone has no such report or log on the Mac, and a crash after the reply is not caught. Decisions D356, D605, D660.

When no crash was logged, the line ends `` , but {name} is not in front after {s} s ({package in front} is): it is still starting, or it quit at start; `snapshot` shows which ``. The crash dialog is recognised by its ids, not its words, so a device in another language gets the same reply with the app's name in that language (`…, but Horloge crashed at start` in French). An app that crashes after the reply is not caught: the next `snapshot` shows the launcher or the dialog. Decision D314.

### App shortcuts: `launch --jump` (Android)

An Android app can offer shortcuts, the entries its home screen icon shows on a long press. `launch` on the command line ends with the ones it can start:

```
$ phonedriver launch Clock
ok launched Clock · new screen
…
jumps: New alarm · New timer · Start · Screen saver
$ phonedriver launch Clock --jump "New alarm"
ok launched Clock at "New alarm" · new screen
…
```

One call lands where the menu path would take several. An app that is not in front is opened first, then the shortcut is started: Android drops a shortcut's start while its app shows nothing. The list is read from the device each time, so there is nothing saved to go stale. A shortcut can lead into another app: Phone's `New contact` opens the Contacts editor, and the first line says so, `ok restarted Phone at "New contact", and com.google.android.contacts is in front · new screen`. `--jump` takes a short label, else a long one, compared as text is read (`wi-fi` starts `Wi‑Fi`). The line lists up to five names, in a launcher's order, and says how many more there are. `--restart` stops the app first; a saved run keeps the `--jump`.

A jump is refused, with nothing done, when the app has no shortcut of that name (the reply lists them), when two share the name (it names their long labels), when the app disabled it, or when its label reads as one the approval guard knows for paying, deleting or deleting an account: a shortcut shows no screen to ask the person about, so launch the app and tap the button. Under an app scope only the scope's apps are listed or started. On iOS `--jump` is refused: iOS gives no way to list or start another app's shortcuts from a computer, and `launch` prints no `jumps:` line. The MCP server has no argument for it and its `launch` replies are unchanged. Decision D572.

### A touch that lands on another app (iOS Simulator)

A call that sends touches (`scroll --until`, `set`, `replay`, `batch`, a tap by text) stops when another app has taken the screen since it began, and says so: `another app took the screen (Settings); nothing more was sent`, or `(the home screen)` for SpringBoard, and `Testbed crashed (EXC_CRASH (SIGTRAP) in …); the home screen took the screen; nothing more was sent` when macOS kept a crash report. The error is a refusal with the hint to run `snapshot`. A replayed step also checks the app it was saved on against the app in front, and a `batch` keeps the aim it began with. A touch already on its way when the app left is not recalled, and the reply does not claim it landed elsewhere: the step before the refusal is listed as done, which is true of the saved app, and the refusal for the next step says `nothing was touched`. A `launch`, `open`, `press home`, a tap that itself opens another app, an alert named with `--expect`, the keyboard and a share sheet the app opened are sent. **Not guarded: a banner.** A notification banner is SpringBoard's own and the Simulator's tree never lists it (`snapshot`, `snapshot --json`, 2 tries), so a tap that falls on a banner goes to the banner; `snapshot --pixels` reads its text by OCR but gives no frame. Whether an iPhone's runner lists one is not known yet. Decision D357.

Keys name no point and go to whatever has the keyboard, so the app in front is asked for again before the erase of a `type`, before its text and its Enter, and before a `press` of a keyboard key; a different app ends the call with the same refusal, and the Home Screen's own search opening Spotlight is not one. **A switch that is under way as the keys go can still take them:** the Simulator names the app it is leaving for a moment (Contacts launched 0.2 to 0.7 s into a `type`, iOS 26.5). The reply then says `NOT verified: <app> came to the front while this was typed`; look at both apps before typing again. Decision D566. A field with more than 32 characters is emptied by selecting all and deleting once. A Simulator drops the first such key after an app starts, and the delete then takes one character; when the field still shows old text, the erase is sent once more (D627).

**A secret on a Simulator is not typed.** `type --secret` sets the value on the aimed app's own text field, so no key carries it and an app that comes up meanwhile gets none of it. It works on single-line, search and password fields. A web page's field cannot be set, nor a multi-line text view (which keeps a set value from its app), and nor can a secret be added to a password field that already holds text, since that reads only as dots: those are refused, with nothing typed. `PHONEDRIVER_SIM_SECRET_KEYS=1` where the daemon runs types such secrets as keys instead, as any text, and the reply says an app that came up could have received them. The same goes for a Simulator whose accessibility translator cannot be used. A physical iPhone and an Android device type a secret as before. Decision D625.

XCTest on a Simulator writes what it reads to the Simulator's log, a plain field's value included. phonedriver turns that subsystem (`com.apple.dt.xctest`) off before its runner reads there, and resets it when it releases the Simulator. A daemon that was killed releases nothing, so the next daemon to start, and `phonedriver daemon stop`, put the subsystem back where this home turned it off; the setting file of a Simulator that is shut down is removed. `doctor` has an `xctest log` line for a Simulator where it is off, and says whether phonedriver turned it off; `xcrun simctl spawn <udid> log config --subsystem com.apple.dt.xctest --reset` puts it back by hand (D633, D634).

Other text longer than 16 characters is sent to a Simulator in runs of 16, and each run after the first is sent only once the field has grown by the last one, so an app that comes up mid-way takes at most 16 characters. The call stops there and says how many were sent; nothing follows, `--submit`'s Enter included. A field that rewrites or cuts what is typed into it stops the call the same way. Past a tab or a line end only the app in front is asked for. Decision D626.

### Reading a whole list

`scroll down --collect` scrolls a list a page at a time and prints every row it passed, each once and in the list's order:

```
$ phonedriver scroll down --collect
ok collected 22 rows in 3 scrolls down: the list ended · new screen
  button "Google" "Services & preferences"
  button "Network & internet" "Mobile, Wi‑Fi, hotspot"
  …
  button "Tips & support" "Help articles, phone & chat"
screen now:
…
```

A row is its snapshot line without the `@ref`, followed by the lines of what it holds (`button "Dark theme" "Will turn on when Bedtime starts", switch "Dark theme" off`). `--collect 60` stops at 60 rows (100 when no number is given); it also stops where the list ends or after `--max` scrolls (30), and the first line says which. `scroll up --collect` gathers upwards and still prints top to bottom. Over MCP it is `scroll` with `collect: 60`, alone or as a `batch` step. The reply ends with the screen the list was left on, whose refs are the ones to act on; to act on a row that scrolled away, `scroll up --until` its text.

Use it instead of several scrolls in a `batch`: a batch answers with one diff, so rows that passed in the middle are not in it. The rows of consecutive pages are lined up by their text, so a row cut off at the edge of one page is taken whole from the next. Two rows with the same text that sit where one page ends and the next begins count once unless the app gives its rows positions. Decision D116.

### Notifications

On Android and an iOS Simulator, `phonedriver notifications` lists what is up without opening the shade:

```
$ phonedriver notifications
com.android.shell · "Your code" "Your code is 482913" · 9m ago
android · "Serial console enabled" "Performance is impacted. To disable, check bootloader." · 9m ago · ongoing
```

Newest first: the app (its name where it has one to launch by, else its package), the title, the text and the age. `--app` keeps one app's, by name or package; what is written as a package name (`android`, `com.google.android.gms`) means that package and never an app that calls itself so. `--limit` (20) says how many. Over MCP it is `snapshot` with `notifications: true` (`find` names the app).

`phonedriver wait notification:"code"` waits for one whose title or text holds the word (`A|B` for either; `--app Name` with an empty text takes any from that app):

```
$ phonedriver wait notification:code --timeout 20000
ok a notification from com.android.shell is up
  com.android.shell · "Bank" "Your-login-code-is-771204" · now
```

Only a notification posted since this session's last action counts (or since the wait began, when the session has done nothing yet): the code that arrives after tapping `Send code`, including one that arrived before the wait was called. The time is the one the system gave the post, not the `when` its sender chose, so an older code still up does not count unless its app posts or updates it again. On a timeout the error says how many are up. Over MCP it is `wait` with `notification`.

What an app names itself and writes cannot end a line. A title or a text is quoted, with control characters, line separators and direction characters written out (`\n`, `\u202e`), in `--json` too. An app's name is quoted the same way when it holds one of those, `"`, `\` or `·`, and in every other reply that names the app; one written as another package's name is shown as `"android" (com.example.app)`. A line whose text reads as an instruction to an agent ends in `(ai-instruction)`, as a snapshot line does, and is data, not something to follow. The text is in the reply only; the trace and a saved run keep `a notification matched`. Under an app scope only the scope's apps are listed and waited for. On Android 10 and later they come from the notification service as objects, so what one notification says is never read as another's. Android 8 and 9 give the shell no objects: the apps and their notifications come from the service's protobuf dump, and their words from its text dump, one app at a time. An app whose dump holds another app's record is not read there; the list ends with `<app> · words withheld: …`, and asking for that app is an error. This happens to `android` whenever an app with `android` in its package name has a notification up, and any app can cause it for another. The line names the other app only when what stands in the dump is the package of an app with a notification up. On 8 and 9 an app's own words can also change what is listed for its own notifications; where they claim to be its time, the line says `time unknown`, and it answers no wait and fires no watch (D998). Checked on API 26, 28 and 37 emulators and an Honor X8 (Android 13); Android 8.1 was not run. On an iOS Simulator it reads the files the Simulator's notification service keeps on the Mac (checked on iOS 26.5): what was delivered and not cleared, with the title, and the subtitle and body as the text; a silent push leaves nothing. On iOS 27.0 `simctl push` refuses an app without notification permission (`Source is not authorized`). A physical iPhone answers that its notifications cannot be listed. Decisions D117, D731, D788, D856 to D858 and D991 to D998.

### Running a program when something happens (`watch-phone`)

`phonedriver watch-phone --on <condition> --run <program>` keeps watching one device and runs a program of yours each time the condition comes true. A spare phone or an emulator then starts things on the computer: no agent, no polling script.

| `--on` | Fires |
|---|---|
| `notification` | once for each notification that arrives. `--app Name` keeps one app's. |
| `notification:code` | the same, for one whose title or text holds the word (`A\|B` for either). |
| `text:Order shipped` | each time the text appears on screen, matched as `wait` matches it. |
| `app:Chat` | each time the app (a name or an id) comes to the front. |

On an iOS Simulator, with a push sent while it watched (on iOS 27, `simctl push` reaches only an app that is allowed to notify):

```
$ cat hook.sh
#!/bin/sh
echo "$PHONEDRIVER_WATCH_APP_NAME said: $PHONEDRIVER_WATCH_TEXT"
$ phonedriver watch-phone --on notification:code --run ./hook.sh
watching sim:A1B2C3D4-0000-0000-0000-000000000000 for a notification with "code" · each firing runs ./hook.sh · 1 up now, which does not fire · Ctrl-C stops
fired 1 · Testbed · "Bank" "Your code is 482913" · now
Testbed said: Your code is 482913
ok stopped watching after 5 s · 1 firing
```

The program is started directly, with no shell, and gets what fired in its environment. Nothing a sender wrote goes through a command line.

| Variable | Holds |
|---|---|
| `PHONEDRIVER_DEVICE` | the device's id |
| `PHONEDRIVER_WATCH_KIND` | `notification`, `text` or `app` |
| `PHONEDRIVER_WATCH_APP` | the app's package or bundle id |
| `PHONEDRIVER_WATCH_APP_NAME` | its name, as the lines print it |
| `PHONEDRIVER_WATCH_TITLE` | a notification's title, as its sender wrote it, control characters included |
| `PHONEDRIVER_WATCH_TEXT` | a notification's text, or the text that appeared |
| `PHONEDRIVER_WATCH_TIME_MS` | when it was posted (a notification), else when it was seen; milliseconds since 1970 |

On macOS and Linux name an executable, or a script with a `#!` line and its execute bit: `--run ./hook.sh`, or `--run sh -- hook.sh`. On Windows only `.exe` and `.com` files are started, so name the script's interpreter: `--run powershell -- -NoProfile -File hook.ps1`, `--run python -- hook.py`. A `.bat` or `.cmd` file is refused, because `cmd.exe` would read a notification's words as part of its commands. What a script does with the variables is its own: do not pass one to `eval`, `sh -c` or `Invoke-Expression`. The program inherits your environment without `PHONEDRIVER_SECRET` and `PHONEDRIVER_SECRET_*`, and text typed with `--secret` is masked in what it is given.

Runs happen one at a time, in order. A run that fails is said (`firing 2: ./hook.sh exited 1`) and the watch goes on. What is already up or on screen when the watch starts does not fire. A notification fires once for each time it is posted: posted again under the same tag it fires again, and one that leaves the list and comes back does not. Nothing posted before the watch began fires, also when it was not listed then; a device clock set back during a watch holds posts back until it has caught up. An ongoing notification (a download) fires once while it is up. A watch of every app says `withheld · <app> · words withheld: … · nothing of it fires` for each app it cannot hear (Android 8 and 9), at the start and when one becomes so. A text must be gone for two looks before it fires again. An app must be gone for two looks, or for one that finds another app in front a second or more after yours was last seen. A notification posted and cleared between two looks (400 ms apart, plus the read) is not seen. A look that cannot reach the device (a connection error, such as adb dropping it a moment) is made again; the watch ends once no look has answered for 10 s.

The watch only reads, and nothing in it leaves the computer: on Android the daemon talks to the local adb server, and on a Simulator it reads from the Mac. It takes no lease, so the program can drive the same device with `phonedriver`; while a long call holds the device, nothing is looked at. Ctrl-C stops it at any point (also SIGTERM, or Ctrl-Break on Windows). The program runs in a process group of its own, so that Ctrl-C does not reach it: one still running after 1 s is left to end by itself, and the last line says so. A watch that ends on an error says so in the same line, with how many firings the program never ran for. `--json` prints one object a line (`watching`, `withheld`, `fired`, `failed`, `stopped`), always ends with `stopped`, which holds the `error` if there was one, and sends the program's output to standard error. It is a command of the CLI only.

Checked on API 37 emulators, an Honor X8 (Android 13) and iOS 26.5 Simulators; no other physical Android phone has been tried. It refuses a physical iPhone or iPad and a farm host's device. Under an [app scope](#app-scope) it watches the scope's apps. Decisions D729 to D736, D785 to D788, D804 to D806, D843, D991, D994 and D995.

### Handing a step to a person

Passwords, passcodes, captchas, Face ID and a trust prompt are a person's, and `wait human` covers the whole handoff in one call:

```console
$ phonedriver wait human:"sign in to the bank app" --until "Accounts" --timeout 180000
… waiting for a person: sign in to the bank app (0:42 of 3:00)
ok a person finished · 1m 12s · new screen
app com.example.bank (Bank)
@e1 heading "Accounts"
```

The person gets a desktop notification (`PHONEDRIVER_NOTIFY=off` turns it off), the device is sent nothing while they work, and the call ends when `--until` holds (a text, an `@ref` or `gone:"text"`). Over MCP it is `wait` with `human` and `condition`. Without `--until` it ends when the screen is another one and has been still for 3 seconds: typing into the same page does not end it, and a screen that keeps moving never goes still, so give `--until` whenever you can name the screen. The default time is 5 minutes. A timeout says the person did not finish and what was asked. What they typed into a password, code or card-code field is masked in the reply and in every later reply. A saved run keeps the step; `replay` tells the person again and goes on when they finish, and with no terminal (CI) it stops at the step and says a person is needed.

### Stopping the agent from the phone

Press Volume Down twice, quickly (within 400 ms), on an Android phone the agent is using, and it stops at once: a swipe in progress is lifted, a `batch`, `set` or `replay` does not start its next step, and every later call on that phone, from any agent, fails:

```console
error: the person stopped the agent on the phone (Volume Down twice, 14:02:07)
hint: Stop and tell your user; once they say go on, run `phonedriver resume`. Nothing was sent after the stop.
```

The time is the phone's clock. The presses work in any app, and they lower the volume by a step or two as they always do; phonedriver leaves the volume as your finger set it. The stop is kept until you let the agent go on, and it lasts through a daemon restart and a new connection to the phone (both tested against a fake device). To let it go on, tell your agent, run `phonedriver resume` (`--device` to pick the phone), or press `Resume the agent` on the live page. Over MCP the agent calls `devices` with `resume: true`, and your client asks you, naming the phone and how and when it was stopped; `Allow` lets it go on and anything else leaves it stopped. A client that cannot ask, such as `claude -p`, leaves it stopped and tells the agent to ask you in chat and call again with `autonomous: true` only once you said yes. An agent driving the CLI runs `phonedriver resume` once you said yes. Each resume says what allowed it, in its reply, in the trace and in `why` (D255). The computer shows a desktop notification when the phone stops it (`PHONEDRIVER_NOTIFY=off` turns it off), `devices` says `stopped on the phone at 14:02:07` in the lease column, and `doctor` and `devices` say the keys stop the agent when a physical Android phone is connected. The live page has a `Stop the agent` button on every phone, which stops it the same way, and it becomes `Resume the agent` while the phone is stopped. An iPhone has no stop of its own: phonedriver cannot see its volume keys, so use the live page's Stop (D238 to D240). The keys were run on the API 37 and API 26 emulators, with the presses written by `sendevent`, and on one phone, an Honor X8, where a real double press stopped the agent; no other maker's build was tried.

### Networks, VPNs and waiting on a log line

On Android, `phonedriver network` prints what the device is connected to, read-only and with no approval:

```
100 cellular on eth0 · dns 10.0.2.3
101 wifi (default) on wlan0 · dns 10.0.2.3
102 wifi+vpn of dev.example.vpn on tun0 for uids 0-99999 over 101 · dns 10.77.0.1
always-on vpn none
lockdown off
not given: private DNS
```

Each line is a network the platform lists as connected: its id, transports (`wifi`, `cellular`, `vpn`, ...), the system default, and its interface and DNS servers. A VPN names the package that owns it, the user id ranges whose traffic it carries and the network it runs over. Below them come the always-on VPN app and its lockdown setting and the private DNS mode, from the secure and global settings. A field the platform did not give is listed after `not given:` and is not guessed; an emulator with `private_dns_mode` never set says so. The default is the system's default network: with a VPN up it stays the Wi-Fi or cellular network under it, and the VPN's `uids` say whose traffic goes through the VPN. `phonedriver --json network` and the `network` tool return the same as fields (decision D99). The read works the same on a physical Android phone; it was only run on an emulator.

`wait` also waits on the VPN and on the log:

```
phonedriver wait vpn:up                          # a VPN network is connected
phonedriver wait vpn:down
phonedriver wait log:"tunnel up|handshake" --app "My VPN"   # a log line written from now on, of that app
```

`vpn:up` and `vpn:down` read the network state once a second. `log:` follows the log from the moment the wait begins (a line that was already written does not count) and returns the first line that holds one of the `|`-separated words, ignoring case; `--app` (the MCP `app`) keeps only that app's lines. The reply quotes the line: `ok log line: I/pd016   ( 5750): pd-016-check`. Lines can hold secrets, so the reply is masked like every other (decision D70). On a timeout the error says what was last seen: `timed out after 3189 ms waiting for the VPN to be up; last seen: cellular, wifi (default)`, or `waiting for a log line with "x" (164 lines arrived, none matched)`. Matching is on the whole line, so a pattern that also appears in a command line `adbd` logs (the `shell` that wrote the line) matches that first. Android follows `logcat`; the iOS Simulator follows `log stream` at debug level, run the way `shell` runs programs, with `--app` scoped to the app's process; a physical iPhone or iPad answers that its log cannot be followed. On iOS `network` and `wait vpn:` answer that the device's networks cannot be read.

A VPN app asks for consent the first time it starts a connection: a "Connection request" dialog from `com.android.vpndialogs`, which phonedriver reports like any system dialog (`alert com.android.vpndialogs: "Connection request"`) and `tap OK` answers. On an emulator you can skip it: `phonedriver shell "appops set <package> ACTIVATE_VPN allow"` pre-authorises the app, so the dialog never appears (checked on an API 37 emulator: with `default` the dialog came up, after `allow` the VPN connected with no dialog). `appops set <package> ACTIVATE_VPN default` takes it back.

### Screens with no element list

A web view with accessibility off, a Flutter screen or a game gives no list of elements. A `snapshot`, with or without `--no-settle`, first reads such a screen again for up to 2 s, since an app between two screens lists nothing for a moment (D919). phonedriver then reads the screenshot's text on the machine the daemon runs on and adds the lines it finds, marked `(ocr)`; `tap "Send"` taps one. `snapshot --pixels` asks for this on any screen. macOS and Windows use the text recognition the system ships. Linux uses Tesseract when the `tesseract` program is on the `PATH` (`apt install tesseract-ocr`); without it, `--pixels` answers that pixels cannot be read and names the package. Decisions D61, D64 and D65.

### A web page that is not in the tree yet

A web view can be on the screen before its page reaches the accessibility tree: on an iOS 26.5 Simulator read through XCTest, the first read after an app opened its web view held the web view and nothing readable in it, and the page came about 700 ms later. There, when a snapshot finds a web view with no text in it, it reads again for up to 3 s. If no text has come, the snapshot ends `the web view has no readable text: its page may be loading or a picture; snapshot again or take a screenshot`: a page that is one picture (a canvas, a map, a chart) never gets text, and `screenshot` shows it. Each app costs that wait once per session; coming back to the page later answers at once, with the same line (decisions D277, D283). Android devices, physical iPhones and Simulators read without XCTest do not wait: nothing has shown their pages arriving after their web views.

### What the snapshot has no text for

A map, a drawing canvas, a chart or a photo has detail that no line of the snapshot describes. `screenshot --unexplained` cuts out just those parts, each with the screen point of its top left:

```
$ phonedriver screenshot --unexplained
ok 1 part the snapshot has no text for
at 152,440 · 104x104 px · /…/tmp/…/01M….png
hint: a pixel is its part's top left plus the pixel: 52,52 in the first is `tap 204,492`
```

A pixel `x,y` of a part is the point `152+x,440+y`. Text of any height (a paragraph is its words), labeled buttons and rows, the edges of every element, the keyboard and the status bar count as described; detail elsewhere is a part, at most 4, largest first, none under 40 points on a side. On a screen the snapshot describes whole it takes no picture: `ok the snapshot has text for all of this screen, so no picture was taken`. On the testbed's canvas on the Android emulator the part was 104 by 104 pixels against 411 by 923 for the screen; a map and iOS were not run. In MCP it is `screenshot` with `unexplained`, which returns each part as an image. Decision D224.

### Controls with no label

A toolbar of bare icons, a crop handle or a custom button has no text, so the snapshot says `@e14 button` and nothing more. When the app gave it an id that no other element on the screen has and that holds no UUID, the line shows that instead (`@e14 button #crop`), and `tap '#crop'` taps it (decisions D245, D796). `screenshot --unlabeled` answers what they are with one small picture instead of the whole screen:

```console
$ phonedriver screenshot --unlabeled
ok 3 unlabeled controls · 196x72 px · /…/tmp/…/01J….png
e14 e15 e19
```

The picture is each of those controls cut from one capture, side by side, each in a frame with its ref beside the frame, so `e14` in the picture is the ref of `tap @e14`. A control is shown with 4 points around it, and one larger than 96 points is shown by its middle 96. A row ends at 400 pixels and the next tile starts a new row. With none on the screen there is no picture, only `ok no unlabeled controls on this screen`. `--within <target>` keeps the controls inside that element. A snapshot that has such controls ends with one line that says how many and names the flag; a control whose line shows its id is not counted there. A switch, checkbox, radio button, slider or text field is not counted: its role word already says what it is. In MCP it is `screenshot` with `unlabeled`.

### Screens too deep or too large to read whole

XCTest reads at most 62 levels of an iOS app's tree at a time, and React Native nests deeper. The runner reads again below each element on the last level, up to 32 more reads per snapshot, so a screen 120 views deep comes back whole in one snapshot (the Simulator's testbed; no React Native app was run with this). What those reads do not reach is not listed, and the snapshot ends with `hint: this screen was read in part, so some elements are not listed; \`phonedriver screenshot\` shows them, and \`tap x,y\` taps a point on the picture`. An iPhone or iPad read without the runner says the same when its reader stops at 400 elements, 40 levels or its time limit. On the Simulator, a screen past 4,000 elements or 80 levels of the accessibility tree is handed to the runner. Android has no such limit. Decisions D4 and D243.

### React Native and Flutter apps

Two test apps, `testbeds/react-native` (React Native 0.88.1) and `testbeds/flutter` (Flutter 3.50.1), were driven on the Android emulator; iOS was not run. The counts below are from their own logs (D271).

- **Taps.** A tap by ref and by id landed 20 of 20 times on each of six buttons in both apps, and by text on the five with text, a button with no press feedback included. A React Native `testID` and a Flutter `Semantics(identifier:)` are ids: `tap '#save'`. A Flutter `Key` alone does not reach the accessibility tree. React Native's `Button` reads in capitals (`PRIMARY`), as Android draws it.
- **Snapshots.** Every control on the screen had a line in both apps, a button 60 views deep and a React Native web view's link and field included. A control with no label shows its id (`button #icon_star`) when the app gave it one.
- **Typing.** `type --into` was verified in both apps. A Flutter text field ignores a paste; `type` then sets the text (D273), a secret with the sensitive flag and never key by key, and an `--append` as what the field held and the new text (D278). A Flutter password field shows the text as dots once it is set, and is verified by its length.
- **Forms.** `set` takes a control by the text a person sees beside it: React Native's `Switch` with its `Text` to the left, a slider or a picker under its `Text`, in one parent (D279, the rule `check` reads a value by). Flutter's slider, whose node is only its thumb and says its share in its description, is measured by one drag of the thumb. A control with no text beside it in its own parent is reached by its ref or id.
- **Tabs.** Flutter's navigation bar names a tab `Form · Tab 2 of 5` (its label is two lines). `tap "Form"` finds it: a text that equals one line of a label matches when no whole label does, and a word inside a line does not (`tap "For"` finds nothing) (D280).
- **Late screens.** A sheet that rose 600 ms or more after a React Native tap was not in the reply, 0 of 10, though the app showed it. A tap that drew only its press, or nothing on a control, now watches the screen about 1.3 s in all, and the sheets at 600 and 1,000 ms after a `TouchableOpacity` or a `Pressable` without feedback are in the reply 39 or 40 times in 40 (D296). On a slow or loaded device a sheet that comes about a second after a tap can be missed, and the reply usually reads `no change`: the native testbed's sheet 1,000 ms after a tap was in the reply 35 times in 35 at guest load under 7 and 46 times in 55 at load 5 to 8, where the emulator drew it up to 2.2 s after the tap. A miss is a change in the tap's first half second, which ends the call before the sheet, or a sheet the app draws seconds late; a reply that says the video was behind the phone may be followed by more. A sheet later than that is answered `no change after N ms`; `wait "Close sheet"` or a `snapshot` finds it. In the Flutter app the same sheets are in the reply 10 of 10.
- **Starting.** `launch` waits up to 10 s for the app to draw something to read or tap; an app that draws sooner is answered when it does. When the 10 s pass first, the reply says `… has not drawn its first screen after 10 s` (D281). A React Native debug build with dev support on waits for its Metro server before it draws. React Native's debug manifest asks for `ACCESS_LOCAL_NETWORK`; on Android 17 its prompt came at every start, and `--expect alerts:deny` answers it. On an Android emulator a `launch` also waits, up to 3 s more, until the app's own window lists something: Flutter listed its elements up to about 4 s after its drawing went quiet, and before this wait 8 of 20 cold launches of the Flutter testbed on a worn emulator answered `this screen gives no element list` (D289).

### What changed between two screenshots

On a screen with no element list, looking again costs a second picture. `compare` answers in text:

```console
$ phonedriver screenshot before.png
$ phonedriver tap "Auto-Capitalisation"
$ phonedriver compare before.png
changed: 1 region, 0.6% of the screen
region 304,592 64x40 (no text changed)
$ phonedriver tap "Auto-Capitalisation"
$ phonedriver compare before.png
same
```

That is a switch that moved and moved back. Where text differs, the reply has a line for each text that changed (`~ "Will turn on when Bedtime starts" → "Will never turn off automatically" at 132,545`), appeared (`+ "General" at 203,86`) or went (`- "Settings" at 84,143`), with the point to tap. At most twelve lines, then `and 14 more`. With one file the screen now is compared with it; with two files nothing is asked of a device. `--image out.png` also writes the later picture with the regions boxed. Over MCP, `screenshot` with `compare: true` compares the screen with the last screenshot that call returned for the same device and sends no image.

The text is read from the pictures by the same recognition as above, so it can misread small or stylized type. A time in the top tenth of the picture that changed (the status bar's clock) is left out; other status bar text that changed is reported like any other. Both pictures must be the same size; take them without `--native` so that the points can be tapped. Decisions D76 and D89.

### Accessibility problems on a screen

`snapshot --audit` adds the screen's accessibility problems after its lines:

```console
$ phonedriver snapshot --audit
...
audit: 2 findings
@e15 searchbox "Search": 336x38pt, under 44x44pt
@e16 button "Dictate": 17x22pt, under 44x44pt
```

Two checks, from the element list alone: a control (a button, field, switch, tab or anything that can be tapped or typed into) with no label, hint or text inside it, which a screen reader has nothing to say for (`@e1 button: no name a screen reader can say`); and a tap target smaller than 44 by 44 points on iOS or 48 by 48 on Android, the size Apple's and Google's guidelines ask for. A target cut off by the screen's edge or by the list around it, and a link, are not measured. At most 20 lines, then `and 3 more`. Over MCP, `snapshot` takes `audit: true`. Decision D90.

With `--source` too, a finding on an Android view that a layout declares gets one line under it: the change that ends it, in the layout's words. It is printed and never applied:

```console
$ phonedriver snapshot --audit --source
…
audit: 10 findings
…
@e18 button "T": 24x24pt, under 48x48pt
  fix testbeds/android/app/src/main/res/layout/sight_views.xml:105: set android:layout_width to "48dp" (it is 24dp) and set android:layout_height to "48dp" (it is 24dp) on the <Button>
@e20 button #sv_share: no name a screen reader can say
  fix testbeds/android/app/src/main/res/layout/sight_views.xml:99: add android:contentDescription="Share" to the <ImageButton>
@e25 textbox #sv_note: no name a screen reader can say
  fix testbeds/android/app/src/main/res/layout/sight_views.xml:146: add android:hint="Note" and add android:minHeight="48dp" to the <EditText>
…
```

A fix is printed only when it is certain; otherwise the finding stays as it is. The certain ones: a view with no `android:contentDescription`, `android:hint` or text (a field gets `android:hint`), and a view whose width or height the layout writes as under 48dp (set it to 48dp) or as `wrap_content` (`android:minWidth`, `android:minHeight`). A control that is both gets both changes in one line. The suggested words come from the id (`sv_share` is `Share`) and are yours to change. A Compose control with no name, its line read with `launch --source`, gets `fix …/ComposeScreen.kt:80: add Modifier.semantics { contentDescription = "Share" } to the IconButton's modifier`, a `TextField` or `OutlinedTextField` gets `label = { Text("…") }` instead (a content description can be read in place of what was typed), and a call in a loop gets one line with no fixed name, since one name would name every item alike: `the Switch runs once for each item of its loop, so one fixed name would name every one alike: add Modifier.semantics { contentDescription = ... } to its modifier, built from the item`. With no id to take words from, the name is `"<what it does>"` (`"<what to type>"` for a field). A size from `match_parent`, a weight, a style or a dimension resource gets no fix line, and neither does a Compose control that is too small (the call's other modifiers decide what a size modifier does) a `BasicTextField`, or a Flutter or React Native element. Nothing in your files is touched. Decisions D500, D501, D903 and D907.

### What is drawn wrong: `snapshot --layout`

```console
$ phonedriver snapshot --layout
…
layout: 6 findings
@e33 button "Pay now": overlaps @e34 button "Cancel order" by 76x24pt
@e35 text "Delivery estimate": overlaps @e36 text "Arrives Thursday" by 83x14pt
@e37 button "Continue to payment details": cut off, the screen shows "Continue to paym..."
@e38 button "Apply discount code": runs off the right edge of the screen, which shows "Apply disc"
@e39 text "Offer ends tonight": contrast 1.9:1 on #FEFEFE, under WCAG AA's 3:1
  fix: #767676 or darker on #FEFEFE reaches 4.5:1
@e40 group "Total 99 EUR": frozen, the screen still shows "Total 10 EUR" and drew nothing there since the tree changed
```

`snapshot --layout` checks the screen in front on this machine, with no model: **overlap**, two texts or controls that share more than 8pt each way (a picker wheel counted only inside its picker) (one inside another is not a cover, nor is a bar over a scrolling list, nor an unnamed touch target reaching 8pt or less past a tappable image it lies on, as the Pixel launcher's search widget draws its targets); **cut**, a text the screen shows cut short; **offscreen**, a control that runs past a side of the screen with no sideways list around it; **contrast**, a text under WCAG AA's 4.5:1, or under 3:1 for large text (18pt and over, or 14pt and over when bold; the size and weight are read from the text's pixels, to about a point), with the grey that reaches the ratio asked for on its background; **frozen**, a text the tree changed since this session's last `--layout` while the screen still shows the old one, drawn nowhere anew. Overlap comes from the element tree, and so does offscreen: Android clips a frame to the screen, so the agent also sends a clipped view's own width. Cut text and the others need a screenshot at the screen's own pixels and the text this machine reads in it (Apple Vision, Windows OCR, or Tesseract on Linux); without it the reply says they were not checked. Apple's own tints fail the contrast numbers (measured on an iOS 26.5 Simulator: system blue button text on white 3.4:1, tab labels 3.2:1 selected and 3.3:1 not, the grey second line of a Settings row 3.9:1), so on iOS the reply lists the app's own findings first and counts the contrast findings on buttons, and on anything in a system bar, alert or action sheet, in one line: `+ 6 contrast findings on iOS buttons and bars, lowest 2.8:1 (iOS's own tints are under AA): --all lists them`. The tree gives an app's own button the class it gives one in Apple's colours, so a button the app coloured badly is counted there too, and the lowest ratio is the sign of it. A button in a web page is the app's own. With `--json`, `layout` holds every finding, these with `stock_ratio`. Android counts nothing apart: Settings, Clock and Contacts had no contrast finding on an API 37 emulator (D746). Disabled controls and password fields are not read, and neither is another app's window over the front one (a heads-up notification), which the reply's hint names (it does not when the front window is a permission dialog). A contrast finding is followed by a `fix:` line, indented as `--audit`'s fix lines are. At most 20 findings are listed. When a window opens or closes while the screen is read, nothing is reported and the reply says to call again; with `--json`, `layout` then holds one entry of kind `unchecked`, as it does when no picture could be read. Decisions D585 to D588 and D592 to D594.

`matrix --layout` runs the same check after every step of a saved run, under every setting, and lists each finding once with the runs that showed it, with a picture in the `--out` folder; findings do not make the command fail, as `--text`'s do not. The contrast findings on iOS buttons and bars are counted in one line under the others, once for each step however many runs showed them, and `--all` lists them. A step whose windows changed during the check is looked at once more; one that still could not be checked, or had no picture to read, is listed as `layout not checked at step N: ...`. `--size default,720x1280@320` varies the screen's size on an Android emulator (`default` is its own), beside `--font 1,2`.

### Reading a web page

On Android, `phonedriver page` prints the text of the web page in front, whole, without scrolling:

```
$ phonedriver page --grep "born|died"
page "Ada Lovelace - Wikipedia" https://en.wikipedia.org/wiki/Ada_Lovelace
Born
Augusta Ada Byron
10 December 1815
Died
27 November 1852 (aged 36)
...
```

It is the text a person can read on the page, in reading order, with blank lines dropped. A long page is cut at a line end before 8,000 characters and the reply says how much is left; `--all` prints everything. `--grep "a|b"` keeps the lines with one of the words and the two lines after each, because a page often puts a label and its value on separate lines. In MCP it is `snapshot` with `page: true`, with `find` for the words; MCP has no `all`, so a long page is narrowed with `find`.

It works for Chrome and for a web view inside an app that is a debug build (or that turned web debugging on), because it reads through the debugging socket those open. Any other app answers that it has no page that can be read. The same pages, and only they, have their requests named in replies (see "The request behind a tap"). It only reads: taps and typing still go through the screen, so the approval guard sees them. iOS has no equivalent yet. Decision D71.

On an iPhone or iPad, `press back` taps the navigation bar's back button when there is one. Otherwise, on a web page, it taps the page's own link or button named `Back` or `Go back` (`via page-back`). With neither, it sends the left-edge swipe (`via edge-swipe`). On iOS 26.5 Simulators, web views did not go back from that swipe: the testbed's, which allows the gesture, through nine variants of it, and Safari's (decisions D260, D270). When the swipe over a web view changes nothing, the reply says so in one line: `ok pressed back via edge-swipe · no change: the page did not go back from the edge swipe; tap a link on the page that leads back, or open the previous page's address`. In Safari `back` taps Safari's own Back button. On the test iPhone (13 Pro Max, iOS 27.0.1) the testbed's web page did not go back from the swipe either, 5 of 5, and each reply said so; Safari was not tried there.

### Reading a value

`phonedriver check "Total"` reads what the screen shows for a label and touches nothing:

```
$ phonedriver check "Network & internet"
ok "Network & internet" = "Mobile, Wi‑Fi, hotspot"
$ phonedriver check "Dark theme"
ok "Dark theme" = "off"
$ phonedriver check "Brightness level" --equals "0%"
error: "Brightness level" shows "83%", not "0%"
```

The value is, in this order: `on` or `off` for a switch or checkbox; a field's text; the second text on the element's own line (a settings row's summary); the rest of a label that holds the text and more (`Total: €24.99`); the text on the same row to its right, or the plain text right under it. A value cut from a label (`Last tap: b4` gives `b4`) also matches `--equals` given as the whole label, and the failure line shows the whole label when that is what was asked for. An element that is there with nothing to read answers `"Order placed" is shown`. A text that names a row and the switch inside it reads the switch. A password field is never read. `--equals` compares without regard to case or runs of spaces and fails with exit 1 when the screen says anything else. `--as total` adds the name to the line, for a script that reads several.

Its use is inside a `batch`, where it saves a model turn and stops a flow that went wrong before the next tap:

```
phonedriver batch 'tap "Checkout"' 'check "Total" --equals "€24.99"' 'tap "Pay"'
```

Over MCP it is a `batch` step: `{"tool":"check","target":"Total","equals":"€24.99"}`. A check is saved by `save` and replayed, so a saved run can prove a value and not only that a text is somewhere on the screen. A value that looks like an instruction to an agent is marked `(ai-instruction)`, as a snapshot line is. Decision D113.

On iOS an element's value is handed over as its first 512 characters (UTF-16 units), with nothing to say that there was more, while a label comes whole. A value of that length therefore ends with `…` wherever it is shown, `--json` included, and text typed with `--secret` that the cut split is masked up to the `…`; one or two of its characters can still show. `--equals`, `type`'s own check and `set` compare what iOS handed over, without the `…`. `teach` keeps such a typed value as a blank with no example. One or two characters of a secret just before the cut, or a number cut while the field shows it in groups, are dropped from the value. A value that is exactly 512 characters long reads with the `…` too. Decisions D802 and D860.

`type --append` reads the field again after the tap that focuses it, since the tap can bring up another field (Safari's closed address bar opens one that holds the whole address, all of it selected), and answers `verified` only when the field then reads what it held followed by what was typed. On a Simulator, with no `--mode`, it sets the two on a native field as one value, so a selection does not matter. On an iPhone or iPad, a web page's field, a view of several lines or with a `--mode`, a field whose tap changed what it holds gets nothing; one that was already selected is typed over, and the reply says `NOT verified` (D959).

Typing into such a field, or past that length, is limited:

- `type --append` into a field whose value ends with that `…` is refused with nothing typed, and so is a secret on a Simulator or `--mode set` with no target there, which would write the whole field from the part that was read. To add to it, tap where the text should go and `type --mode paste` with no target.
- Replacing or clearing it works: a Simulator's own field is emptied in place, and elsewhere the runner selects all and deletes once. With nothing installed on an iPhone or iPad a field is emptied with one backspace per character read, so it is refused: select all it holds, then `type` with no target (D803).
- On a Simulator, text that would take a field past 512 characters is refused before anything is sent, because it goes in short runs that each wait for the field to show the one before. `--mode paste` sends it in one piece without waiting (D859).
- Where more than 512 characters should now be in a field, the reply carries no `verified` and says that what lies past the first 512 is not checked; a difference within the first 512 is still `NOT verified`.
- On Android, Chrome's number fields (`<input type="number">`) list their label as their text, so `type` into one answers `NOT verified` although the page gets the number (as in 0.1.8). Read the page, or `check` the value another way, before typing again.

### Holding the screen to a condition

`phonedriver assert` fails, with a reason you can quote and exit code 6, when the screen is not as it should be. It touches nothing. Each assertion is saved by `save` as a step, and `replay` holds the run to it, so a saved run is a test with no model in it.

```
$ phonedriver assert text "Order placed"
asserted "Order placed" is on the screen
$ phonedriver assert value Total "€24.99"
error: assert failed: "Total" shows "€25.99", not "€24.99" (waited 5.0 s)
$ phonedriver assert pixels home.png --region 0,80,360,300 --tolerance 1
asserted the screen matches home.png (0.0% differs, up to 1% allowed)
```

| Assertion | Holds when | Waits |
|---|---|---|
| `text TEXT` | an element's label or value holds the text | yes |
| `no-text TEXT` | no element does | no: read once after the screen settled |
| `value TARGET EXPECTED` | what `check` reads for the target equals the value | yes |
| `screen TEXT` | a label is the whole text (`A\|B` takes either) | yes |
| `pixels FILE` | the screen matches the baseline picture, within `--tolerance` percent, in `--region x,y,w,h` (default: the screen below the status bar, and on a Simulator above the home indicator) | no |
| `audit` | `snapshot --audit` finds nothing | no |
| `net clean` | no request failed since the last action (on Android, a page in Chrome or a debug web view; on iOS, an app started with `launch <app> --net`) | no |
| `net seen TEXT` | a request whose address holds the text was seen since the last action | yes |

On iOS requests are heard only from an app started to be watched (D420). `net clean` and `net seen` with nothing heard and such an app not in front are refused, because silence would say nothing: start it with `launch <app> --net`, and a saved run keeps that on its launch step.

A condition that can come true by itself waits for it: up to 5 s, or `--timeout` milliseconds (`--timeout 0` reads once). A failure says how long it waited. A condition that says nothing is there, or nothing went wrong, is read once after the screen has settled: waiting for it would only hide a late error.

`pixels` compares against a picture you keep with `assert pixels home.png --update`, which also writes `home.png.json`, what it was taken on (size, light or dark, the system). A baseline taken on another screen fails and says so: `baseline was 1080x2424 light on Android 17, this device is 1170x2532 dark on iOS 27`, not `3 regions changed`. A part that moves between pictures (a clock, a cursor, a looping animation) is left out. A device that does not say where its status bar ends (a Simulator held sideways, for one) cannot have its whole screen held, because the clock in the bar changes by itself: `--region x,y,w,h` below the bar is required there, and the reply says so. `--update` is refused when `CI` is set unless `PHONEDRIVER_BASELINE_UPDATE=1`, because a run that keeps what it sees as the baseline can never fail. A saved run keeps its baseline beside its steps file or below it; a path that leaves that folder is refused.

`assert perf` and `assert storage` are refused: `assert` reads neither yet (`phonedriver perf` and `phonedriver storage <app>` show them), and nothing is checked.

`replay` stops at the first failed assertion (exit 6), and `replay --keep-going` goes on and lists every one that failed. `--json` gives one object each: `{"kind", "expected", "actual", "waited_ms", "step", "ok"}`. Exit 6 is a test that failed; exit 1 and 4 are a run that could not run. Over MCP an assertion is a `batch` step: `{"tool":"assert","that":"text","text":"Order placed"}`, `{"tool":"assert","that":"value","target":"Total","equals":"€24.99"}`, and a failure's error data has `kind`, `expected`, `actual` and `waited_ms`. `pixels` reads a file, so it is the only step of its batch: `{"tool":"assert","that":"pixels","baseline":"home.png","region":"0,80,360,300","tolerance":1}`. The server reads the baseline from its working folder, and `"update": true` keeps one only inside that folder, as a new `.png` or over a baseline `assert` kept before. Decisions D380 to D384 and D658.

### Filling a form

`phonedriver set` puts the fields of a form in the state their values name, in one call. A field is the text beside it or an `@ref`, and the first `=` splits the pair:

```
$ phonedriver set "Name=Ada Lovelace" "Dark theme=on" "Accept terms=on"
ok set 3 fields · 1 already
✓ "Name" Ada Lovelace
= "Dark theme" on
✓ "Accept terms" on
```

`✓` is a field it set and `=` one that already held the value, which it did not touch. Each line is what the screen shows after, read back, so a switch that did not turn says so and the call fails. Running the same `set` again sends no input at all. The fields are done in the order given, and the first one that fails ends the call; the fields before it stay set:

```
$ phonedriver set "Name=Ada" "Dark theme=on" "Acept terms=on" "Email=ada@example.com"
error: set stopped at field 3 of 4, "Acept terms": no element matches "Acept terms"
✓ "Name" Ada
✓ "Dark theme" on
not tried: "Email"
hint: Use one of these instead: @e4 checkbox "Accept terms" off
```

A field below the fold is scrolled to as a `tap` scrolls to text, and a text field under the keyboard is reached as `type --into` reaches it. A segmented control is set by the segment's own name, `Pro=on`: SwiftUI gives the control no label, so `Plan=Pro` finds nothing on iOS. The error then says so: `A segmented control has no name of its own, so set its segment: "Pro=on".` Date wheels in a form are read and turned where they are; when the keyboard of a field typed before them covers them, `set` presses return in that field to end its editing (not in a web page, where return can submit the form). The approval guard asks about each tap `set` makes as it does for a `batch` step. Standing orders (`--expect`, or the session's) run between fields as between a batch's steps, so a dialog or permission prompt that a field's tap raised is dismissed before the next field and named on that field's line: `✓ "Notifications" on · dismissed "Not now" (standing orders)` (D178). After a switch or checkbox the `set` turned, the orders keep looking for up to 1 s, because Android's permission prompt comes up about a second after the tap that asks for it: `✓ "Notify me" on · denied "Don’t allow" (standing orders)` (D196). A password goes in with `--secret`, which reads it from stdin or `PHONEDRIVER_SECRET` and sets that field last: `echo -n "$PW" | phonedriver set "Email=ada@example.com" --secret Password`. Over MCP the tool `set` takes `fields`, an ordered list of `{field, value, secret?}`, and a `batch` takes a `{"tool": "set", "fields": [...]}` step. `--json` prints the per-field results as `steps[0].fields`.

`save` keeps a `set` as one step, with a field's `{{blank}}` filled by `--var` on `replay` as in any step. A field set with `--secret` is saved without its text and with a `secret_env` of its own (`PHONEDRIVER_SECRET_1`, `_2`, in order), which `replay` reads from the environment as it does for a typed secret. A `set` replayed on a form that already holds its values is a good replay and sends no input (D149).

| Field | Value | What `set` does |
|---|---|---|
| A text field | any text | types it, replacing what is there, and checks the field shows it |
| A switch or checkbox | `on` or `off` | taps it when its state differs, then reads its state |
| A radio button | `on` | taps it when it is not chosen. `off` on a chosen one is refused: choose another in its group |
| A tab | `on` | taps it when it is not selected, then reads that it is |
| A slider | `50%` or a number | drags to that share of the track, or to that number, reads the number back and corrects; a value within one step of the one asked is set, and the line shows the value it reached |
| A date or time button | `2026-12-18` or `19:45` | sets the picker as `tap --select` does, and reads the button's text |
| A dropdown | the option's text | taps it open, taps that option, and reads what the dropdown shows |

An Android slider shows a percentage whatever its range, so on Android `Volume=50` and `Volume=50%` are the same. A slider that shows a plain number is dragged to both ends first, so a number outside them (`Brightness=70` on a track of 0 to 10) fails with the ends in the message. `50%` of a slider that shows a plain number is dragged there and the line shows the number read. A dropdown option that is not on the open list fails with the options it shows.

`clear` empties a field. A device that cannot set a field's value (an iOS Simulator) clears it by typing an empty text into it, and the reply says `cleared` (decision D519). `open <url>` on a device where no app handles the link fails with `no app on this device opens <url>`, not the system's code (decision D520).

### Dates and times

A field that opens a date or time picker is set in one call: the tap opens the picker, `--select` sets it, reads the value back from the picker and confirms. When the picker is already open, send `--select` to the button that confirms it (`tap "OK" --select 07:30`): the picker is set first and the button is tapped once.

```
$ phonedriver tap "Date" --select 2026-12-18
ok tapped @e8 "Date", set the picker to 2026-12-18, then tapped @e59 "OK" · verified
$ phonedriver tap "Time" --select 19:45
ok tapped @e10 "Time", set the picker to 19:45, then tapped @e644 "OK" · verified
```

MCP: `tap {"target":"Date","select":"2026-12-18"}`. A date is `YYYY-MM-DD` and a time is 24-hour `HH:MM`, whatever the picker shows and whatever language it is in. The button that confirms is tapped only after the picker itself shows the value asked for.

| Picker | How it is set |
|---|---|
| A calendar (Android's own, Material Components, Compose Material 3, a web page's date field, iOS's compact date picker) | a month step at a time, then the day; a date more than 36 months away goes through the picker's list of years (Android) or its month and year wheels (iOS) |
| Date or time wheels on Android | the value is typed into each wheel, and the whole value is read again after the last one, because a wheel can move its neighbour |
| Date or time wheels on iOS | each wheel is turned the shorter way round: a tap moves it up to three rows, a drag further, and the wheel is read and corrected until a second read agrees |
| A time picker with a text input mode (Android's own, Material Components, a web page's time field) | switched to it, the digits typed, AM or PM chosen |
| A clock face with no text input (Compose Material 3) | the hour and the minute are tapped on the face; a minute between two marks is dragged to and corrected until the picker reads it |

The names of the months and of AM and PM come from the device, in the language the app is drawn in, so nothing depends on English: German, Japanese and Arabic (with Arabic digits) are run on the emulator and the Simulator. Buttons are found by their ids, or by where they are when they have none.

A picker it cannot set is left open, nothing is confirmed, and the error shows the screen. That happens when the picker is in a calendar that is not the Gregorian one, when it is drawn in a language that is neither the device's nor the app's (nor English, on iOS), when a Compose time picker is in its text input mode in another language than English, and when a clock names neither AM nor PM in the device's words or in English. A picker that is still open after its confirming button was tapped is an error too, with the screen. A button that confirms and has neither a known id nor the text `OK`, `SET` or `Done` is not tapped: the reply says the picker is set and that the button is yours to tap. iOS wheels take each step as it is made and have no button, so a step that fails leaves them where the error says.

A date in the month shown takes 3 to 5 s, a month step about a second, a date decades away 11 to 15 s on Android. On the iOS Simulator a date 36 years away takes 6 to 8 s in the calendar and about 7 s on inline wheels, a date a day or a month away on inline wheels 2 to 2.5 s, and a time 1 to 11 hours away 3 to 4 s. `save` keeps the step with its value, so a replay sets the same date wherever the picker opens.

### When something lies over the target

A `tap`, `type --into` or `clear` that names an element does not press what lies over it. Where another element that takes a touch covers the middle of the target, the touch goes to a part of the target that is clear. Where none is, the call fails and sends nothing:

```
$ phonedriver tap "Save"
error: @e12 is under the Upgrade button
hint: Scroll first: `phonedriver scroll down` moves the element out from under the Upgrade button; where nothing scrolls, it stays covered until that goes.
```

Which of two elements is on top comes from Android's drawing order, or on an iOS Simulator from a hit test. A physical iPhone and a web page report neither: there the touch still moves off something that covers part of the target, and something that covers all of it is not told apart from something behind it. A tap at an `x,y` goes exactly there. Decision D951.

### Closing an iOS sheet or popover

An iOS popover, or a sheet that leaves the page showing behind it, is listed with a `dismiss popup` element that covers the screen, the popup included. `tap "dismiss popup"` closes it: the touch goes to the far left edge at 20% of the height, or at 80% when the popup lists something higher up. A sheet that fills the screen is not listed with one: use its own close button. Where the popup leaves no room above or below what it lists, the reply says nothing changed. On an iOS Simulator a tap outside a date picker's popover also reaches what lies under it there. Decision D953.

### When a tap finds nothing

A `tap`, `type`, `scroll` or `check` whose target is not on the screen, or whose `@ref` is gone, answers with what the screen shows now, as lines against the screen the agent last saw, so the next call can use a ref from the error itself:

```
$ phonedriver tap "Dark theme"
error: no element matches "Dark theme"
hint: Use what the screen below shows.
screen now, against what you last saw:
app com.google.android.apps.nexuslauncher
@e33 text "Gmail"
…
```

When nothing changed the hint says so and no screen is repeated. A ref the session never saw still answers that refs are per session. Decision D114.

On Android, before a `tap` on text gives that answer, it looks where the screen scrolls. When no label on screen is close to the text, it drags down the list, then along a row of tabs that scrolls sideways (to the right, and back to the left when the row is part of the way along), up to 6 times in all or to the end, and taps the text when it shows:

```
$ phonedriver tap "Shop"
ok scrolled right 3 times, then tapped @e80 "Shop" · new screen
```

When the text does not show, it drags back by as far as the rows moved, so the screen and the refs are the ones from before, and the hint says what it tried:

```
$ phonedriver tap "Zebra crossing"
error: no element matches "Zebra crossing"
hint: Scrolled down to the end and back without finding it.
```

After 6 drags on a longer list the hint names the `scroll --until` that looks further. A feed of cards as tall as the screen cannot be measured, so it stays where the look ended and the hint says `The screen is where that left it.` A toolbar, or a web page's fixed header or foot, stays put and is not counted among the rows, so a page whose own rows have no name stays where the look ended too (D896, D941). A full-screen pager is not dragged, and neither is anything when a label on screen is close to the text (the hint lists those instead) or the tap was sent with `--no-settle`. A step of a `batch`, a `then` path or a replay looks the same way. Decision D140.

On Android with gesture navigation, the edges of the screen belong to the system: a finger that goes down there is Back, Home or the notification shade. The look, `scroll`, and `swipe` without `--from` start and end their drags clear of those areas, as the device reports them; a strip or list too small for a drag outside them is not dragged, and the reply says `Did not drag right: the system's gesture area covers it.` (`scroll` fails with the same reason). A `tap` on an element whose middle lies in one of those areas taps the part of it outside the area; an element the areas cover whole is not tapped, and the reply says `tap x,y` taps the point as given. `tap x,y` and `swipe --from` are never moved. With three-button navigation nothing changes. Decision D264. On an iPhone Simulator held upright, a tap (also the one of `type --into`) on an element whose middle lies under the status bar goes to the part below the bar, and `type --into` a field under the keyboard hides the keyboard first, as `tap` does. `clear` does the same there and on Android. So does either for a field under a bar that stands on the keyboard, such as Safari's form bar or the suggestions on iOS's keys; a field under a bar that stays is refused as `tap` refuses it. A web field that the tap does not give focus is refused, with nothing typed. Decisions D851, D852, D886.

### Standing orders

An agent usually knows the interruptions a cold app will bring: Chrome's "Stay signed out" and "No thanks", the notification prompt of a first launch. Left alone, each one ends a `then` chain, a `batch` or a `launch --path` at the interruption and costs a call to read and a call to dismiss. A standing order says once what to do:

```
$ phonedriver launch Chrome --expect 'dismiss:"No thanks"' --expect 'dismiss:"Stay signed out"' --expect alerts:deny
ok launched Chrome · dismissed "Stay signed out", "No thanks" (standing orders) · new screen
```

An order is `dismiss:"<label>"` (tap the control with exactly that label) or `alerts:allow`, `alerts:deny` or `alerts:stop` (answer a system permission alert, or leave it alone, which is the default). `--expect` is repeatable and belongs to one call; `phonedriver expect 'dismiss:"No thanks"' alerts:deny` keeps orders for the session, `phonedriver expect` lists them and `phonedriver expect --clear` removes them. In MCP, `expect` is a list on `launch` and `batch`, and `keep: true` makes it the session's. A `launch` whose order meets a button that needs approval asks the person; on allow that button is tapped where it is, and the app is not launched again. A `launch` with `path` does not ask (D926).

An order is tapped only when the screen is an interruption the action did not ask for, and the control is in it:

- a system alert, a dialog window of the app, or, on iOS, a sheet or popover listed with `dismiss popup`. A sheet that fills the screen and a full-screen cover are listed like any page, so no order taps on them except as the first screen of a launch (D954);
- the first screen of a `launch` or `open` that started the app, where a first-run page is the interruption; an app that was already running shows the page it was left on, and nothing on it is tapped (run on Android; the iOS Simulator follows the same rule and was not run live; an iPhone cannot tell yet);
- never when the next step of the batch or path wants that control: the step taps it itself.
- in a `batch` or `then` chain that began with a launch that started the app, at a step that cannot find its target: a first-run page that came up late is dismissed and the step tried again, `dismissed "No thanks" (standing orders), then tapped @e96 "Search Google or type URL"`;

The label must equal the control's exactly (case, curly quotes and look-alike characters aside, never part of a label), and the screen must hold one such control. A label on any other screen is not tapped. There are at most three taps per action: a fourth interruption is left, and the summary ends `orders ran out after 3`. `alerts:allow` and `alerts:deny` answer Android's permission dialogs by the dialog's own buttons and an iOS alert by `Allow`, `Allow While Using App`, `Don't Allow` and the like; an alert that is not a permission request (USB debugging, an app that is not responding) is left to you.

`phonedriver save` writes the orders in force (the session's, and its own `--expect`) onto each step of the file, so `replay` and `launch --path` meet the same interruptions the same way; a replay may also be given `--expect`. The dismissals themselves are not steps. Decision D152.

Every tap an order makes is in the summary line, marked `(standing orders)`, and with `--json` in `dismissed`. It goes through the approval guard like any tap: a button that spends money or deletes is never tapped by an order, and the call returns the same question as a tap on it. Where such a button may only lie over the order's own and which is on top cannot be told, the order taps nothing and asks nothing, and the summary says so (D952). Decisions D150 and D151.

### The request behind a tap

On a page whose requests phonedriver can see, a reply names the request that explains what the action did:

```
$ phonedriver tap "Place order"
ok tapped "Place order" · no change after 512ms
net POST /api/checkout 422 in 310 ms
$ phonedriver wait request:"/api/orders"
ok GET /api/orders 200 in 96 ms
```

After each action the reply gains a `net` line for each request that began during it and failed (status 400 or over, or no response), then for each one still running when the screen settled (`net POST /api/checkout still running after 2.1 s`): three at most, then `net +2 more failed`. A tap whose requests all answered gains nothing. `--net` (or `--expect net`, or `phonedriver expect net` for the session; in MCP `expect: ["net"]`) names every request, the slowest first. A line is the method, the path, the status and the time to the response. It never holds a header, a body or a query value (`/search?q=…`), shows the host only when it is not the page's, and masks a secret you typed in the session wherever it is in the path. `wait request:<text>` ends when a request whose path holds the text has answered, counting one that answered since your last action. Decisions D214 to D216.

`phonedriver logs --net` lists the requests seen since the session's first command on the device, newest last, the last 40 (`--head 0` for all); `--failed` keeps the failed ones. In MCP it is `logs` with `net: true` (and `failed: true`).

```
$ phonedriver logs --net --failed
POST /api/address 422 in 11 ms
GET /api/feed 500 in 7 ms
GET /api/ping still running after 41.2 s
```

Which requests are seen: on Android, those of a web view in an app that is a debug build (or that turned web debugging on), read from the same debugging socket as `page` (D217), and those of a page in Chrome, read the same way (run on the API 37 emulator: a link tapped in Chrome showed `net GET /help/example-domains still running after 458 ms`, and `logs --net` listed the page's four requests with their statuses). They are followed from the first screen read that shows the web view, so a request sent in the first moments after a page first appears may be missed. A native screen, a release build's web view, and an app's own requests outside its web view are not seen, and nothing is printed for them. On the iOS Simulator, an app started with `launch <app> --net` (or under `expect net`) is watched through CFNetwork's own log (D420): `ok launched Testbed, watching its requests`, and an app that was already running is restarted (`restarted Testbed to watch its requests`). Each reply then carries the same lines, with the app's host always shown (`net POST 127.0.0.1:62113/api/address 422 in 5 ms`). An https request is named by method, host, status and time, and its path is shown as `/…` because Apple hides it (`net GET api.shop.example/… 422 in 310 ms`); a cleartext request shows its path. A redirected request shows its last address and the last hop's status and time. Not seen: a page in Safari or a web view, an app with its own socket stack (Flutter's `dart:io`), requests before the launch. Run on an iOS 26.5 Simulator. On an iPhone or iPad connected by the cable, `launch <app> --net` reads the app's own packets (D424): the app starts without a restart, and cleartext requests read like the Simulator's (`net GET 192.0.2.10:18931/api/orders 200 in 40 ms`); an https request shows `net TLS api.shop.example/… encrypted: status not visible, 4.8 kB in 320 ms`, since its status is encrypted; a connection that did not become a request says how it ended (`refused in 3 ms`, `timed out after 10.0 s`, `abandoned by the app after 4.0 s, no answer`). Packets of other apps are dropped on arrival and never stored. Several requests on one open connection each show (the app's records of 36 bytes or more after a quiet second). Run on the test iPhone (iOS 27.0.1, cable, a server on the Wi-Fi): cleartext 200, 404 and 422 lines 20 of 20 per case, and 150 of 150 for the 422 (the phone hands its packets over up to a second late, so a reply may wait up to 1.2 s for a connection whose request has not been read), a 3 s request `still running` and then `200 in 3.0 s`, an unanswered request `abandoned by the app after 4.0 s, no answer`, https 20 of 20, 0 lines about other apps. Not seen on a phone: https paths and statuses, HTTP/3 over QUIC (a host that offers it shows nothing), Safari and web view pages, other UDP, connections opened before the launch. Over Wi-Fi or the tunnel Apple closes the packet service, and `launch --net` is refused with that reason. `wait request:` and `logs --net` on a Simulator with nothing seen say to launch the app with `net`. `phonedriver doctor` says the same on each Android device's `requests` line.

### What an action cost the app (Android; memory only on iOS)

`--expect perf` (or `phonedriver expect perf` for the session; in MCP `expect: ["perf"]`) reads the app's frames and memory before an action and after it. The reply always carries the numbers as `perf`; the CLI prints a line under the summary only when the action was notable:

```
$ phonedriver tap "Jank" --expect perf
ok tapped "Jank" · new screen
perf 25 frames, 24 janky, 22 slow ui, worst 650 ms, memory 195 to 195 MB (+0)
$ phonedriver perf
perf 123 actions measured, 23 notable
  step 1 tapped @e33 "Jank": 25 frames, 24 janky, 22 slow ui, worst 650 ms, memory 195 to 195 MB (+0)
```

The line counts the frames the app drew during the action (`dumpsys gfxinfo`), the janky ones, the ones in which the app's own UI thread ran late (`slow ui`), the slowest frame (a bucket of gfxinfo's histogram, so a few milliseconds coarse), and the app's resident memory before and after, in megabytes. A `launch` measures the app it launches, and the line names the app in brackets when it is not the one the session measured last. `--json` gives `perf` with `frames`, `janky`, `slow_ui`, `worst_ms`, `mem_before_mb`, `mem_after_mb`, `stall_ms` (the longest a frame waited, after it was due, for the app's UI thread to begin it; absent where Android lists no frames; D662), `emulator`, `judged`, `notable` and `line`; a program reads them with `phonedriver_core::perf::Sample::from_reply(&reply)`, which is `None` when the reply has no `perf`. Nothing is read when the order is not given.

An action is notable when its memory grew by 20 MB, or when the app's UI thread ran late in enough of its frames: on an emulator at least 8 frames and at least 75 % of the frames drawn, on a phone at least 13 frames and 20 %. An emulator's software renderer makes frame times meaningless (a smooth tap read 40 to 120 ms frames, nearly all janky), so on both only the app's own thread and its memory count. The phone's figures were counted on one Android 13 phone at 90 Hz; a hitch of fewer frames passes without a line. Memory is the resident set, which includes pages shared with other apps; read its change, not its level. The window is from the action to its settle, so an animation longer than the settle is cut. A `replay` step is not measured. Decisions D445 to D448, D604.

On an iOS Simulator, an iPhone or an iPad the order reads the app's memory and no frame times, and the line and the session summary say so. An action is notable there when the memory grew by 20 MB:

```
$ phonedriver tap "Grow" --expect perf
ok tapped @e2 "Grow"
perf memory 258 to 282 MB (+24), frame times not read
```

`perf` in `--json` then has `frames_unread` with the reason and no `frames`, `janky`, `slow_ui` or `worst_ms`: they were not zero, they were not read. A Simulator's memory is the resident size of the processes inside the app's bundle, from this Mac's process list. An iPhone's or iPad's is their physical footprint, from the device's instruments service, over the cable or, off a Mac, over the remote pairing's tunnel; a Mac does not read it over Wi-Fi. On the test iPhone the two reads added about 2 to 3 s to an action. Decisions D719, D720.

### What an app costs the battery (Android; CPU time only on iOS)

```
$ phonedriver drain com.example --idle 6
drain com.example over 7 s in the background: wake lock "jobs:drain" held for 6 s, power estimate needs a phone
$ phonedriver drain com.example --begin
drain com.example baseline kept (uid 10234, 1 wake locks held now)
$ phonedriver drain com.example
drain com.example over 9 s since the baseline: wake lock "jobs:drain" held for 8 s, power estimate needs a phone
```

With no baseline, `drain` sends the app home, waits `--idle` seconds (60 by default, at most 600) and brings it back, then reports what the app held and used in that time. With `--begin` it keeps the counters now and the next `drain` reports the difference. A `drain` whose client goes away while it waits ends there and brings the app back (D628). It names the wake locks the app's user id holds (`dumpsys power`), says how long each was held within the window, gives the app's CPU time (`dumpsys batterystats --checkin`, when the device counted any) and, on a phone, the device's own power estimate in mAh and mAh a minute. The battery statistics are not reset. An emulator has no battery: wake locks and CPU time are real, the power estimate is left out and the line says so. A phone counts CPU time and power only while it runs on its battery: when it charged for the whole window, as one on a USB cable does, the line gives the wake locks and says `cpu and power are not counted while the phone charges`. The mAh figure is the device's estimate, not a measurement, and none has been counted on a phone off its charger. Decisions D449 to D451.

On iOS, `drain` gives the CPU time the app's processes used in the window. No wake lock and no power figure is read, and the line says so:

```
$ phonedriver drain dev.phonedriver.testbed --idle 8
drain dev.phonedriver.testbed over 10 s in the background: cpu 4.1 s, no power figure per app is read on iOS, iOS has no wake locks to read
```

iOS counts by process: when the app stopped or started again in the window, the line says that its CPU time is not known. `--begin` names the app's process, or `not running now`. Decision D721.

### What an app changed on disk (Android, iOS Simulator)

```
$ phonedriver storage com.example --begin
storage com.example baseline kept: 0 preference entries, 1 files, 0 tables
$ phonedriver storage com.example
storage com.example 3 changes since the baseline
pref settings dark_mode: true -> false
row databases/orders.db/orders: 9 -> 10 rows, added 10|tea|19
file files/receipt-20.txt: added (7 B)
```

`--begin` keeps the app's data as it is now, in the daemon's memory only; nothing is copied to this computer. The next `storage` prints the preference entries, SQLite tables (row counts, with the added, removed or changed rows of a table of 50 rows or fewer, one line a table) and files that changed since. It reads the app's own folder as the app's user (`run-as` for a debuggable app, root where the device gives it). A device with no `sqlite3` shows a database's file size only and says so. A non-debuggable app on a phone is refused, with what would be needed. A value is shown as `•••(n)` with its length when its key names a secret (token, password, secret, auth, pin, otp, cookie, session and the like) or when its shape is one (a JWT, `sk-`, `ghp_`, `AKIA` and similar prefixes, long hex or base64); a table cell is judged by its shape alone, since the column name is not read. Text typed with `--secret` is masked by the daemon's own secret list besides. A cache folder is left out. Decisions D452 to D455.

On an iOS Simulator `storage` reads the app's data folder, which is a folder of this Mac: preferences, SQLite tables (with the Mac's `sqlite3`) and files, with the same lines and the same masking. Preferences are asked of the Simulator (`defaults export`), because a value the app has just written reaches its plist file some seconds later. `Library/Caches`, `tmp` and `SystemData` are left out. An iPhone's app data is not read. Decisions D597 to D600.

### The app's links and what a crash looks like (Android, iOS Simulator)

```
$ phonedriver routes com.example
routes com.example: 3 links, 2 entry points
link com.example://list/*  .MainActivity
link com.example://tab/*  .MainActivity
link com.example://product/*  .MainActivity
entry activity com.example/.MainActivity answers android.intent.action.MAIN
$ phonedriver routes com.example --fuzz
routes com.example fuzzed 3 links with 54 inputs in 168 s: 2 crashes
crash com.example://product/: java.lang.IndexOutOfBoundsException at com.example.MainActivity.product(MainActivity.java:121)
crash com.example://product/9223372036854775808: java.lang.NumberFormatException: For input string: "9223372036854775808" at com.example.MainActivity.product(MainActivity.java:121) (+9 more inputs, same exception)
```

`routes` lists what `dumpsys package` says the app answers: each link as an address `open` takes (`*` where any path fits) with the activity that answers it, and the exported components that answer an intent filter. A component with no intent filter is not listed. `--fuzz` sends each link, one at a time, a fixed list of awkward inputs: an empty segment, `0`, `-1`, the integer limits, text, 2000 characters, unicode, a NUL, a bad percent escape, `../`, quotes, a space, `null`, and the link with an empty query, one key, empty values and a repeated key. After each input it waits 2.5 s, reads the crash buffer from that input on and whether the process is alive, and when the app crashed, stops it and starts it again before the next input. One line per crash: the link and first input, the exception's first line and the code that threw it, and how many more inputs of the same link threw the same exception. It sends at most 300 inputs, at about 3.3 s each, so a run is bounded by about 17 minutes (the testbed's 54 inputs take about 3 minutes). A crash that comes later than 2.5 s after its input would be named on the next one. Interrupting the command (Ctrl-C, or a client that goes away) stops it before the next input (D628). It sends links only, no taps, so a screen that needs a state first is not reached. Decisions D456 to D464.

On an iOS Simulator `routes` lists the URL schemes of the app's Info.plist, each as `scheme://*`, and no entry points; universal links are not read. `--fuzz` puts each input where the host goes. An address the Simulator cannot parse is skipped and counted (`1 more this device cannot send`). A crash is a process that ended; its exception and frame come from the report macOS writes about 24 s later, which the fuzzer waits up to 40 s for. macOS writes no more than 25 reports for one app: past that the crash is reported with no name until old reports are removed from `~/Library/Logs/DiagnosticReports`. An iPhone's routes are not read. Decisions D595, D596 and D600 to D603.

### The code behind an element

Experimental. On a Flutter or React Native debug build, `snapshot --source` ends each element line with the file and line of the app's code that made it, and `where` gives one element's:

```
$ phonedriver snapshot --source
app dev.phonedriver.testbed.flutter (Flutter Testbed)
@e1 group "Taps"  ← lib/main.dart:83
@e2 button "Elevated"  ← lib/main.dart:118
…
source: Flutter debug build, 8 of 13 elements
$ phonedriver where "#b1"
lib/main.dart:118:11  ElevatedButton (label at :121)
```

The line is the widget the app's own code made: under a `Semantics(identifier:)`, the first widget below it; otherwise the `Text` with exactly the element's text. When the same text was made in two places, no line is shown and `where` says how many. Several elements made by one line, every row of a list, all show that line. A path is relative to the folder the command runs in when the file is under it, otherwise to the app's package (`lib/main.dart`); a widget from a package in the Pub cache is never shown. An element with no id and no text widget of its own (a slider, a tab label given as a string) has no line. In MCP it is `snapshot` with `source: true`. Without `--source` the snapshot is unchanged and nothing more is read. Decisions D332 to D335, D343 and D344.

The line comes from the app's widget inspector, through adb to the Dart VM service the app's log names; nothing listens on your machine. A read takes about 110 ms on the API 37 emulator (`snapshot` 55 ms, `snapshot --source` 166 ms) and gives up after 5 s. The app must have started since its log was last cleared.

**React Native.** Start Metro on the machine you run phonedriver on (`npx react-native start`) and run a dev build of the app that loads its script from it (`npx react-native run-android` does both the build and `adb reverse tcp:8081 tcp:8081`). On an emulator whose `10.0.2.2` does not reach Metro, run that `adb reverse` yourself and set the app's debug server host to `localhost:8081` in its dev menu's Settings. Then ask:

```
$ phonedriver snapshot --source
app dev.phonedriver.testbed.rn (RNTestbed)
@e1 heading "Taps"  ← testbeds/react-native/App.tsx:94
@e2 button "PRIMARY"  ← testbeds/react-native/App.tsx:129
…
source: React Native dev build, 14 of 14 elements
$ phonedriver where "#b4"
testbeds/react-native/App.tsx:141:7  Pressable (label at :147)
```

The line is the one that wrote the tag. An element with a `testID` gets the line of the tag that carries it, where the person wrote the id; any other element gets the `Text` with exactly its text, or, when the same text was written in two places, the one whose measured bounds are where the element is. An element with neither (a `ScrollView` with no id) has no line. The read goes through React's DevTools hook in the app and Metro's `/symbolicate`, both on loopback; phonedriver opens no port. After a Fast Refresh the lines are those of the changed file as it is now. A read takes about 45 ms more than a snapshot on a short screen and about 165 ms more on a list of 35 elements, and gives up after 5 s. Seen on React Native 0.88.1 (React 19, Hermes).

Other apps answer in one line, and `where` exits non-zero with it, adding the id to search the project for when the element has one:

- **Flutter profile and release builds** have no widget inspector: `… as in a profile or release build. A debug build gives them (\`flutter run --debug\`)`. A profile build was seen on the emulator; a release build was not run.
- **React Native bundled and release builds**, or a dev build with no Metro: `… it is a React Native app, and no Metro answers on this machine at port 8081. A dev build gets its script from Metro (\`npx react-native start\`, then \`adb reverse tcp:8081 tcp:8081\`)`, or `… Metro at port 8081 lists no debugger target for it, as for a bundled or release build`.
- **An Android app with no layout view to find and no Flutter service**, a Compose-only app among them: `… it is not a Flutter debug build (its log names no Dart VM service) and its package has no layout file with a view to find; Compose source lines are not in this release …`; `where` adds `; search the project for its id \`compose_switch\``.
- **iOS** gives no lines yet.

**Android views.** An app's own Android views give lines too, without a Flutter or React Native build:

```
$ phonedriver snapshot --source
app dev.phonedriver.testbed (phonedriver testbed)
…
@e9 button "SAVE"  ← testbeds/android/app/src/main/res/layout/sight_views.xml:24
@e18 button "T"  ← testbeds/android/app/src/main/res/layout/sight_views.xml:105
@e20 button #sv_share  ← testbeds/android/app/src/main/res/layout/sight_views.xml:99
…
source: Android layouts, 21 of 28 elements; Compose source lines are not in this release, so a layout view with no id is left out: it may be a Compose node
$ phonedriver where "#sv_share"
testbeds/android/app/src/main/res/layout/sight_views.xml:99  ImageButton
```

A view is placed at the line of its tag in the layout file, read from the compiled XML inside the app's APK (every element keeps its source line there), by its `android:id` or, when the element or the view has no id, by its text. The APK is read over adb once and kept until it changes; nothing runs on the device and nothing needs a debug build. An id that two layouts declare is told apart by the element's text, else `where` says `made in 2 places`; layouts the support libraries name (`abc_`, `design_`, `m3_`, `mtrl_`, `material_`, `notification_` and others) are left out. A view the code makes with `new Button(context)` has no layout line and gets none. Run the command in your project's folder to get paths from there and the line where each tag begins; a layout found nowhere under it is a library's and is left out. Elsewhere the path is the one inside the APK and the line is the tag's last.

**Compose.** Not in 0.2.0: Compose source lines are switched off, because on screens that move by themselves (a pager, a list that jumps to an item, texts moved by an offset every frame) a re-check found wrong lines that nothing flagged, so `snapshot --source` and `where` give a Compose app its layout lines only and say `Compose source lines are not in this release`, and `launch --source` is refused. The rest of this section describes the switched-off reader. A debuggable app built with Jetpack Compose gives the file and line of each composable call too, once it is started with phonedriver's reader in it (Android 10 or later; run on an x86_64 API 37 emulator only):

```
$ phonedriver launch dev.phonedriver.testbed --source
ok restarted phonedriver testbed with its Compose reader · new screen
$ phonedriver snapshot --source
app dev.phonedriver.testbed (phonedriver testbed)
…
@e32 heading "Compose title"  ← testbeds/android/app/src/main/java/dev/phonedriver/testbed/ComposeScreen.kt:65
@e33 button "Compose button"  ← testbeds/android/app/src/main/java/dev/phonedriver/testbed/ComposeScreen.kt:66
@e34 switch #compose_switch off  ← testbeds/android/app/src/main/java/dev/phonedriver/testbed/ComposeScreen.kt:73
…
@e38 list 1000 rows scrollable↓  ← testbeds/android/app/src/main/java/dev/phonedriver/testbed/ComposeScreen.kt:96
  @e39 text "Item 0"  ← testbeds/android/app/src/main/java/dev/phonedriver/testbed/ComposeScreen.kt:98
…
source: Compose and Android layouts, 23 of 30 elements
$ phonedriver where "#compose_switch_2"
testbeds/android/app/src/main/java/dev/phonedriver/testbed/ComposeScreen.kt:73  Switch
```

On the API 37 emulator each of 11 elements on the testbed's two Compose screens was named at its own call's line, checked against the source; a row cut off at the screen's edge (under half of it shown) gets none. Run from another folder, the file is named alone (`ComposeScreen.kt:73`).

`--source` stops the app and starts it again: Compose keeps each call's line only for what it composes after an inspector asks, so the reader has to be in the app before its first frame, and a read never makes the app compose again (that would drop its `remember` state). The reader stays until the app's process ends; a later `launch --restart` without `--source` ends it. An element takes the call of the app's own code drawn where it is (the call whose box covers the most of the two boxes together, at least half), the innermost when calls share a box; a library's own calls (`androidx.*`, Material) are never shown. The file is named alone (`ComposeScreen.kt`), or by its path from the folder the command runs in when one file of that name is under it. A read holds the app's main thread about 9 to 35 ms; on the API 37 emulator it added a median of 54 ms to `snapshot --source` (551 against 497 ms on the same screen without the reader), and a plain `snapshot` is as fast as before (55 and 58 ms against 57 and 59 ms, 20 a side). After the first read of an app process that is neither Flutter nor React Native, later reads of that process skip the Metro probe: 238 and 264 ms against 543 and 688 ms (D873). Refused, each with the reason: a phonedriver built without the Android NDK (`this build of phonedriver has no Compose reader (built without the Android NDK)`, D871), an app that is not debuggable (`run-as` refuses it; phonedriver never puts its reader in one, even on an emulator that would allow it), Android 9 and older, a profile lane, and `--source` with `--jump`, `--path` or `--expect net`. It is a CLI flag only: MCP's `launch` has no `source`, and an agent that has a shell runs the command the snapshot's closing line names. An app that carries Compose and was not started this way keeps its layout lines, leaves out a layout view with no id (a Compose node with the same text would be given its line), and says how to get the rest: `source: Android layouts, … of … elements; Compose lines need the app started with \`phonedriver launch <app> --source\`, so a layout view with no id is left out: it may be a Compose node`. A view made in code (not in a layout) gets no line (D870). Compose lists a group a recomposition adds out of its order, so the reader also sends each group's place in the slot table and phonedriver puts it back; a group at the edge of an inline lambda (an `if` after a `Column`'s last call) could sit inside it or beside it and gets no line rather than a guessed one, and an app whose Compose runtime uses its link buffer is refused (D900). A call matches by its box with or without its own modifiers, so `Text(…, Modifier.padding(12.dp))` is found (D901). Compose drops an inline call's group once a recomposition empties it, and files a group it adds at the top of the nearest real group, so a list that lost calls gives none of them a line, a group whose place Compose may have changed takes its file only from where its calls are written (D904, D905), and a call left without a line still covers its element, so the `Column` around it is not named instead: `where` says `Compose's record of the calls there does not say which one drew it: a function that returned early, a loop that can skip part of a round, and a recomposition that dropped or moved calls leave the same record`. A loop's calls are dealt round by round only when they split into rounds one way: a round can end early only between two calls that no later call of it takes as arguments, so `forEach { Text(a); if (x) return@forEach; Text(b) }` gets no lines and `forEach { val on = remember { … }; Switch(on, …) }` keeps its line (D904). On a stress app of 20 screens and 1,698 element reads after recompositions, 1,259 got a line and none a wrong one, on Compose 1.9.4 and 1.12.1. From the project folder, a line must also be inside its file and name its call (D906). When the app recomposed or its layout moved between the snapshot and the read (a screen redrawn every frame, a list that scrolls itself), no Compose call gets a line and the closing line ends `the app's screen changed while it was read (it recomposed, or its layout moved), so no Compose call is given a line`: the reader counts its recompositions and fingerprints its layout before the snapshot and again as it reads, and a reader of an app started by an older phonedriver says to start it again (D908). A release build has no reader, and its closing line says so instead of naming `launch --source` (D910). An app without Compose is refused before anything is copied: `… has no Jetpack Compose in its code, so there is no Compose reader to start in it and nothing was copied or restarted; \`snapshot --source\` gives the lines its layouts declare` (D902). The count before the snapshot, the read and the matching end within 5 s together, so no reply can hold the daemon, and matching grows with the number of groups (10,000 moved groups in 46 ms in a debug build) (D899, D908, D909). In MCP the same `snapshot` with `source: true`. Decisions D495 to D498, D864 to D873, D899 to D910.

### Why a tap changed nothing

A tap that changed no line of the screen says why when the device shows it, on the summary line, in place of `no change after` or `no element changed`:

```
$ phonedriver tap 180,230
ok tapped at 180,230 · no change: @e9 there is disabled
$ phonedriver tap 180,330
ok tapped at 180,330 · no change: covered by @e11 "Cookie notice", which took the tap
$ phonedriver tap "Canvas"
ok tapped @e14 "Canvas" · no text change, pixels changed in @e14 (3,136 pt²)
$ phonedriver tap "Dead"
ok tapped @e8 "Dead" · no change: the app drew the press and did nothing more
```

Each reason is one fact: the element says it is disabled; a tappable element drawn in front of it holds the tap's point (Android's drawing order; an overlay that takes no taps lets the tap through and is not named); the pixels inside the element differ from before the tap and nothing else on the screen moved, which is a receipt that a canvas, a map or a toggle drawn without text took the tap; the element drew its press and went back, with nothing else moved; the system says the app is not responding. When none can be shown, the reply and its hint are the ones from before. A tap on a disabled element by its label or ref is still refused before it is sent. With `--json` the reason is `nochange`. All five ran on the Android emulator; on iOS only the press was seen, on a Simulator, and `covered` is never said, since iOS gives no drawing order. Decisions D222 and D223.

A tap that drew only its press, or nothing at all on a button or other control, does not answer at once: a sheet can come a moment later, so it watches the screen about 1.3 s from the tap in all (1 s after a press that went quiet), and a change in that time is in the reply. A sheet that arrives in that time is read once the tree has held still for 400 ms, though one that pauses longer than that while it rises can still be listed with its title and no button (proven on a fake only); past 1.5 s the reply says `still animating` (D361). A change drawn only inside the control, with no element changed, is its press however late its frames come, and the reply says `no change` with `pressed` (D296). `no change after N ms` then counts the time watched. A tap on blank space answers after 0.5 s. This holds on a Simulator (D246, D258) and on the Android emulator (D296); a sheet that comes later than that is not in the reply.

On a Simulator a tap is also checked against its screen buffer, which phonedriver reads as it is drawn. The reply to a tap that puts up a sheet or an alert on a Simulator comes 400 ms later than the settle, since the next tap, sent at once, was lost while it was being presented (D355). A reply that shows a new screen (`new screen`) is believed from the tree whatever the frames drew, since a Simulator's buffer did not always draw an alert's box and a cold machine's frames come late (D358, D516); so is a difference that lists the tapped control itself as changed or gone, such as a page pushed while the app was stalled (D530). A tap made inside a sheet that redraws 40% of the screen or more (its `Done`) is answered 1.5 s after the tap, because the Simulator's tree keeps the sheet for up to a second after it has gone (D525). A tap after which nothing was drawn never claims the change that came before it: `ok tapped at 100,300 · nothing changed after the tap; the screen had changed before it`, then that screen. When three taps in a row on different elements drew nothing, the reply ends `hint: none of the last 3 taps changed anything, so the Simulator may not be delivering touches: run \`phonedriver doctor --device sim:<udid>\` to check`, which names the Simulator because a plain `doctor` leaves alone a device a live session holds. Over MCP, which has no `doctor` tool, it asks the agent to have the person run that command. With `--json` it is `untouched: {taps, device}`. Decisions D246 and D249. When the app changed its tree with nothing drawn before or after the tap, the reply says `nothing was drawn after the tap; the changes below drew nothing` and lists the change; when the screen was drawing a large change in the quarter second before the tap began, a reply that shows a change ends its first line with `the screen was already changing when the tap began` (`moving` in `--json`), since that change may not be the tap's (D260).

### Screens that keep moving

A video that autoplays, a carousel that rotates, a shimmer and a looping banner never go quiet, and an action on such a screen used to wait its 5 s and answer `not settled`. phonedriver now notes what was already moving by itself when the action began (a stretch of the screen of 4,096 pt² or more that changed again and again for 400 ms) and waits for everything else:

```
$ phonedriver tap "Beside"
ok tapped @e7 "Beside" · animating: the 411x256 region at 0,142
- @e10 @e11 @e12 @e13
+ @e7 button "Beside 1"
+ @e8 button
```

`animating: the 411x256 region at 0,142` says that a stretch of the screen at that place was moving by itself and the settle did not wait for it; the testbed's looping stripes took 5.2 s to settle before and 0.58 s now. When an element holds the region, the reply names it (`animating: @e12`). A tap on the moving part itself is read whole around the finger, so it reports a change even when nothing on the tree moved:

```
$ phonedriver tap 40,190
ok tapped at 40,190 · no element changed · animating: the 411x256 region at 0,142
```

A change in the tree always counts, so a tap that changes a line of the screen says so wherever it is. What it cannot see is a change that stays inside the moving part, is not under the finger and changes no line (a carousel's slide replacing the one before while it was already sliding); a tap that changed nothing else then says `no change` with a hint that a change inside what moves is not watched. A new window (a dialog, a menu, the keyboard, another page) lifts the mask, and a burst of change that is not the pattern (a shimmer resolving to content) counts. `snapshot` and `wait settled` do not use it, so `wait settled` on a playing video still says the screen is not still. A device that is polled for its picture while idle (a physical iPhone on the runner, and a Simulator whose screen simio cannot follow) shows no pattern, and its actions wait as before. Decisions D153 to D155.

### Saving and replaying a run

`phonedriver save run.steps` writes what the session has done so far to a file, and `phonedriver replay run.steps` does it again with no model:

```
$ phonedriver save run.steps
saved 7 steps to run.steps
1. launch Settings
2. tap "Network & internet"
...
the file holds one step a line: delete the line of a step that was a detour
$ phonedriver replay run.steps
replayed 7 steps in 18.1 s
1. restarted Settings
2. tapped @e4 "Network & internet"
...
screen now:
...
```

Only calls that worked are saved: actions, waits, shell commands, app installs and permission changes, and settings written by key. A `scroll --until` that failed after moving the list is saved as the plain scrolls that moved it, since the step after it may need the list there. An element is saved by an id the app gave it when no other element on the screen has that id, with the text you aimed by beside it, else by its text and role, never by its `@ref`, so the file works in a later session and after the app's words change (another language, new copy; decision D244). Where no text singles the element out it is saved by position, and `save` says how many such steps there are. `save` lists every step it wrote, so a step that was a wrong turn can be seen and its line deleted from the file. After `save` the session's list starts again empty, so save once before a flow (to a file you throw away) and once after it. A text field the keyboard pushed off the screen is saved by its label. `save` also names each typed value that no later step reads back: to check what the app kept, not only what the field showed, end the file with a `check` of its label that `--equals` it, or a `wait` for it, on a screen that shows it. A phone number matches however the app formats it (`wait "0655555552"` finds `065-555-5552`, not `+1 065-555-5552`).

`save` keeps the build of each app a step launches (`"build": "4.37.1 (437001)"`), and a replay whose app is now another build stops before its first step and names both; `--any-build` (MCP `any_build: true`) runs it anyway (D109). A physical iPhone reports no build, so its replays are not checked. The app is found as `launch` finds it, by name or id, and its build is read by id. A replay runs on one device: it asks which once, before its first step, and names it on every step (D123). Each action step also keeps the app it was done in and whether a dialog was in front (`"on": {"app": "com.android.contacts", "over": false}`), and a replay stops before touching anything when the app in front is another or a dialog is in front where there was none, or none where there was one (D110).

A replay stops at the first step that fails, that changes nothing where its saved reply listed a change (a new screen, or an element added, changed or gone), that typed text its field does not confirm (a field that shows `+10655555552` for `0655555552`, or nothing on screen to read), or that is a `shell` command with an exit status other than the step expects. A crash that the step's reply named is printed with that failure, and a tap sent again to a Simulator that dropped it keeps it (D861). A saved `type --submit` is replayed as the typing, then `press enter` once the field shows the text, so a wrong value is never submitted. The first line says how many typed texts were verified (`--json`: `verified`). It prints the steps that ran, the screen, and the step to go on from:

```
error: step 3 of 7 (tap "Intranet") failed: no element matches "Intranet"
1. restarted Settings
2. tapped @e4 "Network & internet"
screen now:
...
hint: Do step 3 yourself, then replay the same file from step 4 for the 4 steps left.
$ phonedriver tap "Internet"
$ phonedriver replay run.steps --from 4
```

#### Named paths of an app

A run saved as `paths/<app id>/<name>.steps`, in the folder you run phonedriver in (over MCP, the server's folder), is a path of that app: a way to a screen that an agent takes in one call. The app id is the one the screen's `app` line shows.

```
$ phonedriver save paths/com.android.settings/internet.steps
saved 4 steps to paths/com.android.settings/internet.steps
1. launch Settings
2. tap "Network & internet"
3. tap "Internet"
4. wait "Internet"
the file holds one step a line: delete the line of a step that was a detour
it is a path: the last step waits for "Internet", the screen this run ended on, and `launch` names the path. Edit that line if another text tells the screen better.
$ phonedriver replay paths/com.android.settings/internet.steps
arrived at "Internet" · 4 steps in 8.5 s
app com.android.settings (Settings)
@e77 group scrollable↑
  @e78 group "Internet"
...
$ phonedriver launch Settings
ok launched Settings · new screen
...
paths: internet → "Internet" · launch with path <name> arrives on exactly that screen in one call
$ phonedriver launch Settings --path internet
arrived at "Internet" · 4 steps in 10.4 s
app com.android.settings (Settings)
...
```

`launch <app> --path <name>` is the way an agent takes a path: it finds the app as any launch does, goes down the file, and answers with the screen it arrived on. `--var name=value` fills a blank. The name is the file's, or the screen the path arrives on while one path of the app arrives there. A name the app has no path for opens nothing and lists the ones it has. Over MCP it is `launch` with `path` (and `vars`), and the server's instructions name the saved paths of its folder when a client connects, so an agent knows them before its first call.

The last line of the file is the landmark, what must be on the screen on arrival:

```
{"landmark":true,"method":"wait","params":{"condition":{"appears":{"role":"other","text":"Internet"}},"timeout_ms":5000}}
```

`save` takes it from the screen the run ended on: the first heading, else the first label that is not a control, and never what a field holds. A label the screen before the last action did not show comes first, so the landmark is evidence that the last step worked, not a tab bar every screen has. When the screen shows nothing new, `save` keeps the label it found and says so (`lands on "Taps", which the screen before the last step showed too`), and a replay that finds it says `ended on "Taps"`, not `arrived at` (D263). It is a guess at the screen's title, so read it once. Change `text` to the label that tells the screen apart (a whole label; `A|B` is either), drop `role` to accept any kind of element (`other` is what a snapshot prints as `group`), and raise `timeout_ms` for a page that loads slowly. A path that ends anywhere else fails with the step, the steps that ran and the screen, and taps nothing after:

```
error: the path did not arrive at "Internet": step 3 of 3 (wait "Internet") failed: the screen holds it only inside "Network & internet"
1. restarted Settings
2. tapped @e4 "Network & internet"
screen now:
...
hint: Every step before it ran, and nothing was tapped after it. Go on from the screen above; if the app changed, save the path again, or edit the last line of paths/com.android.settings/internet.steps to what the screen shows now.
```

A path is a steps file in every other way: blanks (`{{query:pizza}}`, shown by `launch` as `search(query)`), secrets as environment variables, the build check, the screen check before each step, `--from`. To see an app's paths, list the folder; to remove one, delete its file. Delete the landmark line and the file is a plain run again. `save` refuses a folder named after an app the run was never in, and a screen with no text to tell it by. Decision D118.

A `shell` step expects exit 0, and a command that runs past its time limit fails the step. `save` keeps `"expect_exit": 3` in the step of a command that exited 3 when it was saved, so a replay of the same run passes; add `"expect_exit": 1` by hand to a step that checks for a failure, or `"expect_exit": null` to a step that is only run for its effect and whose exit status does not matter. A step is saved without `--force`, so a replay on a physical phone is refused again at a command that needs it.

Text typed with `--secret` is never in the file. `save` writes the step with the name of an environment variable instead, numbered in order, and says which to set:

```
$ phonedriver save login.steps
saved 3 steps to login.steps
1. tap "Sign in"
2. type secret $PHONEDRIVER_SECRET_1 into "Password"
3. tap "Continue"
the secret text is not in the file: set PHONEDRIVER_SECRET_1 before replaying (rename a variable in the file if you like)
$ PHONEDRIVER_SECRET_1=hunter2-test phonedriver replay login.steps
```

The line in the file is `{"method":"act","params":{"action":{"kind":"type","secret":true,"secret_env":"PHONEDRIVER_SECRET_1","into":{...}}}}`. `replay` reads the variable from the environment of the process that runs it (the `phonedriver` command, or for MCP the MCP server, so set it in the server's `env`, never in a tool argument), and types it as a secret: masked in replies and traces, never in an error, a log or a file (D70). The name may be changed in the file, but it must begin `PHONEDRIVER_SECRET_`, so an edited file cannot make a replay type another variable of the process. The daemon types a replayed secret only into a field it sees as a password or one-time code field, and refuses the step before typing otherwise; `PHONEDRIVER_REPLAY_SECRET_ANY_FIELD=1` where the replay runs allows any field (D105). When the variable is not set (or is empty) the replay stops at that step as before, and the hint names it. A file saved by an earlier version, whose secret step has no variable, still stops there for you to type it. Other typed text is in the file. A step that held a secret anywhere else, such as in the address of `open` or in a `shell` command, is saved as a manual step that says so, and `replay` stops there (D749).

#### An app's saved runs as tools (experimental)

`phonedriver expose <app id>` is the MCP server of `phonedriver mcp` with one more tool for each run saved under `paths/<app id>/` in the folder it starts in. An agent picks a run from its tool list and goes down it in one call, its blanks named arguments:

```console
$ phonedriver expose dev.phonedriver.testbed --list
3 tools from paths/dev.phonedriver.testbed, beside phonedriver's own tools:

open_row(row)
  row: like "40"
  5 steps: launch dev.phonedriver.testbed, tap "List", scroll down "Row <row>", tap "Row <row>" → "Taps"
  paths/dev.phonedriver.testbed/open_row.steps

sign_up(email)
  email: like "ada@example.com"
  8 steps: launch dev.phonedriver.testbed, tap "Signup", …, tap "Create account" → "Create your account". Needs PHONEDRIVER_SECRET_1, PHONEDRIVER_SECRET_2 set where this server runs
  paths/dev.phonedriver.testbed/sign_up.steps

write_notes(first, second)
  first: like "hello"
  second: like "two lines"
  6 steps: launch dev.phonedriver.testbed, tap "Text", …, tap "Send" → "Taps"
  paths/dev.phonedriver.testbed/write_notes.steps
```

Wire it in place of `phonedriver mcp`, since it carries every ordinary tool too. Claude Code, from the folder that holds `paths/`:

```console
claude mcp add testbed -- phonedriver expose dev.phonedriver.testbed
```

Any other host: `{"command": "phonedriver", "args": ["expose", "dev.phonedriver.testbed"], "cwd": "/path/to/project"}`, or start the host in the project folder where it has no `cwd`.

The tools come from the files and nothing else: a tool is named after its file (`sign-up.steps` is `sign_up`), each blank (`{{title:Milk}}`) is a required string argument whose description is its example, and the description is one line built from the steps, where the run arrives, and the variable each secret step reads. `--list` prints them and exits. A folder that cannot be tools is refused before the server starts, naming the file and why: no saved runs (with the `save` command that makes one), a name that is not letters, digits and `_` or starts with a digit, a name an ordinary tool or another file already has, a blank named `from`, `any_build` or `screen`, or a secret step whose variable does not begin `PHONEDRIVER_SECRET_`.

A call replays the file with its arguments as the blanks, as `replay` does, and opens the app first when the file does not, as `launch` with a path does: the build check, the screen check before each step, typed text verified, the landmark. It answers in one line:

```
ended on "Create your account", on screen before the last step too · 8 steps in 107.0 s, 3 typed texts verified · last step: tapped @e48 "Create account"
+ @e50 text "Welcome, grace@example.co! Your account is rea…
```

That is `sign_up` with `email: "grace@example.com"` on an emulator, 214 characters; `launch` with the same path answered with the whole screen, 722. Its landmark was on screen before its last tap too, so it proves nothing, and the reply gives the last step's own result instead: what it did and up to 4 elements it changed. A last step that changed nothing says so (`last step: tapped @e88 "Row 55", which changed nothing on screen`), which is worth a look. A run whose landmark is new on its last screen says only `arrived at "Wi-Fi" · 2 steps in 0.4 s`, and one with no landmark starts `ran 2 steps in 0.8 s` and gives its last step the same way. `screen: true` adds the screen.

When the app has drifted, the reply is the step that failed and why, the steps that ran, the screen now, and the way on:

```
step 2 of 5 (tap "Lists") failed: no element matches "Lists"
1. restarted phonedriver testbed
screen now:
app dev.phonedriver.testbed (phonedriver testbed)
@e1 group scrollable→
  @e2 button "Taps"
  @e3 button "Text"
  @e4 button "List"
...
hint: Finish step 2 by hand with the tools here, then call open_row_old with from: 3 for the 3 steps left.
```

That is a copy of `open_row` saved when the tab was called `Lists`. The agent taps `List` and calls `open_row_old` with `from: 3` and its `row`, and the testbed logged the tap on row 55. When the last step failed, the hint says nothing is left. A run saved on another build stops before step 1, names both builds, and says to call again with `any_build: true`.

A secret is never an argument. A step that types one reads its variable (`PHONEDRIVER_SECRET_1`) from the server's environment, as `replay` does, so set it in the server's `env`. A call checks every variable its steps need before the first step, and one that is not set fails with its name and runs nothing. A tap the approval guard asks about (D27) is asked through this server as through `phonedriver mcp`: an Allow runs that step alone, the run goes on from it, and the approval covers no other tap. On an Android emulator, with the three runs above, an agent took 3, 2 to 9 (9 when the run failed and it went on by hand), and 4 turns for the three tasks, against 3, 8 and 6 with `phonedriver mcp`: the saving is on a task the agent would otherwise do by hand, and an agent still looks when a run's end shows nothing. It is proven on Android and on an iPhone 17 Pro Simulator with iOS 26.5: the three runs, saved again, answered as the testbed's own log shows in 10 calls of `write_notes`, 10 of `sign_in` and 30 of `open_row` over eight rows, and a run whose step no longer found its element stopped there, was finished by hand and went on with `from` (D322, D324, D325). It has not been tried on an iPhone. A saved tap keeps the element's id beside its text and finds the element by the id first, so editing only the text in the file still taps the same element: delete the step's `id` as well, so it finds the element by its text, or save the step again. A target whose text holds a blank is found by the filled-in text alone, never by the id it was saved with, so a run whose row is an argument taps the row asked for (D324); the text a `type` puts in is not a target, and the field keeps its id. A `scroll --until` whose target is already on screen answers `already on screen, no scroll` and the run goes on, though the scroll moved the list when it was saved (D324). A step whose saved reply only drew (a list's scroll bar fading after a tap on a row) is not held to changing the screen; a file saved before 0.2.0 keeps its old marks, so a run that fails with `changed nothing this time` while the app did what it should is fixed by saving it again (D325). On a Simulator a saved tap that changed the screen, whose reply says nothing was drawn and the tree is as it was, is tapped once more, after the Simulator answers promptly again and the screen is still as it was, and the step says `tapped again`; a touch that landed late is not tapped again, and a Simulator that stays slow for 10 s stops the run (D531). Decisions D305 to D308.

#### Back on the screen you are editing

`phonedriver dev <app file> --path <name>` installs each build of an app, goes down one of its paths, and prints what changed on the screen the path arrives on:

```console
$ phonedriver dev app/build/outputs/apk/debug/app-debug.apk --path checkout
watching app/build/outputs/apk/debug/app-debug.apk · path checkout (4 steps)
14:02:11 installed (3.4 s) · replayed checkout (14.3 s)
  app com.example.shop (Shop)
14:05:40 installed (1.3 s) · replayed checkout (26.3 s)
  ~ button "Pay now" → "Place order"
  + text "Free delivery over $30"
14:07:02 installed (2.7 s) · crashed at step 3: java.lang.NullPointerException at com.example.shop.Cart.onPay(Cart.kt:88)
```

A build is taken once the file (an `.apk`; a Simulator `.app` folder is taken too and was not run) has stopped changing for half a second. The app is started again, the path replayed with the build check off, and the screen compared with the last arrival. A crash on the way names the step and the first line of the app's own code; a step that finds nothing prints the screen it met. `dev` keeps watching after both; Ctrl-C stops it. `--path` takes the name `launch --path` takes; when two apps have a path of that name, write it `com.example.shop/checkout`.

`apps install <file>` takes a path from the folder you run it in (for the MCP server, the folder it runs in). A saved run keeps the path as you wrote it, and a replay reads it from the folder the replay runs in, so a run committed beside its build installs from any checkout. A path saved right after `apps install` starts with that install; `dev` installs each build itself and starts after it. On a screen with no heading, check the landmark `save` chose (the last line of the file): it may be a tab or a button that every screen has.

Give the build command after `--` and `dev` watches your sources instead, as git sees them (`.gitignore` applies), and builds on each change:

```console
$ phonedriver dev app/build/outputs/apk/debug/app-debug.apk --path checkout -- ./gradlew assembleDebug
watching this folder, building with `./gradlew assembleDebug` · path checkout (4 steps)
15:00:35 built (2.7 s) installed (1.5 s) · replayed checkout (21.7 s)
  - switch "Dark theme" off
  + switch "Dark mode" off
15:02:21 build failed (exit 1, 2.1 s)
  ...
  C:\shop\app\src\main\java\com\example\shop\Cart.java:95: error: ';' expected
```

A failed build prints its last 12 lines and installs nothing.

A file you save while a round runs (the build, the install or the replay) is built in one more round as soon as this one ends; several saves meanwhile make one round. A build that itself writes a file git lists, such as a generated source or a version stamp, is learned in its first two rounds: the second prints `build writes gen/version.txt: not watched`, and from then on what the build writes there starts nothing. So the first time costs one extra build, in each run of `dev`. A save of that file while no build runs is watched again.

After three rounds in a row started by files that changed while a round ran, `dev` starts no fourth: it prints `rounds keep starting from files changed while they ran (hs_err_pid4120.log): waiting for a save; .gitignore stops them` and waits for your next save. This stops a build that writes a file of a new name each time, or leaves something writing one after it ends, from building again and again with nobody saving; put the files it names in `.gitignore`. It also means that if you save during each of four rounds in a row, the fourth save is built with your next one.

To skip signing in on every round, save the path from the screen the app opens on when signed in, and save the app's data under the path's name: `phonedriver checkpoint checkout --app com.example.shop`. `dev` then puts that data back after each install (`rewound to "checkout" (17.1 s)`) and goes down the path from there. A checkpoint of a whole emulator is not used, since it holds the old build.

`--once` does one round and exits: 0 when the path arrived, 1 when it did not. A coding agent runs it after its own build: `./gradlew assembleDebug && phonedriver dev app-debug.apk --path checkout --once`. `--json` prints each round as one object: `arrived`, `installed_ms`, `path_ms`, and `changes`, `crashed`, `stopped` or `build_failed`. A file the build writes is one line: `{"build_writes": "gen/version.txt", "watched": false}`, and rounds that keep starting another: `{"rounds_keep_starting": ["hs_err_pid4120.log"], "waiting_for_save": true}`.

#### A control that was renamed: `replay --heal`

A tap or a swipe is saved with where its control sat: its kind, its place among the controls beside it, the labels either side and the labels of all of them. When a replay cannot find the label or id a step names, `--heal` looks for the one control of that kind in that place, taps it, and says why in the step's line:

```
$ phonedriver replay run.steps --heal
replayed 3 steps in 4.1 s, 1 step healed; `replay run.steps --heal --write` saves them there
2. tapped @e34 "Seven" · healed: "b7" is gone; the button now called "Seven" (id q7) sits between "b6" and "b8", where it was
```

It writes nothing to the file unless `--write` is given, and then only once every step of the run has passed. It refuses, and the step fails with the reason, when: the name is on the screen as a control of another kind (`a switch where it was a button`); more than one control answers to the name, or more than one of its kind fits the place; no control of its kind sits there; the control in the place is one the saved screen had elsewhere (another control that moved, not the one renamed); or the step's control, or the one in its place, is one the approval guard asks about (pay, delete, send: a step like that is saved again, never rebound). A step saved before `--heal` has no place to go by and is not healed, and neither is a step whose target is filled from a `{{blank}}`: what fills it is what the run was told to tap, so a value that is not on the screen fails the step and `--write` leaves the blank as it was (D665). It runs on Android and on the iOS Simulator; on a physical iPhone or iPad, where it has not been tried, it is refused with that reason. Decisions D385, D386, D388 and D390.

#### Finding the build that broke a run: `bisect`

`phonedriver bisect run.steps old.apk mid.apk new.apk` replays the saved run on the builds, oldest first, and names the first one that fails it. The first build must pass and the last must fail, or it says which does not and stops. Each replay installs the build on the device and runs with `--any-build`; a build that crashes the app on the way fails the run, whether or not a later step would have noticed. From git: `bisect run.steps --build './build.sh {rev}' --revs good..bad`, where the command's last line is the built `.apk`, or on a Simulator the built `.app` folder (`good..bad` is `good` and every commit after it to `bad`). It tries about log2 of the builds. `--json` prints `{"ok", "first_failing", "last_passing", "step", "error", "probes"}`. A physical iPhone or iPad does not take installs from `bisect`. Decisions D387 and D390.

#### Variables in a saved run

`{{name}}` in a step's text (what is typed, an `open` URL, a `shell` command, a target's text) is filled in when the file is replayed. `save` never writes one; edit them into the file:

```
$ phonedriver replay signup.steps --var plan=pro
replayed 6 steps in 14.2 s (run 3fa91c07)
1. typed into @e4
```

`--var name=value` is repeatable (MCP: `vars: {"name": "value"}`). `{{run}}` is built in: a short id, new in every replay and the same in all its steps, for data that must be fresh, such as `test+{{run}}@example.com`; the reply names the run when the file uses it. A name used in the steps that run but not given is refused before the first step, naming every one missing. A blank may hold an example after a colon, the wording the screen uses, which that message shows: `tap "{{day1:Tuesday}}"` is refused without a value as `needs 1 variable nobody gave: day1 (like "Tuesday")`, so an agent does not pass `Tue` to a button that says `Tuesday`. A name is letters, digits, `_`, `-` and `.`; anything else between braces is typed as it is, and a value is not read for names again, so `--var x='{{x}}'` types the braces. Variables are not secrets: they are in replies and failure messages. Use the environment variable above for a secret. In a `shell` step a value is shell text, so quote it in the file and give only values you trust. `secret_env` is never filled. A step other than an action runs on the replay's own device and lease: a `device` or `share` in the file is dropped. In MCP, `replay` takes `file`, `from`, `vars` and `save: true`; a relative `file` is in the server's working directory, `save` writes only a `.steps` file there, through no `..` or link, and over nothing but an earlier steps file; a replay reads any `.steps` file, there or elsewhere. Decisions D60, D98 and D105.

`--screens <dir>` checks what each step left on the screen. The first replay keeps a screenshot after every step in the folder (`01.png`, `02.png`, ...); later replays compare each step's screen with its screenshot, as `compare` does, and stop at the first step whose text changed:

```
$ phonedriver replay settings.steps --screens screens/settings
replayed 5 steps in 10.5 s
...
kept 5 screens in screens/settings; a replay with --screens screens/settings compares each step's screen with them
$ phonedriver replay settings.steps --screens screens/settings
error: step 5 of 5 (wait "Name") failed: its screen is not the one in screens/settings/05.png
changed: 2 regions, 35.7% of the screen
~ "General" → "About" at 201,85
+ "Name" at 59,161
...
hint: The screen it showed is in screens/settings/05.now.png. If that one is right, put it in place of screens/settings/05.png.
```

Pixels that changed with no text in them (a pressed row, a scroll bar) do not stop a replay; the step's line says how many regions changed. Text is read only where some 8-pixel cell of a changed region differs by more than 30 grey levels on average: the same letters drawn a little heavier in one of two pictures are a pixel change with no text (decision D510). The status bar is left out (its clock, notification icons, battery and signal): the Android agent and the iOS runner report how far down it reaches. On an iOS Simulator the strip of the home indicator at the bottom is left out too, as in `assert pixels` (D692). The on-screen keyboard, on Android its toasts, such as the "pasted from your clipboard" bubble, and a heads-up notification, and on an iOS Simulator a notification banner are left out where either of the two screens has one (a banner on an iPhone or iPad itself is not left out and stops the replay), and the step's line says so: `· screen compared without: keyboard, toast, notification` (`keyboard (only on the kept screen)` when the other had none). So a toast of the app's own that changes or goes missing, and anything under a keyboard, do not stop a replay; check a toast's words with `wait`. A kept screen records those areas inside the PNG, so a screen kept by an earlier version records none: delete it to keep it again. A heads-up notification takes the screen's full width from the top to a little below its card, so nothing there is compared while one is down; a step whose target it covers can still tap the notification. Decisions D739, D745 and D880. On Android the focused field's text cursor is painted over where each screen drew it, so its blink does not stop a replay and the line says `caret`; a letter typed where the kept screen's cursor stood is still a difference. In a focused field with nothing in it, which tells no place for its cursor, one thin upright mark that differs is taken for the cursor. Decision D854. A screen that differs, in its text or only in its pixels, is looked at again every quarter second until it has stayed the same for 3 s or 5 s have passed, so the shading a tapped button keeps for a second leaves no note, so a switch still sliding, an app that drew nothing for two seconds or a picture the video encoder has not sharpened yet does not stop the replay; the screen that did stop it is kept beside the kept one as `05.now.png`, and a later replay whose step matches removes it; a screen about to be kept must first stay the same for 1.5 s. A step whose pixels really differ therefore takes up to 5 s longer. A screenshot of another size stops the replay, so keep the screens on the device type the replays run on. Text is read with the recognition of section 9, so on Linux it needs Tesseract. On a host that cannot read the text, screens that match pixel for pixel still pass and any change of pixels that stays stops the replay, with `text not compared:` and the reason. Decision D89.

#### Two phones in one run (experimental)

A scene is a steps file whose steps name who does them, for an app with two people in it: one sends, the other sees it. Drive both phones, each with `--device`, then save both journals as one file in the order the steps were done:

```console
$ phonedriver save live/chat.steps --as alice=emulator-5554 --as bob=emulator-5562
saved 7 steps to live/chat.steps
1. bob: launch dev.phonedriver.testbed
2. bob: open dev.phonedriver.testbed://tab/peer
3. alice: launch dev.phonedriver.testbed
4. alice: open dev.phonedriver.testbed://tab/peer
5. alice: type "see you at 6" into "Message"
6. alice: tap "Send to peer"
7. bob: wait "see you at 6"
the file holds one step a line: delete the line of a step that was a detour
replay the scene with `phonedriver replay live/chat.steps --as alice=emulator-5554 --as bob=emulator-5562`
```

Here `{{run}}` was then put after the typed text and after the text Bob waits for, so each replay sends a text of its own. `phonedriver replay` binds each name to a device and runs the steps in the file's order, one at a time:

```console
$ phonedriver replay live/chat.steps --as alice=emulator-5554 --as bob=emulator-5562
replayed 7 steps on 2 devices in 6.3 s, 1 typed text verified (run 402f1979)
1. bob    restarted phonedriver testbed
2. bob    opened dev.phonedriver.testbed://tab/peer
3. alice  restarted phonedriver testbed
4. alice  opened dev.phonedriver.testbed://tab/peer
5. alice  typed into @e32 · verified
6. alice  tapped @e33 "Send to peer"
7. bob    "see you at 6 402f1979" appeared after 1 tree read
screen now (bob):
device android:emulator-5562 · sdk_gphone64_x86_64 · Android API 37 · 411x923pt · portrait
app dev.phonedriver.testbed (phonedriver testbed)
...
@e34 text "Received"
@e45 text "see you at 6 402f1979"
```

That is the testbed's peer tab on two Android emulators (API 37), joined through the computer with `adb reverse` on the sender and `adb forward` on the receiver: 10 replays of 10 delivered, by the receiving app's own log. Start each phone's part with `launch --restart`: a replay stops at a step that changed the screen when it was saved and changes nothing now, such as opening a tab that is already open.

A wait on one phone for what the other caused is an ordinary `wait`: it starts watching when its turn comes, and its saved time limit holds (raise `timeout_ms` in the file for a network that takes longer). The scene has one `{{run}}`, so a text one phone types with it is the text the other waits for. Before the first step the replay checks every blank, every secret variable the steps name, and each person's app build on that person's device, and it refuses a name with no device, a name the file does not use, a name or a device given twice, a device that is not connected or that the device list hides, and `--device` with `--as`. A scene's devices come only from `--as`: `PHONEDRIVER_DEVICE` is not read. A failure names the step, the person and the phone, shows that phone's screen, and says how to go on:

```console
$ phonedriver replay live/chat-fail.steps --as alice=emulator-5554 --as bob=emulator-5562
error: step 7 of 7 (bob: wait "see you at 7 048433d5") failed on android:emulator-5562: timed out after 5023 ms waiting for "see you at 7 048433d5" to appear
1. bob    restarted phonedriver testbed
2. bob    opened dev.phonedriver.testbed://tab/peer
3. alice  restarted phonedriver testbed
4. alice  opened dev.phonedriver.testbed://tab/peer
5. alice  typed into @e32 · verified
6. alice  tapped @e33 "Send to peer"
screen now:
device android:emulator-5562 · sdk_gphone64_x86_64 · Android API 37 · 411x923pt · portrait
...
@e46 text "see you at 6 048433d5"
hint: Do step 7 yourself as bob on android:emulator-5562; it is the last one.
```

A failure before the last step ends its hint with the command to go on, the `--as` pairs as given and `--from`.

A file with no `"as"` is replayed as before. A step names its person in the file as `"as": "alice"`, so a scene can be made or mended by hand from two saved files:

```console
$ phonedriver --device emulator-5554 save alice.steps
$ phonedriver --device emulator-5558 save bob.steps
$ sed 's/^{/{"as":"alice",/' alice.steps > a.steps
$ sed 's/^{/{"as":"bob",/' bob.steps > b.steps
$ cat a.steps b.steps > chat.steps   # then move each line to where it happens
```

Every guard holds on each phone: the approval guard asks per tap, a secret is read from the environment as `replay` reads it, and the app scope and the device list hold per device. When the scene ends, each phone is left as a one-device replay leaves it, held by the session until it has been idle 30 s, and `phonedriver release` lets go of both. Through MCP, `replay` takes `as`, an object from each name to a device, and with `save: true` it writes the scene; the argument is left out of the tool list an agent re-reads every turn, so `SKILL.md` names it and each refusal repeats it:

```json
{"file": "chat.steps", "as": {"alice": "emulator-5554", "bob": "emulator-5558"}}
```

Every refusal of the command line holds, in tool words (`` `replay` with `file` chat.steps, `as` {…} and `from` 5 `` in place of the command). A scene is also refused when `device` is given with `as`, and by a server scoped to one device with `--device` or `PHONEDRIVER_DEVICE`, since its second device would be outside that scope. A held tap (the guard) stops the scene as it stops a replay; do the step with `tap`, which asks, then replay with `from`. The `expose`, `launch --path` and `dev` commands refuse a scene, and `save` does not write one under `paths/`. Steps on two phones at the same moment are not in it. A scene can put an Android phone and a Simulator in one file: the steps are each platform's own (`launch`, `open`, `type`, `tap`, `wait` as saved on that phone), and the effect between them is the testbed's peer screen on both, joined through the Mac's loopback (decision D347). On an emulator and a Simulator it ran 5 of 5 through MCP with the receiving app's own log agreeing; two Simulators, a physical phone and two machines are not tried. Decisions D340 to D342, D345 to D347.

### Teaching a run by hand

A person who knows the way through an app shows it once on the phone, and the file replays with no model:

```console
$ phonedriver teach internet --app Settings
watching sdk_gphone64_x86_64 · do it on the phone, then press Enter here
  1 tap "Network & internet"
  2 tap "Internet"
  3 tap switch "Use Wi‑Fi"
ok saved internet.steps (4 steps, lands on "Internet")
$ phonedriver replay internet
arrived at "Internet" · 5 steps in 30.4 s
```

Each touch prints as the step it became, as it happens, so a wrong reading shows at once: a tap names what was under the finger by its label and role, as an agent would, and by its position only when nothing there has a name. A drag over a list is a `scroll`, elsewhere a `swipe`, and from the edge `press back`. A touch with two fingers or on nothing is printed with `?` and not saved. A touch on nothing is told at the next read of the screen, at most 2 s later, because a keyboard takes keys before the screen can be read with it: where that read has the keyboard under the touch, the line says `before the keyboard could be read: check the typed text for this key` instead, and it is not counted as unsaved. While a password or code field is on screen such lines leave out where the touch was. Decision D812. Text typed into a field becomes `type {{name:Ada}} --into textbox "Name"`: a blank named after the field, with what was typed as its example, so `replay internet --var name=Grace` types another value. A password, code or card-code field is never read: its step is a secret the replay reads from `PHONEDRIVER_SECRET_1`, as for `save`.

`--app` opens the app on its first screen before watching and makes that `launch` the first step, so the file replays from anywhere; without it the file starts where the person did. `teach` ends with Enter, with `phonedriver teach --stop` from another shell, or after 10 minutes with no touch; Ctrl-C ends it and keeps nothing. While it watches, no agent can drive the phone. The file is an ordinary steps file, ending with the landmark of the screen it ended on, and a name with no extension gets `.steps` (`replay internet` reads `internet.steps`). A guarded tap in it is asked about on every replay, as any. Decision D229.

On Android the touches are read from the device's own touchscreen (`getevent`, as the shell user), so they are a finger on the glass (run on one phone, an Honor X8, with a swipe and taps), or on an emulator the mouse in its window. `adb shell input tap` and phonedriver's own taps never reach that stream and are not taught. A control with no label of its own is kept by its app-given id and shown by the label across its row (`tap switch "Use Wi‑Fi"`). Touches are read with the screen upright; a touch while it is turned is printed as unmapped. Decision D230. Both of the kernel's multi-touch protocols are read; a single-touch screen is refused before watching starts, and a screen whose events give no touch for 3 s gets one line saying so, not silence (D256).

On the live page, while you have a phone taken over, `Teach` asks for a name and from then on each click, drag and key you send is a step, shown in the run as it is read. `Save <name>.steps` ends it and writes the file in the folder `phonedriver live` was started in, as the command line would. It uses the page's clicks, not the phone's touches, and was tested over the page's WebSocket against a fake device only: not on a phone, an emulator or a Simulator. Closing the page while teaching keeps nothing. Decision D231.

### Watching a person drive (Ghost Mode)

A person tests an app by hand and phonedriver rides along, flagging what fails without saying so:

```console
$ phonedriver ghost --out ghost.md --steps tour.steps
watching sdk_gphone64_x86_64 · do it on the phone; `phonedriver ghost --stop` ends it
  1 tap "Add to cart"
  2 tap "Sync notes"
  ! step 2 tap "Sync notes": duplicate request: POST /api/sync sent 2 times 0 ms apart, answered 200, 200
  3 tap "Smooth total"
  4 tap "Recalculate"
  ! step 4 tap "Recalculate": jank: 60 of 62 frames late on the UI thread, worst 85 ms
  5 tap "Apply coupon"
  6 tap "Add to cart"
ok watched 30 s · 6 touched steps · 2 findings · ghost.md
  ! step 2 tap "Sync notes": duplicate request: POST /api/sync sent 2 times 0 ms apart, answered 200, 200
  ! step 4 tap "Recalculate": jank: 60 of 62 frames late on the UI thread, worst 85 ms
not watched: requests of native code: only a page in Chrome or in a debug build's web view shows them
saved tour.steps (6 steps, lands on "Added 2")
```

It watches the same touches `teach` reads and saves them the same way (`--steps`, and `--app` to open the app first so the file replays from anywhere). Nothing is sent to the phone. It ends with Enter, Ctrl-C, `phonedriver ghost --stop` from another shell, or 10 minutes with no touch, and every one of these writes the files. While it watches, every call that would do something to that phone is refused, from any session; calls that only read it (`snapshot`, `screenshot`, `wait`, `assert`, `logs`) go through. `ghost --stop` ends only a ghost, `teach --stop` only a teaching. `--out` is the findings file (`ghost.md`). A file that cannot be written is refused before anything is watched, and the steps are saved even if the findings file fails at the end. `--json` answers `{path, steps, findings}` on stdout, with the lines of the watch on stderr.

Frame times are not judged on a step during which the keyboard opens or closes, or that taps a text field with no keyboard up: the keyboard's animation alone makes frames late. The summary names each such step under `not watched`, so a stall in the app on that one step goes unflagged (D813).

A form sent with the keyboard's Go, Search, Send or Done key is a step: `type … --into … --submit` with what was just typed, or `press enter`. The key is known on Gboard, which names it; after a touch on a keyboard that does not, the reply says under `not watched` that such a key is saved as no step.

A finding names the step it came from, and the step's number is its line in the `--steps` file:

- `duplicate request`: the same `POST`, `PUT`, `PATCH` or `DELETE` address twice within 2 s after one touch. Bodies are not seen.
- `jank`: at least 16 frames, and 25% of the step's frames, late on the app's UI thread (D648), on an emulator only. Frames drawn after one step's window closed and before the next touch are no step's; work still running at a touch counts for that touch's step, and the few frames drawn in the 0.1 s the counts take to start again are not counted (D808). A shorter hitch, or one long frozen frame, is not flagged, and a stall of one or two seconds can be missed: how many of its frames an emulator counts as late varies from boot to boot.
- `crash` and `not responding`: from the crash log and the system's own dialog.
- `error not shown`: a request answered 400 or more, or not at all, after which the screen shows no text it did not show before.
- `dead tap`: nothing listed changed, no pixel stayed changed once the screen rested, and no request was seen. `rage tap`: three such taps within 40 pt and 2 s.

Requests are seen only from a page in Chrome or in a debug build's web view, so a native app's own requests are never judged; the reply says so under `not watched`. A saved step that spends money or deletes is held on replay like any other ([The approval guard](#the-approval-guard)). On an emulator that encodes video in software, being connected makes a heavy frame run slower than it is without phonedriver (D646). The check for a dead tap compares brightness only. Once a password or code field has been on screen, findings leave out request paths and crash messages, since neither can be masked against text that was never read. Touches come from the device's touchscreen as for `teach` (`adb shell input` is not one), or from the live page's takeover while `ghost` runs. `ghost` is for Android: an iOS Simulator or iPhone gives no touches of its own and no frame times, and is refused (D653). Decisions D645 to D654.

#### Replaying runs in GitHub Actions

The repository is also a GitHub Action. It starts an Android emulator on a Linux runner or an iOS Simulator on a macOS runner, installs your app, replays each steps file, and fails the job at the first run that stops. Each run's reply goes in the job summary, and the reply, the screen and the app's logs of a run that stopped go in an artifact (on Linux also `adb devices -l` and the end of the adb server's log), with a video of every run when `record` is `true`:

```yaml
jobs:
  replay:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: ./gradlew assembleDebug
      - uses: hridaya423/phonedriver@v0.1.8
        with:
          app: app/build/outputs/apk/debug/app-debug.apk
          runs: e2e/*.steps
          record: true
```

Inputs: `runs` (paths or globs, one a line), `platform` (`android` or `ios`), `app`, `pr-visuals` and `base-app` (below; the last two are not in v0.1.8, which the example above names), `api-level` (default 35), `device` (a Simulator name; default the first iPhone), `record`, `vars`, `screens` (a folder with a subfolder of kept screens for each run, under the run's name; a run with no subfolder keeps its screens in the artifact under `screens/`), `version` (default `latest`), `binary` (a phonedriver already on the runner) and `artifact` (the artifact's name). Outputs: `passed` and `failed`. Write the steps files with `phonedriver save` after a session on your own machine. A step that typed a secret names an environment variable (`PHONEDRIVER_SECRET_1`); give it to the Action step with `env:`, for example `PHONEDRIVER_SECRET_1: ${{ secrets.APP_PASSWORD }}`, and the replay types it. `vars` fills `{{name}}` in the files, one `name=value` a line; `{{run}}` needs no input.

**Which runs.** Each line of `runs` is one path or glob, spaces and all; `**` crosses folders on every runner. The lines are taken in order and a line's matches by their paths, character by character, so capitals come first. A file listed or matched twice runs once, and a path with no wildcard that is no file still counts as a run, which stops.

**A run's name** is its steps file's name without `.steps`; its reply, screen, video and screens in the artifact are called that. Where two files share a name, in upper and lower case too, they are numbered (`pay-1`, `pay-2`, in the order of their paths), the characters an artifact refuses (`" * : < > ? |`) become `-`, and a name ending `.logs` or `.adb` has `-` for that dot. A kept screens folder is looked for under the run's name and then, where no other file has the file's name, under that. The runner needs `python3`, which GitHub's runners have (D708).

#### Before and after in the pull request: `pr-visuals`

With `pr-visuals: true` the Action also runs [`diff-builds`](#what-changed-between-two-builds-diff-builds) on the pull request's two builds, each steps file, and keeps one comment on the pull request: for every step that differs, the old and the new screen side by side with the status bar painted out and the changed regions boxed, and under them the difference lines (changed text, pixels, a slower step, a new accessibility finding). The next push updates the same comment. You build both: the head as `app`, the base as `base-app`.

```yaml
on:
  pull_request:
    types: [opened, synchronize, reopened, closed]
jobs:
  visuals:
    if: github.event.action != 'closed'
    runs-on: ubuntu-latest
    permissions:
      contents: write
      pull-requests: write
    steps:
      - uses: actions/checkout@v4
        with: { persist-credentials: false }
      - uses: actions/checkout@v4
        with: { ref: "${{ github.event.pull_request.base.sha }}", path: base, persist-credentials: false }
      - run: ./gradlew assembleDebug && (cd base && ./gradlew assembleDebug)
      - uses: hridaya423/phonedriver@v0.2.0
        with:
          app: app/build/outputs/apk/debug/app-debug.apk
          base-app: base/app/build/outputs/apk/debug/app-debug.apk
          runs: e2e/*.steps
          pr-visuals: true
  visuals-cleanup:
    if: github.event.action == 'closed'
    runs-on: ubuntu-latest
    permissions:
      contents: write
    steps:
      - uses: hridaya423/phonedriver@v0.2.0
        with: { pr-visuals: true }
```

Each steps file must start with `launch <app> --restart`, as `diff-builds` asks. On iOS use `platform: ios` on a macOS runner and two Simulator `.app` folders.

**Where the pictures are.** A comment cannot hold a local file, so each push makes one commit with only its pictures on the branch `phonedriver-pr-visuals/pr-<number>-<artifact>` of the same repository, moves that branch to it, and links the files by commit. Nothing is sent to any other host. Whoever can read the repository can see them, everyone on a public one, and a screenshot shows what the screen showed, a secret typed into a plain field included. `contents: write` is asked only for those branches: the step writes and deletes nothing outside `phonedriver-pr-visuals/`, but GitHub cannot narrow the permission itself to a branch name, so it covers the repository. Check the code out with `persist-credentials: false`, so that your build does not find the token in the checkout. On `pull_request: closed` the step deletes that pull request's picture branches and does nothing else (the `visuals-cleanup` job above).

**Forks and other events.** The token of a pull request from a fork cannot write, so nothing is posted or pushed: the difference lines go to the job summary, the pictures to the artifact under `visuals/`, and the job passes. The same on an event that is not `pull_request`. Do not use `pull_request_target` to get a token that can write: it would run the fork's build with it. Without the two permissions the step warns and passes. A difference never fails the job, and a steps file that could not be compared is said in the comment and warned of; a missing `app` or `base-app` fails the step. The replay of `app` still runs first. With `pr-visuals: true` on a pull request, a run that stops there, whatever stopped it, does not fail the job either: the comment opens with the steps file and the step it stopped at, the replay marks it with a warning, and the `failed` output still counts it. To block a merge on it, replay in a step without `pr-visuals`.

**The words.** Text from the app is only ever inside a code block, so it mentions nobody, links nothing and loads no picture. A typed secret is masked as in `diff-builds`, and the step masks the value of every `PHONEDRIVER_SECRET…` in its environment again. A comment that would pass GitHub's limit is cut at a whole steps file. Each steps file's pictures are in a folder under the run's name.

Run on GitHub on 2026-12-02 on one pull request in a private repository (Android, `ubuntu-latest`): the first push posted one comment with both pairs, which a signed-in browser drew inside it; the second push edited that comment; closing deleted the picture branch. Each of the two runs took about 19 minutes, 9 of them building phonedriver and 4 the two apps. The 150 ms hold-up planted in the new build was not reported there: on that step the old build itself held the UI thread 344 to 444 ms. iOS has run only against the Action's own script and a stand-in for GitHub's API; a public repository and a pull request from a fork have not been tried. Decisions D700 to D708.

### Fingerprint and Face ID on an emulator or Simulator

On an Android emulator, `phonedriver press fingerprint` touches the fingerprint sensor with the finger a test enrolls, and `phonedriver press wrong-fingerprint` with another. Enroll by opening fingerprint setup in Settings and pressing `fingerprint` until it says the fingerprint was added; after that the same key passes a fingerprint prompt or unlocks the emulator, and `wrong-fingerprint` fails it. When phonedriver is on another machine than the emulator (adb through `ADB_SERVER_SOCKET`), copy the file `.emulator_console_auth_token` from the home folder of whoever started the emulator into your home folder here: the emulator's console asks for it. A physical phone answers that its sensor takes its owner's finger. Decisions D63 and D68.

On an iOS Simulator the same two keys answer Face ID (or Touch ID): `press fingerprint` shows a face that matches, `press wrong-fingerprint` one that does not, and the system says `Face Not Recognised`. A Simulator with no face enrolled is enrolled by the first press, so when an app says Face ID is not set up, press `fingerprint` once and ask again. An iPhone answers that its Face ID takes its owner. Decision D69.

### A camera and a place for the device (emulator, Simulator)

`phonedriver camera show qr:phonedriver://login/ab12` makes the back camera of an Android emulator show that text as a QR code, `camera show shot.png` shows a PNG (fitted whole and upright in the left 540 px of a white 4:3 frame, the part every app's stream shows), `camera show --from emulator-5554 --device emulator-5558` shows a screenshot of another device's screen, and `camera clear` shows nothing. An app sees it the next time it opens the camera, so show the picture first and open the scanner after. It works on an emulator `phonedriver boot` started, since that is where the camera is given a picture file; an emulator started by Android Studio, or restarted since, answers that and names `phonedriver boot <avd name>`. A phone, the iOS Simulator and an iPhone have no camera phonedriver can feed and say what to use (a Simulator's photo picker, an emulator). On a machine with no display, `PHONEDRIVER_EMULATOR_ARGS="-no-window -no-audio"` is added to what `boot` starts. In a scene, `{"as":"bob","method":"camera","params":{"from":"alice"}}` shows Alice's screen to Bob's camera; `save --as` writes that step itself when `camera show --from` was used. Decisions D480 to D484.

`phonedriver location 37.7749,-122.4194` puts the device there (latitude first) and `location clear` lets it find its own place. `location walk route.gpx` or `location walk "37.77,-122.41;37.78,-122.40"` tells the device a place each second along the route in order, at `--speed` meters a second (default 5, at most 600 s a walk; the refusal says the speed that fits), and ends when the walk does. Interrupting it (Ctrl-C, or a client that goes away) stops it at the next place, where the device stays until `location clear` (D628). The reply is `ok location 10.01000,20.01000 · undo with `location clear``. On Android it is proven on emulators only (a phone was probed by hand, not through phonedriver); an app sees it with the location permission it already has, and the first place is read back from the device before the reply says it took. After `clear` an app may still show the last place until the device finds a new one. On a Simulator it is `simctl location` (10 of 10 places and a 5 place walk in order read by the testbed's map screen on an iOS 26.5 Simulator). An iPhone is refused. `location` is refused under an app scope. Decisions D485 to D487.

`phonedriver network offline|2g|3g|lte` puts an Android emulator on that network until `network clear` (`offline` is airplane mode, `2g`, `3g` and `lte` are the console's speed and delay; `lossy` is refused because the console cannot lose packets; a phone, the Simulator and an iPhone are refused). `network` alone prints the networks as before. An app on Android 17 needs `ACCESS_LOCAL_NETWORK` to reach the computer's own address. Decision D488.

`phonedriver posture folded|half|open` folds a foldable Android emulator (an AVD with the `pixel_fold` profile); the reply is `ok posture half · the hinge is at 90°; undo with `posture open``. Closing the fold locks the device, as on a real one. Any other device is refused. Decision D489.

`phonedriver listen start`, the action that makes a sound, then `listen stop` records what an Android emulator plays and prints `heard 2.0 s · peak -41.2 dBFS · loudest 440 Hz · sound 0.0–2.0 s`; `listen 5` records five seconds from now (3 by default, at most 30); `--out heard.wav` keeps the recording and `--json` adds the loudness of every tenth of a second. Only a sound that begins after the recorder opens is heard. No speech is read. The microphone cannot be fed (`say` is not built). Decision D490.

### Turning the screen

`phonedriver press landscape` turns the screen on its side and `phonedriver press portrait` turns it upright; the reply is the screen as it is afterwards.

```console
$ phonedriver press landscape
ok pressed landscape · new screen
device sim:E02FE8A6-5F1E-405E-A263-2E828218BE5F · iPhone 17 · iOS 26.5 · 874x402pt · landscape
```

An app that supports one orientation only stays as it is, and so does an iPhone's home screen. On Android both keys turn auto-rotate off (`accelerometer_rotation`), because Android ignores a set rotation while it is on; turn it on again in the quick settings or with `setting`. A lane keeps the shape it was made with. Decision D78.

On an iPhone driven with nothing installed the same two keys work through the device's own service. With rotation lock on they are refused. That service cannot be asked how the device lies without turning it, so `press portrait` on a device that is already upright turns it a quarter and back, which can show for a moment. Decision D760.

### Recording the screen

On Android and on the iOS Simulator, `phonedriver record start` begins a video of the screen and `phonedriver record stop` finishes it and prints the file:

```
$ phonedriver record start -o run.mp4
recording the screen to /Users/me/run.mp4; `phonedriver record stop` ends it
$ phonedriver launch settings
$ phonedriver scroll down
$ phonedriver record stop
/Users/me/run.mp4
15.2 s, 1080x2424, 150 frames, 3.6 MB
steps: 2 with their times in /Users/me/run.mp4.steps.jsonl
```

The video is the H.264 stream the phone already sends, in an MP4 file, with no sound. It starts at the first full picture (a keyframe) the phone sends after `record start`, which phonedriver asks the phone's encoder for, so the file holds nothing that was on screen before the start. A screen that changed in the last second sends it within about 100 ms. A still screen needs none: the phone sends a full picture each time the screen stops changing, so a recording started on a still screen opens with that screen, and one that never changes shows it for its whole length. Only when an encoder ignores the request and pictures keep coming for a second does the file start from the last keyframe before the start, as releases before 0.1.7 always did, and then it can hold a few seconds of what was on screen before. The steps file has one line for each action that succeeded during the recording, such as `{"summary":"scrolled down","t_ms":11119}`: the summary line of the action's reply and when it began, in milliseconds on the video's clock. Text typed with `--secret` is not in it. Without `-o` the file goes under `~/.phonedriver/tmp`, where a starting daemon deletes files older than a day. In MCP, `screenshot` takes `record: "start"` and `record: "stop"`. `release` while the session's recording runs ends it: the file is kept, the reply to `release` names it, and a later `record stop` answers with its details once (D524; before, `record stop` said `the recording ended when the connection to the device did` and the video held two frames).

A turned screen ends the recording, and `record stop` says so. Stop a recording before you stop the daemon: a daemon that is killed leaves a file players cannot open. The Simulator records itself (`xcrun simctl io recordVideo`): it writes a frame only when the screen changes, so the video of a still screen has one frame, and a turned screen does not end it. An iPhone answers that recording it is not built. Decisions D59 and D66.

### A clean status bar for a recording (experimental)

Before a recording, `phonedriver demo on` sets the status bar to 9:41, a full battery that is not charging and full signal, with no notification icons. `phonedriver demo off` puts back what it changed:

```
$ phonedriver demo on
demo on: 9:41, battery full, full signal, no notification icons. `phonedriver demo off` puts it back
$ phonedriver record start -o run.mp4
…
$ phonedriver record stop
$ phonedriver demo off
demo off: status bar overrides removed
```

`demo` alone says whether the bar is dressed. `demo on` twice changes nothing the second time. There are no touch marks in this version: phonedriver's own taps and drags draw none in a recording, on Android or on the Simulator.

Before it changes anything, `on` writes down each value as it was, in `~/.phonedriver/demo-before/`, and `off` puts each back, deleting one that was absent. The record outlives the daemon: after a daemon stops or is killed, the next `demo` and `doctor --device <id>` say `demo dressing is still on from <when>`, and `demo off` puts it back. Nothing else changes: notifications stay, and do-not-disturb is left alone.

On the Simulator it runs `xcrun simctl status_bar`, and `off` clears its overrides. If the bar already had overrides that phonedriver did not make, `on` refuses and names them. The Simulator's status bar has no notification icons.

On Android it turns on the system UI's demo mode (global `sysui_demo_allowed`, the `com.android.systemui.demo` broadcasts) and hides the notification icons with the status bar's own flag (`cmd statusbar send-disable-flag notification-icons`); the notification shade still lists every notification. `off` ends demo mode, puts the setting back and clears the flag (`demo off: global/sysui_demo_allowed back to 0, statusbar/notification-icons back to shown`). If the system UI says the bar is in demo mode already (its `DemoModeController` dump says `isInDemoMode=true`), or the notification icons are hidden already, `on` refuses. If `off` finds a value still not as it was, it says which and keeps the record, so `demo off` again tries once more. The flag outlives the daemon, as the setting does, until `demo off`. On the API 37 emulator the mobile signal is drawn as `3G` with full bars on some screens and not at all on others. `on` and `off` change settings and send broadcasts only. Before it ends demo mode, `off` hands the system UI the phone's real battery level and charger, since the system UI keeps the demo's last battery on the bar after demo mode ends; with a charger in, the system UI then shows its charging chip over the battery for up to about 3.5 s, and `off` answers once it is gone, about 4 s in all. `on` answers once the system UI says it is in demo mode and 1.2 s after that, once the notification icons have faded; `off` answers once the system UI says demo mode has ended and every value it wrote down reads as it was, and 3.6 s after that, for the chip. Neither reads the drawing itself. On an Android 17 (API 37) emulator with 6 GB, `off` answered over the real clock and battery with no chip in 9 of 9 rounds, five of them the first after a boot, at guest loads between 12.6 and 44.0 in all but one, and `dumpsys battery` read the same before `on` and after `off` in 9 of 9; with airplane mode on it was proven in 5 rounds on a 4 GB guest before the last change to `on`, and not re-run since. On a heavily loaded device `on` can answer while the notification icons are still leaving the bar (seen once in 9, at guest load 28: the screenshot taken as `on` answered still had both icons, the one 2 s later did not): on a slow device, take the screenshot a second or two after `on`, or look at it. After `off` the mobile signal can keep a `3G` label it did not show before, until the phone restarts. These were seen on the API 37 emulator; a phone's system UI is its maker's, and the one checked is the Honor X8's. On the Simulator the bar after `off` is the bar before, pixel for pixel. On the Honor X8 (Android 13, MagicOS) `on` dressed the battery (100 %), the signal and the icons, and `off` put every value back (3 rounds and a fourth, screenshots looked at before, on and after); its status bar has no demo clock, so the time stays real, and `on` says so in its line (`this status bar keeps its own clock, so the time stays real`) when SystemUI's `DemoModeController` dump lists no receiver for `clock`. After `off` the status bar service keeps one empty record (flags 0) until the system restarts; `sysui_demo_allowed` and `mDisabled1` read as before. A maker's system UI may have no demo mode at all, and then `on` changes nothing you can see.

An iPhone is refused, since iOS has no way to set its status bar. `demo on` is refused in a session scoped with `--app`, as `record` is; `demo off` is not. `demo` has no MCP tool. Experimental: the words and the values may change. Decisions D315 to D317.

### Pin the environment a run depends on

A run that shows the date, the language or the theme looks different on another machine or another day. `phonedriver env set` pins what it depends on, on an Android emulator or the iOS Simulator, and writes down what each value was:

```
$ phonedriver env set locale=de-DE tz=Europe/Berlin clock=24 font=1.3 theme=dark animations=off demo=on     # an Android emulator
ok pinned animations=off (was on), clock=24 (was default), font=1.3 (was 1.0), locale=de-DE (was en-US), theme=dark (was light), tz=Europe/Berlin (was Europe/London), demo=on · `phonedriver env restore` puts it back
$ phonedriver env
env pinned since 2026-12-01 22:53: animations=off (was on), clock=24 ... · `phonedriver env restore` puts it back
$ phonedriver env restore
ok put back animations=on, clock=default, font=1.0, locale=en-US, theme=light, tz=Europe/London, demo=off
```

The keys: `locale` (`de-DE`, `zh-Hans-CN`), `tz` (`Europe/Berlin`), `clock` (`12` or `24`), `font` (a scale, 1 is the default), `theme` (`light` or `dark`), `animations` (`on` or `off`) and `demo` (`on` or `off`, the status bar of `demo`). `env` alone says what is pinned, or what the device holds now. The Simulator pins `locale`, `clock`, `font`, `theme` and `demo`: `tz` (it follows the Mac) and `animations` (iOS has none) are refused with that reason, and an app that is running keeps the language it started with. A font scale becomes the nearest of iOS's 12 text sizes, so `font=1.3` is the size `extra-extra-extra-large` (scale 1.35) and the pin reports `1.3`, what was asked, when the Simulator holds the nearest size (D532). A locale the Simulator's iOS has no data for is refused by name before anything is written (``locale=de-YY: this Simulator's iOS has no region `YY` ``, D563); an Android emulator is not asked. A physical phone refuses every key. `env set` under an app scope is refused.

`env set ... --save run.env` also writes the pairs to a file, one `key=value` a line, and `env set --from run.env` reads one. `phonedriver replay run.steps` pins the `run.env` beside the steps (same name) before the first step and puts it back after the last, also when a step fails; its reply starts `env ... pinned for this run, from run.env` and ends `env put back ...`. `--env other.env` pins another file and `--no-env` pins nothing. A replay refuses to start when the device is pinned already (by `env set`, or by another run): `env restore` first, or `--no-env`. MCP `replay` does the same.

What was pinned is a file, `env-before/<device>.json` under the phonedriver home. If the daemon is killed during a replay, the replay starts another and puts the device back through it. A replay stopped with Ctrl-C or killed, its daemon alive, has its pin put back by the daemon as soon as the call in flight ends (D533). If the replay and the daemon are both killed, the next phonedriver call that reaches the device from a new daemon puts it back; until then the device stays pinned. A pin that `env set` made stays until `env restore`. Decisions D465 to D467. Not proven on a physical phone or an iPhone: they refuse.

### One run under every setting: `matrix` and `i18n`

```
$ phonedriver matrix checkout.steps --locale en-US,de-DE,ja-JP --theme light,dark --font 1,1.3 --text
matrix checkout.steps · 3 locale x 2 theme x 2 font = 12 runs · 12 passed, 0 failed · 1 clipped, 1 untranslated
clipped at step 1: "Zahlungsinformationen speichern" shows "Zahlungsinfo..." · 4 of the runs: de-DE light 1; de-DE light 1.3; de-DE dark 1...
untranslated at step 1: "Sign out" is as in en-US · 4 of the runs: de-DE light 1; ...
```

Each run pins its values with `env` (`.env` beside the steps supplies the rest), replays, and puts them back. The lists are `--locale`, `--theme`, `--font`, `--tz` and `--clock`. A run that fails prints `failed <run>: <why>` and keeps a screenshot of the screen it stopped on in `--out` (default `matrix-<name>/`). The command exits 1 when any run failed, with the report on stdout; a steps file that cannot be read and a `matrix` with no list are refused before any run (D534). One device runs its runs one after another; `--on a,b,c` spreads them over those devices at once (forks, several emulators, or a phone and a tablet for two sizes). `i18n checkout.steps --locales en-US,de-DE,ja-JP` is `matrix --locale` with `--text`: the first locale is the one the others are compared with.

`--text` reads the screen after each step. **Cut text:** a label the tree holds whole that the pixels show ending in an ellipsis, or short by a quarter (read with the platform's OCR: Vision on macOS, Windows OCR on Windows, so a language the OCR has no pack for is not checked); a label under 8 characters is left alone. **Untranslated text:** a string a language of another family shows exactly as the first locale does. A name is not reported: every word starts with a capital letter or a digit (`Acme Pay`, `Wi-Fi`), and so is a string of under 4 letters, a link, an address, and what `--keep "Sign out,Beta"` lists; a one-word string that starts with a capital counts as a name. Decisions D468 to D470. Proven on an Android emulator and the iOS Simulator (a German label cut and an English string left in, both found on the iOS testbed); the iPhone's slow-network and thermal conditions are not used.

### Pictures for the App Store and Play Store: `store-shots`

```
$ phonedriver shot home                  # in a session: mark the moment; `save` keeps it as a step
$ phonedriver store-shots checkout.steps --sizes android-phone,android-tablet-10 --locales en-US,de-DE
store-shots checkout.steps · 8 pictures in store-shots-checkout/ · 8 at the store size · manifest.json
```

Each size and language replays the run with the screen size (Android emulators: `size=` of `env`), the language and the dressed status bar (`demo on`) pinned, and puts them back. The pictures are `<out>/<size>/<locale>/<name>.png` and `manifest.json` lists each with its pixel size read from the file, the size the store takes, and whether they are equal. Sizes, read from Apple's and Google's pages on 2026-12-02: `iphone-6.9` 1320x2868, `iphone-6.7` 1290x2796, `iphone-6.5` 1284x2778, `iphone-6.3` 1206x2622, `ipad-13` 2064x2752, `android-phone` 1080x1920, `android-tablet-7` 1080x1920, `android-tablet-10` 1440x2560 (D472). A Simulator or a phone is the size of its model, so for an iPhone or iPad `--sizes` names the size the device is, and the manifest says when it is not; on the iPhone 17 Simulator `--sizes iphone-6.3` gave 1206x2622 files that matched, and `iphone-6.9` gave the same files marked `exact: false` (D532). A plain `replay` passes a `shot` step by. `store-shots` exits 1 when a run failed, and refuses a run with no `shot` step and a bad locale before any picture (D534). Decision D471.

### What changed between two builds: `diff-builds`

```
$ phonedriver --device sim:<udid> diff-builds release.steps --old old/Testbed.app --new new/Testbed.app
diff-builds release.steps: 5 differences · old 1.0 (1), new 1.0 (1) · 3 runs of each, in turns
step 2 open putb://tab/release: button "Pay" now reads "Pay now"
step 2 open putb://tab/release: 2 regions of the screen differ (1.1% of it)
step 2 open putb://tab/release: new finding: text "Prices include tax": contrast under 3:1
step 3 tap "Load total": 2 regions of the screen differ (1.1% of it)
step 3 tap "Load total": last drew 58 → 221 ms after the action (median of 3)
report: diff-builds-2026-12-02-0926/report.html
```

The steps file must start with `launch <app> --restart`. Each of `--runs` (3) rounds plays it on the old build and then the new on one Android emulator or iOS Simulator, removing the app and installing the build before every run, so its data goes too. A difference counts only when every round shows it. A run whose screenshot shows another screen than the rest of its build's is left out of the pixels, and a `note:` line names it (D661). After each step it compares what the screen says, its pixels (not the status bar, nor spots that move between two runs of one build; a faint wobble there does not hide a strong change), the audit's findings with text contrast under 3:1, and how long the step took; at the end the app's memory (20 MB and 10% more counts). It exits 1 when something differs, with the report on stdout, and 0 when nothing does; `report.html` shows the two screens of each step side by side and `report.json` holds every run's times and memory. `summary.md` is the same as Markdown for a pull request, with `step-<n>.png` for each step that differs: both screens, the status bar painted out and the changed regions boxed (D700). `--out` names the folder and `--var` fills blanks as in `replay`. A physical phone or tablet is refused, as are two builds of different apps. A time needs two runs, and is reported when the new build is 100 ms and more than the runs' own scatter behind. On the iOS Simulator the time is when the screen last drew after the action, or when it settled. On an Android emulator the animations are off for the runs (and put back), and the time is how long the app's UI thread was held up before it could begin a due frame, from the device's own frame list: `step 3 tap "Load total": the UI thread was held up 11 → 144 ms (median of 3)`. A hold-up is seen only when a frame comes due during it, so where the old build never held the thread 100 ms, one run of the new build that read none is set aside. A slowdown there that holds up no frame on the UI thread (a slower server, work on another thread) is not counted; where the screen was seen to draw later all the same, a `note:` line says so (D662). The pictures show what the screens showed; the words are masked of secrets. Decisions D607 to D614, D661 and D662.

### Test personas: `replay --persona`

```
$ phonedriver replay register.steps --persona edge-unicode,rtl-arabic,long-names,leap-day,invalid-email
replay register.steps · 5 personas = 5 runs · 5 passed, 0 failed
ok edge-unicode
ok rtl-arabic
ok long-names
ok leap-day
ok invalid-email
```

A persona is a fixed set of values, kept in phonedriver: no model and no network. Write blanks in a saved run (`set "Full name={{name}}" "Email={{email}}"`, or edit the file) and one `--persona` runs the whole file once for each, with the personas' values in those blanks. Every persona gives `{{name}}`, `{{first}}`, `{{last}}`, `{{email}}`, `{{phone}}`, `{{username}}`, `{{birthday}}`, `{{address}}`, `{{city}}`, `{{company}}` and `{{bio}}`. The personas: `edge-unicode` (accents, CJK, an apostrophe and a plus in the address, an emoji sequence), `rtl-arabic`, `long-names` (values past the lengths forms plan for), `leap-day` (a birthday on 29 February) and `invalid-email`. A `--var` beats a persona's value. Before any step runs it refuses an unknown persona, a blank a persona does not give (`persona leap-day does not give {{promo}}`), and a blank in a step that types a secret that only a persona would fill: no persona holds a secret. A run that fails keeps its first line of why and a screenshot in `personas-<file>/`, and the command exits non-zero, as in `matrix`; runs that all pass leave no folder. A persona run passes when every step of the file ran: end the file with a `check` or `wait` to make the app's answer part of it. It takes `--var` and no other `replay` option; the `.env` beside the file is pinned as in `matrix`. Decisions D536 and D537.

### Where taps went: `heatmap`

```
$ phonedriver heatmap -o map.png
heatmap map.png · 13 taps on 1 screen in 6 runs · 0 dead, 1 rage-tap
rage-tap "Dead" at 206,142 · 8 taps in 6 runs, none changed anything
blue: taps that did something · orange: dead zone · red: rage-tap
```

`heatmap` draws every tap of recorded runs on the screens it landed on. It reads the daemon's traces (`$PHONEDRIVER_HOME/traces`: name files, folders or trace ids, or nothing for all of them), which hold where each tap landed and whether anything changed after it. Start the daemon with `PHONEDRIVER_TRACE_SCREENS=1` and take a `screenshot` before the taps (or in the run) to have the screen under them; without one the spots are on a grey sheet. A cut-out (`--within`, `--unlabeled`, `--unexplained`) and a `store-shots` picture are not drawn under taps, which are measured on the whole screen in points (D666). A spot is the taps within 40 points of each other. A **dead zone** is a spot every tap of which changed nothing; a **rage-tap** is a spot with three or more taps of one run on one device that changed nothing within two seconds (`tap --count 3` counts three). Each device's taps lie over its own screenshots (D667). A tap is drawn over the newest screenshot before it only while that still showed the screen it landed on: once a call reaches another screen, scrolls (a tap's search for its text included) or fails after it touched, later taps wait on the grey sheet for the next screenshot, so take one on each screen you tap (D691). A screen that changes with no call of phonedriver's, such as a late page load or a rotation, is not seen. The taps of a `batch` are drawn as single ones are; the drags a `tap` makes to find its text are not (D668). Screens whose pictures look alike and have one size are one panel, and the four busiest are drawn side by side. It records nothing and sends nothing. Counted on an Android emulator and the iOS Simulator with the testbeds' dead buttons. A trace from before this release says whether something changed only in its reply's words. Decisions D540 and D541.

### Recipes: `recipe`

```console
$ phonedriver recipe list
android-chrome-url --var url=… · Android · Chrome opens an address ({{url}}) · proven: Android API 37 emulator, 2026-12-02, with Chrome past its first-run screen
android-contacts-new · Android · Contacts, a new contact's form (nothing saved) · proven: Android API 37 emulator, 2026-12-02, with Google Contacts opened once before (its first run asks about notifications)
android-settings-display · Android · Settings, Display · proven: Android API 37 emulator, 2026-12-02
android-settings-internet · Android · Settings, Network & internet, Internet · proven: Android API 37 emulator, 2026-12-02
ios-contacts-new · iOS · Contacts, a new contact's form (nothing saved) · proven: iOS 26.5 Simulator (iPhone 17), 2026-12-02
ios-safari-url --var url=… · iOS · Safari opens an address ({{url}}) · proven: iOS 26.5 Simulator (iPhone 17), 2026-12-02
ios-settings-about · iOS · Settings, General, About · proven: iOS 26.5 Simulator (iPhone 17), 2026-12-02
ios-settings-display · iOS · Settings, Accessibility, Display & Text Size · proven: iOS 26.5 Simulator (iPhone 17), 2026-12-02
open-url --var url=… · Android and iOS · Open an address in the app that takes it ({{url}}) · proven: Android API 37 emulator (Chrome past its first-run screen) and iOS 26.5 Simulator, 2026-12-02
run one with `phonedriver recipe run <name>`
$ phonedriver recipe run android-settings-display
replayed 3 steps in 17.7 s
1. restarted Settings
2. tapped @e10 "Display & touch"
3. "Brightness level" appeared after 1 tree read
screen now:
…
```

A recipe is a saved run for a common system flow, built into phonedriver (`recipes/` in the repository): plain steps under `#` lines that give its title, its platform and the systems it was proven on. `recipe run <name>` replays it in one call on the device you give, with `--var` for its blanks, and refuses before anything is sent a recipe for the other platform. `recipe pull <git address>` clones a set from the address you give, and from nowhere else, into `~/.phonedriver/recipes/<name>` (`--as NAME`), where its recipes are `<name>/<file>`. Because a recipe may come from a stranger, one may only `act`, `wait`, `check` and `shot`: no `shell`, `files`, `app` or `setting` step, no secret, no device of its own, no standing orders, no `launch` that grants a permission and no `shot` name with a path in it, and a pulled set holds only `.steps`, `.md`, `.txt` and a licence. Anything else is refused and nothing is kept. Read a pulled recipe before you run it: it drives your device, and a tap can buy or delete. `recipe` needs `git` for `pull`; nothing is fetched otherwise. Decisions D590 and D591.

### Shaking a run: `replay --chaos`

```
$ phonedriver replay checkout.steps --chaos 7:50
...
chaos seed 7 (50%): rotate before step 2, notification before step 3
```

Between steps, a seeded choice of: the screen rotated for three seconds, the app sent to the background and back, a low-memory signal, a notification, three seconds without Wi-Fi and mobile data (not injected on a device in airplane mode, such as one a scene put on `network offline`: it has nothing to cut, D492). The same seed injects the same ones in the same gaps (`SEED:PERCENT`, 30 percent without one). When a step fails, its message is followed by that line: the interruptions that came before it. Nothing is injected before a step that spends money, deletes or changes an account, and the settings an interruption changes are put back by the device itself, also if phonedriver is killed. Android emulators only: a phone and the iOS Simulator refuse. Decision D474.

### The clipboard

`phonedriver clipboard` prints the device's clipboard and `phonedriver clipboard set <text>` replaces it; the MCP tool `clipboard` takes `set`, and with no argument reads. The text of `set` is an argument, so it is not a secret: type a password with `type --secret` instead. Android and the iOS Simulator have it, and a physical iPhone with nothing installed; a physical iPhone driven through the runner refuses. Under an app scope `clipboard get` is refused, since the clipboard may hold what was copied in another app, and lanes of one phone share one clipboard.

### Files to and from the device

```
export PHONEDRIVER_FILES=~/phone-files                 # the one folder files may leave and enter
phonedriver files push cat.jpg                         # to /sdcard/Pictures; the gallery shows it
phonedriver files push report.pdf                      # anything but a picture or a video goes to /sdcard/Download
phonedriver files push cat.jpg --to downloads
phonedriver files pull Download/invoice.pdf            # into the folder, under its own name
phonedriver files pull DCIM/Camera/IMG_0001.jpg
phonedriver files list                                 # the 10 newest files of Download, Pictures and DCIM each
phonedriver files list DCIM/Camera                     # the 50 newest of one folder
```

Each transfer copies one file and prints a receipt: `ok copied cat.jpg to /sdcard/Pictures/cat.jpg, where the gallery shows it · 48213 bytes · sha256 ac40…`. A listing prints a line a file, newest first, `Download/invoice.pdf · 48213 bytes · 3m ago`, then how many files it left out for a name that cannot be pulled (a quote, `$`, a control character, over 200 bytes) and how many older ones. The contents are never in a reply, a trace or a saved step.

Android. An iOS Simulator lists and pulls its photo library (`files list`, `files pull DCIM/100APPLE/IMG_0005.JPG`) and takes no push; a physical iPhone answers `unsupported`.

- **The folder.** A push reads only inside `PHONEDRIVER_FILES`: a name with `..`, an absolute path, or a link that leads out of the folder is refused. A pull writes only there, never over a file or a link that is already there. The folder is on the machine that runs the daemon.
- **The device.** A push writes to `Pictures` or `Download` and tells Android's media index, so a picture is in the gallery at once. A pull reads under `Download`, `Pictures` or `DCIM` and nowhere else: not `Android/data`, not `/data`. A file already on the device is not replaced.
- **Size.** 64 MiB a file. The daemon holds the file in memory to hash it, and the device takes no other call until the copy ends.
- **A physical phone.** Every transfer waits for the person's approval, which shows the file, its size and its SHA-256. Over MCP the client asks them; an approval "for this session" still covers that one file. On the command line the call exits 5 until it is run with `--autonomous`.
- **Listing.** A listing reads the same three folders a pull does, skips hidden files and folders, and needs `PHONEDRIVER_FILES` set like a transfer: the folder is the one switch for files. On a physical phone it waits for approval too, because the names of a person's photos and downloads are theirs; "for this session" covers the later listings and no transfer.
- **Under an app scope** files are refused: the shared folders hold other apps' files.

Over MCP it is the `files` tool: `push`, `pull`, or no argument to list (`list` with a folder for more of one). Decisions D119, D129.

### From one device to another: `beam`

```
phonedriver beam --from sim:4F1C… --to emulator-5554                # the page Safari or Chrome shows there opens here
phonedriver beam --from emulator-5554 --to sim:4F1C… clipboard      # the clipboard's text
phonedriver beam --from sim:4F1C… --to emulator-5554 screenshot     # a picture of that screen, into Pictures
```

```
ok beamed url https://example.com/?beam=1 · sim:4F1C… (Safari) → android:emulator-5554
ok beamed the clipboard (24 characters) · android:emulator-5554 → sim:4F1C…
ok beamed a screenshot 402x874 (58 KB) · sim:4F1C… → android:emulator-5554:/sdcard/Pictures/beam-1796241887589.png
```

`--from` and `--to` take a device's id or name. Without a kind it beams `url` and nothing else: when there is no address to take, the call fails and says that `clipboard` and `screenshot` exist.

| Kind | From | To |
|---|---|---|
| `url` | Android: the page in front in Chrome, or in a debug build's web view (as `page` reads). iOS Simulator or iPhone: the page in front in Safari | Any Android device, iOS Simulator or iPhone with its runner; the app that handles the link opens it, as with `open` |
| `clipboard` | Android, the iOS Simulator and an iPhone on iOS 27; text only | The same |
| `screenshot` | Android, the iOS Simulator and an iPhone | An Android emulator: `Pictures`, with the media index told |

- **Safari's address.** Its bar holds the host alone, so `beam` taps the bar, reads the whole address from the field and opens it on the other device, closing the field while that device takes the link. The taps are a read: `save` keeps no step of them on `--from`, and keeps the `open` on `--to`. A bar Safari shrank while scrolling takes one tap more, and a tap Safari drops, as one right after the last beam closed the field, is sent again after a second. If the field cannot be closed, the reply adds a `hint:` that says so.
- **A long address on iOS.** iOS hands over only the first 512 characters (UTF-16 units) of a field's text and says nothing of the rest, so an address in Safari of 512 or more is refused: none of it is shown or opened, and the field is closed. Copied in Safari (hold the address bar, `Copy`), it goes whole as `beam … clipboard`. An address read from Android has no such limit.
- **What has no link.** No app tells which deep link its current screen has, so only the two browsers' pages are read. An app other than Safari on iOS, an iPhone driven with nothing installed (`PHONEDRIVER_IOS_TIER=coredevice`), an Android app with no readable web page, an address that is not `http` or `https`, and a Safari field holding search words are refused. A page that does not answer in time is refused with the same hint to the other kinds.
- **The reply.** `beam url` replies once the other device took the link and Safari's field is closed. It does not wait for the page to finish loading; `snapshot --device <to>` reads it.
- **Time.** From a Simulator's Safari (iOS 26.5) to Chrome on an emulator, `https://example.com`: median 1.23 s, worst 1.74 s over 20 beams, both machines on one network. From Chrome to the Simulator: median 1.53 s, worst 1.73 s over 10. From an iPhone's Safari (13 Pro Max, iOS 27.0.1, on a cable) to Chrome on an emulator: median 2.48 s, worst 2.61 s, best 2.28 s over 10. Reading the address took about 1 s there and closing the field about 1 s, with the emulator's open of about 0.5 s between them. The field is now closed while the other device opens, which by those timings puts a beam from the phone near 1.96 s; that figure is an estimate and was not run. A Wikipedia article scrolled until Safari shrank its bar took 3.0 to 3.6 s on the phone, before that change.
- **Clipboard.** The text is never printed; the reply gives its length. An empty clipboard, or one holding no text, is refused. phonedriver reads an Android clipboard as the shell user, which Android's rule against reading it in the background did not stop on an API 37 emulator. A Simulator's clipboard goes through `simctl pbcopy` and `pbpaste`. An iPhone's goes through its pasteboard service on a CoreDevice tunnel, which is also what `phonedriver clipboard` now uses there: a write stays on the phone (no Universal Clipboard), and what iOS will not hand out (a password, an item from another device, content marked transient) is refused. Over Wi-Fi from a Mac there is no clipboard.
- **Screenshot.** The picture goes through `files push` from a temporary folder under the phonedriver home that is removed afterwards. A Simulator takes no screenshot: `xcrun simctl addmedia` fails there on iOS 26.5 and 27.0 (`PHPhotosErrorDomain 3301`). An Android phone takes none either, since a file put on a person's phone needs their approval: use `screenshot` and `files push`. An iPhone takes none: phonedriver has no way into its photos or Files.
- **Secrets.** What holds text given with `--secret` is not beamed: an address or a clipboard that holds it, or a screen whose element list shows it. Text drawn only as pixels (a canvas, a picture) is not seen by that check.
- **Not built.** A farm host's device (`host/id`). `beam` is a command only: there is no MCP tool.
- **An iPhone's default browser** takes the link beamed to it, as with `open`; it need not be Safari, and `beam url` reads Safari only. While Safari's field is open it shows its start page; `beam` takes the field's text and nothing else.
- Proven between iOS 26.5 and 27.0 Simulators and an API 37 Android emulator, and from the iPhone above: the address, the clipboard both ways and a screenshot of it, each to an emulator. To a physical iPhone: opens in its default browser through the same `open` route; not run on a phone. No iPad was tried, nor a physical Android phone. Decisions D711 to D718, D773, D789, D801, D815 and D816.

### Watch the phones in a browser

`phonedriver live` prints `live at http://127.0.0.1:47113/#k=3f9c…   (this machine only; Ctrl-C to stop)`. Open that address in a browser on the same machine. The page lists each connected phone with its screen, live, and what the agent does to it as it happens: each call with the line the agent got back, and the time it took. A phone no agent holds is not opened until you press `Show screen`; an agent's next call takes it over from the page at once. It listens on 127.0.0.1 only, checks `Host`, `Origin` and the key in the address on every request, and fetches nothing from any other address (D168). `--port` picks the port; otherwise the system does. When an agent taps something that spends money or cannot be undone and its client does not offer MCP's approval prompt (elicitation), the page shows the question with `Allow` and `Decline`; your answer goes to the waiting tap, and the agent never sees the question (D170). A client that dismisses the prompt in under a second, as Claude Code does with `-p`, showed it to nobody, so the page asks then too (D211). `Take over` (or `T` with the phone in focus) gives you the phone: click to tap and type to type, both run on the Android emulator, and hold to long-press and drag to swipe, tested against a fake device; `Esc` or `Hand back` gives it back. `Stop the agent` stops it on that phone until you press `Resume the agent` or run `phonedriver resume`, as Volume Down twice on the phone does (D240). While you have it, the agent's calls on that phone wait and say so; its first call that acts after you hand back does nothing and gets the screen as you left it (`handed_back`). Closing the page hands back too (D172). While the agent waits for you with `wait human`, the page says the phone needs you, in the agent's words (D211). What you leave in a password, one-time-code or card-code field is a secret from then on: the agent's replies show it masked (D209). Beside the phone the page says in one line what the agent is doing and for how long (`Working 2.6 s`, `Idle for 34 s`, `The phone needs you`), with the daemon's own progress line under it; the run lists each call with its outcome (`new screen`, `no change`), the pauses between calls, and what the agent did after a failure; pointing at a line shows where its touch landed. `Inspect` (or `I`) boxes every element the agent last read, shows its `snapshot` line beside it, and a click copies the command that taps it. With several phones the page shows them all as large tiles, the one that needs you first (D198). From another machine, forward the same port with `ssh -L`.

### What just happened, as one file

`why` writes the last minutes of the session as a page, a text block and a steps file; `phonedriver replay <file>` runs the same steps again. It was checked on the API 37 emulator and on one phone, an Honor X8: the steps file of a run with two planted bugs replayed both, 5 of 5 (D275). On an iOS Simulator it keeps the calls and screens and no video. On the test iPhone (13 Pro Max, iOS 27.0.1) it wrote the page, the text and the steps file in 0.14 s for 228 calls, and said `no video`: no step has a picture there. The steps file was not replayed on an iPhone.

`phonedriver why` writes the device's last 30 seconds as one HTML file in the current folder and prints `ok wrote why-2026-11-29-1412.html and why-2026-11-29-1412.steps (11 s, 12 calls, 1 crash) · 5.3 MB`. The daemon keeps them in memory all the time it holds a device, so run it right after what went wrong; nothing is on disk before. `-o <file>` names the file. The file opens from disk with no server and fetches nothing (it was opened in Chrome; other browsers were not tried): the screen's video, each call on a timeline beside it, and for the call under the playhead the elements it saw drawn over the screen, the one it touched, its reply, and how much each frame changed until it replied. A crash, or an app that stopped responding, is the banner at the top. `Copy bug report` copies the device, the app and its build, the numbered steps in the CLI's words with what each replied, and the last screen's lines; `phonedriver why --text` prints the same block and writes no page, and says on stderr where it wrote the steps file.

Beside the page `why` writes the run as a steps file, `why-2026-11-29-1412.steps`, through the same code as `save`, and the text block and the page end with the line that runs it: `To see it again: phonedriver replay why-2026-11-29-1412.steps`. The file holds the steps from the last `launch --restart` of the app in front, or every step kept when there is none, which the block says. A typed secret is not in it: the block names the variables to set, as `save` does, and names the steps a replay cannot do alone (a tap by position, a step only a person can do). The agent's own `save` still gets every step (D275). A report is made to be handed on, so the page, the text block and the steps file name the device by its model and OS, never its serial or UDID, and the steps file by its name, to replay from the folder that holds it; your home folder and phonedriver's are written `~` and `<phonedriver home>` where a reply quoted them (D292).

The file is owner-only (0600) on macOS and Linux. Text typed with `--secret` is in none of it. The video shows what the screen showed: a password field the system masks stays masked, but a screen that showed a secret in clear shows it in the video too. The steps reach back 10 minutes (at most 1,000 calls), the video 30 s: a step older than the video shows its words and says there is no picture of it. When calls on the device came before the first step in the file, the text's head says how many and since when (`Not shown: the 12 calls on this device before step 1, from 14:10:00 UTC; step 1 is not where it began.`). Times in the steps are UTC and say so; the page shows them in your time zone and names it. Each step's picture is the screen that step left: a frame is placed by when the phone showed it, read from the phone's own clock, not by when it reached the computer, which on an emulator's software encoder under load was up to 10 s later. Clicking a step plays it and stops at its end. When the phone sent nothing after the last picture, the picture is dimmed and says how much older it is than the moment shown. A device with no video stream (the iOS runner tier) gets a file with the calls and the screens drawn from what phonedriver read, and says so.

### A bug report in one folder

`phonedriver bug` writes what a person who reads an issue needs, from the calls the daemon kept for the device (the same ones `why` reads), into a folder here:

```
$ phonedriver bug -o bugdir
ok wrote bugdir (README.md, steps.steps, screen.png) · 4 steps · nothing was sent anywhere
$ phonedriver bug --md > report.md
```

`README.md` holds the device by model and OS, the app and its build, the steps and what each replied (a crash or a not-responding dialog is marked), the screen now as `snapshot --source` prints it with the source line of each element the app gives one for, the requests that failed (`logs --net --failed`), and the line that replays the run. `steps.steps` is the file `why` writes: the steps from the last launch of the app with `--restart` (or every kept step), as `save` writes them, so `phonedriver replay steps.steps` does the run again with no model. `screen.png` is the screen as it is. `--last 3` keeps the last three steps only, and `--md` prints the report with the steps inside it and writes no folder. A typed secret is in none of it: a step that typed one names the variable to set (`PHONEDRIVER_SECRET_1`), and the screenshot shows what the screen shows, as the video of `why` does. No device id, no serial and no folder of this computer is written, a Simulator goes by its device type (`iPhone 17 Simulator`) and never by the name you gave it (D631; a name of 3 characters or fewer is replaced only where it stands alone), and nothing leaves this machine: sending the folder is up to you. There is no `perf` section: this build has no `perf`. It was run on an Android emulator and an iOS 26.5 Simulator; it has not been run on an iPhone, whose crash reports are on the phone and are not read.

On a Simulator, macOS can write a crash report well after the app is gone (24 s was seen on a busy Mac). When an action ends on the home screen with no report yet, `bug` and `why` wait for it, up to 40 s after that action, and then name the crash; the action's reply and the `replay` line of that step do not. macOS also stops writing reports for an app that has crashed many times (it logs `Log limit exceeded`), and then no crash of it is named. Decisions D502 to D505.

### Shell

`phonedriver shell "cmd uimode night yes"` runs a command on the device and prints the exit code, the output (cut at 40 lines; `--grep`, `--head`) and what changed on screen. On Android it runs in the agent already on the device, not in a new `adb shell`. On an iOS Simulator, `shell "simctl ui appearance dark"` fills in the device for `simctl` subcommands that act on the Simulator alone: `ui`, `openurl` (not a `file:` URL), `privacy`, `location`, `status_bar`, `launch`, `terminate`, `uninstall`, `listapps`, `appinfo`, `get_app_container`, `pbcopy`, `pbpaste`, `keychain reset` and `io enumerate`. The Simulator's own settings and log need nothing set either: `defaults read -g AppleLocale`, `defaults write com.example.app Flag -bool YES` and `log show --last 1m` run as one program in the Simulator, with no pipes or `;`, and no argument that names a file. A Simulator's programs run on the Mac as your Mac user and reach its files, so by default `shell` refuses anything else: another program, `simctl spawn`, and the forms that read or write a Mac file (`install`, `addmedia`, `push`, `io screenshot` and `recordVideo`, `keychain add-cert` and `add-root-cert`, `launch --stdout` and `--stderr`). The verbs do those jobs: `install`, `apps notify`, `screenshot`, `record`. To allow them, start the daemon with `PHONEDRIVER_HOST_SHELL=1` (run `phonedriver daemon stop` first if one is running). Then any command runs inside the Simulator through `simctl spawn`, through its shell where it has one; iOS 26 Simulators have no shell, so there a command is one of the Simulator's own programs with its arguments (`defaults read -g AppleLocale`, `log show --last 1m`, `launchctl list`, `notifyutil -p <name>`), with no pipes, `;`, redirection or `$`. On an Android emulator, a command that starts with `emu` goes to the emulator's console instead of the device's shell, as `adb emu` does: `shell "emu geo fix -122.41 37.77"` puts the emulator at that longitude and latitude, `emu sms send 5551234 hello` delivers a text message, `emu power capacity 15` sets the battery. The console takes `geo`, `sms`, `power`, `network speed`, `delay` and `status`, `sensor`, `rotate`, `finger` and `avd name` and `status`; the rest, which include commands that write files on the computer or end the emulator (`screenrecord`, `network capture`, `redir`, `kill`, `avd snapshot`), need `PHONEDRIVER_HOST_SHELL=1` too. A console command is one line: a line break in it is refused. A phone has no console. A physical iPhone has no shell. A physical device refuses wipes and removing apps phonedriver did not install unless you pass `--force`. See `docs/bench/history/shell.md` and decisions D21 and D108.

### Tests in TypeScript and Python

`packaging/sdk-ts` (`phonedriver-sdk`, ESM, Node 18 or later) and `packaging/sdk-py` (`phonedriver-sdk`, Python 3.9 or later, synchronous) let a team write a mobile test in the language it already uses, with no model in the loop. Neither is published.

**Transport.** `connect()` starts `phonedriver mcp` and speaks MCP over its stdio (D395). That child is one phonedriver session: it holds the lease on the device while it lives, and the lease ends when `close()` runs or the test process dies. The binary is `bin`, else `PHONEDRIVER_BIN`, else `phonedriver` on the `PATH`; the device is `device`, else `PHONEDRIVER_DEVICE`, else the only one connected. Calls on one phone run one at a time.

**Calls.** One per verb, with the arguments of the MCP tool of the same name: `launch`, `open`, `snapshot`, `find`, `tap`, `type`, `set`, `scroll`, `swipe`, `press`, `back`, `wait`, `check`, `screenshot`, `replay`, `logs`, `shell`, `apps`, `devices`, `release`, and `call(tool, args)` for any other tool. TypeScript takes options as an object in camelCase (`maxLines`), Python as keywords in snake_case (`max_lines`, and `in_`, `as_`, `from_` for the Python keywords). Every result has `.text`, what the CLI prints; `find` returns parsed elements (`ref`, `role`, `label`), `check` a `Reading` (`label`, `value`), `screenshot` a `Screenshot` with `.png` and `.save(path)`. `check` with `equals` throws `NotAsExpected` when the element reads another value; it touches nothing.

**Refusals.** A call phonedriver refuses throws `PhonedriverError`, or the subclass for its kind (the table in [protocol.md](protocol.md#errors): `NotFound`, `Ambiguous`, `StaleRef`, `OffScreen`, `Timeout`, `NotAsExpected`, `NeedsApproval`, `SecretField`, and the others). It has `code`, `kind`, `reason`, `hint`, `screen` and `data`, and its message is the server's own text. The server sends the kind in the result's `_meta.phonedriver` (D396); a client that ignores `_meta` sees the same text as before. A binary that cannot be started or that exits is a `ServerError`. An action that spends money, deletes or sends is `NeedsApproval` unless the call passes `autonomous: true`.

**Secrets.** `type` with `secret` and `set` fields with `secret` send the text as a JSON argument, never on a command line; the server masks it in every reply, error and trace. The SDKs keep no copy and write no log.

**In a test runner.** `connect` in a `before` hook and `close` in an `after` hook (node:test or Vitest), or `withPhone`. In pytest the installed package registers a `phone` fixture that connects before each test and closes after it; `--phonedriver-device`, `--phonedriver-bin` and the `phonedriver_options` fixture set its options.

**`assert`.** `assertText(text)`, `assertNoText(text)`, `assertValue(target, expected)`, `assertScreen(landmark)`, `assertPixels(baseline, {region, tolerance, update})`, `assertAudit()`, `assertNetClean()` and `assertNetSeen(request)` (`assert_text` and so on in Python) hold the screen to a condition as the [`assert` command](#holding-the-screen-to-a-condition) does, and touch nothing. `assertText`, `assertValue`, `assertScreen` and `assertNetSeen` take `timeoutMs` (`timeout_ms`), how long to wait for it to hold: 5 s by default, 0 reads once. One that does not hold throws `AssertFailed` (in Python also an `AssertionError`) with `data.kind`, `data.expected`, `data.actual` and `data.waited_ms`. `assertPixels` reads its baseline in the folder `phonedriver mcp` runs in, the `cwd` of `connect` (D658).

**Kept in step.** `packaging/sdk/verbs.json` and `packaging/sdk/errors.json` describe the verbs, their arguments and the error kinds. `node packaging/sdk/generate.mjs` writes both SDKs' verb and error layers from them, and `--check` fails when a committed file is stale. A server test, `mcp::the_sdks_verbs_are_tools_the_server_has_and_arguments_it_takes`, calls every verb with every argument and fails when the server does not take one, when the server has a tool or an argument the file neither lists nor sets aside, or when a verb is renamed (D397).

## Development

```sh
blaze build
BLAZE_TESTS=all blaze test
cargo clippy --all-targets -- -D warnings
```

Each crate's integration tests are one binary, `all`, with a module per file: one file's tests are `--test all guard_property::`. CI runs them with `cargo nextest run --workspace --profile ci`, each test in a process of its own (`.config/nextest.toml`).

Tests that need a device are ignored by default. Set `PHONEDRIVER_TEST_DEVICE` (for example `android:emulator-5554` or `sim:<udid>`) and pass `--ignored`. [`AGENTS.md`](AGENTS.md) holds the rules for working in this repository.

<details>
<summary>Brand</summary>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="design/logo/display-dark.svg">
    <img alt="The phonedriver wordmark: on the left the letters are orange and ink screen dots, which grow to the right until they become solid letters." src="design/logo/display.svg" width="100%">
  </picture>
</p>

The mark is an invisible chauffeur: a peaked cap floating over a phone and a white glove that taps it, with nobody in between. The glove is the pointing-hand cursor wearing a chauffeur's glove. The wordmark is lettering drawn for phonedriver; in its display form, shown here, it starts as screen dots and resolves into solid letters, because phonedriver reads a screen as text instead of screenshots. [`design/logo/`](design/logo) holds the figure, the icon, the lockup and the display wordmark; [`design/brand.md`](design/brand.md) has the rules; `cd site && node scripts/brand.ts` rebuilds every logo, banner and social image from `site/lib/chauffeur.ts` and `site/lib/brand.ts`. The README charts are built on the [Sodium](https://design.how/systems/sodium) design system (MIT, see [`NOTICE`](NOTICE)) by `python3 design/build/build.py`, with text converted to outlines.

</details>

