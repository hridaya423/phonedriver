//! `phonedriver farm up`, `down` and `status` (decision D408).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Value, json};

use super::config;
use crate::client::{Client, Failure};
use crate::daemon::socket;

const SESSION: &str = "farm";

fn rows(table: Vec<Vec<String>>) -> String {
    let width = |c: usize| {
        table
            .iter()
            .filter_map(|r| r.get(c))
            .map(|cell| cell.chars().count())
            .max()
            .unwrap_or(0)
    };
    let (name, state) = (width(0), width(1));
    table
        .iter()
        .map(|r| {
            let mut line = format!("{:<name$}  {:<state$}", r[0], r[1]);
            for cell in &r[2..] {
                line.push_str("  ");
                line.push_str(cell);
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn devices(n: Option<u64>) -> String {
    match n {
        Some(1) => "1 device".into(),
        Some(n) => format!("{n} devices"),
        None => "devices not listed".into(),
    }
}

/// The lines `up` prints, and whether every host came up.
pub fn up_text(reply: &Value, config: &Path) -> (String, bool) {
    let hosts = reply["hosts"].as_array().cloned().unwrap_or_default();
    let all_up = hosts.iter().all(|h| h["state"] == "up");
    let table = hosts
        .iter()
        .map(|h| {
            let name = h["host"].as_str().unwrap_or_default().to_string();
            if h["state"] == "up" {
                vec![
                    name,
                    "up".into(),
                    h["version"].as_str().unwrap_or_default().to_string(),
                    match h["devices_why"].as_str() {
                        Some(why) => format!("devices not listed: {why}"),
                        None => devices(h["devices"].as_u64()),
                    },
                ]
            } else {
                vec![
                    name,
                    "down".into(),
                    h["why"].as_str().unwrap_or_default().to_string(),
                ]
            }
        })
        .collect();
    let seconds = reply["ms"].as_u64().unwrap_or_default() as f64 / 1000.0;
    let up = hosts.iter().filter(|h| h["state"] == "up").count();
    (
        format!(
            "{up} of {} hosts up in {seconds:.1} s ({})\n{}",
            hosts.len(),
            config.display(),
            rows(table)
        ),
        all_up,
    )
}

fn span(secs: u64) -> String {
    match secs {
        s if s < 90 => format!("{s} s"),
        s if s < 5400 => format!("{} min", s / 60),
        s => format!("{} h", s / 3600),
    }
}

/// The lines `status` prints; nothing is up when no host is listed.
pub fn status_text(reply: &Value) -> Option<String> {
    let hosts = reply["hosts"].as_array().filter(|h| !h.is_empty())?;
    let table = hosts
        .iter()
        .map(|h| {
            let name = h["host"].as_str().unwrap_or_default().to_string();
            let for_s = span(h["for_s"].as_u64().unwrap_or_default());
            if h["state"] == "up" {
                vec![
                    name,
                    "up".into(),
                    h["version"].as_str().unwrap_or_default().to_string(),
                    devices(h["devices"].as_u64()),
                    format!("up for {for_s}"),
                    format!("{} open", h["channels"]),
                ]
            } else {
                vec![
                    name,
                    h["state"].as_str().unwrap_or("down").to_string(),
                    format!(
                        "for {for_s}, {} reconnects tried: {}",
                        h["reconnects"],
                        h["why"].as_str().unwrap_or_default()
                    ),
                ]
            }
        })
        .collect();
    let config = reply["config"].as_str().filter(|c| !c.is_empty());
    Some(match config {
        Some(c) => format!("from {c}\n{}", rows(table)),
        None => rows(table),
    })
}

fn runtime() -> Result<tokio::runtime::Runtime, ExitCode> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| {
            eprintln!("error: cannot start the async runtime");
            ExitCode::from(1)
        })
}

fn fail(f: &Failure) -> ExitCode {
    eprintln!("error: {}", f.message());
    if let Some(hint) = f.hint() {
        eprintln!("hint: {hint}");
    }
    ExitCode::from(f.exit_code())
}

fn read(config: Option<PathBuf>) -> Result<(PathBuf, config::File), String> {
    let path = match config {
        Some(p) => p,
        None => {
            let here = std::env::current_dir().unwrap_or_default();
            config::find(&here, &socket::home()).ok_or_else(|| {
                format!(
                    "no {} here or above, and none in {}: write one naming your hosts (docs/reference.md, \"The phone farm\"), or pass --config",
                    config::FILE,
                    socket::home().display()
                )
            })?
        }
    };
    let path = std::path::absolute(&path).unwrap_or(path);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let file = config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if file.hosts.is_empty() {
        return Err(format!(
            "{} names no host: add a [hosts.<name>] table",
            path.display()
        ));
    }
    Ok((path, file))
}

pub fn up(config: Option<PathBuf>) -> ExitCode {
    let (path, file) = match read(config) {
        Ok(read) => read,
        Err(why) => {
            eprintln!("error: {why}");
            return ExitCode::from(1);
        }
    };
    let Ok(rt) = runtime() else {
        return ExitCode::from(1);
    };
    rt.block_on(Box::pin(async {
        let mut client = match Client::connect(SESSION.into()).await {
            Ok(c) => c,
            Err(f) => return fail(&f),
        };
        let params = json!({"hosts": file.hosts, "config": path.display().to_string()});
        match client.call("farm_up", params).await {
            Ok(reply) => {
                let (text, all_up) = up_text(&reply, &path);
                println!("{text}");
                ExitCode::from(u8::from(!all_up))
            }
            Err(f) => fail(&f),
        }
    }))
}

async fn running() -> Result<Client, Failure> {
    Client::connect_to_as(&socket::socket_path(), SESSION, "cli").await
}

pub fn down() -> ExitCode {
    let Ok(rt) = runtime() else {
        return ExitCode::from(1);
    };
    rt.block_on(Box::pin(async {
        let Ok(mut client) = running().await else {
            println!("the farm is not up: no daemon is running");
            return ExitCode::SUCCESS;
        };
        match client.call("farm_down", json!({})).await {
            Ok(reply) => {
                match reply["closed"].as_u64().unwrap_or_default() {
                    0 => println!("the farm is not up"),
                    1 => println!("closed the link to 1 host"),
                    n => println!("closed the links to {n} hosts"),
                }
                ExitCode::SUCCESS
            }
            Err(f) => fail(&f),
        }
    }))
}

pub fn status() -> ExitCode {
    let Ok(rt) = runtime() else {
        return ExitCode::from(1);
    };
    rt.block_on(Box::pin(async {
        let Ok(mut client) = running().await else {
            println!("the farm is not up: no daemon is running; run `phonedriver farm up`");
            return ExitCode::from(1);
        };
        match client.call("farm_status", json!({})).await {
            Ok(reply) => match status_text(&reply) {
                Some(text) => {
                    println!("{text}");
                    let all_up = reply["hosts"]
                        .as_array()
                        .is_some_and(|h| h.iter().all(|h| h["state"] == "up"));
                    ExitCode::from(u8::from(!all_up))
                }
                None => {
                    println!("the farm is not up; run `phonedriver farm up`");
                    ExitCode::from(1)
                }
            },
            Err(f) => fail(&f),
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn up_says_each_host_and_refuses_to_call_a_partial_farm_up() {
        let reply = json!({"ms": 1800, "hosts": [
            {"host": "winbox", "state": "up", "version": "0.2.0", "devices": 2},
            {"host": "minibox", "state": "down", "why": "phonedriver on minibox is 0.1.9 and this machine runs 0.2.0: install 0.2.0 on minibox"}]});
        let (text, all_up) = up_text(&reply, Path::new("phonedriver.toml"));
        assert!(!all_up);
        assert_eq!(
            text,
            "1 of 2 hosts up in 1.8 s (phonedriver.toml)\nwinbox   up    0.2.0  2 devices\nminibox  down  phonedriver on minibox is 0.1.9 and this machine runs 0.2.0: install 0.2.0 on minibox"
        );
    }

    #[test]
    fn status_says_how_long_a_host_has_been_up_or_down_and_why() {
        let reply = json!({"config": "/p/phonedriver.toml", "hosts": [
            {"host": "winbox", "state": "up", "version": "0.2.0", "devices": 1, "for_s": 12, "channels": 2},
            {"host": "minibox", "state": "down", "for_s": 300, "reconnects": 3, "why": "ssh to mini ended: Connection refused"}]});
        assert_eq!(
            status_text(&reply).unwrap(),
            "from /p/phonedriver.toml\nwinbox   up    0.2.0  1 device  up for 12 s  2 open\nminibox  down  for 5 min, 3 reconnects tried: ssh to mini ended: Connection refused"
        );
        assert_eq!(status_text(&json!({"hosts": []})), None);
    }
}
