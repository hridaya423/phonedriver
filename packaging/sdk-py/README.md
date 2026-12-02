# phonedriver-sdk (Python)

Write a mobile test in Python. It drives a real device or an emulator through [phonedriver](https://phonedriver.dev) with no model in the loop: each call is one phonedriver tool, each result is typed, each refusal is an exception class with its hint and the screen it happened on. Python 3.9 or later, standard library only, synchronous.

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

It needs the `phonedriver` binary (`npx -y phonedriver --version` fetches it; or pass `bin=`, or set `PHONEDRIVER_BIN`).

## How it works

`connect()` starts `phonedriver mcp` and speaks the Model Context Protocol to it over stdio. That process is one phonedriver session: it holds the device's lease while it lives, and the lease ends when `close()` runs or your test process dies. Calls on one phone run one at a time.

## The calls

The same names and arguments as the TypeScript SDK, in snake_case; an argument that is a Python keyword gets a trailing underscore (`in_`, `as_`, `from_`).

| Call | What it does |
|---|---|
| `launch(app, restart=, grant=, path=, vars=)` | open an app by name or id; returns its first screen |
| `open(url, app=)` | open a link or deep link |
| `snapshot(diff=, interactive=, within=, max_lines=, pixels=, audit=, page=, notifications=, source=)` | the screen as text, one line per element |
| `find(text)` | a list of `Element` (`ref`, `role`, `label`) whose label contains `text` |
| `tap(target, role=, count=, long=, select=, then=)` | `@e3`, `#id`, a text on screen, or `x,y` |
| `type(text, into=, mode=, submit=, append=, secret=, then=)` | with `secret=True` the text is masked in every reply |
| `set(fields)` | `{"Name": "Ada", "Dark theme": "on"}` or `[{"field":…, "value":…, "secret": True}]`; each field is read back |
| `scroll(direction, in_=, until=, max=, collect=)` | `until` scrolls to a text |
| `swipe(direction=, from_=, to=, pinch=, distance=, fast=)` | a finger gesture |
| `press(key)`, `back()` | `home`, `back`, `enter`, `hide-keyboard`, and so on |
| `wait(condition=, log=, notification=, vpn=, human=, app=, timeout_ms=)` | a text shows, `gone:<text>`, `settled`, a log line |
| `check(target, equals=, as_=)` | a `Reading` (`label`, `value`); with `equals`, a different value raises `NotAsExpected` |
| `screenshot(marks=, compare=, within=, unlabeled=, unexplained=)` | a `Screenshot` with `.png` and `.save(path)` |
| `replay(file, save=, from_=, vars=, any_build=, screens=, as_=)` | run a saved steps file |
| `logs`, `shell`, `apps`, `devices`, `release` | the same tools as the CLI's |
| `call(tool, args)` | any other tool of the server (`setting`, `clipboard`, `files`, `network`, `checkpoint`) |
| `assert_text(text, timeout_ms=)`, `assert_no_text(text)`, `assert_value(target, expected, timeout_ms=)`, `assert_screen(landmark, timeout_ms=)` | hold the screen to a condition; one that does not hold raises `AssertFailed` |
| `assert_pixels(baseline, region=, tolerance=, update=)` | the screen against a baseline `.png` in the `cwd` of `connect`; `update=True` keeps one |
| `assert_audit()`, `assert_net_clean()`, `assert_net_seen(request, timeout_ms=)` | no unnamed or faulty controls; no failed request; a request seen |
| `close()` | release the device and end the session |

Every result has `.text`, exactly what the CLI and MCP print. `AssertFailed` carries `data["kind"]`, `data["expected"]`, `data["actual"]` and `data["waited_ms"]`.

## Refusals are typed

A call that phonedriver refuses raises `PhonedriverError` (or the subclass for its kind: `NotFound`, `Ambiguous`, `StaleRef`, `OffScreen`, `Timeout`, `NotAsExpected`, `NeedsApproval`, `SecretField`, and the rest of the table in [docs/protocol.md](../../docs/protocol.md)). It carries `.code`, `.kind`, `.reason`, `.hint`, `.screen` and `.data`; `str(error)` is the server's own text. `AssertFailed` is also an `AssertionError`, so pytest prints it as a failed assert.

```python
try:
    phone.tap("Sgn in")
except NotFound as e:
    print(e.hint, e.screen)
```

An action that spends money, deletes or sends raises `NeedsApproval` unless the call passes `autonomous=True`.

## Secrets

`type(text, secret=True)` and `set` fields with `"secret": True` send the text to the server as a JSON argument (never on a command line); the server masks it in every reply, error and trace. The SDK keeps no copy and writes no log.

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

## Kept in step with phonedriver

The calls are generated from [`packaging/sdk/verbs.json`](../sdk/verbs.json) by `node packaging/sdk/generate.mjs` (`--check` fails when the committed code is stale), and a server test fails when a tool or an argument in that file is renamed or removed, or when the server gains one the file does not list. The TypeScript SDK is generated from the same file.

## Develop

```sh
pip install -e '.[test]'
mypy        # strict
pytest      # unit tests against a fake server
```

Not published: no version is on PyPI. There is no async API yet.
