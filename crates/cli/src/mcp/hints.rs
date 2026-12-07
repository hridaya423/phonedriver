//! Hints and reply lines are written for the command line. Over MCP a command line that a tool does is said as that
//! tool and its arguments, and one only the person can run (`ios setup`, `wifi on`, `daemon stop`) is said as theirs
//! to run in a terminal, never as a tool (decision D1165).

/// The reply lines other than hints that hold command-line words: how such a line begins, the words, and the tool's.
const OWN_LINES: &[(&str, &str, &str)] = &[
    (
        "recording the screen to ",
        "`phonedriver record stop`",
        "`screenshot` with `record: \"stop\"`",
    ),
    (
        "the recording ended with the release ",
        "`record stop`",
        "`screenshot` with `record: \"stop\"`",
    ),
    ("no requests were seen ", LAUNCH_NET, LAUNCH_WATCHED),
    ("no request failed ", LAUNCH_NET, LAUNCH_WATCHED),
    ("and ", "older: raise `--limit`", "older: raise `max_lines`"),
    (
        "kept ",
        "a replay with --screens",
        "a replay with `screens`",
    ),
    ("kept ", "; `--force` writes ", "; `force: true` writes "),
    (
        "`setting restore` writes ",
        "`setting restore`",
        "`setting` with `restore: true`",
    ),
    (
        "nothing from it is shown or touched: ",
        "`press back` or `press home`",
        "`press` with key `back` or `home`",
    ),
];

/// The command-line words a refusal's message holds, and the tool's.
const MESSAGE_WORDS: &[(&str, &str)] = &[
    ("`record stop`", "`screenshot` with `record: \"stop\"`"),
    (
        "`type --into` without `--append`",
        "`type` with `into` and no `append`",
    ),
    ("`--mode set`", "`type` with `mode: \"set\"`"),
    ("`type --mode paste`", "`type` with `mode: \"paste\"`"),
];

/// A refusal's message in tool vocabulary: its own words, then what `for_mcp` says of a hint.
pub(super) fn message_for_mcp(message: &str) -> String {
    for_mcp(
        &MESSAGE_WORDS
            .iter()
            .fold(message.to_string(), |m, (from, to)| m.replace(from, to)),
    )
}

const LAUNCH_NET: &str = "`launch <app> --net`";
const LAUNCH_WATCHED: &str = "`launch` with `expect: [\"net\"]`";

/// A message that tells how to start an app watched (`launch <app> --net`), in the tool's words.
fn launch_watched(message: &str) -> String {
    let mut out = message.replace(LAUNCH_NET, LAUNCH_WATCHED);
    while let Some(end) = out.find(" --net`") {
        let Some(start) = out[..end].rfind("`launch ") else {
            break;
        };
        let app = out[start + "`launch ".len()..end].to_string();
        out.replace_range(
            start..end + " --net`".len(),
            &format!("`launch` with `app` {app} and `expect: [\"net\"]`"),
        );
    }
    out
}

