use super::*;

/// A steps file being run again.
pub(crate) struct Replay {
    pub file: String,
    pub steps: Vec<Value>,
    pub from: usize,
    pub screens: Option<PathBuf>,
    pub run: Option<String>,
    pub any_build: bool,
    /// Stop at a step after which the app crashed, with the crash in the failure's `crashed` (decision D235).
    pub stop_at_crash: bool,
    /// The last step to run, when not the file's last.
    pub until: Option<usize>,
    /// Go on after an assertion that failed, and answer with all that did (decision D383).
    pub keep_going: bool,
    /// Find the control of a step again when it is gone (decision D385), and write the steps back when asked.
    pub heal: bool,
    pub write: bool,
    /// The steps whose target holds a blank: what fills it is the caller's word, so none of them is healed (D665).
    blanked: std::collections::BTreeSet<usize>,
    /// The people the steps name, when the file is a scene (decision D340).
    pub names: Vec<String>,
    /// The device given to each of them.
    pub people: Vec<(String, String)>,
    /// Reads the screen after each step, for `matrix --text`.
    pub probe: Option<crate::matrix::Probe>,
    /// Where a `shot` step puts its picture, for `store-shots`.
    pub shots: Option<crate::storeshots::Sink>,
    /// Interruptions between the steps, for `--chaos`.
    pub chaos: Option<crate::chaos::Chaos>,
    /// Conditions held after every step, for `--invariant` (decision D1121).
    pub invariants: Vec<crate::assertion::Invariant>,
    /// Reads the screen, picture and time after each step, for `diff-builds`.
    pub watch: Option<crate::diffbuilds::Watch>,
    /// Where a step's install path is looked for: the MCP server's folder, else the working directory.
    pub folder: Option<PathBuf>,
}

/// An action of a replay with a `perf` invariant counts its own frames, so the check reads that step's.
fn count_frames(params: &mut Value) {
    let mut orders: Vec<Value> = params["expect"].as_array().cloned().unwrap_or_default();
    if !orders.iter().any(|o| o == "perf") {
        orders.push(json!("perf"));
    }
    params["expect"] = Value::Array(orders);
}

/// A replayed step's outcome after its reply was turned into a failure or its touch sent again, still saying the
/// crash that reply held: the daemon counts it as said and no later reply names it (decision D861).
pub(super) fn keeping_crash(
    outcome: Result<Value, Failure>,
    crashed: Option<Value>,
    simulator: bool,
) -> Result<Value, Failure> {
    let Some(crashed) = crashed else {
        return outcome;
    };
    let note = crash_note(&json!({ "crashed": crashed }));
    match outcome {
        Ok(mut r) => {
            if r["crashed"].is_null() {
                r["crashed"] = crashed;
            } else if r["crashed"] != crashed {
                let said = r["summary"].as_str().unwrap_or_default();
                r["summary"] = json!(format!("{said}{note}"));
            }
            Ok(r)
        }
        Err(Failure::Rpc(mut e)) => {
            match e.data.as_object_mut() {
                Some(data) if !data.contains_key("fault") => {
                    data.insert("fault".into(), crashed);
                    if simulator {
                        data.insert("simulator".into(), json!(true));
                    }
                }
                _ => e.message.push_str(&note),
            }
            Err(Failure::Rpc(e))
        }
        Err(Failure::Local(m)) => Err(Failure::Local(format!("{m}{note}"))),
        Err(report) => Err(report),
    }
}

/// ` · crashed: <what>` for a replayed step after which the app stopped, so a replay of a bug report shows the bug.
pub(super) fn crash_note(reply: &Value) -> String {
    let kind = match reply["crashed"]["not_responding"] == true {
        true => "not responding",
        false => "crashed",
    };
    reply["crashed"]["what"]
        .as_str()
        .map(|what| format!(" · {kind}: {what}"))
        .unwrap_or_default()
}

/// The lines a reply ends with for an app that crashed or that Android declared unanswering. A Simulator's logs cannot
/// be read, so its crash points at `why` while macOS has written no report, and else at nothing.
pub(crate) fn fault_lines(c: &Crashed, simulator: bool) -> String {
    let when = match c.earlier {
        true => "before this action, and no reply has said so",
        false => "during this action",
    };
    let Crashed { app, what, .. } = c;
    if c.not_responding {
        return format!(
            "not responding: {app} stopped answering {when}: {what}\nhint: `snapshot` shows what is in front now; if Android put its \"isn't responding\" dialog up, its buttons close the app or wait for it"
        );
    }
    let hint = if !simulator {
        format!("\nhint: `phonedriver logs {app}` prints its last log lines")
    } else if what.starts_with("exited on ") || what.ends_with("no crash report yet") {
        "\nhint: `phonedriver bug --text` names the function once macOS has written the report"
            .into()
    } else {
        String::new()
    };
    format!("crashed: {app} stopped {when}: {what}{hint}")
}

/// The screen after a replayed step against the screenshot kept for it.
pub(super) enum Screen {
    Kept,
    /// With what was left out of the comparison.
    Same(Vec<String>),
    /// Pixels changed in this many regions and no text did.
    Silent(usize, Vec<String>),
}

impl Replay {
    /// The steps of `file` from step `from`, its blanks filled with `vars` and a new `{{run}}` id.
    pub fn read(
        file: &std::path::Path,
        from: usize,
        vars: Vec<(String, String)>,
    ) -> Result<Replay, Failure> {
        let text = std::fs::read_to_string(file)
            .map_err(|e| Failure::Local(format!("cannot read {}: {e}", file.display())))?;
        Replay::parse(&file.display().to_string(), &text, from, vars)
    }

    /// `read` for steps already in hand, named `name` in what is said of them. A line that starts with `#` is a
    /// note, not a step.
    pub fn parse(
        name: &str,
        text: &str,
        from: usize,
        vars: Vec<(String, String)>,
    ) -> Result<Replay, Failure> {
        let (lines, steps): (Vec<usize>, Vec<Value>) = text
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
            .map(|(i, l)| {
                serde_json::from_str::<Value>(l)
                    .map(|step| (i + 1, step))
                    .map_err(|e| {
                        Failure::Local(format!("line {} of {name} is not a step: {e}", i + 1))
                    })
            })
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .unzip();
        let names = crate::scene::names(name, &steps, &lines).map_err(Failure::Local)?;
        let mut values: std::collections::BTreeMap<String, String> = vars.into_iter().collect();
        if values.contains_key(variables::RUN) {
            return Err(Failure::Local(format!(
                "`{}` is filled in by phonedriver, with a new id for each replay; choose another name",
                variables::RUN
            )));
        }
        let id = variables::run_id();
        values.insert(variables::RUN.into(), id.clone());
        let name = name.to_string();
        let blanked = steps
            .iter()
            .enumerate()
            .filter(|(_, step)| {
                ["target", "into"]
                    .iter()
                    .any(|field| !variables::names_in(&step["params"]["action"][field]).is_empty())
            })
            .map(|(i, _)| i)
            .collect();
        let (steps, used) = variables::fill(&steps, from, &values)
            .map_err(|missing| missing_variables(&name, &missing))?;
        Ok(Replay {
            file: name,
            steps,
            from,
            screens: None,
            any_build: false,
            run: used.contains(variables::RUN).then_some(id),
            stop_at_crash: false,
            until: None,
            keep_going: false,
            heal: false,
            write: false,
            blanked,
            names,
            people: Vec::new(),
            probe: None,
            shots: None,
            chaos: None,
            invariants: Vec::new(),
            watch: None,
            folder: None,
        })
    }

