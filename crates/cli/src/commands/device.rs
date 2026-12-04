use super::*;

pub(super) async fn device_verb(
    client: &mut Client,
    verb: Verb,
    g: &Globals,
) -> Result<String, Failure> {
    let with = |params: Value| on_device(g, params);
    match verb {
        Verb::Devices => {
            let result = client.call("devices", json!({"device": g.device})).await?;
            if let Some(id) = &g.device {
                let listed = listed_names(&result);
                let listed: Vec<&str> = listed.iter().map(String::as_str).collect();
                with_default_device(String::new(), Some(id), &listed)?;
            }
            if g.json {
                return Ok(result.to_string());
            }
            let hiding = client.call("hidden", json!({})).await?;
            let hidden = hiding["count"].as_u64().unwrap_or(0);
            // What could be started is found by asking each running emulator its AVD name, the hidden ones too.
            let mut out = if result.as_array().is_some_and(Vec::is_empty) {
                if hidden > 0 {
                    "no devices".into()
                } else {
                    no_devices(&client.call("boot", json!({})).await?)
                }
            } else {
                let listed = listed_names(&result);
                let listed: Vec<&str> = listed.iter().map(String::as_str).collect();
                let saved = match &g.device {
                    Some(_) => None,
                    None => crate::start::remembered(&socket::home()),
                };
                with_default_device(
                    device_table(&result, saved.as_deref()),
                    g.device.as_deref(),
                    &listed,
                )?
            };
            if hidden > 0 {
                out.push_str(&format!(
                    "\n{hidden} {} hidden by the device list",
                    if hidden == 1 { "device" } else { "devices" }
                ));
                if let Some(n @ 1..) = hiding["unanswered"].as_u64() {
                    out.push_str(&format!(
                        " ({n} because it did not answer, so the list could not read its serial)"
                    ));
                }
            }
            Ok(out)
        }
        Verb::Boot(BootVerb { name }) => {
            let result = client.call("boot", json!({"name": name})).await?;
            Ok(if g.json {
                result.to_string()
            } else {
                show_boot(&result)
            })
        }
        Verb::Checkpoint(CheckpointVerb { args, app }) => {
            let (action, name) = match args.as_slice() {
                [one] if one == "list" => ("list", None),
                [first, name] if first == "rm" => ("rm", Some(name.clone())),
                [first, name] if first == "rewind" => ("rewind", Some(name.clone())),
                [first, name] if first == "save" => ("save", Some(name.clone())),
                [name] if !["rm", "rewind", "save"].contains(&name.as_str()) => {
                    ("save", Some(name.clone()))
                }
                _ => {
                    return Err(Failure::Local(
                        "checkpoint takes a name to save, `save <name>`, `rewind <name>`, `list`, or `rm <name>`".into(),
                    ));
                }
            };
            if action == "rewind" && app.is_some() {
                return Err(Failure::Local(
                    "`checkpoint rewind` puts back what the checkpoint holds: leave `--app` out"
                        .into(),
                ));
            }
            let r = client
                .call(
                    "checkpoint",
                    with(json!({"action": action, "name": name, "app": app})),
                )
                .await?;
            if action == "rewind" {
                return show_action(&r, g.json);
            }
            if g.json {
                return Ok(r.to_string());
            }
            Ok(match action {
                "list" => show_checkpoints(&r),
                _ => format!("ok {}", r["summary"].as_str().unwrap_or_default()),
            })
        }
        Verb::Fork(ForkVerb { args, n, stop, all }) => {
            let (method, params) = match args.split_first() {
                Some((first, rest)) if first == "list" && rest.is_empty() => {
                    ("fork_list", json!({}))
                }
                Some((first, rest)) if first == "rm" => {
                    ("fork_rm", json!({"ids": rest, "all": all}))
                }
                Some((first, _)) if first == "list" => {
                    return Err(Failure::Local(
                        "fork list takes no device; `fork rm <id>` removes one".into(),
                    ));
                }
                _ => {
                    let device = args.first().cloned().or_else(|| g.device.clone());
                    ("fork", json!({"device": device, "n": n, "stop": stop}))
                }
            };
            let result = client.call(method, params).await?;
            Ok(if g.json {
                result.to_string()
            } else {
                show_fork(method, &result)
            })
        }
        Verb::Env(EnvVerb {
            action,
            pairs,
            from,
            save,
        }) => env_verb(client, &with, action, pairs, from, save, g.json).await,
        Verb::Record(RecordVerb {
            action,
            output,
            fps,
            ripples,
        }) => {
            let mut params = json!({"action": action});
            if action == "stop"
                && let Some(flag) = fps.map(|_| "--fps").or(ripples.then_some("--ripples"))
            {
                return Err(Failure::Local(format!(
                    "`record stop` takes no `{flag}`: say it at `record start`"
                )));
            }
            if let Some(fps) = fps {
                params["fps"] = json!(fps);
            }
            if ripples {
                params["ripples"] = json!(true);
            }
            if let Some(out) = output {
                if action == "stop" {
                    return Err(Failure::Local(
                        "`record stop` takes no file: the recording goes where `record start` said"
                            .into(),
                    ));
                }
                let path = std::path::absolute(&out).map_err(|e| {
                    Failure::Local(format!("cannot resolve {}: {e}", out.display()))
                })?;
                params["path"] = json!(path);
            }
            let r = client.call("record", with(params)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_record(&r))
        }
        Verb::Demo(DemoVerb { action }) => {
            let r = client
                .call("demo", with(json!({ "action": action })))
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(r["line"].as_str().unwrap_or_default().to_string())
        }
        Verb::Sensor(SensorVerb {
            command: SensorCommand::Network { profile },
        }) => {
            let params = match profile.as_deref() {
                Some("clear") => json!({"clear": true}),
                Some(name) => json!({"profile": name}),
                None => json!({}),
            };
            let r = client.call("network", with(params)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            match profile {
                Some(_) => Ok(format!("ok {}", r["summary"].as_str().unwrap_or_default())),
                None => Ok(show_network(&r)),
            }
        }
        Verb::Sensor(SensorVerb {
            command: SensorCommand::Camera { action, what, from },
        }) => {
            let params = match (action.as_str(), what, from) {
                ("clear", None, None) => json!({"clear": true}),
                ("show", Some(what), None) => match what.strip_prefix("qr:") {
                    Some(text) => json!({"qr": text}),
                    None => {
                        let bytes = std::fs::read(&what)
                            .map_err(|e| Failure::Local(format!("cannot read {what}: {e}")))?;
                        json!({"image_b64": base64::engine::general_purpose::STANDARD.encode(bytes)})
                    }
                },
                ("show", None, Some(from)) => {
                    let image = screen_of(client, json!(from)).await?;
                    json!({"image_b64": image, "from": from})
                }
                _ => {
                    return Err(Failure::Local(
                        "sensor camera takes `show` and a PNG file, `qr:TEXT` or `--from <device>`, or `clear`".into(),
                    ));
                }
            };
            let r = client.call("camera", with(params)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(format!("ok {}", r["summary"].as_str().unwrap_or_default()))
        }
        Verb::Sensor(SensorVerb {
            command: SensorCommand::Location { args, speed },
        }) => {
            let params = match args.as_slice() {
                [clear] if clear == "clear" && speed.is_none() => json!({"clear": true}),
                [walk, route] if walk == "walk" => {
                    let text = if std::path::Path::new(route).is_file() {
                        std::fs::read_to_string(route)
                            .map_err(|e| Failure::Local(format!("cannot read {route}: {e}")))?
                    } else if route.to_ascii_lowercase().ends_with(".gpx") {
                        return Err(Failure::Local(format!("{route} is not a file here")));
                    } else {
                        route.clone()
                    };
                    json!({"route": text, "speed": speed})
                }
                [at] if speed.is_none() => json!({"at": at}),
                _ => {
                    return Err(Failure::Local(
                        "sensor location takes `latitude,longitude`, `walk` and a GPX file or places joined by `;` (with `--speed`), or `clear`".into(),
                    ));
                }
            };
            let r = client.call("location", with(params)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(format!("ok {}", r["summary"].as_str().unwrap_or_default()))
        }
        Verb::Setting(SettingVerb {
            action,
            args,
            force,
        }) => {
            let force = forced(force, guard_env().as_deref());
            let mut p = match (action.as_str(), args.as_slice()) {
                ("find", words) => json!({"find": words.join(" ")}),
                ("get", [key]) => json!({"key": key}),
                ("set", [key, value]) => json!({"key": key, "value": value, "force": force}),
                ("set", pairs) if pairs.len() % 2 == 0 => {
                    let values: serde_json::Map<String, Value> = pairs
                        .chunks(2)
                        .map(|pair| (pair[0].clone(), json!(pair[1])))
                        .collect();
                    json!({"values": values, "force": force})
                }
                ("open", [screen]) => json!({"open": screen}),
                ("restore", keys) => json!({"restore": keys, "force": force}),
                ("get", _) => return Err(Failure::Local("setting get takes one key".into())),
                ("set", _) => {
                    return Err(Failure::Local(
                        "setting set takes keys, each followed by its value\nexample: phonedriver setting set dark_ui_mode/dark_ui_activated true".into(),
                    ));
                }
                _ => return Err(Failure::Local("setting open takes one screen key".into())),
            };
            p["settle"] = json!(!g.no_settle);
            if let Some(t) = g.timeout {
                p["timeout_ms"] = json!(t);
            }
            if let Some(t) = g.expect_change {
                p["expect_change_ms"] = json!(t);
            }
            let r = client.call("setting", with(p)).await?;
            show_setting(&r, &args.join(" "), g.json)
        }
        Verb::Release => {
            let r = client.call("release", with(json!({}))).await?;
            if g.json {
                return Ok(r.to_string());
            }
            let left: Vec<String> = r["settings_changed"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|l| {
                    let text = |name: &str| l[name].as_str().unwrap_or_default();
                    format!("{} = {} (was {})", text("key"), text("set"), text("was"))
                })
                .collect();
            let mut text = if left.is_empty() {
                "released".to_string()
            } else {
                format!(
                    "released\nsettings phonedriver changed and has not put back: {}\n`setting restore` writes them back; leave them when the change was the task",
                    left.join(", ")
                )
            };
            if let Some(path) = r["recording_ended"]["path"].as_str() {
                text.push_str(&format!(
                    "\nthe recording ended with the release and is saved to {path}; `record stop` prints its details"
                ));
            }
            let (removed, left) = crate::profile::ended(&r);
            for line in removed.iter().chain(&left) {
                text.push('\n');
                text.push_str(line);
            }
            if left.is_empty() {
                Ok(text)
            } else {
                Err(Failure::Local(text))
            }
        }
        Verb::Profile(ProfileVerb { command }) => {
            crate::profile::verb(client, &with, command, g.json).await
        }
        Verb::Resume => {
            // On Windows, asking the MCP server's stdin whether it is a terminal waits for the server's own pending read.
            let mcp = crate::client::DOING.try_with(|_| ()).is_ok();
            let how = if !mcp && std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
                "terminal"
            } else {
                "agent"
            };
            let mut p = json!({"how": how});
            if let Some(a) = g.approval {
                p["approval"] = json!(a);
            }
            if let Some(shown) = &g.approved {
                p["approved"] = json!(shown);
            }
            let r = client.call("resume", with(p)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            let device = r["device"].as_str().unwrap_or_default();
            Ok(if r["resumed"] == true {
                let at = r["at"].as_str().unwrap_or_default();
                let place = if r["on"] == "page" {
                    "on the live page"
                } else {
                    "on the phone"
                };
                let by = r["by"].as_str().unwrap_or_default();
                format!(
                    "resumed {device}: the agent may use it again (stopped {place} at {at}; allowed by {by})"
                )
            } else {
                format!("nothing to resume: {device} was not stopped")
            })
        }
        _ => unreachable!("execute_verb sends only device verbs here"),
    }
}

pub(crate) fn decode<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T, Failure> {
    serde_json::from_value(v.clone())
        .map_err(|e| Failure::Local(format!("the daemon sent an unexpected reply: {e}")))
}

/// Every name `--device` finds a listed phone by: its id and the connections it also has or is driven over.
pub(super) fn listed_names(devices: &Value) -> Vec<String> {
    let mut names = Vec::new();
    for d in devices.as_array().into_iter().flatten() {
        names.extend(d["id"].as_str().map(str::to_string));
        let ways = d["also"]
            .as_array()
            .into_iter()
            .flatten()
            .chain([&d["over"]]);
        names.extend(
            ways.filter_map(Value::as_str)
                .map(|w| format!("android:{w}")),
        );
    }
    names
}

pub(super) fn with_default_device(
    table: String,
    default: Option<&str>,
    listed: &[&str],
) -> Result<String, Failure> {
    let here = |id: &str| {
        listed
            .iter()
            .any(|l| *l == id || l.split_once(':').is_some_and(|(_, bare)| bare == id))
    };
    match default {
        Some(id) if here(id) => Ok(format!(
            "{table}\ndefault device: {id} (used when `device` is omitted)"
        )),
        Some(id) => Err(Failure::Rpc(crate::daemon::rpc::RpcError::new(
            -32001,
            format!("device {id} is not connected"),
            json!({"code_name": "no_device",
                   "hint": "`phonedriver devices` with no `--device` lists what is connected."}),
        ))),
        None => Ok(table),
    }
}

pub(super) const NO_DEVICES: &str = "no devices\nhint: Connect a device or start an emulator; `phonedriver doctor` says what is missing.";

pub(super) fn off_devices(boot: &Value) -> Vec<phonedriver_core::error::DeviceSummary> {
    serde_json::from_value(boot["off"].clone()).unwrap_or_default()
}

/// What `devices` prints with nothing connected, given the `boot` reply that lists what is off.
pub(super) fn no_devices(boot: &Value) -> String {
    match off_devices(boot).as_slice() {
        [] => NO_DEVICES.into(),
        off => format!(
            "no devices\ncan be started: {}\nhint: Start one with `phonedriver boot <name>`.",
            phonedriver_core::error::can_be_started(off)
        ),
    }
}

pub(super) fn show_checkpoints(result: &Value) -> String {
    let rows: Vec<Vec<String>> = result["checkpoints"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let text = |key: &str| c[key].as_str().unwrap_or_default().to_string();
            vec![text("name"), text("app"), text("saved"), text("size")]
        })
        .collect();
    if rows.is_empty() {
        return "no checkpoints".into();
    }
    table(&rows)
}

pub(super) fn show_fork(method: &str, result: &Value) -> String {
    let rows = |forks: &Value| {
        forks
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| {
                let text = |key: &str| f[key].as_str().unwrap_or_default().to_string();
                vec![
                    text("id"),
                    text("model"),
                    f["of"]
                        .as_str()
                        .map(|of| format!("of {of}"))
                        .unwrap_or_default(),
                    text("state"),
                    f["leased_by"]
                        .as_str()
                        .map(|by| format!("held by {by}"))
                        .unwrap_or_default(),
                ]
            })
            .collect::<Vec<_>>()
    };
    match method {
        "fork_list" => match rows(&result["forks"]) {
            list if list.is_empty() => "no forks".into(),
            list => table(&list),
        },
        "fork_rm" => {
            let removed: Vec<&str> = result["removed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let forgotten: String = result["forgotten"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|id| format!("\nforgot {id}: the emulator there now is not the fork phonedriver started, so it was left running"))
                .collect();
            let said = match removed.as_slice() {
                [] if !forgotten.is_empty() => "ok no fork was running to stop".into(),
                [] => "ok no forks to remove".into(),
                [one] => format!("ok removed {one}"),
                many => format!("ok removed {} forks\n{}", many.len(), many.join("\n")),
            };
            said + &forgotten
        }
        _ => {
            let forks = rows(&result["forks"]);
            let secs = result["ms"].as_u64().unwrap_or(0) as f64 / 1000.0;
            let count = forks.len();
            let mut out = format!(
                "ok forked {} into {count} · {secs:.1} s",
                result["of_model"].as_str().unwrap_or_default(),
            );
            for row in forks {
                out.push_str(&format!("\n{}  booted", row[..2].join("  ")));
            }
            out
        }
    }
}

pub(super) fn show_boot(result: &Value) -> String {
    if let Some(id) = result["id"].as_str() {
        let word = match result["already"].as_bool() {
            Some(true) => "already on:",
            _ => "booted",
        };
        return format!(
            "{word} {id} · {} · {}",
            result["model"].as_str().unwrap_or_default(),
            result["os"].as_str().unwrap_or_default()
        );
    }
    let off = off_devices(result);
    if off.is_empty() {
        return "nothing to start\nhint: `boot` starts iOS simulators and Android virtual devices that are off. Create one in Xcode or Android Studio.".into();
    }
    let mut rows = vec![vec!["ID".to_string(), "MODEL".into(), "OS".into()]];
    rows.extend(off.into_iter().map(|d| vec![d.id, d.model, d.os]));
    table(&rows)
}

pub(super) fn device_table(result: &Value, saved: Option<&str>) -> String {
    let Ok(devices) = serde_json::from_value::<Vec<DeviceEntry>>(result.clone()) else {
        return result.to_string();
    };
    if devices.is_empty() {
        return NO_DEVICES.into();
    }
    let any_hidden = devices.iter().any(|d| d.hidden_display.is_some());
    let gone = saved.filter(|id| !devices.iter().any(|d| d.id == *id));
    let by_hand = devices.iter().any(|d| crate::daemon::stop::by_hand(&d.id));
    let mut head = vec!["ID", "MODEL", "OS", "TIER", "LEASE"];
    if any_hidden {
        head.push("DISPLAY");
    }
    let mut rows = vec![head.into_iter().map(String::from).collect::<Vec<_>>()];
    let mut silent = Vec::new();
    for d in devices {
        if let Some(way) = &d.over {
            silent.push(format!("{} is driven over {way}", d.id));
        } else if !d.also.is_empty() {
            silent.push(format!(
                "{} is also connected as {}",
                d.id,
                d.also.join(", ")
            ));
        }
        if let Some(why) = &d.not_answering {
            silent.push(format!("{} is not answering: {why}", d.id));
        }
        let mut row = vec![
            match saved {
                Some(id) if d.id == id => format!("{id} (default)"),
                _ => d.id,
            },
            d.model,
            match (d.os.is_empty(), &d.not_answering) {
                (true, Some(_)) => "not answering".into(),
                (true, None) => "-".into(),
                (false, _) => d.os,
            },
            d.tier,
            match (&d.stopped, d.leased_by, d.lease_idle_s) {
                (Some(s), _, _) => match s.on {
                    phonedriver_core::error::StoppedOn::Phone => {
                        format!("stopped on the phone at {}", s.at)
                    }
                    phonedriver_core::error::StoppedOn::Page => {
                        format!("stopped on the live page at {}", s.at)
                    }
                },
                (None, Some(by), Some(idle)) => format!("{by} (idle {})", span(idle)),
                (None, Some(by), None) => by,
                (None, None, _) => "-".into(),
            },
        ];
        if any_hidden {
            let on = match d.hidden_display {
                Some(id) => format!("hidden (display {id})"),
                None => "main".into(),
            };
            row.push(match d.profile {
                Some(user) => format!("{on}, user {user}"),
                None => on,
            });
        }
        rows.push(row);
    }
    if let Some(id) = gone {
        silent.push(format!("saved default {id} is not connected"));
    }
    let mut shown = table(&rows);
    for line in silent {
        shown.push('\n');
        shown.push_str(&line);
    }
    if by_hand {
        format!("{shown}\n{}", crate::daemon::stop::ON_THE_PHONE)
    } else {
        shown
    }
}

pub(super) fn table(rows: &[Vec<String>]) -> String {
    let columns = rows[0].len();
    let widths: Vec<usize> = (0..columns)
        .map(|c| rows.iter().map(|r| r[c].chars().count()).max().unwrap_or(0))
        .collect();
    rows.iter()
        .map(|r| {
            r.iter()
                .zip(&widths)
                .map(|(cell, w)| format!("{cell:<w$}"))
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn show_shell(result: &Value, json: bool) -> Result<String, Failure> {
    if json {
        return Ok(result.to_string());
    }
    let r: ShellResult = decode(result)?;
    let mut out = if r.timed_out {
        format!("exit {} · timed out after {}ms", r.exit, r.ms)
    } else {
        format!("exit {} · {}ms", r.exit, r.ms)
    };
    if !r.output.is_empty() {
        out.push('\n');
        out.push_str(&r.output);
    }
    if let Some(action) = &r.action {
        let seen = show_action(&serde_json::to_value(action).unwrap_or_default(), false)?;
        let seen = seen.strip_prefix("ok ").unwrap_or(&seen);
        let seen = seen
            .strip_prefix("ran")
            .unwrap_or(seen)
            .trim_start_matches(" · ");
        let seen: Vec<&str> = seen
            .lines()
            .filter(|l| !l.starts_with("hint: nothing changed;"))
            .collect();
        out.push_str("\nscreen: ");
        out.push_str(&seen.join("\n"));
    }
    Ok(out)
}

/// The last line of a reply whose screen gives nothing to act on. The MCP server attaches the picture in its place.
pub(crate) const EMPTY_SCREEN: &str = "hint: this screen gives no element list; `phonedriver screenshot` shows it, and `tap x,y` taps a point on the picture";
