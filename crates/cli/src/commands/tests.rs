use serde_json::json;

#[test]
fn a_listing_names_the_files_it_could_not_offer() {
    let r = json!({"now": 0, "more": 0, "unnamed": 2});
    let said = listed(&[], &r, Some("Download"));
    assert!(said.contains("no files in Download"), "{said}");
    assert!(said.contains("left out for their names: 2"), "{said}");
}

#[test]
fn the_orders_in_force_at_save_join_the_ones_a_step_was_recorded_with() {
    let mut steps = vec![json!({"method": "act", "params": {}, "expect": ["net"]})];
    super::keep_orders(&mut steps, &json!(["alerts:allow"]), &[]).unwrap();
    let kept = steps[0]["expect"].to_string();
    assert!(
        kept.contains("net") && kept.contains("alerts:allow"),
        "{kept}"
    );
}

#[test]
fn a_matrix_takes_default_in_its_list_of_sizes() {
    let sizes = vec!["default".to_string(), "720x1280@320".to_string()];
    let args = super::matrix_args(
        std::path::PathBuf::from("a.steps"),
        vec![("size", sizes.clone())],
        Vec::new(),
        false,
        Vec::new(),
        None,
        Vec::new(),
    );
    assert_eq!(args.ok().map(|a| a.axes), Some(vec![("size", sizes)]));
}

#[test]
fn a_hash_names_an_element_by_its_id_and_keeps_the_text_for_a_label_that_starts_with_one() {
    assert_eq!(
        super::parse_target("#tab-map"),
        json!({"id": "tab-map", "text": "#tab-map"})
    );
    assert_eq!(super::parse_target("#"), json!({"text": "#"}));
    assert_eq!(super::parse_target("# 1"), json!({"text": "# 1"}));
}

#[test]
fn devices_say_a_phone_is_stopped_and_that_its_keys_stop_the_agent() {
    let entry = |id: &str, stopped: serde_json::Value| {
        json!({"id": id, "model": "X8", "os": "Android API 33", "tier": "agent", "capabilities": "TREE",
               "leased_by": null, "stopped": stopped})
    };
    let phone = super::device_table(
        &json!([entry(
            "android:HX8TEST000000001",
            json!({"on": "phone", "at": "14:02:07"})
        )]),
        None,
    );
    assert!(
        phone.contains("stopped on the phone at 14:02:07"),
        "{phone}"
    );
    assert!(
        phone.ends_with(
            "\nVolume Down twice on a phone stops the agent; tell the agent to go on, or run `phonedriver resume`"
        ),
        "{phone}"
    );
    let emulator = super::device_table(
        &json!([entry("android:emulator-5554", serde_json::Value::Null)]),
        None,
    );
    assert!(!emulator.contains("Volume Down"), "{emulator}");
}

/// Windows gives a program's first thread 1 MB of stack and the daemon runs on tokio's default 2 MiB workers, in debug
/// builds too: parsing and running a command fits in a quarter of the first.
#[test]
fn a_command_is_parsed_and_run_on_a_quarter_of_the_windows_main_thread() {
    let ran = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            for args in [
                &["phonedriver", "--help"][..],
                &["phonedriver", "tap", "--help"],
                &["phonedriver", "set", "--help"],
            ] {
                let error = command().try_get_matches_from(args).unwrap_err();
                assert_eq!(error.kind(), clap::error::ErrorKind::DisplayHelp);
            }
            let m = command()
                .try_get_matches_from(["phonedriver", "version"])
                .unwrap();
            start(m)
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(ran, ExitCode::SUCCESS);
}

#[test]
fn a_verb_and_the_futures_that_run_it_stay_small() {
    let g = Globals {
        device: None,
        json: false,
        no_settle: false,
        timeout: None,
        expect_change: None,
        expect: Vec::new(),
        share: false,
        display: DisplayMode::default(),
        approval: None,
        files: None,
        approved: None,
        ask: Vec::new(),
        folder: None,
        mcp: false,
    };
    let sizes = [
        ("Verb", std::mem::size_of::<Verb>()),
        ("Cli", std::mem::size_of::<Cli>()),
        (
            "execute",
            std::mem::size_of_val(&execute(Verb::Version, None, "s", &g)),
        ),
    ];
    eprintln!("{sizes:?}");
    for (what, size) in sizes {
        assert!(size <= 4096, "{what} is {size} bytes");
    }
}

