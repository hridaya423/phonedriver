use super::*;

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
fn a_tap_that_drew_but_changed_no_listed_element_names_both_readings_alone_and_in_a_batch() {
    let redrawn = "something drew but no listed element changed: the app showed the same state again (an error already shown) or ignored the tap; tap a button once more to tell: a change then means it ignored the first";
    let tap = show_action(&action(true, "diff", ""), false).unwrap();
    assert_eq!(
        tap,
        format!("ok tapped @e1 · no element changed\nhint: {redrawn}")
    );
    let mut typed = action(true, "diff", "");
    typed["summary"] = json!("pressed back");
    assert_eq!(
        show_action(&typed, false).unwrap(),
        "ok pressed back · no element changed"
    );
    let batch = json!({"ok": true, "settled": true, "settle_ms": 400, "changed": true,
        "observation": {"header": {}, "text": "", "kind": "diff", "changed": true,
            "settled": true, "settle_ms": 400, "loading": false},
        "steps": [{"summary": "typed into @e43 · verified"}, {"summary": "tapped @e47 \"Create account\"", "redrawn": true}]});
    assert_eq!(
        show_batch(&batch, false, 2, &Earlier::default()).unwrap(),
        format!(
            "ok 2 steps · no element changed\n1. typed into @e43 · verified\n2. tapped @e47 \"Create account\"\n   hint: {redrawn}"
        )
    );
    let mut after_a_change = batch.clone();
    after_a_change["observation"]["text"] = json!("- @e9 text \"Enter an email\"");
    let shown = show_batch(&after_a_change, false, 2, &Earlier::default()).unwrap();
    assert!(!shown.contains("no element changed"), "{shown}");
    assert!(shown.contains(redrawn), "{shown}");
    let verified_only = json!({"ok": true, "settled": true, "settle_ms": 400, "changed": true,
        "observation": {"header": {}, "text": "", "kind": "diff", "changed": true,
            "settled": true, "settle_ms": 400, "loading": false},
        "steps": [{"summary": "typed into @e43", "verified": true}]});
    let shown = show_batch(&verified_only, false, 1, &Earlier::default()).unwrap();
    assert!(!shown.contains("no element changed"), "{shown}");
    let mut explained = batch.clone();
    explained["steps"][1]["nochange"] = json!({"reason": "pressed"});
    assert!(
        !show_batch(&explained, false, 2, &Earlier::default())
            .unwrap()
            .contains("hint:")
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
            false,
            r#"tapped @e1 "Hide Navigation Drawer""#,
            json!({"reason": "covered", "by": "e10", "label": "Google Photos", "panel": true}),
            "ok tapped @e1 \"Hide Navigation Drawer\" · no change: covered by a panel that holds @e10 \"Google Photos\", which took the tap\nhint: `phonedriver press back` usually closes it, or tap what it holds",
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
    assert_eq!(
        show_fork(
            "fork_rm",
            &json!({"removed": [], "forgotten": ["android:emulator-5556"]})
        ),
        "ok no fork was running to stop\nforgot android:emulator-5556: the emulator there now is not the fork phonedriver started, so it was left running"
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
