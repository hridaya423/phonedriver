---
title: How to write a mobile test in TypeScript or Python
seo: Mobile UI tests in TypeScript or Python, with no model
nav: TypeScript and Python SDKs
meta: phonedriver's TypeScript and Python SDKs drive a phone from your own test code with no model in the loop. Install from the repository; not on npm or PyPI yet.
description: The TypeScript and Python SDKs call the phonedriver daemon from your own test code, with no model in the loop. A refusal is a typed error, and both install from the repository today.
updated: 2026-12-04
date: 2026-12-04
---

The SDKs let a test say `phone.tap("Sign in")` in the language your team already uses. Each call goes straight to the phonedriver daemon that an agent's tools use, so a test gets the same settled screen and the same refusals, with no model in the loop.

Both are version 0.2.0 and have no runtime dependencies. Neither is on npm or PyPI yet: install them from a clone of the repository.

## Install from the repository

Both need the `phonedriver` binary, 0.2.0 or newer. `phonedriver` on the path is used, else the binary `npx -y phonedriver --version` downloads and caches; or pass `bin`, or set `PHONEDRIVER_BIN`.

```sh
git clone {{REPO}}.git

# TypeScript: build the package, then add it to your project by its folder
cd phonedriver/packaging/sdk-ts && npm install && npm run build
cd /path/to/your/project && npm install /path/to/phonedriver/packaging/sdk-ts

# Python: install the package from its folder
pip install /path/to/phonedriver/packaging/sdk-py
```

The npm package named `phonedriver` is the binary's launcher. The library is `phonedriver-sdk`.

## TypeScript

Node 18 or later. The package ships ES modules and CommonJS, each with its own types, so `import` works in ESM and TypeScript projects and `require("phonedriver-sdk")` works in Jest as React Native and Detox projects set it up.

```ts
import { connect } from "phonedriver-sdk";

const phone = await connect({ device: "android:emulator-5554" });
await phone.launch("com.example.app", { restart: true });
await phone.tap("Sign in");
await phone.type("ada@example.com", { into: "Email" });
await phone.type(process.env.PASSWORD!, { into: "Password", secret: true });
await phone.tap("Continue");
await phone.check("Welcome", { equals: "Ada" });
await phone.close();
```

In a test runner, connect in a `before` hook and close in an `after` hook, or wrap one block in `withPhone(async (phone) => { ... })`:

```ts
import { after, before, test } from "node:test"; // or Vitest's beforeAll/afterAll
import { connect, type Phone } from "phonedriver-sdk";

let phone: Phone;
before(async () => { phone = await connect(); });   // device from PHONEDRIVER_DEVICE
after(() => phone.close());                         // releases the device even when a test failed
```

The two builds have classes of their own. An error thrown by the CommonJS build is not `instanceof` the ESM build's `PhonedriverError`, so a project that loads both compares `e.kind` instead.

## Python

Python 3.9 or later, standard library only. `Phone` is synchronous and `AsyncPhone` has the same calls for asyncio.

```python
import os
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

Installing the package registers a pytest `phone` fixture. It connects before each test and releases the device after it, passed or failed:

```python
def test_login(phone):
    phone.launch("dev.phonedriver.testbed", restart=True)
    phone.tap("Text")
    phone.type("ada@example.com", into="Plain")
    assert phone.check("Plain", equals="ada@example.com").value == "ada@example.com"
```

Pick the device with `pytest --phonedriver-device android:emulator-5554`, or set `PHONEDRIVER_DEVICE`.

With asyncio, each call runs on a thread of the phone's own, so the event loop is never blocked. Calls on one phone still run one at a time, in order.

```python
from phonedriver import async_phone

async def test_signs_in() -> None:
    async with async_phone("android:emulator-5554") as phone:
        await phone.launch("com.example.app", restart=True)
        await phone.tap("Sign in")
```

## What a call returns

Every reply has `.text`, a short rendering for people and logs, and `.data`, the daemon's object. `snapshot` has `.elements`, and `find` returns the matching ones with `ref`, `role`, `label`, `value` and `bounds`. `check` returns a `Reading` with `label` and `value`. `screenshot` returns a picture with `.png`, `.width`, `.height` and `.save(path)`.

There is one call for each verb: `launch`, `tap`, `type`, `set`, `scroll`, `wait`, `check`, `batch`, `replay`, `matrix`, `diffBuilds`, `storeShots`, `fork`, `checkpoint` and the rest. Python uses the same names in snake_case. The calls are generated from one file in the repository, and a server test fails when a tool or an argument is renamed.

## Refusals are typed

A call that phonedriver refuses throws `PhonedriverError`, or the subclass for its kind: `NotFound`, `Ambiguous`, `StaleRef`, `OffScreen`, `Timeout`, `NotAsExpected`, `NeedsApproval`, `SecretField` and the rest. The error carries `code`, `kind`, `reason`, `hint` and `screen`, the screen at the failure.

```ts
try {
  await phone.tap("Sgn in");
} catch (e) {
  if (e instanceof NotFound) console.log(e.hint, e.screen);
}
```

The assert calls (`assertText`, `assertValue`, `assertScreen`, `assertPixels`, `assertAudit`, `assertNetClean` and the others, `assert_text` and so on in Python) hold the screen to a condition as the [`assert` command](/docs/qa-and-ci/#hold-the-screen-to-a-condition) does. One that does not hold throws `AssertFailed` with `kind`, `expected`, `actual` and `waited_ms`. In Python it is also an `AssertionError`, so pytest prints it as a failed assert.

## Secrets and approvals

`type` with `secret` and `set` fields with `secret` send the text to the daemon in the request, never on a command line. The daemon masks it in every reply, error and trace. The SDKs keep no copy and write no log.

An action that spends money, deletes or sends is refused with `NeedsApproval` unless the call passes `autonomous: true`. An SDK script cannot answer an approval or take a phone over. Only [the live page](/docs/live/#who-can-answer) can.

## Limits

- **Not published.** No version is on npm or PyPI. Install from the repository as above.
- **One call at a time.** Each phone is a session of its own and holds the device's lease until `close()` runs or the test process dies. Calls on one phone run in order.
- **A slow call.** A call with no answer in 300 s throws `ServerError` and closes the connection. A call that was already sent is never sent again.
- **Another version.** With a phonedriver older than 0.2.0, `connect()` raises `VersionMismatch`.
