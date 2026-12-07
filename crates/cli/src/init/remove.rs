//! `phonedriver init --remove`: takes out of each agent what `init` and `start` put there, and nothing else
//! (decision D1295). An entry or a skill file that is not as they write it is somebody's own and is left.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use serde_json::Value;
use serde_json::value::RawValue;

use super::{
    CLAUDE_SKILLS, COPILOT_SKILLS, NAME, SHARED_SKILLS, SKILL, claude_config_file,
    claude_plugin_scope, codex_home, cursor_has_plugin, first_line, on_path, outside_scratch, said,
    vs_code_user,
};

const NOTHING: &str = "nothing to remove";

type Removal = Result<String, String>;

fn ours(entry: &Value) -> bool {
    let Some(args) = entry["args"].as_array() else {
        return false;
    };
    let args: Vec<&str> = args
        .iter()
        .map(|a| a.as_str().unwrap_or_default())
        .collect();
    let command = entry["command"].as_str().unwrap_or_default();
    let program = command.rsplit(['/', '\\']).next().unwrap_or_default();
    let program = program.to_ascii_lowercase();
    let npx = match (program.trim_end_matches(".exe"), args.as_slice()) {
        (NAME, rest) => return rest == ["mcp"],
        ("npx" | "npx.cmd", rest) | ("cmd", ["/c", "npx", rest @ ..]) => rest,
        _ => return false,
    };
    matches!(npx, ["-y", package, "mcp"] if package.split('@').next() == Some(NAME))
}

fn runs_something_else(entry: &Value) -> String {
    format!(
        "not changed: its `{NAME}` server runs `{}`, which `init` did not write; remove it by hand if you want it gone",
        entry["command"].as_str().unwrap_or("no command")
    )
}

fn without_entry(text: &str, key: &str) -> Option<String> {
    let top: BTreeMap<String, &RawValue> = serde_json::from_str(text).ok()?;
    let servers: BTreeMap<String, &RawValue> = serde_json::from_str(top.get(key)?.get()).ok()?;
    let value = servers.get(NAME)?.get();
    let start = value.as_ptr() as usize - text.as_ptr() as usize;
    let end = start + value.len();
    let before = text[..start]
        .trim_end()
        .strip_suffix(':')?
        .trim_end()
        .strip_suffix(&format!("\"{NAME}\""))?;
    let after = text[end..].trim_start();
    let (from, to) = match (after.strip_prefix(','), before.trim_end().strip_suffix(',')) {
        (Some(rest), _) => (before.len(), text.len() - rest.trim_start().len()),
        (None, Some(head)) => (head.len(), end),
        (None, None) => (before.trim_end().len(), text.len() - after.len()),
    };
    let new = format!("{}{}", &text[..from], &text[to..]);
    let mut wanted: Value = serde_json::from_str(text).ok()?;
    wanted[key].as_object_mut()?.remove(NAME);
    (serde_json::from_str::<Value>(&new).ok()? == wanted).then_some(new)
}

fn rewrite(file: &Path, text: &str) -> std::io::Result<()> {
    let target = if file.symlink_metadata()?.is_symlink() {
        file.canonicalize()?
    } else {
        file.to_path_buf()
    };
    if let Some(why) = outside_scratch(&target) {
        return Err(std::io::Error::other(why));
    }
    let partial = target.with_extension("json.phonedriver-partial");
    std::fs::copy(&target, &partial)?;
    std::fs::write(&partial, text)?;
    std::fs::rename(&partial, &target)
}

fn from_file(dir: PathBuf, name: &str, key: &str, dry_run: bool) -> Option<Removal> {
    if !dir.is_dir() {
        return None;
    }
    let file = dir.join(name);
    if let Some(why) = outside_scratch(&file) {
        return Some(Err(why));
    }
    let Ok(text) = std::fs::read_to_string(&file) else {
        return Some(Ok(NOTHING.into()));
    };
    let by_hand = |why: &str| {
        Some(Ok(format!(
            "not changed: {} {why}; delete the `{NAME}` entry by hand",
            file.display()
        )))
    };
    let Ok(root) = serde_json::from_str::<Value>(&text) else {
        return if text.contains(NAME) {
            by_hand("is not plain JSON")
        } else {
            Some(Ok(NOTHING.into()))
        };
    };
    let entry = &root[key][NAME];
    if entry.is_null() {
        return Some(Ok(NOTHING.into()));
    }
    if !ours(entry) {
        return Some(Ok(runs_something_else(entry)));
    }
    let Some(new) = without_entry(&text, key) else {
        return by_hand("could not be edited safely");
    };
    if dry_run {
        return Some(Ok(format!("would remove `{NAME}` from {}", file.display())));
    }
    Some(match rewrite(&file, &new) {
        Ok(()) => Ok(format!("removed `{NAME}` from {}", file.display())),
        Err(e) => Err(format!("failed: cannot write {}: {e}", file.display())),
    })
}

