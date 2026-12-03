use super::*;

/// Observed in the replay evaluation (`docs/bench/replay.md`): files-new-folder saved two launches that had not worked
/// and two shell commands the agent used to look around, the reply said only "saved 8 steps", and all eight ran again
/// in every replay.
pub(super) const SAVED_STEP_CHARS: usize = 60;

/// `--var name=value`.
pub(super) fn parse_var(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((name, value)) if variables::is_name(name) => Ok((name.into(), value.into())),
        _ => Err("expected NAME=VALUE, where NAME has letters, digits, `_`, `-` or `.`".into()),
    }
}

/// A file's `{{name}}`s that no `--var` gave, with the example each blank holds, refused before any step runs.
pub(super) fn missing_variables(file: &str, missing: &[variables::Blank]) -> Failure {
    let named: Vec<String> = missing
        .iter()
        .map(|b| match &b.example {
            Some(e) => format!("{} (like \"{e}\")", b.name),
            None => b.name.clone(),
        })
        .collect();
    let Failure::Rpc(mut error) = refused(&format!(
        "{file} needs {} nobody gave: {}",
        plural(missing.len() as u64, "variable"),
        named.join(", ")
    )) else {
        unreachable!()
    };
    let give: Vec<String> = missing
        .iter()
        .map(|b| format!("--var {}=VALUE", b.name))
        .collect();
    if let Some(data) = error.data.as_object_mut() {
        data.insert("hint".into(), json!(format!(
            "Add {} (MCP: vars). {{{{{}}}}} is filled in by phonedriver; variables are not secrets, so they may show in replies.",
            give.join(" "),
            variables::RUN
        )));
    }
    Failure::Rpc(error)
}

/// Why a saved secret cannot be typed, and what to do about it.
pub(super) enum NoSecret {
    NoVariable,
    NotAllowed(String),
    Unset(String),
}

impl NoSecret {
    pub(super) fn message(&self) -> String {
        match self {
            NoSecret::NoVariable => {
                "this step types a secret but names no environment variable".into()
            }
            NoSecret::NotAllowed(name) => format!(
                "{name} is not a variable a replay may type: its name must begin {}",
                variables::SECRET_PREFIX
            ),
            NoSecret::Unset(name) => format!("{name} is not set"),
        }
    }
}

/// The text a saved secret names: the value of the environment variable `name`, which must begin with the prefix a
/// replay may read.
pub(super) fn secret_from_env(name: Option<&str>) -> Result<String, NoSecret> {
    let name = name.ok_or(NoSecret::NoVariable)?.to_string();
    if !name.starts_with(variables::SECRET_PREFIX) {
        return Err(NoSecret::NotAllowed(name));
    }
    std::env::var(&name)
        .ok()
        .filter(|t| !t.is_empty())
        .ok_or(NoSecret::Unset(name))
}

/// The action of a saved step with each secret it names filled in from this process's environment, and those
/// secrets. A `type` that is not a secret is returned as it is, and so is a `set` with no secret field.
pub(super) fn with_secret(action: &Value) -> Result<(Value, Vec<String>), NoSecret> {
    let mut action = action.clone();
    let mut found = Vec::new();
    if action["kind"] == "type" && action["secret"] == true {
        let text = secret_from_env(action["secret_env"].as_str())?;
        if let Some(fields) = action.as_object_mut() {
            fields.remove("secret_env");
            fields.insert("text".into(), json!(text));
        }
        found.push(text);
    }
    if action["kind"] == "set"
        && let Some(fields) = action["fields"].as_array_mut()
    {
        for field in fields.iter_mut().filter(|f| f["secret"] == true) {
            let text = secret_from_env(field["secret_env"].as_str())?;
            if let Some(one) = field.as_object_mut() {
                one.remove("secret_env");
                one.insert("value".into(), json!(text));
            }
            found.push(text);
        }
    }
    Ok((action, found))
}

