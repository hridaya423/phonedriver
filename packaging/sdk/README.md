# The SDKs' shared description

`verbs.json` says which MCP tool each SDK verb calls and with what arguments; `errors.json` lists the error kinds of [docs/protocol.md](../../docs/protocol.md#errors). `generate.mjs` writes the verb and error layers of [`sdk-ts`](../sdk-ts) and [`sdk-py`](../sdk-py) from them.

```sh
node packaging/sdk/generate.mjs           # write sdk-ts/src/generated.ts and sdk-py/phonedriver/_generated.py
node packaging/sdk/generate.mjs --check   # fail when a committed file is not what these two files generate
```

A verb has a `name`, the `tool` it calls, `fixed` arguments it always sends (`back` is `press` with `key: back`), `positional` arguments, `options`, and a `reply` kind (`screen`, `text`, `elements`, `reading`, `screenshot`). An argument has a wire `name` and a `type`: `string`, `int`, `number`, `bool`, `string[]`, `map`, `fields`, or `enum:a|b`. `step: "check"` sends the verb as a step of `batch`.

`unwrapped_tools` names the server's tools the SDKs reach only through `call`. `not_in_sdk` names arguments a wrapped tool takes that the SDKs leave out on purpose.

## Keeping the SDKs in step with the server

`mcp::the_sdks_verbs_are_tools_the_server_has_and_arguments_it_takes` (in `crates/cli/tests/mcp.rs`) calls every verb in `verbs.json` through the server's test rig, once with only its positional arguments and then once for each option, and fails when the server answers `unknown field`, `missing field` or a type it does not take. It also fails when the server lists a tool that is neither wrapped nor in `unwrapped_tools`, or an argument of a wrapped tool that is neither in the file nor in `not_in_sdk`. So renaming a tool or an argument in the server, or adding one, is red until this file and the SDKs are updated.

## In CI

The `sdk` job of `.github/workflows/ci.yml` runs `node packaging/sdk/generate.mjs --check --bin target/debug/phonedriver`: it fails when a generated file is stale, and when `verbs.json` differs from what `phonedriver mcp` serves in `tools/list` (a tool or an argument added, removed or renamed, an argument's type or enum changed, an argument the server now requires). `node --test packaging/sdk/test` tests that comparison against lists built to differ, so a change to it cannot loosen it unseen. The error kinds in `errors.json` are checked by a core test, `error::tests::the_sdks_error_list_names_every_error_kind_with_its_code`.

## Live checks

`live/live.mjs` runs the SDKs' login example against a device, N times, and checks each run against the testbed app's own log (Android: `logcat -s PUTB:I`; Simulator: `Documents/putb.log`) and that the typed secret appears nowhere in the test's output or the log. `live/refusals.py` provokes each refusal kind it can on the Android testbed and prints the class, code and hint that came back.
