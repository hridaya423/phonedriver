//! `profile` and `replay --profile`: a lane of an Android device with a user of its own, so one app runs under two
//! accounts on one device (decisions D615 to D624).

use serde_json::{Value, json};

use crate::client::{Client, Failure};
use crate::scene::Cast;

#[derive(Debug, Clone, clap::Subcommand)]
pub enum ProfileCommand {
    /// Make a profile for the lane `--device` names, such as `emulator-5554+b`, and install the apps into it: a clone
    /// of the main user (Android 13 and later), of which a device holds one. `release` removes it and everything
    /// in it.
    New {
        /// A package installed on the device to install into the profile too; repeat it for more.
        #[arg(long = "app", value_name = "PACKAGE", required = true)]
        apps: Vec<String>,
        /// Make it on a physical phone, which adds an Android user to someone's phone. Not proven on one.
        #[arg(long)]
        on_phone: bool,
    },
    /// Remove the lane's profile and everything in it.
    Rm,
}

pub(crate) async fn verb(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    command: ProfileCommand,
    as_json: bool,
) -> Result<String, Failure> {
    let params = match &command {
        ProfileCommand::New { apps, on_phone } => {
            json!({"action": "new", "apps": apps, "on_phone": on_phone})
        }
        ProfileCommand::Rm => json!({"action": "rm"}),
    };
    let r = client.call("profile", with(params)).await?;
    if as_json {
        return Ok(r.to_string());
    }
    let device = r["device"].as_str().unwrap_or_default();
    Ok(match command {
        ProfileCommand::New { .. } => {
            let apps: Vec<&str> = r["apps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let how = if r["made"] == true {
                let kind = if r["managed"] == true {
                    "work"
                } else {
                    "clone"
                };
                format!(
                    "{device} runs as Android user {}, a {kind} profile made now ({}), with {}",
                    r["user"],
                    r["name"].as_str().unwrap_or_default(),
                    apps.join(", ")
                )
            } else {
                format!(
                    "{device} already runs as Android user {} ({}); it has {}",
                    r["user"],
                    r["name"].as_str().unwrap_or_default(),
                    apps.join(", ")
                )
            };
            format!("ok {how} · `phonedriver release` removes it and its data")
        }
        ProfileCommand::Rm => match r["removed"].as_u64() {
            Some(user) => format!("ok removed Android user {user} of {device} and its data"),
            None => format!("ok {device} has no profile of phonedriver's; nothing was removed"),
        },
    })
}

/// What a release or a stop of the daemon says of the profiles it removed, and of those still on a device.
pub(crate) fn ended(reply: &Value) -> (Vec<String>, Vec<String>) {
    let entries = |field: &str| reply[field].as_array().cloned().unwrap_or_default();
    let removed = entries("profiles_removed")
        .iter()
        .map(|p| {
            format!(
                "removed Android user {} of {} and its data",
                p["user"],
                p["device"].as_str().unwrap_or_default()
            )
        })
        .collect();
    let left = entries("profiles_left")
        .iter()
        .map(|p| {
            let device = p["device"].as_str().unwrap_or_default();
            let who = match p["user"].as_u64() {
                Some(user) => format!("Android user {user} of {device} is still on the device"),
                None => format!("a profile may be left on {device}"),
            };
            format!(
                "{who}: {}; `phonedriver profile rm --device {device}` tries again",
                p["error"].as_str().unwrap_or_default()
            )
        })
        .collect();
    (removed, left)
}

/// `--profile bob=com.example.chat,com.example.pay`.
pub(crate) fn parse(text: &str) -> Result<(String, Vec<String>), String> {
    let wrong = || "expected NAME=PACKAGE[,PACKAGE], NAME being a person `--as` binds".to_string();
    let (name, apps) = text.split_once('=').ok_or_else(wrong)?;
    let apps: Vec<String> = apps
        .split(',')
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(str::to_string)
        .collect();
    if !crate::scene::is_name(name) || apps.is_empty() {
        return Err(wrong());
    }
    Ok((name.into(), apps))
}

