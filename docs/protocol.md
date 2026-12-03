# Wire protocols

Three wires. Every message shape below is the contract the code is tested against. Field names are snake_case. Coordinates on the daemon wire are logical points (decision D5); device wires use device units, stated per field.

## 1. Client ↔ daemon: JSON-RPC 2.0, newline-delimited

Transport: local socket (architecture section 5). One JSON object per line, UTF-8.

### Handshake

```json
→ {"jsonrpc":"2.0","id":1,"method":"hello","params":{"version":"0.1.0","client":"cli"}}
← {"jsonrpc":"2.0","id":1,"result":{"version":"0.1.0","pid":4242}}
```

Version mismatch: the daemon replies with error code `-32010 version_mismatch` and `data.daemon_version`. The CLI then calls `shutdown` and starts its own daemon.

Progress: a client that sends `"progress": true` in `hello` may receive notifications (no `id`) while a request is running, `{"jsonrpc":"2.0","method":"progress","params":{"message":"starting the iOS runner on iPhone 17 (the first run builds it; logs are in /Users/you/.phonedriver/runner)"}}`, one for each setup step that runs longer than a second (building the iOS runner, pushing the Android agent). A client that does not ask never receives one. The CLI asks only when its stderr is a terminal, and prints each message on stderr. `phonedriver mcp` asks, and hands each message to the tool call that is waiting: a call whose request carried `_meta.progressToken` passes it on in its MCP `notifications/progress` (decision D124), and any other call drops it.

### Methods

