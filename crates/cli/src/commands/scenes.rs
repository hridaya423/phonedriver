use super::*;

pub(super) async fn scenes_verb(
    client: &mut Client,
    verb: Verb,
    g: &Globals,
) -> Result<String, Failure> {
    let with = |params: Value| on_device(g, params);
    let approval = guard_override(&verb, g.approval, guard_env().as_deref());
    let act = |action: Value| act_params(g, approval, action);
    match verb {
        Verb::Save(SaveVerb { file, .. }) if blank_name(&file) => Err(Failure::Local(
            "save needs a file name and this one is blank; nothing was saved".into(),
        )),
        Verb::Save(SaveVerb { file, people }) if !people.is_empty() => {
            save_scene(client, &with, &file, &people, g).await
        }
        Verb::Save(SaveVerb { file, .. }) => {
            let cannot =
                |e: std::io::Error| Failure::Local(format!("cannot write {}: {e}", file.display()));
            let r = client.call("journal", with(json!({"keep": true}))).await?;
            let mut steps = r["steps"].as_array().cloned().unwrap_or_default();
            name_secrets(&mut steps);
            let held = client.call("expect", json!({})).await?;
            keep_orders(&mut steps, &held["orders"], &g.expect).map_err(Failure::Local)?;
            if !steps.is_empty() {
                let done = steps.len();
                if let Some((app, _)) = paths::named(&file) {
                    let before = r["before"].as_array().map(Vec::as_slice);
                    steps.push(arrival(client, &with, &file, &app, &steps, before).await?);
                    if let Some(dir) = file.parent() {
                        std::fs::create_dir_all(dir).map_err(cannot)?;
                    }
                }
                store_steps(&file, &steps).map_err(cannot)?;
                client.call("journal", with(json!({"drop": done}))).await?;
            }
            if g.json {
                return Ok(
                    json!({"path": file, "steps": steps.len(), "over": r["over"]}).to_string(),
                );
            }
            Ok(show_saved(
                &file.display().to_string(),
                &steps,
                r["over"] == true,
            ))
        }
        Verb::Teach(TeachVerb { stop: true, .. }) => {
            let r = client.call("teach", with(json!({"stop": true}))).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(stopped_words(r["steps"].as_u64().unwrap_or(0)))
        }
        Verb::Teach(TeachVerb { file, app, .. }) => {
            let file =
                file.ok_or_else(|| Failure::Local("teach needs a file to save to".into()))?;
            teach(client, &with, steps_file(&file), app, g.json).await
        }
        Verb::Replay(ReplayVerb {
            file,
            from,
            screens,
            vars,
            any_build,
            until,
            keep_going,
            heal,
            write,
            people,
            profiles,
            env,
            no_env,
            chaos,
            persona,
        }) => {
            if let Some((name, _)) = profiles
                .iter()
                .find(|(name, _)| people.iter().all(|(known, _)| known != name))
            {
                return Err(Failure::Local(format!(
                    "no step ran and no profile was made: `--profile {name}` is for a person of a scene, and no `--as {name}=<device>` binds {name}"
                )));
            }
            if !persona.is_empty() {
                if from != 1
                    || screens.is_some()
                    || any_build
                    || until.is_some()
                    || !people.is_empty()
                    || env.is_some()
                    || no_env
                    || chaos.is_some()
                {
                    return Err(Failure::Local(
                        "`--persona` replays the whole file once for each persona: it takes `--var` and nothing else of `replay`'s options".into(),
                    ));
                }
                return crate::matrix::run(
                    client,
                    g,
                    crate::matrix::Args {
                        file: steps_file(&file),
                        axes: Vec::new(),
                        on: Vec::new(),
                        text: false,
                        keep: Vec::new(),
                        out: None,
                        vars,
                        personas: persona,
                        layout: false,
                        all: false,
                    },
                )
                .await;
            }
            if !people.is_empty()
                && g.device.is_some()
                && std::env::var("PHONEDRIVER_DEVICE").ok() != g.device
            {
                return Err(Failure::Local(
                    "`--as` gives each person of the scene a device: leave out `--device`".into(),
                ));
            }
            let mut run = Replay::read(&steps_file(&file), from, vars)?;
            run.folder = g.folder.clone();
            run.people = people;
            run.screens = screens;
            run.any_build = any_build;
            run.until = until;
            run.keep_going = keep_going;
            run.heal = heal;
            run.write = write;
            if let Some(spec) = &chaos {
                let id = client.call("device", with(json!({}))).await?["device"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                if !id.starts_with("android:emulator-") {
                    return Err(Failure::Local(
                        "--chaos shakes an Android emulator only: an iPhone is its owner's, and the iOS Simulator has no rotation, memory warning or network switch that phonedriver can send and put back. `matrix` and `env` run on both".into(),
                    ));
                }
                run.chaos = Some(crate::chaos::parse(spec).map_err(Failure::Local)?);
            }
            let chosen = crate::envfile::chosen(&steps_file(&file), env.as_deref(), no_env)
                .map_err(Failure::Local)?;
            let profiles = match crate::scene::bind(
                &run.file,
                &run.names,
                &run.people,
                client,
                &with,
            )
            .await?
            {
                Some(cast) if !profiles.is_empty() => {
                    Some(crate::profile::for_a_run(&cast, &profiles, client, &with).await?)
                }
                _ => None,
            };
            let played = match chosen {
                None => {
                    let played = run.play(client, &act, &with, g.json).await;
                    with_chaos_line(played, &run, g.json)
                }
                Some((pinned, pairs)) => {
                    match pin_for_a_run(client, &with, &pinned, &pairs).await {
                        Ok(pin) => {
                            let played = run.play(client, &act, &with, g.json).await;
                            let played = with_chaos_line(played, &run, g.json);
                            let back = put_back_after_a_run(client, &with).await;
                            with_env_lines(played, &pin, back, g.json)
                        }
                        Err(e) => Err(e),
                    }
                }
            };
            match profiles {
                Some(made) => made.finish(played, client, &with, g.json).await,
                None => played,
            }
        }
        Verb::StoreShots(StoreShotsVerb {
            command:
                StoreShotsCommand::Run {
                    file,
                    sizes,
                    locales,
                    on,
                    out,
                    vars,
                },
        }) => {
            crate::storeshots::run(
                client,
                g,
                crate::storeshots::Args {
                    file: steps_file(&file),
                    sizes,
                    locales,
                    on,
                    out,
                    vars,
                },
            )
            .await
        }
        Verb::StoreShots(StoreShotsVerb {
            command: StoreShotsCommand::Mark { name },
        }) => {
            client.call("mark", with(json!({"name": name}))).await?;
            Ok(format!(
                "ok marked shot \"{name}\": `save` keeps it as a step, and `store-shots run` takes the picture there"
            ))
        }
        Verb::Matrix(MatrixVerb {
            file,
            locale,
            theme,
            font,
            size,
            tz,
            clock,
            on,
            text,
            keep,
            layout,
            all,
            out,
            vars,
        }) => {
            let axes: crate::matrix::Axes = [
                ("locale", locale),
                ("theme", theme),
                ("font", font),
                ("size", size),
                ("tz", tz),
                ("clock", clock),
            ]
            .into_iter()
            .filter(|(_, v)| !v.is_empty())
            .collect();
            let mut args = matrix_args(file, axes, on, text, keep, out, vars)?;
            args.layout = layout;
            args.all = all;
            crate::matrix::run(client, g, args).await
        }
        Verb::DiffBuilds(DiffBuildsVerb {
            file,
            old,
            new,
            runs,
            on,
            out,
            vars,
        }) => {
            let args = crate::diffbuilds::Args {
                file,
                old,
                new,
                runs,
                on,
                out,
                vars,
            };
            crate::diffbuilds::run(client, &g.device, args).await
        }
        Verb::Bug(BugVerb {
            output,
            html,
            text,
            last,
            ..
        }) if html || text => {
            let mut d = client.call("why", with(json!({}))).await?;
            if d["calls"].as_array().is_none_or(Vec::is_empty) {
                return Err(Failure::Local(format!(
                    "nothing was kept for {}: the daemon keeps a device's last 30 s while it holds the device, so run `phonedriver bug --html` within 30 s of what went wrong",
                    d["device"].as_str().unwrap_or("the device")
                )));
            }
            let path = output.unwrap_or_else(|| {
                PathBuf::from(crate::why::default_name(d["now"].as_u64().unwrap_or(0)))
            });
            let (mut steps, mut from_launch) = crate::why::replay_steps(&d);
            let all = steps.len();
            if let Some(n) = last.filter(|n| *n < all) {
                steps.drain(..all - n);
                crate::why::keep_last(&mut d, n);
                from_launch = false;
            }
            let mut written = None;
            if !steps.is_empty() {
                name_secrets(&mut steps);
                let file = path.with_extension("steps");
                store_steps(&file, &steps)
                    .map_err(|e| Failure::Local(format!("cannot write {}: {e}", file.display())))?;
                d["replay"] = json!({"file": file.file_name().map(|n| n.to_string_lossy()),
                    "steps": steps.len(), "from_launch": from_launch, "notes": replay_notes(&steps)});
                written = Some(file);
            }
            let folders = [
                (crate::daemon::socket::home(), "<phonedriver home>"),
                (std::env::home_dir().unwrap_or_default(), "~"),
            ]
            .map(|(f, words)| (f.display().to_string(), words));
            let d = crate::why::shared(&d, &folders);
            if text {
                if let Some(file) = &written {
                    eprintln!("wrote {}", file.display());
                }
                return Ok(crate::why::report(&d).trim_end().to_string());
            }
            let bytes = crate::why::write(&path, &d)
                .map_err(|e| Failure::Local(format!("cannot write {}: {e}", path.display())))?;
            if g.json {
                return Ok(json!({"path": path, "bytes": bytes, "seconds": crate::why::span_s(&d),
                    "calls": d["calls"].as_array().map_or(0, Vec::len), "crashes": crate::why::crashes(&d),
                    "video": !d["video"].is_null()})
                .to_string());
            }
            Ok(crate::why::wrote(&path, written.as_deref(), &d, bytes))
        }
        Verb::Bug(BugVerb {
            output, md, last, ..
        }) => {
            let mut d = client.call("why", with(json!({}))).await?;
            if d["calls"].as_array().is_none_or(Vec::is_empty) {
                return Err(Failure::Local(format!(
                    "nothing was kept for {}: the daemon keeps a device's last calls while it holds the device, so run `phonedriver bug` in the session that met the bug",
                    d["device"].as_str().unwrap_or("the device")
                )));
            }
            let (mut steps, from_launch) = crate::why::replay_steps(&d);
            let all = steps.len();
            if let Some(n) = last.filter(|n| *n < all) {
                steps.drain(..all - n);
                crate::why::keep_last(&mut d, n);
            }
            name_secrets(&mut steps);
            if !steps.is_empty() {
                d["replay"] = json!({"file": "steps.steps", "steps": steps.len(),
                    "from_launch": from_launch && steps.len() == all, "notes": replay_notes(&steps)});
            }
            let folders = [
                (crate::daemon::socket::home(), "<phonedriver home>"),
                (std::env::home_dir().unwrap_or_default(), "~"),
            ]
            .map(|(f, words)| (f.display().to_string(), words));
            let (id, named) = (d["device"].clone(), d["named"].clone());
            let d = crate::why::shared(&d, &folders);
            let shot = match client
                .call("screenshot", with(json!({"marks": false, "inline": true})))
                .await
            {
                Ok(r) => decode::<ScreenshotResult>(&r)
                    .ok()
                    .and_then(|s| s.data_b64)
                    .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok()),
                Err(_) => None,
            };
            let screen = match client
                .call(
                    "snapshot",
                    with(json!({"source": true, "folder": std::env::current_dir().ok()})),
                )
                .await
            {
                Ok(r) => decode::<Observation>(&r).ok().map(|o| o.text),
                Err(_) => None,
            };
            let requests = client
                .call(
                    "logs",
                    with(json!({"net": true, "failed": true, "head": 20})),
                )
                .await
                .ok()
                .map(|r| show_requests(&r, true));
            let steps_text: String = steps.iter().map(|s| format!("{s}\n")).collect();
            let seen = crate::why::shared(
                &json!({"device": id, "named": named, "screen": screen, "requests": requests}),
                &folders,
            );
            let extra = crate::bug::Extras {
                screen: seen["screen"].as_str().map(str::to_string),
                requests: seen["requests"].as_str().map(str::to_string),
                steps: (md && !steps.is_empty()).then(|| steps_text.clone()),
            };
            let report = masked(client, &crate::bug::markdown(&d, &extra)).await?;
            if md {
                return Ok(report.trim_end().to_string());
            }
            let dir = output.unwrap_or_else(|| {
                PathBuf::from(crate::bug::default_dir(d["now"].as_u64().unwrap_or(0)))
            });
            let write = |name: &str, bytes: &[u8]| {
                stage(&dir.join(name), bytes).map_err(|e| {
                    Failure::Local(format!("cannot write {}: {e}", dir.join(name).display()))
                })
            };
            std::fs::create_dir_all(&dir)
                .map_err(|e| Failure::Local(format!("cannot write {}: {e}", dir.display())))?;
            write("README.md", report.as_bytes())?;
            let mut files = vec!["README.md"];
            if !steps.is_empty() {
                write("steps.steps", steps_text.as_bytes())?;
                files.push("steps.steps");
            }
            if let Some(png) = &shot {
                write("screen.png", png)?;
                files.push("screen.png");
            }
            if g.json {
                return Ok(json!({"folder": dir, "files": files, "steps": steps.len()}).to_string());
            }
            Ok(format!(
                "ok wrote {} ({}) · {} · nothing was sent anywhere",
                dir.display(),
                files.join(", "),
                plural(steps.len() as u64, "step")
            ))
        }
        _ => unreachable!("execute_verb sends only scenes verbs here"),
    }
}

pub(super) fn matrix_args(
    file: PathBuf,
    axes: crate::matrix::Axes,
    on: Vec<String>,
    text: bool,
    keep: Vec<String>,
    out: Option<PathBuf>,
    vars: Vec<(String, String)>,
) -> Result<crate::matrix::Args, Failure> {
    let mut checked: crate::matrix::Axes = Vec::new();
    for (key, values) in axes {
        let mut each = Vec::new();
        for v in values {
            let v = v.trim();
            each.push(if key == "size" && v == "default" {
                v.to_string()
            } else {
                phonedriver_core::env::check(key, v).map_err(Failure::Local)?
            });
        }
        checked.push((key, each));
    }
    Ok(crate::matrix::Args {
        file: steps_file(&file),
        axes: checked,
        on,
        text,
        keep,
        out,
        vars,
        personas: Vec::new(),
        layout: false,
        all: false,
    })
}
