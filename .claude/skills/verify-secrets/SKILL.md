---
name: verify-secrets
description: Use when a change touches how the daemon handles secret text (D16, D31, D70): daemon/secrets.rs, Daemon::call in daemon/mod.rs, sanitize in daemon/trace.rs, the Type arm of act_now and Session::unsure in actor.rs and session.rs, daemon/journal.rs, the Debug impls of TextInput and ShellRequest, or any new reply field, error or file the daemon writes. Runs a property test of the real daemon over generated sessions and says whether text given with `secret` can come back in a reply, an error, a trace file or the saved steps, and whether plain text can reach a password field.
---

# Verify that secrets stay secret

**Promise.** Text given to the daemon with `secret: true` (the text of a `type`, alone or as a `batch` step, and the command of a `shell`) never appears again: not in the reply to that call, not in any later reply or error to any session, not in a file under `PHONEDRIVER_HOME`, not in the steps `journal` returns for `save`, and not in the `Debug` print of what the device was sent. Text not marked secret never reaches a password field.

**Harm if it breaks.** A person's password, card number or token is printed into an agent's transcript, which is stored and may be sent to a model provider, or is left in a trace file on disk.

## Tool, and why

Property-based testing (proptest) of the real code. Nothing verifies Rust of this shape (async, serde values, trait objects) for every input, so the check runs the real `Daemon` against the real `FakeDevice` with generated sessions; a hand model of the daemon would check the copy. The question is about data, not about the order of events, so a model checker has nothing to add: the daemon serves one call at a time for a device. Nothing to install: `proptest` is a dev-dependency of `crates/cli`.

The oracle shares no code with the daemon. It is two string searches: every secret the test passed, in everything the daemon gave back or wrote; and every text the fake's password field received, against the list of texts passed as secret.

## Coverage record

All checks are in `crates/cli/tests/secret_property.rs`. The fake phone there (`Screen`) has a note field that shows its text and a password field that shows bullets; a tap moves the focus; `deaf` fields ignore text; a failing device rejects one `text` call with a message that prints the text back; a shell command can print every earlier secret back, and so can the web page `page` reads.

| Check | What it drives | Code it covers |
|---|---|---|
| `a_secret_reaches_no_reply_error_or_file_and_plain_text_no_password_field` | 256 sessions of 1 to 6 steps: `type` (secret or not; by ref, by name or into the focus; submit, append; alone or as a batch step), `shell` (secret or not; output echoing earlier secrets), taps on either field, on nothing or on a label that repeats what the note field holds, `check` of either field with and without a wrong `equals` (D113), `notifications` and a wait for a notification that prints every earlier secret back (D117), `snapshot`, `find`, `journal`, `record start` and `stop`, `page` (a web page that prints every earlier secret back); full traces on or off. After every call it searches the reply or error and every file under the home. At the end it searches the journal and the device's call log, and checks what the password field took. | `daemon/secrets.rs` (all of it). `daemon/mod.rs`: `Daemon::call`. `daemon/trace.rs`: `sanitize`, `hide_action`, `Traces::record`. `daemon/actor.rs`: the `Type` arm of `act_now` (the `secret_field` refusal, `withhold`, the focused-field lookup), `act` (`s.unsure`, and the summary it hands `Taping::step`), `shell`, `batch`. `daemon/session.rs`: `unsure`, `set_last`. `daemon/journal.rs`: `Kept::of`, `Kept::step`. `core/device.rs`: `Debug` for `TextInput` and `ShellRequest`. `core/testing.rs`: `Call`. |
| `the_sessions_that_leaked_before_the_fixes_stay_closed` | The five sessions behind findings F1 to F3 and F5, fixed. F3 needs a device failure at one exact step, which the random property meets about once in 3,000 sessions. | Same. |
| `every_kind_of_step_works_on_the_fake_phone` | One session with every kind of step; asserts three types went in, one check read a value and four secrets were tracked. It fails when the harness stops reaching the code (a renamed parameter makes every call an error, and a session of errors leaks nothing). | The harness. |
| `survey` (ignored) | 3,000 deterministic sessions; prints every distinct kind of leak with a count and the first session that shows it. The property stops at its first failure; this lists them all. | Same as the first row. |

