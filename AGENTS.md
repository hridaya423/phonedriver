# phonedriver: rules for agents working in this repo

phonedriver lets AI agents see and operate Android and iOS devices. The design is in `docs/`.

## Start here

1. Read `progress.md`. It says where the last session stopped.
2. Read `docs/architecture.md` sections the current task names. Read `docs/decisions.md` before changing any design choice.
3. Execute with the `executing-plans` skill, task by task.

## Rules

- **Plans are the contract.** If reality disagrees with a plan (a spike result, an API that does not exist), update the plan, `docs/architecture.md`, and `docs/decisions.md` in the same commit, and say why in `progress.md`. Do not silently diverge.
- **No test by default.** Most changes ship without a new test, and a decision, a bug fix or a new function does not earn one by existing. Before you write a test, answer these in your head and stop at the first "no":
  1. Can you name a plausible bug it catches, and what a user or an agent would lose by that bug? A slightly worse reply on one odd screen is not enough.
  2. Would every test that already exists still pass with that bug in place? If one would fail, you are done.
  3. Would the test survive a refactor that keeps the behavior?
  4. Is it one of these: a property over a hard algorithm, a safety invariant (secrets, the approval guard, never clobbering user files, input never sent twice), one contract per reply shape, a recorded device format, a regression in a hard path (diff, refs, settle, races, device protocol), or the only live proof of a capability?

  If all four hold, add a row to an existing table before a new function, and put the test's name and the bug it catches in the commit message. A test nobody can say that about gets deleted, whoever wrote it: when you touch a file and meet one, remove it. No tests of wording, constants, call counts, derives, defaults, argument parsing or private helpers, no tests of our own fakes, and no twins per platform, layer or entry point. Prove a change by running it (see Evidence), not by leaving a test behind. Device behavior is proven against the testbed apps' event logs, not against our own replies.
- **Evidence.** After each task, append to `progress.md`: what changed, the command you ran, and the output that proved it. Look at every screenshot and rendered snapshot you claim is right.
- **Build with cargo** (`blaze` where it is installed). While you work, run what your change can affect: `cargo test --locked -p <crate> -- <module>::`. CI runs the whole suite on three OSes, so test on a second machine only for platform code.
- For a single CLI integration check in a disposable checkout, use the [one-off test command](CONTRIBUTING.md#one-off-cli-tests). Keep the normal build for edit loops, stack and timing checks.
- For a fresh build on a busy Windows hard drive, [put the Cargo target on an SSD](CONTRIBUTING.md#windows-builds-on-a-busy-disk) if space permits.
- **Keep `target/` small.** When you finish and no other build is using the folder, `rm -rf target/debug/incremental`: it is most of the folder, and the dependency builds that `cargo clean` would also drop stay. For a build you will not edit after, set `CARGO_INCREMENTAL=0`; never in an edit loop, where one edit then costs 3 to 30 times the CPU.
- **No comments** except license headers, public API docs, and external constraints the code cannot express (for example "dtuhidd drops HID events unless a media stream is active").
- **No speculative code.** No traits with one implementation (the `Device` trait has two plus a fake), no retries or fallbacks without an observed failure written next to them.
- **Spikes are throwaway.** They live in `spikes/` and are deleted at the end of their phase. Their results live in `docs/spikes/`.
- **No telemetry, ever** (decision D9). Never add code that sends data anywhere except the device, for DDI mounting Apple, the pinned DDI download that `ios setup --download-ddi` makes when asked (D96), and the pinned Platform-Tools download that `doctor` makes when the person says yes (D146).
- **Secrets.** Text passed with `--secret` must never reach logs, traces, errors, or test output.

## Machines

- **MacBook** (where this repo lives): Rust, Xcode 27, Android build-tools 37 at `/opt/homebrew/share/android-commandlinetools`, `d8`, `adb`, JDK 17. Never drive GUIs on its screen.
- **win-pc**: Android emulators (`Pixel_API_37`; create `Pixel_API_26` and `Pixel_Tablet_API_37`), SDK at `D:\Android\Sdk`. Reach its adb server with `ssh -N -L 5038:127.0.0.1:5037 win-pc` and `ADB_SERVER_SOCKET=tcp:127.0.0.1:5038`.
- **Mac mini**: iOS simulators and anything with a GUI. Shell and files through the cua Space `mini`; its screen through the `mini-desktop` MCP.
- **Physical phones and tablets** belong to people. Ask the user before touching any of them.

## Stop and ask (one-way doors)

Driving or installing on a physical device; updating a device's OS; downloading DDI images without Xcode from anywhere but D96's pinned source; creating a remote, pushing, or publishing; choosing the license. Ask one question at a time with a recommendation.

## Commits

One local commit per task, if the user approved commits for the session (ask once at the start). Never push.
