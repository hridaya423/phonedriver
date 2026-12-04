use super::*;
use phonedriver_video::h264::{AccessUnit, DisplayStream};
use phonedriver_video::record::Recording;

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
            invariants,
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
                    || !invariants.is_empty()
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
            run.invariants = invariants;
            if let Some(spec) = &chaos {
                let id = client.call("device", with(json!({}))).await?["device"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                if crate::chaos::Platform::of(&id).is_none() {
                    return Err(Failure::Local(
                        "--chaos shakes an Android emulator or an iOS Simulator: a phone is its owner's. `matrix` and `env` run on both".into(),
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
            network,
            battery,
            wifi,
            time,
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
                ("time", time),
                ("battery", battery),
                ("wifi", wifi),
                (crate::matrix::NETWORK, network),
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
            md,
            text,
            last,
            video,
            ..
        }) => {
            if let Some(path) = &video {
                video_name(path).map_err(Failure::Local)?;
            }
            let mut d = client.call("why", with(json!({}))).await?;
            if d["calls"].as_array().is_none_or(Vec::is_empty) {
                return Err(Failure::Local(format!(
                    "{} has no recorded activity yet: `bug` reports the calls the daemon kept since it took the device up, and a restarted daemon starts with none. Make a call on the device, such as `phonedriver snapshot`, or name another with `--device`",
                    d["device"].as_str().unwrap_or("the device")
                )));
            }
            let written = video.as_ref().map(|path| save_video(path, &d["video"]));
            let (saved, video_error) = match (&video, &written) {
                (Some(path), Some(Ok(took))) => {
                    (Some(format!("video {} ({took})", path.display())), None)
                }
                (Some(path), Some(Err(why))) => {
                    let why = format!("no {} was written: {why}", path.display());
                    (Some(why.clone()), Some(why))
                }
                _ => (None, None),
            };
            let video_path = video.filter(|_| matches!(written, Some(Ok(_))));
            let (mut steps, mut from_launch) = crate::why::replay_steps(&d);
            let all = steps.len();
            if let Some(n) = last.filter(|n| *n < all) {
                steps.drain(..all - n);
                crate::why::keep_last(&mut d, n);
                from_launch = false;
            }
            name_secrets(&mut steps);
            let steps_text: String = steps.iter().map(|s| format!("{s}\n")).collect();
            let kept = (!steps.is_empty()).then_some(steps.len());
            let name = |path: &std::path::Path| {
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            };
            let folders = [
                (crate::daemon::socket::home(), "<phonedriver home>"),
                (std::env::home_dir().unwrap_or_default(), "~"),
            ]
            .map(|(f, words)| (f.display().to_string(), words));
            let replay = |d: &mut Value, file: &str| {
                if let Some(n) = kept {
                    d["replay"] = json!({"file": file, "steps": n, "from_launch": from_launch,
                        "notes": replay_notes(&steps)});
                }
            };
            if md {
                replay(&mut d, "steps.steps");
                let mut extra = screen_and_requests(client, &with, &d, &folders).await?;
                extra.steps = kept.map(|_| steps_text.clone());
                let report = crate::bug::markdown(&crate::why::shared(&d, &folders), &extra);
                return Ok(masked(client, &report).await?.trim_end().to_string());
            }
            let now = d["now"].as_u64().unwrap_or(0);
            let page = match text {
                true => output.unwrap_or_else(|| crate::why::default_name(now).into()),
                false => crate::bug::page_path(output, now)
                    .map_err(|e| Failure::Local(format!("cannot write the report: {e}")))?,
            };
            let file = kept.map(|_| page.with_extension("steps"));
            if let Some(file) = &file {
                store_steps(file, &steps)
                    .map_err(|e| Failure::Local(format!("cannot write {}: {e}", file.display())))?;
                replay(&mut d, &name(file));
            }
            if text {
                if let Some(file) = &file {
                    eprintln!("wrote {}", file.display());
                }
                if let Some(saved) = &saved {
                    eprintln!("{saved}");
                }
                let report = crate::why::report(&crate::why::shared(&d, &folders));
                return Ok(report.trim_end().to_string());
            }
            let shot = client
                .call("screenshot", with(json!({"marks": false, "inline": true})))
                .await
                .ok()
                .and_then(|r| decode::<ScreenshotResult>(&r).ok())
                .and_then(|s| s.data_b64);
            let mut extra = screen_and_requests(client, &with, &d, &folders).await?;
            extra.steps = kept.map(|_| steps_text.clone());
            let mut d = crate::why::shared(&d, &folders);
            crate::bug::add_now(&mut d, &extra, shot.as_deref());
            let bytes = crate::why::write(&page, &d)
                .map_err(|e| Failure::Local(format!("cannot write {}: {e}", page.display())))?;
            let told = match g.json {
                true => {
                    let mut told = json!({"path": page, "steps_path": file, "steps": steps.len(),
                        "bytes": bytes, "seconds": crate::why::span_s(&d),
                        "calls": d["calls"].as_array().map_or(0, Vec::len), "crashes": crate::why::crashes(&d),
                        "video": !d["video"].is_null(), "video_path": video_path});
                    if let Some(why) = &video_error {
                        told["video_error"] = json!(why);
                    }
                    told.to_string()
                }
                false => format!(
                    "{}{} · nothing was sent anywhere",
                    crate::why::wrote(&page, file.as_deref(), &d, bytes),
                    saved.map(|s| format!(" · {s}")).unwrap_or_default()
                ),
            };
            match video_error {
                Some(_) => Err(Failure::Report(told)),
                None => Ok(told),
            }
        }
        _ => unreachable!("execute_verb sends only scenes verbs here"),
    }
}

/// How long the last picture of a saved video lasts.
const LAST_PICTURE_US: u64 = 100_000;

/// Whether `bug --video` can write a file of this name: `.mp4`, or `.h264` for the raw Annex B stream.
fn video_name(path: &std::path::Path) -> Result<(), String> {
    match raw_stream(path) {
        Some(_) => Ok(()),
        None => Err(format!(
            "--video writes a .mp4 or a .h264 file, and {} is neither",
            path.display()
        )),
    }
}

fn raw_stream(path: &std::path::Path) -> Option<bool> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mp4" => Some(false),
        "h264" => Some(true),
        _ => None,
    }
}

