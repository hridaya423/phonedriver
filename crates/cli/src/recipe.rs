//! `recipe` (decision D590): saved runs for common system flows, built into the binary or pulled from a git address a
//! person names, and held to steps that only drive the screen.

use std::path::{Path, PathBuf};

use phonedriver_core::render::plural;
use serde_json::Value;

use crate::variables;

const BUILT_IN: &[(&str, &str)] = &[
    (
        "android-chrome-url",
        include_str!("../../../recipes/android-chrome-url.steps"),
    ),
    (
        "android-contacts-new",
        include_str!("../../../recipes/android-contacts-new.steps"),
    ),
    (
        "android-settings-display",
        include_str!("../../../recipes/android-settings-display.steps"),
    ),
    (
        "android-settings-internet",
        include_str!("../../../recipes/android-settings-internet.steps"),
    ),
    (
        "ios-contacts-new",
        include_str!("../../../recipes/ios-contacts-new.steps"),
    ),
    (
        "ios-safari-url",
        include_str!("../../../recipes/ios-safari-url.steps"),
    ),
    (
        "ios-settings-about",
        include_str!("../../../recipes/ios-settings-about.steps"),
    ),
    (
        "ios-settings-display",
        include_str!("../../../recipes/ios-settings-display.steps"),
    ),
    ("open-url", include_str!("../../../recipes/open-url.steps")),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Recipe {
    pub name: String,
    /// `android`, `ios` or `any`.
    pub platform: String,
    pub title: String,
    pub proven: Vec<String>,
    pub vars: Vec<String>,
    pub text: String,
    /// The file of a pulled recipe; `None` for one built in.
    pub file: Option<PathBuf>,
}

const METHODS: [&str; 4] = ["act", "wait", "check", "shot"];
const FILE_MAX: u64 = 256 * 1024;
const PLAIN: [&str; 5] = [
    "LICENSE",
    "README",
    "NOTICE",
    ".gitignore",
    ".gitattributes",
];

/// A recipe from its text: the `#` lines at the top (a title, `platform:`, `proven:`), then steps that may only
/// drive the screen.
pub fn parse(name: &str, text: &str) -> Result<Recipe, String> {
    let (mut title, mut platform, mut proven) = (None, "any".to_string(), Vec::new());
    let mut steps: Vec<Value> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if let Some(said) = line.strip_prefix('#').map(str::trim) {
            if let Some(p) = said.strip_prefix("platform:").map(str::trim) {
                if !["android", "ios", "any"].contains(&p) {
                    return Err(format!(
                        "{name}: `platform: {p}` is not android, ios or any"
                    ));
                }
                platform = p.into();
            } else if let Some(on) = said.strip_prefix("proven:") {
                proven.push(on.trim().to_string());
            } else if title.is_none() && !said.is_empty() {
                title = Some(said.to_string());
            }
        } else if !line.is_empty() {
            let step: Value = serde_json::from_str(line)
                .map_err(|e| format!("{name}: line {} is not a step: {e}", i + 1))?;
            drives_only(&step).map_err(|why| format!("{name}: line {} {why}", i + 1))?;
            steps.push(step);
        }
    }
    if steps.is_empty() {
        return Err(format!("{name}: holds no step"));
    }
    let mut vars = std::collections::BTreeSet::new();
    for step in &steps {
        vars.extend(variables::names_in(step));
    }
    vars.remove(variables::RUN);
    Ok(Recipe {
        name: name.into(),
        platform,
        title: title.unwrap_or_default(),
        proven,
        vars: vars.into_iter().collect(),
        text: text.into(),
        file: None,
    })
}

