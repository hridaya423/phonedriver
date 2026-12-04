use assert_cmd::Command;

fn phonedriver(home: &tempfile::TempDir) -> Command {
    let mut c = Command::cargo_bin("phonedriver").unwrap();
    c.env("PHONEDRIVER_HOME", home.path())
        .env_remove("PHONEDRIVER_DEVICE")
        .env_remove("PHONEDRIVER_SOCKET");
    c
}

fn stderr_of(mut c: Command, code: i32) -> String {
    let out = c.assert().code(code);
    String::from_utf8(out.get_output().stderr.clone()).unwrap()
}

#[test]
fn a_bad_scroll_direction_is_refused_by_the_cli_with_the_choices() {
    let home = tempfile::tempdir().unwrap();
    let mut c = phonedriver(&home);
    c.args(["scroll", "sideways"]);
    let stderr = stderr_of(c, 2);
    assert!(stderr.contains("up, down, left, right"), "{stderr}");
    assert!(!stderr.contains("daemon"), "{stderr}");
    assert!(
        !home.path().join("run").exists(),
        "no daemon was started for a usage error"
    );
}

#[test]
fn the_secret_error_shows_how_to_pipe_it_and_not_the_top_level_usage() {
    let home = tempfile::tempdir().unwrap();
    let mut c = phonedriver(&home);
    c.args(["type", "--secret", "hunter2"]);
    let stderr = stderr_of(c, 2);
    assert!(
        stderr.contains("echo -n \"$PW\" | phonedriver type --secret --into @e3"),
        "{stderr}"
    );
    assert!(!stderr.contains("Usage: phonedriver [OPTIONS]"), "{stderr}");
    assert!(!stderr.contains("hunter2"), "{stderr}");
}

fn daemon_env(c: &mut Command, home: &tempfile::TempDir) {
    c.env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", test_socket(home.path(), "d.sock"))
        .env("ADB_SERVER_SOCKET", "tcp:127.0.0.1:1")
        .env("USBMUXD_SOCKET_ADDRESS", "127.0.0.1:1")
        .env_remove("PHONEDRIVER_DEVICE");
}

