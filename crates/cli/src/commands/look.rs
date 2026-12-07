use super::*;

pub(super) async fn look_verb(
    client: &mut Client,
    verb: Verb,
    g: &Globals,
) -> Result<String, Failure> {
    let with = |params: Value| on_device(g, params);
    let approval = guard_override(&verb, g.approval, guard_env().as_deref());
    match verb {
        Verb::Snapshot(SnapshotVerb {
            diff,
            interactive,
            within,
            max_lines,
            pixels,
            audit,
            layout,
            all,
            source,
            save_fixture,
            fixture_dir,
        }) => {
            let mut p = json!({
                "diff": diff, "interactive": interactive, "max_lines": max_lines, "pixels": pixels, "audit": audit, "layout": layout, "layout_all": all,
                "no_settle": g.no_settle, "elements": g.json, "capture": save_fixture.is_some(),
            });
            if source {
                p["source"] = json!(true);
                p["folder"] = json!(std::env::current_dir().ok());
            }
            if let Some(w) = within {
                p["within"] = json!(w.trim_start_matches('@'));
            }
            if let Some(t) = g.timeout {
                p["timeout_ms"] = json!(t);
            }
            let result = client.call("snapshot", with(p)).await?;
            let obs: Observation = decode(&result)?;
            if let Some(name) = save_fixture {
                save_fixture_files(client, &with(json!({})), &obs, &name, fixture_dir).await?;
            }
            if g.json {
                return Ok(result.to_string());
            }
            let mut out = if obs.text.is_empty() {
                "no change".to_string()
            } else {
                obs.text
            };
            if obs.empty {
                out.push('\n');
                out.push_str(EMPTY_SCREEN);
            }
            Ok(out)
        }
        Verb::Screenshot(ScreenshotVerb {
            compare,
            diff_image,
            ..
        }) if !compare.is_empty() => {
            let before = read_picture(&compare[0]).map_err(Failure::Local)?;
            let result = client
                .call("screenshot", with(json!({"marks": false, "inline": true})))
                .await?;
            let shot: ScreenshotResult = decode(&result)?;
            let now = base64::engine::general_purpose::STANDARD
                .decode(shot.data_b64.unwrap_or_default())
                .map_err(|e| Failure::Local(format!("the daemon sent bad image data: {e}")))?;
            let text = compared(&before, &now, diff_image.as_deref()).map_err(Failure::Local)?;
            masked(client, &text).await
        }
        Verb::Screenshot(ScreenshotVerb {
            file,
            output,
            marks,
            within,
            unlabeled,
            unexplained,
            ..
        }) => {
            let output = output.or(file);
            let mut params = json!({"marks": marks, "unlabeled": unlabeled});
            if unexplained {
                params["unexplained"] = json!(true);
            }
            if let Some(w) = &within {
                params["within"] = parse_target(w);
            }
            if output.is_some() {
                params["inline"] = json!(true);
            }
            let result = client.call("screenshot", with(params)).await?;
            let shot: ScreenshotResult = decode(&result)?;
            let path = match (output, &shot.data_b64) {
                (Some(out), Some(data)) => {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .map_err(|e| {
                            Failure::Local(format!("the daemon sent bad image data: {e}"))
                        })?;
                    std::fs::write(&out, bytes).map_err(|e| {
                        Failure::Local(format!("cannot write {}: {e}", out.display()))
                    })?;
                    out.display().to_string()
                }
                _ => shot.path.clone(),
            };
            if g.json {
                return Ok(result.to_string());
            }
            if let Some(refs) = &shot.unlabeled {
                return Ok(unlabeled_reply(refs, &shot, &path));
            }
            if let Some(parts) = &shot.unexplained {
                return Ok(unexplained_reply(parts, true));
            }
            let mut line = format!("{path} {}x{}", shot.width, shot.height);
            if let Some(o) = shot.origin {
                line.push_str(&format!(" from {},{}", o.x, o.y));
            }
            if let Some(n) = shot.marks {
                line.push_str(&format!(" · {}", plural(n.into(), "mark")));
            }
            Ok(line)
        }
        Verb::Logs(LogsVerb {
            app,
            grep,
            head,
            since,
            net,
            failed,
            paths,
        }) => {
            let r = client
                .call(
                    "logs",
                    with(
                        json!({"app": app, "grep": grep, "head": head, "since_s": since, "net": net, "failed": failed, "paths": paths}),
                    ),
                )
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            if net {
                return Ok(show_requests(&r, failed));
            }
            Ok(show_logs(&r, since.unwrap_or(60)))
        }
        Verb::Notifications(NotificationsVerb { app, limit }) => {
            let r = client
                .call("notifications", with(json!({"app": app, "limit": limit})))
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_notifications(&r))
        }
        Verb::Page(PageVerb { grep, all }) => {
            let r = client
                .call("page", with(json!({"grep": grep, "all": all})))
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_page(&r, grep.as_deref()))
        }
        Verb::Apps(AppsVerb {
            action: Some(action),
            target,
            permissions,
            file,
        }) => {
            let target = target
                .ok_or_else(|| Failure::Local(format!("apps {action} needs an app or a path")))?;
            let p = if action == "install" {
                json!({"action": action, "path": target})
            } else if action == "notify" {
                let payload = match (file, permissions.as_slice()) {
                    (Some(path), []) => std::fs::read_to_string(&path).map_err(|e| {
                        Failure::Local(format!("cannot read {}: {e}", path.display()))
                    })?,
                    (None, [json]) => json.clone(),
                    _ => {
                        return Err(Failure::Local(
                            "apps notify needs the push notification as JSON: the `payload` field over MCP, one quoted argument or `--file payload.json` on the command line".into(),
                        ));
                    }
                };
                json!({"action": action, "app": target, "payload": payload})
            } else {
                json!({"action": action, "app": target, "permissions": permissions})
            };
            let p = from_here(p, g.folder.as_deref())?;
            let r = client.call("app", with(p)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(format!("ok {}", r["summary"].as_str().unwrap_or_default()))
        }
        Verb::Apps(..) => {
            let r = client.call("apps", with(json!({}))).await?;
            if g.json {
                return Ok(r.to_string());
            }
            let apps = r.as_array().cloned().unwrap_or_default();
            Ok(apps
                .iter()
                .map(|a| {
                    format!(
                        "{}  {}",
                        a["name"].as_str().unwrap_or_default(),
                        a["id"].as_str().unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        Verb::Where(WhereVerb { target }) => {
            let p =
                json!({"target": parse_target(&target), "folder": std::env::current_dir().ok()});
            let r = client.call("where", with(p)).await?;
            Ok(if g.json {
                r.to_string()
            } else {
                r["line"].as_str().unwrap_or_default().to_string()
            })
        }
        Verb::Find(FindVerb { text, role }) => {
            let mut p = json!({"text": text});
            if let Some(role) = role {
                p["role"] = role_json(&role)?;
            }
            let r = client.call("find", with(p)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            let lines: Vec<&str> = r
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            Ok(if lines.is_empty() {
                no_match(&text)
            } else {
                lines.join("\n")
            })
        }
        Verb::Files(FilesVerb {
            action, name, to, ..
        }) => {
            let mut p = json!({});
            match (action.as_str(), &name) {
                ("list", None) => {}
                (_, Some(name)) => p[action.as_str()] = json!(name),
                (_, None) => {
                    return Err(Failure::Local(format!(
                        "files {action} needs the file: `files {action} <name>`"
                    )));
                }
            }
            if let Some(to) = to {
                p["to"] = json!(to);
            }
            if let Some(folder) = &g.files {
                p["folder"] = json!(folder);
            }
            if let Some(a) = approval {
                p["approval"] = json!(a);
            }
            if let Some(shown) = &g.approved {
                p["approved"] = json!(shown);
            }
            let r = client.call("files", with(p)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            if let Some(files) = r["files"].as_array() {
                return Ok(listed(files, &r, name.as_deref()));
            }
            let text = |name: &str| r[name].as_str().unwrap_or_default();
            let (from, to) = match r["pushed"].as_str() {
                Some(name)
                    if r["to"] == "photos" && text("device_path").starts_with("/sdcard/") =>
                {
                    (
                        name.to_string(),
                        format!("{}, where the gallery shows it", text("device_path")),
                    )
                }
                Some(name) => (name.to_string(), text("device_path").to_string()),
                None => (
                    text("pulled").to_string(),
                    format!("{} in the allowed folder", text("file")),
                ),
            };
            Ok(format!(
                "ok copied {from} to {to} · {} bytes · sha256 {}",
                r["bytes"],
                text("sha256")
            ))
        }
        Verb::Routes(RoutesVerb { app, fuzz }) => {
            let r = client
                .call("routes", with(json!({"app": app, "fuzz": fuzz})))
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_routes(&r))
        }
        Verb::Drain(DrainVerb { app, begin, idle }) => {
            let r = client
                .call(
                    "drain",
                    with(json!({"app": app, "begin": begin, "idle_s": idle})),
                )
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_drain(&r))
        }
        Verb::Storage(StorageVerb { app, begin }) => {
            let r = client
                .call("storage", with(json!({"app": app, "begin": begin})))
                .await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_storage(&r))
        }
        Verb::Perf => {
            let r = client.call("perf", with(json!({}))).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_perf(&r))
        }
        _ => unreachable!("execute_verb sends only look verbs here"),
    }
}

pub(super) fn read_picture(path: &std::path::Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// The reply to `screenshot --unlabeled`: how many controls, the strip's size and file, then their refs in the
/// strip's order. With none there is no file.
pub(super) fn unlabeled_reply(
    refs: &[phonedriver_core::element::Ref],
    shot: &ScreenshotResult,
    path: &str,
) -> String {
    if refs.is_empty() {
        return format!("ok {NO_UNLABELED}");
    }
    let list: Vec<String> = refs.iter().map(ToString::to_string).collect();
    format!(
        "ok {} · {}x{} px · {path}\n{}",
        plural(refs.len() as u64, "unlabeled control"),
        shot.width,
        shot.height,
        list.join(" ")
    )
}

pub(crate) const NO_UNLABELED: &str = "no unlabeled controls on this screen";

/// The reply to `screenshot --unexplained`: how many parts, then each part's top left in screen points, its size and
/// (with `files`) its file, and how a pixel of a part becomes a point to tap. With none there is no file.
pub(crate) fn unexplained_reply(parts: &[crate::wire::Part], files: bool) -> String {
    let Some(first) = parts.first() else {
        return format!("ok {NO_UNEXPLAINED}");
    };
    let mut out = format!(
        "ok {} the snapshot has no text for",
        plural(parts.len() as u64, "part")
    );
    for p in parts {
        out.push_str(&format!(
            "\nat {},{} · {}x{} px",
            p.origin.x, p.origin.y, p.width, p.height
        ));
        if files {
            out.push_str(" · ");
            out.push_str(&p.path);
        }
    }
    let (px, py) = (first.width / 2, first.height / 2);
    out.push_str(&format!(
        "\nhint: a pixel is its part's top left plus the pixel: {px},{py} in the first is `tap {},{}`",
        first.origin.x + px as f32,
        first.origin.y + py as f32
    ));
    out
}

pub(crate) const NO_UNEXPLAINED: &str =
    "the snapshot has text for all of this screen, so no picture was taken";

/// `text` with every secret the daemon remembers masked: for text this process made from what the screen shows, such
/// as the words a comparison read from a screenshot (decision D105).
pub(crate) async fn masked(client: &mut Client, text: &str) -> Result<String, Failure> {
    let reply = client.call("mask", json!({"text": text})).await?;
    Ok(reply["text"].as_str().unwrap_or_default().to_string())
}

/// The report on two screenshots, and with `image` the later one written with its changed regions boxed.
pub(crate) fn compared(
    before: &[u8],
    after: &[u8],
    image: Option<&std::path::Path>,
) -> Result<String, String> {
    let report = crate::compare::compare(before, after, 0.0)?;
    let mut text = crate::compare::render(&report);
    if let Some(path) = image.filter(|_| !report.regions.is_empty()) {
        let marks: Vec<phonedriver_video::marks::Mark> = report
            .regions
            .iter()
            .enumerate()
            .map(|(i, r)| phonedriver_video::marks::Mark {
                label: (i + 1).to_string(),
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
            })
            .collect();
        let boxed = phonedriver_video::marks::draw_marks(after, &marks)?;
        std::fs::write(path, boxed).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        text.push_str(&format!("\n{}", path.display()));
    }
    Ok(text)
}

/// Says on a terminal how long a person has had, in one line that is rewritten each second, until `work` is done.
pub(super) async fn counting<T>(
    what: &str,
    total_ms: u64,
    work: impl std::future::Future<Output = T>,
) -> T {
    let clock = |ms: u64| format!("{}:{:02}", ms / 60_000, ms / 1000 % 60);
    let what: String = what.chars().filter(|c| !c.is_control()).collect();
    let started = std::time::Instant::now();
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    tokio::pin!(work);
    loop {
        tokio::select! {
            out = &mut work => {
                eprint!("\r\x1b[2K");
                return out;
            }
            _ = tick.tick() => eprint!(
                "\r\x1b[2K… waiting for a person: {what} ({} of {})",
                clock(started.elapsed().as_millis() as u64),
                clock(total_ms)
            ),
        }
    }
}

pub(super) fn wait_asked(
    condition: &str,
    app: Option<&str>,
    until: Option<&str>,
) -> Result<Value, Failure> {
    if let Some(what) = condition.strip_prefix("human:") {
        let what = what.trim();
        if what.is_empty() {
            return Err(Failure::Local(
                "`human:` needs what the person is to do, as in `human:\"sign in\"`; nothing was waited for"
                    .into(),
            ));
        }
        let mut human = json!({"what": what});
        if let Some(until) = until {
            human["until"] = match until.strip_prefix("gone:") {
                Some(rest) => json!({"gone": parse_target(rest)}),
                None => json!({"appears": parse_target(until)}),
            };
        }
        return Ok(json!({"human": human}));
    }
    if until.is_some() {
        return Err(Failure::Local(
            "`--until` goes with `human:`: it says what ends the person's turn; nothing was waited for"
                .into(),
        ));
    }
    Ok(wait_condition(condition, app))
}

pub(super) fn wait_condition(condition: &str, app: Option<&str>) -> Value {
    if let Some(state) = condition.strip_prefix("vpn:") {
        return json!({"vpn": state});
    }
    if let Some(pattern) = condition.strip_prefix("log:") {
        return json!({"log": {"pattern": pattern, "app": app}});
    }
    if let Some(pattern) = condition.strip_prefix("notification:") {
        return json!({"notification": {"pattern": pattern, "app": app}});
    }
    if let Some(text) = condition.strip_prefix("request:") {
        return json!({"request": text.trim_matches('"')});
    }
    match condition.strip_prefix("gone:") {
        Some(rest) => json!({"gone": parse_target(rest)}),
        None if condition == "settled" => json!({"settled": true}),
        None => json!({"appears": parse_target(condition)}),
    }
}

pub(super) async fn save_fixture_files(
    client: &mut Client,
    common: &Value,
    obs: &Observation,
    name: &str,
    dir: Option<PathBuf>,
) -> Result<(), Failure> {
    let id = obs
        .header
        .device
        .as_ref()
        .map(|d| d.id.clone())
        .unwrap_or_default();
    let platform = match id.split(':').next() {
        Some("android") => "android",
        _ => "ios",
    };
    let dir = dir.unwrap_or_else(|| PathBuf::from("crates/core/tests/fixtures").join(platform));
    let tree = obs
        .capture
        .as_deref()
        .ok_or_else(|| Failure::Local("this device cannot capture its tree".into()))?;
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(dir.join(format!("{name}.json")), tree))
        .map_err(|e| Failure::Local(format!("cannot write the fixture: {e}")))?;
    let mut params = common.clone();
    params["inline"] = json!(true);
    let shot: ScreenshotResult = decode(&client.call("screenshot", params).await?)?;
    let bytes = match &shot.data_b64 {
        Some(data) => base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| Failure::Local(format!("the daemon sent bad image data: {e}")))?,
        None => std::fs::read(&shot.path)
            .map_err(|e| Failure::Local(format!("cannot read the fixture screenshot: {e}")))?,
    };
    std::fs::write(dir.join(format!("{name}.png")), bytes)
        .map_err(|e| Failure::Local(format!("cannot write the fixture screenshot: {e}")))?;
    Ok(())
}

pub(super) fn no_match(text: &str) -> String {
    let refs = text
        .split('|')
        .all(|q| crate::daemon::session::ref_query(q).is_some());
    if refs {
        "no match on this screen\nhint: those refs are not on the current screen; run `phonedriver snapshot` to see current refs".to_string()
    } else if text.contains(['[', '(', '\\']) {
        "no match on this screen\nhint: `find` matches words and A|B, not patterns".to_string()
    } else {
        format!(
            "no match on this screen\nhint: `phonedriver scroll down --until {text:?}` looks further down the list"
        )
    }
}