Three unit tests in `daemon/secrets.rs` cover what the property's fixed secrets cannot: a secret inside a longer one, a secret under four characters, and a screenshot's `data_b64` left alone.

**Sync commit: `4810ba8`** (read on 2026-11-16: since `7369a14`, which added the `page` call, the covered files gained the `boot` method, whose reply leaves through `Daemon::call` and which takes no secret, two more buttons, and a locked phone's answer in hidden mode; none takes or writes secret text).

2026-11-24: the `check` method and batch step (D113) were added and are generated by the property (`Step::Check`); break B1 run on the Mac mini failed with `step 1 (check): the reply holds the secret` and the trace file line. Only that change was read, not the whole diff since the sync commit (history was rewritten twice since), so the sync commit above is not moved.

2026-11-24, later: the `notifications` method and the wait for a notification (D117) were added; the property generates both (`Step::Notifications`) against a notification that repeats every earlier secret, and they are in the every-step session. `scroll` with `collect` (D116) returns screen text in `rows` through the same `Daemon::call` and is not generated. The sync commit is still not moved, for the reason above.

2026-11-24, named paths (D118): a run saved under `paths/` ends with a landmark, a text the command line takes from a `snapshot` with `elements` and writes into the steps file. No covered file changed. The property generates that read (`Step::Landmark`), so a secret in an element's label would fail it as a reply that holds the secret; `paths::landmark` also passes over a label that holds the mask and every text field (unit test `typed_text_masked_text_and_a_long_sentence_are_never_the_landmark`). The sync commit is not moved.

2026-11-25, `launch` with a path (D131): `daemon/actor.rs` changed in one place, the `build` reply, which now also names the app it found (`app`, `name`); it takes no secret and leaves through `Daemon::call`. The instructions and the `launch` line print path names and landmarks from files a person keeps, as D118's line did. Property test 3 passed; break B1 run on the Mac mini failed with `step 0 (type): the reply holds the secret`. The sync commit is not moved.

2026-11-24, group 4: `setting` with `restore` (D120) writes a new file, `settings-before/<device>.json`. The property generates a write and a restore (`Step::Setting`) against a setting whose value repeats every earlier secret; its first run failed with `settings-before/fake_1.json holds the secret login --token Sh0xK9pQ2vL7`, and a value that holds a secret is now not kept. `files` (D119) takes no secret, answers a receipt through `Daemon::call`, and writes outside the home, into the folder the person named; it is not generated. `screenshot` with `within` (D121) adds `origin`, two numbers. Break B1 run on the Mac mini failed with `step 0 (type): the reply holds the secret`. The sync commit is still not moved.

2026-11-24, group 5: `tap` took `select` (D122), a date or a time that the reply repeats (`set the picker to 2026-12-18`); it is not secret text, a value that is neither is refused with a message that does not quote it, and the digits it types go through the `type` action, so nothing new carries a secret and the property does not generate it. The `device` method (D123) returns a device id through `Daemon::call`. MCP progress messages (D124) are written by the MCP server, outside the daemon, from the tool's name, the time and the daemon's own progress lines, never from an argument; `mcp::tests::a_progress_message_holds_no_text_a_caller_gave` and `--test mcp progress_names_the_replay_step_and_never_carries_text_given_to_the_call` hold them to that. Break B1 run on the Mac mini failed as it should (`step 0 (type): the reply holds the secret`). The sync commit is still not moved.

2026-11-25, round 2: `files` with no file named is a listing (D129): the names of the device's files leave through `Daemon::call` like any reply. The property now generates it (`Step::Files`), with a file on the fake named after every earlier secret, and passes (3 passed); `files_listed` on the session is a flag and holds no text. Break B1 run on the Mac mini failed as it should, `step 0 (type): the reply holds the secret Ty0mW4zR8nB3c`. The sync commit is still not moved.

2026-11-25, D127 and D128: `act` took `next`, the target of the following step and the screen it was saved on; it is a target, never typed text, and `trace.rs` hides its text as it hides the action's own target (`--test replay a_replayed_step_is_told_what_the_next_step_touches_and_the_last_step_nothing` reads the trace line). The property does not generate it. The Android device now prints the agent's video lines to the daemon's log when a stream ends (lines that start `stream V `, `video` or `encoder `; unit test `video_log_tests`), and `replay --screens` writes `NN.now.png` from the command line, a picture as the kept ones are. Break B1 was run again on the Mac mini and failed as it should. The sync commit is not moved.

2026-11-25, pickers everywhere (D125, D126): `Device::calendar_names` is a new device reply (month names, the words for the halves of the day, digits), read by the daemon and never returned as such; `FakeDevice` answers it. `not_picked` details now quote what wheels and fields show, which leaves through `Daemon::call` and its mask like every other error; `select` is still not secret text. `--test secret_property`: 3 passed; break B1 on the Mac mini failed as it should (`step 1 (check): the reply holds the secret Ty0mW4zR8nB3c`). The sync commit is not moved.

2026-11-26, D138: `not_found` gained `looked`, the ways a `tap` scrolled while it looked for its text (`down to the end`, `right 8 times`): directions and counts, never text a caller gave. The error still names the target in `query`, as before, and leaves through `Daemon::call`; the trace keeps a text target as its length. A typed secret is not a tap target. `--test secret_property`: 3 passed on the Mac mini. The property does not generate a look, and break B1 was not run again. The sync commit is not moved.
2026-11-27, D138 again: `not_found` gained `stayed`, a flag for a look that could not put the screen back, and `looked` became a boxed slice; neither holds text a caller gave. `--test secret_property`: 3 passed on the Mac mini. Break B1 was not run again. The sync commit is not moved.

2026-11-28, `wait human` (D165): a person's turn is a new reply path whose words come from the agent (`what`) and leave by a second door, the desktop notification (`daemon/notify.rs`, masked with `Secrets::masked`). The property generates it (`Step::Handoff`, `what` repeating every earlier secret, a notice sink searched with the reply). A hand-made break that leaves the notification's text unmasked failed it on the win-pc build (`step 1 (wait human): the reply holds the secret Ty0mW4zR8nB3c`); it is not in `breaks.py`. What a person types into a password, code or card-code field is masked in the handoff's reply and remembered (`actor/wait.rs`; tests in `tests/human.rs`, module `handoff`): the fake phone here has no such typing, so the property does not generate it. The sync commit is not moved.

2026-11-28, `set` (D147, D148, D149): a `set` action carries a secret per field (`secrets::carried`, `Kept::of`, `trace::hide_action`, `Debug` for `SetField`). The property generates it (`Step::Set`: a note and a password, either marked secret, alone or in a batch, in either order) and two fixed sessions cover it. Break run on win-pc: `carried` ignoring `set` failed the check with `step 0 (set): the reply holds the secret Sn0mW4zR8nB3c`. A saved `set` keeps a secret field as `secret: true` with its `value` empty and a `secret_env` the CLI names (`--test replay a_secret_field_of_a_set_is_saved_as_the_variable_it_is_read_from_and_replayed_from_it`). The sync commit is not moved.

2026-11-29, `live2` (D172): text a person types on the live page is a new way text reaches the daemon (`person` with `{kind: "text"}`). It is not marked secret (decision D172 says why): `trace::sanitize` keeps its length only, no watcher event carries it, and `PersonInput`'s `Debug` prints a count. `--test watch text_typed_on_the_page_reaches_the_phone_and_no_event_or_trace_holds_it` checks the device got it as keystrokes and that no event and no file under the home holds it; the break that drops the trace's mask failed it (`traces/....jsonl holds the typed text`). The property does not generate it (no agent call can). The sync commit is not moved.

2026-11-29, `live3` (D198): two new doors to watchers. A call's progress lines go to every watcher as `{kind: "progress", session, message}`, masked in `Daemon::connection` with `self.secrets.with(secrets::carried(method, params))`, the same list `finish` masks the end event with; the lines are the daemon's own words, and the one that can quote an agent's text (`wait human`'s) is the one D165 already masks for the notification. An action's end event now carries the CLI's first line (`commands::show_action`), whose only text beyond the summary is `NOT verified: <what the screen shows>`, and `finish` masks `lines` after building them as before. The property drives no watcher, so it does not search either door; `--test all secret_property::` passed on win-pc in the whole run. No break was run for these doors. The sync commit is not moved.