fn ready_pid(out: &std::path::Path) -> String {
    for _ in 0..6000 {
        if let Some(line) = std::fs::read_to_string(out)
            .unwrap_or_default()
            .lines()
            .find_map(|l| l.strip_prefix("ready "))
        {
            return line.to_string();
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the daemon never said ready: {out:?}");
}

#[cfg(unix)]
fn start_daemon(c: &Command, out: &std::path::Path) -> (String, impl FnOnce(&str)) {
    let started = std::process::Command::new("sh")
        .args(["-c", r#""$0" daemon < /dev/null > "$1" 2>&1 & echo $!"#])
        .arg(c.get_program())
        .arg(out)
        .envs(c.get_envs().filter_map(|(k, v)| v.map(|v| (k, v))))
        .output()
        .unwrap();
    assert!(started.status.success());
    let pid = ready_pid(out);
    (pid, |pid: &str| {
        let alive = std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(!alive, "stop returned while the daemon (pid {pid}) ran");
    })
}

#[cfg(windows)]
fn start_daemon(c: &Command, out: &std::path::Path) -> (String, impl FnOnce(&str)) {
    let mut child = std::process::Command::new(c.get_program())
        .arg("daemon")
        .envs(c.get_envs().filter_map(|(k, v)| v.map(|v| (k, v))))
        .stdin(std::process::Stdio::null())
        .stdout(std::fs::File::create(out).unwrap())
        .spawn()
        .unwrap();
    let pid = ready_pid(out);
    (pid, move |_: &str| {
        child.wait().unwrap();
    })
}

#[test]
fn daemon_stop_ends_a_running_daemon_and_succeeds_when_there_is_none() {
    let home = tempfile::tempdir().unwrap();
    let stop = |home: &tempfile::TempDir| {
        let mut c = Command::cargo_bin("phonedriver").unwrap();
        daemon_env(&mut c, home);
        c.args(["daemon", "stop"]);
        let out = c.assert().success();
        String::from_utf8(out.get_output().stdout.clone()).unwrap()
    };
    assert_eq!(stop(&home), "no daemon is running\n");

    let mut daemon = Command::cargo_bin("phonedriver").unwrap();
    daemon_env(&mut daemon, &home);
    let out = home.path().join("daemon.out");
    let (pid, has_exited) = start_daemon(&daemon, &out);
    assert_eq!(stop(&home), format!("stopped the daemon (pid {pid})\n"));
    has_exited(&pid);
    assert_eq!(stop(&home), "no daemon is running\n");
}

fn walk(cmd: &clap::Command, path: &str, problems: &mut Vec<String>) {
    for sub in cmd.get_subcommands() {
        let name = format!("{path} {}", sub.get_name());
        if sub.get_about().is_none() && sub.get_name() != "help" {
            problems.push(format!("{name} has no description"));
        }
        for arg in sub.get_arguments() {
            if !arg.is_hide_set() && arg.get_help().is_none() && arg.get_id() != "help" {
                problems.push(format!("{name} {} has no description", arg.get_id()));
            }
        }
        walk(sub, &name, problems);
    }
}

#[test]
fn every_visible_flag_and_argument_has_a_description() {
    let mut problems = Vec::new();
    let mut cmd = phonedriver::commands::command();
    cmd.build();
    walk(&cmd, "phonedriver", &mut problems);
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn a_command_s_help_lists_its_own_options_and_points_at_the_top_help_for_the_global_ones() {
    let home = tempfile::tempdir().unwrap();
    let help = |args: &[&str]| {
        let out = phonedriver(&home).args(args).assert().success();
        String::from_utf8(out.get_output().stdout.clone()).unwrap()
    };
    for args in [
        ["tap", "--help"],
        ["scroll", "--help"],
        ["snapshot", "--help"],
        ["wait", "--help"],
    ] {
        let text = help(&args);
        let (own, pointer) = text.rsplit_once("\n\n").unwrap();
        assert!(pointer.contains("`phonedriver --help`"), "{text}");
        for global in [
            "--device",
            "--session",
            "--json",
            "--no-settle",
            "--timeout",
            "--expect-change",
            "--share",
            "--display",
            "Global options:",
        ] {
            assert!(!own.contains(global), "{args:?} lists {global}:\n{text}");
        }
        assert!(text.lines().count() < 20, "{text}");
    }
    assert!(help(&["tap", "--help"]).contains("--role"));
    let top = help(&["--help"]);
    assert!(top.contains("Exit codes:"));
    for global in [
        "--device",
        "--session",
        "--json",
        "--timeout",
        "--expect-change",
    ] {
        assert!(top.contains(global), "{top}");
    }
}

fn help_of(home: &tempfile::TempDir, args: &[&str]) -> String {
    let out = phonedriver(home).args(args).assert().success();
    String::from_utf8(out.get_output().stdout.clone()).unwrap()
}

#[test]
fn set_help_keeps_its_values_and_points_at_the_global_options() {
    let home = tempfile::tempdir().unwrap();
    let text = help_of(&home, &["set", "--help"]);
    let values = text.find("a switch or a checkbox").expect(&text);
    let pointer = text.find("`phonedriver --help`").expect(&text);
    assert!(values < pointer, "{text}");
    assert!(
        text.contains("phonedriver set \"Name=Ada Lovelace\""),
        "{text}"
    );
}

#[test]
fn help_says_what_snapshot_source_assert_and_env_clock_do_not_do() {
    let home = tempfile::tempdir().unwrap();
    let one_line = |args: &[&str]| {
        help_of(&home, args)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let snapshot = one_line(&["snapshot", "--help"]);
    assert!(
        !snapshot.contains("started with `launch --source`")
            && snapshot.contains("Compose lines are not in this release"),
        "{snapshot}"
    );
    let assert_help = one_line(&["assert", "--help"]);
    assert!(
        assert_help.contains("`jank<=P`")
            && assert_help.contains("`clean`, `max-added=N` or `no-secrets`")
            && !assert_help.contains("refused"),
        "{assert_help}"
    );
    let env = one_line(&["env", "--help"]);
    assert!(
        env.contains(
            "`clock` is `12` or `24`, the hour format: it does not set or freeze the time"
        ),
        "{env}"
    );
}

#[test]
fn a_flag_a_command_does_nothing_with_is_refused_by_name() {
    let home = tempfile::tempdir().unwrap();
    for (args, flag) in [
        (["doctor", "--no-settle"].as_slice(), "--no-settle"),
        (&["--no-settle", "doctor"], "--no-settle"),
        (&["version", "--json"], "--json"),
        (&["skill", "--timeout", "5"], "--timeout"),
        (&["daemon", "--share", "stop"], "--share"),
        (&["devices", "--no-settle"], "--no-settle"),
        (&["screenshot", "--expect-change", "5"], "--expect-change"),
        (&["doctor", "--display", "hidden"], "--display"),
        (&["start", "--json"], "--json"),
    ] {
        let mut c = phonedriver(&home);
        c.args(args);
        let stderr = stderr_of(c, 2);
        assert!(
            stderr.contains(&format!("does nothing with `{flag}`")),
            "{args:?}: {stderr}"
        );
    }
}

#[test]
fn the_flags_that_say_where_a_command_goes_and_standing_orders_are_still_taken_everywhere() {
    let home = tempfile::tempdir().unwrap();
    for args in [
        ["--device", "x", "--session", "s", "version"].as_slice(),
        &["version", "--expect", "alerts:deny"],
        &["--net", "version"],
    ] {
        phonedriver(&home).args(args).assert().success();
    }
    let mut c = phonedriver(&home);
    c.env("PHONEDRIVER_DISPLAY", "hidden").arg("version");
    c.assert().success();
}

#[test]
fn the_ios_commands_take_the_device_their_errors_say_to_pass() {
    for args in [
        ["phonedriver", "wifi", "on", "--device", "ios:X"].as_slice(),
        &["phonedriver", "ios", "register", "--device", "ios:X"],
    ] {
        let parsed = phonedriver::commands::command().try_get_matches_from(args);
        assert!(parsed.is_ok(), "{args:?}: {parsed:?}");
    }
}

#[test]
fn within_is_one_name_and_in_still_works() {
    let home = tempfile::tempdir().unwrap();
    let help = phonedriver(&home)
        .args(["scroll", "--help"])
        .assert()
        .success();
    let text = String::from_utf8(help.get_output().stdout.clone()).unwrap();
    assert!(
        text.contains("--within") && !text.contains("--in "),
        "{text}"
    );
    let own = |args: &[&str]| {
        let mut c = phonedriver(&home);
        daemon_env(&mut c, &home);
        c.args(args).timeout(std::time::Duration::from_secs(60));
        c.output().unwrap()
    };
    let out = own(&["scroll", "down", "--in", "@e1", "--device", "nope"]);
    let stopped = own(&["daemon", "stop"]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    assert!(!out.status.success(), "{stderr}");
    assert_ne!(out.status.code(), Some(2), "{stderr}");
    assert!(!stderr.contains("unexpected argument"), "{stderr}");
}

pub(crate) fn test_socket(home: &std::path::Path, name: &str) -> std::path::PathBuf {
    if cfg!(windows) {
        let scope = home.file_name().unwrap().to_string_lossy();
        std::path::PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{scope}-{name}",
            std::process::id()
        ))
    } else {
        home.join("run").join(name)
    }
}
