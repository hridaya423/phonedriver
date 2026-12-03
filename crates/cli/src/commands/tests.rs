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

fn burn(depth: u32) -> u32 {
    let block = std::hint::black_box([depth as u8; 64 * 1024]);
    if depth == 0 {
        return 0;
    }
    u32::from(block[1]) + burn(depth - 1)
}

#[test]
fn the_daemon_s_workers_have_room_for_a_set_that_opens_a_picker() {
    let rt = super::daemon_runtime().unwrap();
    let sum = rt.block_on(async { tokio::spawn(async { burn(96) }).await.unwrap() });
    assert_eq!(sum, 96 * 97 / 2);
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

fn unchanged(summary: &str) -> Value {
    json!({"ok": true, "summary": summary, "settled": true, "settle_ms": 300, "changed": false,
           "observation": {"header": {"device": {"id": "fake:1", "model": "Fake", "os": "FakeOS 1",
           "screen": {"w": 360.0, "h": 800.0}, "orientation": "portrait"}, "app": null, "keyboard": null,
           "alerts": [], "secure_hidden": false, "settle": null},
           "text": "", "kind": "diff", "changed": false, "settled": true, "settle_ms": 300, "loading": false}})
}

#[test]
fn only_a_tap_that_changed_nothing_is_told_it_may_have_missed() {
    let said = |summary: &str| show_action(&unchanged(summary), false).unwrap();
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
    Verb::Tap {
        target: "Pay".into(),
        role: None,
        count: None,
        long: None,
        select: None,
        autonomous,
    }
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
    let Some(Verb::Screenshot {
        unlabeled, within, ..
    }) = Cli::try_parse_from([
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
        let Some(Verb::Screenshot { output, file, .. }) =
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
        Some(Verb::Expect { orders, clear: false }) if orders == ["alerts:allow", "dismiss:Later"]
    ));
    let clear = cli(&["phonedriver", "expect", "--clear"]);
    assert!(matches!(
        clear.command,
        Some(Verb::Expect { clear: true, .. })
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

fn action(changed: bool, kind: &str, text: &str) -> Value {
    json!({
        "ok": true, "summary": "tapped @e1", "settled": true, "settle_ms": 400, "changed": changed,
        "observation": {
            "header": {}, "text": text, "kind": kind, "changed": changed, "settled": true,
            "settle_ms": 400, "loading": false
        }
    })
}

#[test]
fn an_action_that_drew_a_screen_with_no_element_list_does_not_say_no_element_changed() {
    let mut home = action(true, "diff", "");
    home["observation"]["empty"] = json!(true);
    assert_eq!(
        show_action(&home, false).unwrap(),
        format!("ok tapped @e1 · the screen changed\n{EMPTY_SCREEN}")
    );
}

#[test]
fn a_tap_that_redraws_without_changing_any_element_says_so() {
    let shown = show_action(&action(true, "diff", ""), false).unwrap();
    assert_eq!(shown, "ok tapped @e1 · no element changed");
    let shown = show_action(&action(true, "diff", "~ @e1 x → y"), false).unwrap();
    assert!(!shown.contains("no element changed"), "{shown}");
    let mut typed = action(true, "diff", "");
    typed["summary"] = json!("typed into @e4");
    typed["verified"] = json!(true);
    assert_eq!(
        show_action(&typed, false).unwrap(),
        "ok typed into @e4 · verified"
    );
}

#[test]
fn an_unchanged_tap_with_a_reason_says_it_on_the_summary_line_and_drops_the_screenshot_hint() {
    let said = |changed: bool, summary: &str, why: Value| {
        let mut a = action(changed, "diff", "");
        a["summary"] = json!(summary);
        a["nochange"] = why;
        show_action(&a, false).unwrap()
    };
    let cases = [
        (
            false,
            r#"tapped @e3 "Save""#,
            json!({"reason": "disabled", "ref": "e3"}),
            r#"ok tapped @e3 "Save" · no change: it is disabled"#,
        ),
        (
            false,
            "tapped at 180,230",
            json!({"reason": "disabled", "ref": "e3"}),
            "ok tapped at 180,230 · no change: @e3 there is disabled",
        ),
        (
            false,
            r#"tapped @e4 "Continue""#,
            json!({"reason": "covered", "by": "e31", "label": "Cookie notice"}),
            r#"ok tapped @e4 "Continue" · no change: covered by @e31 "Cookie notice", which took the tap"#,
        ),
        (
            true,
            "tapped @e14",
            json!({"reason": "drew", "ref": "e14", "area_pt2": 3100.4}),
            "ok tapped @e14 · no text change, pixels changed in @e14 (3,100 pt²)\nhint: `phonedriver screenshot --unexplained` crops what the snapshot has no text for, `phonedriver screenshot --within @e14` that element",
        ),
        (
            true,
            r#"tapped @e2 "Dead""#,
            json!({"reason": "pressed"}),
            r#"ok tapped @e2 "Dead" · no change: the app drew the press and nothing after it"#,
        ),
        (
            false,
            r#"tapped @e2 "Dead""#,
            json!({"reason": "not_responding", "said": "Testbed isn't responding"}),
            r#"ok tapped @e2 "Dead" · no change: the system says "Testbed isn't responding""#,
        ),
    ];
    for (changed, summary, why, want) in cases {
        assert_eq!(said(changed, summary, why), want);
    }
}

#[test]
fn a_reply_whose_screen_is_still_loading_says_so_in_its_first_line() {
    let mut loading = action(true, "diff", "+ @e51 progress \"in progress\"");
    loading["observation"]["loading"] = json!(true);
    let shown = show_action(&loading, false).unwrap();
    assert!(
        shown.starts_with("ok tapped @e1 · still loading\n"),
        "{shown}"
    );
    let shown = show_action(&action(true, "diff", "~ @e1 x → y"), false).unwrap();
    assert!(!shown.contains("loading"), "{shown}");
}

#[test]
fn a_step_line_splits_like_a_shell_line_and_parses_as_the_verb_it_names() {
    assert_eq!(
        split_words(r#"type "hello world" --into 'Name field' a\ b"#).unwrap(),
        ["type", "hello world", "--into", "Name field", "a b"]
    );
    assert_eq!(split_words(r#"tap """#).unwrap(), ["tap", ""]);
    assert!(split_words("tap 'x").is_err());
    let step = parse_step_line(r#"type "hello world" --into @e3 --submit"#).unwrap();
    assert_eq!(step["kind"], "type");
    assert_eq!(step["text"], "hello world");
    assert_eq!(step["into"], json!({"ref": "e3"}));
    assert_eq!(step["submit"], true);
    assert_eq!(
        parse_step_line("wait gone:Loading").unwrap(),
        json!({"kind": "wait", "condition": {"gone": {"text": "Loading"}}})
    );
    assert!(
        parse_step_line("type --secret")
            .unwrap_err()
            .contains("secret")
    );
    assert!(parse_step_line("devices").unwrap_err().contains("batch"));
    assert_eq!(
        parse_step_line("wait gone:Loading --timeout 800").unwrap()["timeout_ms"],
        800
    );
    for (line, flag) in [
        ("press home --device android:emulator-9999", "`--device`"),
        ("tap One --timeout 800", "`--timeout`"),
        ("tap One --no-settle", "`--no-settle`"),
    ] {
        let why = parse_step_line(line).unwrap_err();
        assert!(why.contains(flag) && why.contains("on the batch"), "{why}");
    }
    assert!(parse_step_line("").is_err());
    assert!(parse_step_line("tap").is_err());
}

#[test]
fn a_shell_command_that_leaves_the_screen_alone_gets_no_missed_tap_hint() {
    let mut action = action(false, "diff", "");
    action["settle_ms"] = json!(250);
    action["summary"] = json!("ran");
    let shell = json!({"exit": 0, "output": "dark", "omitted": 0, "ms": 81, "timed_out": false, "action": action});
    let shown = show_shell(&shell, false).unwrap();
    assert!(shown.contains("screen: no change after 250ms"), "{shown}");
    assert!(!shown.contains("tap"), "{shown}");
}

#[test]
fn a_stopped_teaching_says_what_the_other_shell_counts_beyond_the_touches() {
    assert_eq!(
        stopped_words(0),
        "ok stopped the teaching · 0 steps taught; the shell that began it saves them, and counts the app's launch and the landing check as steps too"
    );
    assert!(stopped_words(1).contains("1 step taught"));
}

#[test]
fn a_reply_names_what_kept_moving_by_itself_by_ref_and_by_region() {
    let mut v = action(true, "diff", "~ @e1 x → y");
    v["animating"] =
        json!([{"ref": "e12", "region": {"x": 0.0, "y": 400.0, "w": 360.0, "h": 240.0}}]);
    let shown = show_action(&v, false).unwrap();
    assert_eq!(
        shown.lines().next().unwrap(),
        "ok tapped @e1 · animating: @e12"
    );
    v["animating"] = json!([
        {"ref": "e12", "region": {"x": 0.0, "y": 400.0, "w": 360.0, "h": 240.0}},
        {"region": {"x": 8.4, "y": 40.0, "w": 100.0, "h": 60.0}}
    ]);
    let shown = show_action(&v, false).unwrap();
    assert_eq!(
        shown.lines().next().unwrap(),
        "ok tapped @e1 · animating: @e12, the 100x60 region at 8,40"
    );
    assert!(
        !show_action(&action(true, "diff", "~ @e1 x → y"), false)
            .unwrap()
            .contains("animating")
    );
}

#[test]
fn a_tap_that_changed_nothing_beside_what_moves_says_a_change_inside_it_is_not_watched() {
    let mut v = action(false, "diff", "");
    v["animating"] =
        json!([{"ref": "e12", "region": {"x": 0.0, "y": 400.0, "w": 360.0, "h": 240.0}}]);
    let shown = show_action(&v, false).unwrap();
    assert!(
        shown.starts_with("ok tapped @e1 · no change after 400ms · animating: @e12"),
        "{shown}"
    );
    assert!(
        shown.contains("a change inside it is not watched"),
        "{shown}"
    );
}

#[test]
fn a_screen_that_kept_animating_while_the_video_was_behind_says_both() {
    let mut v = action(true, "diff", "~ @e1 x → y");
    v["settled"] = json!(false);
    v["settle_ms"] = json!(5020);
    v["nochange"] = json!({"reason": "behind", "ms": 1500});
    let shown = show_action(&v, false).unwrap();
    let head = shown.lines().next().unwrap();
    assert!(
        head.contains("still animating after 5020ms, read as it is now"),
        "{head}"
    );
    assert!(
        head.contains("the video was at least 1,500 ms behind the phone"),
        "{head}"
    );
}

#[test]
fn a_screen_that_kept_animating_says_its_lines_were_read_after_the_wait() {
    let mut v = action(true, "full", "@e1 button \"Stay signed out\"");
    v["settled"] = json!(false);
    v["settle_ms"] = json!(9150);
    let shown = show_action(&v, false).unwrap();
    let head = shown.lines().next().unwrap();
    assert!(
        head.ends_with("still animating after 9150ms, read as it is now"),
        "{head}"
    );
}

#[test]
fn wait_takes_vpn_state_and_a_log_line_beside_a_text_and_a_target_that_is_gone() {
    assert_eq!(wait_condition("vpn:up", None), json!({"vpn": "up"}));
    assert_eq!(wait_condition("vpn:down", None), json!({"vpn": "down"}));
    assert_eq!(
        wait_condition("log:code=|ready", Some("Example")),
        json!({"log": {"pattern": "code=|ready", "app": "Example"}})
    );
    assert_eq!(
        wait_condition("log:x", None),
        json!({"log": {"pattern": "x", "app": null}})
    );
    assert_eq!(
        wait_condition("gone:Loading", None),
        json!({"gone": {"text": "Loading"}})
    );
    assert_eq!(
        parse_step_line("wait log:ready --app Example").unwrap(),
        json!({"kind": "wait", "condition": {"log": {"pattern": "ready", "app": "Example"}}})
    );
    assert_eq!(
        parse_step_line("wait vpn:up").unwrap(),
        json!({"kind": "wait", "condition": {"vpn": "up"}})
    );
}

#[test]
fn a_saved_vpn_or_log_wait_reads_as_one_in_a_replay() {
    let d = |c: Value| Replay::describe(&json!({"method": "wait", "params": {"condition": c}}));
    assert_eq!(d(json!({"vpn": "up"})), "wait vpn:up");
    assert_eq!(
        d(json!({"log": {"pattern": "ready", "app": null}})),
        "wait log:ready"
    );
    assert_eq!(
        d(json!({"notification": {"pattern": "code", "app": null}})),
        "wait notification:code"
    );
    assert_eq!(
        parse_step_line("wait notification:code --app Bank").unwrap(),
        json!({"kind": "wait", "condition": {"notification": {"pattern": "code", "app": "Bank"}}})
    );
    assert_eq!(
        Replay::describe(
            &json!({"method": "act", "params": {"action": {"kind": "scroll", "direction": "down", "collect": 60}}})
        ),
        "scroll down --collect 60"
    );
    assert_eq!(
        parse_step_line("scroll down --collect").unwrap(),
        json!({"kind": "scroll", "direction": "down", "collect": 100})
    );
}

#[test]
fn a_saved_apps_step_reads_as_the_command_that_made_it() {
    let d = |p: Value| Replay::describe(&json!({"method": "app", "params": p}));
    assert_eq!(
        d(json!({"action": "install", "path": "app/build/app-debug.apk"})),
        "apps install app/build/app-debug.apk"
    );
    assert_eq!(
        d(json!({"action": "grant", "app": "Maps", "permissions": ["location", "camera"]})),
        "apps grant Maps location camera"
    );
    assert_eq!(
        d(json!({"action": "clear", "app": "Shop", "permissions": []})),
        "apps clear Shop"
    );
}

#[test]
fn the_network_view_prints_a_line_for_each_network_then_what_was_not_given() {
    let shown = show_network(&json!({
        "networks": [
            {"id": 101, "transports": ["wifi"], "default": true, "interface": "wlan0", "dns": ["10.0.2.3"], "uids": [], "underlying": []},
            {"id": 102, "transports": ["wifi", "vpn"], "default": false, "interface": "tun0", "dns": ["10.77.0.1"],
             "owner": "dev.example.vpn", "uids": ["0-99999"], "underlying": [101]}],
        "always_on_vpn": "dev.example.vpn",
        "lockdown": true,
        "missing": ["private DNS"]
    }));
    assert_eq!(
        shown,
        "101 wifi (default) on wlan0 · dns 10.0.2.3\n102 wifi+vpn of dev.example.vpn on tun0 for uids 0-99999 over 101 · dns 10.77.0.1\nalways-on vpn dev.example.vpn\nlockdown on\nnot given: private DNS"
    );
    let none = show_network(&json!({"networks": [], "missing": []}));
    assert_eq!(
        none,
        "no network is up\nprivate dns ?\nalways-on vpn none\nlockdown off"
    );
}

#[test]
fn a_turn_that_changed_nothing_says_the_app_may_not_turn_and_says_nothing_about_taps() {
    for key in ["landscape", "portrait"] {
        let mut v = action(false, "diff", "");
        v["summary"] = json!(format!("pressed {key}"));
        let shown = show_action(&v, false).unwrap();
        let hint = shown.lines().find(|l| l.starts_with("hint: ")).unwrap();
        assert_eq!(
            hint,
            "hint: the screen did not turn: it was already that way, or the app in front supports one orientation only (an iPhone's home screen, most launchers)"
        );
    }
}

#[test]
fn a_keyboard_that_was_already_hidden_does_not_say_nothing_changed() {
    let mut v = action(false, "diff", "");
    v["summary"] = json!("keyboard already hidden");
    let shown = show_action(&v, false).unwrap();
    assert!(!shown.contains("hint:"), "{shown}");
}

#[test]
fn a_lock_that_changed_nothing_says_the_screen_is_off_and_the_next_action_wakes_it() {
    let mut v = action(false, "diff", "");
    v["summary"] = json!("pressed lock");
    let shown = show_action(&v, false).unwrap();
    let hint = shown.lines().find(|l| l.starts_with("hint: ")).unwrap();
    assert_eq!(
        hint,
        "hint: a locked screen shows nothing to read: the next action wakes it, and `phonedriver screenshot` shows the picture"
    );
}

#[test]
fn a_no_change_hint_does_not_send_the_reader_to_wait_for_a_screen_that_has_settled() {
    let mut v = action(false, "diff", "");
    v["settle_ms"] = json!(502);
    let shown = show_action(&v, false).unwrap();
    assert!(shown.contains("no change after 502ms"), "{shown}");
    let hint = shown.lines().find(|l| l.starts_with("hint: ")).unwrap();
    assert!(!hint.contains("wait settled"), "{hint}");
    assert!(hint.contains("`phonedriver screenshot`"), "{hint}");
}

#[test]
fn the_third_action_that_changed_nothing_is_told_to_stop_repeating_it() {
    let mut v = action(false, "diff", "");
    v["settle_ms"] = json!(502);
    v["unchanged_repeats"] = json!(3);
    let shown = show_action(&v, false).unwrap();
    let hints: Vec<&str> = shown.lines().filter(|l| l.starts_with("hint: ")).collect();
    assert_eq!(
        hints,
        [
            "hint: this changed nothing 3 times in a row, so do not repeat it: `phonedriver screenshot` shows the screen, or act on another target; a person can run `phonedriver bug --html`"
        ],
        "{shown}"
    );
}

#[test]
fn a_tree_change_nothing_drew_is_listed_under_words_that_do_not_credit_the_tap() {
    let mut v = action(true, "diff", "+ @e51 group \"Toolbar\"");
    v["summary"] = json!("tapped @e6 \"B3\"");
    v["settle_ms"] = json!(501);
    v["changed"] = json!(false);
    v["nochange"] = json!({"reason": "undrawn"});
    let shown = show_action(&v, false).unwrap();
    assert_eq!(
        shown,
        "ok tapped @e6 \"B3\" · nothing was drawn after the tap; the changes below drew nothing\n+ @e51 group \"Toolbar\"",
    );
}

#[test]
fn a_change_on_a_screen_already_moving_says_so() {
    let mut v = action(true, "full", "@e1 button \"Apps\"");
    v["summary"] = json!("tapped @e6 \"B3\"");
    v["settle_ms"] = json!(900);
    v["moving"] = json!(true);
    let shown = show_action(&v, false).unwrap();
    assert_eq!(
        shown.lines().next().unwrap(),
        "ok tapped @e6 \"B3\" · new screen · the screen was already changing when the tap began",
        "{shown}"
    );
}

#[test]
fn a_tap_on_a_simulator_that_drew_nothing_says_the_change_came_before_it_and_the_third_names_doctor()
 {
    let mut v = action(true, "full", "@e1 button \"Apps\"");
    v["summary"] = json!("tapped @e6 \"B3\"");
    v["settle_ms"] = json!(501);
    v["changed"] = json!(false);
    v["nochange"] = json!({"reason": "before"});
    v["untouched"] = json!({"taps": 3, "device": "sim:ABCD"});
    let shown = show_action(&v, false).unwrap();
    assert_eq!(
        shown.lines().next().unwrap(),
        "ok tapped @e6 \"B3\" · nothing changed after the tap; the screen had changed before it",
        "{shown}"
    );
    let hints: Vec<&str> = shown.lines().filter(|l| l.starts_with("hint: ")).collect();
    assert_eq!(
        hints,
        [
            "hint: none of the last 3 taps changed anything, so the Simulator may not be delivering touches: run `phonedriver doctor --device sim:ABCD` to check"
        ],
        "{shown}"
    );
    assert!(!shown.contains("new screen"), "{shown}");
}

#[test]
fn a_replayed_step_after_which_the_app_stopped_says_so() {
    let crashed =
        json!({"crashed": {"app": "com.example", "what": "java.lang.IllegalStateException: boom"}});
    assert_eq!(
        crash_note(&crashed),
        " · crashed: java.lang.IllegalStateException: boom"
    );
    assert_eq!(crash_note(&json!({"changed": true})), "");
}

#[test]
fn an_app_android_declared_unanswering_is_told_apart_from_a_crash() {
    let mut v = action(false, "diff", "");
    v["crashed"] = json!({"app": "com.example", "what": "Input dispatching timed out", "not_responding": true});
    let shown = show_action(&v, false).unwrap();
    assert!(
        shown.contains("\nnot responding: com.example stopped answering during this action: Input dispatching timed out\nhint: `snapshot` shows what is in front now; if Android put its \"isn't responding\" dialog up, its buttons close the app or wait for it"),
        "{shown}"
    );
    assert!(!shown.contains("crashed"), "{shown}");
    v["crashed"]["earlier"] = json!(true);
    let shown = show_action(&v, false).unwrap();
    assert!(
        shown.contains("stopped answering before this action, and no reply has said so: "),
        "{shown}"
    );
    assert_eq!(
        crash_note(&v),
        " · not responding: Input dispatching timed out"
    );
}

#[test]
fn an_action_that_crashed_the_app_prints_the_crash_and_how_to_read_the_log() {
    let mut v = action(true, "full", "@e1 button \"Apps\"");
    v["crashed"] = json!({"app": "com.example", "what": "java.lang.IllegalStateException: boom at com.example.Main.onClick(Main.kt:12)"});
    let shown = show_action(&v, false).unwrap();
    assert!(
        shown.contains("\ncrashed: com.example stopped during this action: java.lang.IllegalStateException: boom at com.example.Main.onClick(Main.kt:12)\nhint: `phonedriver logs com.example` prints its last log lines"),
        "{shown}"
    );
}

#[test]
fn a_crash_on_a_simulator_is_not_told_to_read_logs_it_cannot() {
    let mut v = action(true, "full", "@e1 button \"Apps\"");
    v["observation"]["header"]["device"] =
        unchanged("tapped")["observation"]["header"]["device"].clone();
    v["observation"]["header"]["device"]["id"] = json!("sim:UDID");
    v["crashed"] = json!({"app": "com.example", "what": "exited on SIGTRAP (from the Simulator's log; macOS's report with the function is not written yet)"});
    let shown = show_action(&v, false).unwrap();
    assert!(!shown.contains("phonedriver logs"), "{shown}");
    assert!(
        shown.ends_with("not written yet)\nhint: `phonedriver bug --text` names the function once macOS has written the report"),
        "{shown}"
    );
    v["crashed"] = json!({"app": "com.example", "what": "the app's process ended during this step; macOS had written no crash report yet"});
    let shown = show_action(&v, false).unwrap();
    assert!(
        shown.ends_with("names the function once macOS has written the report"),
        "{shown}"
    );
    v["crashed"] = json!({"app": "com.example", "what": "EXC_BREAKPOINT (SIGTRAP) in Form.send()"});
    let shown = show_action(&v, false).unwrap();
    assert!(shown.ends_with("in Form.send()"), "{shown}");
}

#[test]
fn a_failed_request_is_printed_under_the_summary_in_place_of_the_missed_tap_hint() {
    let mut v = action(false, "diff", "");
    v["net"] = json!(["POST /api/checkout 422 in 310 ms"]);
    assert_eq!(
        show_action(&v, false).unwrap(),
        "ok tapped @e1 · no change after 400ms\nnet POST /api/checkout 422 in 310 ms"
    );
}

#[test]
fn a_notable_perf_sample_prints_its_line_and_a_quiet_one_prints_nothing() {
    let mut v = action(true, "diff", "");
    v["perf"] = json!({"notable": true, "line": "29 frames, 29 janky, 26 slow ui, worst 150 ms"});
    assert!(
        show_action(&v, false)
            .unwrap()
            .contains("\nperf 29 frames, 29 janky, 26 slow ui, worst 150 ms")
    );
    v["perf"] = json!({"notable": false, "line": "12 frames, 0 janky, worst 17 ms"});
    assert!(!show_action(&v, false).unwrap().contains("perf "));
}

#[test]
fn perf_prints_the_notable_actions_of_the_session_and_says_when_none_was_measured() {
    let none = show_perf(&json!({"measured": 0, "unmeasured": 2, "notable": []}));
    assert!(
        none.starts_with("perf no action measured yet (2 could not be read)"),
        "{none}"
    );
    let sum = show_perf(&json!({
        "measured": 14, "unmeasured": 0, "worst_ms": 150, "worst_step": 7,
        "mem_first_mb": 108, "mem_last_mb": 131,
        "notable": [{"step": 7, "did": "tapped \"Jank\"", "line": "29 frames, 26 slow ui"}]
    }));
    assert_eq!(
        sum,
        "perf 14 actions measured, 1 notable\n  step 7 tapped \"Jank\": 29 frames, 26 slow ui\nmemory 108 to 131 MB over the session, worst frame 150 ms (step 7)"
    );
    let one = show_perf(&json!({"measured": 1, "unmeasured": 0, "notable": []}));
    assert_eq!(one, "perf 1 action measured, 0 notable");
}

#[test]
fn perf_and_drain_say_what_a_device_does_not_read() {
    let sum = show_perf(&json!({
        "measured": 2, "unmeasured": 0, "notable": [],
        "frames_unread": "this device keeps no frame times per app"
    }));
    assert_eq!(
        sum,
        "perf 2 actions measured, 0 notable\nframe times: this device keeps no frame times per app"
    );
    assert_eq!(
        show_drain(&json!({"app": "a.b", "begun": true, "pid": 41, "wake_locks": null})),
        "drain a.b baseline kept (process 41)"
    );
    assert_eq!(
        show_drain(&json!({"app": "a.b", "begun": true, "pid": null, "wake_locks": null})),
        "drain a.b baseline kept (not running now)"
    );
    assert_eq!(
        show_drain(&json!({"app": "a.b", "begun": true, "uid": 10234, "wake_locks": 1})),
        "drain a.b baseline kept (uid 10234, 1 wake locks held now)"
    );
}

#[test]
fn storage_prints_the_baseline_then_the_changes_and_says_when_a_database_was_not_read() {
    let begun = show_storage(
        &json!({"app": "a.b", "begun": true, "preferences": 3, "files": 2, "tables": 1, "unread_databases": []}),
    );
    assert_eq!(
        begun,
        "storage a.b baseline kept: 3 preference entries, 2 files, 1 tables"
    );
    let none =
        show_storage(&json!({"app": "a.b", "changes": [], "unread_databases": ["databases/x.db"]}));
    assert_eq!(
        none,
        "storage a.b no change since the baseline\nno sqlite3 on this device, so its tables are not read: databases/x.db (file sizes only)"
    );
    let two = show_storage(
        &json!({"app": "a.b", "changes": ["pref s k: 1 -> 2", "file f: removed"], "unread_databases": []}),
    );
    assert_eq!(
        two,
        "storage a.b 2 changes since the baseline\npref s k: 1 -> 2\nfile f: removed"
    );
}

#[test]
fn routes_lists_the_links_and_entries_and_the_fuzzer_names_each_crash() {
    let listed = show_routes(&json!({
        "app": "a.b",
        "links": [{"address": "a.b://tab/*", "activity": ".Main"}],
        "entries": [{"kind": "activity", "name": "a.b/.Main", "answers": ["android.intent.action.MAIN"]}]
    }));
    assert_eq!(
        listed,
        "routes a.b: 1 link, 1 entry point\nlink a.b://tab/*  .Main\nentry activity a.b/.Main answers android.intent.action.MAIN"
    );
    let fuzzed = show_routes(&json!({
        "app": "a.b", "links": 3, "inputs": 54, "seconds": 71, "cut": false,
        "crashes": ["crash a.b://product/abc: java.lang.NumberFormatException (+5 more inputs, same exception)"]
    }));
    assert_eq!(
        fuzzed,
        "routes a.b fuzzed 3 links with 54 inputs in 71 s: 1 crash\ncrash a.b://product/abc: java.lang.NumberFormatException (+5 more inputs, same exception)"
    );
    let clean = show_routes(
        &json!({"app": "a.b", "links": 2, "inputs": 36, "seconds": 50, "cut": false, "crashes": []}),
    );
    assert!(clean.ends_with("no crash"), "{clean}");
}

#[test]
fn record_prints_where_it_writes_then_the_finished_file() {
    assert_eq!(
        show_record(&json!({"path": "/t/a.mp4"})),
        "recording the screen to /t/a.mp4; `phonedriver record stop` ends it"
    );
    assert_eq!(
        show_record(&json!({
            "path": "/t/a.mp4", "ms": 12340, "frames": 345, "width": 1080, "height": 2424,
            "bytes": 2_140_000, "steps": 4, "steps_path": "/t/a.mp4.steps.jsonl",
            "early": "the screen changed size or turned"
        })),
        "/t/a.mp4\n12.3 s, 1080x2424, 345 frames, 2.1 MB\nsteps: 4 with their times in /t/a.mp4.steps.jsonl\nended early: the screen changed size or turned"
    );
    assert_eq!(
        show_record(&json!({
            "path": "/t/a.mp4", "ms": 900, "frames": 3, "width": 360, "height": 800,
            "bytes": 41_200, "steps": 0
        })),
        "/t/a.mp4\n0.9 s, 360x800, 3 frames, 42 kB"
    );
}

#[test]
fn logs_with_nothing_to_show_says_so() {
    let shown = show_logs(
        &json!({"app": "com.example", "output": "", "omitted": 0, "crash": null}),
        60,
    );
    assert_eq!(shown, "no log lines from com.example in the last 60 s");
    let shown = show_logs(
        &json!({"app": "com.example", "output": "a\nb", "omitted": 3, "crash": null}),
        60,
    );
    assert_eq!(
        shown,
        "… 3 earlier lines (narrow them with grep, or set head to 0 for all)\na\nb"
    );
}

#[test]
fn devices_with_nothing_connected_says_so_and_what_to_do() {
    let shown = device_table(&json!([]), None);
    assert!(shown.starts_with("no devices"), "{shown}");
    let off = json!({"off": [
        {"id": "sim:C", "model": "iPhone 16", "os": "iOS 26.5"},
        {"id": "sim:A", "model": "iPad", "os": "iOS 18.6"}]});
    assert_eq!(
        no_devices(&off),
        "no devices\ncan be started: iPhone 16 (iOS 26.5), iPad (iOS 18.6)\nhint: Start one with `phonedriver boot <name>`."
    );
    assert_eq!(no_devices(&json!({"off": []})), shown);
    assert_eq!(
        show_boot(&off),
        "ID     MODEL      OS\nsim:C  iPhone 16  iOS 26.5\nsim:A  iPad       iOS 18.6"
    );
    assert_eq!(
        show_boot(&json!({"off": []})),
        "nothing to start\nhint: `boot` starts iOS simulators and Android virtual devices that are off. Create one in Xcode or Android Studio."
    );
    assert_eq!(
        show_boot(&json!({"id": "sim:C", "model": "iPhone 16", "os": "iOS 26.5"})),
        "booted sim:C · iPhone 16 · iOS 26.5"
    );
    assert_eq!(
        show_boot(&json!({"id": "sim:C", "model": "iPhone 16", "os": "iOS 26.5", "already": true})),
        "already on: sim:C · iPhone 16 · iOS 26.5"
    );
    assert!(shown.contains("hint: Connect a device"), "{shown}");
    assert!(shown.contains("phonedriver doctor"), "{shown}");
}

#[test]
fn devices_names_the_default_device_when_one_is_set() {
    let table = "ID\nandroid:a".to_string();
    let listed = ["android:a"];
    assert!(
        with_default_device(table.clone(), Some("android:a"), &listed)
            .unwrap()
            .ends_with("default device: android:a (used when `device` is omitted)")
    );
    assert!(
        with_default_device(table.clone(), Some("a"), &listed)
            .unwrap()
            .ends_with("default device: a (used when `device` is omitted)")
    );
    assert_eq!(
        with_default_device(table.clone(), None, &listed).unwrap(),
        table
    );
}

#[test]
fn devices_asked_by_the_name_of_another_connection_of_a_phone_finds_it() {
    let devices = json!([
        {"id": "android:emulator-5558", "also": ["127.0.0.1:5559"]},
        {"id": "android:R5CT", "over": "192.168.1.20:5555"},
    ]);
    let listed = listed_names(&devices);
    let listed: Vec<&str> = listed.iter().map(String::as_str).collect();
    let asked = |id| with_default_device("table".into(), Some(id), &listed);
    for id in [
        "emulator-5558",
        "127.0.0.1:5559",
        "android:127.0.0.1:5559",
        "192.168.1.20:5555",
    ] {
        assert!(asked(id).is_ok(), "{id}: {:?}", asked(id));
    }
    assert!(asked("127.0.0.1:5561").is_err());
}

#[test]
fn devices_asked_for_one_that_is_not_connected_says_so_and_lists_no_other() {
    let table = "ID\nsim:S  iPhone".to_string();
    let refused = with_default_device(table, Some("ios:00008110-ABC"), &["sim:S"]).unwrap_err();
    assert_eq!(refused.exit_code(), 4);
    assert!(
        refused
            .hint()
            .is_some_and(|h| h.contains("phonedriver devices"))
    );
    let said = refused.message();
    assert!(
        said.starts_with("device ios:00008110-ABC is not connected"),
        "{said}"
    );
    assert!(
        !said.contains("sim:S") && !said.contains("iPhone"),
        "{said}"
    );
}

#[test]
fn fork_replies_say_what_was_made_what_exists_and_what_was_removed() {
    let made = json!({"of": "sim:S", "of_model": "iPhone 17", "ms": 6140, "forks": [
        {"id": "sim:A", "model": "iPhone 17 (fork 1)", "os": "iOS 26.5"},
        {"id": "sim:B", "model": "iPhone 17 (fork 2)", "os": "iOS 26.5"}]});
    assert_eq!(
        show_fork("fork", &made),
        "ok forked iPhone 17 into 2 · 6.1 s\nsim:A  iPhone 17 (fork 1)  booted\nsim:B  iPhone 17 (fork 2)  booted"
    );
    let listed = json!({"forks": [
        {"id": "sim:A", "model": "iPhone 17 (fork 1)", "of": "sim:S", "state": "booted", "leased_by": "agent1"},
        {"id": "sim:B", "model": "iPhone 17 (fork 2)", "of": "sim:S", "state": "off", "leased_by": null}]});
    assert_eq!(
        show_fork("fork_list", &listed),
        "sim:A  iPhone 17 (fork 1)  of sim:S  booted  held by agent1\nsim:B  iPhone 17 (fork 2)  of sim:S  off"
    );
    assert_eq!(show_fork("fork_list", &json!({"forks": []})), "no forks");
    assert_eq!(
        show_fork("fork_rm", &json!({"removed": ["sim:A"]})),
        "ok removed sim:A"
    );
    assert_eq!(
        show_fork("fork_rm", &json!({"removed": ["sim:A", "sim:B"]})),
        "ok removed 2 forks\nsim:A\nsim:B"
    );
}

#[test]
fn a_set_line_is_one_step_with_a_field_for_each_pair_split_at_its_first_equals() {
    let step = parse_step_line(r#"set "Name=Ada Lovelace" "Query=a=b" @e5=on"#).unwrap();
    assert_eq!(
        step,
        json!({"kind": "set", "fields": [
            {"field": {"text": "Name"}, "value": "Ada Lovelace"},
            {"field": {"text": "Query"}, "value": "a=b"},
            {"field": {"ref": "e5"}, "value": "on"},
        ]})
    );
    assert!(
        parse_step_line("set Name")
            .unwrap_err()
            .contains("not `field=value`")
    );
    assert!(
        parse_step_line("set 10,20=on")
            .unwrap_err()
            .contains("point")
    );
    assert!(
        parse_step_line("set --secret Password")
            .unwrap_err()
            .contains("on its own")
    );
}

#[test]
fn a_batch_that_ends_on_a_step_that_does_not_act_says_nothing_of_settling() {
    let read = |kind: &str, settle_ms: u32| {
        json!({"ok": true, "settled": false, "settle_ms": settle_ms, "changed": false,
            "observation": {"header": {}, "text": "", "kind": kind, "changed": false,
                "settled": false, "settle_ms": settle_ms, "loading": false},
            "steps": [{"summary": "asserted text \"Cart\""}]})
    };
    let head = |reply: Value| {
        let shown = show_batch(&reply, false, 1, &Earlier::default()).unwrap();
        shown.lines().next().unwrap_or_default().to_string()
    };
    assert_eq!(head(read("diff", 0)), "ok 1 step");
    assert_eq!(head(read("full", 0)), "ok 1 step · new screen");
    assert_eq!(
        head(read("diff", 3000)),
        "ok 1 step · not settled after 3000ms"
    );
}

#[test]
fn a_set_whose_only_changes_are_its_fields_does_not_say_no_element_changed() {
    let done = json!({"ok": true, "settled": true, "settle_ms": 400, "changed": true,
        "observation": {"header": {}, "text": "", "kind": "diff", "changed": true,
            "settled": true, "settle_ms": 400, "loading": false},
        "steps": [{"summary": "set 2 fields · 1 already", "fields": [
            {"field": "\"Name\"", "shows": "Ada", "already": true},
            {"field": "\"Volume\"", "shows": "70%"}]}]});
    assert_eq!(
        show_batch(&done, false, 1, &Earlier::default()).unwrap(),
        "ok set 2 fields · 1 already\n= \"Name\" Ada\n✓ \"Volume\" 70%"
    );
    let unchanged = json!({"ok": true, "settled": true, "settle_ms": 400, "changed": true,
        "observation": {"header": {}, "text": "", "kind": "diff", "changed": true,
            "settled": true, "settle_ms": 400, "loading": false},
        "steps": [{"summary": "set 1 field · 1 already", "fields": [
            {"field": "\"Name\"", "shows": "Ada", "already": true}]}]});
    assert!(
        show_batch(&unchanged, false, 1, &Earlier::default())
            .unwrap()
            .starts_with("ok set 1 field · 1 already · no element changed"),
    );
}

#[test]
fn a_set_prints_a_receipt_a_line_and_a_stopped_one_says_where_and_what_was_not_tried() {
    let done = json!({"ok": true, "settled": true, "settle_ms": 300, "changed": true,
        "observation": {"header": {}, "text": "~ @e9 button \"Save\" enabled", "kind": "diff", "changed": true,
            "settled": true, "settle_ms": 300, "loading": false},
        "steps": [{"summary": "set 2 fields · 1 already", "fields": [
            {"field": "\"Name\"", "shows": "Ada"},
            {"field": "\"Dark theme\"", "shows": "on", "already": true}]}]});
    let text = show_batch(&done, false, 1, &Earlier::default()).unwrap();
    assert_eq!(
        text,
        "ok set 2 fields · 1 already\n✓ \"Name\" Ada\n= \"Dark theme\" on\n~ @e9 button \"Save\" enabled"
    );
    let in_a_batch = show_batch(&done, false, 2, &Earlier::default()).unwrap();
    assert!(
        in_a_batch
            .contains("\n1. set 2 fields · 1 already\n   ✓ \"Name\" Ada\n   = \"Dark theme\" on"),
        "{in_a_batch}"
    );
    let stopped = json!({"ok": false, "settled": true, "settle_ms": 0, "changed": true,
        "observation": {"header": {}, "text": "", "kind": "diff", "changed": true, "settled": true,
            "settle_ms": 0, "loading": false},
        "steps": [],
        "failed": {"step": 1,
            "error": {"code": -32007, "message": "no element matches \"Date\"", "data": {"hint": "Use one of these instead: @e4"}},
            "set": {"done": [{"field": "\"Name\"", "shows": "Ada"}], "field": "\"Date\"",
                "not_tried": ["\"Volume\"", "\"Plan\""]}}});
    let Err(Failure::Rpc(e)) = show_batch(&stopped, false, 1, &Earlier::default()) else {
        panic!("a stopped set is a failure")
    };
    assert_eq!(e.code, -32007);
    assert_eq!(
        e.message,
        "set stopped at field 2 of 4, \"Date\": no element matches \"Date\"\n✓ \"Name\" Ada\nnot tried: \"Volume\", \"Plan\""
    );
    assert_eq!(e.data["step"], 1);
}

#[test]
fn a_batch_prints_each_steps_crash_under_it_and_does_not_repeat_a_steps_not_responding() {
    let done = json!({"ok": true, "settled": true, "settle_ms": 300, "changed": true,
        "observation": {"header": {}, "text": "", "kind": "full", "changed": true,
            "settled": true, "settle_ms": 300, "loading": false},
        "steps": [
            {"summary": "tapped @e1 \"Send\"", "crashed": {"app": "com.example", "what": "boom"}},
            {"summary": "tapped @e2 \"Go\" · not responding: waited", "crashed":
                {"app": "com.example", "what": "waited", "not_responding": true}},
            {"summary": "pressed back"}]});
    assert_eq!(
        show_batch(&done, false, 3, &Earlier::default()).unwrap(),
        "ok 3 steps · new screen\n1. tapped @e1 \"Send\"\n   crashed: com.example stopped during this action: boom\n   hint: `phonedriver logs com.example` prints its last log lines\n2. tapped @e2 \"Go\" · not responding: waited\n3. pressed back"
    );
    let failed = Failure::Rpc(crate::daemon::rpc::RpcError::new(
        -32007,
        "no element matches \"Send\"",
        json!({"fault": {"app": "com.example", "what": "boom", "earlier": true}}),
    ));
    assert_eq!(
        failed.fault().unwrap(),
        "crashed: com.example stopped before this action, and no reply has said so: boom\nhint: `phonedriver logs com.example` prints its last log lines"
    );
}
