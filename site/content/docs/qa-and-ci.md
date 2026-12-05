---
title: How to assert, heal and compare builds in a saved mobile test
seo: Assertions, self-healing replays and build diffs for mobile CI
nav: QA and CI
meta: Turn a saved phonedriver run into a test with no model. Assertions, replay --heal, chaos and personas, a locale and theme matrix, store pictures and a diff of two builds.
description: A saved run becomes a test with no model in it. assert holds the screen to a condition, replay --heal rebinds a renamed control, matrix runs one file under every setting, and diff-builds compares two builds.
updated: 2026-12-04
date: 2026-12-04
---

A run an agent saved replays with no model. These commands make that replay a test: they check the screen, survive a renamed button, repeat the run under other settings and compare two builds. [Replay in CI](/docs/replay-in-ci/) covers `save`, `replay` and the GitHub Action they run in.

## Hold the screen to a condition

`phonedriver assert` fails with a reason you can quote and exit code 6 when the screen is not as it should be. It touches nothing.

```console
$ phonedriver assert text "Order placed"
asserted "Order placed" is on the screen
$ phonedriver assert value Total "€24.99"
error: assert failed: "Total" shows "€25.99", not "€24.99" (waited 5.0 s)
$ phonedriver assert pixels home.png --region 0,80,360,300 --tolerance 1
asserted the screen matches home.png (0.0% differs, up to 1% allowed)
```

| Assertion | Holds when |
|---|---|
| `text TEXT`, `no-text TEXT` | an element's label or value holds the text, or none does |
| `value TARGET EXPECTED` | what `check` reads for the target equals the value |
| `screen TEXT` | a label is the whole text |
| `pixels FILE` | the screen matches the baseline picture within `--tolerance` percent |
| `audit` | `snapshot --audit` finds no unnamed or faulty control |
| `net clean`, `net seen TEXT` | no request failed since the last action, or one whose address holds the text was seen |
| `perf LIMIT...` | the app in front is within limits such as `jank<=5` and `mem_mb<=250` |
| `storage CHECK...` | the app's stored data passes `clean`, `max-added=N` or `no-secrets` against the session's baseline |

A condition that can come true by itself waits for it, up to 5 s or `--timeout`. One that says nothing is there is read once after the screen settled, since waiting would only hide a late error.

`save` keeps each assertion as a step, and `replay` stops at the first that fails. `replay --keep-going` lists every one. Exit 6 is a test that failed; exit 1 and 4 are a run that could not run.

`replay --invariant` holds a condition after every step:

```console
$ phonedriver replay writes.steps --invariant storage:no-secrets
error: step 2 of 3 (tap "Write token") failed: invariant `storage:no-secrets` broke after it: assert failed: dev.phonedriver.testbed wrote what looks like a secret since the baseline: pref settings auth_token: added •••(58)
```

## A control that was renamed

A tap is saved with where its control sat: its kind, its place among the controls beside it and their labels. When a replay cannot find the label a step names, `--heal` looks for the one control of that kind in that place, taps it and says why:

```console
$ phonedriver replay run.steps --heal
replayed 3 steps in 4.1 s, 1 step healed; `replay run.steps --heal --write` saves them there
2. tapped @e34 "Seven" · healed: "b7" is gone; the button now called "Seven" (id q7) sits between "b6" and "b8", where it was
```

It writes nothing to the file without `--write`, and then only once every step has passed. It refuses when more than one control fits the place, when the control there is of another kind, and when the control is one the [approval guard](/docs/approval-guard/) asks about. A step that pays, deletes or sends is saved again, never rebound.

## Shake the run

`--chaos` interrupts the app between steps: the screen rotated, the app sent to the background and back, its process killed and brought back, a low-memory signal, a notification, three seconds with no network. The same seed injects the same interruptions in the same gaps.

```console
$ phonedriver replay checkout.steps --chaos 7:50
...
chaos seed 7 (50%): rotate before step 2, notification before step 3
```

Nothing is injected before a step that spends money, deletes or changes an account.

`--persona` runs the file once for each of a fixed set of values in its blanks, with no model and no network:

```console
$ phonedriver replay register.steps --persona edge-unicode,rtl-arabic,long-names,leap-day,invalid-email
replay register.steps · 5 personas = 5 runs · 5 passed, 0 failed
```

## One run under every setting

