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