/// The parameters of a saved step that is not an action, without the `device` and `share` the file may hold: a step
/// runs on the replay's own device and lease, as an action step does.
/// The folder `PHONEDRIVER_FILES` names. The daemon refuses a `files` call without one, and says how to set it.
pub(crate) fn files_folder() -> Option<std::path::PathBuf> {
    std::env::var_os(variables::FILES)
        .filter(|f| !f.is_empty())
        .map(std::path::PathBuf::from)
}

/// What a step's `act` is told of the step after it (`ActParams::next`, decision D127): the element that step taps
/// or types into, and the screen it was saved on. A step saved by position, a wait, a key and a launch name none.
/// A tap on a Simulator whose reply says nothing was drawn and the tree is as it was: the touch was dropped, as one
/// is when an app has just been restarted and takes none yet (decision D531). A reason the reply gives (disabled,
/// covered, not responding) is an answer, not a drop.
pub(super) fn touch_was_dropped(r: &Value) -> bool {
    r["changed"] == false
        && r["observation"]["changed"] != true
        && r["ok"] != false
        && matches!(
            r["nochange"]["reason"].as_str(),
            None | Some("undrawn" | "before")
        )
}

/// What a touch that drew nothing turned out to be once the Simulator answers promptly again.
pub(super) enum Touch {
    /// The screen changed while the Simulator was catching up: the touch was queued, not lost.
    Landed,
    /// Two reads in a row came back quickly and the screen is as it was: the touch was dropped.
    Dropped,
}