| Method | Params | Result |
|---|---|---|
| `hello` | `version, client, progress?` | `version, pid` |
| `mask` | `text` | `{text}`: the text with every secret the daemon remembers masked (D105), for text a client made from the screen, such as what a screenshot comparison read. Traced by its length |
| `shutdown` | none | `{pid}` (the daemon exits, ending the iOS runners it started) |
| `devices` | none | `[DeviceSummary]` |
| `hidden` | `ids?` | `{count, ids}`: the devices the device list hides (D101); `ids` adds ids of devices that are not ready, judged by id alone. For the CLI and `doctor`; not an MCP tool |
| `boot` | `name?` | without `name`: `{off: [DeviceSummary]}`, the devices that are off and can be started, the ones to prefer first. With `name` (a model, any case, or an id): `{id, model, os}` once it is listed, with `already: true` when a connected device has the name; `Refused` when nothing off has it (decisions D77, D79). For an Android virtual device the id in the list is `avd:<name>` and the id in the reply is the serial it booted as, `android:emulator-<port>` |
| `fork` | `device?` (a model or an id; an on device, or one that is off), `n?` (1 to 16, default 1), `stop?` | `{of, of_model, forks: [DeviceSummary], ms}`: `n` copies of an iOS Simulator, each booted, named `<model> (fork <k>)`, recorded in `forks.json` under the home. `Refused` when the source is on and `stop` is not set, when `stop` is set and a session holds the source, when the device list hides the copies, or for a device that is not a Simulator (decision D159) |
| `fork_list` | none | `{forks: [{id, model, os, of, state: "booted" \| "off", leased_by}]}`: the forks that still exist; one deleted by hand is dropped from the record |
| `fork_rm` | `ids?: [string]`, `all?` (one of the two) | `{removed: [id]}`. `Refused` for an id that is not a recorded fork, and for a fork a session holds, before anything is removed |
| `checkpoint` | `device?`, `action: "save" \| "rewind" \| "list" \| "rm"`, `name?` (letters, digits, `-`, `_`, `.`, up to 64, not `list` or `rm`), `app?` (for `save`: a name or id, default the app in front) | `save`: `{ok, kind: "app", bytes, ms, summary}`; the app is stopped, its data copied, the app started again. `rewind`: the reply of `act` for a `launch` with `restart` (for a whole-device checkpoint, a settled read of the screen after the connection is made again), its `summary` naming what was replaced (`rewound Shop's data to "signed-in" (saved 12 minutes ago, 18 MB) · 0.6 s`); the session's last observation is dropped. `list`: `{checkpoints: [{name, kind, app, saved, bytes, size}]}`, newest first. `rm`: `{ok, summary}`. `list` and `rm` take no lease; `save` and `rewind` do, and are refused while another session holds the device. On a phone only an app phonedriver installed (decision D160) |
| `release` | `device?` | `{settings_changed?: [{device, key, was, set}]}`: the settings phonedriver wrote on the released devices and has not written back (D120). Nothing is restored. |
| `told` | `line` | `{same}` (records `line` as the device line the session was last shown; `same` is true when it already was. The CLI drops a repeated line from its text output, never from `--json`; no device, no lease) |
| `snapshot` | `device?, diff?, interactive?, within?, pixels?, max_lines?, no_settle?, elements?, capture?, timeout_ms?, source?, folder?, layout?, layout_all?` | `Observation`. With `layout: true` the text ends with what is drawn wrong and `layout` is `[{kind, line, fix?, stock_ratio?}]`; `stock_ratio` marks a contrast finding on a stock iOS control, which the text counts in one line unless `layout_all` (decisions D585, D746). With `source: true` each element line whose element the app's debug build placed ends `  ← <path>:<line>`, and the text ends with one line, `source: <build>, N of M elements` or `source: none: <why>`; `folder` is the absolute folder the command runs in, from which a path is shown when the file is there (decisions D332, D333) |
| `where` | `device?, target, folder?` | `{line, element}`: `line` is `<path>:<line>:<column>  <widget>`, with ` (label at :<line>)` when the label's text widget is on another line; `refused` with `no source line for <element line>: <why>` when there is none (decision D332) |
| `screenshot` | `device?, inline?, marks?, within?: Target, unlabeled?, unexplained?, transient?` | `{path, width, height, scale, data_b64?, marks?, status_bar?, system_strip?, transient?: {kind, x, y, w, h}[], origin?, unlabeled?, unexplained?: {origin, width, height, path, data_b64?}[]}` (`status_bar` is the rows the status bar covers at the top and `system_strip` the row at which a strip the system draws along the bottom begins, an iOS Simulator's home indicator, D692) (`transient: true` on a whole screenshot also lists, in the picture's pixels, what comes and goes by itself, each `kind` `keyboard`, `toast` or `notification` (a heads-up one), for a comparison to leave out, D739, D745; on Android also `caret`, a strip over the focused field's caret, or `empty field`, the bounds of a focused field with no character to place it by, for a comparison to paint over in that picture alone, D854) (`unexplained: true` cuts out the parts of the screen with detail the snapshot has no text for, at most 4, largest first, D224: each part's `origin` is the screen point of its top left pixel and pixel `px,py` is the point `origin.x + px, origin.y + py`; `path`, `width`, `height` and `origin` repeat the first part; with none, `unexplained` is `[]` and nothing is written; refused with `marks`, `unlabeled` and `within`) (`unlabeled: true` makes the picture one strip of the controls with no label, D162: the reply's `unlabeled` lists their refs in strip order, `within` then keeps the controls inside that element and does not crop, and it is refused with `marks`; with none, `unlabeled` is `[]`, `path` is empty, `width` and `height` are 0, nothing was captured, and there is no `data_b64`) (`within` is a ref, an id or a text, not a point: the picture is that element with 8 points around it, cut to the screen, `origin` is the screen point of its top left pixel, and pixel `px,py` is the point `origin.x + px / scale, origin.y + py / scale`; `marks` then counts the elements whose center is in the picture, and `status_bar` and `system_strip` are left out; `path` is on the daemon's machine; with `inline: true` the PNG bytes also come back base64-encoded in `data_b64`, for a client that does not share the daemon's file system) |
| `find` | `device?, text, role?` | `[ElementLine]` (rendered lines such as `@e12 cell "Row 1"`; the elements whose label or hint contains `text`, in any case; `role` is a snake_case role name) |
| `act` | `device?, action: Action, approval?: "once"\|"session"\|"autonomous", approved?: {label, details, app?}` (what the person was shown, D104; with `app`, nothing is sent while another app is in front, D560)`, ask?: ("send"\|"delete"\|"install")[], settle?: bool, timeout_ms?, expect_change_ms?, secret_field_only?: bool, on?: {app, over}, next?: {target, on?}, expect?: string[]` | `ActionResult`; with `expect` (standing orders for this call, after the session's) an interruption the orders name is tapped after the action settles, at most three times, and each tap is in `dismissed: [{label, did}]` and in `summary` (D150); with `secret_field_only` a secret `type` goes only into a password or one-time code field and is refused before typing otherwise (a replay sets it, D105); with `on` (a replayed step's saved screen) the action is refused before any touch on another app or when a dialog is in front and was not, or the other way round (D110); with `next` (what the following step of a replay or a batch touches, and the screen that step was saved on) the wait after the action ends once that target is in place and still, as section 4.6 of the architecture says, and nothing about the action itself or its checks changes (D127) |
| `expect` | `set?: string[], clear?: bool` | `{orders: string[]}`, the session's standing orders after the call (D150, D151). `set` replaces them (an empty list clears), `clear` removes them, neither lists them. Needs no device. An order is `dismiss:"<label>"` or `alerts:allow\|deny\|stop`; another text is refused |
| `wait` | `device?, condition: WaitCondition, timeout_ms?, expect_change_ms?` | `ActionResult`; a wait for an element returns when it shows (or is gone), with `settled: false` and `settle_ms: 0`, since nothing was settled; its summary says how many tree reads it took. A text is found in a label, a hint, or, when neither has it, what a field holds (never a password field's) |
| `assert` | `device?, that: text\|no-text\|screen\|value\|audit\|net-clean\|net-seen\|pixels\|perf\|storage`, `text?`, `target?`, `equals?`, `baseline?`, `region?`, `tolerance?`, `update?`, `timeout_ms?`, `baseline_png?`, `baseline_meta?` | `ActionResult` whose summary is `asserted ...`; `pixels` with `update` adds `data_b64` and `baseline_meta`. A condition that can come true waits up to `timeout_ms` (default 5000); one that is not met is `assert_failed` (-32032). Saved by `journal` without `baseline_png` and `baseline_meta` (D380 to D383) |
| `heal` | `device?, target` (a `Target`), `near` (a step's saved `{role, i, before, after, siblings?}`) | `{status: "same"}` when the control is on the screen as the kind it was, or `{status: "healed", ref, target, near, why}` for the one control of its kind in the place the step saved. `refused` (-32025) with the reason when the name is on the screen as another kind, more than one control fits, none does, the control in the place was elsewhere on the saved screen, or the step or the control in its place is one the approval guard asks about; on iOS `refused` as well (decisions D385, D386). `replay --heal` calls it for a step whose target is not found |
| `check` | `device?, target: Target` (a text or a ref, not a point), `equals?: string`, `as?: string` | `ActionResult` whose summary is the reading: `"Total" = "€24.99"`, `"Dark theme" = "off"`, or `"Order placed" is shown` when the element is there and nothing reads as its value; `as` adds ` · <as>` so one reply can carry several named readings. It touches nothing (decision D113). With `equals`, a value that differs (after folding case, width and runs of spaces) is `not_as_expected` (-32027). A password field is `refused`. Saved by `journal` and replayed like a `wait`. The trace keeps `checked` or the error's name, never the value, unless traces are full |
| `batch` | `device?, steps: Step[], approval?: "autonomous", ask?: ("send"\|"delete"\|"install")[], timeout_ms?, expect_change_ms?, expect?: string[]` | `BatchResult`; each step of `steps` in the reply has `dismissed` when its orders tapped something |
| `apps` | `device?` | `[App]` (launchable apps: `{id, name, system}`). `name`, here and wherever the daemon names an app, is quoted and escaped when the app's own label could read as more than a name (decision D991) |
| `jumps` | `device?, app` (name or id) | `{line: string\|null}`: `jumps: New alarm · New timer`, the app's launcher shortcuts that `launch` can start by name, read now; null when there are none, the platform cannot list them, or the client is an MCP server (D572) |
| `app` | `device?, action: "install"|"stop"|"clear"|"uninstall"|"grant"|"revoke"|"notify", app?, path?, given?: string, permissions?: string[], payload?: string` | `{ok, summary}` (`path` is for install: the file's absolute path on the daemon's machine, and `given` the path as the caller wrote it, which the `journal` step keeps (D655); `app` is a name or id; `permissions` is for grant and revoke, with the names `launch`'s `grant` takes; `payload` is for notify: the push notification as JSON text with an `aps` object, delivered to the app on an iOS Simulator and `unsupported` everywhere else (decision D100), `refused` when it is not valid; all but install and stop are refused with `unsupported` on a physical device for an app phonedriver did not install) |
| `shell` | `device?, command, settle? (default true), timeout_ms?, expect_change_ms?, time_limit_s? (default 30, at most 600), grep?, head? (default 40, 0 = all), force?, secret?` | `{exit, output, omitted, timed_out, ms, action?}`; `action` is an `act` result (`observation` is the diff) and is absent when the command only reads or `settle` is false; `unsupported` for a physical iPhone or iPad, and for a destructive command on a physical device without `force` (decision D21) |
| `logs` | `device?, app?` (name or id; default: the app in front), `grep?`, `head?` (the last lines to keep; default 40, 0 = all), `since_s?` (default 60) | `{app, output, omitted, crash}`: the app's log lines of the last `since_s` seconds, oldest first; `omitted` counts earlier lines left out; `crash` is its last crash in that time (the exception and the frame that threw it) or null. `unsupported` on a device whose app logs cannot be read (everything but Android; decision D58) |
| `sense` | `device?, look: {notification: {pattern, app?}} \| {text: Target} \| {app: string} \| "done"` | one look of `watch-phone` (decision D730): `{device, of, now_ms, unread, seen: [{key, app, app_name, title, text, posted_ms, ongoing}], withheld: [{app, why}]}`. `withheld` lists the apps a look at every notification cannot hear (D995). `of` is the name of the app the look names; `seen` holds the matching notifications that are up, or the text or app when it is there; `unread` is true when the device could not say. It takes no lease and writes no trace line unless it fails. `"done"` drops the device's connection when no session holds the device |
| `notifications` | `device?, app?, limit?` (default 20) | `{lines: string[], more}`: the notifications the device is showing, newest first, one line each as `<app> · "<title>" "<text>" · <age>` with ` · ongoing` for one the user cannot dismiss and ` (ai-instruction)` when a text reads as one; `more` is how many older ones `limit` left out. `app` is a name, an id, or a package with nothing to launch. Under an app scope only the scope's apps are listed. Android 10 and later reads the notification service's objects, Android 8 and 9 its dumps, an iOS Simulator the files its notification service keeps on the Mac; other devices answer `unsupported`. On Android 8 and 9 a package whose words could not be told from another's has a line `<app> · words withheld: …` after the notifications, and is an error when `app` names it (decisions D117, D731, D788, D856 to D858) |
| `network` | `device?` | `{networks: [{id, transports, default, interface, dns, owner, uids, underlying}], private_dns, always_on_vpn, lockdown, missing}`: the networks `dumpsys connectivity` lists as connected, which is the system default, each VPN's owning package and the user id ranges it carries, DNS for each, and the always-on VPN, its lockdown and private DNS mode from the secure and global settings. `missing` names every field the platform did not give; the others are absent or null, never guessed. Read-only. `unsupported` (-32011) off Android (decision D99) |
| `page` | `device?, grep?` (words, `a|b`), `all?: boolean` | `{title, url, text, lines, omitted_lines, omitted_chars}`: the web page the app in front shows, read through its DevTools socket (decision D71). `text` is the page's `innerText` with blank lines dropped, cut at a line end near 8,000 characters unless `all`; with `grep`, the lines holding one of the words and the two lines after each. `refused` (-32025) when the app in front has no debuggable page; `unsupported` on iOS |
| `record` | `device?, action: "start"\|"stop", path?` (absolute, on the daemon's machine, for a start; default: a new `.mp4` in the device's folder under `tmp`) | start: `{path}`. stop: `{path, ms, frames, width, height, bytes, steps, steps_path?, early?}`: the finished MP4 (H.264 as the device encoded it), its length, and how many actions ran during it; `steps_path` is `<path>.steps.jsonl`, one `{"t_ms", "summary", "at"?}` line per successful `act` with the time on the video's clock, the reply's summary line (never typed text) and where a tap landed, present when `steps` is above 0; `early` says why the recording ended before the stop (the screen changed size or turned, the stream ended). `refused` for a second start, a stop with none running, and a stop after the connection to the device was replaced (the message names the file, which is whole). On the iOS Simulator the file is the Simulator's own recording (decision D66): `early` is set when its recorder had stopped by itself, and a turned screen does not end it. `unsupported` on an iPhone. Decision D59. |
| `device` | `device?` | `{device}`: the id a call that names this device, or none, would run on. A replay asks once and names that device on every step (D123) |
| `build` | `device?, app` (an id or a name, as `launch` takes) | `{build, app, name}`: the id and name of the app found (D131: `launch` with a path reads the id from it), and the installed app's version and build number, `"4.37.1 (437001)"`, or `null` where the device cannot tell (a physical iPhone). `replay` compares it with the `build` of the file's launch steps (decision D109). |
| `journal` | `device?, keep?, drop?` | `{steps: Step[], over, before?}`: what the session has done since the last `journal` call, in order, and the session's list starts again empty (decision D60). A step is `{method, params, summary?, changed?, by_position?, expect_exit?, build?, on?, landmark?}` for a call that succeeded (`act`, `wait`, `shell`, `app`, and a `setting` that wrote or opened), with `params` as that method takes them, or `{manual}` for one that cannot be kept (a shell command given with `secret`). A typed secret is an `act` step whose `type` action has `secret: true` and no `text`; `save` adds `secret_env`, the name of the environment variable a replay reads the text from (decision D98). An action's target that is a text or an id and finds one element whose id no other element on that screen shares is kept as `{id, text?, role?}` with that whole id and the text it was given (an id typed as `#share` keeps no text; D244); a wait's and a check's text stay text. In an action's or a wait's target, a ref is replaced by `{id, text?, role?}` when the element has an id of its own that no other element on the screen the agent had seen shares (decision D67), by `{text, role}` of its label or hint when those single it out, and by its centre as a point otherwise (`by_position: true`, also set for a target that was a point and for `gesture`). `build` is on a `launch` step, the launched app's build when the steps were read (D109). `on` is `{app, over}` on an action step: the app in front and whether a dialog, sheet or alert was over it on the screen the agent last saw; an `act` call given `on` is refused before any touch when the screen is another app or `over` differs (D110). `changed` is the action's `changed`; `expect_exit` is a `shell` command's exit status when it was not 0 (a step without it expects 0, and `null` accepts any). A shell step does not keep `force`. `over` is true when more than 500 steps were done; only the first 500 are kept. With `keep: true` the steps are read and stay in the list; with `drop: n` the first `n` of them are removed (`{}`), so a client that stores the steps in a file empties the list only after the write worked. The client writes the steps to a file (`save`) and runs them again (`replay`): one call per step, stopping at the first error, at a step saved with `changed: true` that now answers `changed: false`, and at a `shell` step that timed out or exited with another status than its `expect_exit`. `landmark: true` is not written by the daemon: `save` adds it to the `wait` it puts at the end of a run saved as `paths/<app id>/<name>.steps`, the screen the run arrived on (decision D118). |
| `teach` | `device?, stop?, discard?, page?, ghost?, from?, check?` | Watches the device for a person's touches and answers when the teaching ends with `{steps: Step[], unmapped, over, ended?, before?}`, the steps in `journal`'s form (decision D229). `before`, here and in `journal`, is the elements of the screen the last action was aimed at, as `snapshot` lists them, for a landmark to be told from (D263). While it waits, each step is sent as a progress line (`  3 tap switch "Wi-Fi"`, `  ? a touch with 2 fingers at 100,130; not saved`); the first line is `watching <model>`. Any other session's call to the device is `device_busy`. `stop: true` from any session ends it and answers `{stopped: true, steps}`, or `refused` when nothing is being taught; with `discard: true` the teaching call answers `refused` and keeps nothing. `ended` says why it ended by itself (10 minutes with no touch). A device that cannot read its own touches is `unsupported`, unless `page: true`: the live page's takeover then gives them. With `ghost: true` (decision D645) the reply also has `findings: [{step, to, did, kind, detail, line}]`, `signals: string[]`, `missing: string[]` and `watched_ms`, and a finding is sent as a progress line (`  ! step 2 …`) when its step's window closes; `kind` is `duplicate_request`, `jank`, `crash`, `not_responding`, `dead_tap`, `rage_tap` or `error_not_shown`. `from` is added to every step number, for a file that already holds that many steps. While a ghost watches, a call that would do anything to the device is `refused`, from any session (D810). `stop` ends a teaching, and with `ghost: true` a ghost; the other kind is `refused`. `check: true` only says whether such a watching could begin: `{}`, or the refusal |
| `setting` | `device?`, and one of `find: string` (words; `a|b` runs a search per part), `key: string` (with `value?: string` to write), `values: {key: value}` (several writes, in key order), `open: string` (a screen key), `restore: string[]` (keys to write back to what they were before phonedriver first wrote them on this device; `[]` is every such key); `force?`, `settle?`, `timeout_ms?`, `expect_change_ms?` | `find`: `{lines: string[], more}` (each line is `key  [accepted values]  purpose`, or `screen <key>  description`; at most 12 settings and 3 screens, or 4 and 1 per search when there are several). `key`: `{key, value, hint?}`. `key` with `value`: `{key, value, action, was?}`, where `value` is what the device reports after the write, `action` is an `act` result, and `was` is the value before, on the first write of that key (`values` answers `was: {key: value}`). `restore`: `{restored: [{key, state, value, was, from?, why?}], action?}`; `state` is `restored` (`value` is written, `from` is what it replaced), `already` (it had that value), `kept` (the value is not the one phonedriver left, so someone changed it since and it stays), `needs_force` (a setting its user must confirm, on a physical device, without `force`) or `failed` (`why` is the device's reason); a key phonedriver did not change is refused by name. `values`: `{values: {key: value}, action}`; every key is checked before anything is written, and a write the device declines stops the rest and names what was already set. `open`: an `act` result. `unsupported` on a device without settings functions (decision D57); `refused` when the key is unknown, read-only or the device declines the write; `unsupported` on a physical device for a setting the device marks as needing its user's confirmation, without `force` |
| `files` | `device?`, `folder: string` (absolute; the client sends the folder its `PHONEDRIVER_FILES` names, and a call without one is refused), and at most one of `push: string` (a file in `folder`, by a relative path with no `..` that no link takes out of it) with `to?: "photos" \| "downloads"`, `pull: string` (a path under the device's `Download`, `Pictures` or `DCIM`, with or without `/sdcard/`), or `list: string` (one of those folders or a folder under one); `approval?`, `approved?`, `unsaved?` (a push that is no step of a saved run, D717) | `push`: `{pushed, to, device_path, bytes, sha256}`. `pull`: `{pulled, file, bytes, sha256}`, `pulled` being the path as a listing shows it, with the file written to `folder` under its own name. `list`, or none of the three: `{files: [{path, bytes, modified}], more, now}`, newest first, `modified` and `now` in seconds on the device's clock, `more` the older files left out; with no folder named, the 10 newest of each of the three, and of one folder the 50 newest. Never a file's bytes. Nothing is replaced on either side; a file is 64 MiB at most. On a physical device a transfer without `approval: "autonomous"`, or `once`/`session` with the `approved` label and details of this very transfer, is `needs_approval` with category `files`; so is a listing, whose `session` approval covers the session's later listings and no transfer. Android; an iOS Simulator lists and pulls its photo library (`DCIM`) and takes no push; `unsupported` elsewhere. Refused under an app scope. Decisions D119, D129. |
| `beam_read` | `device?`, `what: "url" \| "clipboard" \| "screen" \| "close"` | What `beam` reads from the device it copies from (D712, D716). `url`: `{url, app, opened?}`, the address of the page in front: Android through `page`; a Simulator by tapping Safari's bar, with `opened: true` when the field it opened still has to be closed. `clipboard`: `{text}` or `{text: null}`. `screen`: `{secret: boolean}`. `url` and `clipboard` answer `{secret: true}` instead of any text that holds a secret the daemon was given. `close`: `{left_open: boolean}`, Safari's field closed. `refused` (-32025) for an app with no address to read |
| `clipboard` | `device?, set?: string` | `{text?: string}` (`{}` after a set; `text` is null when the clipboard is empty) |
| `health` | `device?` | `{id, model, os, frames_ms, crash_watch}` (what `doctor` needs: connects, reads the tree once, then waits up to 1 s for the next frame; `frames_ms` is null when none came or the device has no frame stream; `crash_watch` is whether the device pushes crashes and unanswering apps, waited for up to 5 s, and null on a device that cannot or a daemon that did not ask for it, D681, D685) |

`hello` takes `client` (`cli`, `bench` or `mcp`); the daemon ends the leases of every session an `mcp` connection used when it closes. A `devices` entry of an Android device with several proven connections carries `also: [string]`, the connections besides the one in its id, and `over`, the one it is driven over when that is not the id's (D818). The first reply of a call after its device was opened over another connection carries `moved`, the line that ends its summary (D822). `devices` entries carry `stopped: {on, at}` while the person has stopped the agent on the device (D238), and `lease_idle_s` beside `leased_by`, and `lease_live: true` while that lease will not lapse for another session (an MCP session's, or a command line's within 30 s of its last call); `DeviceBusy` carries `idle_s` and `expires_s`.

`device` is omitted when exactly one device is connected or a default is set. Every device method also takes `session` (string, default `"default"`); refs, diff baselines and leases belong to the session, not to the socket connection (architecture section 5).

`open` and `launch` are `act` kinds, not methods. A key a method does not take, at the top of its params or inside an action, is `invalid_params` (-32602) naming it; nothing runs. `share?: boolean` is accepted by every device method (architecture 5, leases). So is `display?: "main" | "hidden"` (default `main`; decision D32): a call in the other mode than the live connection reconnects the device in the requested one. A `device` that ends in `+<name>` (1 to 8 lowercase letters or digits; `+a` alone when one device is connected) is a lane of that device (decision D73): it is always `hidden`, has its own lease and refs, and `devices` lists it as an entry of its own while it is open. `devices` entries and the `health` reply carry `hidden_display` (the virtual display's id) while the device works on one. Typed text and secrets: a `type` action's text is masked (`•••`) in `observation.text` when `secret` is true, and the trace records only its length.

```ts
type Target = {ref: string} | {point: {x: number, y: number}} | {id: string, text?: string, role?: Role} | {text: string, role?: Role}
// {id}: the one element with that resource name (Android) or accessibility identifier (iOS); on Android the part
// after `:id/` names it too (`share` for `com.example:id/share`). When no element or more than one has it, `text`
// and `role` find the element as a text target does; when several have it and the text finds none, the error is
// `ambiguous` and names them (D244). Saved steps use it, and the CLI and MCP send `#share` as {id: "share", text: "#share"}.
type Action =
  | {kind: "tap", target: Target, count?: number, long?: number}   // long: hold ms, at most 10000; count taps are 80 ms apart, at most 10
                                                                  // select?: "2026-12-18" | "19:45": the tap opens a date or time picker, which is set, read back and confirmed (D122, D125, D126); not with count or long
  | {kind: "type", text: string, into?: Target, mode?: "paste"|"set"|"keys", secret?: boolean, submit?: boolean, append?: boolean}
    // the CLI reads secret text from stdin or PHONEDRIVER_SECRET and sends it here over the user-only socket;
    // from then on the daemon replaces that text with ••• in every reply, error and trace line (decision D70)
  | {kind: "clear", target: Target}
  | {kind: "set", fields: Array<{field: Target, value: string, secret?: boolean}>}   // put each field in the state its value names, in order, and read each back (D147); one that already holds it is not touched; the first that fails ends it; a point is not a field (-32602); `secret` text is typed as a secret `type` is and masked in every reply, error and trace (D70)
  | {kind: "swipe", direction: Dir, from?: Target, distance?: number, fast?: boolean}
  | {kind: "drag", from: Target, to: Target}                       // press and hold, move, hold, lift
  | {kind: "pinch", direction: "in"|"out", at?: Target, distance?: number}  // two fingers; `out` zooms in
  | {kind: "scroll", direction: Dir, in?: Target, until?: Target, max?: number, collect?: number}   // collect: scroll on and return the list's rows, up to that many, in `rows` (D116); not with `until`
  | {kind: "gesture", fingers: Array<Array<{x: number, y: number, t_ms: number}>>}
  | {kind: "press", key: Key}
  | {kind: "open", url: string, app?: string}         // a link or deep link, in `app` when given
  | {kind: "launch", app: string, grant?: string[], restart?: boolean, jump?: string}  // restart: stop the app first and open it on its first screen (Android: its task is cleared too, D112); grant: runtime permissions to grant first (Android `pm grant`:
    // `notifications`, `camera`, `location` or a full name; Simulator `simctl privacy` services). On a physical device only
    // for an app phonedriver installed (`Unsupported`, -32011, otherwise); a physical iPhone and `notifications` on the
    // Simulator are `Unsupported`.
    // jump: start the app's launcher shortcut of that short or long label instead (Android; D572).
type WaitCondition = {appears: Target} | {gone: Target} | {settled: true}
  | {vpn: "up"|"down"}                                   // Android: a VPN network is connected, or none is (decision D99)
  | {log: {pattern: string, app?: string}}               // a log line written after the wait began; `pattern` is `A|B` words, any case
  | {notification: {pattern: string, app?: string}}      // Android and the iOS Simulator: a notification posted since the session's last action (at most 120 s back; since the wait began when it has done none) whose title or text holds one of the words; an empty pattern with `app` is any from that app. The reply's summary is `a notification from <app> is up` and `rows` holds its line; a `timeout` says how many are up (D117)
// appears and gone reply with a full Observation and `summary: "\"Row 640\" appeared after 3 tree reads"`; a text
// target is a substring match, so `gone:Loading` is not gone while "Hide loading" is on screen. They fail `timeout`
// (-32013) naming the condition. `vpn` and `log` reply with the summary and the header of the screen, no screen text;
// `summary` is `a VPN is up (<package>)`, `no VPN is up` or `log line: <the line>` (masked like any reply, D70), and a
// `timeout` names the last state seen (`last seen: cellular, wifi (default)`) or how many log lines arrived. `unsupported`
// (-32011) where the device has no network state (everything but Android) or no log to follow (a physical iPhone or iPad).

type Step = Action | {kind: "wait", condition: WaitCondition, timeout_ms?: number} | {kind: "check", target: Target, equals?: string, as?: string}   // a check step reads as the `check` method does and stops the batch when `equals` does not hold (D113); a wait's own timeout stands in for the batch's (D111); the CLI refuses `secret` text in a batch, the MCP server passes it (D85); the daemon masks it either way (D70)
type BatchResult = {
  ok: boolean,
  steps: Array<{summary: string, rows?: string[], fields?: FieldResult[], verified?: boolean, unverified?: {shows, hint}, crashed?: {app, what, not_responding?: true, earlier?: true}}>,   // the steps that ran and succeeded; `rows` and `crashed` as in ActionResult, `crashed` under the step it happened in (D836); `fields` is what a `set` step did
  failed?: {step: number, error: {code, message, data}, set?: {done: FieldResult[], field: string, not_tried?: string[]}}, // 1-based; `error` is as in section "Errors"; `set`, for a `set` step that stopped, holds the fields it set, the one it could not (as the request named it) and the ones after it
  settled: boolean, settle_ms: number, changed: boolean,
  observation: Observation   // diff from what the session last observed before step 1 to after the last step that ran
}
// The steps run in order in one lease, each acted on and settled like `act`. The first error ends the batch with
// `ok: false` (a result, not a JSON-RPC error, so the steps that ran and the screen are not lost). An empty list or a
// step the daemon cannot parse is -32602 and nothing runs.

type Observation = {
  header: Header,                 // core::render::Header: device {id, model, os, screen, orientation}, app {id, name},
                                  // keyboard (rect or null), settle {settled, ms}, alerts [{package, title}]
  text: string,                   // rendered snapshot (with header) or diff lines, exactly what the CLI prints; on
                                  // an iOS Simulator read through the runner, a snapshot whose web view had no
                                  // readable text after 3 s ends with a line that says so (D277, D283)
  kind: "full" | "diff",
  changed: boolean, settled: boolean, settle_ms: number,
  still_changing?: Rect,          // the union of recent changed boxes when settled is false
  empty?: true,                   // nothing to act on: a hollow tree and no text read from the pixels (decision D62)
  loading: boolean,
  elements?: Element[],           // only with `elements: true` (CLI --json)
  capture?: string                // the device's own tree JSON with a `density` key, only with `capture: true`
}
type FieldResult = {field: string, shows: string, already?: true}   // `field` as the request named it (`"Name"`, `@e5`); `shows` is the value read back, `•••` for a secret; `already`: it held the value, so nothing was touched
type ActionResult = {
  ok: true,
  summary: string,                // "tapped @e6 \"Display & touch\""; a tap at a point: "tapped at 206,488"
  at?: {x, y},                    // where a tap landed, in points
  via?: string,                   // "nav-button", "page-back", "edge-swipe", "paste", ...
  verified?: boolean,             // type: the field holds the input (replace: exactly; append or no target: ends with it)
  unverified?: {shows: string, hint: string},  // with verified: false: what the field shows and a hint for that cause
  settled: boolean, settle_ms: number,
  changed: boolean,               // pixels or windows changed, or the diff is not empty
  unchanged_repeats?: number,     // from 3: this same action has settled with no change that many times in a row
  crashed?: {app, what, not_responding?: true, earlier?: true},  // the app that was in front crashed during the action; `what` is the exception and the frame that threw it. `not_responding`: it did not crash, Android declared that it stopped answering, and `what` is what Android was waiting for. `earlier`: it happened before this action and no reply had said it (D682); an action asks about the app in front before it, the one it launches and the one in front after it (D835)
  nochange?: {reason: "disabled", ref: string} | {reason: "covered", by: string, label?: string} | {reason: "drew", ref: string, area_pt2: number} | {reason: "pressed"} | {reason: "not_responding", said: string} | {reason: "before"} | {reason: "undrawn"} | {reason: "web_back"},  // why a settled tap changed nothing the tree shows, when the tree and the frames show it (D222); `before`: nothing was drawn after the tap on a Simulator and the screen had changed before it (D246); `undrawn`: nothing was drawn after the tap or before it, yet the tree changed, and the change is listed (D260); `web_back`: `press back` sent the edge swipe over a web view and nothing changed (D260)
  untouched?: {taps: number, device: string},  // taps in a row on a Simulator that nothing was drawn after, from the third, when not all the same tap (D246), and the device `doctor --device` checks (D249)
  moving?: true,  // on a Simulator, the screen drew a large change in the 250 ms before the tap began, so the change shown may not be the tap's, and nothing is named in `animating` (D260, D270)
  animating?: {ref?: string, region: Rect}[],  // regions that kept moving by themselves before the action and still moved when it ended: the settle did not wait for them (D153); `ref` is the element that holds the region
  woke?: true,                    // the screen was off and the action woke it first
  unlocked?: true,                // a swipe-only lock screen was swiped away first
  rows?: string[],                // a scroll with `collect`: the list's rows in its order, each a snapshot line without its ref, then the lines of what it holds; a wait for a notification: its line. Never in the trace or the saved steps
  fields?: FieldResult[],         // a `set`: each field in order, as the screen shows it after (D147)
  observation: Observation       // kind "diff" with empty text when nothing changed
}
```

A `set` that stops answers `act` with the failing field's error, whose `data` also holds `set` (as in `BatchResult.failed.set`) and `screen`, the diff after it.

An `act` that fails, a `set` that stops and a failed batch step can hold `data.fault`, a `crashed` object no earlier reply held, with `data.simulator: true` on a Simulator (D835). When an app is declared unanswering (D682), the call reads nothing more of its screen (D834).

### Watch

`watch` (no params) turns the connection into a stream (D167). The reply is `{devices: [DeviceEntry], approvals, recent, inspect}`: `devices` as `devices` returns them, without `lease_idle_s`; `approvals` the questions still open (D170); `recent` the last 30 ended calls of each device, as `action` end events with `what`, oldest first (D174); `inspect` the `inspect` event of each device a watched call last read (D173); `stopped` a `stopped` event for each device the person has stopped (D240); after it the daemon sends notifications until the connection closes, and the connection still answers requests. Every event has `t`, the time in ms since the epoch.

| `kind` | Fields |
|---|---|
| `action` | `phase: "start"`: `n` (a number shared by the start and the end), `session`, `device` (null when the call failed before a device was chosen), `method`, `what` (`tap "Pay"`, `type 12 characters`, `type a secret`, `batch of 3`). `phase: "end"`: `n`, `session`, `device`, `method`, `ok`, `lines` (the lines the agent got: an action's first line as the CLI prints it without `ok`, with its outcome, `tapped @e3 "Text" · new screen` (D198); a batch's step summaries; or `error: ...` and `hint: ...`), `ms`, `at` (`{x, y}` in points, where a tap landed), `path` (`[{x, y}, {x, y}]`, where a swipe or drag began and ended, D173), `what`, `code` (a failed call's `code_name`) |
| `inspect` | `device`, `w`, `h` (the screen in points), `elements`: `{ref, b: [x, y, w, h], line, tap}` for the screen the agent was last shown, `line` as `snapshot` prints it and `tap` the command that taps it; sent after a watched call that left a new screen (D173) |
| `devices` | `devices`: the list, sent when a device or a lease appeared or went (read every 500 ms) |
| `needs_user` | `device`, `message`, `hint?`: a call came back needing the person (unlock, Trust, a permission) |
| `progress` | `session`, `message`: a progress line of a call still running in that session, as a client that asked for progress lines gets it, masked like the call's text, sent whether or not that client asked (D198) |
| `lagged` | `missed`: the watcher read too slowly and lost events; a `devices` event follows with the list as it is |
| `takeover` | `device`, `on`, `session`: a person took the device over on the live page, or handed it back (D172) |
| `stopped` | `device`, `stopped`, and while `stopped` is true `on` (`phone` or `page`) and `at` (`HH:MM:SS`): the person stopped the agent on the device, or a person resumed it (D238, D240) |

The daemon never waits for a watcher: events go through a bounded channel written without waiting, and only while a watcher is connected.

### Video

`video` (`device?`, `attach?`) turns the connection into a stream of one device's screen (D169). The reply is `{device, connected}`: `connected` is whether the daemon holds a connection to the device. With `attach: true` and nobody holding the device, the daemon takes a lease for the watcher (it yields at once to any other session) and connects. After the reply the daemon pushes `video` notifications, `{"method": "video", "params": {device, flags, data, seq?, pts?, w?, h?}}`, until the connection closes; `data` is base64. `flags` adds: 1 a keyframe, 2 a parameter-set unit (Annex B SPS and PPS, which a decoder needs in front of the next keyframe), 4 reset (the first unit of a new start: drop the decoder), 8 `data` is a JPEG, 16 a PNG (a device with no stream, once a second, with `w` and `h`). A stream sent at 1/2/4 is the device's H.264 as it made it, `pts` in microseconds. A watcher that falls behind is sent the picture now and the units from there, flagged 4. While no connection to the device is held, nothing is sent.

With `binary: true` (D1040) the reply also holds `binary: true`, and everything after it on the connection is frames, not lines: `u32 length` (big endian, of what follows, at most 32 MiB), `u8 flags` as above, `u64 pts` (big endian microseconds; 0 for a picture), then the unit's or picture's bytes. One connection carries one device, and what the client sends after the call is not read; either side ends it by closing. A call that fails leaves the connection as it was. A farm host still sends its notifications as JSON over the link, and the daemon the client talks to turns them into frames. `live` asks for this.

### Why

`why` (`device?`) answers with what the daemon kept of the device's last 30 s (D218), taking no lease and sending the device nothing but one `video_barrier` and one read of the build of the app the calls were about, each given at most 2 s (D221, D241): `{device, model, os, app?: {id, name}, build?, now, earlier, since, calls, frames, video, first_change_area, significant_area}`. `earlier` counts the calls on this device that are no longer kept, and `since` is when the first call on it began (D268). Times are milliseconds since the Unix epoch. `calls` are the ended calls oldest first, each `{n, method, what, ok, lines, code?, at?, path?, touches?, settle_ms?, settled?, changed?, crashed?: {app, what}, screen?, after?: {unit, older_ms?, untimed?}, t0, t1}`: the fields of a watcher's `action` end event, the reply's settle and crash, each batch step's `at` in `touches`, and `screen`, the screen the call left, as `{w, h, elements: [{ref, b, line}], alerts?, app?, device?}`. `frames` are `[t, area]`, the changed area in square points of each frame a settle read. `video` is `null` or `{config, units: [{t, got, pts, key, data}], timed, until}`: the stream's parameter sets and its Annex-B units from a keyframe, in base64. `got` is when a unit reached the daemon; `t` is when the device showed it, its `pts` moved onto the daemon's clock by the device's clock in the last `video_barrier` answer (`timed`), else `got`. `until`, when the barrier passed, is the time before which no picture is missing. A call's `after` is the unit showing the screen it left: the last one shown by its `t1`, with `older_ms` when nothing after it is known, and `untimed` when the units are placed by `got`. Every secret any kept call carried is masked in all of it.

### Approval on the page

`approval_ask` (`device?`, `label`, `app?`, `category`, `why`, `details`) holds the call until a person answers on a page (D170) and replies `{answer: "allow" | "decline" | "nobody"}`; `nobody` is no page open, every page closed, or ten minutes. Watchers are sent `{kind: "approval", id, device, label, app, category, why, details}` and, when it ends, `{kind: "approval_closed", id}`; the `watch` reply lists the questions still open as `approvals`. `approval_answer` (`id`, `allow`) answers an open question and replies `{answered}`, false when none is open with that id. The id is 128 random bits sent only to watchers. Only the MCP server calls `approval_ask`, and only for a client that did not answer the guard's question itself.

### Takeover

`takeover` (`device?`, `on`) gives the calling session a person's lease on the device (D172) and replies `{device, taken}`. While it is held, every other session's call on that device waits in the daemon and is sent the progress line `a person has taken this phone over on the live page; this call waits until they hand it back`. `on: false`, or the end of the connection that took it, hands it back; each session's next call that acts then fails `handed_back` with the whole screen. `person` (`device?`, `input`) plays one input from the person who holds the lease: `{kind: "touch", path: [[x, y, t_ms], ...]}` with `x` and `y` as fractions of the screen (one point, or two at one place, is a tap), `{kind: "text", text}` (keystrokes), `{kind: "key", key}` (`enter`, `backspace`, `tab`, `escape`, `arrow_up`, ...), `{kind: "button", button}` (`back`, `home`, ...). It replies `{}` once the device took the input; it does not wait for the screen. Both are refused (`refused`) on a connection that greeted as `mcp`, and `person` from any session but the one holding the lease. A trace keeps a `text` input's length only.

### Stop

The agent pushes `{"ev": "stopped", "at": "HH:MM:SS"}` on every control stream when the person presses Volume Down twice (D239), and from then on answers every op that acts `ok: false` with `the person stopped the agent at HH:MM:SS`; the op `resume` clears it.

`stop` (`device?`, `at`) stops the agent on the device from the live page (D238, D240) and replies `{device, stopped: true, already}`; `at` is the page's clock, `HH:MM:SS`. A device stops by itself when the person presses Volume Down twice on it (D239). From then on every call on the device fails `user_stopped`, except `release`, a watcher's `video` and `resume`. `resume` (`device?`, `how?`: `terminal`, `page` or `agent`, the default) lifts it and replies `{device, resumed: true, on: "phone" | "page", at, by, summary}`, `by` saying what allowed it, or `{device, resumed: false}` when the device was not stopped. On a connection that greeted as `mcp` the daemon sets `how` itself and lifts the stop only with `approval: "autonomous"` (the agent's word that the person said yes) or `approval: "once"` and `approved` naming this stop; otherwise it answers `needs_approval` (-32019) with `category: "resume"`, `label: "Let the agent use <device> again"` and `details: ["stopped on the phone, Volume Down twice, HH:MM:SS"]`, which the MCP server asks the person about as a guarded tap (D255). Watchers are sent `{kind: "stopped", device, stopped: true, on, at}` and `{kind: "stopped", device, stopped: false}`.

### Errors

JSON-RPC `error` with `code` from the table, `message`, and `data: {code_name, hint, ...variant fields}` (architecture 4.7).

| Code | Name |
|---|---|
| -32001 | no_device |
| -32002 | ambiguous_device |
| -32003 | device_gone |
| -32004 | device_busy |
| -32005 | needs_user |
| -32006 | stale_ref (`data.screen`, when the session had seen a screen: what changed since the one it was last shown, or the whole screen when there is nothing to compare with, and `""` when nothing changed; the session's last screen is then this one, so its refs can be used at once. Decision D114) |
| -32007 | not_found (`data.screen` as for `stale_ref`, on a failed `act` or `check`) |
| -32008 | ambiguous |
| -32009 | off_screen (`data.behind_keyboard` is true when the keyboard covers the element; `data.covered_by` names a floating toolbar that covers it; `data.hid_keyboard` is true when the call hid the keyboard before it refused) |
| -32010 | version_mismatch |
| -32039 | scope_mismatch (`hello` asks for an app scope the daemon was not started with; run `phonedriver daemon stop`; decision D102) |
| -32011 | unsupported |
| -32012 | not_settled |
| -32013 | timeout |
| -32014 | automation_conflict |
| -32021 | device_driven (another phonedriver daemon owns the device's agent; `data.id`, `data.pid`, `data.host`; decision D34) |
| -32022 | disabled (a tap by ref or text names an element the app reports as disabled; nothing is sent; `data.ref`; a tap at `x,y` is never refused) |
| -32015 | transport |
| -32017 | no_app (`data.similar` lists installed apps that share a word with the name; when none does and at most 40 apps are installed, `data.installed` lists every installed app by name) |
| -32018 | unknown_key (`press` got a key it does not know; `data.valid` lists the keys) |
| -32020 | secret_field (a `type` with plain text into a password field, or a text field whose label, hint or id names a one-time code, without `secret`; `data.ref`, `data.kind` `password` or `code`; decision D31) |
| -32024 | point_off_screen (an `x,y` target outside the screen; `data.x`, `data.y`, and the screen's `data.w` and `data.h` in points; nothing is sent to the device) |
| -32025 | refused (the device answered and did not do what was asked: a setting it would not write, an unknown or read-only setting key, a `pm grant` that changed nothing; the message is the reason; nothing changed) |
| -32027 | not_as_expected (a `check` with `equals` read another value; `data: {what, shows?, expected}`; nothing was touched, and in a batch no later step ran) |
| -32033 | interrupted (the connection to the device dropped during an input, which may or may not have landed and is not sent again; the message says what is known, D740, D741. The CLI exits 4) |
| -32032 | assert_failed (an `assert` did not hold; `data: {kind, expected, actual, waited_ms, detail}`, and `data.step` in a replay; nothing was touched, and in a batch no later step ran. The CLI exits 6, D383) |
| -32029 | not_set (a field of a `set` read back as something else, or is not one `set` can put in a state; `data: {detail}`; the fields before it stay set and the ones after it were not tried, D147) |
| -32031 | user_stopped (the person stopped the agent on this device: Volume Down twice on the phone, or Stop on the live page; `data.on` `phone` or `page`, `data.at` the time on that clock; nothing was sent after the stop, and nothing is until the person lets it go on, D238, D255) |
| -32030 | handed_back (a person took the device over on the live page and handed it back since this session's last call; the call did nothing; `data.screen` is the whole screen as they left it, D172) |
| -32028 | not_picked (a `tap` with `select` opened no picker it can set, or the picker read back another value; `data: {detail, changed, screen?}`; nothing was confirmed, D122; iOS wheels take each step as it is made, so the detail says where they were left, D126, `changed` is true when wheels with no confirming button show something else than at first, and `screen` is the screen as it was left, D969) |
| -32026 | crashed (the daemon failed partway through the call, a bug: the call may have acted, and the device connects again on the next call; `daemon.log` has the failure) |
| -32023 | not_focused (a `type` without `into` when the screen shows no focused text field and no keyboard; nothing is typed; `data.fields` lists up to five text fields on screen) |
| -32019 | needs_approval (a tap or `type --submit` that spends money, deletes an account, or is in a category named in `ask`, without an `approval`; `data.label`, `data.app`, `data.category` (`payment`, `account`, `send`, `delete`, `install`), `data.details`; decisions D27 and D31) |
| -32016 | not_reached (`data.end` is `ended`, `stuck` or `limit`; `data.scrolls`, `data.last`) |

### The farm link (D405)

`phonedriver daemon --stdio` speaks one JSON object per line on stdin and stdout, ASCII only (`\uXXXX` for the rest), so any shell and terminal carries it. The host sends first: `{"farm":1,"version":"<phonedriver version>"}`; the agent machine refuses a version that is not its own (D411) and answers with its own. After that every frame names a channel `ch` (a number the agent machine picks): `{"ch":1,"open":true}` opens a connection to the host daemon's socket; `{"ch":1,"line":"<one protocol line, as section 1 defines it>"}` goes either way, unchanged; `{"ch":1,"close":true,"why":"…"}` ends it. Files use `{"ch":1,"stage":true}` (the host makes a staging folder under its `tmp`), `{"ch":1,"put":"<path>"}` then `{"ch":1,"data":"<base64>","eof":false}` frames of at most 48 KiB, answered by `{"ch":1,"stored":"<path>"}`; `{"ch":1,"get":"<path>"}` is answered by `data` frames; `{"ch":1,"del":"<path>"}` removes a staged file. A path outside the host's `tmp` and a file over 256 MiB are refused. A call that cannot reach a host fails with `-32040` (`host_down`).

## 2. Daemon ↔ Android agent

Two adb `localabstract:` streams to the agent's socket. The host writes one byte first on each stream to name it: `C` for control, `V` for video. The agent rejects a third stream. A lane whose control stream closed without a `bye` is kept 10 s for a `hello` that claims it again, over any adb connection, and a hidden display's encoder is replaced for each video stream after its first, so the new stream starts with a codec header and a picture (D820).

### Control stream

Frames: `u32 big-endian length` + UTF-8 JSON. Requests carry `id`; replies echo it and carry `now_us`, the device's `System.nanoTime` in µs when the reply was made, the clock a frame's `pts_us` counts (D269); events have no `id`.

```json
→ {"id":1,"op":"hello","version":"0.1.0","token":"<64 hex chars written to the agent's stdin at launch>"}
← {"id":1,"ok":true,"api":37,"model":"Pixel 9","density":2.625,"display":{"w":1080,"h":2400,"rotation":0}}
(a `hello` that carries "display":"hidden", and for a lane "lane":"<name>", opens a virtual display for this connection and adds "hidden_display":<id> to the reply; `display` is then that display's size. The video connection's first frame carries the same two fields. A control `hello` for a lane that an older control connection holds takes the lane: the agent shuts the older connection and waits up to 3 s for its thread to let go (D515); `lane in use: <name>` is the refusal after that. Other refusals: `hidden display: <why>`)
```

`hello` with the right token must be the first frame on the control stream. On the video stream, the frame after the `V` byte is `u32 length + {"token": "..."}`. A wrong or missing token closes the stream with no reply.

| op | Request fields (device px) | Reply |
|---|---|---|
| `hello` | `version` | device facts |
| `tree` | `have?` (the `gen` of the tree the host holds), `fresh?` (walk even if nothing was heard, D640), `audit?` | `{gen, windows:[{id, type, package, layer, bounds}], nodes:[RawNode], bar?}`, or, when `have` names the agent's last walk, `{gen, same:true}` for a screen that is unchanged, or `{gen, from, windows, bar?, patch, p}`: `patch` lists the nodes in order, each item either `[start, count]`, that run of the nodes of tree `from`, or a `RawNode` without `p`, and `p` is every node's parent index. A patch is sent only when it is shorter than the nodes. Every reply but a `same` also carries `nav`, the fields of the `navigation` op, except on a hidden display (D683). Every reply, a `same` too, carries `off: true` while the phone's own screen is off, except on a hidden display (D888). `distrusted: [package]` names, once, apps a sampled walk caught changing unannounced. With `audit`, `audit` is a whole walk of the same moment and `audit_stirred` says something changed while it ran (D635 to D638). In the whole form, every node is listed with its `v`/`V` flags, and full-width status and navigation bar windows (at most a tenth of the screen high, on the top or bottom edge) are left out, and the host takes the three buttons out of a launcher's navigation bar (D913); `bar` is the bottom edge in pixels of the status bar left out, when there was one |
| `shown` | `nodes:[index]`, indices into the last `snapshot`'s `nodes` | `{shown:[bool]}`: XCTest's visibility attribute for each, about 7 ms an element; the daemon asks only about a list that text lies over (decision D964) |
| `gesture` | `pointers:[{id, path:[{x, y, t_ms}]}]` | `{}` after the final UP is delivered |
| `key` | `keycode, meta?, action?: "down"|"up"|"press"` | `{}` |
| `text` | `mode` (`paste`, `set`, `keys`), `text`, `sensitive?` (marks the clip `IS_SENSITIVE`, also the paste that `set` falls back to) | `{}`; `set` acts on the focused input field; `keys` fails with `unmappable character U+XXXX at N` before typing anything |
| `shell` | `command`, `timeout_ms?` (default 30000) | `{exit, stdout, stderr, timed_out}`; runs `sh -c` as the shell user on a thread of its own, each stream capped at 1 MiB, killed at the timeout with exit 124 |
| `clipboard_get` / `clipboard_set` | `text` (set), `sensitive?` | `{text}` (get; null when empty) |
| `apps` | `all?` | `{apps:[{package, label, system}]}` |
| `launch` | `package`, `fresh?` | `{}`; `fresh` starts the app's launcher activity with its task cleared (`FLAG_ACTIVITY_CLEAR_TASK`), which `launch` with `restart` sends (decision D112) |
| `shortcuts` | `package` | `{shortcuts:[{id, name, long?, enabled, message?, manifest, rank}]}`: the app's manifest and dynamic launcher shortcuts (`LauncherApps` as `com.android.shell`, D572) |
| `start_shortcut` | `package`, `shortcut` (its id; `id` is the channel's) | `{}`; starts it |
| `open_url` | `url` | `{package}` that handled it |
| `notifications` | none | `{}` (expands the shade) |
| `active_notifications` | none | `{device_ms, posted:[{key, package, title?, text?, big_text?, posted_ms, ongoing, group_summary}]}`: the notification service's own objects, read by registering a listener for the call, `posted_ms` the service's post time and not the sender's `when` (D996); `{refused: true, device_ms}` where the shell may not, as on Android 8 and 9, which the daemon then reads from `dumpsys` (D788, D856) |
| `state` | none | `{screen_on, locked, secure_keyguard, ime_visible, foreground}` |
| `calendar_names` | `package?` | `{locale, months, am, pm}`: the twelve months, each as the forms `MMMM`, `LLLL`, `MMM`, `LLL` of `SimpleDateFormat`, and the words for the two halves of the day, in the language the app is drawn in: the app's own language when one is set for it (`ILocaleManager.getApplicationLocales`, Android 13), else the system's as `ActivityManager.getConfiguration` gives it now (the agent's own default is the language of the moment it started). `tap` with `select` reads a picker with them (decision D125) |
| `caret` | none | `{x, top, bottom}` in screen pixels, where the focused editable field draws its caret, from `EXTRA_DATA_TEXT_CHARACTER_LOCATION_KEY` for the character beside it; `{empty: [left, top, right, bottom]}` for a focused field with nothing in it (a hint is nothing); `{}` for no such field, a selection, or a field that gives no character places. No text is returned (D854) |
| `power` | none | `{screen_on, locked, secure_keyguard, focused}` (`focused`: an accessibility window has input focus); cheap, read before every action |
| `sync_frame` | none | `{}`; next video frame is a keyframe |
| `video_size` | `full` (bool) | `{width, height}` of the stream once its encoder runs at the size asked for. With `full`, the size the stream was asked for at its start; without, a software encoder's cap of 1280 pixels on the long side again. A hardware encoder, or a stream already at that size, answers at once. The host waits for a picture under that size before `record start` answers (D320) |
| `video_barrier` | `barrier` (u64), `presented?` (bool) | `now_us`, `wait_ms`, `drawn_us?`; with `presented`, `drawn_us` is when the newest frame any window on the display presented reached the screen (`UiAutomation.getWindowContentFrameStats`, µs of `System.nanoTime`), sent only while the encoder's frame times count that clock; the settle waits for a frame stamped at or after it (D284). `now_us` is the device's `System.nanoTime` in µs when it took the request, the clock a frame's `pts_us` counts (D221); the agent writes a barrier packet with that number into the video stream (below) once its encoder has given out what the screen showed when the request came. `wait_ms` is how much longer than usual that may take: 0 while the encoder keeps up. The number is not sent as `id`, which is the request's own (decision D74) |
| `wake` | none | `{}` |
| `bye` | none | no reply: the host is done with this lane, which is dropped when the control stream closes instead of being kept for a host that comes back (D820) |

`RawNode` (flat; tree order is preorder). Empty and false fields are omitted to keep the payload small.
```json
{"p":-1,"w":12,"id":"com.android.settings:id/switch_widget","cls":"android.widget.Switch",
 "text":"","desc":"Dark theme","hint":"","sd":"On","b":[900,812,1040,960],
 "f":"vVcCeH", "a":["tap","long_tap","scroll_down"],
 "range":{"min":0,"max":100,"cur":64,"type":"int"},
 "coll":{"rows":1000,"cols":1},"item":{"row":17,"col":0},
 "n":"1234"}
```

| Key | Source (Android API) | Meaning |
|---|---|---|
| `p` | | parent index, -1 for a window root |
| `w` | `getWindowId` | window id |
| `id` | `getViewIdResourceName` | resource id |
| `cls` | `getClassName` | class name |
| `text` | `getText` | text; masked bullets for password fields |
| `desc` | `getContentDescription` | content description |
| `hint` | `getHintText` (API 26) | placeholder |
| `sd` | `getStateDescription` (API 30) | state text, for example "On", "64 percent" |
| `b` | `getBoundsInScreen` | `[l,t,r,b]` in px, clipped to the screen and to the views around it |
| `ow` | width of `getBoundsInParent` | the view's own width in px; only when wider than `b` (D586) |
| `f` | flags: `v` visible, `V` visible-to-user, `c` checkable, `C` checked, `e` enabled, `E` editable, `F` focused, `s` selected, `P` password, `S` scrollable, `H` heading (`isHeading`, API 28), `X` expanded, `x` collapsed (from `ACTION_EXPAND`/`ACTION_COLLAPSE` availability), `h` showing hint text (`isShowingHintText`) | |
| `a` | `getActionList` | `tap`, `long_tap`, `set_text`, `scroll_fwd`, `scroll_back`, `scroll_up`, `scroll_down`, `scroll_left`, `scroll_right` (the directional ones from API 23 `AccessibilityAction.ACTION_SCROLL_*`) |
| `range` | `getRangeInfo` | sliders and progress |
| `coll`, `item` | `getCollectionInfo`, `getCollectionItemInfo` | list size and row position ("Row 17 of 1000" without scrolling) |
| `rd` | `getExtras()` key `AccessibilityNodeInfo.roleDescription` | Compose role description (`Switch`, `Checkbox`, `Radio button`, `Tab`, `Button`, `Image`, `Dropdown list`); omitted when absent |
| `n` | hidden `getSourceNodeId` via reflection | source id for ref continuity (architecture 4.3); omitted when unavailable |
| `z` | `getDrawingOrder` (API 24) | where the view is drawn among its siblings, the order touches try them in, last first; omitted when 0 (D222) |

`Element.value` comes from `sd`, else `range`, else editable `text`. `scrollable↓` and friends come from the directional scroll actions; when only `scroll_fwd`/`scroll_back` exist, the axis comes from the collection shape (`cols > rows` means horizontal).

Events:
```json
{"ev":"window_changed","w":12,"pkg":"com.android.settings","t":123456789}
{"ev":"display_changed","w":1080,"h":2400,"rotation":1,"density":2.625}
{"ev":"state","locked":true}
{"ev":"fault_watch","live":true}
{"ev":"crashed","process":"com.example","short":"java.lang.IllegalStateException","long":"no sender","stack":"java.lang.IllegalStateException: no sender\n\tat com.example.Form.send(Form.java:12)"}
{"ev":"not_responding","process":"com.example","what":"Input dispatching timed out (…)"}
```

The last three come only from an agent started with `crash_push` after its socket name, which a daemon does when it was started with `PHONEDRIVER_CRASH_PUSH=1` (D685). `fault_watch` says whether the agent holds Android's activity controller (D681). It is sent once the agent has read who holds it (after the hello reply when that is already known), again at every later read, and at every `activityStarting` and `activityResuming` Android calls, so each `"live":true` also says nothing was missed up to it. While it is `live`, `crashed` is sent as Android reports an app's crash and `not_responding` as Android declares that an app stopped answering. Each of these events carries `dropped`, how many the agent has thrown away because the host was not reading (it queues none behind 64 frames and never waits); more than before ends what the watch had covered. `fault_watch` also carries `slowest_us`, the longest one of Android's calls has been held in the agent. `process` is the process name, `stack` the exception's line and up to 128 of its `at` lines, never cut inside a line, and `what` Android's own annotation, which the host cuts before its first `(` or `{`. An event is written before Android goes on, so it reaches the host before the reply to any request the agent answers afterwards.

### Video stream

After the `V` byte, the agent sends one codec header:
`u32 codec fourcc ("h264") | u32 width | u32 height`.

Then frames:
`u64 pts_us | u8 flags (bit0 config, bit1 keyframe) | u32 length | bytes (Annex-B)`.

On display change the agent sends a new codec header preceded by a frame with `pts_us = u64::MAX` and length 0.

A barrier packet answers `video_barrier`: `pts_us = 0`, `flags` bit2 set, length 8, and the request's `barrier` number as a big-endian `u64`. The host reads packets in order, so when it has decoded the barrier every frame the agent wrote before it has been shown. The agent writes it after the encoder output on hand when its last frame came out within 100 ms of its presentation time. When that frame was later than that, the encoder is behind, and the barrier is held until a frame presented after the request has been written, or until the encoder has given nothing for 100 ms plus twice that lateness.

## 3. Daemon ↔ PhonedriverRunner

One TCP stream to the runner's port: 27753 on a physical device (reached through the idevice provider), or on a simulator the port the daemon assigned through the `PHONEDRIVER_PORT` environment variable (the first free port from 27753 up to 27784, one per running simulator; simulators share the host's loopback). Same `u32` big-endian length + JSON framing as the Android control stream. On a simulator the runner listens on `127.0.0.1` only; on a device on all interfaces. Off a Mac on Wi-Fi the daemon opens the port inside the remote pairing's tunnel (decision D106).

The runner is started with a token, 64 hex characters in its environment (`PHONEDRIVER_TOKEN`). The first frame on a connection must be:

```
→ {"id":1,"op":"hello","version":"0.2.0","nonce":"<32 hex chars, fresh>","proof":"<hex HMAC-SHA256 under the token of host:<nonce>>"}
← {"id":1,"ok":true,...,"proof":"<hex HMAC-SHA256 under the token of runner:<nonce>>"}
```

The runner compares the proof in constant time and refuses a nonce it has accepted before. Any other first frame, a wrong proof, or a first frame over 4 KB gets `{"ok":false,"error":{"code":"unauthorized",...}}` and the connection is closed. The daemon uses the runner only when the reply's `proof` checks. The token never crosses the connection. One connection at a time: a new connection that proves the token closes the previous one; one that does not leaves it alone.

After the first frame the runner reads the next one without waiting for its reply, and a reply is matched to its request by `id`, not by order (decision D671). `gesture`, `type`, `key`, `awake`, `button`, `activate`, `terminate`, `open_url` and `landed` run one at a time in the order they came, since XCTest fails an event given while another plays. The other ops only read and are answered at once, also while an input runs. The daemon sends one request at a time.

Every request carries `id` and `op`. A reply echoes `id` and adds `ok: true` plus the op's fields, or `ok: false` and `error: {code, message}` with `code` one of `bad_request` (malformed frame, unknown op, missing or ill-typed field), `unsupported` (the op cannot work here), `failed` (XCTest refused or failed; `message` is XCTest's first line).

| op | Request | Reply |
|---|---|---|
| `hello` | `version`; on the first frame also `nonce` and `proof` | `{version, ios, model, screen:{w,h,scale}, udid?, build?}` and `proof` on the first frame (points; `version` is `0.2.0`; `model` is the machine id, for example `iPhone18,3`; on a simulator `udid` is the simulator's, from `SIMULATOR_UDID`; `build` echoes the `PHONEDRIVER_BUILD` the daemon launched it with, the hash of the runner sources) |
| `snapshot` | `max_depth` (default 62; XCTest fails a read that goes deeper) | `{app:{bundle_id, pid}, nodes:[RawNode], alerts?, bar?, cut?}` with bounds in points; `bar` is the bottom edge of SpringBoard's status bar, asked for once for each width of the app. Below each element on the last level of a read the runner reads `max_depth` levels again, up to 32 such reads, and joins them into `nodes`; `cut: true` says elements those reads did not reach are missing (decision D4) |
| `gesture` | `pointers:[{path:[{x,y,t_ms}]}]` (points, 1 to 5 pointers, `t_ms` non-decreasing), `early?` | `{}` once XCTest has finished the event, about 200 ms after the last lift. With `early: true`, `{}` 40 ms after the last scheduled lift; the runner's next input waits for XCTest to finish it first, and a failure is that request's error with nothing sent. The daemon sets `early` on a gesture whose fingers lift where they went down, within 100 ms, and that ends within 300 ms (decision D672) |
| `landed` | none | `{}` once XCTest has finished a gesture answered `early`, or at once when none is open; its failure is the error. A read sent after an early reply without `landed` can come before the app drew (decision D673) |
| `screenshot` | `quality (0..100, default 80), format: "jpeg"|"png"|"luma"` (default `jpeg`), `scale?` (output pixels per point, above 0 and at most 4; 0 or absent means native pixels; required for `luma`) | `{data_b64, w, h}` (`w`, `h` in pixels); `luma` is one byte of gray per pixel, rows top to bottom, no header |
| `type` | `text`, `speed?` (characters per second, default 60) | `{}` |
| `key` | `key` (an `XCUIKeyboardKey` string or a character), `modifiers?` (`"command"`, `"shift"`, `"option"`, `"control"`) | `{}` after the key is delivered |
| `button` | `name: "home"|"volume_up"|"volume_down"|"lock"|"landscape"|"portrait"` | `{}`; volume is `unsupported` on the Simulator; `landscape` and `portrait` set `XCUIDevice.orientation` (decision D78) |
| `activate` | `bundle_id` | `{}` |
| `terminate` | `bundle_id` | `{}`, once the app is not running; an app that is still running is an error |
| `calendar_names` | none | `{locale, months, am, pm}` as the Android op gives them, from `NSDateFormatter` in the Gregorian calendar: each month's `monthSymbols`, `standaloneMonthSymbols`, `shortMonthSymbols` and `shortStandaloneMonthSymbols` in the system's language and then the same four in English, and `AMSymbol`, `PMSymbol` in both. English is there because an app with no translation for the system's language is drawn in English (decision D126) |
| `open_url` | `url` | `{}` (XCTest's daemon proxy, `_XCT_openDefaultApplicationForURL:completion:`, so the address is written in no log the runner keeps, decision D694; unlike `simctl openurl`, raises no "Open in …?" confirmation) |

`snapshot` covers the first of `XCAXClient_iOS activeApplications` (the foreground app). Its attribute list is fixed (label, value, identifier, frame, element type, traits, placeholder value, native focus); a request-chosen list was planned and dropped because nothing needs it.

`type` sends key events to whatever has keyboard focus, through a synthesized text-input event with redaction, so the text never reaches XCTest's activity log, xcodebuild's output or the `.xcresult` bundle. With no focused field the keys are dropped and the reply is still `{}`; the daemon checks the field afterwards (`verified` in `ActionResult`). At `speed` 5000 the runner entered 102 mixed characters (accents, CJK, Arabic, emoji with skin tone) exactly in 267 ms on the iOS 26.5 Simulator; the Simulator tier uses that speed for `paste` mode (architecture 7.3). A newline goes through `type` (`"\n"`): `key` with `"\r"` or `"\n"` did not insert one in a multi-line field.

On the Simulator the daemon also runs simio (decision D93), a helper that speaks one JSON object per line over its stdin and stdout and answers `{"ok":true}` once it holds the device, or `{"ok":false,"error":...}`. Started as `simio <udid> <developer dir> touch`, it takes `{"op":"touch","path":[{"x","y","t_ms"}]}` (one finger, portrait points) and answers when the lift is delivered. Started with `frames <pixels per point>`, it prints `{"w","h","y":<base64 luma>}` each time the screen buffer is written, at most every 16 ms, and `{"locked":bool}` first and on each change, and exits when its parent or the Simulator stops.

iOS `RawNode` uses the same keys as Android with `cls` set to the `XCUIElementType` name and `n` and `w` omitted. `text` is `label`, `desc` is unused, `sd` is `value`, `hint` is `placeholderValue`, `id` is `identifier`, `b` is `[l,t,r,b]` in points rounded to 1/100. Flags: `v` and `V` when the frame intersects the application's frame (`core::prune` drops nodes without `V`); `e` enabled; `s` selected; `F` focused; `c` for switch, toggle and checkbox, plus `C` when the value is `1`; `E` for text field, secure text field, search field and text view; `P` for secure text field; `S` for scroll view, table, collection view and web view. `a` is `["tap"]` for button, cell, link, switch, toggle, checkbox, radio button, tab, menu item, key, icon and the text-entry types; no other actions are emitted.

## 4. Fixture format

Real trees captured for golden tests are stored as the device wire JSON (`tree` or `snapshot` reply) under `crates/core/tests/fixtures/<platform>/<name>.json`, with a sibling `.png` screenshot for humans. Capture with `phonedriver snapshot --save-fixture <name>` (Phase 2 task 2.7; the files go to `crates/core/tests/fixtures/<platform>/` or `--fixture-dir`). The JSON is the device's own `tree` reply without `id` and `ok`, plus a top-level `density` key; core tests read the density from the file. Older `real_*` fixtures have no `density` key (2.625).