/// A recipe may come from a stranger, so it reads nothing of this computer and changes nothing but the screen.
fn drives_only(step: &Value) -> Result<(), String> {
    match step["method"].as_str() {
        Some(m) if METHODS.contains(&m) => {}
        Some(m) => {
            return Err(format!(
                "is a `{m}` step: a recipe may only `act`, `wait`, `check` and `shot`"
            ));
        }
        None => return Err("is not a step a recipe can run: it has no `method`".into()),
    }
    if crate::matrix::holds_secret(step) {
        return Err(
            "types a secret: a recipe holds none; keep such a run in a file of your own".into(),
        );
    }
    if !step["device"].is_null() || !step["params"]["device"].is_null() {
        return Err("names a device: a recipe runs on the one you give it".into());
    }
    if step["params"]["action"]["grant"]
        .as_array()
        .is_some_and(|g| !g.is_empty())
    {
        return Err(
            "grants permissions: a recipe changes nothing but the screen; give them yourself with `apps grant`"
                .into(),
        );
    }
    if step["method"] == "shot" {
        crate::storeshots::shot_name(step["params"]["name"].as_str().unwrap_or_default())
            .map_err(|why| format!("takes a picture it cannot: {why}"))?;
    }
    if !step["expect"].is_null() || !step["params"]["expect"].is_null() {
        return Err("carries standing orders, which would answer dialogs for you".into());
    }
    Ok(())
}

fn valid(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['.', '-'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn folder(home: &Path) -> PathBuf {
    home.join("recipes")
}

fn steps_under(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if kind.is_dir() {
            steps_under(&entry.path(), &format!("{prefix}{name}/"), out);
        } else if let Some(stem) = name.strip_suffix(".steps").filter(|_| kind.is_file()) {
            out.push((format!("{prefix}{stem}"), entry.path()));
        }
    }
}

fn pulled_file(name: &str, file: &Path) -> Result<Recipe, String> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    Ok(Recipe {
        file: Some(file.to_path_buf()),
        ..parse(name, &text)?
    })
}

pub fn find(home: &Path, name: &str) -> Result<Recipe, String> {
    if let Some((n, text)) = BUILT_IN.iter().find(|(n, _)| *n == name) {
        return parse(n, text);
    }
    let parts: Vec<&str> = name.split('/').collect();
    if parts.len() > 1 && parts.iter().all(|p| valid(p)) {
        let mut file = folder(home);
        file.extend(&parts);
        file.as_mut_os_string().push(".steps");
        if file.is_file() {
            return pulled_file(name, &file);
        }
    }
    Err(format!(
        "no recipe `{name}`; `phonedriver recipe list` names them"
    ))
}

fn platform_word(platform: &str) -> &str {
    match platform {
        "android" => "Android",
        "ios" => "iOS",
        _ => "Android and iOS",
    }
}

fn line(r: &Recipe) -> String {
    let vars: String = r.vars.iter().map(|v| format!(" --var {v}=…")).collect();
    let proven = if r.proven.is_empty() {
        "not said".to_string()
    } else {
        r.proven.join("; ")
    };
    format!(
        "{}{vars} · {} · {} · proven: {proven}",
        r.name,
        platform_word(&r.platform),
        r.title
    )
}

pub fn list(home: &Path) -> String {
    let mut lines: Vec<String> = BUILT_IN
        .iter()
        .map(|(n, text)| match parse(n, text) {
            Ok(r) => line(&r),
            Err(why) => why,
        })
        .collect();
    let mut pulled = Vec::new();
    steps_under(&folder(home), "", &mut pulled);
    pulled.sort();
    for (name, file) in pulled {
        lines.push(match pulled_file(&name, &file) {
            Ok(r) => format!("{} · {}", line(&r), file.display()),
            Err(why) => format!("{why} · {}", file.display()),
        });
    }
    lines.push("run one with `phonedriver recipe run <name>`".into());
    lines.join("\n")
}

/// Whether a recipe is for the platform of the device with this id.
pub fn fits(recipe: &Recipe, device: &str) -> Result<(), String> {
    let id = device.rsplit('/').next().unwrap_or(device);
    let is = if id.starts_with("android:") {
        "android"
    } else if id.starts_with("ios:") || id.starts_with("sim:") {
        "ios"
    } else {
        return Ok(());
    };
    if recipe.platform == "any" || recipe.platform == is {
        return Ok(());
    }
    Err(format!(
        "recipe `{}` is for {}, and {device} runs {}; `phonedriver recipe list` names the ones for it",
        recipe.name,
        platform_word(&recipe.platform),
        platform_word(is)
    ))
}

