#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use assert_cmd::Command;
use serde_json::Value;

const FAKE_CLAUDE: &str = r#"#!/bin/sh
if [ "$1" = plugin ]; then
  echo "$@" >> "$HOME/claude.plugin.log"
  if read -r listed < "$HOME/claude.plugins" 2>/dev/null || [ -n "$listed" ]; then echo "$listed"; else echo "[]"; fi
  exit 0
fi
echo "$@" >> "$HOME/claude.log"
if [ "$2" = remove ]; then
  /bin/rm -f "$HOME/claude.has"
  echo '{}' > "$HOME/.claude.json"
  exit 0
fi
if [ -e "$HOME/claude.has" ]; then
  echo "MCP server phonedriver already exists in user config"
  exit 1
fi
: > "$HOME/claude.has"
echo "Added stdio MCP server phonedriver"
"#;

const FAKE_CODEX: &str = r#"#!/bin/sh
echo "$@" >> "$HOME/codex.log"
if [ "$2" = remove ]; then
  /bin/rm -f "$HOME/codex.has"
  exit 0
fi
if [ "$2" = get ]; then
  if [ -e "$HOME/codex.has" ]; then
    if read -r entry < "$HOME/codex.json"; then echo "$entry"; fi
    exit 0
  fi
  echo "Error: No MCP server named 'phonedriver' found." >&2
  exit 1
fi
: > "$HOME/codex.has"
"#;

struct Machine(tempfile::TempDir);

impl Machine {
    fn new() -> Machine {
        let m = Machine(tempfile::tempdir().unwrap());
        fs::create_dir(m.path("bin")).unwrap();
        m
    }

    fn path(&self, rel: &str) -> std::path::PathBuf {
        self.0.path().join(rel)
    }