2026-11-29, `live4` (D209): the property now reaches both doors the record above left open. Every call runs inside a progress sink (`progress::told`), and the lines it receives are searched with the reply: they are the text the calling client, `daemon.log` and the watchers get. Its first run failed: `wait human`'s line `waiting for a person: <what>` was unmasked (`step 1 (wait human): the reply holds the secret Ty0mW4zR8nB3c`), now masked in `actor/wait.rs` with `Desk::masked`. `Step::Takeover` has a person take the phone over, touch the password field, type a password the daemon is not told is secret, and hand back; that text is searched everywhere the secrets are, and the password field may take it. At the hand-back the daemon remembers what a person left in a password, code or card-code field (`typed_secrets`, shared with `wait human`). Breaks B12 to B14 below, run on win-pc: B12 and B13 fail the property, B14 passes (a second layer). The watcher's own mask of a progress line in `Daemon::connection` is a second layer too: the line is masked before it reaches it, and the property, which runs in process, does not open a socket. `--test all secret_property::` 3 passed, `--lib secrets` 6 passed. The sync commit is not moved.

2026-11-29, `xray` (D214 to D216): a page's requests are a new way text reaches replies: an action's `net` lines, `logs --net` and `wait request:` show a request's path, which may hold a secret the agent typed. `core::requests::shown` drops query values and user names and turns percent escapes back into characters, so `Daemon::call`'s mask finds a secret in a path; the lines leave only through `Daemon::call`. The property generates it (`Step::Requests`, a tap during which the fake page sends every earlier secret, percent-escaped, in a path segment and a query value, with and without the `net` order, then `logs` with `net` and `wait request:`), and the every-step session has both. Break run on win-pc: the mask skipping the `net` field failed the property with `step 1 (requests): the reply holds the secret Sn0mW4zR8nB3c: {... "net":["POST /api/Sn0mW4zR8nB3c/x?token=… 500 in 5 ms"]`; a break that kept half of each query value passed, since the oracle searches whole secrets (the query rule itself is held by `core::requests` unit tests and `--test all requests::`). `--test all secret_property::` 3 passed, `--lib` 238 passed. The property's secrets are letters and digits, so the percent-decoding is held by the unit tests and the live run (`net GET /api/code/•••?code=… 401`), not by the property. The sync commit is not moved.

