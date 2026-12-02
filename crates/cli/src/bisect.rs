//! `bisect`: the first build a saved run fails on, found by replaying it (decision D387).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::client::{Client, Failure};
use crate::commands::Replay;

const REVISION: &str = "A revision is letters, digits and `. _ / ~ ^ @ -`";

fn local(m: String) -> Failure {
    Failure::Local(m)
}

fn revision(rev: &str) -> Result<(), Failure> {
    let ok = !rev.is_empty()
        && !rev.starts_with('-')
        && rev
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._/~^@-".contains(c));
    if ok {
        Ok(())
    } else {
        Err(local(format!("{rev:?} is not a revision: {REVISION}")))
    }
}

/// The revisions to try, oldest first: the ones named, or `GOOD..BAD` as GOOD and every commit after it up to BAD.
pub fn revisions(revs: &[String]) -> Result<Vec<String>, Failure> {
    let mut out = Vec::new();
    for rev in revs {
        match rev.split_once("..") {
            Some((good, bad)) => {
                revision(good)?;
                revision(bad)?;
                let listed = std::process::Command::new("git")
                    .args(["rev-list", "--reverse", &format!("{good}..{bad}")])
                    .output()
                    .map_err(|e| local(format!("cannot run git: {e}")))?;
                if !listed.status.success() {
                    return Err(local(format!(
                        "git cannot list {good}..{bad}: {}",
                        String::from_utf8_lossy(&listed.stderr).trim()
                    )));
                }
                out.push(good.to_string());
                out.extend(
                    String::from_utf8_lossy(&listed.stdout)
                        .lines()
                        .map(str::to_string),
                );
            }
            None => {
                revision(rev)?;
                out.push(rev.clone());
            }
        }
    }
    Ok(out)
}

/// The file `command` builds for `rev`: its last line of output.
fn built(command: &str, rev: &str) -> Result<PathBuf, Failure> {
    revision(rev)?;
    let command = command.replace("{rev}", rev);
    let out = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", &command])
            .output()
    } else {
        std::process::Command::new("sh")
            .args(["-c", &command])
            .output()
    }
    .map_err(|e| local(format!("cannot run the build command: {e}")))?;
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err.lines().rev().take(5).collect();
        return Err(local(format!(
            "the build of {rev} failed ({}):\n{}",
            out.status,
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        )));
    }
    let path = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .ok_or_else(|| {
            local(format!(
                "the build of {rev} printed no file: its last line must be the .apk or .app"
            ))
        })?;
    let path = PathBuf::from(path);
    if !path.exists() {
        return Err(local(format!(
            "the build of {rev} printed {}, which is not a file or folder",
            path.display()
        )));
    }
    std::path::absolute(&path).map_err(|e| local(format!("cannot resolve {}: {e}", path.display())))
}

/// Builds (when asked to), installs and replays build `i`; whether the run passed on it.
async fn try_build(
    client: &mut Client,
    act: &(dyn Fn(Value) -> Value + Sync),
    with: &(dyn Fn(Value) -> Value + Sync),
    o: &Options<'_>,
    names: &[String],
    i: usize,
    probes: &mut Vec<Value>,
) -> Result<bool, Failure> {
    let app = match o.build {
        Some(command) => built(command, &names[i])?,
        None => std::path::absolute(&names[i])
            .map_err(|e| local(format!("cannot resolve {}: {e}", names[i])))?,
    };
    if !app.exists() {
        return Err(local(format!("{} does not exist", app.display())));
    }
    if app.is_dir() || app.extension().is_some_and(|e| e == "app") {
        return Err(local(format!(
            "{} is a Simulator app: bisect is proven on Android `.apk` builds and not yet on a Simulator's `.app`, so it does not run there",
            app.display()
        )));
    }
    crate::client::doing(format!("build {} of {}", i + 1, names.len()));
    let verdict = probe(client, act, with, o.file, &app, o.vars).await?;
    probes.push(match &verdict {
        Verdict::Passes => json!({"build": names[i], "n": i + 1, "ok": true}),
        Verdict::Fails { step, why } => {
            json!({"build": names[i], "n": i + 1, "ok": false, "step": step, "error": why})
        }
    });
    Ok(matches!(verdict, Verdict::Passes))
}

enum Verdict {
    Passes,
    Fails { step: u64, why: String },
}

async fn probe(
    client: &mut Client,
    act: &(dyn Fn(Value) -> Value + Sync),
    with: &(dyn Fn(Value) -> Value + Sync),
    file: &Path,
    app: &Path,
    vars: &[(String, String)],
) -> Result<Verdict, Failure> {
    client
        .call(
            "app",
            with(json!({"action": "install", "path": app.display().to_string()})),
        )
        .await?;
    let mut run = Replay::read(file, 1, vars.to_vec())?;
    run.any_build = true;
    run.stop_at_crash = true;
    match run.play(client, act, with, false).await {
        Ok(_) => Ok(Verdict::Passes),
        Err(Failure::Rpc(e)) if e.data["step"].is_number() => Ok(Verdict::Fails {
            step: e.data["step"].as_u64().unwrap_or(0),
            why: e.message.lines().next().unwrap_or_default().to_string(),
        }),
        Err(other) => Err(other),
    }
}

pub struct Options<'a> {
    pub file: &'a Path,
    pub builds: &'a [String],
    pub build: Option<&'a str>,
    pub revs: &'a [String],
    pub vars: &'a [(String, String)],
}