/// Waits for a Simulator that stalled to answer again (two reads in a row each under a second, up to ten seconds)
/// and says whether the screen changed meanwhile (decision D531). A stall that outlasts the cap stops the run.
pub(super) async fn simulator_answers(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
) -> Result<Touch, Failure> {
    const PROMPT: std::time::Duration = std::time::Duration::from_secs(1);
    const CAP: std::time::Duration = std::time::Duration::from_secs(10);
    let started = std::time::Instant::now();
    let mut quick = 0;
    loop {
        let read = std::time::Instant::now();
        let r = client
            .call("snapshot", with(json!({"diff": true, "no_settle": true})))
            .await?;
        if r["kind"] != "diff" || r["text"].as_str().is_some_and(|t| !t.is_empty()) {
            return Ok(Touch::Landed);
        }
        quick = if read.elapsed() < PROMPT {
            quick + 1
        } else {
            0
        };
        if quick == 2 {
            return Ok(Touch::Dropped);
        }
        if started.elapsed() >= CAP {
            return Err(refused(
                "the Simulator stopped answering for 10 s after the tap, so the tap was not repeated",
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

pub(super) fn touched_next(step: Option<&Value>) -> Option<Value> {
    let step = step.filter(|s| s["manual"].is_null() && s["method"] == "act")?;
    let action = &step["params"]["action"];
    let target = match action["kind"].as_str()? {
        "tap" => &action["target"],
        "type" => &action["into"],
        _ => return None,
    };
    if !target.is_object() || target.get("point").is_some() {
        return None;
    }
    let mut next = json!({"target": target});
    if !step["on"].is_null() {
        next["on"] = step["on"].clone();
    }
    Some(next)
}

/// A screenshot of `device`, as base64 of a PNG.
pub(super) async fn screen_of(client: &mut Client, device: Value) -> Result<String, Failure> {
    let r = client
        .call("screenshot", json!({"inline": true, "device": device}))
        .await?;
    r["data_b64"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| Failure::Local("the daemon sent no picture of that screen".into()))
}

pub(super) fn own_params(params: &Value) -> Value {
    let mut params = params.clone();
    if let Some(fields) = params.as_object_mut() {
        fields.remove("device");
        fields.remove("share");
        if fields.get("action").is_some_and(Value::is_null) {
            fields.remove("action");
        }
    }
    params
}

/// An `app` call as the daemon takes it. The daemon runs in a folder of its own, so an install's `path` goes absolute,
/// against `folder` (the MCP server's) or the working directory, and `given` keeps it as written for the saved step.
pub(super) fn from_here(
    mut params: Value,
    folder: Option<&std::path::Path>,
) -> Result<Value, Failure> {
    if params["action"] == "install"
        && let Some(given) = params["path"].as_str().map(str::to_string)
    {
        let path = folder.map_or_else(|| PathBuf::from(&given), |f| f.join(&given));
        let path = std::path::absolute(path)
            .map_err(|e| Failure::Local(format!("cannot resolve {given}: {e}")))?;
        params["path"] = json!(path);
        params["given"] = json!(given);
    }
    Ok(params)
}

pub(super) fn secret_hint(why: &NoSecret, n: usize, total: usize) -> String {
    let first = match why {
        NoSecret::NoVariable => format!(
            "Add \"secret_env\": \"{}1\" to the step and set it",
            variables::SECRET_PREFIX
        ),
        NoSecret::NotAllowed(_) => format!(
            "Rename the variable in the file to start with {} and set it",
            variables::SECRET_PREFIX
        ),
        NoSecret::Unset(name) => format!("Set {name} and replay again"),
    };
    let rest = if n < total {
        format!(
            "then replay the same file from step {} for the {} left.",
            n + 1,
            plural((total - n) as u64, "step")
        )
    } else {
        "it is the last step.".into()
    };
    let sep = if n < total { "," } else { ";" };
    format!("{first}, or type the secret yourself with `type --secret`{sep} {rest}")
}

/// Gives each typed secret of the steps about to be saved the name of the environment variable a replay reads it
/// from: `PHONEDRIVER_SECRET_1`, `_2`, ... in order. A person may rename them in the file.
pub(crate) fn name_secrets(steps: &mut [Value]) {
    let mut n = 0;
    for step in steps {
        let Some(action) = step.pointer_mut("/params/action") else {
            continue;
        };
        if action["kind"] == "type" && action["secret"] == true && action["secret_env"].is_null() {
            n += 1;
            action["secret_env"] = json!(format!("{}{n}", variables::SECRET_PREFIX));
        }
        if action["kind"] == "set"
            && let Some(fields) = action["fields"].as_array_mut()
        {
            for field in fields
                .iter_mut()
                .filter(|f| f["secret"] == true && f["secret_env"].is_null())
            {
                n += 1;
                field["secret_env"] = json!(format!("{}{n}", variables::SECRET_PREFIX));
            }
        }
    }
}

/// `save --as`: the steps each person's device kept since its last save, as one scene in the order they were done
/// (decision D341).
pub(super) async fn save_scene(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    file: &std::path::Path,
    people: &[(String, String)],
    g: &Globals,
) -> Result<String, Failure> {
    let shown = file.display().to_string();
    if people.len() < 2 {
        return Err(Failure::Local(
            "`save --as` saves a scene of two or more devices; save one device's steps with `--device`".into(),
        ));
    }
    if paths::named(file).is_some() {
        return Err(Failure::Local(format!(
            "a scene is not a path of one app: save it outside {}/",
            paths::DIR
        )));
    }
    let names: Vec<String> = people.iter().map(|(n, _)| n.clone()).collect();
    let Some(cast) = crate::scene::bind(&shown, &names, people, client, with).await? else {
        unreachable!("bind answers None only with no names and no people")
    };
    let mut kept = Vec::new();
    let mut over = false;
    for (name, _) in people {
        let mut params = with(json!({"keep": true}));
        params["device"] = cast.of(name);
        let r = client.call("journal", params).await?;
        over |= r["over"] == true;
        let steps = r["steps"].as_array().cloned().unwrap_or_default();
        let order = r["order"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .collect();
        kept.push((name.clone(), steps, order));
    }
    let counts: Vec<(String, usize)> = kept.iter().map(|(n, s, _)| (n.clone(), s.len())).collect();
    let mut steps = crate::scene::merged(kept);
    crate::scene::name_screens(&mut steps, &cast);
    name_secrets(&mut steps);
    let held = client.call("expect", json!({})).await?;
    keep_orders(&mut steps, &held["orders"], &g.expect).map_err(Failure::Local)?;
    if !steps.is_empty() {
        store_steps(file, &steps)
            .map_err(|e| Failure::Local(format!("cannot write {shown}: {e}")))?;
        for (name, n) in counts.iter().filter(|(_, n)| *n > 0) {
            let mut params = with(json!({"drop": n}));
            params["device"] = cast.of(name);
            client.call("journal", params).await?;
        }
    }
    if g.json {
        return Ok(json!({"path": file, "steps": steps.len(), "over": over}).to_string());
    }
    let mut out = show_saved(&shown, &steps, over);
    if steps.is_empty() {
        return Ok(out);
    }
    let idle: Vec<&str> = counts
        .iter()
        .filter(|(_, n)| *n == 0)
        .map(|(name, _)| name.as_str())
        .collect();
    let bound: Vec<(String, String)> = people
        .iter()
        .filter(|(name, _)| !idle.contains(&name.as_str()))
        .cloned()
        .collect();
    if !idle.is_empty() {
        out.push_str(&format!(
            "\n{} did nothing since the last save, so the scene has no step for them",
            idle.join(" and ")
        ));
    }
    out.push_str(&format!(
        "\nreplay the scene with `phonedriver replay {shown}{}`",
        crate::scene::flags(&bound)
    ));
    Ok(out)
}

/// `save`: the steps that went into the file, one line each, and how many of them a replay cannot be sure of.
pub(crate) fn show_saved(path: &str, steps: &[Value], over: bool) -> String {
    if steps.is_empty() {
        return format!(
            "nothing to save: this session has done no action since its last save ({path} is as it was)"
        );
    }
    let mut out = format!("saved {} to {path}", plural(steps.len() as u64, "step"));
    for (i, step) in steps.iter().enumerate() {
        let what = Replay::describe(step);
        let cut: String = what.chars().take(SAVED_STEP_CHARS).collect();
        let more = if cut.len() < what.len() { "…" } else { "" };
        out.push_str(&format!("\n{}. {cut}{more}", i + 1));
    }
    if steps.len() > 1 {
        out.push_str(
            "\nthe file holds one step a line: delete the line of a step that was a detour",
        );
    }
    if let Some(text) = steps.last().and_then(paths::lands_on) {
        out.push_str(&format!(
            "\nit is a path: the last step waits for {text}, the screen this run ended on, and `launch` names the path. Edit that line if another text tells the screen better."
        ));
    }
    let unread: Vec<String> = steps
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let a = &s["params"]["action"];
            let text = a["text"]
                .as_str()
                .filter(|t| a["kind"] == "type" && !t.is_empty())?;
            let read = steps[i..].iter().any(|later| {
                later["params"]["condition"]["appears"]["text"] == text
                    || later["params"]["equals"] == text
            });
            let cut: String = text.chars().take(SAVED_STEP_CHARS).collect();
            let more = if cut.len() < text.len() { "…" } else { "" };
            (!read).then(|| format!("\"{cut}{more}\""))
        })
        .collect();
    if !unread.is_empty() {
        out.push_str(&format!(
            "\nno step reads back {} after typing it: to check what the app kept, end with a `check` of its label that `equals` it, or a `wait` for it, on a screen that shows it (`wait` matches a phone number however the app formats it)",
            unread.join(", ")
        ));
    }
    for note in replay_notes(steps) {
        out.push('\n');
        out.push_str(&note);
    }
    if over {
        out.push_str(&format!(
            "\nonly the first {} steps were kept",
            crate::daemon::journal::MAX
        ));
    }
    out
}

/// What a replay of `steps` cannot do by itself: taps by position, secrets to set, steps only a person can do, and
/// hand-offs. `save` and `why` say the same (decision D275).
pub(crate) fn replay_notes(steps: &[Value]) -> Vec<String> {
    let count = |field: &str| steps.iter().filter(|s| !s[field].is_null()).count() as u64;
    let mut notes = Vec::new();
    let by_position = count("by_position");
    if by_position > 0 {
        notes.push(format!(
            "{by_position} of them tap a position, because no text singles out the element: they hold only while the layout does"
        ));
    }
    let names: Vec<&str> = steps
        .iter()
        .flat_map(|s| {
            let action = &s["params"]["action"];
            let fields = action["fields"].as_array().into_iter().flatten();
            action["secret_env"]
                .as_str()
                .into_iter()
                .chain(fields.filter_map(|f| f["secret_env"].as_str()))
        })
        .collect();
    if !names.is_empty() {
        notes.push(format!(
            "the secret text is not in the file: set {} before replaying (rename a variable in the file if you like)",
            names.join(", ")
        ));
    }
    let manual = count("manual");
    if manual > 0 {
        notes.push(format!(
            "{manual} of them need a person or a model (a secret): a replay stops there"
        ));
    }
    let handoffs = steps
        .iter()
        .filter(|s| s["params"]["condition"]["human"].is_object())
        .count();
    if handoffs > 0 {
        notes.push(format!(
            "{handoffs} of them hand the phone to a person: a replay tells them and waits, and one with no terminal stops there"
        ));
    }
    notes
}

/// A listing as lines, `Download/report.pdf · 48213 bytes · 3m ago`, newest first, then how many older files were
/// left out. `folder` is the one folder that was asked for.
pub(super) fn listed(files: &[Value], r: &Value, folder: Option<&str>) -> String {
    let now = r["now"].as_u64().unwrap_or_default();
    let mut lines: Vec<String> = files
        .iter()
        .filter_map(|f| serde_json::from_value::<phonedriver_core::files::Entry>(f.clone()).ok())
        .map(|f| f.line(now))
        .collect();
    let more = r["more"].as_u64().unwrap_or_default();
    if lines.is_empty() {
        let places = phonedriver_core::files::PULL_FROM.join(", ");
        lines.push(format!("no files in {}", folder.unwrap_or(&places)));
    }
    if let Some(unnamed) = r["unnamed"].as_u64() {
        lines.push(format!(
            "left out for their names: {unnamed} (a name with a quote, `$` or a control character, or over 200 bytes, cannot be pulled)"
        ));
    }
    if more > 0 {
        lines.push(format!("{more} more, older"));
        if folder.is_none() {
            lines
                .push("hint: `phonedriver files list DCIM/Camera` shows more of one folder".into());
        }
    }
    lines.join("\n")
}

/// The landmark of a run about to be saved as a path of `app` (decision D118): a wait for what the screen it ended
/// on shows. Refused for an app the run was never in, so a mistyped id does not hide the path from `launch`, and on
/// a screen with no text to tell it by.
pub(super) async fn arrival(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    file: &std::path::Path,
    app: &str,
    steps: &[Value],
    before: Option<&[Value]>,
) -> Result<Value, Failure> {
    let screen = client
        .call("snapshot", with(json!({"elements": true})))
        .await?;
    let was_in = paths::apps(steps, screen["header"]["app"]["id"].as_str());
    if !was_in.contains(app) {
        let apps: Vec<&str> = was_in.into_iter().collect();
        return Err(Failure::Local(format!(
            "{} would be a path of {app}, and this run was never in {app}: it was in {}. Name the folder after the app's id.",
            file.display(),
            apps.join(", ")
        )));
    }
    paths::landmark_after(
        screen["elements"].as_array().map_or(&[][..], Vec::as_slice),
        before,
    )
    .ok_or_else(|| {
        Failure::Local(format!(
            "{} was not saved: a path ends by waiting for the screen it arrived on, and this screen shows no text to tell it by. End the run on a screen with a title, or save it outside {}/ as plain steps.",
            file.display(),
            paths::DIR
        ))
    })
}
