//! `phonedriver init`: adds the MCP server to every agent found on this machine, then runs the doctor checks.
//!
//! Claude Code and Codex own files that they rewrite themselves, so their own commands add the server. Cursor,
//! VS Code and Gemini CLI read a JSON file, which is edited here when it is plain JSON and left alone otherwise.
//! Claude Code and Cursor that have the phonedriver plugin are left without the server, which the plugin carries
//! (decision D1211).
//!
//! With `--skill` each agent found also gets `SKILL.md` in the folder it reads a person's own skills from
//! (decision D137). Plain `init` writes none: beside the MCP server the skill cost tokens and saved no turn (D136).
//! `--remove` takes both out again (decision D1295).

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use serde_json::{Value, json};

mod remove;

const NAME: &str = "phonedriver";

/// The skill `phonedriver skill` prints and `init --skill` installs.
pub const SKILL: &str = include_str!("../../../SKILL.md");

/// Where each agent reads a person's own skills, under the home folder, as its documentation said on 2026-11-26:
/// Claude Code `~/.claude/skills`, VS Code's Copilot `~/.copilot/skills`, and Codex, Cursor and Gemini CLI
/// `~/.agents/skills`, one folder the three share.
const CLAUDE_SKILLS: &str = ".claude/skills";
const COPILOT_SKILLS: &str = ".copilot/skills";
const SHARED_SKILLS: &str = ".agents/skills";

/// How an agent starts the server.
#[derive(Debug, Clone, PartialEq)]
pub struct Server {
    pub command: String,
    pub args: Vec<String>,
}

impl Server {
    /// Through `npx` when that is how this process was started (the npm launcher sets `PHONEDRIVER_NPX`), so the
    /// agent follows new releases; otherwise this binary, by name when that name on `PATH` is this file.
    pub(crate) fn here() -> Server {
        if std::env::var_os("PHONEDRIVER_NPX").is_some() {
            let npx = ["npx", "-y", NAME, "mcp"].map(String::from);
            return if cfg!(windows) {
                Server {
                    command: "cmd".into(),
                    args: std::iter::once("/c".to_string()).chain(npx).collect(),
                }
            } else {
                Server {
                    command: "npx".into(),
                    args: npx[1..].to_vec(),
                }
            };
        }
        let exe = std::env::current_exe().and_then(|p| p.canonicalize());
        let by_name = on_path(NAME).and_then(|p| p.canonicalize().ok());
        let command = match (&exe, by_name) {
            (Ok(exe), Some(named)) if *exe == named => NAME.to_string(),
            (Ok(exe), _) => phonedriver_core::render::plain_path(exe),
            (Err(_), _) => NAME.to_string(),
        };
        Server {
            command,
            args: vec!["mcp".into()],
        }
    }

    fn words(&self) -> Vec<&str> {
        std::iter::once(self.command.as_str())
            .chain(self.args.iter().map(String::as_str))
            .collect()
    }

    fn entry(&self, key: &str) -> Value {
        let mut entry = json!({"command": self.command, "args": self.args});
        if key == "servers" {
            entry["type"] = json!("stdio");
        }
        entry
    }

    pub(crate) fn to_paste(&self, key: &str) -> String {
        let args = serde_json::to_string(&self.args)
            .unwrap_or_default()
            .replace(",", ", ");
        let kind = if key == "servers" {
            "\"type\": \"stdio\", "
        } else {
            ""
        };
        format!(
            "{{\n  \"{key}\": {{\n    \"{NAME}\": {{ {kind}\"command\": {}, \"args\": {args} }}\n  }}\n}}",
            json!(self.command)
        )
    }
}

/// `init --remove`.
pub fn remove(home: &Path, dry_run: bool) -> ExitCode {
    remove::run(home, dry_run)
}

pub(crate) fn on_path(program: &str) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ""]
    } else {
        &[""]
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|dir| {
            names
                .iter()
                .map(move |ext| dir.join(format!("{program}{ext}")))
        })
        .find(|p| p.is_file())
}

/// What one agent's line says.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    NotFound,
    Did(String),
    Already,
    NotChanged(String),
    Plugin(String),
    Both(String),
    Failed(String),
}