2026-11-29, `nochange` (D222 to D224): two new reply fields, both leaving through `Daemon::call`. An action's `nochange` quotes screen text (a covering element's `label`, the system's not-responding words); a screenshot's `unexplained` lists parts, each with a `path` and, inline, a `data_b64` that the mask skips by key at any depth as it skips the top one. Neither takes text a caller gave. The covered-files diff since `8ecb9c6c` is the `nochange` import and its `None` in `actor.rs` and the fields in `wire.rs`. `--test all secret_property::` 3 passed, `--lib secrets` 6 passed on win-pc; break B1 failed as it should (`step 0 (type): the reply holds the secret Ty0mW4zR8nB3c`). The property does not generate an unchanged tap or `--unexplained`. The sync commit is not moved.

2026-11-29, `teach` (D229): a person's touches become steps, and a new door: each step is sent as a line to the call that began the teaching, through the connection and not through `Daemon::call`'s mask. The property generates it (`Step::Teach`: a person taps the password field, types a password on the phone itself, which the daemon is not told is secret, taps the text that shows the note, and another session stops the teaching; the teaching's reply, its lines and the stop's reply are searched). Its first run failed: `step 1 (a person teaches a flow): the reply holds the secret Ty0mW4zR8nB3c`, a line `tap "Ty0mW4zR8nB3c"` quoting the note's label. Lines are now masked in `actor/teach.rs` (`tell`). Break B15 run on win-pc failed the property as it should. A taught password step keeps no text (`Kept::done`, the same path as `Kept::step`). `--test all secret_property::` 3 passed, `--lib secrets` 6 passed. The sync commit is not moved.

