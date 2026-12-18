//! Android Virtual Devices on this machine: which exist, and where the `emulator` program that starts them is.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Avd {
    pub name: String,
    /// The API level of its system image, as its `.ini` gives it: `37.0`, `26`.
    pub api: Option<String>,
}

fn user_home(env: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    env("HOME")
        .or_else(|| env("USERPROFILE"))
        .map(PathBuf::from)
}

/// The folder the AVDs are in: `ANDROID_AVD_HOME`, else `avd` under `ANDROID_USER_HOME`, else `.android/avd`
/// under the user's home.
pub fn home(env: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(dir) = env("ANDROID_AVD_HOME") {
        return Some(dir.into());
    }
    if let Some(dir) = env("ANDROID_USER_HOME") {
        return Some(PathBuf::from(dir).join("avd"));
    }
    Some(user_home(env)?.join(".android").join("avd"))
}

/// The AVDs in `home`, newest system first, from each `<name>.ini` and its `target=android-37.0` line.
pub fn list(home: &Path) -> Vec<Avd> {
    let level = |a: &Avd| -> Vec<u32> {
        a.api
            .iter()
            .flat_map(|api| api.split('.'))
            .filter_map(|n| n.parse().ok())
            .collect()
    };
    let mut avds: Vec<Avd> = std::fs::read_dir(home)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "ini"))
        .filter_map(|path| {
            let name = path.file_stem()?.to_str()?.to_string();
            let ini = std::fs::read_to_string(&path).ok()?;
            let api = ini
                .lines()
                .find_map(|l| l.trim().strip_prefix("target=android-"))
                .map(str::to_string);
            Some(Avd { name, api })
        })
        .collect();
    avds.sort_by(|a, b| level(b).cmp(&level(a)).then_with(|| a.name.cmp(&b.name)));
    avds
}

/// The `emulator` program: in the SDK the environment names (`ANDROID_HOME`, then `ANDROID_SDK_ROOT`), else in the
/// SDK where Android Studio installs it, else on the `PATH`.
pub fn emulator(env: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    sdk_tool(env, "emulator", "emulator")
}

/// The `adb` program, looked for where `emulator` is, then the copy `phonedriver` downloaded into `home`.
pub fn adb(env: &dyn Fn(&str) -> Option<OsString>, home: &Path) -> Option<PathBuf> {
    sdk_tool(env, "platform-tools", "adb")
        .or_else(|| Some(crate::platform_tools::adb(home)).filter(|p| p.is_file()))
}

fn sdk_tool(env: &dyn Fn(&str) -> Option<OsString>, folder: &str, name: &str) -> Option<PathBuf> {
    let program = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let studio = if cfg!(target_os = "macos") {
        user_home(env).map(|h| h.join("Library/Android/sdk"))
    } else if cfg!(windows) {
        env("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Android").join("Sdk"))
    } else {
        user_home(env).map(|h| h.join("Android/Sdk"))
    };
    let sdks = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .into_iter()
        .filter_map(env)
        .map(PathBuf::from)
        .chain(studio)
        .map(|sdk| sdk.join(folder));
    let path = env("PATH");
    let on_path = path.iter().flat_map(std::env::split_paths);
    sdks.chain(on_path)
        .map(|dir| dir.join(&program))
        .find(|p| p.is_file())
}