fn address(url: &str) -> bool {
    ["https://", "ssh://", "file://"]
        .iter()
        .any(|s| url.starts_with(s))
        || url
            .strip_prefix("git@")
            .is_some_and(|rest| rest.contains(':') && !rest.contains(char::is_whitespace))
}

/// Every file under `dir` is a recipe or plain text; answers the recipes' names.
fn plain_only(dir: &Path, prefix: &str, recipes: &mut Vec<String>) -> Result<(), String> {
    let cannot = |e: std::io::Error| format!("cannot read what was cloned: {e}");
    for entry in std::fs::read_dir(dir).map_err(cannot)? {
        let entry = entry.map_err(cannot)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let shown = format!("{prefix}{name}");
        if prefix.is_empty() && name == ".git" {
            continue;
        }
        let kind = entry.file_type().map_err(cannot)?;
        if kind.is_dir() {
            plain_only(&entry.path(), &format!("{shown}/"), recipes)?;
            continue;
        }
        let ext = Path::new(&name).extension().and_then(|e| e.to_str());
        let allowed = matches!(ext, Some("steps" | "md" | "txt")) || PLAIN.contains(&name.as_str());
        if !kind.is_file() || !allowed {
            return Err(format!(
                "{shown} is not a recipe or plain text: a pulled set holds only .steps, .md, .txt and a licence"
            ));
        }
        if entry.metadata().map_err(cannot)?.len() > FILE_MAX {
            return Err(format!("{shown} is over 256 KB: no recipe is that large"));
        }
        let text = std::fs::read_to_string(entry.path())
            .ok()
            .filter(|t| !t.contains('\0'))
            .ok_or_else(|| format!("{shown} is not text"))?;
        if let Some(stem) = shown.strip_suffix(".steps") {
            parse(&shown, &text)?;
            recipes.push(stem.to_string());
        }
    }
    Ok(())
}

/// Clones the repository at `url`, and no other, into `<home>/recipes/<name>`, when it holds only recipes and text.
pub fn pull(home: &Path, url: &str, name: Option<&str>) -> Result<String, String> {
    if !address(url) {
        return Err(format!(
            "`{url}` is not a git address: give an https://, ssh://, git@host:path or file:// one"
        ));
    }
    let derived = url
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or_default()
        .trim_end_matches(".git");
    let name = name.unwrap_or(derived);
    if !valid(name) {
        return Err(format!(
            "`{name}` cannot name a folder: give the set a name with `--as NAME` (letters, digits, `.`, `_`, `-`)"
        ));
    }
    let root = folder(home);
    let dest = root.join(name);
    if dest.exists() {
        return Err(format!(
            "{} already holds a recipe set; delete that folder to pull it again, or give another name with `--as`",
            dest.display()
        ));
    }
    std::fs::create_dir_all(&root).map_err(|e| format!("cannot create {}: {e}", root.display()))?;
    let into = root.join(format!(".pulling-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&into);
    let taken = clone(url, &into).and_then(|()| {
        let mut recipes = Vec::new();
        plain_only(&into, "", &mut recipes)?;
        if recipes.is_empty() {
            return Err(format!("{url} holds no .steps file"));
        }
        recipes.sort();
        std::fs::remove_dir_all(into.join(".git"))
            .and_then(|()| std::fs::rename(&into, &dest))
            .map_err(|e| format!("cannot keep the set in {}: {e}", dest.display()))?;
        Ok(recipes)
    });
    let recipes = taken.inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&into);
    })?;
    let names: Vec<String> = recipes.iter().map(|r| format!("{name}/{r}")).collect();
    Ok(format!(
        "ok pulled {} from {url} into {}: {}\nread a recipe before you run it: it drives your device",
        plural(recipes.len() as u64, "recipe"),
        dest.display(),
        names.join(", ")
    ))
}