/// A step of the run that installs an app: replayed after the build being tried, it would put another build in its place.
fn installs(steps: &str) -> Option<(usize, String)> {
    steps
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .find_map(|(i, line)| {
            let step: Value = serde_json::from_str(line).ok()?;
            let action = &step["params"];
            (step["method"] == "app" && action["action"] == "install").then(|| {
                (
                    i + 1,
                    action["path"].as_str().unwrap_or_default().to_string(),
                )
            })
        })
}

/// Finds the first of the builds, oldest first, that the saved run fails on. The first must pass and the last fail.
pub async fn run(
    client: &mut Client,
    act: &(dyn Fn(Value) -> Value + Sync),
    with: &(dyn Fn(Value) -> Value + Sync),
    o: Options<'_>,
    json: bool,
) -> Result<String, Failure> {
    if let Ok(steps) = std::fs::read_to_string(o.file)
        && let Some((n, path)) = installs(&steps)
    {
        return Err(local(format!(
            "step {n} of {} installs {path}, which would put it in place of the build being tried: delete that line, bisect installs each build itself",
            o.file.display()
        )));
    }
    let names: Vec<String> = match (o.build, o.builds.is_empty(), o.revs.is_empty()) {
        (None, false, true) => o.builds.to_vec(),
        (Some(_), true, false) => revisions(o.revs)?,
        (Some(_), ..) => {
            return Err(local(
                "with --build, give --revs (and no files); without it, give the builds as files"
                    .into(),
            ));
        }
        _ => {
            return Err(local(
                "bisect takes the builds, oldest first, as files, or `--build 'COMMAND {rev}' --revs A,B,C`".into(),
            ));
        }
    };
    if names.len() < 2 {
        return Err(local(
            "bisect needs at least two builds: one that passes the run and one that fails it"
                .into(),
        ));
    }
    let mut probes: Vec<Value> = Vec::new();
    let (mut lo, mut hi) = (0usize, names.len() - 1);
    if !try_build(client, act, with, &o, &names, lo, &mut probes).await? {
        return Err(local(format!(
            "the first build ({}) already fails the run, so there is no build to find: give an older build that passes it\n{}\n{}",
            names[lo],
            probes[0]["error"].as_str().unwrap_or_default(),
            summary(&probes)
        )));
    }
    if try_build(client, act, with, &o, &names, hi, &mut probes).await? {
        return Err(local(format!(
            "the last build ({}) passes the run, so there is nothing to find: give a build that fails it\n{}",
            names[hi],
            summary(&probes)
        )));
    }
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if try_build(client, act, with, &o, &names, mid, &mut probes).await? {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let failing = probes
        .iter()
        .find(|p| p["n"] == hi + 1)
        .cloned()
        .unwrap_or(Value::Null);
    if json {
        return Ok(json!({
            "ok": true,
            "first_failing": names[hi],
            "last_passing": names[lo],
            "step": failing["step"],
            "error": failing["error"],
            "probes": probes,
        })
        .to_string());
    }
    Ok(format!(
        "first failing build: {} (build {} of {}); the one before it, {}, passes\n{}\n{}",
        names[hi],
        hi + 1,
        names.len(),
        names[lo],
        failing["error"].as_str().unwrap_or_default(),
        summary(&probes)
    ))
}

fn summary(probes: &[Value]) -> String {
    let word = |p: &Value| {
        if p["ok"] == true {
            format!("{} passes", p["build"].as_str().unwrap_or_default())
        } else {
            format!(
                "{} fails at step {}",
                p["build"].as_str().unwrap_or_default(),
                p["step"]
            )
        }
    };
    format!(
        "tried {}: {}",
        phonedriver_core::render::plural(probes.len() as u64, "build"),
        probes.iter().map(word).collect::<Vec<_>>().join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_revision_is_a_name_git_takes_and_nothing_a_shell_would_read() {
        for good in ["a1b2c3d", "main", "release/1.2", "HEAD~3", "v0.1.8"] {
            assert!(revision(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "-x",
            "a b",
            "a;rm -rf x",
            "$(id)",
            "a`b`",
            "a&b",
            "a|b",
            "a\"b",
        ] {
            assert!(revision(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_run_that_installs_an_app_itself_is_named_by_its_step() {
        let steps = r#"{"method":"act","params":{"action":{"kind":"launch"}}}
{"method":"app","params":{"action":"install","path":"old.apk"}}"#;
        assert_eq!(installs(steps), Some((2, "old.apk".into())));
        assert_eq!(
            installs(r#"{"method":"app","params":{"action":"stop","app":"x"}}"#),
            None
        );
    }

    #[test]
    fn a_range_that_git_cannot_list_says_so() {
        let e = revisions(&["no-such-rev-1..no-such-rev-2".into()]).unwrap_err();
        assert!(e.message().contains("git cannot list"), "{}", e.message());
    }

    #[test]
    fn a_build_command_gives_the_file_its_last_line_names() {
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("app.apk");
        std::fs::write(&apk, b"x").unwrap();
        let said = format!("echo building {{rev}} && echo {}", apk.display());
        let got = built(&said, "abc123").unwrap();
        assert_eq!(got, apk);
        let e = built("echo nothing-here", "abc123").unwrap_err();
        assert!(
            e.message().contains("not a file or folder"),
            "{}",
            e.message()
        );
        let e = built("exit 3", "abc123").unwrap_err();
        assert!(
            e.message().contains("the build of abc123 failed"),
            "{}",
            e.message()
        );
    }
}
