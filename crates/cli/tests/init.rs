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

fn skill() -> String {
    fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../SKILL.md")).unwrap()
}

const OURS: &str = r#"{"command": "npx", "args": ["-y", "phonedriver", "mcp"]}"#;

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
