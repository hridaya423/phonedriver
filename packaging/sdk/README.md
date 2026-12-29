# The SDKs' shared description

`verbs.json` lists each SDK verb and its arguments; `errors.json` lists the error kinds of [docs/protocol.md](../../docs/protocol.md#errors). `generate.mjs` writes the verb and error layers of [`sdk-ts`](../sdk-ts) and [`sdk-py`](../sdk-py) from them. The SDKs speak to the daemon over its socket (decision D1042).

```sh
node packaging/sdk/generate.mjs           # write sdk-ts/src/generated.ts and sdk-py/phonedriver/_generated.py
node packaging/sdk/generate.mjs --check   # fail when a committed file is not what these two files generate
```

A verb has a `name`, the MCP `tool` that has the same arguments or, for a verb with no tool, the daemon `method` (or `"cli": true` for one the SDKs run the binary for); `positional` arguments, `options`, and a `reply` kind (`screen`, `text`, `elements`, `reading`, `screenshot`, `snapshot`, `devices`, `apps`, `logs`, `shell`, `batch`, `forked`, `forks`, `record`, `replay`, `matrix`, `store_shots`, `diff_builds`, `bug`, `dev`). `fixed` arguments and `step` say how the tool is called. An argument has a wire `name` and a `type`: `string`, `int`, `number`, `bool`, `string[]`, `map`, `fields`, `steps`, or `enum:a|b`. An option marked `sdk_only` is not in the tool's schema.

`unwrapped_tools` names the server's tools no verb covers. `not_in_sdk` names arguments a wrapped tool takes that the SDKs leave out on purpose.

`wire.json` lists, for each verb and a sample of its arguments, the methods and parameters it sends the daemon (the session is left out). `cli.json` lists the command line each CLI-backed verb runs, and both SDKs' tests hold to it. `test/socket-vectors.json` holds environments and the socket or pipe path `crates/cli/src/daemon/socket.rs` computes for each; both SDKs' tests check every case on every OS. `fake-phonedriver.mjs` is the fake daemon both SDKs' tests run against, so the Python tests need `node`.

## Keeping the SDKs in step

- `daemon::the_daemon_takes_every_request_the_sdks_send` (`crates/cli/tests/daemon.rs`) sends every request of `wire.json` to the daemon on a fake phone and fails on an unknown method or parameter. Both SDKs' tests fail when a verb sends anything else than `wire.json` says.
- `mcp::the_sdks_verbs_are_tools_the_server_has_and_arguments_it_takes` (`crates/cli/tests/mcp.rs`) calls every verb that has a `tool` through the MCP server's rig and fails on an argument it does not take, and when the server lists a tool or an argument the file neither wraps nor sets aside.
- The Linux `test` job in `.github/workflows/ci.yml` reuses the CLI built for integration tests to run `node packaging/sdk/generate.mjs --check --bin target/debug/phonedriver`. It fails when a generated file is stale, and when `verbs.json` differs from what `phonedriver mcp` serves in `tools/list`. `node --test packaging/sdk/test` tests that comparison against lists built to differ.
- The error kinds in `errors.json` are checked by a core test, `error::tests::the_sdks_error_list_names_every_error_kind_with_its_code`.

## Live checks

`live/live.mjs` runs the SDKs' login example against a device, N times, and checks each run against the testbed app's own log (Android: `logcat -s PUTB:I`; Simulator: `Documents/putb.log`) and that the typed secret appears nowhere in the test's output or the log. `live/refusals.py` provokes each refusal kind it can on the Android testbed and prints the class, code and hint that came back.