/// The file's text with the server added under `key`. `Ok(None)` when it is there already.
fn with_server(
    existing: Option<&str>,
    key: &str,
    server: &Server,
) -> Result<Option<String>, String> {
    let mut root: Value = match existing.map(str::trim) {
        None | Some("") => json!({}),
        Some(text) => serde_json::from_str(text).map_err(|_| "is not plain JSON".to_string())?,
    };
    let servers = root
        .as_object_mut()
        .ok_or("is not a JSON object")?
        .entry(key)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or(format!("has a `{key}` that is not an object"))?;
    let entry = server.entry(key);
    match servers.get(NAME) {
        Some(theirs)
            if theirs["command"] == entry["command"] && theirs["args"] == entry["args"] =>
        {
            return Ok(None);
        }
        Some(theirs) => {
            return Err(format!(
                "already has another {NAME} entry ({}); remove it to have this one added",
                theirs["command"].as_str().unwrap_or("no command")
            ));
        }
        None => servers.insert(NAME.into(), entry),
    };
    let mut text = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    text.push('\n');
    Ok(Some(text))
}

/// With `PHONEDRIVER_SCRATCH_ROOT` set, a place this module would write that is not under it. A test or an agent's
/// harness sets it beside the scratch HOME, so a variable it forgot (APPDATA, CODEX_HOME) fails the run and does not
/// write a person's real config: twice on 2026-12-01 a test run on win-pc wrote the owner's own VS Code and Codex
/// files.
fn outside_scratch(path: &Path) -> Option<String> {
    let root = std::env::var_os("PHONEDRIVER_SCRATCH_ROOT")?;
    let target = real(path);
    (root.is_empty()
        || !target.starts_with(real(Path::new(&root)))
        || target
            .components()
            .any(|c| c == std::path::Component::ParentDir))
    .then(|| format!("{} is outside PHONEDRIVER_SCRATCH_ROOT", path.display()))
}

/// `path` with the links and `..` of the part of it that exists resolved.
fn real(path: &Path) -> PathBuf {
    path.canonicalize()
        .unwrap_or_else(|_| match (path.parent(), path.file_name()) {
            (Some(dir), Some(name)) => real(dir).join(name),
            _ => path.to_path_buf(),
        })
}

/// The file a write to `file` lands in: `file`, or what a link there names, whether or not that exists yet.
fn behind_links(file: &Path) -> std::io::Result<PathBuf> {
    let mut path = file.to_path_buf();
    for _ in 0..32 {
        match std::fs::read_link(&path) {
            Ok(to) => path = path.parent().unwrap_or(Path::new("")).join(to),
            Err(_) => return Ok(path),
        }
    }
    Err(std::io::Error::other("too many symbolic links"))
}

/// Writes `text` beside the file and renames it into place, through a link to the file it names. A file that was
/// there keeps its mode, set before the text goes in: it may hold other servers' tokens (decision D1297).
fn replace(file: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let target = behind_links(file)?;
    if let Some(why) = outside_scratch(&target) {
        return Err(std::io::Error::other(why));
    }
    let dir = target.parent().unwrap_or(Path::new("."));
    let mut partial = match std::fs::metadata(&target) {
        Ok(was) => {
            let file = tempfile::NamedTempFile::new_in(dir)?;
            // A read-only bit on Windows would stop the rename.
            if !cfg!(windows) {
                file.as_file().set_permissions(was.permissions())?;
            }
            file
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tempfile::Builder::new().make_in(dir, |p| std::fs::File::create_new(p))?
        }
        Err(e) => return Err(e),
    };
    partial.write_all(text.as_bytes())?;
    partial.persist(&target).map_err(|e| e.error)?;
    Ok(())
}

fn in_file(file: &Path, key: &str, server: &Server, dry_run: bool) -> Outcome {
    if let Some(why) = outside_scratch(file) {
        return Outcome::Failed(why);
    }
    let existing = match std::fs::read_to_string(file) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Outcome::NotChanged(format!(
                "{} cannot be read ({e}). The entry:\n{}",
                file.display(),
                server.to_paste(key)
            ));
        }
    };
    let text = match with_server(existing.as_deref(), key, server) {
        Ok(None) => return Outcome::Already,
        Ok(Some(text)) => text,
        Err(why) => {
            return Outcome::NotChanged(format!(
                "{} {why}. The entry:\n{}",
                file.display(),
                server.to_paste(key)
            ));
        }
    };
    if dry_run {
        return Outcome::Did(format!("would add to {}", file.display()));
    }
    match replace(file, &text) {
        Ok(()) => Outcome::Did(format!("added to {}", file.display())),
        Err(e) => Outcome::Failed(format!("cannot write {}: {e}", file.display())),
    }
}