/// A switch as two replays of one run saw it: its picture differs from the kept one until the app draws again.
struct Frozen {
    began: tokio::time::Instant,
    for_ms: u64,
}

#[async_trait::async_trait]
impl super::Shots<Vec<u8>, ()> for Frozen {
    async fn next(&mut self) -> Result<Vec<u8>, ()> {
        Ok(
            if self.began.elapsed() < std::time::Duration::from_millis(self.for_ms) {
                b"halfway".to_vec()
            } else {
                b"kept".to_vec()
            },
        )
    }
}

async fn looked_at(frozen_ms: u64) -> super::Looked<Vec<u8>> {
    let thumb = phonedriver_core::geometry::Rect {
        x: 386.0,
        y: 97.0,
        w: 27.0,
        h: 27.0,
    };
    let compare = |now: &Vec<u8>| -> Result<crate::compare::Report, ()> {
        Ok(if now == b"kept" {
            crate::compare::Report::default()
        } else {
            crate::compare::Report {
                regions: vec![thumb],
                share: 0.002,
                text: vec![crate::compare::TextChange::Removed {
                    text: "e".into(),
                    at: thumb,
                }],
                unread: None,
            }
        })
    };
    let mut shots = Frozen {
        began: tokio::time::Instant::now(),
        for_ms: frozen_ms,
    };
    super::look(
        b"halfway".to_vec(),
        &mut shots,
        compare,
        |a: &Vec<u8>, b: &Vec<u8>| Ok(a == b),
    )
    .await
    .unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_screen_whose_app_drew_nothing_for_two_and_a_half_seconds_still_matches_when_it_does() {
    assert!(matches!(looked_at(2584).await, super::Looked::Same(_)));
}

#[tokio::test(start_paused = true)]
async fn a_screen_that_stays_different_is_told_with_its_picture_once_it_has_been_still() {
    let began = tokio::time::Instant::now();
    let super::Looked::Different(report, now) = looked_at(60_000).await else {
        panic!("a screen that never matched was not told");
    };
    assert_eq!(now, b"halfway");
    assert_eq!(report.regions.len(), 1);
    assert!(began.elapsed() <= super::LOOK_FOR, "{:?}", began.elapsed());
}

/// The tab button just tapped, as an API 37 emulator drew it: shaded for about a second after the tap, then not.
/// `unread` is why a host with no OCR did not compare the text.
async fn shaded_for(ms: u64, unread: Option<&str>) -> super::Looked<Vec<u8>> {
    let button = phonedriver_core::geometry::Rect {
        x: 88.0,
        y: 56.0,
        w: 88.0,
        h: 40.0,
    };
    let compare = |now: &Vec<u8>| -> Result<crate::compare::Report, ()> {
        Ok(if now == b"kept" {
            crate::compare::Report::default()
        } else {
            crate::compare::Report {
                regions: vec![button],
                share: 0.009,
                unread: unread.map(String::from),
                ..Default::default()
            }
        })
    };
    let mut shots = Frozen {
        began: tokio::time::Instant::now(),
        for_ms: ms,
    };
    super::look(
        b"halfway".to_vec(),
        &mut shots,
        compare,
        |a: &Vec<u8>, b: &Vec<u8>| Ok(a == b),
    )
    .await
    .unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_press_shading_that_clears_leaves_no_region_note() {
    assert!(matches!(
        shaded_for(1200, None).await,
        super::Looked::Same(_)
    ));
}

#[tokio::test(start_paused = true)]
async fn where_text_cannot_be_read_a_shading_that_clears_matches_and_one_that_stays_stops() {
    let why = Some("no engine");
    assert!(matches!(
        shaded_for(1200, why).await,
        super::Looked::Same(_)
    ));
    assert!(matches!(
        shaded_for(60_000, why).await,
        super::Looked::Different(..)
    ));
}

#[tokio::test(start_paused = true)]
async fn a_region_with_no_text_that_stays_changed_is_noted_once_it_has_been_still() {
    let began = tokio::time::Instant::now();
    let super::Looked::Silent(now, regions) = shaded_for(60_000, None).await else {
        panic!("a region that stayed changed was not noted");
    };
    assert_eq!((now, regions), (b"halfway".to_vec(), 1));
    assert!(began.elapsed() >= super::STILL_FOR, "{:?}", began.elapsed());
    assert!(began.elapsed() <= super::LOOK_FOR, "{:?}", began.elapsed());
}

#[tokio::test(start_paused = true)]
async fn a_screen_is_not_kept_while_a_press_shading_is_on_it() {
    let mut shots = Frozen {
        began: tokio::time::Instant::now(),
        for_ms: 1200,
    };
    let (_, kept) = super::at_rest(
        b"halfway".to_vec(),
        &mut shots,
        |a: &Vec<u8>, b: &Vec<u8>| Ok(a == b),
    )
    .await
    .unwrap();
    assert_eq!(kept, b"kept");
}

#[test]
fn the_command_list_names_every_command_and_the_help_names_no_missing_readme_section() {
    use clap::CommandFactory;
    let usage = super::usage();
    for verb in super::Cli::command()
        .get_subcommands()
        .filter(|c| !c.is_hide_set())
    {
        assert!(
            usage.lines().any(|l| l.trim() == verb.get_name()),
            "{} is missing from {usage}",
            verb.get_name()
        );
    }
    assert!(
        !super::AFTER_HELP.contains("README"),
        "{}",
        super::AFTER_HELP
    );
    let reference = include_str!("../../../../docs/reference.md");
    assert!(
        reference.contains("\n## Debugging\n")
            && reference.contains("\n## Environment variables\n")
    );
}

const NOT_IN_THE_REFERENCE: &[&str] = &[];

fn named_in(reference: &str, flag: &str) -> bool {
    let needle = format!("--{flag}");
    reference.match_indices(&needle).any(|(at, _)| {
        !reference[at + needle.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-')
    })
}

fn undocumented(cmd: &clap::Command, path: &str, reference: &str, out: &mut Vec<String>) {
    for arg in cmd.get_arguments().filter(|a| !a.is_hide_set()) {
        let Some(long) = arg.get_long().filter(|l| *l != "help" && *l != "version") else {
            continue;
        };
        let item = format!("{path} --{long}");
        if !named_in(reference, long) && !NOT_IN_THE_REFERENCE.contains(&item.as_str()) {
            out.push(item);
        }
    }
    for sub in cmd
        .get_subcommands()
        .filter(|c| !c.is_hide_set() && c.get_name() != "help")
    {
        let path = format!("{path} {}", sub.get_name());
        let said = [
            format!("phonedriver{path}"),
            format!("`{}`", path.trim()),
            format!("`{} ", path.trim()),
        ];
        if !said.iter().any(|s| reference.contains(s.as_str()))
            && !NOT_IN_THE_REFERENCE.contains(&path.as_str())
        {
            out.push(path.clone());
        }
        undocumented(sub, &path, reference, out);
    }
}

#[test]
fn every_shown_verb_and_flag_is_in_the_reference_and_the_reference_names_no_flag_the_binary_lacks()
{
    use clap::CommandFactory;
    let reference = include_str!("../../../../docs/reference.md");
    let mut missing = Vec::new();
    undocumented(&super::Cli::command(), "", reference, &mut missing);
    assert!(
        missing.is_empty(),
        "{} not in docs/reference.md:\n{}",
        missing.len(),
        missing.join("\n")
    );
    assert!(
        !reference.contains("snapshot --capture"),
        "docs/reference.md names `snapshot --capture`, which is not a flag"
    );
}

#[test]
fn a_saved_step_that_is_not_an_action_gets_no_action_key_and_an_old_one_is_dropped() {
    let shell = json!({"method": "shell", "params": {"command": "exit 3"}});
    let typed = json!({"method": "act", "params": {"action": {"kind": "type", "text": "", "secret": true}}});
    let mut steps = vec![shell.clone(), typed];
    super::name_secrets(&mut steps);
    assert_eq!(steps[0], shell);
    assert_eq!(
        steps[1]["params"]["action"]["secret_env"],
        "PHONEDRIVER_SECRET_1"
    );
    let saved_by_0_1_7 = json!({"command": "exit 3", "action": null, "device": "fake:1"});
    assert_eq!(
        super::own_params(&saved_by_0_1_7),
        json!({"command": "exit 3"})
    );
}

#[test]
fn the_apps_under_test_list_splits_on_commas_and_drops_blanks() {
    assert_eq!(
        super::apps_under_test(Some(" com.example.app, ,com.example.other,")),
        vec!["com.example.app", "com.example.other"]
    );
    assert!(super::apps_under_test(None).is_empty());
    assert!(super::apps_under_test(Some("")).is_empty());
}

use super::*;

#[test]
fn logs_net_with_nothing_seen_says_where_requests_are_seen_from_on_every_platform() {
    for failed in [false, true] {
        let said = show_requests(&serde_json::json!({"requests": []}), failed);
        assert!(said.contains("`launch <app> --net`"), "{said}");
        assert!(said.contains("iOS Simulator"), "{said}");
    }
}

pub(super) fn unchanged(summary: &str) -> Value {
    json!({"ok": true, "summary": summary, "settled": true, "settle_ms": 300, "changed": false,
           "observation": {"header": {"device": {"id": "fake:1", "model": "Fake", "os": "FakeOS 1",
           "screen": {"w": 360.0, "h": 800.0}, "orientation": "portrait"}, "app": null, "keyboard": null,
           "alerts": [], "secure_hidden": false, "settle": null},
           "text": "", "kind": "diff", "changed": false, "settled": true, "settle_ms": 300, "loading": false}})
}

#[test]
fn only_a_tap_that_changed_nothing_is_told_it_may_have_missed() {
    let said = |summary: &str| show_action(&unchanged(summary), false).unwrap();
    assert!(
        said("tapped @e3 button \"Save\"")
            .contains("the app may still be working (`wait` for what you expect)")
    );
    assert!(said("tapped @e3 button \"Save\"").contains("the tap may have missed"));
    assert!(said("long-pressed 600 ms @e3 button \"Save\"").contains("the tap may have missed"));
    for other in [
        "screen settled",
        "swiped up",
        "pressed back",
        "scrolled down 1 time",
    ] {
        let out = said(other);
        assert!(!out.contains("tap may have missed"), "{other}: {out}");
    }
    assert!(
        said("swiped up").contains("nothing changed"),
        "{}",
        said("swiped up")
    );
    assert!(
        !said("screen settled").contains("hint:"),
        "{}",
        said("screen settled")
    );
}

#[test]
fn an_empty_secret_is_refused_and_a_blank_file_name_is_not_a_name() {
    assert_eq!(secret_of("hunter2\n").as_deref(), Ok("hunter2"));
    assert_eq!(secret_of(" a b ").as_deref(), Ok(" a b "));
    assert!(secret_of("").unwrap_err().contains("secret is empty"));
    assert!(secret_of("\n").is_err() && secret_of("\r\n").is_err());
    assert!(blank_name(std::path::Path::new("")) && blank_name(std::path::Path::new("  ")));
    assert!(!blank_name(std::path::Path::new("a b.steps")));
}

/// Issue #41: a saved contact flow ended with `wait "{{first}} {{last}}"`, which passed with the wrong number.
/// `save` names each typed value no later step reads back.
#[test]
fn save_names_each_typed_value_no_later_wait_reads_back() {
    let typed = |text: &str| json!({"method": "act", "params": {"action": {"kind": "type", "text": text, "into": {"text": "Phone"}}}});
    let tap =
        json!({"method": "act", "params": {"action": {"kind": "tap", "target": {"text": "Save"}}}});
    let wait = |text: &str| json!({"method": "wait", "params": {"condition": {"appears": {"text": text, "role": null}}}});
    let saved = show_saved(
        "c.steps",
        &[typed("Ada"), typed("0655555552"), tap.clone(), wait("Ada")],
        false,
    );
    assert!(
        saved.contains("no step reads back \"0655555552\" after typing it"),
        "{saved}"
    );
    assert!(!saved.contains("\"Ada\" after"), "{saved}");
    let saved = show_saved(
        "c.steps",
        &[typed("0655555552"), tap, wait("0655555552")],
        false,
    );
    assert!(!saved.contains("reads back"), "{saved}");
}

#[test]
fn an_open_that_names_an_app_is_described_with_its_address() {
    let open = |app: Value| {
        Replay::describe(&json!({"method": "act",
            "params": {"action": {"kind": "open", "url": "putb://tab/list", "app": app}}}))
    };
    assert_eq!(
        open(json!("dev.example")),
        "open putb://tab/list --app dev.example"
    );
    assert_eq!(open(Value::Null), "open putb://tab/list");
}

#[test]
fn a_wait_step_is_described_as_the_command_that_waits() {
    let wait = |c: Value| Replay::describe(&json!({"method": "wait", "params": {"condition": c}}));
    assert_eq!(
        wait(json!({"appears": {"text": "Name", "role": null}})),
        "wait \"Name\""
    );
    assert_eq!(
        wait(json!({"gone": {"text": "Loading", "role": null}})),
        "wait gone:\"Loading\""
    );
    assert_eq!(
        wait(json!({"appears": {"id": "com.example:id/ok"}})),
        "wait com.example:id/ok"
    );
    assert_eq!(wait(json!({"settled": true})), "wait settled");
}

fn tap(autonomous: bool) -> Verb {
    Verb::Tap(TapVerb {
        target: "Pay".into(),
        role: None,
        count: None,
        long: None,
        select: None,
        autonomous,
    })
}

#[test]
fn back_and_home_are_presses() {
    assert_eq!(
        parse_step_line("back").unwrap(),
        json!({"kind": "press", "key": "back"})
    );
    assert_eq!(
        parse_step_line("home").unwrap(),
        json!({"kind": "press", "key": "home"})
    );
    let help = command().render_help().to_string();
    assert!(!help.contains("\n  back"), "{help}");
}

#[test]
fn an_unlabeled_screenshot_takes_within_and_not_marks_and_replies_in_one_block() {
    let Some(Verb::Screenshot(ScreenshotVerb {
        unlabeled, within, ..
    })) = Cli::try_parse_from([
        "phonedriver",
        "screenshot",
        "--unlabeled",
        "--within",
        "@e3",
    ])
    .unwrap()
    .command
    else {
        panic!("a screenshot");
    };
    assert!(unlabeled && within.as_deref() == Some("@e3"));
    assert!(Cli::try_parse_from(["phonedriver", "screenshot", "--unlabeled", "--marks"]).is_err());
    let shot = ScreenshotResult {
        path: String::new(),
        width: 196,
        height: 72,
        scale: 1.0,
        data_b64: None,
        marks: None,
        status_bar: None,
        system_strip: None,
        transient: Vec::new(),
        origin: None,
        unlabeled: None,
        unexplained: None,
    };
    let refs = [14, 15, 19].map(phonedriver_core::element::Ref);
    assert_eq!(
        unlabeled_reply(&refs, &shot, "/tmp/01J.png"),
        "ok 3 unlabeled controls · 196x72 px · /tmp/01J.png\ne14 e15 e19"
    );
    assert_eq!(
        unlabeled_reply(&refs[..1], &shot, "/tmp/01J.png"),
        "ok 1 unlabeled control · 196x72 px · /tmp/01J.png\ne14"
    );
    assert_eq!(
        unlabeled_reply(&[], &shot, ""),
        "ok no unlabeled controls on this screen"
    );
}

#[test]
fn a_screenshot_takes_its_file_as_a_plain_argument_or_after_the_flag() {
    for words in [
        ["phonedriver", "screenshot", "shot.png"].as_slice(),
        ["phonedriver", "screenshot", "-o", "shot.png"].as_slice(),
    ] {
        let Some(Verb::Screenshot(ScreenshotVerb { output, file, .. })) =
            Cli::try_parse_from(words).unwrap().command
        else {
            panic!("{words:?} is a screenshot");
        };
        assert_eq!(
            output.or(file),
            Some(PathBuf::from("shot.png")),
            "{words:?}"
        );
    }
    assert!(
        Cli::try_parse_from(["phonedriver", "screenshot", "a.png", "-o", "b.png"]).is_err(),
        "two files for one picture"
    );
}

#[test]
fn every_command_takes_the_global_numbers_without_a_panic() {
    use clap::FromArgMatches;
    fn paths(cmd: &clap::Command, at: &[String], all: &mut Vec<Vec<String>>) {
        for sub in cmd.get_subcommands() {
            let path = [at, &[sub.get_name().to_string()]].concat();
            paths(sub, &path, all);
            all.push(path);
        }
    }
    // A command's required arguments are not given: clap still hands over the options it did read.
    fn lenient(cmd: clap::Command) -> clap::Command {
        cmd.ignore_errors(true).mut_subcommands(lenient)
    }
    let mut all = Vec::new();
    paths(&command(), &[], &mut all);
    assert!(all.len() > 60, "{}", all.len());
    for path in all {
        for flag in ["--timeout", "--expect-change"] {
            let mut args = vec!["phonedriver".to_string()];
            args.extend(path.clone());
            args.extend([flag.to_string(), "1".to_string()]);
            let matches = lenient(command())
                .try_get_matches_from(&args)
                .unwrap_or_else(|e| panic!("{args:?}: {e}"));
            let _ = Cli::from_arg_matches(&matches);
        }
    }
}

#[test]
fn the_mcp_server_takes_the_device_flag() {
    use clap::FromArgMatches;
    let cli = |args: &[&str]| {
        Cli::from_arg_matches(&command().try_get_matches_from(args).unwrap()).unwrap()
    };
    let pinned = cli(&["phonedriver", "--device", "android:emulator-5554", "mcp"]);
    assert_eq!(pinned.device.as_deref(), Some("android:emulator-5554"));
    let after = cli(&["phonedriver", "mcp", "--device", "android:emulator-5556"]);
    assert_eq!(after.device.as_deref(), Some("android:emulator-5556"));
}

#[test]
fn expect_is_repeatable_on_the_commands_that_act_and_the_verb_sets_orders() {
    use clap::FromArgMatches;
    let cli = |args: &[&str]| {
        Cli::from_arg_matches(&command().try_get_matches_from(args).unwrap()).unwrap()
    };
    let launch = cli(&[
        "phonedriver",
        "launch",
        "Chrome",
        "--expect",
        "dismiss:\"No thanks\"",
        "--expect",
        "alerts:deny",
    ]);
    assert_eq!(launch.expect, ["dismiss:\"No thanks\"", "alerts:deny"]);
    let set = cli(&["phonedriver", "expect", "alerts:allow", "dismiss:Later"]);
    assert!(matches!(
        set.command,
        Some(Verb::Expect(ExpectVerb { orders, clear: false })) if orders == ["alerts:allow", "dismiss:Later"]
    ));
    let clear = cli(&["phonedriver", "expect", "--clear"]);
    assert!(matches!(
        clear.command,
        Some(Verb::Expect(ExpectVerb { clear: true, .. }))
    ));
    assert!(
        command()
            .try_get_matches_from(["phonedriver", "snapshot", "--expect", "x"])
            .is_ok()
    );
}

#[test]
fn the_orders_in_force_read_as_one_per_line() {
    let orders = json!({"orders": ["dismiss:\"No thanks\"", "alerts:deny"]});
    assert_eq!(
        show_orders(&orders, false, false),
        "dismiss:\"No thanks\"\nalerts:deny"
    );
    assert_eq!(
        show_orders(&orders, false, true),
        "ok standing orders set (2)\ndismiss:\"No thanks\"\nalerts:deny"
    );
    assert_eq!(
        show_orders(&json!({"orders": []}), false, false),
        "no standing orders"
    );
    assert_eq!(
        show_orders(&json!({"orders": []}), true, false),
        "ok standing orders cleared"
    );
}

#[test]
fn the_guard_is_off_only_by_the_flag_or_the_environment() {
    assert_eq!(guard_override(&tap(false), None, None), None);
    assert_eq!(guard_override(&tap(false), None, Some("on")), None);
    assert_eq!(guard_override(&tap(false), None, Some("")), None);
    assert_eq!(
        guard_override(&tap(true), None, None),
        Some(Approval::Autonomous)
    );
    assert_eq!(
        guard_override(&tap(false), None, Some("off")),
        Some(Approval::Autonomous)
    );
    assert_eq!(
        guard_override(&tap(false), None, Some("OFF")),
        Some(Approval::Autonomous)
    );
    assert_eq!(
        guard_override(&tap(false), Some(Approval::Once), None),
        Some(Approval::Once)
    );
}

#[test]
fn the_guard_off_forces_every_shell_and_setting_call() {
    assert!(!forced(false, None));
    assert!(!forced(false, Some("on")));
    assert!(forced(true, None));
    assert!(forced(false, Some("off")));
    assert!(forced(false, Some("OFF")));
}

#[test]
fn the_ask_list_takes_the_opt_in_categories_and_refuses_the_rest() {
    use phonedriver_core::error::Category::{Delete, Install, Send};
    assert_eq!(parse_ask(None), Ok(vec![]));
    assert_eq!(parse_ask(Some("")), Ok(vec![]));
    assert_eq!(parse_ask(Some("send")), Ok(vec![Send]));
    assert_eq!(
        parse_ask(Some(" Send, delete ,INSTALL,send,")),
        Ok(vec![Send, Delete, Install])
    );
    for bad in ["sned", "all", "payment", "send;delete"] {
        let e = parse_ask(Some(bad)).unwrap_err();
        assert!(
            e.contains("PHONEDRIVER_ASK") && e.contains("send, delete, install"),
            "{e}"
        );
    }
}

#[test]
fn a_global_a_nested_command_does_nothing_with_is_refused_by_name() {
    for (args, said) in [
        (
            &["phonedriver", "farm", "up", "--json"][..],
            "`farm` does nothing with `--json`: leave it out",
        ),
        (
            &["phonedriver", "wifi", "on", "--display", "hidden"],
            "`wifi` does nothing with `--display`: leave it out",
        ),
    ] {
        let m = command().try_get_matches_from(args).unwrap();
        let refused = refuse_unused(&m).unwrap_err().to_string();
        assert!(refused.contains(said), "{args:?}: {refused}");
    }
}

#[test]
fn bug_keeps_at_least_one_step() {
    let refused = command()
        .try_get_matches_from(["phonedriver", "bug", "--last", "0"])
        .unwrap_err()
        .to_string();
    assert!(refused.contains("0 is not in 1.."), "{refused}");
    let m = command()
        .try_get_matches_from(["phonedriver", "bug", "--last", "3"])
        .unwrap();
    let cli = <Cli as clap::FromArgMatches>::from_arg_matches(&m).unwrap();
    assert!(matches!(
        cli.command,
        Some(Verb::Bug(BugVerb { last: Some(3), .. }))
    ));
}

#[test]
fn a_southern_latitude_is_a_place_and_not_an_option() {
    let m = command()
        .try_get_matches_from(["phonedriver", "sensor", "location", "-33.86,151.20"])
        .unwrap();
    let cli = <Cli as clap::FromArgMatches>::from_arg_matches(&m).unwrap();
    let Some(Verb::Sensor(SensorVerb {
        command: SensorCommand::Location { args, .. },
    })) = cli.command
    else {
        panic!("not a sensor location");
    };
    assert_eq!(args, ["-33.86,151.20"]);
}
