use super::*;

pub(super) const NOTHING_PINNED: &str = "nothing pinned; nothing to put back";

/// `internet` is `internet.steps` when no file has the bare name.
/// Pins the pairs of a run's `.env` file for the length of the run (decision D466). The reply is the line the replay
/// starts with.
pub(crate) async fn pin_for_a_run(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    file: &std::path::Path,
    pairs: &[(String, String)],
) -> Result<String, Failure> {
    let values: serde_json::Map<String, Value> =
        pairs.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    let r = client
        .call(
            "env",
            with(json!({"action": "set", "values": values, "scoped": true})),
        )
        .await;
    let r = match r {
        Ok(r) => r,
        Err(f) => {
            let after = match put_back_after_a_run(client, with).await {
                Ok(line) if line.ends_with(NOTHING_PINNED) => String::new(),
                Ok(line) | Err(line) => format!("\n{line}"),
            };
            return Err(Failure::Local(format!(
                "no step ran: {} could not be pinned: {}{after}",
                file.display(),
                f.message()
            )));
        }
    };
    let pinned: Vec<String> = r["pins"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            format!(
                "{}={}",
                p["key"].as_str().unwrap_or_default(),
                p["value"].as_str().unwrap_or_default()
            )
        })
        .chain(
            r["demo"]
                .as_bool()
                .filter(|d| *d)
                .map(|_| "demo=on".to_string()),
        )
        .collect();
    let left = r["left"]
        .as_str()
        .map(|l| format!("{l}\n"))
        .unwrap_or_default();
    Ok(format!(
        "{left}env {} pinned for this run, from {}",
        pinned.join(", "),
        file.display()
    ))
}

/// Puts the run's environment back. A daemon killed during the run is started again, because the record of what
/// to put back is a file (observed: `kill -9` of the daemon mid-run, decision D467).
pub(crate) async fn put_back_after_a_run(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
) -> Result<String, String> {
    let mut attempt = client.call("env", with(json!({"action": "restore"}))).await;
    for _ in 0..5 {
        let Err(f) = &attempt else { break };
        // Seen on Windows after the daemon was killed: a client that connects at once reaches its dying pipe
        // (`The pipe is being closed`), and a new daemon's agent is refused while the dead one's still holds
        // UiAutomation, for a few seconds.
        if !(f.daemon_gone() || f.message().contains("UiAutomation")) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        match Client::connect(client.session().to_string()).await {
            Ok(fresh) => {
                *client = fresh;
                attempt = client.call("env", with(json!({"action": "restore"}))).await;
            }
            Err(f) => attempt = Err(f),
        }
    }
    attempt
        .map(|r| {
            format!(
                "env {}",
                r["line"]
                    .as_str()
                    .unwrap_or_default()
                    .trim_start_matches("ok ")
            )
        })
        .map_err(|f| {
            format!(
                "env is still pinned: {}; `phonedriver env restore` tries again",
                f.message()
            )
        })
}

/// A replay's answer with the lines about its environment: before the steps what was pinned, after them what was
/// put back, and on a failure a note that adds to its message.
pub(crate) fn with_env_lines(
    played: Result<String, Failure>,
    pin: &str,
    back: Result<String, String>,
    json: bool,
) -> Result<String, Failure> {
    let after = match &back {
        Ok(line) | Err(line) => line.clone(),
    };
    match played {
        Ok(out) if json => {
            let mut v: Value =
                serde_json::from_str(&out).unwrap_or_else(|_| json!({"replay": out}));
            v["env"] = json!({"pinned": pin, "after": after, "put_back": back.is_ok()});
            Ok(v.to_string())
        }
        Ok(out) => Ok(format!("{pin}\n{out}\n{after}")),
        Err(Failure::Local(m)) => Err(Failure::Local(format!("{m}\n{after}"))),
        Err(report @ Failure::Report(_)) => Err(report),
        Err(Failure::Rpc(mut e)) => {
            e.message = format!("{}\n{after}", e.message);
            Err(Failure::Rpc(e))
        }
    }
}

/// `env`: what is pinned, `set` pins, `restore` puts back.
pub(super) async fn env_verb(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    action: Option<String>,
    pairs: Vec<String>,
    from: Option<PathBuf>,
    save: Option<PathBuf>,
    json_out: bool,
) -> Result<String, Failure> {
    let local = |m: String| Failure::Local(m);
    let params = match action.as_deref() {
        None | Some("restore") if !pairs.is_empty() || from.is_some() || save.is_some() => {
            return Err(local(format!(
                "pairs, --from and --save go with `set`: phonedriver env set {}",
                pairs.first().map_or("theme=dark", String::as_str)
            )));
        }
        None => json!({}),
        Some("restore") => json!({"action": "restore"}),
        _ => {
            let mut all: Vec<(String, String)> = match &from {
                Some(file) => crate::envfile::read(file).map_err(local)?,
                None => Vec::new(),
            };
            for pair in &pairs {
                let (key, value) = phonedriver_core::env::parse(pair).map_err(local)?;
                all.retain(|(k, _)| *k != key);
                all.push((key, value));
            }
            if all.is_empty() {
                return Err(local(format!(
                    "env set needs pairs, such as {}",
                    phonedriver_core::env::WORDS
                )));
            }
            if let Some(file) = &save {
                crate::envfile::write(file, &all).map_err(local)?;
            }
            let values: serde_json::Map<String, Value> =
                all.into_iter().map(|(k, v)| (k, json!(v))).collect();
            json!({"action": "set", "values": values})
        }
    };
    let r = client.call("env", with(params)).await?;
    if json_out {
        return Ok(r.to_string());
    }
    let line = r["line"].as_str().unwrap_or_default().to_string();
    Ok(match &save {
        Some(file) if action.as_deref() == Some("set") => {
            format!(
                "{line}\nsaved {}: `replay` pins it beside the steps of the same name",
                file.display()
            )
        }
        _ => line,
    })
}

/// A replay's answer with the line about the interruptions of `--chaos`: after a good run what it survived, after a
/// failure the interruptions that came before the step that broke.
pub(super) fn with_chaos_line(
    played: Result<String, Failure>,
    run: &Replay,
    json: bool,
) -> Result<String, Failure> {
    let Some(chaos) = &run.chaos else {
        return played;
    };
    let line = chaos.said();
    match played {
        Ok(out) if json => {
            let mut v: Value =
                serde_json::from_str(&out).unwrap_or_else(|_| json!({"replay": out}));
            v["chaos"] = json!(line);
            Ok(v.to_string())
        }
        Ok(out) => Ok(format!("{out}\n{line}")),
        Err(Failure::Local(m)) => Err(Failure::Local(format!("{m}\n{line}"))),
        Err(report @ Failure::Report(_)) => Err(report),
        Err(Failure::Rpc(mut e)) => {
            e.message = format!("{}\n{line}", e.message);
            Err(Failure::Rpc(e))
        }
    }
}