```console
$ phonedriver matrix checkout.steps --locale en-US,de-DE,ja-JP --theme light,dark --font 1,1.3 --text
matrix checkout.steps · 3 locale x 2 theme x 2 font = 12 runs · 12 passed, 0 failed · 1 clipped, 1 untranslated
clipped at step 1: "Zahlungsinformationen speichern" shows "Zahlungsinfo..." · 4 of the runs: de-DE light 1; de-DE light 1.3; de-DE dark 1...
untranslated at step 1: "Sign out" is as in en-US · 4 of the runs: de-DE light 1; ...
```

Each run pins its values on the device, replays, and puts them back. The lists are `--locale`, `--theme`, `--font`, `--tz`, `--clock`, `--time`, `--battery`, `--wifi` and, on an Android emulator, `--network`. With `--text` it reports a label the pixels show cut short and a string left in the first locale's language. `--on a,b,c` spreads the runs over several devices.

## Store pictures

```console
$ phonedriver store-shots mark home      # in a session: mark the moment; `save` keeps it as a step
$ phonedriver store-shots run checkout.steps --sizes android-phone,android-tablet-10 --locales en-US,de-DE
store-shots checkout.steps · 8 pictures in store-shots-checkout/ · 8 at the store size · manifest.json
```

Each size and language replays the run with the screen size, the language and a clean status bar pinned. `manifest.json` lists each picture with its pixel size, the size the store takes and whether the two are equal. The sizes were read from Apple's and Google's pages on 2 December 2026. A Simulator is the size of its model, so `--sizes` for an iPhone names the size the device is, and the manifest says when it is not.

## Compare two builds

```console
$ phonedriver --device sim:<udid> diff-builds release.steps --old old/Testbed.app --new new/Testbed.app
diff-builds release.steps: 5 differences · old 1.0 (1), new 1.0 (1) · 3 runs of each, in turns
step 2 open putb://tab/release: button "Pay" now reads "Pay now"
step 2 open putb://tab/release: 2 regions of the screen differ (1.1% of it)
step 2 open putb://tab/release: new finding: text "Prices include tax": contrast under 3:1
step 3 tap "Load total": 2 regions of the screen differ (1.1% of it)
step 3 tap "Load total": last drew 58 → 221 ms after the action (median of 3)
report: diff-builds-2026-12-02-0926/report.html
```

Each round plays the file on the old build and then the new, removing the app and installing the build before every run. A difference counts only when every round shows it. After each step it compares what the screen says, its pixels, the audit's findings and how long the step took, and at the end the app's memory. It exits 1 when something differs. `report.html` shows the two screens of each step side by side.

In the GitHub Action, `pr-visuals: true` with `app` and `base-app` runs `diff-builds` on the pull request's two builds and keeps one comment on the pull request, with each differing step's two screens side by side:

```yaml
- uses: hridaya423/phonedriver@v0.2.0
  with:
    app: app/build/outputs/apk/debug/app-debug.apk
    base-app: base/app/build/outputs/apk/debug/app-debug.apk
    runs: e2e/*.steps
    pr-visuals: true
```

The job needs `contents: write` and `pull-requests: write`. The pictures go to a `phonedriver-pr-visuals/` branch of the same repository, deleted when the pull request closes. [The reference]({{REPO}}/blob/main/docs/reference.md) has the whole workflow.

## A bug report on one page

```console
$ phonedriver bug
ok wrote bug-2026-11-29-1412.html and bug-2026-11-29-1412.steps (11 s, 12 calls, 1 crash) · 5.3 MB · nothing was sent anywhere
```

The page opens from disk with no server and fetches nothing. It has the screen's video, each call on a timeline with the elements it saw drawn over the screen, the crash if there was one, the requests that failed, and the steps file that replays the run. A typed secret is in none of it, and no device id, serial or folder of your computer is written. `bug --md` prints the report as Markdown.

Run `bug` in the session that met the bug. The steps reach back 10 minutes and the video 30 s.

## Limits

- **Pins need an emulator or a Simulator.** A physical phone refuses every setting `matrix` and `store-shots` pin, and `diff-builds` and `--chaos` refuse a phone.
- **`--heal` on a physical iPhone or iPad** has not been tried and is refused.
- **`net clean` and `net seen`** hear a web page's requests on Android, and on iOS an app started with `launch <app> --net`. With nothing to hear they are refused.
- **An Android emulator's frame times** come from the computer's GPU and say little about a phone's.
- **`pr-visuals`** ran on GitHub on one Android pull request in a private repository. iOS ran against the Action's own script only. A public repository and a pull request from a fork have not been tried.
- **The bug page** was checked in Chrome. A device with no video stream gets a page drawn from what phonedriver read.