/// Writes the video of a `why` answer to `path`, owner-only, and says what it holds.
fn save_video(path: &std::path::Path, video: &Value) -> Result<String, String> {
    let bytes = |v: &Value| {
        v.as_str()
            .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
            .unwrap_or_default()
    };
    let units: Vec<&Value> = video["units"].as_array().into_iter().flatten().collect();
    if units.is_empty() {
        return Err("no video was kept for this device".into());
    }
    let config = bytes(&video["config"]);
    let at = |u: &Value| u["t"].as_u64().unwrap_or(0);
    let took = format!(
        "{} pictures over {:.1} s",
        units.len(),
        at(units[units.len() - 1]).saturating_sub(at(units[0])) as f64 / 1000.0
    );
    let cannot = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    if raw_stream(path) == Some(true) {
        let mut raw = config;
        for u in &units {
            raw.extend(bytes(&u["data"]));
        }
        crate::private::write(path, &raw).map_err(cannot)?;
        return Ok(took);
    }
    let mut decoder = DisplayStream::new().map_err(|e| format!("cannot read the video: {e:?}"))?;
    let (width, height) = units
        .iter()
        .find_map(|u| {
            let mut unit = config.clone();
            unit.extend(bytes(&u["data"]));
            let picture = decoder.decode(&unit).ok().flatten()?;
            Some((picture.width, picture.height))
        })
        .ok_or("the video's size cannot be read from it: write it as .h264 instead")?;
    let mut recording = Recording::create(path, width, height).map_err(cannot)?;
    let unit = |u: &Value, config: bool, data: Vec<u8>| AccessUnit {
        pts_us: u["pts"].as_u64().unwrap_or(0),
        config,
        keyframe: u["key"] == true,
        data,
    };
    recording
        .push(&unit(&Value::Null, true, config), 0)
        .map_err(cannot)?;
    for (i, u) in units.iter().enumerate() {
        let lasts = units.get(i + 1).map_or(LAST_PICTURE_US, |next| {
            at(next).saturating_sub(at(u)).saturating_mul(1000)
        });
        recording
            .push(&unit(u, false, bytes(&u["data"])), lasts)
            .map_err(cannot)?;
    }
    recording.finish().map_err(cannot)?;
    Ok(took)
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
            } else if key == crate::matrix::NETWORK {
                crate::matrix::network(v).map_err(Failure::Local)?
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

/// The screen's snapshot with source lines and the requests that failed, read now, with what `why::shared` and the
/// daemon's mask take out of text handed on.
async fn screen_and_requests(
    client: &mut Client,
    with: &impl Fn(Value) -> Value,
    d: &Value,
    folders: &[(String, &str)],
) -> Result<crate::bug::Extras, Failure> {
    let screen = client
        .call(
            "snapshot",
            with(json!({"source": true, "folder": std::env::current_dir().ok()})),
        )
        .await
        .ok()
        .and_then(|r| decode::<Observation>(&r).ok())
        .map(|o| o.text);
    let requests = client
        .call(
            "logs",
            with(json!({"net": true, "failed": true, "head": 20})),
        )
        .await
        .ok()
        .map(|r| show_requests(&r, true));
    let seen = crate::why::shared(
        &json!({"device": d["device"], "named": d["named"], "screen": screen, "requests": requests}),
        folders,
    );
    let mut extra = crate::bug::Extras {
        screen: None,
        requests: None,
        steps: None,
    };
    for (key, held) in [
        ("screen", &mut extra.screen),
        ("requests", &mut extra.requests),
    ] {
        if let Some(text) = seen[key].as_str() {
            *held = Some(masked(client, text).await?);
        }
    }
    Ok(extra)
}