2026-11-29, `why` (D218, D219): two new doors. The daemon keeps each ended call in memory with the screen it left (`daemon/why.rs`), masked with that call's secrets, and `why` returns them masked with every secret any kept call carried, short ones too; the CLI writes them into one file. The property now asks `why` at the end of every session and searches its reply and the file `phonedriver::why::page` makes from it (`the file \`why\` writes holds the secret`). Its secrets are all 4 characters or more, which the reply's own mask in `Daemon::call` already covers, so the ring's mask is a second layer there; `--test all why::a_secret_is_in_no_part_of_what_is_kept_short_or_long` covers a 3-character secret on a later screen. The sync commit is not moved.

2026-11-29, after `teach` was merged: the property failed once in a whole run on the Mac mini and passed on the next, because it draws new sessions every run and keeps no failing case. 2,000 cases a run found it again in the second run: `Set` (password secret), `Teach`, then a plain `type` into the focused field put plain text into the password field. A person teaching had moved the focus, and the session still trusted the screen it saw before, so the `Type` arm's check read the old focus. A teaching that ends now clears every session's last screen, as a handed-back takeover does (`actor/teach.rs`). The session is the first entry of `the_sessions_that_leaked_before_the_fixes_stay_closed`. A single green run of 256 cases is weak evidence after a change to who can touch the phone: run `PROPTEST_CASES=3000` a few times.

2026-11-29, `ids` (D244): `Kept::of` now resolves an action's text or id target on the last screen and keeps the element's id with the target text the agent gave (`journal::aimed`). It adds an id read from the screen and no text that was not already kept; a secret `type`'s text is still cleared by `Kept::of` and again by `Kept::done` (a hand break that skips the first clear passes, as the second layer catches it). `PROPTEST_CASES=3000 --test all secret_property::` 3 passed, `--lib secrets` 6 passed on win-pc; B1 applied by hand there failed as it should (`step 0 (type): the reply holds the secret Ty0mW4zR8nB3c`). The generators reach the change through `NoteByName` and `PasswordByName`. The sync commit is not moved.

2026-11-29, D263: the `journal` and `teach` replies carry `before`, the elements of the screen the last action was aimed at, as `snapshot` lists them. It is a reply field that leaves through `Daemon::call` and its mask like a snapshot's elements; it takes no secret text and writes nothing. A steps file gains only the landmark's label, which never holds the mask or a field's text (`paths::landmark_after` keeps `landmark`'s filters). `--test all -- mcp:: replay:: teach:: secret_property:: guard_property::`: 153 passed on win-pc. No break was run. The sync commit is not moved.