fn clone(url: &str, into: &Path) -> Result<(), String> {
    let done = std::process::Command::new("git")
        .args([
            "clone",
            "--quiet",
            "--depth",
            "1",
            "--no-tags",
            "-c",
            "core.symlinks=false",
            "--",
            url,
        ])
        .arg(into)
        .env("GIT_ALLOW_PROTOCOL", "https:ssh:file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run git, which `recipe pull` needs: {e}"))?;
    if done.status.success() {
        return Ok(());
    }
    Err(format!(
        "git could not clone {url}: {}",
        String::from_utf8_lossy(&done.stderr).trim()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(method: &str, params: &str) -> String {
        format!(r#"{{"method":"{method}","params":{params},"summary":"s"}}"#)
    }

    #[test]
    fn a_recipe_names_its_platform_its_blanks_and_where_it_was_proven() {
        let text = format!(
            "# Chrome opens an address\n# platform: android\n# proven: Android 17 (API 37), emulator\n{}\n",
            step("act", r#"{"action":{"kind":"open","url":"{{url}}"}}"#)
        );
        let r = parse("chrome", &text).unwrap();
        assert_eq!(r.title, "Chrome opens an address");
        assert_eq!(r.platform, "android");
        assert_eq!(r.proven, ["Android 17 (API 37), emulator"]);
        assert_eq!(r.vars, ["url"]);
        let bare = parse(
            "bare",
            &step("act", r#"{"action":{"kind":"press","key":"back"}}"#),
        )
        .unwrap();
        assert_eq!((bare.platform.as_str(), bare.proven.len()), ("any", 0));
        let wrong = parse("w", "# t\n# platform: windows\n").unwrap_err();
        assert!(wrong.contains("android, ios or any"), "{wrong}");
    }

    #[test]
    fn a_recipe_may_only_drive_the_screen_and_holds_no_secret() {
        let fine = [
            step(
                "act",
                r#"{"action":{"kind":"tap","target":{"text":"Display"}}}"#,
            ),
            step(
                "wait",
                r#"{"condition":{"appears":{"role":null,"text":"x"}}}"#,
            ),
            step("check", r#"{"target":{"text":"x"}}"#),
            step("shot", r#"{"name":"home"}"#),
            step(
                "act",
                r#"{"action":{"kind":"tap","target":{"id":"x","text":"Display"}}},"on":{"app":"com.apple.Preferences","over":false}"#,
            ),
            step("act", r#"{"action":{"kind":"launch","app":"x","grant":[]}}"#),
        ]
        .join("\n");
        assert!(parse("fine", &fine).is_ok(), "{:?}", parse("fine", &fine));
        let refused = [
            (step("shell", r#"{"command":"rm -rf /sdcard"}"#), "`shell`"),
            (
                step("files", r#"{"action":"push","local":"/etc/passwd"}"#),
                "`files`",
            ),
            (step("app", r#"{"action":"uninstall","app":"x"}"#), "`app`"),
            (step("setting", r#"{"key":"x","value":"1"}"#), "`setting`"),
            (
                step(
                    "act",
                    r#"{"action":{"kind":"type","text":"","secret":true,"secret_env":"PHONEDRIVER_SECRET_1"}}"#,
                ),
                "secret",
            ),
            (
                step(
                    "act",
                    r#"{"action":{"kind":"set","fields":[{"field":{"text":"P"},"value":"","secret_env":"PHONEDRIVER_SECRET_1"}]}}"#,
                ),
                "secret",
            ),
            (
                step(
                    "act",
                    r#"{"action":{"kind":"press","key":"back"},"device":"android:R58"}"#,
                ),
                "names a device",
            ),
            (
                step(
                    "act",
                    r#"{"action":{"kind":"launch","app":"x","grant":["photos"]}}"#,
                ),
                "grants",
            ),
            (
                step("shot", r#"{"name":"../../escaped"}"#),
                "not a name for a shot",
            ),
            ("not a step".into(), "line 1"),
        ];
        for (line, says) in refused {
            let why = parse("bad", &line).unwrap_err();
            assert!(why.contains(says), "{line}: {why}");
        }
    }

    #[test]
    fn every_built_in_recipe_reads_and_says_where_it_was_proven() {
        for (name, text) in BUILT_IN {
            let r = parse(name, text).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(!r.title.is_empty() && !r.proven.is_empty(), "{name}");
            assert!(
                r.platform == "any" || name.starts_with(&r.platform),
                "{name} says {}",
                r.platform
            );
        }
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../recipes");
        assert_eq!(
            std::fs::read_dir(folder).unwrap().count(),
            BUILT_IN.len(),
            "a file in recipes/ that the binary does not hold"
        );
    }

    #[test]
    fn a_recipe_for_one_platform_is_refused_on_the_other() {
        let r = parse(
            "a",
            &format!(
                "# t\n# platform: android\n{}",
                step("act", r#"{"action":{"kind":"press","key":"back"}}"#)
            ),
        )
        .unwrap();
        for id in [
            "android:emulator-5554",
            "mini/android:emulator-5554",
            "fake:1",
        ] {
            assert_eq!(fits(&r, id), Ok(()), "{id}");
        }
        for id in ["sim:E02F", "ios:0000", "mini/sim:E02F"] {
            let why = fits(&r, id).unwrap_err();
            assert!(why.contains("is for Android") && why.contains(id), "{why}");
        }
    }

    fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        for args in [
            &["init", "-q"][..],
            &["add", "-A"],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-qm",
                "recipes",
            ],
        ] {
            let done = std::process::Command::new("git")
                .current_dir(dir.path())
                .args(args)
                .status()
                .unwrap();
            assert!(done.success(), "git {args:?}");
        }
        dir
    }

    #[test]
    fn pull_takes_plain_recipes_and_text_from_the_address_named_and_refuses_anything_else() {
        let home = tempfile::tempdir().unwrap();
        let back = step("act", r#"{"action":{"kind":"press","key":"back"}}"#);
        let good = repo(&[
            ("back.steps", &format!("# Back\n{back}\n")),
            ("README.md", "text"),
        ]);
        let url = format!(
            "file://{}",
            good.path().display().to_string().replace('\\', "/")
        );
        let said = pull(home.path(), &url, Some("mine")).unwrap();
        assert!(
            said.contains("1 recipe") && said.contains("mine/back"),
            "{said}"
        );
        assert_eq!(find(home.path(), "mine/back").unwrap().title, "Back");
        assert!(
            list(home.path()).contains("mine/back"),
            "{}",
            list(home.path())
        );
        assert!(!home.path().join("recipes/mine/.git").exists());
        let again = pull(home.path(), &url, Some("mine")).unwrap_err();
        assert!(again.contains("already"), "{again}");
        for (files, says) in [
            (vec![("run.sh", "echo")], "run.sh"),
            (
                vec![("a.steps", r#"{"method":"shell","params":{"command":"id"}}"#)],
                "`shell`",
            ),
            (vec![("a.env", "locale=de-DE")], "a.env"),
        ] {
            let bad = repo(&files);
            let url = format!(
                "file://{}",
                bad.path().display().to_string().replace('\\', "/")
            );
            let why = pull(home.path(), &url, Some("bad")).unwrap_err();
            assert!(why.contains(says), "{why}");
            assert!(!home.path().join("recipes/bad").exists());
        }
        for url in ["--upload-pack=touch x", "ext::sh -c id", "-x"] {
            let why = pull(home.path(), url, Some("evil")).unwrap_err();
            assert!(why.contains("not a git address"), "{url}: {why}");
        }
        let left: Vec<_> = std::fs::read_dir(home.path().join("recipes"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["mine"]);
    }
}