    /// What a step does, in words that do not depend on the refs of the run it was saved from.
    pub(crate) fn describe(step: &Value) -> String {
        if let Some(block) = step[crate::scene::TOGETHER].as_array() {
            let each: Vec<String> = block.iter().map(Replay::describe).collect();
            return format!("together: {}", each.join("; "));
        }
        if let Some(who) = step[crate::scene::WHO].as_str() {
            let mut own = step.clone();
            if let Some(fields) = own.as_object_mut() {
                fields.remove(crate::scene::WHO);
            }
            return format!("{who}: {}", Replay::describe(&own));
        }
        if let Some(what) = step["manual"].as_str() {
            return what.to_string();
        }
        let params = &step["params"];
        let action = &params["action"];
        let target =
            |t: &Value| match (t["text"].as_str(), t["id"].as_str(), t["point"].as_object()) {
                (Some(text), ..) => format!(" \"{text}\""),
                (None, Some(id), _) => format!(" {id}"),
                (None, None, Some(p)) => format!(" {},{}", p["x"], p["y"]),
                _ => String::new(),
            };
        match step["method"].as_str().unwrap_or_default() {
            "act" if action["kind"] == "set" => {
                let persona = action["persona"]
                    .as_str()
                    .map(|name| format!("--persona {name}"));
                let fields: Vec<String> = action["fields"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|f| {
                        let name = match (
                            f["field"]["text"].as_str(),
                            f["field"]["id"].as_str(),
                            f["field"]["point"].as_object(),
                        ) {
                            (Some(text), ..) => text.to_string(),
                            (None, Some(id), _) => id.to_string(),
                            (None, None, Some(p)) => format!("{},{}", p["x"], p["y"]),
                            _ => String::new(),
                        };
                        match (f["secret_env"].as_str(), f["value"].as_str()) {
                            (Some(var), _) => format!("\"{name}=${var}\""),
                            (None, Some(value)) => format!("\"{name}={value}\""),
                            (None, None) => format!("\"{name}\""),
                        }
                    })
                    .collect();
                let said: Vec<String> = persona.into_iter().chain(fields).collect();
                format!("set {}", said.join(" "))
            }
            "act" => {
                let kind = action["kind"].as_str().unwrap_or("act");
                let what = match (action["url"].as_str(), action["app"].as_str()) {
                    (Some(url), Some(app)) => format!(" {url} --app {app}"),
                    _ => ["app", "url", "key", "direction"]
                        .iter()
                        .find_map(|f| action[*f].as_str())
                        .map(|v| format!(" {v}"))
                        .unwrap_or_default(),
                };
                let typed = match (action["secret_env"].as_str(), action["text"].as_str()) {
                    (Some(name), _) => format!(" secret ${name}"),
                    (None, Some(t)) => format!(" \"{t}\""),
                    (None, None) => String::new(),
                };
                let on = ["target", "into", "until", "from", "at"]
                    .iter()
                    .map(|f| target(&action[*f]))
                    .find(|t| !t.is_empty())
                    .unwrap_or_default();
                let into = if typed.is_empty() || on.is_empty() {
                    ""
                } else {
                    " into"
                };
                let collect = action["collect"]
                    .as_u64()
                    .map(|n| format!(" --collect {n}"))
                    .unwrap_or_default();
                let select = action["select"]
                    .as_str()
                    .map(|v| format!(" --select {v}"))
                    .unwrap_or_default();
                format!("{kind}{what}{typed}{into}{on}{collect}{select}")
            }
            "assert" => crate::assertion::describe(params),
            "check" => match params["equals"].as_str() {
                Some(e) => format!("check{} = \"{e}\"", target(&params["target"])),
                None => format!("check{}", target(&params["target"])),
            },
            "wait" => {
                let c = &params["condition"];
                if let Some(state) = c["vpn"].as_str() {
                    return format!("wait vpn:{state}");
                }
                if let Some(pattern) = c["log"]["pattern"].as_str() {
                    return format!("wait log:{pattern}");
                }
                if let Some(pattern) = c["notification"]["pattern"].as_str() {
                    return format!("wait notification:{pattern}");
                }
                if let Some(text) = c["request"].as_str() {
                    return format!("wait request:{text}");
                }
                if let Some(what) = c["human"]["what"].as_str() {
                    return format!("wait for a person: {what}");
                }
                match (target(&c["appears"]), target(&c["gone"])) {
                    (appears, _) if !appears.is_empty() => format!("wait{appears}"),
                    (_, gone) if !gone.is_empty() => format!("wait gone:{}", gone.trim_start()),
                    _ => "wait settled".into(),
                }
            }
            "shell" => format!("shell {}", params["command"].as_str().unwrap_or_default()),
            "network" => match params["profile"].as_str() {
                Some(name) => format!("sensor network {name}"),
                None => "sensor network clear".into(),
            },
            "location" => match (params["at"].as_str(), params["route"].as_str()) {
                (Some(at), _) => format!("sensor location {at}"),
                (None, Some(route)) => format!(
                    "sensor location walk {}",
                    route
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(40)
                        .collect::<String>()
                ),
                _ => "sensor location clear".into(),
            },
            "camera" => match (
                params["qr"].as_str(),
                params["from"].as_str().or(params["from_device"].as_str()),
            ) {
                (Some(text), _) => format!("sensor camera show qr:{text}"),
                (None, Some(from)) => format!("sensor camera shows the screen of {from}"),
                _ if params["clear"] == true => "sensor camera clear".into(),
                _ => "sensor camera show".into(),
            },
            "app" => {
                let target = ["path", "app"]
                    .iter()
                    .find_map(|f| params[*f].as_str())
                    .map(|v| format!(" {v}"))
                    .unwrap_or_default();
                let permissions: String = params["permissions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|p| format!(" {p}"))
                    .collect();
                format!(
                    "apps {}{target}{permissions}",
                    params["action"].as_str().unwrap_or_default()
                )
            }
            "shot" => format!("shot \"{}\"", params["name"].as_str().unwrap_or_default()),
            "screenshot" => "screenshot".into(),
            method => format!("{method} {params}"),
        }
    }

    /// A storage invariant compares with how the app's data was before the first step, unless the session already
    /// has a baseline for it. One per device.
    async fn baselines(
        &self,
        client: &mut Client,
        last: usize,
        with: &(dyn Fn(&Value, Value) -> Value + Sync),
    ) -> Result<(), Failure> {
        let steps: Vec<&Value> = self.steps[self.from - 1..last]
            .iter()
            .flat_map(crate::scene::each)
            .collect();
        let mut taken = std::collections::BTreeSet::new();
        for step in &steps {
            let who = step[crate::scene::WHO].as_str();
            if !taken.insert(who) {
                continue;
            }
            let launched = steps
                .iter()
                .filter(|s| s[crate::scene::WHO].as_str() == who)
                .map(|s| &s["params"]["action"])
                .filter(|a| a["kind"] == "launch")
                .find_map(|a| a["app"].as_str());
            let mut params = json!({"begin": true, "if_none": true});
            if let Some(app) = launched {
                params["app"] = json!(app);
            }
            client.call("storage", with(step, params)).await?;
        }
        Ok(())
    }

    /// Every `--invariant` after step `n`: the first that does not hold, and how to go on from there.
    async fn still_holds(
        &self,
        client: &mut Client,
        with: &(dyn Fn(Value) -> Value + Sync),
        n: usize,
    ) -> Result<(), (Failure, String)> {
        for invariant in &self.invariants {
            let mut params = invariant.params.clone();
            params["unsaved"] = json!(true);
            let Err(failure) = client.call("assert", with(params)).await else {
                continue;
            };
            let spec = &invariant.spec;
            let failure = match failure {
                Failure::Rpc(mut e) => {
                    let how = match e.code {
                        -32032 => "broke",
                        _ => "could not be checked",
                    };
                    e.message = format!("invariant `{spec}` {how} after it: {}", e.message);
                    if let Some(data) = e.data.as_object_mut() {
                        data.insert("invariant".into(), json!(spec));
                    }
                    Failure::Rpc(e)
                }
                Failure::Local(m) => Failure::Local(format!(
                    "invariant `{spec}` could not be checked after it: {m}"
                )),
                report @ Failure::Report(_) => report,
            };
            let total = self.steps.len();
            let on = if n < total {
                format!(
                    "or go on without this step: `phonedriver replay {}{} --from {}`",
                    self.file,
                    crate::scene::flags(&self.people),
                    n + 1
                )
            } else {
                "it was the last one".into()
            };
            return Err((
                failure,
                format!("Step {n} ran. Fix what the invariant names and replay again, {on}."),
            ));
        }
        Ok(())
    }

    /// Runs one saved action. Typed text must be confirmed in its field, as a live `type` reply confirms it: a step
    /// whose field shows other text, or whose text cannot be confirmed, fails. A `type --submit` is sent without its
    /// Enter, which goes out only once the text is confirmed, because a field that closes on Enter leaves nothing to
    /// confirm and a wrong number would already be saved.
    async fn act(
        client: &mut Client,
        act: &(dyn Fn(Value) -> Value + Sync),
        mut action: Value,
        on: &Value,
        secret_field_only: Option<bool>,
        next: Option<Value>,
        saved: &Value,
    ) -> Result<Value, Failure> {
        let typing = action["kind"] == "type";
        let submit = typing && action["submit"] == true;
        if submit {
            action["submit"] = json!(false);
        }
        let mut params = act(action);
        add_saved_orders(&mut params, saved).map_err(Failure::Local)?;
        if !on.is_null() {
            params["on"] = on.clone();
        }
        if let Some(next) = next.as_ref().filter(|_| !submit) {
            params["next"] = next.clone();
        }
        if let Some(only) = secret_field_only {
            params["secret_field_only"] = json!(only);
        }
        let mut r = client.call("act", params).await?;
        if typing && r["verified"] != true {
            let u = &r["unverified"];
            let mut why = String::from(if r["verified"] == false {
                "the text did not land as typed"
            } else {
                "nothing on screen confirms the text landed"
            });
            if let Some(shows) = u["shows"].as_str() {
                why.push_str(&format!(": {shows}"));
            }
            if let Some(hint) = u["hint"].as_str() {
                why.push_str(&format!(" ({hint})"));
            }
            return Err(refused(&why));
        }
        if r["verified"] == false
            && r["summary"]
                .as_str()
                .is_some_and(|w| w.starts_with(crate::wire::NOT_CONFIRMED))
        {
            let mut why = r["summary"].as_str().unwrap_or_default().to_string();
            if let Some(hint) = r["unverified"]["hint"].as_str() {
                why.push_str(&format!(" ({hint})"));
            }
            return Err(refused(&why));
        }
        if submit {
            let mut enter = act(json!({"kind": "press", "key": "enter"}));
            add_saved_orders(&mut enter, saved).map_err(Failure::Local)?;
            if let Some(next) = next {
                enter["next"] = next;
            }
            let enter = client.call("act", enter).await?;
            let summary = format!(
                "{}, then {}",
                r["summary"].as_str().unwrap_or("typed"),
                enter["summary"].as_str().unwrap_or("pressed enter")
            );
            let changed = r["changed"] == true || enter["changed"] == true;
            r = enter;
            r["summary"] = json!(summary);
            r["changed"] = json!(changed);
            r["verified"] = json!(true);
        }
        Ok(r)
    }

    /// One step of a `together` block, on its own connection `client`, started when every step of the block has one
    /// (decision D1141): its answer, the milliseconds from that start to it, and the secrets it typed. It is not
    /// healed or tapped again.
    async fn branch(
        &self,
        mut client: Client,
        step: &Value,
        act: impl Fn(Value) -> Value + Sync,
        with: impl Fn(Value) -> Value + Sync,
        start: &tokio::sync::Barrier,
        any_field: bool,
    ) -> (Result<Value, Failure>, u64, Vec<String>) {
        let mut typed = Vec::new();
        start.wait().await;
        let since = std::time::Instant::now();
        let outcome = match step["method"].as_str() {
            Some("act") => match with_secret(&step["params"]["action"]) {
                Ok((action, secret)) => {
                    let field_only = (!secret.is_empty()).then_some(!any_field);
                    typed.extend(secret);
                    Replay::act(
                        &mut client,
                        &act,
                        action,
                        &step["on"],
                        field_only,
                        None,
                        &step["expect"],
                    )
                    .await
                }
                Err(why) => Err(refused(&why.message())),
            },
            Some("app") => match from_here(own_params(&step["params"]), self.folder.as_deref()) {
                Ok(params) => client.call("app", with(params)).await,
                Err(e) => Err(e),
            },
            Some("screenshot") => picture(&mut client, with(own_params(&step["params"]))).await,
            Some(method) => client.call(method, with(bounded(step, since))).await,
            None => Err(refused("this is not a step this version can run")),
        };
        (outcome, since.elapsed().as_millis() as u64, typed)
    }

    /// The failure that stops a replay at step `n` because the app crashed or stopped answering after it
    /// (`--stop-at-crash`, decision D235).
    async fn crash_stopped(
        &self,
        client: &mut Client,
        with: &(dyn Fn(Value) -> Value + Sync),
        n: usize,
        done: &[String],
        crashed: &Value,
        typed: &[String],
    ) -> Failure {
        let what = crashed["what"].as_str().unwrap_or_default();
        let hung = crashed["not_responding"] == true;
        let app = crashed["app"].as_str().unwrap_or_default();
        let why = refused(&match hung {
            true => format!("{app} {STOPPED_ANSWERING}: {what}"),
            false => format!("{app} crashed: {what}"),
        });
        let mut failure = self.stopped(client, with, n, done, why, None, typed).await;
        if let Failure::Rpc(e) = &mut failure
            && let Some(data) = e.data.as_object_mut()
        {
            let key = if hung { "not_responding" } else { "crashed" };
            data.insert(key.into(), json!(what));
        }
        failure
    }

    /// Refuses before any step runs when an app the steps launch is installed in another build than the one they
    /// were saved on: their screens may have changed. One read per app.
    async fn same_builds(
        &self,
        client: &mut Client,
        with: &(dyn Fn(&Value, Value) -> Value + Sync),
    ) -> Result<(), Failure> {
        let mut checked = std::collections::BTreeSet::new();
        for step in self.steps[self.from - 1..]
            .iter()
            .flat_map(crate::scene::each)
        {
            let (Some(app), Some(saved)) = (
                step["params"]["action"]["app"].as_str(),
                step["build"].as_str(),
            ) else {
                continue;
            };
            let params = with(step, json!({"app": app}));
            if !checked.insert((params["device"].to_string(), app)) {
                continue;
            }
            let now = client.call("build", params).await?;
            let Some(now) = now["build"].as_str().filter(|b| *b != saved) else {
                continue;
            };
            let whose = step[crate::scene::WHO]
                .as_str()
                .map(|who| format!(" on {who}'s device"))
                .unwrap_or_default();
            let Failure::Rpc(mut error) = refused(&format!(
                "{} was saved on {app} {saved}, and {now} is installed{whose}: {ANOTHER_BUILD}",
                self.file
            )) else {
                unreachable!()
            };
            if let Some(data) = error.data.as_object_mut() {
                data.insert(
                    "hint".into(),
                    json!("Replay with --any-build (MCP: any_build) to run it on this build, or save the steps again on it."),
                );
            }
            return Err(Failure::Rpc(error));
        }
        Ok(())
    }

    pub async fn play(
        &self,
        client: &mut Client,
        act: &(dyn Fn(Value) -> Value + Sync),
        with: &(dyn Fn(Value) -> Value + Sync),
        json: bool,
    ) -> Result<String, Failure> {
        let total = self.steps.len();
        if self.from == 0 || self.from > total {
            return Err(Failure::Local(format!(
                "{} has {}; there is no step {}",
                self.file,
                plural(total as u64, "step"),
                self.from
            )));
        }
        let last = self.until.map_or(total, |u| u.clamp(self.from, total));
        let ahead = &self.steps[self.from - 1..last];
        if let Some(n) = ahead
            .iter()
            .position(|s| s.get(crate::scene::TOGETHER).is_some())
            && let Some(flag) = [
                (self.screens.is_some(), "--screens"),
                (self.keep_going, "--keep-going"),
                (self.probe.is_some(), "matrix --text or --layout"),
                (self.watch.is_some(), "diff-builds"),
            ]
            .into_iter()
            .find_map(|(on, flag)| on.then_some(flag))
        {
            return Err(refused(&format!(
                "no step ran: step {} of {total} is a together block, and {flag} reads one device after each step, which a block of several at once does not have: run the scene without {flag}",
                self.from + n
            )));
        }
        let cast = crate::scene::bind(&self.file, &self.names, &self.people, client, with).await?;
        let device = match &cast {
            Some(_) => Value::Null,
            None => client.call("device", with(json!({}))).await?["device"].take(),
        };
        let on = |step: &Value, mut params: Value| {
            params["device"] = cast
                .as_ref()
                .map_or_else(|| device.clone(), |c| c.device(step));
            params
        };
        if cast.is_some() {
            for (i, step) in self.steps.iter().enumerate().take(last).skip(self.from - 1) {
                for step in crate::scene::each(step) {
                    if let Err(why) = with_secret(&step["params"]["action"]) {
                        return Err(refused(&format!(
                            "no step ran: step {} of {total} ({}) needs a secret, and {}",
                            i + 1,
                            Replay::describe(step),
                            why.message()
                        )));
                    }
                }
            }
        }
        if !self.any_build {
            self.same_builds(client, &|step: &Value, params: Value| {
                on(step, with(params))
            })
            .await?;
        }
        let measured = self.invariants.iter().any(|i| i.is("perf"));
        if self.invariants.iter().any(|i| i.is("storage")) {
            self.baselines(client, last, &|step: &Value, params: Value| {
                on(step, with(params))
            })
            .await?;
        }
        let started = std::time::Instant::now();
        let any_field = std::env::var(variables::SECRET_ANY_FIELD).is_ok_and(|v| v == "1");
        let mut typed = Vec::new();
        let mut done = Vec::new();
        let mut last_act = None;
        let mut held: Vec<Value> = Vec::new();
        let mut failed: Vec<Value> = Vec::new();
        let mut healed: Vec<Value> = Vec::new();
        let (mut kept, mut same) = (0u64, 0u64);
        let mut timings: Vec<Value> = Vec::new();
        let simulator = |step: &Value| {
            on(step, json!({}))["device"]
                .as_str()
                .is_some_and(|id| id.starts_with("sim:"))
        };
        for (i, step) in self.steps.iter().enumerate().take(last).skip(self.from - 1) {
            let since = std::time::Instant::now();
            if let Some(block) = step[crate::scene::TOGETHER].as_array() {
                crate::client::doing(format!("step {} of {total}", i + 1));
                let beside: &Client = client;
                let mut connections = Vec::new();
                let mut unconnected = Vec::new();
                for (inner, made) in block
                    .iter()
                    .zip(at_once(block.iter().map(|_| beside.beside())).await)
                {
                    match made {
                        Ok(c) => connections.push(c),
                        Err(failure) => unconnected.push((inner, failure)),
                    }
                }
                if let Some((first, failure)) = together_failed(unconnected) {
                    return Err(self
                        .stopped(
                            client,
                            &|params| on(first, with(params)),
                            i + 1,
                            &done,
                            failure,
                            None,
                            &typed,
                        )
                        .await);
                }
                let start = tokio::sync::Barrier::new(block.len());
                let since = std::time::Instant::now();
                let ran = at_once(block.iter().zip(connections).map(|(inner, connection)| {
                    self.branch(
                        connection,
                        inner,
                        |action| {
                            let mut params = on(inner, act(action));
                            if measured {
                                count_frames(&mut params);
                            }
                            params
                        },
                        |params| on(inner, with(params)),
                        &start,
                        any_field,
                    )
                }))
                .await;
                let mut lines = vec![format!(
                    "{}. together: {} at once in {:.1} s",
                    i + 1,
                    plural(block.len() as u64, "step"),
                    since.elapsed().as_secs_f64()
                )];
                let mut failures = Vec::new();
                let mut crash = None;
                for (inner, (outcome, ms, secret)) in block.iter().zip(ran) {
                    typed.extend(secret);
                    let (outcome, timed) = in_time(inner, ms, outcome);
                    let crashed = outcome
                        .as_ref()
                        .ok()
                        .and_then(|r| r.get("crashed").cloned());
                    let outcome = outcome.and_then(|r| match unexpected_exit(inner, &r) {
                        Some(why) => Err(refused(&why)),
                        None => Ok(r),
                    });
                    let outcome = match outcome {
                        Ok(r)
                            if changed_nothing(inner, &r)
                                && !(self.stop_at_crash && r["crashed"].is_object()) =>
                        {
                            Err(refused(
                                "it changed nothing this time; when it was saved it changed the screen",
                            ))
                        }
                        other => other,
                    };
                    match keeping_crash(outcome, crashed, simulator(inner)) {
                        Ok(r) => {
                            let who = cast.as_ref().map(|c| c.who(inner)).unwrap_or_default();
                            let said = r["summary"]
                                .as_str()
                                .map_or_else(|| Replay::describe(inner), str::to_string);
                            lines.push(format!(
                                "   {who}{said}{}{}",
                                timed_note(timed),
                                crash_note(&r)
                            ));
                            if let Some((ms, within)) = timed {
                                timings.push(json!({"step": i + 1, "as": inner[crate::scene::WHO], "ms": ms, "within_ms": within}));
                            }
                            if self.stop_at_crash
                                && crash.is_none()
                                && r["crashed"]["what"].is_string()
                            {
                                crash = Some((inner, r["crashed"].clone()));
                            }
                        }
                        Err(failure) => failures.push((inner, failure)),
                    }
                }
                done.push(lines.join("\n"));
                if let Some((first, failure)) = together_failed(failures) {
                    return Err(self
                        .stopped(
                            client,
                            &|params| on(first, with(params)),
                            i + 1,
                            &done,
                            failure,
                            None,
                            &typed,
                        )
                        .await);
                }
                if let Some((inner, crashed)) = crash {
                    return Err(self
                        .crash_stopped(
                            client,
                            &|params| on(inner, with(params)),
                            i + 1,
                            &done,
                            &crashed,
                            &typed,
                        )
                        .await);
                }
                for inner in block {
                    if let Err((failure, hint)) = self
                        .still_holds(client, &|params| on(inner, with(params)), i + 1)
                        .await
                    {
                        return Err(self
                            .stopped(
                                client,
                                &|params| on(inner, with(params)),
                                i + 1,
                                &done,
                                failure,
                                Some(hint),
                                &typed,
                            )
                            .await);
                    }
                }
                continue;
            }
            let (act, with) = (
                &|action| {
                    let mut params = on(step, act(action));
                    if measured {
                        count_frames(&mut params);
                    }
                    params
                },
                &|params| on(step, with(params)),
            );
            let mut hint = None;
            let mended;
            let mut mended_note = None;
            let step = if self.heal && !self.blanked.contains(&i) {
                match heal_step(client, with, step).await {
                    Ok(Some((new, record))) => {
                        mended_note = record["why"].as_str().map(str::to_string);
                        healed.push(json!({"step": i, "field": record["field"], "target": record["target"], "near": record["near"], "why": record["why"]}));
                        mended = new;
                        &mended
                    }
                    Ok(None) => step,
                    Err(failure) => {
                        return Err(self
                            .stopped(client, with, i + 1, &done, failure, None, &typed)
                            .await);
                    }
                }
            } else {
                step
            };
            crate::client::doing(format!("step {} of {total}", i + 1));
            if let Some(chaos) = &self.chaos
                && i + 1 > self.from
                && step.get(crate::scene::WITHIN).is_none()
                && !crate::chaos::spends_or_deletes(&Replay::describe(step))
                && let Some(kind) = chaos.pick(i + 1)
            {
                chaos.inject(client, with, i + 1, kind).await?;
            }
            let outcome = match (step["manual"].as_str(), step["method"].as_str()) {
                (Some(what), _) => Err(refused(what)),
                (None, Some("act")) => match with_secret(&step["params"]["action"]) {
                    Ok((action, secret)) => {
                        let field_only = (!secret.is_empty()).then_some(!any_field);
                        typed.extend(secret);
                        let next =
                            self.screens
                                .is_none()
                                .then(|| {
                                    touched_next(self.steps.get(i + 1).filter(|n| {
                                        n[crate::scene::WHO] == step[crate::scene::WHO]
                                    }))
                                })
                                .flatten();
                        let again = (step["changed"] == true
                            && action["kind"] == "tap"
                            && on(step, json!({}))["device"]
                                .as_str()
                                .is_some_and(|id| id.starts_with("sim:")))
                        .then(|| (action.clone(), next.clone()));
                        let first = Replay::act(
                            client,
                            act,
                            action,
                            &step["on"],
                            field_only,
                            next,
                            &step["expect"],
                        )
                        .await;
                        match (first, again) {
                            (Ok(mut r), Some((action, next))) if touch_was_dropped(&r) => {
                                crate::client::doing(format!(
                                    "step {} of {total}, checking the first touch",
                                    i + 1
                                ));
                                let crashed = r.get("crashed").cloned();
                                let second = match simulator_answers(client, with).await {
                                    Err(why) => Err(why),
                                    Ok(Touch::Landed) => {
                                        let said = r["summary"].as_str().unwrap_or_default();
                                        r["summary"] = json!(format!(
                                            "{said} (the first touch landed late; not tapped again)"
                                        ));
                                        r["changed"] = json!(true);
                                        Ok(r)
                                    }
                                    Ok(Touch::Dropped)
                                        if r["summary"].as_str().is_some_and(|s| {
                                            s.contains("approved by the human")
                                        }) =>
                                    {
                                        Err(refused(
                                            "the tap the person allowed drew nothing; it is not sent again, because it may have done what it was allowed to do: `snapshot` to see, and replay from this step with a new approval if it did not",
                                        ))
                                    }
                                    Ok(Touch::Dropped) => Replay::act(
                                        client,
                                        act,
                                        action,
                                        &step["on"],
                                        field_only,
                                        next,
                                        &step["expect"],
                                    )
                                    .await
                                    .map(|mut r| {
                                        let said = r["summary"].as_str().unwrap_or_default();
                                        r["summary"] = json!(format!(
                                            "{said} (tapped again: the first touch drew nothing)"
                                        ));
                                        r
                                    }),
                                };
                                keeping_crash(second, crashed, true)
                            }
                            (first, _) => first,
                        }
                    }
                    Err(why) => {
                        hint = Some(secret_hint(&why, i + 1, total));
                        Err(refused(&why.message()))
                    }
                },
                (None, Some("wait"))
                    if step["params"]["condition"]["human"].is_object()
                        && !crate::client::can_ask_a_person() =>
                {
                    hint = Some(format!(
                        "Run the replay in a terminal, or have the person do this by hand and replay with `--from {}`.",
                        i + 2
                    ));
                    Err(refused(&format!(
                        "a person is needed here, and this run has no terminal to ask them on: {}",
                        step["params"]["condition"]["human"]["what"]
                            .as_str()
                            .unwrap_or_default()
                    )))
                }
                (None, Some("assert")) => {
                    let mut params = bounded(step, since);
                    let folder = std::path::Path::new(&self.file)
                        .parent()
                        .unwrap_or(std::path::Path::new(""));
                    let named = params["baseline"].as_str().map(crate::assertion::beside);
                    match named {
                        Some(Err(why)) => Err(refused(&why)),
                        _ => match crate::assertion::attach_baseline(&mut params, folder) {
                            Ok(()) => client.call("assert", with(params)).await,
                            Err(failure) => Err(failure),
                        },
                    }
                }
                (
                    None,
                    Some(
                        method @ ("wait" | "check" | "shell" | "setting" | "location" | "network"),
                    ),
                ) => client.call(method, with(bounded(step, since))).await,
                (None, Some("screenshot")) => {
                    picture(client, with(own_params(&step["params"]))).await
                }
                (None, Some("app")) => {
                    match from_here(own_params(&step["params"]), self.folder.as_deref()) {
                        Ok(params) => client.call("app", with(params)).await,
                        Err(e) => Err(e),
                    }
                }
                (None, Some("camera")) => {
                    let mut params = own_params(&step["params"]);
                    let from = params
                        .as_object_mut()
                        .and_then(|p| p.remove("from"))
                        .and_then(|f| f.as_str().map(str::to_string));
                    match (from, &cast) {
                        (Some(name), Some(c)) if !c.has(&name) => Err(refused(&format!(
                            "this step shows {name}'s screen, and {name} is not in this scene"
                        ))),
                        (Some(name), cast) => {
                            let device = cast.as_ref().map_or_else(|| json!(name), |c| c.of(&name));
                            match screen_of(client, device).await {
                                Ok(image) => {
                                    params["image_b64"] = json!(image);
                                    params["from"] = json!(name);
                                    client.call("camera", with(params)).await
                                }
                                Err(e) => Err(e),
                            }
                        }
                        (None, _) => client.call("camera", with(params)).await,
                    }
                }
                (None, Some("shot")) => {
                    crate::storeshots::take(self.shots.as_ref(), client, with, &step["params"])
                        .await
                }
                (None, Some("files")) => {
                    let mut params = own_params(&step["params"]);
                    if let Some(folder) = files_folder() {
                        params["folder"] = json!(folder);
                    }
                    client.call("files", with(params)).await
                }
                _ => Err(refused("this is not a step this version can run")),
            };
            let ms = since.elapsed().as_millis() as u64;
            let (outcome, timed) = in_time(step, ms, outcome);
            let crashed = outcome
                .as_ref()
                .ok()
                .and_then(|r| r.get("crashed").cloned());
            let outcome = outcome.and_then(|r| match unexpected_exit(step, &r) {
                Some(why) => Err(refused(&why)),
                None => Ok(r),
            });
            let outcome = match outcome {
                Ok(r)
                    if changed_nothing(step, &r)
                        && !(self.stop_at_crash && r["crashed"].is_object()) =>
                {
                    Err(refused(
                        "it changed nothing this time; when it was saved it changed the screen",
                    ))
                }
                other => other,
            };
            let outcome = keeping_crash(outcome, crashed, simulator(step));
            if self.stop_at_crash
                && let Ok(r) = &outcome
                && r["crashed"]["what"].is_string()
            {
                return Err(self
                    .crash_stopped(client, with, i + 1, &done, &r["crashed"], &typed)
                    .await);
            }
            let replied = outcome.as_ref().ok().map(|r| {
                let ms = |key: &str| r[key].as_u64().and_then(|ms| u32::try_from(ms).ok());
                (
                    (
                        ms("settle_ms"),
                        ms("drawn_ms"),
                        r["perf"]["stall_ms"]
                            .as_u64()
                            .and_then(|ms| u32::try_from(ms).ok()),
                    ),
                    r["crashed"]["what"].as_str().map(str::to_string),
                )
            });
            let mut line = match outcome {
                Ok(r) => {
                    let line = format!(
                        "{}. {}{}{}",
                        i + 1,
                        cast.as_ref().map(|c| c.who(step)).unwrap_or_default(),
                        r["summary"]
                            .as_str()
                            .map_or_else(|| Replay::describe(step), str::to_string),
                        if r["verified"] == true {
                            " · verified"
                        } else {
                            ""
                        }
                    );
                    let line = match &mended_note {
                        Some(why) => format!("{line} · healed: {why}"),
                        None => line,
                    } + &timed_note(timed);
                    if let Some((ms, within)) = timed {
                        timings.push(json!({"step": i + 1, "as": step[crate::scene::WHO], "ms": ms, "within_ms": within}));
                    }
                    let line = line + &crash_note(&r);
                    if is_assertion(step) {
                        held.push(json!({
                            "step": i + 1,
                            "ok": true,
                            "summary": r["summary"],
                        }));
                    }
                    if paths::arrival(step).is_none() {
                        last_act = (step["method"] == "act").then_some(r);
                    }
                    line
                }
                Err(Failure::Rpc(e))
                    if self.keep_going
                        && is_assertion(step)
                        && matches!(e.code, -32032 | -32027) =>
                {
                    failed.push(json!({
                        "step": i + 1,
                        "ok": false,
                        "kind": e.data["kind"],
                        "expected": e.data["expected"],
                        "actual": e.data["actual"],
                        "waited_ms": e.data["waited_ms"],
                        "error": e.message,
                    }));
                    done.push(format!(
                        "{}. {} failed: {}",
                        i + 1,
                        Replay::describe(step),
                        e.message
                    ));
                    if let Err((failure, hint)) = self.still_holds(client, with, i + 1).await {
                        return Err(self
                            .stopped(client, with, i + 1, &done, failure, Some(hint), &typed)
                            .await);
                    }
                    continue;
                }
                Err(failure) => {
                    return Err(self
                        .stopped(client, with, i + 1, &done, failure, hint, &typed)
                        .await);
                }
            };
            if let Some(dir) = &self.screens {
                match screen(client, with, dir, i + 1).await {
                    Ok(Screen::Kept) => kept += 1,
                    Ok(Screen::Same(without)) => {
                        same += 1;
                        line.push_str(&compared_without(&without));
                    }
                    Ok(Screen::Silent(n, without)) => {
                        same += 1;
                        line.push_str(&format!(
                            " · screen: {} changed, no text",
                            plural(n as u64, "region")
                        ));
                        line.push_str(&compared_without(&without));
                    }
                    Err((failure, hint)) => {
                        return Err(self
                            .stopped(client, with, i + 1, &done, failure, hint, &typed)
                            .await);
                    }
                }
            }
            done.push(line);
            if let Some(probe) = &self.probe {
                probe.look(client, with, i + 1).await;
            }
            if let (Some(watch), Some((times, crashed))) = (&self.watch, replied) {
                watch.look(client, with, i + 1, times, crashed).await;
            }
            if let Err((failure, hint)) = self.still_holds(client, with, i + 1).await {
                return Err(self
                    .stopped(client, with, i + 1, &done, failure, Some(hint), &typed)
                    .await);
            }
        }
        let with = &|params| on(&self.steps[last - 1], with(params));
        if !failed.is_empty() {
            let mut all = held.clone();
            all.extend(failed.iter().cloned());
            all.sort_by_key(|a| a["step"].as_u64());
            let lines: Vec<String> = failed
                .iter()
                .map(|f| {
                    format!(
                        "step {} of {total} ({}): {}",
                        f["step"],
                        Replay::describe(&self.steps[f["step"].as_u64().unwrap_or(1) as usize - 1]),
                        f["error"].as_str().unwrap_or_default()
                    )
                })
                .collect();
            let Failure::Rpc(mut error) = refused("") else {
                unreachable!()
            };
            error.code = -32032;
            error.message = format!(
                "{} of {} failed:\n{}",
                failed.len(),
                plural(held.len() as u64 + failed.len() as u64, "assertion"),
                lines.join("\n")
            );
            error.data = json!({
                "assertions": all,
                "hint": format!("Fix the app or the expected values, then replay {} again; every other step ran.", self.file),
            });
            return Err(Failure::Rpc(error));
        }
        if self.write && !healed.is_empty() {
            write_healed(&self.file, &healed)?;
        }
        let devices = cast
            .as_ref()
            .map(|c| format!(" on {}", plural(c.count() as u64, "device")))
            .unwrap_or_default();
        let ran = done.len() as u64;
        let verified = self.steps[self.from - 1..last]
            .iter()
            .filter(|s| s["params"]["action"]["kind"] == "type")
            .count() as u64;
        let asserted = self.steps[self.from - 1..last]
            .iter()
            .filter(|s| {
                s["method"] == "assert"
                    || (s["method"] == "check" && s["params"]["equals"].is_string())
            })
            .count() as u64;
        let ms = started.elapsed().as_millis() as u64;
        let landed = match self.steps[..last]
            .last()
            .filter(|_| last == total)
            .and_then(paths::arrival)
        {
            Some(text) => {
                let screen = client
                    .call("snapshot", with(json!({"elements": true})))
                    .await?;
                let seen = screen["elements"].as_array().map_or(&[][..], Vec::as_slice);
                if let Err(why) = paths::arrived(&self.steps[total - 1], seen) {
                    return Err(self
                        .stopped(
                            client,
                            with,
                            total,
                            &done[..done.len() - 1],
                            refused(&why),
                            None,
                            &typed,
                        )
                        .await);
                }
                Some((
                    text,
                    screen["text"].as_str().unwrap_or_default().to_string(),
                ))
            }
            None => None,
        };
        if json {
            let mut out = json!({"ok": true, "steps": ran, "verified": verified, "ms": ms});
            if asserted > 0 {
                out["asserted"] = json!(asserted);
                out["assertions"] = json!(held);
            }
            if !self.invariants.is_empty() {
                out["invariants"] = self.invariants.iter().map(|i| json!(i.spec)).collect();
            }
            if !timings.is_empty() {
                out["latency"] = json!(timings);
            }
            if !healed.is_empty() {
                out["healed"] = json!(healed);
                out["written"] = json!(self.write);
            }
            let mut weak = true;
            if let Some((text, _)) = &landed {
                out["arrived"] = json!(text);
                if self.steps[total - 1]["also_before"] == true {
                    out["also_before"] = json!(true);
                } else {
                    weak = false;
                }
            }
            if weak && let Some(r) = last_act {
                out["last_act"] = r;
            }
            if let Some(run) = &self.run {
                out["run"] = json!(run);
            }
            if self.screens.is_some() {
                out["screens"] = json!({"same": same, "kept": kept});
            }
            if let Some(c) = &cast {
                out["devices"] = json!(c.count());
            }
            return Ok(out.to_string());
        }
        let run = self
            .run
            .as_ref()
            .map(|id| format!(" (run {id})"))
            .unwrap_or_default();
        let mut checked = if verified > 0 {
            format!(", {} verified", plural(verified, "typed text"))
        } else {
            String::new()
        };
        if asserted > 0 {
            checked.push_str(&format!(", {} held", plural(asserted, "assertion")));
        }
        if !self.invariants.is_empty() {
            checked.push_str(&format!(
                ", {} held after each step",
                plural(self.invariants.len() as u64, "invariant")
            ));
        }
        if !healed.is_empty() {
            checked.push_str(&format!(", {} healed", plural(healed.len() as u64, "step")));
            checked.push_str(&if self.write {
                format!(" and written to {}", self.file)
            } else {
                format!("; `replay {} --heal --write` saves them there", self.file)
            });
        }
        if self.screens.is_none()
            && let Some((text, screen)) = &landed
        {
            let landed = if self.steps[total - 1]["also_before"] == true {
                format!(
                    "ended on {text:?}, which the screen before the last step showed too, so it is no sign the last step worked"
                )
            } else {
                format!("arrived at {text:?}")
            };
            return Ok(format!(
                "{landed} · {}{devices} in {:.1} s{checked}{run}\n{screen}",
                plural(ran, "step"),
                ms as f64 / 1000.0
            ));
        }
        let mut out = format!(
            "replayed {}{devices} in {:.1} s{checked}{run}\n{}",
            plural(ran, "step"),
            ms as f64 / 1000.0,
            done.join("\n")
        );
        if let Some(dir) = &self.screens {
            let dir = dir.display();
            out.push('\n');
            out.push_str(&match (same, kept) {
                (0, k) => format!(
                    "kept {} in {dir}; a replay with --screens {dir} compares each step's screen with them",
                    plural(k, "screen")
                ),
                (s, 0) => format!("{} matched those in {dir}", plural(s, "screen")),
                (s, k) => format!(
                    "{} matched those in {dir}, and {k} new kept there",
                    plural(s, "screen")
                ),
            });
        }
        if let Some(screen) = screen_now(client, with).await {
            match self.steps[last - 1][crate::scene::WHO].as_str() {
                Some(who) => out.push_str(&format!("\nscreen now ({who}):\n")),
                None => out.push_str("\nscreen now:\n"),
            }
            out.push_str(&screen);
        }
        Ok(out)
    }

    /// The failure of step `n`, with what ran before it, the screen, and how to go on from here. The message is
    /// masked by the daemon and with the secrets this replay typed, because a comparison's text is read here from a
    /// screenshot that may show one (decision D105).
    #[allow(clippy::too_many_arguments)]
    async fn stopped(
        &self,
        client: &mut Client,
        with: &(dyn Fn(Value) -> Value + Sync),
        n: usize,
        done: &[String],
        failure: Failure,
        hint: Option<String>,
        typed: &[String],
    ) -> Failure {
        let total = self.steps.len();
        let step = Replay::describe(&self.steps[n - 1]);
        let mut error = match failure {
            Failure::Rpc(e) => e,
            Failure::Local(m) => match refused(&m) {
                Failure::Rpc(e) => e,
                _ => return Failure::Local(m),
            },
            report @ Failure::Report(_) => return report,
        };
        let landmark = paths::arrival(&self.steps[n - 1]);
        let device = self.steps[n - 1][crate::scene::WHO].as_str().map(|who| {
            (
                who,
                with(json!({}))["device"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            )
        });
        let on = device
            .as_ref()
            .map(|(_, d)| format!(" on {d}"))
            .unwrap_or_default();
        let mut text = match landmark {
            Some(mark) => format!(
                "the path did not arrive at {mark:?}: step {n} of {total} ({step}) failed{on}: {}",
                error.message
            ),
            None => format!("step {n} of {total} ({step}) failed{on}: {}", error.message),
        };
        for line in done {
            text.push('\n');
            text.push_str(line);
        }
        if let Some(screen) = screen_now(client, with).await {
            text.push_str("\nscreen now:\n");
            text.push_str(&screen);
        }
        let own = if error.code == INTERRUPTED {
            let from = |n| {
                format!(
                    "`phonedriver replay {}{} --from {n}`",
                    self.file,
                    crate::scene::flags(&self.people)
                )
            };
            Some(if n < total {
                format!(
                    "Look at the screen above. If step {n} did not land, run {}; if it did, {}.",
                    from(n),
                    from(n + 1)
                )
            } else {
                format!(
                    "Look at the screen above. If step {n} did not land, run {}; it is the last step.",
                    from(n)
                )
            })
        } else {
            error.data["hint"]
                .as_str()
                .filter(|_| about_the_device(error.code))
                .map(str::to_string)
        };
        let hint = hint.or(own).unwrap_or_else(|| {
            if let Some((who, d)) = &device {
                let rest = if n < total {
                    format!(
                        ", then replay the scene from step {} for the {} left: `phonedriver replay {}{} --from {}`",
                        n + 1,
                        plural((total - n) as u64, "step"),
                        self.file,
                        crate::scene::flags(&self.people),
                        n + 1
                    )
                } else {
                    "; it is the last one".into()
                };
                format!("Do step {n} yourself as {who} on {d}{rest}.")
            } else if landmark.is_some() {
                format!(
                    "Every step before it ran, and nothing was tapped after it. Go on from the screen above; if the app changed, save the path again, or edit the last line of {} to what the screen shows now.",
                    self.file
                )
            } else if n < total {
                format!(
                    "Do step {n} yourself, then replay the same file from step {} for the {} left.",
                    n + 1,
                    plural((total - n) as u64, "step")
                )
            } else {
                format!("Do step {n} yourself; it is the last one.")
            }
        });
        let text = masked(client, &text).await.unwrap_or(text);
        error.message = crate::daemon::secrets::masked_with(&text, typed);
        if let Some(data) = error.data.as_object_mut() {
            data.insert("hint".into(), json!(hint));
            data.insert("step".into(), json!(n));
        }
        Failure::Rpc(error)
    }
}

/// A saved step that changed the screen and changed nothing this time, except a `set` or an action that waited
/// `until` something, which may find the screen as it wants it.
fn changed_nothing(step: &Value, reply: &Value) -> bool {
    step["changed"] == true
        && reply["changed"] == false
        && step["params"]["action"]["kind"] != "set"
        && step["params"]["action"]["until"].is_null()
}

/// The failure of a `together` block, naming each person whose step failed, with the device of the first for the
/// screen the failure shows; `None` when every step ran (decision D1141).
fn together_failed(failures: Vec<(&Value, Failure)>) -> Option<(&Value, Failure)> {
    let said = |inner: &Value, why: &str| {
        format!(
            "{}'s step of the together block ({}) failed: {why}",
            inner[crate::scene::WHO].as_str().unwrap_or_default(),
            Replay::describe(inner)
        )
    };
    let others: Vec<String> = failures
        .iter()
        .skip(1)
        .map(|(inner, f)| said(inner, &f.message()))
        .collect();
    let (first, failure) = failures.into_iter().next()?;
    let all = |m: &str| {
        std::iter::once(said(first, m))
            .chain(others.iter().cloned())
            .collect::<Vec<_>>()
            .join("; ")
    };
    let failure = match failure {
        Failure::Rpc(mut e) => {
            e.message = all(&e.message);
            Failure::Rpc(e)
        }
        Failure::Local(m) => Failure::Local(all(&m)),
        report => report,
    };
    Some((first, failure))
}

/// How long past its `within_ms` a wait is still read, so that something that came right at the budget is seen and
/// measured rather than cut off by the clock's grain.
const WITHIN_SLACK_MS: u64 = 50;

/// The step's own parameters, with the timeout of a wait or assert that has `within_ms` cut to what is left of that
/// budget since `since`, so that what never comes fails at the budget (decision D1176).
fn bounded(step: &Value, since: std::time::Instant) -> Value {
    let mut params = own_params(&step["params"]);
    let Some(within) = step[crate::scene::WITHIN].as_u64() else {
        return params;
    };
    let asked = match step["method"].as_str() {
        Some("wait") if params["condition"]["human"].is_object() => crate::wire::HANDOFF_TIMEOUT_MS,
        Some("wait") => phonedriver_core::settle::Config::action()
            .timeout
            .as_millis() as u64,
        Some("assert") => crate::daemon::actor::ASSERT_WAIT.as_millis() as u64,
        _ => return params,
    };
    let spent = since.elapsed().as_millis() as u64;
    let left = within.saturating_add(WITHIN_SLACK_MS).saturating_sub(spent);
    params["timeout_ms"] = json!(params["timeout_ms"].as_u64().unwrap_or(asked).min(left));
    params
}

/// A step's answer and `ms`, its milliseconds from the start of its line, against its `within_ms`: what came later
/// than that is a refusal, and a wait that gave up at the budget says so (decisions D1142, D1176).
fn in_time(
    step: &Value,
    ms: u64,
    outcome: Result<Value, Failure>,
) -> (Result<Value, Failure>, Option<(u64, u64)>) {
    let Some(within) = step[crate::scene::WITHIN].as_u64() else {
        return (outcome, None);
    };
    let over =
        format!("over its {within} ms (\"within_ms\"), counted from the end of the step before it");
    match outcome {
        Ok(_) if ms > within => (
            Err(refused(&format!(
                "what it waited for arrived after {ms} ms, {over}"
            ))),
            None,
        ),
        Ok(r) => (Ok(r), Some((ms, within))),
        Err(Failure::Rpc(mut e)) if ms >= within && matches!(e.code, -32013 | -32032) => {
            e.message = format!("{} · not there after {ms} ms, {over}", e.message);
            (Err(Failure::Rpc(e)), None)
        }
        Err(f) => (Err(f), None),
    }
}

/// A `screenshot` step: the daemon keeps the picture and the replay says where.
async fn picture(client: &mut Client, params: Value) -> Result<Value, Failure> {
    let mut r = client.call("screenshot", params).await?;
    let summary = format!(
        "screenshot {} {}x{}",
        r["path"].as_str().unwrap_or_default(),
        r["width"],
        r["height"]
    );
    r["summary"] = json!(summary);
    Ok(r)
}

fn timed_note(timed: Option<(u64, u64)>) -> String {
    timed
        .map(|(ms, within)| format!(" · {ms} ms of {within} ms"))
        .unwrap_or_default()
}

/// Polls each of `futures` until all are done, so their waits overlap, and answers their outputs in their order.
async fn at_once<F: std::future::Future>(futures: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut running: Vec<std::pin::Pin<Box<F>>> = futures.map(Box::pin).collect();
    let mut out: Vec<Option<F::Output>> = running.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut waiting = false;
        for (future, done) in running.iter_mut().zip(out.iter_mut()) {
            if done.is_none() {
                match future.as_mut().poll(cx) {
                    std::task::Poll::Ready(v) => *done = Some(v),
                    std::task::Poll::Pending => waiting = true,
                }
            }
        }
        match waiting {
            true => std::task::Poll::Pending,
            false => std::task::Poll::Ready(()),
        }
    })
    .await;
    out.into_iter().flatten().collect()
}
