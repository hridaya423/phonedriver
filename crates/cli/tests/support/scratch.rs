use std::ffi::OsString;
use std::path::Path;

/// The environment of a test that runs `init`, `start` or anything else that writes an agent's config: every
/// variable a config path is read from points into `dir`, and `PHONEDRIVER_SCRATCH_ROOT` makes the writer refuse a
/// path outside it, so a variable this list misses fails the test and does not write a person's real file. Twice on
/// 2026-12-01 a run on win-pc wrote the owner's own VS Code and Codex configs.
pub fn env(dir: &Path) -> Vec<(&'static str, OsString)> {
    vec![
        ("HOME", dir.into()),
        ("USERPROFILE", dir.into()),
        ("APPDATA", dir.join("appdata").into()),
        ("LOCALAPPDATA", dir.join("local").into()),
        ("CODEX_HOME", dir.join("codex").into()),
        ("XDG_CONFIG_HOME", dir.join("config").into()),
        ("PHONEDRIVER_SCRATCH_ROOT", dir.into()),
    ]
}

/// The folders VS Code keeps its user settings in on each system, made under `dir`'s scratch environment.
pub fn with_vs_code(dir: &Path) {
    for user in [
        dir.join("appdata/Code/User"),
        dir.join("config/Code/User"),
        dir.join("Library/Application Support/Code/User"),
    ] {
        std::fs::create_dir_all(user).unwrap();
    }
}