    fn program(&self, name: &str, script: &str) {
        let p = self.path("bin").join(name);
        fs::write(&p, script).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn with_every_agent(self) -> Machine {
        self.program("claude", FAKE_CLAUDE);
        self.program("codex", FAKE_CODEX);
        fs::create_dir(self.path(".cursor")).unwrap();
        fs::create_dir(self.path(".gemini")).unwrap();
        fs::write(
            self.path(".gemini/settings.json"),
            r#"{"theme": "dark", "mcpServers": {"other": {"command": "x", "args": []}}}"#,
        )
        .unwrap();
        self
    }

    fn init(&self, args: &[&str]) -> Command {
        let mut c = Command::cargo_bin("phonedriver").unwrap();
        c.arg("init").args(args).env_clear();
        for (k, v) in crate::scratch::env(self.0.path()) {
            c.env(k, v);
        }
        c.env("PATH", self.path("bin"))
            .env("PHONEDRIVER_HOME", self.path("pd"))
            .env("ADB_SERVER_SOCKET", "tcp:127.0.0.1:1");
        c
    }

    fn out(&self, args: &[&str]) -> String {
        let out = self
            .init(args)
            .env("PHONEDRIVER_NPX", "1")
            .assert()
            .success();
        String::from_utf8(out.get_output().stdout.clone()).unwrap()
    }
}

/// `init` ends with the doctor checks, which start a daemon in the machine's home; it would outlive the home.
impl Drop for Machine {
    fn drop(&mut self) {
        let _ = Command::cargo_bin("phonedriver")
            .unwrap()
            .args(["daemon", "stop"])
            .env_clear()
            .env("HOME", self.0.path())
            .env("PATH", self.path("bin"))
            .env("PHONEDRIVER_HOME", self.path("pd"))
            .output();
    }
}

fn json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn init_puts_the_server_into_every_agent_it_finds_and_says_where() {
    let m = Machine::new().with_every_agent();
    let out = m.out(&["--register-only"]);
    assert_eq!(
        fs::read_to_string(m.path("claude.log")).unwrap(),
        "mcp add --scope user phonedriver -- npx -y phonedriver mcp\n"
    );
    assert_eq!(
        fs::read_to_string(m.path("codex.log")).unwrap(),
        "mcp get phonedriver\nmcp add phonedriver -- npx -y phonedriver mcp\n"
    );
    let cursor = json(&m.path(".cursor/mcp.json"));
    assert_eq!(
        cursor["mcpServers"]["phonedriver"],
        serde_json::json!({"command": "npx", "args": ["-y", "phonedriver", "mcp"]})
    );
    let gemini = json(&m.path(".gemini/settings.json"));
    assert_eq!(gemini["theme"], "dark");
    assert_eq!(gemini["mcpServers"]["other"]["command"], "x");
    assert_eq!(gemini["mcpServers"]["phonedriver"]["command"], "npx");
    for line in [
        "Claude Code  added",
        "Codex        added",
        "Cursor       added to ",
        "Gemini CLI   added to ",
        "VS Code      not found",
    ] {
        assert!(out.contains(line), "no {line:?} in:\n{out}");
    }
    assert!(out.contains("Restart your agent"), "{out}");
}

#[test]
fn a_second_init_changes_nothing_and_says_each_agent_already_has_it() {
    let m = Machine::new().with_every_agent();
    m.out(&["--register-only"]);
    let cursor = fs::read(m.path(".cursor/mcp.json")).unwrap();
    let gemini = fs::read(m.path(".gemini/settings.json")).unwrap();
    let out = m.out(&["--register-only"]);
    assert_eq!(fs::read(m.path(".cursor/mcp.json")).unwrap(), cursor);
    assert_eq!(fs::read(m.path(".gemini/settings.json")).unwrap(), gemini);
    assert_eq!(out.matches("already there").count(), 4, "{out}");
    assert_eq!(
        fs::read_to_string(m.path("codex.log"))
            .unwrap()
            .lines()
            .count(),
        3,
        "codex was asked to add it twice"
    );
}

#[test]
fn a_config_file_that_is_not_plain_json_is_left_as_it_is_and_the_entry_is_printed() {
    let m = Machine::new();
    fs::create_dir(m.path(".cursor")).unwrap();
    let theirs = "{\n  // my servers\n  \"mcpServers\": {}\n}\n";
    fs::write(m.path(".cursor/mcp.json"), theirs).unwrap();
    let out = m.out(&["--register-only"]);
    assert_eq!(
        fs::read_to_string(m.path(".cursor/mcp.json")).unwrap(),
        theirs
    );
    assert!(out.contains("Cursor       not changed"), "{out}");
    assert!(out.contains(r#""command": "npx""#), "{out}");
}

#[test]
fn another_entry_named_phonedriver_is_not_replaced() {
    let m = Machine::new();
    fs::create_dir(m.path(".cursor")).unwrap();
    let theirs =
        r#"{"mcpServers": {"phonedriver": {"command": "/old/phonedriver", "args": ["mcp"]}}}"#;
    fs::write(m.path(".cursor/mcp.json"), theirs).unwrap();
    let out = m.out(&["--register-only"]);
    assert_eq!(
        fs::read_to_string(m.path(".cursor/mcp.json")).unwrap(),
        theirs
    );
    assert!(out.contains("/old/phonedriver"), "{out}");
}

#[test]
fn started_as_its_own_binary_it_registers_that_binary_by_its_path() {
    let m = Machine::new();
    fs::create_dir(m.path(".cursor")).unwrap();
    m.init(&["--register-only"]).assert().success();
    let entry = &json(&m.path(".cursor/mcp.json"))["mcpServers"]["phonedriver"];
    let command = entry["command"].as_str().unwrap();
    assert!(Path::new(command).is_absolute(), "{command}");
    assert!(command.ends_with("phonedriver"), "{command}");
    assert_eq!(entry["args"], serde_json::json!(["mcp"]));
}

#[test]
fn a_dry_run_writes_nothing_and_runs_nothing() {
    let m = Machine::new().with_every_agent();
    let out = m.out(&["--register-only", "--dry-run"]);
    assert!(!m.path(".cursor/mcp.json").exists());
    assert!(!m.path("claude.log").exists());
    assert!(out.contains("Claude Code  would run: claude mcp add --scope user phonedriver -- npx -y phonedriver mcp"), "{out}");
    assert!(out.contains("Cursor       would add to "), "{out}");
}

#[test]
fn with_no_agent_found_it_prints_the_entry_to_paste() {
    let m = Machine::new();
    let out = m.out(&["--register-only"]);
    assert!(out.contains("No agent found"), "{out}");
    assert!(
        out.contains(r#""args": ["-y", "phonedriver", "mcp"]"#),
        "{out}"
    );
}

#[test]
fn init_ends_with_the_doctor_checks() {
    let m = Machine::new().with_every_agent();
    let out = m.out(&[]);
    assert!(out.contains("adb server"), "{out}");
}

fn skill() -> String {
    fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../SKILL.md")).unwrap()
}

const CLAUDE_SKILL: &str = ".claude/skills/phonedriver/SKILL.md";
const SHARED_SKILL: &str = ".agents/skills/phonedriver/SKILL.md";
const COPILOT_SKILL: &str = ".copilot/skills/phonedriver/SKILL.md";

#[test]
fn init_with_skill_writes_the_skill_where_each_agent_found_reads_a_persons_own() {
    let m = Machine::new().with_every_agent();
    let out = m.out(&["--register-only", "--skill"]);
    assert_eq!(fs::read_to_string(m.path(CLAUDE_SKILL)).unwrap(), skill());
    assert_eq!(fs::read_to_string(m.path(SHARED_SKILL)).unwrap(), skill());
    assert!(!m.path(".copilot").exists(), "VS Code was not found");
    let line = |agent: &str| {
        out.lines()
            .find(|l| l.starts_with(agent))
            .unwrap_or_else(|| panic!("no line for {agent} in:\n{out}"))
            .to_string()
    };
    assert!(line("Claude Code").contains("added"), "{out}");
    assert!(
        line("Claude Code").ends_with(&format!(
            "· skill written to {}",
            m.path(CLAUDE_SKILL).display()
        )),
        "{out}"
    );
    assert!(
        line("Codex").ends_with(&format!(
            "· skill written to {}",
            m.path(SHARED_SKILL).display()
        )),
        "{out}"
    );
    for agent in ["Cursor", "Gemini CLI"] {
        assert!(
            line(agent).ends_with(&format!(
                "· skill already at {}",
                m.path(SHARED_SKILL).display()
            )),
            "Codex, Cursor and Gemini CLI read one folder: {out}"
        );
    }
    assert_eq!(line("VS Code"), "VS Code      not found");
}

#[test]
fn vs_code_gets_the_skill_in_the_folder_copilot_reads() {
    let m = Machine::new();
    crate::scratch::with_vs_code(m.0.path());
    let out = m.out(&["--register-only", "--skill"]);
    assert_eq!(
        fs::read_to_string(m.path(COPILOT_SKILL)).unwrap(),
        skill(),
        "{out}"
    );
    assert!(!m.path(".claude").exists() && !m.path(".agents").exists());
}

#[test]
fn init_without_skill_writes_no_skill() {
    let m = Machine::new().with_every_agent();
    let out = m.out(&["--register-only"]);
    assert!(!m.path(".claude").exists() && !m.path(".agents").exists());
    assert!(!out.contains("skill"), "{out}");
}

#[test]
fn a_skill_file_that_differs_is_left_as_it_is_and_the_line_says_so() {
    let m = Machine::new().with_every_agent();
    fs::create_dir_all(m.path(CLAUDE_SKILL).parent().unwrap()).unwrap();
    fs::write(m.path(CLAUDE_SKILL), "mine\n").unwrap();
    let out = m.out(&["--register-only", "--skill"]);
    assert_eq!(fs::read_to_string(m.path(CLAUDE_SKILL)).unwrap(), "mine\n");
    assert!(
        out.contains(&format!(
            "· skill not changed: {} is not this version's; delete it and run `init --skill` again to replace it",
            m.path(CLAUDE_SKILL).display()
        )),
        "{out}"
    );
    assert_eq!(fs::read_to_string(m.path(SHARED_SKILL)).unwrap(), skill());
}

#[test]
fn a_dry_run_with_skill_writes_nothing_and_a_second_run_finds_the_skill_there() {
    let m = Machine::new().with_every_agent();
    let out = m.out(&["--register-only", "--skill", "--dry-run"]);
    assert!(!m.path(".claude").exists() && !m.path(".agents").exists());
    assert!(
        out.contains(&format!(
            "· would write the skill to {}",
            m.path(CLAUDE_SKILL).display()
        )),
        "{out}"
    );
    m.out(&["--register-only", "--skill"]);
    let out = m.out(&["--register-only", "--skill"]);
    assert_eq!(out.matches("· skill already at ").count(), 4, "{out}");
}

#[test]
fn a_skill_that_cannot_be_written_fails_the_run_and_says_why() {
    let m = Machine::new();
    m.program("claude", FAKE_CLAUDE);
    fs::write(m.path(".claude"), "a file where the folder would be").unwrap();
    let out = m
        .init(&["--register-only", "--skill"])
        .env("PHONEDRIVER_NPX", "1")
        .assert()
        .failure();
    let out = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    assert!(out.contains("· skill failed: cannot write "), "{out}");
}

#[test]
fn start_gives_the_agents_the_server_in_this_home_and_ends_on_what_to_connect() {
    let m = Machine::new().with_every_agent();
    let run = |args: &[&str]| {
        let mut c = Command::cargo_bin("phonedriver").unwrap();
        c.args(args).env_clear();
        for (k, v) in crate::scratch::env(m.0.path()) {
            c.env(k, v);
        }
        c.env("PATH", m.path("bin"))
            .env("PHONEDRIVER_HOME", m.path("pd"))
            .env("PHONEDRIVER_NPX", "1")
            .env("ADB_SERVER_SOCKET", "tcp:127.0.0.1:1");
        c.output().unwrap()
    };
    let out = run(&["start"]);
    run(&["daemon", "stop"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(4), "{text}");
    assert_eq!(
        fs::read_to_string(m.path("claude.log")).unwrap(),
        "mcp add --scope user phonedriver -- npx -y phonedriver mcp\n"
    );
    assert_eq!(
        json(&m.path(".cursor/mcp.json"))["mcpServers"]["phonedriver"]["command"],
        "npx"
    );
    for line in [
        "  ✗ adb server cannot reach ADB_SERVER_SOCKET=tcp:127.0.0.1:1",
        "  ✗ no phone connected, and none to start",
        "  ✓ Claude Code knows phonedriver; restart it (added, for every project)",
        "  ✓ Cursor knows phonedriver; restart it (added to ~/.cursor/mcp.json)",
    ] {
        assert!(text.contains(line), "no {line:?} in:\n{text}");
    }
    assert!(text.lines().all(|l| l.chars().count() <= 80), "{text}");
}

const PHONEDRIVER_PLUGIN: &str = r#"[{"id": "other@builtin", "enabled": true}, {"id": "phonedriver@phonedriver", "version": "0.2.0", "scope": "user", "enabled": true}]"#;

fn cursor_plugin(m: &Machine) {
    let plugin = m.path(".cursor/plugins/local/phonedriver/.cursor-plugin");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(plugin.join("plugin.json"), r#"{"name": "phonedriver"}"#).unwrap();
}

#[test]
fn claude_code_with_the_plugin_is_not_given_the_server_beside_it() {
    let m = Machine::new().with_every_agent();
    fs::write(m.path("claude.plugins"), PHONEDRIVER_PLUGIN).unwrap();
    let out = m.out(&["--register-only"]);
    assert!(
        !m.path("claude.log").exists(),
        "claude was asked to add the server:\n{out}"
    );
    assert!(
        out.contains("Claude Code  has the plugin, which carries the server; not added"),
        "{out}"
    );
    assert!(
        out.contains(
            "To have both: claude mcp add --scope user phonedriver -- npx -y phonedriver mcp"
        ),
        "{out}"
    );
}

#[test]
fn claude_code_with_the_plugin_switched_off_is_given_the_server() {
    let m = Machine::new().with_every_agent();
    fs::write(
        m.path("claude.plugins"),
        PHONEDRIVER_PLUGIN.replace(r#""scope": "user", "enabled": true"#, r#""enabled": false"#),
    )
    .unwrap();
    let out = m.out(&["--register-only"]);
    assert!(out.contains("Claude Code  added"), "{out}");
    assert!(m.path("claude.log").exists());
}

#[test]
fn a_claude_that_cannot_list_plugins_is_given_the_server_as_before() {
    let m = Machine::new().with_every_agent();
    fs::write(m.path("claude.plugins"), "error: unknown command 'plugin'").unwrap();
    let out = m.out(&["--register-only"]);
    assert!(out.contains("Claude Code  added"), "{out}");
}

#[test]
fn cursor_with_the_plugin_is_not_given_the_server_beside_it() {
    let m = Machine::new().with_every_agent();
    cursor_plugin(&m);
    let out = m.out(&["--register-only"]);
    assert!(!m.path(".cursor/mcp.json").exists());
    assert!(
        out.contains("Cursor       has the plugin, which carries the server; not added"),
        "{out}"
    );
    assert!(out.contains("under `mcpServers` in "), "{out}");
}

#[test]
fn a_dry_run_says_the_plugin_has_it_too() {
    let m = Machine::new().with_every_agent();
    fs::write(m.path("claude.plugins"), PHONEDRIVER_PLUGIN).unwrap();
    cursor_plugin(&m);
    let out = m.out(&["--register-only", "--dry-run"]);
    assert_eq!(out.matches("has the plugin").count(), 2, "{out}");
}

#[test]
fn codex_that_has_the_plugin_answers_for_the_server_and_is_not_asked_to_add_it() {
    let m = Machine::new().with_every_agent();
    fs::write(m.path("codex.has"), "").unwrap();
    let out = m.out(&["--register-only"]);
    assert_eq!(
        fs::read_to_string(m.path("codex.log")).unwrap(),
        "mcp get phonedriver\n"
    );
    assert!(out.contains("Codex        already there"), "{out}");
}

#[test]
fn start_says_which_agents_have_the_plugin_and_adds_nothing_to_them() {
    let m = Machine::new().with_every_agent();
    fs::write(m.path("claude.plugins"), PHONEDRIVER_PLUGIN).unwrap();
    cursor_plugin(&m);
    let mut c = Command::cargo_bin("phonedriver").unwrap();
    c.arg("start").env_clear();
    for (k, v) in crate::scratch::env(m.0.path()) {
        c.env(k, v);
    }
    let out = c
        .env("PATH", m.path("bin"))
        .env("PHONEDRIVER_HOME", m.path("pd"))
        .env("PHONEDRIVER_NPX", "1")
        .env("ADB_SERVER_SOCKET", "tcp:127.0.0.1:1")
        .output()
        .unwrap();
    let _ = Command::cargo_bin("phonedriver")
        .unwrap()
        .args(["daemon", "stop"])
        .env_clear()
        .env("HOME", m.0.path())
        .env("PHONEDRIVER_HOME", m.path("pd"))
        .output();
    let text = String::from_utf8(out.stdout).unwrap();
    for line in [
        "  ✓ Claude Code has the phonedriver plugin, so the server was not added",
        "  ✓ Cursor has the phonedriver plugin, so the server was not added",
    ] {
        assert!(text.contains(line), "no {line:?} in:\n{text}");
    }
    assert!(!m.path("claude.log").exists());
    assert!(!m.path(".cursor/mcp.json").exists());
    assert!(text.lines().all(|l| l.chars().count() <= 80), "{text}");
}

fn claude_server_entry(m: &Machine) {
    fs::write(
        m.path(".claude.json"),
        r#"{"mcpServers": {"phonedriver": {"type": "stdio", "command": "npx", "args": ["-y", "phonedriver", "mcp"]}}}"#,
    )
    .unwrap();
}

#[test]
fn claude_code_with_the_plugin_and_the_server_is_warned_and_told_what_removes_the_duplicate() {
    let m = Machine::new().with_every_agent();
    fs::write(m.path("claude.plugins"), PHONEDRIVER_PLUGIN).unwrap();
    claude_server_entry(&m);
    let out = m.out(&["--register-only"]);
    assert!(
        out.contains("Claude Code  has the plugin and the server, so the tools are listed twice. To keep one: claude mcp remove --scope user phonedriver"),
        "{out}"
    );
    assert!(!out.contains("not added"), "{out}");
    assert!(!m.path("claude.log").exists());
}

#[test]
fn cursor_with_the_plugin_and_the_server_is_warned_and_its_file_is_left_alone() {
    let m = Machine::new().with_every_agent();
    cursor_plugin(&m);
    let theirs = r#"{"mcpServers": {"phonedriver": {"command": "npx", "args": ["-y", "phonedriver", "mcp"]}}}"#;
    fs::write(m.path(".cursor/mcp.json"), theirs).unwrap();
    let out = m.out(&["--register-only"]);
    assert_eq!(
        fs::read_to_string(m.path(".cursor/mcp.json")).unwrap(),
        theirs
    );
    assert!(
        out.contains("Cursor       has the plugin and the server, so the tools are listed twice. To keep one: delete the `phonedriver` entry under `mcpServers` in "),
        "{out}"
    );
}

#[test]
fn start_warns_when_an_agent_has_both_and_says_how_to_keep_one() {
    let m = Machine::new().with_every_agent();
    fs::write(m.path("claude.plugins"), PHONEDRIVER_PLUGIN).unwrap();
    claude_server_entry(&m);
    let mut c = Command::cargo_bin("phonedriver").unwrap();
    c.arg("start").env_clear();
    for (k, v) in crate::scratch::env(m.0.path()) {
        c.env(k, v);
    }
    let out = c
        .env("PATH", m.path("bin"))
        .env("PHONEDRIVER_HOME", m.path("pd"))
        .env("PHONEDRIVER_NPX", "1")
        .env("ADB_SERVER_SOCKET", "tcp:127.0.0.1:1")
        .output()
        .unwrap();
    let _ = Command::cargo_bin("phonedriver")
        .unwrap()
        .args(["daemon", "stop"])
        .env_clear()
        .env("HOME", m.0.path())
        .env("PHONEDRIVER_HOME", m.path("pd"))
        .output();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains(
            "! Claude Code has the plugin and the server, so the tools are listed twice;"
        ),
        "{text}"
    );
    assert!(
        text.contains("claude mcp remove --scope user phonedriver"),
        "{text}"
    );
}

#[test]
fn a_plugin_of_one_project_does_not_stop_the_server_for_every_project_and_the_line_says_so() {
    let m = Machine::new().with_every_agent();
    fs::write(
        m.path("claude.plugins"),
        PHONEDRIVER_PLUGIN.replace(r#""scope": "user""#, r#""scope": "project""#),
    )
    .unwrap();
    let out = m.out(&["--register-only"]);
    assert!(m.path("claude.log").exists(), "{out}");
    assert!(
        out.contains("Claude Code  added, for every project; the plugin in this project (scope project) lists the tools twice here"),
        "{out}"
    );
}

#[test]
fn a_local_plugin_beside_a_server_that_is_there_says_both_and_how_to_keep_one() {
    let m = Machine::new().with_every_agent();
    fs::write(m.path("claude.has"), "").unwrap();
    fs::write(
        m.path("claude.plugins"),
        PHONEDRIVER_PLUGIN.replace(r#""scope": "user""#, r#""scope": "local""#),
    )
    .unwrap();
    let out = m.out(&["--register-only"]);
    assert!(
        out.contains("the plugin in this project (scope local) lists the tools twice here; to have one, disable the plugin here or run claude mcp remove --scope user phonedriver"),
        "{out}"
    );
}

#[test]
fn init_skill_writes_no_second_copy_of_the_skill_beside_the_plugin() {
    let m = Machine::new().with_every_agent();
    fs::write(m.path("claude.plugins"), PHONEDRIVER_PLUGIN).unwrap();
    cursor_plugin(&m);
    let out = m.out(&["--register-only", "--skill"]);
    assert!(
        !m.path(".claude/skills/phonedriver/SKILL.md").exists(),
        "{out}"
    );
    assert_eq!(
        out.matches("skill not written: the plugin carries it")
            .count(),
        2,
        "{out}"
    );
}

const OURS: &str = r#"{"command": "npx", "args": ["-y", "phonedriver", "mcp"]}"#;

fn registered(m: &Machine) {
    fs::write(
        m.path(".claude.json"),
        format!(r#"{{"mcpServers": {{"phonedriver": {OURS}}}}}"#),
    )
    .unwrap();
    fs::write(
        m.path("codex.json"),
        format!(r#"{{"name": "phonedriver", "transport": {OURS}}}"#) + "\n",
    )
    .unwrap();
}

#[test]
fn init_remove_undoes_what_init_wrote_and_says_each_thing() {
    let m = Machine::new().with_every_agent();
    crate::scratch::with_vs_code(m.0.path());
    m.out(&["--register-only", "--skill"]);
    registered(&m);
    let out = m.out(&["--remove"]);
    let log = |name: &str| fs::read_to_string(m.path(name)).unwrap();
    assert!(
        log("claude.log").ends_with("mcp remove --scope user phonedriver\n"),
        "{}",
        log("claude.log")
    );
    assert!(
        log("codex.log").ends_with("mcp get phonedriver --json\nmcp remove phonedriver\n"),
        "{}",
        log("codex.log")
    );
    assert_eq!(
        json(&m.path(".cursor/mcp.json")),
        serde_json::json!({"mcpServers": {}})
    );
    let gemini = json(&m.path(".gemini/settings.json"));
    assert_eq!(gemini["theme"], "dark");
    assert_eq!(
        gemini["mcpServers"],
        serde_json::json!({"other": {"command": "x", "args": []}})
    );
    for folder in [".claude/skills", ".agents/skills", ".copilot/skills"] {
        assert!(
            !m.path(folder).join("phonedriver").exists(),
            "{folder}:\n{out}"
        );
        assert!(m.path(folder).is_dir(), "{folder}");
    }
    for line in [
        "Claude Code  removed the server, for every project",
        "Codex        removed the server",
        "Cursor       removed `phonedriver` from ",
        "VS Code      removed `phonedriver` from ",
        "Gemini CLI   removed `phonedriver` from ",
        "· removed the skill at ",
        "stays; `phonedriver daemon stop`, then delete it",
    ] {
        assert!(out.contains(line), "no {line:?} in:\n{out}");
    }
    assert!(
        !out.contains("adb"),
        "no doctor checks after a removal:\n{out}"
    );
    let again = m.out(&["--remove"]);
    for agent in [
        "Claude Code",
        "Codex      ",
        "Cursor     ",
        "VS Code    ",
        "Gemini CLI ",
    ] {
        let line = again
            .lines()
            .find(|l| l.starts_with(agent.trim_end()))
            .unwrap();
        assert!(line.ends_with("nothing to remove"), "{again}");
    }
}

#[test]
fn init_remove_takes_out_its_entry_and_keeps_every_other_byte() {
    let m = Machine::new();
    crate::scratch::with_vs_code(m.0.path());
    let code = ["config/Code/User", "Library/Application Support/Code/User"]
        .map(|d| m.path(d).join("mcp.json"));
    let cursor = m.path(".cursor/mcp.json");
    let kept = m.path("dotfiles-settings.json");
    fs::create_dir(m.path(".cursor")).unwrap();
    fs::create_dir(m.path(".gemini")).unwrap();
    fs::write(
        &cursor,
        "{\n\t\"z\": 1.50,\n\t\"mcpServers\": {\n\t\t\"b\": {\"command\":\"b\"},\n\t\t\"phonedriver\": {\n\t\t\t\"command\": \"/opt/x/phonedriver\",\n\t\t\t\"args\": [\"mcp\"],\n\t\t\t\"env\": {\"PHONEDRIVER_DEVICE\": \"a\"}\n\t\t},\n\t\t\"a\": {}\n\t}\n}",
    )
    .unwrap();
    fs::set_permissions(&cursor, fs::Permissions::from_mode(0o600)).unwrap();
    for file in &code {
        fs::write(file, "{\"servers\":{\"a\":{},  \"phonedriver\": {\"type\":\"stdio\",\"command\":\"cmd\",\"args\":[\"/c\",\"npx\",\"-y\",\"phonedriver@0.2.0\",\"mcp\"]}},\"inputs\":[]}\n").unwrap();
    }
    fs::write(
        &kept,
        format!("{{\"mcpServers\": {{ \"phonedriver\": {OURS} }}, \"theme\": \"d\"}}\n"),
    )
    .unwrap();
    std::os::unix::fs::symlink(&kept, m.path(".gemini/settings.json")).unwrap();
    let out = m.out(&["--remove"]);
    assert_eq!(
        fs::read_to_string(&cursor).unwrap(),
        "{\n\t\"z\": 1.50,\n\t\"mcpServers\": {\n\t\t\"b\": {\"command\":\"b\"},\n\t\t\"a\": {}\n\t}\n}",
        "{out}"
    );
    assert_eq!(
        fs::metadata(&cursor).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let code = if cfg!(target_os = "macos") {
        &code[1]
    } else {
        &code[0]
    };
    assert_eq!(
        fs::read_to_string(code).unwrap(),
        "{\"servers\":{\"a\":{}},\"inputs\":[]}\n",
        "{out}"
    );
    assert_eq!(
        fs::read_to_string(&kept).unwrap(),
        "{\"mcpServers\": {}, \"theme\": \"d\"}\n",
        "{out}"
    );
    assert!(
        fs::symlink_metadata(m.path(".gemini/settings.json"))
            .unwrap()
            .is_symlink(),
        "{out}"
    );
}

#[test]
fn init_remove_leaves_what_init_did_not_write() {
    let m = Machine::new().with_every_agent();
    crate::scratch::with_vs_code(m.0.path());
    fs::write(m.path("claude.has"), "").unwrap();
    fs::write(
        m.path(".claude.json"),
        r#"{"mcpServers": {"phonedriver": {"command": "my-wrapper", "args": ["mcp"]}}}"#,
    )
    .unwrap();
    let cursor = r#"{"mcpServers": {"phonedriver": {"command": "phonedriver", "args": ["mcp", "--device", "x"]}}}"#;
    fs::write(m.path(".cursor/mcp.json"), cursor).unwrap();
    let commented = "// mine\n{\"mcpServers\": {\"phonedriver\": {}}}\n";
    fs::write(m.path(".gemini/settings.json"), commented).unwrap();
    let mine = m.path(".claude/skills/phonedriver");
    fs::create_dir_all(&mine).unwrap();
    fs::write(mine.join("SKILL.md"), "my own words").unwrap();
    let elsewhere = m.path("repo");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("SKILL.md"), skill()).unwrap();
    fs::create_dir_all(m.path(".agents/skills")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, m.path(".agents/skills/phonedriver")).unwrap();
    let out = m.out(&["--remove"]);
    assert!(!m.path("claude.log").exists(), "{out}");
    assert_eq!(
        fs::read_to_string(m.path(".cursor/mcp.json")).unwrap(),
        cursor
    );
    assert_eq!(
        fs::read_to_string(m.path(".gemini/settings.json")).unwrap(),
        commented
    );
    assert_eq!(
        fs::read_to_string(mine.join("SKILL.md")).unwrap(),
        "my own words"
    );
    assert!(elsewhere.join("SKILL.md").exists(), "{out}");
    for line in [
        "Claude Code  not changed: its `phonedriver` server runs `my-wrapper`",
        "Cursor       not changed: its `phonedriver` server runs `phonedriver`",
        "is not plain JSON; delete the `phonedriver` entry by hand",
        "skill left: ",
        "is not this version's",
        "is a link",
        "VS Code      nothing to remove",
    ] {
        assert!(out.contains(line), "no {line:?} in:\n{out}");
    }
}

#[test]
fn init_remove_with_a_dry_run_changes_nothing_and_runs_no_removal() {
    let m = Machine::new().with_every_agent();
    m.out(&["--register-only", "--skill"]);
    registered(&m);
    let before = fs::read_to_string(m.path(".cursor/mcp.json")).unwrap();
    let claude = fs::read_to_string(m.path("claude.log")).unwrap();
    let out = m.out(&["--remove", "--dry-run"]);
    assert_eq!(
        fs::read_to_string(m.path(".cursor/mcp.json")).unwrap(),
        before
    );
    assert_eq!(fs::read_to_string(m.path("claude.log")).unwrap(), claude);
    assert!(
        !fs::read_to_string(m.path("codex.log"))
            .unwrap()
            .contains("remove")
    );
    assert!(m.path(".claude/skills/phonedriver/SKILL.md").exists());
    for line in [
        "would run: claude mcp remove --scope user phonedriver",
        "would run: codex mcp remove phonedriver",
        "would remove `phonedriver` from ",
        "would remove the skill at ",
    ] {
        assert!(out.contains(line), "no {line:?} in:\n{out}");
    }
    m.init(&["--remove", "--skill"]).assert().failure();
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).unwrap().is_symlink()
}

/// The three JSON configs, each a link into a dotfiles folder: one absolute, one relative, one through a second link.
fn linked_configs(m: &Machine) -> [(std::path::PathBuf, std::path::PathBuf, &'static str); 3] {
    use std::os::unix::fs::symlink;
    crate::scratch::with_vs_code(m.0.path());
    let code = if cfg!(target_os = "macos") {
        "Library/Application Support/Code/User"
    } else {
        "config/Code/User"
    };
    for dir in ["dotfiles", ".cursor", ".gemini"] {
        fs::create_dir_all(m.path(dir)).unwrap();
    }
    let kept = ["cursor.json", "gemini.json", "code.json"].map(|n| m.path("dotfiles").join(n));
    for (file, key) in kept.iter().zip(["mcpServers", "mcpServers", "servers"]) {
        fs::write(file, format!("{{\"{key}\": {{\"other\": {{}}}}}}\n")).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let [cursor, gemini, vs_code] = kept;
    let links = [
        m.path(".cursor/mcp.json"),
        m.path(".gemini/settings.json"),
        m.path(code).join("mcp.json"),
    ];
    symlink(&cursor, &links[0]).unwrap();
    symlink("../dotfiles/gemini.json", &links[1]).unwrap();
    symlink(&vs_code, m.path("dotfiles/hop.json")).unwrap();
    symlink(m.path("dotfiles/hop.json"), &links[2]).unwrap();
    let [a, b, c] = links;
    [
        (a, cursor, "mcpServers"),
        (b, gemini, "mcpServers"),
        (c, vs_code, "servers"),
    ]
}

#[test]
fn a_linked_config_stays_a_link_and_its_private_target_gets_the_entry() {
    let m = Machine::new();
    let configs = linked_configs(&m);
    let out = m.out(&["--register-only"]);
    for (link, target, key) in &configs {
        assert!(is_link(link), "{}:\n{out}", link.display());
        assert_eq!(json(target)[key]["phonedriver"]["command"], "npx", "{out}");
        assert_eq!(json(target)[key]["other"], serde_json::json!({}), "{out}");
        assert_eq!(mode(target), 0o600, "{}:\n{out}", target.display());
    }
    let removed = m.out(&["--remove"]);
    for (link, target, key) in &configs {
        assert!(is_link(link), "{}:\n{removed}", link.display());
        assert!(json(target)[key]["phonedriver"].is_null(), "{removed}");
        assert_eq!(mode(target), 0o600, "{removed}");
    }
    let left: Vec<_> = fs::read_dir(m.path("dotfiles"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.contains("partial"))
        .collect();
    assert_eq!(left, Vec::<String>::new());
}

#[test]
fn a_private_config_keeps_its_mode_and_a_new_one_gets_the_ordinary_mode() {
    let m = Machine::new().with_every_agent();
    let settings = m.path(".gemini/settings.json");
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
    m.out(&["--register-only"]);
    assert_eq!(mode(&settings), 0o600);
    let ordinary = m.path("ordinary");
    fs::write(&ordinary, "").unwrap();
    assert_eq!(mode(&m.path(".cursor/mcp.json")), mode(&ordinary));
}

#[test]
fn a_link_to_a_config_not_there_yet_is_kept_and_its_target_made() {
    let m = Machine::new();
    fs::create_dir(m.path(".cursor")).unwrap();
    fs::create_dir(m.path("dotfiles")).unwrap();
    let link = m.path(".cursor/mcp.json");
    std::os::unix::fs::symlink("../dotfiles/cursor.json", &link).unwrap();
    let out = m.out(&["--register-only"]);
    assert!(is_link(&link), "{out}");
    assert_eq!(
        json(&m.path("dotfiles/cursor.json"))["mcpServers"]["phonedriver"]["command"],
        "npx",
        "{out}"
    );
}

#[test]
fn a_config_that_cannot_be_read_as_text_is_not_written_over() {
    let m = Machine::new();
    fs::create_dir(m.path(".cursor")).unwrap();
    let file = m.path(".cursor/mcp.json");
    let utf16 = [0xff, 0xfe, b'{', 0, b'}', 0];
    fs::write(&file, utf16).unwrap();
    let out = m.init(&["--register-only"]).assert().success();
    let out = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    assert_eq!(fs::read(&file).unwrap(), utf16, "{out}");
    assert!(out.contains("Cursor       not changed: "), "{out}");
    assert!(out.contains("cannot be read"), "{out}");
    let removed = m.out(&["--remove"]);
    assert_eq!(fs::read(&file).unwrap(), utf16, "{removed}");
    assert!(removed.contains("Cursor       not changed: "), "{removed}");
}

#[test]
fn a_link_that_leaves_the_scratch_root_is_not_written_through() {
    let m = Machine::new();
    let elsewhere = tempfile::tempdir().unwrap();
    fs::create_dir(m.path(".cursor")).unwrap();
    let theirs = elsewhere.path().join("mcp.json");
    fs::write(&theirs, "{}").unwrap();
    let up = Path::new("../..").join(elsewhere.path().file_name().unwrap());
    for link_to in [theirs.clone(), up.join("mcp.json"), up.join("new.json")] {
        let link = m.path(".cursor/mcp.json");
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&link_to, &link).unwrap();
        let out = m.init(&["--register-only"]).assert().failure();
        let out = String::from_utf8(out.get_output().stdout.clone()).unwrap();
        assert!(out.contains("outside PHONEDRIVER_SCRATCH_ROOT"), "{out}");
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "{}", "{out}");
        assert!(!elsewhere.path().join("new.json").exists(), "{out}");
    }
}

#[test]
fn start_writes_a_linked_private_config_the_same_way() {
    let m = Machine::new();
    let [(link, target, key), ..] = linked_configs(&m);
    let mut start = Command::cargo_bin("phonedriver").unwrap();
    start.arg("start").env_clear();
    for (k, v) in crate::scratch::env(m.0.path()) {
        start.env(k, v);
    }
    let out = start
        .env("PATH", m.path("bin"))
        .env("PHONEDRIVER_HOME", m.path("pd"))
        .env("PHONEDRIVER_NPX", "1")
        .env("ADB_SERVER_SOCKET", "tcp:127.0.0.1:1")
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(is_link(&link), "{text}");
    assert_eq!(
        json(&target)[key]["phonedriver"]["command"],
        "npx",
        "{text}"
    );
    assert_eq!(mode(&target), 0o600, "{text}");
}
