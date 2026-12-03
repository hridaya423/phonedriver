# phonedriver-sdk (TypeScript)

Write a mobile test in TypeScript. It drives a real device or an emulator through [phonedriver](https://phonedriver.dev) with no model in the loop: each call goes straight to the phonedriver daemon, each result is typed, each refusal is an error class with its hint and the screen it happened on.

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

It needs the `phonedriver` binary (`npx -y phonedriver --version` fetches it; or pass `bin`, or set `PHONEDRIVER_BIN`) and Node 18 or later. It has no runtime dependencies.

## How it works

`connect()` opens the daemon's socket (a named pipe on Windows) and speaks its JSON-RPC protocol directly. When no daemon listens, the `phonedriver` binary starts one. The SDK needs phonedriver 0.2.0 or newer: with an older one `connect()` raises `VersionMismatch`. Each phone is a session of its own: it holds the device's lease until `close()` runs or your test process dies. Calls on one phone run one at a time. A call with no answer in `callTimeoutMs` (300 s) throws `ServerError`; the daemon is still running it, so the next call waits behind it, and `close()` hangs up on both.

## The calls

| Call | What it does |
|---|---|
| `launch(app, {restart, grant, path, vars})` | open an app by name or id; returns its first screen |
| `open(url, {app})` | open a link or deep link |
| `snapshot({diff, interactive, within, maxLines, pixels, audit, page, notifications, source})` | the screen as text, one line per element |
| `find(text)` | the `Element[]` a text target names: `ref`, `role`, `label`, `value`, `hint`, `id`, `bounds`, `state`, `actions`, `source` |
| `tap(target, {role, count, long, select, then})` | `@e3`, `#id`, a text on screen, or `x,y` |
| `type(text, {into, mode, submit, append, secret, then})` | with `secret: true` the text is masked in every reply |
| `set(fields)` | `{Name: "Ada", "Dark theme": "on"}` or `[{field, value, secret?}]`; each field is read back |
| `scroll(direction, {in, until, max, collect})` | `until` scrolls to a text |
| `swipe(direction?, {from, to, pinch, distance, fast})` | a finger gesture |
| `press(key)`, `back()` | `home`, `back`, `enter`, `hide-keyboard`, and so on |
| `wait(condition?, {log, notification, vpn, human, app, timeoutMs})` | a text shows, `gone:<text>`, `settled`, a log line |
| `check(target, {equals, as})` | a `Reading` (`label`, `value`); with `equals`, a different value throws `NotAsExpected` |
| `screenshot({marks, compare, within, unlabeled, unexplained})` | a `Screenshot` with `.png`, `.width`, `.height` and `await .save(path)` |
| `replay(file, {save, from, vars, anyBuild, screens, as})` | run a saved steps file |
| `devices({boot})`, `apps({action, app})`, `logs(...)` | `.devices[]`, `.apps[]`, and `.app`, `.output`, `.omitted`, `.crash` |
| `shell(command, {grep, head, settle, secret})` | `.exit`, `.stdout`, `.stderr`, `.timedOut`, `.ms`; a nonzero exit is not an error. The two streams are tidied, see below |
| `batch(steps, {autonomous, expect, timeoutMs})` | steps such as `{tool: "tap", target: "Save"}`; the step that fails throws its own error with `data.step` |
| `clear`, `record`, `checkpoint`, `rewind`, `fork`, `forkList`, `forkRm`, `release` | a field emptied, a recording, saved app states and copies of an emulator |
| `clipboard`, `files`, `setting`, `network`, `location`, `camera`, `env`, `demo` | the device's own controls, with the options of the command of the same name (`network`, `location` and `camera` are `sensor network`, `sensor location` and `sensor camera`) |
| `where`, `perf`, `storage`, `drain`, `routes`, `expect`, `resume` | what the daemon measured or holds; `reply.data` is its object |
| `call(name, args)` | a verb by name with the server's argument names, or any method of the daemon |
| `assertText(text, {timeoutMs})`, `assertNoText(text)`, `assertValue(target, expected, {timeoutMs})`, `assertScreen(landmark, {timeoutMs})` | hold the screen to a condition; one that does not hold throws `AssertFailed` |
| `assertPixels(baseline, {region, tolerance, update})` | the screen against a baseline `.png` in the `cwd` of `connect`; `update: true` keeps one |
| `assertAudit()`, `assertNetClean()`, `assertNetSeen(request, {timeoutMs})` | no unnamed or faulty controls; no failed request; a request seen |
| `close()` | release the device and end the session |

`shell` does not hand back raw bytes. ANSI codes, carriage returns and trailing blank lines are removed, a line is cut at 300 characters, and `head` (40 by default) caps the lines of `stdout` and `stderr` together, standard output first, one of them spent on the `stderr:` mark between them. `omitted` counts the lines `head` left out; `head: 0` keeps every line.

Calls that act also take `timeoutMs` and `noSettle`. Every result has `.text`, a short rendering for people and logs, and `.data`, the daemon's object. `AssertFailed` carries `data.kind`, `data.expected`, `data.actual` and `data.waited_ms`.

`replay`, `launch` with `path` or `vars`, `assertPixels` and `screenshot({compare: true})` run the binary in the same session; a failure is typed by its exit code.

## Refusals are typed

A call that phonedriver refuses throws a `PhonedriverError` (or the subclass for its kind: `NotFound`, `Ambiguous`, `StaleRef`, `OffScreen`, `Timeout`, `NotAsExpected`, `NeedsApproval`, `SecretField`, and the rest of the table in [docs/protocol.md](../../docs/protocol.md)). It carries `code`, `kind`, `reason`, `hint`, `screen` (the screen at the failure, when the server sent one) and `data`. `error.message` is the reason, the `hint:` line and the screen.

```ts
try {
  await phone.tap("Sgn in");
} catch (e) {
  if (e instanceof NotFound) console.log(e.hint, e.screen);
}
```

An action that spends money, deletes or sends is refused with `NeedsApproval` unless the call passes `autonomous: true`.

## Secrets

`type(text, {secret: true})` and `set` fields with `secret: true` send the text in the request to the daemon (never on a command line); the daemon masks it in every reply, error and trace. The SDK keeps no copy and writes no log.

## In a test runner

```ts
import { after, before, test } from "node:test"; // or Vitest's beforeAll/afterAll
import { connect, type Phone } from "phonedriver-sdk";

let phone: Phone;
before(async () => { phone = await connect(); });   // device from PHONEDRIVER_DEVICE
after(() => phone.close());                         // releases the device even when a test failed
```

`withPhone(async (phone) => {...})`, with options first if you need them, does the same for one block. [examples/login.test.ts](examples/login.test.ts) is the whole file.

## Kept in step with phonedriver

The calls above are generated from [`packaging/sdk/verbs.json`](../sdk/verbs.json) by `node packaging/sdk/generate.mjs` (`--check` fails when the committed code is stale), and a server test (`mcp::the_sdks_verbs_are_tools_the_server_has_and_arguments_it_takes`) fails when a tool or an argument in that file is renamed or removed, or when the server gains one the file does not list. The Python SDK is generated from the same file.

## Develop

```sh
npm install
npm run typecheck    # tsc, strict
npm test             # unit tests against a fake daemon
```

Not published: no version is on npm.