fn said(out: &std::process::Output) -> String {
    let text = [out.stdout.as_slice(), out.stderr.as_slice()].concat();
    String::from_utf8_lossy(&text).into_owned()
}

fn first_line(text: &str) -> &str {
    text.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("it gave no reason")
}

/// The scope of the first enabled `phonedriver` plugin `claude plugin list --json` shows from here: `user` is in every
/// project; `project` and `local` are in this one only.
fn claude_plugin_scope(program: &Path) -> Option<String> {
    let out = Command::new(program)
        .args(["plugin", "list", "--json"])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let plugins: Value = serde_json::from_slice(&out.stdout).ok()?;
    let mut scopes: Vec<&str> = plugins
        .as_array()?
        .iter()
        .filter(|p| {
            p["enabled"] == true
                && p["id"]
                    .as_str()
                    .is_some_and(|id| id.split('@').next() == Some(NAME))
        })
        .map(|p| p["scope"].as_str().unwrap_or("user"))
        .collect();
    scopes.sort_by_key(|scope| *scope != "user");
    scopes.first().map(|scope| (*scope).to_string())
}

fn claude_config_file() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map_or_else(|| std::env::home_dir().unwrap_or_default(), PathBuf::from)
        .join(".claude.json")
}

fn json_has_server(file: &Path, key: &str) -> bool {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .is_some_and(|root| root[key][NAME].is_object())
}

fn claude(server: &Server, dry_run: bool) -> Outcome {
    let Some(program) = on_path("claude") else {
        return Outcome::NotFound;
    };
    let mut args = vec!["mcp", "add", "--scope", "user", NAME, "--"];
    args.extend(server.words());
    if let Some(why) = outside_scratch(&claude_config_file()) {
        return Outcome::Failed(why);
    }
    let scope = claude_plugin_scope(&program);
    if scope.as_deref() == Some("user") {
        return if json_has_server(&claude_config_file(), "mcpServers") {
            Outcome::Both("claude mcp remove --scope user phonedriver".into())
        } else {
            Outcome::Plugin(format!("claude {}", args.join(" ")))
        };
    }
    let here = scope.map(|scope| {
        format!("the plugin in this project (scope {scope}) lists the tools twice here")
    });
    if dry_run {
        return Outcome::Did(format!("would run: claude {}", args.join(" ")));
    }
    let added = match Command::new(program).args(&args).output() {
        Ok(out) if out.status.success() => Outcome::Did("added, for every project".into()),
        Ok(out) if said(&out).contains("already exists") => Outcome::Already,
        Ok(out) => Outcome::Failed(first_line(&said(&out)).to_string()),
        Err(e) => Outcome::Failed(format!("cannot run claude: {e}")),
    };
    match (added, here) {
        (Outcome::Did(what), Some(here)) => Outcome::Did(format!("{what}; {here}")),
        (Outcome::Already, Some(here)) => Outcome::NotChanged(format!(
            "the server is there for every project, and {here}; to have one, disable the plugin here or run claude mcp remove --scope user phonedriver"
        )),
        (added, _) => added,
    }
}

fn codex_home() -> PathBuf {
    std::env::var_os("CODEX_HOME").map_or_else(
        || std::env::home_dir().unwrap_or_default().join(".codex"),
        PathBuf::from,
    )
}

fn codex(server: &Server, dry_run: bool) -> Outcome {
    let Some(program) = on_path("codex") else {
        return Outcome::NotFound;
    };
    let mut args = vec!["mcp", "add", NAME, "--"];
    args.extend(server.words());
    if dry_run {
        return Outcome::Did(format!("would run: codex {}", args.join(" ")));
    }
    if let Some(why) = outside_scratch(&codex_home()) {
        return Outcome::Failed(why);
    }
    let has = Command::new(&program).args(["mcp", "get", NAME]).output();
    if has.is_ok_and(|out| out.status.success()) {
        return Outcome::Already;
    }
    match Command::new(program).args(&args).output() {
        Ok(out) if out.status.success() => Outcome::Did("added".into()),
        Ok(out) => Outcome::Failed(first_line(&said(&out)).to_string()),
        Err(e) => Outcome::Failed(format!("cannot run codex: {e}")),
    }
}