2026-11-29, `why3` (D268): the ring keeps each call's words for 10 minutes or 1,000 calls, not 30 s, with the secrets that call carried; a call older than 30 s loses its screen's elements, never its secrets list, and `why` masks every kept call with every kept call's secrets as before. New export fields `earlier` (a count) and `since` (a time) hold no text. `PROPTEST_CASES=3000 --test all secret_property::` 3 passed, `--lib secrets` 6 passed on win-pc. B1 failed as it should (`step 0 (type): the reply holds the secret Ty0mW4zR8nB3c`). A hand break that drops the ring's own mask at export passed the property (the reply's mask is the first layer for secrets of 4 characters or more) and failed `--test all why::a_secret_is_in_no_part_of_what_is_kept_short_or_long` (`the kept calls hold "k9!"`). The sync commit is not moved.

When you finish a change, run:

```
git diff --stat 4810ba8 -- crates/cli/src/daemon/secrets.rs crates/cli/src/daemon/mod.rs crates/cli/src/daemon/trace.rs crates/cli/src/daemon/actor.rs crates/cli/src/daemon/session.rs crates/cli/src/daemon/journal.rs crates/cli/src/wire.rs crates/core/src/device.rs crates/core/src/testing.rs
```

Empty output means the check still describes the code. Otherwise read the diff for: a new method or action that takes secret text (add it to `secrets::carried` and to `Step` in the test); a new place the daemon writes (a file, a log line, a new process: F5 was one, and such a place must mask with `Secrets::masked` itself); a reply that leaves by another door than `Daemon::call`; a new string field whose content must not be masked (as `data_b64` is skipped); a change to when plain text is refused. Run the check. When it passes and you have confirmed the generators still reach the changed code, move the sync commit to the new hash. Do not move it only because the test passes: a new secret-carrying call the generators never send passes too.

## Run

```
cargo test --locked -p phonedriver --test all secret_property::
cargo test --locked -p phonedriver --lib secrets
```

About 2 seconds after the build. `-- --nocapture` prints `coverage:` lines; a good run ends near 160 types that worked, 40 refused or failed, 115 shell commands and 150 secrets. To list every kind of leak instead of the first: `cargo test --locked -p phonedriver --test all secret_property::survey -- --ignored --nocapture` (about 15 seconds). On the Mac mini there is no blaze; on a machine with it, `blaze test -p phonedriver --test all secret_property::`.

A failure prints one line per leak and the shrunk session, for example:

```
step 1 (snapshot): the reply holds the secret Ty0mW4zR8nB3c: {"changed":true,…
steps: [Type { flagged: true, into: Note, … }, Snapshot], full trace false, deaf fields false, failing device false
```

Read it as: step 0 typed a secret into the note field, step 1 took a snapshot, and the snapshot's reply printed the secret. `Ty<n>…` is the text typed at step n; `login --token Sh<n>…` is the shell command of step n. `flagged` is `secret: true`. `into` is how the field was named: `Note` and `Password` by ref, `NoteByName` and `PasswordByName` by label, `Focused` with no target.

## Real bug or modelling error

A **real bug** is a line of the form `the reply holds the secret`, `<file> holds the secret`, `the steps save would write hold the secret`, `the device's call log prints the secret`, or `the password field was given text that was not marked secret`. Reproduce it in `crates/cli/tests/daemon.rs` with `FakeSource` and the same calls, and read the reply. If the story reads wrong in the product's terms ("the user's password is in the snapshot the agent was sent"), it is a bug. Report it with the session; do not change the oracle to make it pass.

A **modelling error** is when the fake phone did something no phone can. The two this check has met: the fake printing back a text the daemon never sent it (a refused step's text), and a failure message written before the session that named texts of later steps. A phone can only echo what it was given. Other causes: a new string field that legitimately carries bytes a secret can collide with (skip it in `hide_value`, as `data_b64` is, and say so in D70); a deliberate change to what counts as secret (update D70 in `docs/decisions.md` first, then the oracle, in the same commit).

If `every_kind_of_step_works_on_the_fake_phone` fails, fix the harness first: the other results mean nothing until it passes.

To see the check fail on purpose: `python3 .claude/skills/verify-secrets/breaks.py <name>` applies one break to the product code, runs the check, writes the file back as it was, and saves the output under `target/verify-secrets/`. Run it with no argument for the names.

The script writes the file back with a new modification time, which is what makes cargo build it again. If you then copy the tree to another machine with `rsync -a` (or anything that sets times back), cargo there keeps the broken build and the check fails on correct code: `touch` the file on that machine.

| Break | Caught by |
|---|---|
| B1 replies are not masked (`mod.rs`) | property, fixed sessions |
| B2 a secret is forgotten after its own call (`secrets.rs`) | property, fixed sessions |
| B3 a batch step's secret is not read | property, fixed sessions |
| B4 a shell command's secret is not read | property |
| B5 the trace keeps typed text (`trace.rs`) | nothing since `Traces::record` also masks its params with the remembered secrets (seen 2026-11-24: the break passes); it guards text that was not marked secret, which this check does not search for |
| B6 the trace keeps a secret command | property |
| B7 `Debug` prints typed text (`device.rs`) | property, fixed sessions |
| B8 `Debug` prints a shell command | property |
| B9 a failed step leaves the old focus trusted (`actor.rs`) | fixed sessions only |
| B10 plain text goes into a password field | property, fixed sessions |
| B11 the steps file of a recording is not masked (`actor.rs`) | fixed sessions |
| B12 `wait human`'s progress line keeps the agent's words (`actor/wait.rs`) | property, fixed sessions |
| B13 the trace keeps what a person typed on the live page (`trace.rs`) | property, fixed sessions |
| B14 an action's end event keeps its `lines` unmasked (`mod.rs`) | nothing: the reply the lines are made from is masked first |
| B15 a taught step's line keeps a label that shows a secret (`actor/teach.rs`) | property, fixed sessions |

Before a commit that touches the covered files, run at least one break in the area you changed and confirm it still fails. A check that cannot fail is dead.

## Findings, fixed

Found on the first run, 2026-11-15, and fixed in the sync commit (decision D70 has the detail):

- **F1.** A secret typed into a field that shows its text was masked in that one reply, then printed by the next `snapshot`, `find` or action reply, and written to the trace under `--trace-full`.
- **F2.** A secret `type` as a `batch` step was not masked at all. Only a client other than the CLI and MCP could send one.
- **F3.** After a secret `type` whose tap moved the focus to the password field and whose text then failed, the next plain `type` with no target trusted the old screen and pasted plain text into the password field.
- **F4.** `FakeDevice` kept a shell command as a `String`, so a failed assertion printing the call log printed a `shell --secret` command.
- **F5.** Found by a review, not by this check, the day it was written: the steps file of a recording is written inside the actor, before `Daemon::call` masks anything, so a tap on a label that showed a remembered secret wrote the secret to `<video>.steps.jsonl`. The fake phone had no such label then. It has one now (`TapWhatTheNoteSays`).

2026-11-30, `why` hands over the steps (D275): a new door. The daemon's `why` ring keeps each step a session's journal records (`Journal::fresh`, `Ring::step`), masks them with every kept call's secrets in `export`, and the CLI writes them beside the page as `<page>.steps` through `save`'s `name_secrets` and `store_steps`; the text block names the file and the variables a secret step reads. The property's `why` check now also searches the steps `phonedriver::why::replay_steps` picks from that reply. `PROPTEST_CASES=3000 --test all secret_property::` 3 passed three times on win-pc, `--lib secrets` 6 passed. A break of the ring's step mask alone passed (the export's mask and both of `Daemon::call`'s still hold it); a break of all four for `why` failed it as it should (`the steps file \`why\` writes holds the secret Ty0mW4zR8nB3c`). `--test all replay::why_writes_the_steps_save_would_from_the_last_restart_and_the_agents_save_still_gets_every_step` checks the written file and the text for a typed password. The sync commit is not moved.

2026-11-30, D284 and the `why` wording: an action's `nochange` gained `behind`, a number of milliseconds and no text a caller gave; `video_barrier`'s `drawn_us` is a clock reading the daemon reads and does not return. `why`'s text block lost its attach sentence; the steps file it writes is unchanged. No new door. `--test all secret_property::` passed in the whole run on win-pc (`run-why3-whole3.log`). No break was run. The sync commit is not moved.

## Not covered

- Pixels: a screenshot, a recording, and the screenshot copies of `--trace-screens` show what the phone shows.
- A secret under four characters after its own call; a secret the device prints back changed (escaped, wrapped, cut short); a later call that itself carries the same text without `secret`.
- The CLI and the MCP server: how they read the secret (stdin, `PHONEDRIVER_SECRET`), their own error text, the refusal of a secret on argv and in a batch on the command line, and how the MCP server passes a `type` step's `secret` in a `batch` or before a `then`. `tests/e2e.rs` and `tests/mcp.rs` have example tests for those; the daemon's side of a secret batch step is in the property.
- The on-device agent (Java) and what Android or iOS log about a paste; the clipboard after a secret paste.
- `clipboard`, `logs`, `setting`, `wait`, `app` and `screenshot` calls are not generated. Their replies leave through the same `Daemon::call`, so the mask applies, but no session here proves it.
- More than one device, a daemon restart (the list of secrets is in memory only), two calls at once.
- Bounds: sessions of at most 6 steps, secrets of 13 and 26 characters, two fields, one screen. A pass covers those.