/// Success text with its hints and other command-line words in tool vocabulary; element lines are left alone.
pub(super) fn success_text(text: String) -> String {
    text.lines()
        .map(|l| {
            let bare = l.trim_start();
            if let Some(h) = bare.strip_prefix("hint: ") {
                return format!("{}hint: {}", &l[..l.len() - bare.len()], for_mcp(h));
            }
            if l.starts_with("replay the scene with ") {
                return for_mcp(l);
            }
            OWN_LINES
                .iter()
                .filter(|(start, ..)| l.starts_with(start))
                .fold(l.to_string(), |l, (_, from, to)| l.replace(from, to))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

const PHRASES: &[(&str, &str)] = &[
    (
        "replay the same file from step ",
        "`replay` the same file with `from` ",
    ),
    (
        "`phonedriver files list DCIM/Camera` shows more of one folder",
        "`list` with a folder, such as `DCIM/Camera`, shows more of it",
    ),
    (
        "`--mode paste` or `--mode keys`",
        "`mode` `paste` or `keys`",
    ),
    ("`--mode keys`", "`mode` `keys`"),
    ("`--within <list ref>`", "`in` with the list's ref"),
    ("`scroll --until`", "`scroll` with `until`"),
    (
        "Use `--secret` (stdin or PHONEDRIVER_SECRET) on a `type` of its own.",
        "Use `secret: true`.",
    ),
    (
        "`phonedriver bug --text` names the function",
        "ask the user to run `phonedriver bug --text`, which names the function",
    ),
    ("`type --into @", "`type` with `into` `@"),
    ("`wait human`", "`wait` with `human`"),
    (
        "`--grep words` keeps only the lines with them, `--all` prints everything",
        "`find` keeps only the lines with those words",
    ),
    (
        "Pass `--device <id>` with one of",
        "Call `devices` with `use` set to one of",
    ),
    ("`--device <id>`", "`device`"),
    ("`--device android:", "`device: android:"),
    ("`--timeout`", "`timeout_ms`"),
    ("`--as`", "`as`"),
    (
        "`save --as` saves a scene of two or more devices; save one device's steps with `--device`",
        "`as` on a save writes a scene of two or more devices: with one device, leave `as` out",
    ),
    ("`--limit`", "`max_lines`"),
    ("`--into`", "`into`"),
    ("`--max`", "`max`"),
    (
        "`phonedriver doctor` says what is missing",
        "ask the user to run `phonedriver doctor` to see what is missing",
    ),
    (
        "Run `phonedriver doctor` to see what this device supports.",
        "Try another approach; this device does not support that.",
    ),
    (
        "ask the user to run `phonedriver release`",
        "ask the user to run `phonedriver release` in a terminal",
    ),
    (
        "Leave out `--display hidden` (and unset `PHONEDRIVER_DISPLAY`) to work",
        "Ask the user to unset PHONEDRIVER_DISPLAY in this MCP server's config to work",
    ),
    (
        "run them with `--expect perf`, or set `phonedriver expect perf`",
        "run them with `expect: [\"perf\"]`, with `keep: true`",
    ),
    (
        "(it does not know `daemon --stdio`)",
        "(it is older than the farm needs)",
    ),
    (
        "run the same command again with `--autonomous` only when they say yes or have granted full autonomy.",
        "do not call the tool again until they say yes and open the live page, where it asks them.",
    ),
];

/// What precedes a command the person runs already: it is left as it is.
const THEIRS_ALREADY: &[&str] = &[
    "ask the user to run ",
    "ask them to run ",
    "can run ",
    "the user's terminal command ",
];

const THEIRS: &str = "the user's terminal command ";

/// Hints are written for the command line. The MCP agent has tools and arguments, not `phonedriver` commands and flags.
pub(super) fn for_mcp(hint: &str) -> String {
    let mut out = launch_watched(hint);
    for (from, to) in PHRASES {
        out = out.replace(from, to);
    }
    let mut at = 0;
    while let Some(found) = out[at..].find("`phonedriver ") {
        let start = at + found;
        let Some(len) = out[start + 1..].find('`') else {
            break;
        };
        let end = start + len + 2;
        let before = out[..start].to_lowercase();
        if THEIRS_ALREADY.iter().any(|t| before.ends_with(t)) {
            at = end;
            continue;
        }
        let run = ["Run ", "run "]
            .into_iter()
            .find(|r| out[..start].ends_with(r));
        let call = as_tool(&out[start + "`phonedriver ".len()..end - 1]);
        let capital = run == Some("Run ");
        let (from, said) = match (call, run) {
            (Some(call), Some(r)) => (
                start - r.len(),
                format!("{}{call}", if capital { "Call " } else { "call " }),
            ),
            (Some(call), None) => (start, call),
            (None, Some(r)) => (
                start - r.len(),
                format!(
                    "{}{}",
                    if capital {
                        "Ask the user to run "
                    } else {
                        "ask the user to run "
                    },
                    &out[start..end]
                ),
            ),
            (None, None) => {
                let opens = before.trim_end().is_empty() || before.trim_end().ends_with('.');
                let lead = if opens {
                    "The user's terminal command "
                } else {
                    THEIRS
                };
                (start, format!("{lead}{}", &out[start..end]))
            }
        };
        out.replace_range(from..end, &said);
        at = from + said.len();
    }
    out
}

/// A `phonedriver` command line as the tool call that does the same, or `None` when no tool does it and the person
/// runs it in a terminal.
fn as_tool(line: &str) -> Option<String> {
    let mut words: Vec<&str> = line.split_whitespace().collect();
    let device = match words.as_slice() {
        ["--device", d, ..] => {
            let d = d.to_string();
            words.drain(..2);
            Some(d)
        }
        _ => None,
    };
    let (&verb, rest) = words.split_first()?;
    let plain = |w: &&str| !w.starts_with('-');
    let call = match (verb, rest) {
        ("replay", [_, ..]) => replay_call(rest)?,
        ("save", [file]) => format!("`replay` with `file` {file} and `save: true`"),
        ("logs", [app]) if plain(app) => format!("`logs` with `app` {app}"),
        ("scroll", _) => {
            let mut out = "`scroll`".to_string();
            for w in rest {
                let w = match *w {
                    "--within" | "--in" => "in",
                    "--until" => "until",
                    "--max" => "max",
                    "--collect" => "collect",
                    w if w.starts_with("--") => return None,
                    w => w,
                };
                out.push(' ');
                out.push_str(w);
            }
            out
        }
        ("snapshot", ["--no-settle"]) => "`snapshot`".into(),
        ("snapshot" | "screenshot", ["--within", r]) => format!("`{verb}` with `within` {r}"),
        (
            "snapshot",
            [flag @ ("--diff" | "--interactive" | "--audit" | "--source" | "--pixels")],
        )
        | ("screenshot", [flag @ ("--unlabeled" | "--unexplained" | "--marks")]) => {
            format!("`{verb}` with `{}`", &flag[2..])
        }
        ("find", []) => "`snapshot` with `find`".into(),
        ("find", text) if text.iter().all(plain) => {
            format!("`snapshot` with `find` {}", text.join(" "))
        }
        ("notifications", []) => "`snapshot` with `notifications`".into(),
        ("tap", [target]) if plain(target) => format!("`tap` with `target` {target}"),
        ("press", [key]) if plain(key) => format!("`press` with key `{key}`"),
        ("launch", [app]) if plain(app) => format!("`launch` with `app` {app}"),
        ("launch", [app, "--restart"]) => format!("`launch` with `app` {app} and `restart: true`"),
        ("boot", []) => "`devices` with `boot`".into(),
        ("boot", name) if name.iter().all(plain) => {
            format!("`devices` with `boot: {}`", name.join(" "))
        }
        ("release", []) => "`devices` with `release: true`".into(),
        ("resume", []) => "`devices` with `resume: true`".into(),
        ("record", [action @ ("start" | "stop")]) => {
            format!("`screenshot` with `record: \"{action}\"`")
        }
        ("wait", [condition]) if plain(condition) => {
            format!("`wait` with condition `{condition}`")
        }
        ("apps", [action, app]) if plain(action) && plain(app) => {
            format!("`apps` with `action` {action} and `app` {app}")
        }
        ("apps", ["notify", app, payload @ ..]) if plain(app) && payload.iter().all(plain) => {
            format!(
                "`apps` with `action` notify, `app` {app} and `payload` {}",
                payload.join(" ")
            )
        }
        ("apps", [action, app, permissions @ ..])
            if plain(action) && plain(app) && permissions.iter().all(plain) =>
        {
            format!(
                "`apps` with `action` {action}, `app` {app} and `permissions` {}",
                serde_json::to_string(permissions).unwrap_or_default()
            )
        }
        ("files", ["list", folder]) => format!("`files` with `list` {folder}"),
        ("checkpoint", [name, "--app", app]) => {
            format!("`checkpoint` with `action` save, `name` {name} and `app` {app}")
        }
        ("assert", ["pixels", baseline, "--update"]) => format!(
            "`batch` with one `assert` step: `that: \"pixels\"`, `baseline` {baseline} and `update: true`"
        ),
        ("expect", []) => "`launch` or `batch` with `expect` and `keep: true`".into(),
        ("expect", orders) if orders.iter().all(plain) => format!(
            "`launch` or `batch` with `expect: {}` and `keep: true`",
            serde_json::to_string(orders).unwrap_or_default()
        ),
        ("sensor", ["network"]) => "`network`".into(),
        (
            "snapshot" | "screenshot" | "devices" | "logs" | "launch" | "wait" | "apps" | "files"
            | "checkpoint" | "batch" | "shell" | "setting" | "clipboard" | "type" | "set" | "swipe"
            | "tap" | "press" | "network" | "replay",
            [],
        ) => format!("`{verb}`"),
        _ => return None,
    };
    Some(match device {
        Some(d) => format!("{call} on `device` {d}"),
        None => call,
    })
}

/// `replay FILE --as alice=a --as bob=b --from 3` as the arguments of the `replay` tool. The file is every word before
/// the first flag, so a path with spaces (`my runs/a.steps`, `"my runs/a.steps"`) stays one file. `None` for a flag
/// the tool has no argument for.
fn replay_call(words: &[&str]) -> Option<String> {
    let flags = words
        .iter()
        .position(|w| w.starts_with("--"))
        .unwrap_or(words.len());
    let joined = words[..flags].join(" ");
    let file = joined.trim_matches(['"', '\'']);
    if file.is_empty() {
        return None;
    }
    let mut people = std::collections::BTreeMap::new();
    let mut from = None;
    let mut rest = words[flags..].iter();
    while let Some(word) = rest.next() {
        match (*word, rest.next()) {
            ("--as", Some(pair)) => {
                let (name, device) = pair.split_once('=')?;
                people.insert(name, device);
            }
            ("--from", Some(n)) => from = Some(*n),
            _ => return None,
        }
    }
    let file = if file.contains(char::is_whitespace) && !file.starts_with('<') {
        serde_json::to_string(file).ok()?
    } else {
        file.to_string()
    };
    let mut args = vec![format!("`file` {file}")];
    if !people.is_empty() {
        args.push(format!("`as` {}", serde_json::to_string(&people).ok()?));
    }
    if let Some(n) = from {
        args.push(format!("`from` {n}"));
    }
    let last = args.pop()?;
    Some(if args.is_empty() {
        format!("`replay` with {last}")
    } else {
        format!("`replay` with {} and {last}", args.join(", "))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_name_tools_and_arguments() {
        let cases = [
            (
                "Run `phonedriver snapshot` for fresh refs; closest now: @e9 button \"X\"",
                "Call `snapshot` for fresh refs; closest now: @e9 button \"X\"",
            ),
            (
                "Hide the keyboard with `phonedriver press hide-keyboard`, or `phonedriver scroll down` to bring the element above it.",
                "Hide the keyboard with `press` with key `hide-keyboard`, or `scroll` down to bring the element above it.",
            ),
            (
                "Use `--mode paste` or `--mode keys`; `set` works only where the device can set field values.",
                "Use `mode` `paste` or `keys`; `set` works only where the device can set field values.",
            ),
            (
                "Use `--secret` (stdin or PHONEDRIVER_SECRET) on a `type` of its own.",
                "Use `secret: true`.",
            ),
            (
                "this changed nothing 3 times in a row, so do not repeat it: `phonedriver screenshot` shows the screen, or act on another target; a person can run `phonedriver bug --html`",
                "this changed nothing 3 times in a row, so do not repeat it: `screenshot` shows the screen, or act on another target; a person can run `phonedriver bug --html`",
            ),
            (
                "`phonedriver bug --text` names the function once macOS has written the report",
                "ask the user to run `phonedriver bug --text`, which names the function once macOS has written the report",
            ),
            (
                "Run `phonedriver bug --html` to save the last 30 s.",
                "Ask the user to run `phonedriver bug --html` to save the last 30 s.",
            ),
            (
                "`phonedriver logs com.example` prints its last log lines",
                "`logs` with `app` com.example prints its last log lines",
            ),
            (
                "A field holds that text: @e2 textbox \"Name\". A text target names an element, not what is typed in it: use its ref, e.g. `type --into @e2`.",
                "A field holds that text: @e2 textbox \"Name\". A text target names an element, not what is typed in it: use its ref, e.g. `type` with `into` `@e2`.",
            ),
            (
                "The person did not finish (sign in). Run `phonedriver snapshot` to see where they stopped, then `wait human` again with a longer `--timeout`.",
                "The person did not finish (sign in). Call `snapshot` to see where they stopped, then `wait` with `human` again with a longer `timeout_ms`.",
            ),
            (
                "`phonedriver screenshot --unexplained` crops what the snapshot has no text for, `phonedriver screenshot --within @e5` that element",
                "`screenshot` with `unexplained` crops what the snapshot has no text for, `screenshot` with `within` @e5 that element",
            ),
            (
                "Pass `--device <id>` with one of: a (Pixel 7), b (iPhone 17).",
                "Call `devices` with `use` set to one of: a (Pixel 7), b (iPhone 17).",
            ),
            (
                "Increase `--timeout`, or run `phonedriver snapshot` to check the screen.",
                "Increase `timeout_ms`, or call `snapshot` to check the screen.",
            ),
            (
                "Connect a device or start an emulator; `phonedriver doctor` says what is missing (adb, USB debugging, a dropped tunnel).",
                "Connect a device or start an emulator; ask the user to run `phonedriver doctor` to see what is missing (adb, USB debugging, a dropped tunnel).",
            ),
            (
                "none of the last 3 taps changed anything, so the Simulator may not be delivering touches: run `phonedriver doctor --device sim:ABCD` to check",
                "none of the last 3 taps changed anything, so the Simulator may not be delivering touches: ask the user to run `phonedriver doctor --device sim:ABCD` to check",
            ),
            (
                "Tap its point instead: `phonedriver tap 20,374`.",
                "Tap its point instead: `tap` with `target` 20,374.",
            ),
            (
                "`--device android:emulator-5554+b` is a screen of your own beside it",
                "`device: android:emulator-5554+b` is a screen of your own beside it",
            ),
            (
                "nothing changed; the tap may have missed, the app may still be working (`wait` for what you expect), or it changed only what the element list does not show (a web checkbox): `phonedriver screenshot` shows the picture",
                "nothing changed; the tap may have missed, the app may still be working (`wait` for what you expect), or it changed only what the element list does not show (a web checkbox): `screenshot` shows the picture",
            ),
        ];
        for (from, to) in cases {
            assert_eq!(for_mcp(from), to);
        }
        assert_eq!(
            for_mcp(
                "then replay the scene from step 5 for the 3 left: `phonedriver replay chat.steps --as alice=emulator-5554 --as bob=emulator-5558 --from 5`."
            ),
            "then replay the scene from step 5 for the 3 left: `replay` with `file` chat.steps, `as` {\"alice\":\"emulator-5554\",\"bob\":\"emulator-5558\"} and `from` 5."
        );
        assert_eq!(
            for_mcp(
                "run it with `phonedriver replay chat.steps --as alice=<device> --as bob=<device>`"
            ),
            "run it with `replay` with `file` chat.steps and `as` {\"alice\":\"<device>\",\"bob\":\"<device>\"}"
        );
        assert_eq!(
            for_mcp("`phonedriver snapshot --within @e45` prints @e45 whole"),
            "`snapshot` with `within` @e45 prints @e45 whole"
        );
        assert_eq!(
            for_mcp(
                "It may be off screen: `phonedriver scroll down --until \"Signup\"` or `phonedriver scroll right --within @e1 --until \"Signup\"` drags until it shows. Or run `phonedriver snapshot` to see what is on screen."
            ),
            "It may be off screen: `scroll` down until \"Signup\" or `scroll` right in @e1 until \"Signup\" drags until it shows. Or call `snapshot` to see what is on screen."
        );
        let busy = phonedriver_core::error::Error::DeviceBusy {
            id: "sim:A".into(),
            held_by: "default".into(),
            idle_s: 10,
            expires_s: 590,
        }
        .hint();
        assert!(
            for_mcp(&busy).ends_with("or ask the user to run `phonedriver release` in a terminal."),
            "{}",
            for_mcp(&busy)
        );
        assert!(
            !for_mcp("Run `phonedriver doctor` to check the connection.")
                .contains("Run `phonedriver")
        );
    }

    #[test]
    fn command_line_words_in_a_reply_s_own_lines_are_said_as_tool_arguments() {
        for (from, to) in [
            (
                "recording the screen to /t/a.mp4; `phonedriver record stop` ends it",
                "recording the screen to /t/a.mp4; `screenshot` with `record: \"stop\"` ends it",
            ),
            (
                "no requests were seen in this session; requests are seen from an app launched with `launch <app> --net` (iOS Simulator)",
                "no requests were seen in this session; requests are seen from an app launched with `launch` with `expect: [\"net\"]` (iOS Simulator)",
            ),
            (
                "no request failed in this session; requests are seen from an app launched with `launch <app> --net` (iOS Simulator)",
                "no request failed in this session; requests are seen from an app launched with `launch` with `expect: [\"net\"]` (iOS Simulator)",
            ),
            (
                "and 4 older: raise `--limit`",
                "and 4 older: raise `max_lines`",
            ),
            (
                "kept adb = on: its user must confirm this setting; `--force` writes off when they asked for that",
                "kept adb = on: its user must confirm this setting; `force: true` writes off when they asked for that",
            ),
            (
                "`setting restore` writes them back; leave them when the change was the task",
                "`setting` with `restore: true` writes them back; leave them when the change was the task",
            ),
            (
                "the recording ended with the release and is saved to /t/a.mp4; `record stop` prints its details",
                "the recording ended with the release and is saved to /t/a.mp4; `screenshot` with `record: \"stop\"` prints its details",
            ),
            (
                "nothing from it is shown or touched: `press back` or `press home`, then `launch` an app in the scope",
                "nothing from it is shown or touched: `press` with key `back` or `home`, then `launch` an app in the scope",
            ),
            (
                "   hint: `phonedriver logs com.example` prints its last log lines",
                "   hint: `logs` with `app` com.example prints its last log lines",
            ),
        ] {
            assert_eq!(success_text(from.to_string()), to);
        }
        for kept in [
            "@e1 button \"and 4 older: raise `--limit`\"",
            "  @e2 text \"`setting restore` writes them back\"",
            "+ @e3 text \"hint: run `phonedriver snapshot`\"",
        ] {
            assert_eq!(success_text(kept.to_string()), kept);
        }
    }

    #[test]
    fn only_hint_lines_of_a_success_are_rewritten() {
        let text = "ok tapped\n@e1 button \"phonedriver snapshot\"\nhint: retry with `--mode keys`"
            .to_string();
        assert_eq!(
            success_text(text),
            "ok tapped\n@e1 button \"phonedriver snapshot\"\nhint: retry with `mode` `keys`"
        );
    }

    #[test]
    fn a_command_only_the_user_runs_is_theirs_and_never_a_tool() {
        for (from, to) in [
            (
                "Run `phonedriver ios setup` to mount the image.",
                "Ask the user to run `phonedriver ios setup` to mount the image.",
            ),
            (
                "Run `phonedriver ios register` with the device connected",
                "Ask the user to run `phonedriver ios register` with the device connected",
            ),
            (
                "Connect the device with the cable, unlock it and run `phonedriver wifi on`. Then unplug it and retry.",
                "Connect the device with the cable, unlock it and ask the user to run `phonedriver wifi on`. Then unplug it and retry.",
            ),
            (
                "stop the daemon (`phonedriver daemon stop`) and start it again",
                "stop the daemon (the user's terminal command `phonedriver daemon stop`) and start it again",
            ),
            (
                "`phonedriver ios setup` installs the runner",
                "The user's terminal command `phonedriver ios setup` installs the runner",
            ),
            (
                "reads come back when the app answers or closes, and `phonedriver launch Shop --restart` closes it",
                "reads come back when the app answers or closes, and `launch` with `app` Shop and `restart: true` closes it",
            ),
            (
                "start the app again with `phonedriver launch <app> --source`",
                "start the app again with the user's terminal command `phonedriver launch <app> --source`",
            ),
            (
                "`phonedriver snapshot` lists a web view's text as the app draws it, and `phonedriver find` and `scroll --until` look further",
                "`snapshot` lists a web view's text as the app draws it, and `snapshot` with `find` and `scroll` with `until` look further",
            ),
            (
                "Leave out `--display hidden` (and unset `PHONEDRIVER_DISPLAY`) to work on the phone's own screen.",
                "Ask the user to unset PHONEDRIVER_DISPLAY in this MCP server's config to work on the phone's own screen.",
            ),
            (
                "`phonedriver --device emulator-5554 press home` brings the home screen back.",
                "`press` with key `home` on `device` emulator-5554 brings the home screen back.",
            ),
        ] {
            assert_eq!(for_mcp(from), to);
        }
    }

    #[test]
    fn a_refusal_s_message_names_tools_too() {
        for (from, to) in [
            (
                "there is no baseline at home.png; `phonedriver assert pixels home.png --update` keeps this screen there. Nothing was checked",
                "there is no baseline at home.png; `batch` with one `assert` step: `that: \"pixels\"`, `baseline` home.png and `update: true` keeps this screen there. Nothing was checked",
            ),
            (
                "sim:A cannot be forked: a fork is a copy of an Android emulator or an iOS Simulator; `phonedriver boot` starts one, and `phonedriver fork` copies it",
                "sim:A cannot be forked: a fork is a copy of an Android emulator or an iOS Simulator; `devices` with `boot` starts one, and the user's terminal command `phonedriver fork` copies it",
            ),
            (
                "the field would not clear; `phonedriver snapshot` shows what it holds",
                "the field would not clear; `snapshot` shows what it holds",
            ),
            (
                "`record stop` first; then run `phonedriver snapshot`",
                "`screenshot` with `record: \"stop\"` first; then call `snapshot`",
            ),
        ] {
            assert_eq!(message_for_mcp(from), to);
        }
    }

    #[test]
    fn a_replay_file_with_spaces_and_an_app_s_permissions_are_kept_whole() {
        for (from, to) in [
            (
                "go on without this step: `phonedriver replay my runs/a.steps --from 4`",
                "go on without this step: `replay` with `file` \"my runs/a.steps\" and `from` 4",
            ),
            (
                "go on: `phonedriver replay \"my runs/a.steps\" --from 4`",
                "go on: `replay` with `file` \"my runs/a.steps\" and `from` 4",
            ),
            (
                "run it with `phonedriver replay <steps file> --as alice=<device> --from 2`",
                "run it with `replay` with `file` <steps file>, `as` {\"alice\":\"<device>\"} and `from` 2",
            ),
            (
                "`phonedriver replay a.steps --keep-going` lists them all",
                "The user's terminal command `phonedriver replay a.steps --keep-going` lists them all",
            ),
            (
                "`phonedriver apps revoke Maps location` takes it back",
                "`apps` with `action` revoke, `app` Maps and `permissions` [\"location\"] takes it back",
            ),
            (
                "`phonedriver apps grant Maps location camera` gives both",
                "`apps` with `action` grant, `app` Maps and `permissions` [\"location\",\"camera\"] gives both",
            ),
            (
                "`phonedriver apps stop Maps` stops it",
                "`apps` with `action` stop and `app` Maps stops it",
            ),
        ] {
            assert_eq!(for_mcp(from), to);
        }
    }

    #[test]
    fn the_approval_hint_over_mcp_never_names_the_bypass() {
        let hint = phonedriver_core::error::Error::NeedsApproval {
            label: "Pay".into(),
            category: phonedriver_core::error::Category::Payment,
            app: None,
            details: Vec::new(),
        }
        .hint();
        assert!(hint.contains("--autonomous"), "{hint}");
        let said = for_mcp(&hint);
        assert!(!said.contains("autonomous"), "{said}");
        assert_eq!(
            said,
            "Ask the user in chat whether to do it; do not call the tool again until they say yes and open the live page, where it asks them."
        );
    }

    fn source_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                source_files(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }

    fn segments(text: &str) -> impl Iterator<Item = &str> {
        text.split('`').skip(1).step_by(2)
    }

    /// The command line alone: a tool with its arguments, or the user's own command, never a tool that is not there
    /// and never a flag.
    fn alone(tools: &[String], given: &str, out: &str) {
        if out.contains("`phonedriver ") {
            assert!(out.to_lowercase().contains("the user"), "{given} -> {out}");
            return;
        }
        let first = segments(out).next().unwrap_or_default();
        assert!(
            tools.iter().any(|t| t == first),
            "{given} -> {out}: `{first}` is not a tool"
        );
        for s in segments(out) {
            assert!(!s.contains("--"), "{given} -> {out}");
        }
    }

    /// The hint around it: every `call` names a tool, and only a command the user runs keeps a flag.
    fn in_context(tools: &[String], given: &str, out: &str) {
        for (i, _) in out.match_indices("all `") {
            if !matches!(out[..i].chars().last(), Some('C' | 'c')) {
                continue;
            }
            let name: String = out[i + "all `".len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            assert!(
                tools.contains(&name),
                "{given} -> {out}: `{name}` is not a tool"
            );
        }
        for s in segments(out).filter(|s| !s.starts_with("phonedriver ")) {
            assert!(!s.contains("--"), "{given} -> {out}: `{s}`");
        }
    }

    /// Every backticked `phonedriver` command a hint or reply can hold, read from the source, through `for_mcp`.
    #[test]
    fn every_command_line_in_a_hint_becomes_a_real_tool_or_the_user_s_own_command() {
        let tools = crate::mcp::tool_names();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = vec![
            root.join("../core/src/error.rs"),
            root.join("../core/src/render.rs"),
            root.join("../core/src/nochange.rs"),
        ];
        for dir in ["src", "../android/src", "../ios/src"] {
            source_files(&root.join(dir), &mut files);
        }
        let mut seen = 0;
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            for line in text.lines() {
                let code = line.trim_start();
                if code.starts_with("///") || code.starts_with("//!") {
                    continue;
                }
                let mut at = 0;
                while let Some(i) = line[at..].find("`phonedriver ") {
                    let start = at + i;
                    let Some(len) = line[start + 1..].find('`') else {
                        break;
                    };
                    let end = start + len + 2;
                    let from = line[..start].rfind('"').map_or(0, |q| q + 1);
                    alone(&tools, &line[start..end], &for_mcp(&line[start..end]));
                    in_context(&tools, &line[from..end], &for_mcp(&line[from..end]));
                    alone(
                        &tools,
                        &line[start..end],
                        &message_for_mcp(&line[start..end]),
                    );
                    in_context(&tools, &line[from..end], &message_for_mcp(&line[from..end]));
                    seen += 1;
                    at = end;
                }
            }
        }
        assert!(seen > 220, "only {seen} command lines found");
    }
}