fn run_removal(program: &Path, args: &[&str], dry_run: bool, did: &str) -> Removal {
    let shown = format!(
        "{} {}",
        program.file_stem().unwrap_or_default().to_string_lossy(),
        args.join(" ")
    );
    if dry_run {
        return Ok(format!("would run: {shown}"));
    }
    match Command::new(program).args(args).output() {
        Ok(out) if out.status.success() => Ok(did.into()),
        Ok(out) => Err(format!("failed: {shown}: {}", first_line(&said(&out)))),
        Err(e) => Err(format!("failed: cannot run {shown}: {e}")),
    }
}

fn claude(dry_run: bool) -> Option<Removal> {
    let program = on_path("claude")?;
    let file = claude_config_file();
    if let Some(why) = outside_scratch(&file) {
        return Some(Err(why));
    }
    let root = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or_default();
    let entry = &root["mcpServers"][NAME];
    let mut removal = if entry.is_null() {
        Ok(NOTHING.into())
    } else if ours(entry) {
        run_removal(
            &program,
            &["mcp", "remove", "--scope", "user", NAME],
            dry_run,
            "removed the server, for every project",
        )
    } else {
        Ok(runs_something_else(entry))
    };
    if claude_plugin_scope(&program).is_some() {
        removal = removal.map(|line| format!("{line}; the plugin stays"));
    }
    Some(removal)
}

fn codex(dry_run: bool) -> Option<Removal> {
    let program = on_path("codex")?;
    if let Some(why) = outside_scratch(&codex_home()) {
        return Some(Err(why));
    }
    let got = Command::new(&program)
        .args(["mcp", "get", NAME, "--json"])
        .output();
    let Ok(got) = got else {
        return Some(Err("failed: cannot run codex".into()));
    };
    if !got.status.success() {
        return Some(Ok(NOTHING.into()));
    }
    let Ok(entry) = serde_json::from_slice::<Value>(&got.stdout) else {
        return Some(Ok(format!(
            "not changed: codex did not say what its `{NAME}` server runs; `codex mcp remove {NAME}` removes it"
        )));
    };
    let entry = &entry["transport"];
    Some(if ours(entry) {
        run_removal(
            &program,
            &["mcp", "remove", NAME],
            dry_run,
            "removed the server",
        )
    } else {
        Ok(runs_something_else(entry))
    })
}

fn cursor(dir: PathBuf, dry_run: bool) -> Option<Removal> {
    let plugin = cursor_has_plugin(&dir);
    let removal = from_file(dir, "mcp.json", "mcpServers", dry_run)?;
    Some(if plugin {
        removal.map(|line| format!("{line}; the plugin stays"))
    } else {
        removal
    })
}

fn without_skill(skills: &Path, dry_run: bool) -> Option<Removal> {
    let folder = skills.join(NAME);
    let file = folder.join("SKILL.md");
    let meta = file.symlink_metadata().ok()?;
    if let Some(why) = outside_scratch(&file) {
        return Some(Err(why));
    }
    let left = |why: &str| Some(Ok(format!("skill left: {} {why}", file.display())));
    if meta.is_symlink() || folder.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
        return left("is a link");
    }
    if std::fs::read_to_string(&file).ok().as_deref() != Some(SKILL) {
        return left("is not this version's; delete it by hand if it is not yours");
    }
    if dry_run {
        return Some(Ok(format!("would remove the skill at {}", file.display())));
    }
    Some(match std::fs::remove_file(&file) {
        Ok(()) => {
            let _ = std::fs::remove_dir(&folder);
            Ok(format!("removed the skill at {}", file.display()))
        }
        Err(e) => Err(format!("failed: cannot remove {}: {e}", file.display())),
    })
}

pub(super) fn run(home: &Path, dry_run: bool) -> ExitCode {
    let user = std::env::home_dir().unwrap_or_default();
    let agents = [
        ("Claude Code", claude(dry_run), CLAUDE_SKILLS),
        ("Codex", codex(dry_run), SHARED_SKILLS),
        (
            "Cursor",
            cursor(user.join(".cursor"), dry_run),
            SHARED_SKILLS,
        ),
        (
            "VS Code",
            from_file(vs_code_user(&user), "mcp.json", "servers", dry_run),
            COPILOT_SKILLS,
        ),
        (
            "Gemini CLI",
            from_file(user.join(".gemini"), "settings.json", "mcpServers", dry_run),
            SHARED_SKILLS,
        ),
    ];
    let mut failed = false;
    for (name, removal, skills) in agents {
        let Some(removal) = removal else {
            println!("{name:<12} not found");
            continue;
        };
        let lines: Vec<String> = std::iter::once(removal)
            .chain(without_skill(&user.join(skills), dry_run))
            .map(|r| {
                r.unwrap_or_else(|why| {
                    failed = true;
                    why
                })
            })
            .collect();
        println!("{name:<12} {}", lines.join(" · "));
    }
    if !dry_run {
        println!(
            "\nRestart your agent so that it drops phonedriver. {} stays; `phonedriver daemon stop`, then delete it, removes the traces and the rest.",
            home.display()
        );
    }
    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