fn vs_code_user(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Code/User")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map_or_else(|| home.join("AppData").join("Roaming"), PathBuf::from)
            .join("Code")
            .join("User")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map_or_else(|| home.join(".config"), PathBuf::from)
            .join("Code")
            .join("User")
    }
}

fn cursor_has_plugin(dir: &Path) -> bool {
    std::fs::read_dir(dir.join("plugins").join("local"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            std::fs::read_to_string(entry.path().join(".cursor-plugin").join("plugin.json"))
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .is_some_and(|manifest| manifest["name"] == NAME)
        })
}

fn cursor(dir: PathBuf, server: &Server, dry_run: bool) -> Outcome {
    if cursor_has_plugin(&dir) {
        let file = dir.join("mcp.json");
        return if json_has_server(&file, "mcpServers") {
            Outcome::Both(format!(
                "delete the `{NAME}` entry under `mcpServers` in {}",
                file.display()
            ))
        } else {
            Outcome::Plugin(format!(
                "add `\"{NAME}\": {}` under `mcpServers` in {}",
                server.entry("mcpServers"),
                file.display()
            ))
        };
    }
    file_agent(dir, "mcp.json", "mcpServers", server, dry_run)
}

fn file_agent(dir: PathBuf, file: &str, key: &str, server: &Server, dry_run: bool) -> Outcome {
    if !dir.is_dir() {
        return Outcome::NotFound;
    }
    in_file(&dir.join(file), key, server, dry_run)
}

/// What became of the skill in one agent's folder of skills. A file that is there with other text is someone's
/// own or an older version's, and is left; a new one is made only where nothing is, links included.
fn with_skill(skills: &Path, dry_run: bool) -> Result<String, String> {
    use std::io::Write;
    let file = skills.join(NAME).join("SKILL.md");
    if let Some(why) = outside_scratch(&file) {
        return Err(why);
    }
    match std::fs::read_to_string(&file) {
        Ok(has) if has == SKILL => return Ok(format!("skill already at {}", file.display())),
        Ok(_) => {
            return Ok(format!(
                "skill not changed: {} is not this version's; delete it and run `init --skill` again to replace it",
                file.display()
            ));
        }
        Err(_) => {}
    }
    if dry_run {
        return Ok(format!("would write the skill to {}", file.display()));
    }
    std::fs::create_dir_all(skills.join(NAME))
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&file)
        })
        .and_then(|mut new| new.write_all(SKILL.as_bytes()))
        .map(|()| format!("skill written to {}", file.display()))
        .map_err(|e| format!("skill failed: cannot write {}: {e}", file.display()))
}

