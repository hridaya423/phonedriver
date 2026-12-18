//! `phonedriver.toml`: the machines that have devices, and how to reach each (decision D406).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const FILE: &str = "phonedriver.toml";

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Shell {
    Sh,
    Cmd,
    Powershell,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub ssh: String,
    pub binary: Option<String>,
    pub home: Option<String>,
    pub adb_server: Option<String>,
    pub sdk: Option<String>,
    pub shell: Option<Shell>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    #[serde(default)]
    pub hosts: BTreeMap<String, Host>,
}

pub fn is_host_name(name: &str) -> bool {
    !name.is_empty()
        && name != "local"
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn plain(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_-./:\\~@%+=,".contains(c)
}

fn checked(host: &str, field: &str, value: &str, spaces: bool) -> Result<(), String> {
    if value.is_empty() {
        return Err(format!("host {host}: `{field}` is empty"));
    }
    match value.chars().find(|&c| !(plain(c) || spaces && c == ' ')) {
        None => Ok(()),
        Some(c) => Err(format!(
            "host {host}: `{field}` holds {c:?}, which is not allowed: it is sent to {host} as part of a command line, so it may hold letters, digits, spaces (with `shell` set) and _ - . / : \\ ~ @ % + = ,"
        )),
    }
}

pub fn parse(text: &str) -> Result<File, String> {
    let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
    for (name, host) in &file.hosts {
        if !is_host_name(name) {
            return Err(format!(
                "host name {name:?}: use letters, digits, `_` or `-`, and not `local`"
            ));
        }
        if host.ssh.is_empty()
            || host.ssh.starts_with('-')
            || host.ssh.contains(char::is_whitespace)
        {
            return Err(format!(
                "host {name}: `ssh` must be a destination such as user@host or a name from ~/.ssh/config, with no spaces and not starting with `-`"
            ));
        }
        let spaces = host.shell.is_some();
        for (field, value) in [
            ("binary", &host.binary),
            ("home", &host.home),
            ("adb_server", &host.adb_server),
            ("sdk", &host.sdk),
        ] {
            if let Some(v) = value {
                checked(name, field, v, spaces).map_err(|e| {
                    if e.contains("' '") {
                        format!(
                            "{e}; set `shell` to say how {name}'s shell quotes a path with a space"
                        )
                    } else {
                        e
                    }
                })?;
            }
        }
    }
    Ok(file)
}

/// The nearest `phonedriver.toml` from `from` upward, else the one in phonedriver's home.
pub fn find(from: &Path, home: &Path) -> Option<PathBuf> {
    from.ancestors()
        .map(|d| d.join(FILE))
        .chain(std::iter::once(home.join(FILE)))
        .find(|p| p.is_file())
}

impl Host {
    pub fn binary(&self) -> &str {
        self.binary.as_deref().unwrap_or("phonedriver")
    }

    fn envs(&self) -> Vec<(&'static str, &str)> {
        [
            ("PHONEDRIVER_HOME", self.home.as_deref()),
            ("ADB_SERVER_SOCKET", self.adb_server.as_deref()),
            ("ANDROID_HOME", self.sdk.as_deref()),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k, v)))
        .collect()
    }

    /// The command ssh runs on the host. With no spaces in it there is no quoting, so cmd, PowerShell and a POSIX shell
    /// read it the same; the environment travels as arguments because `VAR=x command` is a different thing in each.
    pub fn remote_command(&self) -> String {
        let quote = |text: &str| match (self.shell, text.contains(' ')) {
            (None, _) | (_, false) => text.to_string(),
            (Some(Shell::Sh), true) => format!("'{text}'"),
            (Some(Shell::Cmd | Shell::Powershell), true) => format!("\"{text}\""),
        };
        let mut out = String::new();
        if self.shell == Some(Shell::Powershell) && self.binary().contains(' ') {
            out.push_str("& ");
        }
        out.push_str(&quote(self.binary()));
        out.push_str(" daemon --stdio");
        for (key, value) in self.envs() {
            out.push_str(" --env ");
            out.push_str(&quote(&format!("{key}={value}")));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_could_make_ssh_or_the_host_run_something_else_is_refused() {
        for (field, bad) in [
            ("ssh", "-oProxyCommand=evil"),
            ("ssh", "a b"),
            ("binary", "phonedriver; rm -rf ~"),
            ("home", "$(whoami)"),
            ("sdk", "x`y`"),
        ] {
            let text = if field == "ssh" {
                format!("[hosts.h]\nssh = {bad:?}\n")
            } else {
                format!("[hosts.h]\nssh = \"h\"\n{field} = {bad:?}\nshell = \"sh\"\n")
            };
            assert!(parse(&text).is_err(), "{field} = {bad}");
        }
    }
}
