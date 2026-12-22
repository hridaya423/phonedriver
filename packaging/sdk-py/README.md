# phonedriver-sdk (Python)

Write a mobile test in Python. It drives a real device or an emulator through [phonedriver](https://phonedriver.dev) with no model in the loop: each call goes straight to the phonedriver daemon, each result is typed, each refusal is an exception class with its hint and the screen it happened on. Python 3.9 or later, standard library only, with a synchronous `Phone` and an asyncio `AsyncPhone`.

```python
from phonedriver import connect

phone = connect("android:emulator-5554")
phone.launch("com.example.app", restart=True)
phone.tap("Sign in")
phone.type("ada@example.com", into="Email")
phone.type(os.environ["PASSWORD"], into="Password", secret=True)
phone.tap("Continue")
phone.check("Welcome", equals="Ada")
phone.close()
```

It needs the `phonedriver` binary (`phonedriver` on the path, or the one `npx -y phonedriver --version` downloads and caches; or pass `bin=`, or set `PHONEDRIVER_BIN`).

## How it works

`connect()` opens the daemon's socket (a named pipe on Windows) and speaks its JSON-RPC protocol directly. When no daemon listens, the `phonedriver` binary starts one. The SDK needs phonedriver 0.2.0 or newer: with an older one `connect()` raises `VersionMismatch`. Each phone is a session of its own: it holds the device's lease until `close()` runs or your test process dies. Calls on one phone run one at a time. `Phone(...)` alone does nothing until its first call or `with`; `connect()`, `with_phone()` and the pytest fixture connect at once.

A call with no answer in `call_timeout` (300 s) raises `ServerError` and closes the connection, which tells the daemon to end the call. The next call opens a new session (`phone.session` changes) and, if the daemon still holds the device for the old one, waits for it within its own timeout. When the daemon goes away or is restarted, the next call reconnects the same way, and sets again the standing orders that `expect` with `keep` set. A call that was already sent is never sent again.

A daemon of another version is shut down and replaced only when it reports no other client and no device is leased by a session still at work. Otherwise `connect()` raises `VersionMismatch` and leaves it running: run `phonedriver daemon stop` when the others are done.

## asyncio

`AsyncPhone` has the same calls, arguments and replies, awaited. Each runs on a thread of the phone's own, so the event loop is never blocked; calls on one phone still run one at a time, in order.

```python
from phonedriver import async_phone

async def test_signs_in() -> None:
    async with async_phone("android:emulator-5554") as phone:
        await phone.launch("com.example.app", restart=True)
        await phone.tap("Sign in")
```

Cancelling a call (`asyncio.wait_for`, a task group) drops it if it has not started; a running one has its connection closed or its command stopped, and the next call carries on. `await async_connect(...)` and `await phone.close()` do the same without the block. `AsyncPhone(...)` alone does no I/O.

## The calls

The same names and arguments as the TypeScript SDK, in snake_case; an argument that is a Python keyword gets a trailing underscore (`in_`, `as_`, `from_`).

| Call | What it does |
|---|---|
| `launch(app, restart=, grant=, path=, vars=)` | open an app by name or id; returns its first screen |
| `open(url, app=)` | open a link or deep link |
| `snapshot(diff=, interactive=, within=, max_lines=, pixels=, audit=, page=, notifications=, source=)` | the screen as text, one line per element |
| `find(text)` | the `Element`s a text target names: `ref`, `role`, `label`, `value`, `hint`, `id`, `bounds`, `state`, `actions`, `source` |
| `tap(target, role=, count=, long=, select=, then=)` | `@e3`, `#id`, a text on screen, or `x,y` |
| `type(text, into=, mode=, submit=, append=, secret=, then=)` | with `secret=True` the text is masked in every reply |
| `set(fields)` | `{"Name": "Ada", "Dark theme": "on"}` or `[{"field":…, "value":…, "secret": True}]`; each field is read back |
| `scroll(direction, in_=, until=, max=, collect=)` | `until` scrolls to a text |
| `swipe(direction=, from_=, to=, pinch=, distance=, fast=)` | a finger gesture |
| `press(key)`, `back()` | `home`, `back`, `enter`, `hide-keyboard`, and so on |
| `wait(condition=, log=, notification=, vpn=, human=, app=, timeout_ms=)` | a text shows, `gone:<text>`, `settled`, a log line |
| `check(target, equals=, as_=)` | a `Reading` (`label`, `value`); with `equals`, a different value raises `NotAsExpected` |
| `screenshot(marks=, compare=, within=, unlabeled=, unexplained=)` | a `Screenshot` with `.png`, `.width`, `.height` and `.save(path)` |
| `replay(file, save=, from_=, vars=, any_build=, screens=, as_=)` | run a saved steps file; a `ReplayReply` with `.steps`, `.ms`, `.verified`, `.assertions`, `.latency` (the `within_ms` steps), `.arrived`, `.devices`. With `save=True`, write the session's steps to the file |
| `matrix(file, locale=, theme=, font=, size=, tz=, clock=, network=, battery=, wifi=, time=, on=, text=, keep=, layout=, all=, out=, vars=)` | a saved run under every combination; `.runs`, `.findings`. A run that fails raises, with the report in `data` |
| `store_shots(file, sizes=, locales=, on=, out=, vars=)` | the app store pictures at each `shot` step (`mark_shot` names one); `.shots`. A picture not taken at its size raises |
| `diff_builds(file, old_build, new_build, runs=, on=, out=, vars=)` | one saved run on two builds; `.differs`, `.differences`, `.report`. A difference is an answer, not an error |
| `bug(output=, last=, text=, md=)` | a bug report of the last calls; `.path`, `.steps_path`, or with `md` or `text` the report as `.text` |
| `dev(artifact, path, vars=, hot_reload=, vm_service=, metro_port=, build=)` | one round of `phonedriver dev --once`: `.arrived`, `.changes`; a path that does not arrive raises |
| `devices(boot=)`, `apps(action=, app=)`, `logs(...)` | `.devices[]`, `.apps[]`, and `.app`, `.output`, `.omitted`, `.crash` |
| `shell(command, grep=, head=, settle=, secret=)` | `.exit`, `.stdout`, `.stderr`, `.timed_out`, `.ms`; a nonzero exit is not an error. The two streams are tidied, see below |
| `batch(steps, autonomous=, expect=, timeout_ms=)` | steps such as `{"tool": "tap", "target": "Save"}`; a `{"tool": "check", "target": "Total", "as": "before"}` before a change and a `{"tool": "check_same", "target": "Total", "from": "before"}` after it hold the value to that reading in the one call, and an older daemon says so before anything is sent; the step that fails raises its own error with `data["step"]` |
| `record(action, path=, fps=, ripples=)` | `"start"` or `"stop"`; a `Recording` with `.path` and, once stopped, `.ms`, `.bytes`, `.frames`, `.width`, `.height`, `.steps`, `.steps_path` |
| `fork(n=, stop=)`, `fork_list()`, `fork_rm(...)` | copies of an emulator or Simulator: `.of`, `.forks` |
| `clear`, `checkpoint`, `rewind`, `release` | a field emptied, saved app states, the device let go |
| `clipboard`, `files`, `setting`, `network`, `location`, `camera`, `env`, `demo` | the device's own controls, with the options of the command of the same name (`network`, `location` and `camera` are `sensor network`, `sensor location` and `sensor camera`) |
| `where`, `perf`, `storage`, `drain`, `routes`, `expect`, `resume` | what the daemon measured or holds; `reply.data` is its object |
| `call(name, args)` | a verb by name with the server's argument names, or any method of the daemon |
| `assert_text(text, timeout_ms=)`, `assert_no_text(text)`, `assert_value(target, expected, timeout_ms=)`, `assert_screen(landmark, timeout_ms=)` | hold the screen to a condition; one that does not hold raises `AssertFailed` |
| `assert_pixels(baseline, region=, tolerance=, update=)` | the screen against a baseline `.png` in the `cwd` of `connect`; `update=True` keeps one |
| `assert_audit()`, `assert_net_clean()`, `assert_net_seen(request, timeout_ms=)` | no unnamed or faulty controls; no failed request; a request seen |
| `assert_perf(jank=, slow_ui=, worst_ms=, mem_mb=, cpu=, threads=)`, `assert_storage(clean=, max_added=, no_secrets=)` | frame, memory and storage budgets |
| `close()` | release the device and end the session |

`shell` does not hand back raw bytes. ANSI codes, carriage returns and trailing blank lines are removed, a line is cut at 300 characters, and `head` (40 by default) caps the lines of `stdout` and `stderr` together, standard output first, one of them spent on the `stderr:` mark between them. `omitted` counts the lines `head` left out; `head=0` keeps every line.

Calls that act also take `timeout_ms` and `no_settle`. Every result has `.text`, a short rendering for people and logs, and `.data`, the daemon's object. `AssertFailed` carries `data["kind"]`, `data["expected"]`, `data["actual"]` and `data["waited_ms"]`.

`replay`, `matrix`, `store_shots`, `diff_builds`, `bug`, `dev`, `assert_pixels`, `launch` with `path` or `vars` and `screenshot(compare=True)` run the binary in the same session; a failure is typed by its exit code. Unless the phone was given `call_timeout`, `replay`, `matrix`, `store_shots`, `diff_builds`, `bug` and `dev` may take an hour; each takes a `call_timeout` of its own too. A command past its time, or a cancelled one, is stopped with every process it started. `replay` with `as_`, and `matrix`, `diff_builds` or `store_shots` with `on`, name their devices themselves, so the phone's device is not passed.

## Refusals are typed

A call that phonedriver refuses raises `PhonedriverError` (or the subclass for its kind: `NotFound`, `Ambiguous`, `StaleRef`, `OffScreen`, `Timeout`, `NotAsExpected`, `NeedsApproval`, `SecretField`, and the rest of the table in [docs/protocol.md](../../docs/protocol.md)). It carries `.code`, `.kind`, `.reason`, `.hint`, `.screen` and `.data`; `str(error)` is the reason, the `hint:` line and the screen. `AssertFailed` is also an `AssertionError`, so pytest prints it as a failed assert.

```python
try:
    phone.tap("Sgn in")
except NotFound as e:
    print(e.hint, e.screen)
```

An action that spends money, deletes or sends raises `NeedsApproval` unless the call passes `autonomous=True`.

## Secrets

`type(text, secret=True)` and `set` fields with `"secret": True` send the text in the request to the daemon (never on a command line); the daemon masks it in every reply, error and trace. The SDK keeps no copy and writes no log.

## pytest

Installing the package registers a `phone` fixture. It connects before each test and releases the device after it, passed or failed.

```python
def test_login(phone):
    phone.launch("dev.phonedriver.testbed", restart=True)
    phone.tap("Text")
    phone.type("ada@example.com", into="Plain")
    assert phone.check("Plain", equals="ada@example.com").value == "ada@example.com"
```

`pytest --phonedriver-device android:emulator-5554 --phonedriver-bin ./phonedriver`, or set `PHONEDRIVER_DEVICE` and `PHONEDRIVER_BIN`. Override the `phonedriver_options` fixture to pass others. In this repository add `pytest_plugins = ["phonedriver.pytest_plugin"]` to a `conftest.py`, as [examples/conftest.py](examples/conftest.py) does. Without pytest, `with with_phone("android:emulator-5554") as phone:` does the same for one block.

### One device for each pytest-xdist worker

Each worker is a process of its own, and the `phone` fixture connects and releases for each test, so a worker that is given its own device never meets another's. In `conftest.py`:

```python
import os

import pytest

DEVICES = os.environ["DEVICES"].split()


@pytest.fixture
def phonedriver_options(phonedriver_options):
    worker = int(os.environ.get("PYTEST_XDIST_WORKER", "gw0")[2:])
    return {**phonedriver_options, "env": {"PHONEDRIVER_DEVICE": DEVICES[worker]}}
```

```sh
DEVICES="android:emulator-5554 android:emulator-5556" pytest -n 2
```

Run no more workers than there are devices, and leave `--phonedriver-device` out: it would send every worker to one.

In CI the simplest split is a job for each device. This GitHub Actions job is a sketch that has not been run:

```yaml
jobs:
  device-tests:
    runs-on: ubuntu-latest
    strategy:
      matrix:
        tests: [tests/checkout, tests/profile]
    steps:
      - uses: actions/checkout@v4
      - run: echo 'KERNEL=="kvm", GROUP="kvm", MODE="0666", OPTIONS+="static_node=kvm"' | sudo tee /etc/udev/rules.d/99-kvm4all.rules && sudo udevadm control --reload-rules && sudo udevadm trigger --name-match=kvm
      - run: pip install pytest "git+https://github.com/hridaya423/phonedriver#subdirectory=packaging/sdk-py"
      - run: npx -y phonedriver --version
      - uses: reactivecircus/android-emulator-runner@v2
        with:
          api-level: 35
          arch: x86_64
          script: pytest ${{ matrix.tests }} --phonedriver-device android:emulator-5554
```

## Kept in step with phonedriver

The calls are generated from [`packaging/sdk/verbs.json`](../sdk/verbs.json) by `node packaging/sdk/generate.mjs` (`--check` fails when the committed code is stale), and a server test fails when a tool or an argument in that file is renamed or removed, or when the server gains one the file does not list. The TypeScript SDK is generated from the same file.

## Develop

```sh
pip install -e '.[test]'
mypy        # strict
pytest      # unit tests against a fake daemon (needs node)
```

Not published: no version is on PyPI.