/// Adds the server to each agent found and prints one line for each; with `skill`, the line also says what became
/// of the skill in that agent's folder. Unless `register_only`, the doctor checks follow. False when an agent that
/// was found could not be given the server, or the skill it was to get. The checks probe only `device` when one is
/// given, as `doctor --device` does.
pub fn run(
    home: &Path,
    device: Option<&str>,
    dry_run: bool,
    register_only: bool,
    skill: bool,
) -> ExitCode {
    use std::io::Write;
    let mut out = std::io::stdout();
    let server = Server::here();
    let user = std::env::home_dir().unwrap_or_default();
    let agents = agents(&server, dry_run);
    let mut skill_failed = false;
    for (name, outcome, skills) in &agents {
        let mut line = match outcome {
            Outcome::NotFound => "not found".to_string(),
            Outcome::Did(what) => what.clone(),
            Outcome::Already => "already there".to_string(),
            Outcome::NotChanged(why) => format!("not changed: {why}"),
            Outcome::Plugin(how) => format!(
                "has the plugin, which carries the server; not added, or the tools would be listed twice. To have both: {how}"
            ),
            Outcome::Both(how) => format!(
                "has the plugin and the server, so the tools are listed twice. To keep one: {how}"
            ),
            Outcome::Failed(why) => format!("failed: {why}"),
        };
        if matches!(outcome, Outcome::Plugin(_) | Outcome::Both(_)) {
            if skill {
                line = format!("{line} · skill not written: the plugin carries it");
            }
        } else if skill && *outcome != Outcome::NotFound {
            let said = with_skill(&user.join(skills), dry_run).unwrap_or_else(|why| {
                skill_failed = true;
                why
            });
            line = format!("{line} · {said}");
        }
        let _ = writeln!(out, "{name:<12} {line}");
    }
    if agents.iter().all(|(_, o, _)| *o == Outcome::NotFound) {
        let _ = writeln!(
            out,
            "\nNo agent found on this machine. Add this to your agent's MCP servers:\n{}",
            server.to_paste("mcpServers")
        );
    } else if !dry_run
        && agents.iter().any(|(_, o, _)| {
            matches!(
                o,
                Outcome::Did(_) | Outcome::Already | Outcome::Plugin(_) | Outcome::Both(_)
            )
        })
    {
        let _ = writeln!(
            out,
            "\nRestart your agent so that it loads phonedriver, then ask it: Open Settings and turn on dark mode."
        );
    }
    let failed = skill_failed
        || agents
            .iter()
            .any(|(_, o, _)| matches!(o, Outcome::Failed(_)));
    if !register_only && !dry_run && writeln!(out).is_ok() {
        let _ = crate::doctor::run(home, device, false, false, false);
    }
    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Adds the server to each agent found on this machine: its name, what became of it, and where it reads skills.
pub fn agents(server: &Server, dry_run: bool) -> [(&'static str, Outcome, &'static str); 5] {
    let user = std::env::home_dir().unwrap_or_default();
    [
        ("Claude Code", claude(server, dry_run), CLAUDE_SKILLS),
        ("Codex", codex(server, dry_run), SHARED_SKILLS),
        (
            "Cursor",
            cursor(user.join(".cursor"), server, dry_run),
            SHARED_SKILLS,
        ),
        (
            "VS Code",
            file_agent(vs_code_user(&user), "mcp.json", "servers", server, dry_run),
            COPILOT_SKILLS,
        ),
        (
            "Gemini CLI",
            file_agent(
                user.join(".gemini"),
                "settings.json",
                "mcpServers",
                server,
                dry_run,
            ),
            SHARED_SKILLS,
        ),
    ]
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn the_command_written_to_a_config_is_a_path_a_person_would_write() {
        let command = Server::here().command;
        assert!(!command.starts_with(r"\\?\"), "{command}");
        assert!(
            std::path::Path::new(&command).exists() || !command.contains('\\'),
            "{command}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn vs_codes_folder_is_named_with_one_kind_of_separator() {
        let shown = vs_code_user(std::path::Path::new(r"C:\Users\someone"))
            .display()
            .to_string();
        assert!(!shown.contains('/'), "{shown}");
    }

    use super::*;

    #[test]
    fn saving_a_config_leaves_an_existing_partial_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("mcp.json");
        let other = dir.path().join("mcp.json.phonedriver-partial");
        std::fs::write(&other, "keep").unwrap();
        replace(&config, "{}").unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "{}");
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "keep");
    }

    fn npx() -> Server {
        Server {
            command: "npx".into(),
            args: vec!["-y".into(), NAME.into(), "mcp".into()],
        }
    }

    #[test]
    fn the_server_is_added_beside_what_the_file_already_holds() {
        let text = with_server(Some(r#"{"a": 1, "servers": {"x": {}}}"#), "servers", &npx())
            .unwrap()
            .unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["a"], 1);
        assert_eq!(v["servers"]["x"], json!({}));
        assert_eq!(
            v["servers"][NAME],
            json!({"type": "stdio", "command": "npx", "args": ["-y", NAME, "mcp"]})
        );
        assert_eq!(with_server(Some(&text), "servers", &npx()), Ok(None));
    }

    #[test]
    fn a_file_that_is_no_json_object_is_refused_with_the_reason() {
        assert_eq!(
            with_server(Some("// note\n{}"), "mcpServers", &npx()),
            Err("is not plain JSON".into())
        );
        assert_eq!(
            with_server(Some("[]"), "mcpServers", &npx()),
            Err("is not a JSON object".into())
        );
    }
}