/// A profile a replay made, to be removed when the run ends.
struct Made {
    name: String,
    device: Value,
    user: u64,
}

/// The profiles of one replay of a scene.
#[derive(Default)]
pub(crate) struct ForARun {
    made: Vec<Made>,
    lines: Vec<String>,
}

/// Makes each person's profile before the scene's first step. When one cannot be made, those made before it are
/// removed and nothing runs.
pub(crate) async fn for_a_run(
    cast: &Cast,
    wanted: &[(String, Vec<String>)],
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
) -> Result<ForARun, Failure> {
    let mut run = ForARun::default();
    for (name, apps) in wanted {
        let mut params =
            with(json!({"action": "new", "apps": apps, "on_phone": false, "scoped": true}));
        params["device"] = cast.of(name);
        match client.call("profile", params).await {
            Ok(r) => {
                let user = r["user"].as_u64().unwrap_or_default();
                if r["made"] == true {
                    run.lines.push(format!(
                        "{name} runs as Android user {user}, a profile made for this run"
                    ));
                    run.made.push(Made {
                        name: name.clone(),
                        device: cast.of(name),
                        user,
                    });
                } else {
                    run.lines.push(format!(
                        "{name} runs as Android user {user}, a profile it had before this run and keeps"
                    ));
                }
            }
            Err(mut e) => {
                let (_, left) = run.end(client, with).await;
                if let Failure::Rpc(error) = &mut e {
                    error.message = format!("--profile {name}: {}", error.message);
                    for line in left {
                        error.message = format!("{}\n{line}", error.message);
                    }
                }
                return Err(e);
            }
        }
    }
    Ok(run)
}

impl ForARun {
    /// Removes what this run made: a line for each removed, and one for each still there.
    async fn end(
        &self,
        client: &mut Client,
        with: &(dyn Fn(Value) -> Value + Sync),
    ) -> (Vec<String>, Vec<String>) {
        let (mut removed, mut left) = (Vec::new(), Vec::new());
        for made in &self.made {
            let mut params = with(json!({"action": "rm"}));
            params["device"] = made.device.clone();
            match client.call("profile", params).await {
                Ok(_) => removed.push(format!("removed Android user {} of {}", made.user, made.name)),
                Err(e) => left.push(format!(
                    "Android user {} of {} is still on the device: {}; `phonedriver profile rm --device {}` tries again",
                    made.user,
                    made.name,
                    e.message(),
                    made.device.as_str().unwrap_or_default()
                )),
            }
        }
        (removed, left)
    }

    /// Removes the profiles and puts their lines around the replay's answer. A profile left behind fails the run.
    pub(crate) async fn finish(
        self,
        played: Result<String, Failure>,
        client: &mut Client,
        with: &(dyn Fn(Value) -> Value + Sync),
        as_json: bool,
    ) -> Result<String, Failure> {
        let (removed, left) = self.end(client, with).await;
        let before = self.lines.join("\n");
        let after = removed
            .iter()
            .chain(&left)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        match played {
            Ok(out) if left.is_empty() && as_json => {
                let mut v: Value =
                    serde_json::from_str(&out).unwrap_or_else(|_| json!({"replay": out}));
                v["profiles"] = json!({"made": self.lines, "removed": removed});
                Ok(v.to_string())
            }
            Ok(out) if left.is_empty() => Ok(format!("{before}\n{out}\n{after}")),
            Ok(out) => Err(Failure::Local(format!("{before}\n{out}\n{after}"))),
            Err(Failure::Local(m)) => Err(Failure::Local(format!("{m}\n{after}"))),
            Err(report @ Failure::Report(_)) => Err(report),
            Err(Failure::Rpc(mut e)) => {
                e.message = format!("{}\n{after}", e.message);
                Err(Failure::Rpc(e))
            }
        }
    }
}
