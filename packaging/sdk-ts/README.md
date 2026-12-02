# phonedriver-sdk (TypeScript)

Write a mobile test in TypeScript. It drives a real device or an emulator through [phonedriver](https://phonedriver.dev) with no model in the loop: each call is one phonedriver tool, each result is typed, each refusal is an error class with its hint and the screen it happened on.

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

`connect()` starts `phonedriver mcp` and speaks the Model Context Protocol to it over stdio. That process is one phonedriver session: it holds the device's lease while it lives, and the lease ends when `close()` runs or your test process dies. Calls on one phone run one at a time.

## The calls

| Call | What it does |
|---|---|
| `launch(app, {restart, grant, path, vars})` | open an app by name or id; returns its first screen |
| `open(url, {app})` | open a link or deep link |
| `snapshot({diff, interactive, within, maxLines, pixels, audit, page, notifications, source})` | the screen as text, one line per element |
| `find(text)` | the elements whose label contains `text`, as `Element[]` (`ref`, `role`, `label`) |
| `tap(target, {role, count, long, select, then})` | `@e3`, `#id`, a text on screen, or `x,y` |
| `type(text, {into, mode, submit, append, secret, then})` | with `secret: true` the text is masked in every reply |
| `set(fields)` | `{Name: "Ada", "Dark theme": "on"}` or `[{field, value, secret?}]`; each field is read back |
| `scroll(direction, {in, until, max, collect})` | `until` scrolls to a text |
| `swipe(direction?, {from, to, pinch, distance, fast})` | a finger gesture |
| `press(key)`, `back()` | `home`, `back`, `enter`, `hide-keyboard`, and so on |
| `wait(condition?, {log, notification, vpn, human, app, timeoutMs})` | a text shows, `gone:<text>`, `settled`, a log line |
| `check(target, {equals, as})` | a `Reading` (`label`, `value`); with `equals`, a different value throws `NotAsExpected` |
| `screenshot({marks, compare, within, unlabeled, unexplained})` | a `Screenshot` with `.png` and `.save(path)` |
| `replay(file, {save, from, vars, anyBuild, screens, as})` | run a saved steps file |
| `logs`, `shell`, `apps`, `devices`, `release` | the same tools as the CLI's |
| `call(tool, args)` | any other tool of the server (`setting`, `clipboard`, `files`, `network`, `checkpoint`) |
| `assertText(text, {timeoutMs})`, `assertNoText(text)`, `assertValue(target, expected, {timeoutMs})`, `assertScreen(landmark, {timeoutMs})` | hold the screen to a condition; one that does not hold throws `AssertFailed` |
| `assertPixels(baseline, {region, tolerance, update})` | the screen against a baseline `.png` in the `cwd` of `connect`; `update: true` keeps one |
| `assertAudit()`, `assertNetClean()`, `assertNetSeen(request, {timeoutMs})` | no unnamed or faulty controls; no failed request; a request seen |
| `close()` | release the device and end the session |

Every result has `.text`, exactly what the CLI and MCP print. `AssertFailed` carries `data.kind`, `data.expected`, `data.actual` and `data.waited_ms`.

## Refusals are typed

A call that phonedriver refuses throws a `PhonedriverError` (or the subclass for its kind: `NotFound`, `Ambiguous`, `StaleRef`, `OffScreen`, `Timeout`, `NotAsExpected`, `NeedsApproval`, `SecretField`, and the rest of the table in [docs/protocol.md](../../docs/protocol.md)). It carries `code`, `kind`, `reason`, `hint`, `screen` (the screen at the failure, when the server sent one) and `data`. `error.message` is the server's own text: the reason, `hint:` line and screen.

```ts
try {
  await phone.tap("Sgn in");
} catch (e) {
  if (e instanceof NotFound) console.log(e.hint, e.screen);
}
```

An action that spends money, deletes or sends is refused with `NeedsApproval` unless the call passes `autonomous: true`.

## Secrets

`type(text, {secret: true})` and `set` fields with `secret: true` send the text to the server as a JSON argument (never on a command line); the server masks it in every reply, error and trace. The SDK keeps no copy and writes no log.

## In a test runner

```ts
import { after, before, test } from "node:test"; // or Vitest's beforeAll/afterAll
import { connect, type Phone } from "phonedriver-sdk";

let phone: Phone;
before(async () => { phone = await connect(); });   // device from PHONEDRIVER_DEVICE
after(() => phone.close());                         // releases the device even when a test failed
```

`withPhone(options, async (phone) => {...})` does the same for one block. [examples/login.test.ts](examples/login.test.ts) is the whole file.

## Kept in step with phonedriver

The calls above are generated from [`packaging/sdk/verbs.json`](../sdk/verbs.json) by `node packaging/sdk/generate.mjs` (`--check` fails when the committed code is stale), and a server test (`mcp::the_sdks_verbs_are_tools_the_server_has_and_arguments_it_takes`) fails when a tool or an argument in that file is renamed or removed, or when the server gains one the file does not list. The Python SDK is generated from the same file.

## Develop

```sh
npm install
npm run typecheck    # tsc, strict
npm test             # unit tests against a fake server
```

Not published: no version is on npm.
