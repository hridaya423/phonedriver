use super::*;

/// Why a batch cannot be sent, when the daemon on this connection is older than its `check_same` step, or when the
/// step reads a reading this call does not hold. Both are refused here, before the call goes out: a batch that has
/// run has tapped and typed. The daemon reads the same grammar before its first step (decision D1325); this is what
/// keeps a daemon older than the step from hearing it at all, and what tells a call that went on after an approval
/// why the reading its suffix names is not in it.
fn check_same_refusal(client: &Client, steps: &[Value], earlier: &Earlier) -> Option<Failure> {
    let first = steps
        .iter()
        .position(|step| step["kind"] == crate::wire::CHECK_SAME)?;
    if !client.keeps_check_same() {
        return Some(Failure::Local(crate::wire::refused_step(
            first + 1,
            "the daemon on this connection is older than this client, and keeps no `check_same` step, so the value it reads could not be held to. Ask the user to run `phonedriver daemon stop`, then send this batch again: the next call starts the daemon of this build",
        )));
    }
    let Err(why) = crate::wire::check_same_plan(steps) else {
        return None;
    };
    let why = match earlier.steps {
        0 => why,
        ran => format!(
            "{why}. This call runs the steps after step {ran}, which already ran, so a reading bound before them is not here: the reply that ran it holds the value, and `equals` compares against that text"
        ),
    };
    Some(Failure::Local(why))
}

/// The wire form of a verb that acts on the screen: an `act` action, or `{"kind": "wait", ...}` for `wait`, which a
/// batch carries as a step. `secret` is the text of a `type --secret`.
pub(crate) fn step_json(verb: &Verb, secret: Option<&str>) -> Result<Value, Failure> {
    Ok(match verb {
        Verb::Tap(TapVerb {
            target,
            role,
            count,
            long,
            select,
            ..
        }) => {
            let mut t = parse_target(target);
            if let Some(role) = role {
                t["role"] = role_json(role)?;
            }
            let mut a = json!({"kind": "tap", "target": t});
            if let Some(c) = count {
                a["count"] = json!(c);
            }
            if let Some(l) = long {
                a["long"] = json!(l);
            }
            if let Some(value) = select {
                a["select"] = json!(value);
            }
            a
        }
        Verb::Swipe(SwipeVerb {
            direction,
            from,
            distance,
            fast,
            ..
        }) => {
            let mut a = json!({"kind": "swipe", "direction": direction, "fast": fast});
            if let Some(f) = from {
                a["from"] = parse_target(f);
            }
            if let Some(d) = distance {
                a["distance"] = json!(d);
            }
            a
        }
        Verb::Scroll(ScrollVerb {
            direction,
            within,
            until,
            max,
            collect,
            ..
        }) => {
            let mut a = json!({"kind": "scroll", "direction": direction});
            if let Some(limit) = collect {
                a["collect"] = json!(limit);
            }
            if let Some(w) = within {
                a["in"] = parse_target(w);
            }
            if let Some(u) = until {
                a["until"] = parse_target(u);
            }
            if let Some(m) = max {
                a["max"] = json!(m);
            }
            a
        }
        Verb::Drag(DragVerb { from, to, .. }) => {
            json!({"kind": "drag", "from": parse_target(from), "to": parse_target(to)})
        }
        Verb::Pinch(PinchVerb {
            direction,
            at,
            distance,
            ..
        }) => {
            let mut a = json!({"kind": "pinch", "direction": direction});
            if let Some(t) = at {
                a["at"] = parse_target(t);
            }
            if let Some(d) = distance {
                a["distance"] = json!(d);
            }
            a
        }
        Verb::Launch(LaunchVerb {
            app,
            grant,
            restart,
            jump,
            source,
            ..
        }) => {
            let mut a = json!({"kind": "launch", "app": app, "grant": grant, "restart": restart});
            if let Some(name) = jump {
                a["jump"] = json!(name);
            }
            if *source {
                a["source"] = json!(true);
            }
            a
        }
        Verb::Open(OpenVerb { url, app }) => json!({"kind": "open", "url": url, "app": app}),
        Verb::Type(TypeVerb {
            text,
            into,
            mode,
            submit,
            append,
            secret: is_secret,
            ..
        }) => {
            let text = secret.or(text.as_deref()).unwrap_or_default();
            let mut a = json!({"kind": "type", "text": text, "secret": is_secret, "submit": submit, "append": append});
            if let Some(i) = into {
                a["into"] = parse_target(i);
            }
            if let Some(m) = mode {
                a["mode"] = json!(m);
            }
            a
        }
        Verb::Set(SetVerb {
            fields,
            secret: named,
            persona,
            ..
        }) => {
            let mut all = Vec::new();
            for pair in fields {
                let (field, value) = pair.split_once('=').ok_or_else(|| {
                    Failure::Local(format!(
                        "`{pair}` is not `field=value`: name the field, then `=`, then the value\nexample: phonedriver set \"Name=Ada Lovelace\" \"Dark theme=on\""
                    ))
                })?;
                all.push(json!({"field": set_target(field)?, "value": value}));
            }
            if let Some(field) = named {
                all.push(json!({"field": set_target(field)?, "value": secret.unwrap_or_default(), "secret": true}));
            }
            let mut set = json!({"kind": "set", "fields": all});
            if let Some(name) = persona {
                if phonedriver_core::personas::get(name).is_none() {
                    return Err(Failure::Local(crate::daemon::actor::set::unknown_persona(
                        name,
                    )));
                }
                set["persona"] = json!(name);
            }
            set
        }
        Verb::Clear(ClearVerb { target, .. }) => {
            json!({"kind": "clear", "target": parse_target(target)})
        }
        Verb::Press(PressVerb { key, .. }) => json!({"kind": "press", "key": key}),
        Verb::Back => json!({"kind": "press", "key": "back"}),
        Verb::Home => json!({"kind": "press", "key": "home"}),
        Verb::Wait(WaitVerb {
            condition,
            app,
            until,
        }) => {
            json!({"kind": "wait", "condition": wait_asked(condition, app.as_deref(), until.as_deref())?})
        }
        Verb::Check(..) => {
            let mut step = check_json(verb);
            step["kind"] = json!("check");
            step
        }
        Verb::Find(FindVerb { text, role: None }) => json!({"kind": "snapshot", "find": text}),
        Verb::Snapshot(v)
            if !(v.diff
                || v.interactive
                || v.pixels
                || v.audit
                || v.layout
                || v.source
                || v.within.is_some()
                || v.max_lines.is_some()
                || v.save_fixture.is_some()) =>
        {
            json!({"kind": "snapshot"})
        }
        _ => {
            return Err(Failure::Local(
                "that command cannot be a step of a batch".into(),
            ));
        }
    })
}

/// The params of a `check`: its target, and `equals` and `as` when given.
pub(super) fn check_json(verb: &Verb) -> Value {
    let Verb::Check(CheckVerb {
        target,
        equals,
        name,
    }) = verb
    else {
        return Value::Null;
    };
    let mut p = json!({"target": parse_target(target)});
    if let Some(e) = equals {
        p["equals"] = json!(e);
    }
    if let Some(n) = name {
        p["as"] = json!(n);
    }
    p
}

/// Splits a command line into words: spaces separate them, single or double quotes keep spaces in one, a backslash
/// quotes the next character outside single quotes.
pub(super) fn split_words(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') | (None, '\\') => {
                cur.push(chars.next().ok_or("the line ends with a backslash")?);
            }
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started || !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if quote.is_some() {
        return Err("a quote is not closed".into());
    }
    if started || !cur.is_empty() {
        words.push(cur);
    }
    Ok(words)
}

/// One step of `phonedriver batch`, written as the command line it would be on its own.
pub(super) fn parse_step_line(line: &str) -> Result<Value, String> {
    use clap::{CommandFactory, FromArgMatches};
    let words = split_words(line)?;
    let first_line = |e: clap::Error| e.to_string().lines().next().unwrap_or_default().to_string();
    let matches = Cli::command()
        .try_get_matches_from(std::iter::once("phonedriver".to_string()).chain(words))
        .map_err(first_line)?;
    let typed = |a: &clap::Arg| {
        matches.value_source(a.get_id().as_str()) == Some(clap::parser::ValueSource::CommandLine)
    };
    let cli = Cli::from_arg_matches(&matches).map_err(first_line)?;
    let verb = cli.command.ok_or("the step is empty")?;
    let waits = matches!(&verb, Verb::Wait(..));
    // Issue #50: a step took the batch's options, ran without them and answered ok, so `press home --device` with
    // another device's id pressed home on the batch's device.
    if let Some(flag) = Cli::command()
        .get_arguments()
        .filter(|a| a.is_global_set() && typed(a))
        .find_map(|a| a.get_long().filter(|l| !(waits && *l == "timeout")))
    {
        return Err(format!(
            "`--{flag}` goes on the batch, not on a step{}",
            if flag == "timeout" {
                "; only a `wait` step takes its own"
            } else {
                ""
            }
        ));
    }
    if matches!(&verb, Verb::Type(TypeVerb { secret: true, .. })) {
        return Err("secret text cannot go in a batch; run `type --secret` on its own".into());
    }
    if matches!(
        &verb,
        Verb::Set(SetVerb {
            secret: Some(_),
            ..
        })
    ) {
        return Err("secret text cannot go in a batch; run `set --secret` on its own".into());
    }
    let mut step = step_json(&verb, None).map_err(|f| f.message())?;
    if let Some(ms) = cli.timeout.filter(|_| waits) {
        step["timeout_ms"] = json!(ms);
    }
    Ok(step)
}

/// Sends the steps as one `batch` call and prints the numbered steps and the one diff, or fails naming the step.
pub(crate) async fn run_batch(
    client: &mut Client,
    steps: Vec<Value>,
    g: &Globals,
    earlier: &Earlier,
) -> Result<String, Failure> {
    let sent = steps.len();
    if let Some(why) = check_same_refusal(client, &steps, earlier) {
        return Err(why);
    }
    let mut p = json!({"steps": steps});
    if guard_off(guard_env().as_deref()) {
        p["approval"] = json!(Approval::Autonomous);
    } else if let Some(a) = g.approval {
        p["approval"] = json!(a);
    }
    if let Some(shown) = &g.approved {
        p["approved"] = json!(shown);
    }
    if !g.ask.is_empty() {
        p["ask"] = json!(g.ask);
    }
    if let Some(d) = &g.device {
        p["device"] = json!(d);
    }
    if g.share {
        p["share"] = json!(true);
    }
    put_display(&mut p, g.display);
    if let Some(t) = g.timeout {
        p["timeout_ms"] = json!(t);
    }
    if let Some(t) = g.expect_change {
        p["expect_change_ms"] = json!(t);
    }
    if !g.expect.is_empty() {
        p["expect"] = json!(g.expect);
    }
    if g.reach {
        p["reach"] = json!(true);
    }
    let r = client.call("batch", p).await?;
    show_batch(&r, g.json, sent, earlier)
}

/// The steps a call ran before the ones now sent: a batch goes on from the step the guard held, and its reply counts
/// and lists the steps as the call gave them (decision D567).
#[derive(Debug, Default, Clone)]
pub(crate) struct Earlier {
    pub steps: usize,
    pub lines: Vec<String>,
}

pub(super) fn show_batch(
    result: &Value,
    json: bool,
    sent: usize,
    earlier: &Earlier,
) -> Result<String, Failure> {
    let r: BatchResult = decode(result)?;
    let total = earlier.steps + result["steps"].as_array().map_or(0, Vec::len);
    let alone = sent == 1 && earlier.steps == 0;
    let mut lines = net_lines(result);
    lines.extend(perf_lines(result));
    let said_before = lines.len();
    lines.extend(earlier.lines.iter().cloned());
    let simulator = r
        .observation
        .header
        .device
        .as_ref()
        .is_some_and(|d| d.id.starts_with("sim:"));
    for (i, s) in r.steps.iter().enumerate() {
        // A step's own "not responding" ends its summary, so only an earlier one needs lines of its own.
        let fault = s
            .crashed
            .as_ref()
            .filter(|c| !c.not_responding || c.earlier)
            .map(|c| fault_lines(c, simulator));
        if alone && !s.fields.is_empty() {
            lines.extend(s.fields.iter().map(FieldResult::line));
            lines.extend(fault.iter().flat_map(|f| f.lines().map(str::to_string)));
            continue;
        }
        let verified = match (&s.verified, &s.unverified) {
            (Some(true), _) => " · verified".to_string(),
            (Some(false), Some(u)) => format!(" · NOT verified: {}", u.shows),
            (Some(false), None) => " · NOT verified".to_string(),
            _ => String::new(),
        };
        let why = s
            .nochange
            .as_ref()
            .map(|n| format!(" · {}", n.words(&s.summary)))
            .unwrap_or_default();
        lines.push(format!(
            "{}. {}{verified}{why}",
            earlier.steps + i + 1,
            s.summary
        ));
        lines.extend(s.rows.iter().map(|row| format!("   {row}")));
        lines.extend(s.fields.iter().map(|f| format!("   {}", f.line())));
        if let Some(hint) = s
            .nochange
            .as_ref()
            .and_then(phonedriver_core::nochange::NoChange::hint)
        {
            lines.push(format!("   hint: {hint}"));
        }
        if let Some(u) = &s.unverified {
            lines.push(format!("   hint: {}", u.hint));
        }
        lines.extend(
            fault
                .iter()
                .flat_map(|f| f.lines().map(|l| format!("   {l}"))),
        );
    }
    if let Some(f) = &r.failed {
        let code = f.error["code"].as_i64().unwrap_or(-32603) as i32;
        let message = f.error["message"].as_str().unwrap_or_default();
        let mut text = match &f.set {
            Some(set) => {
                let at = set.done.len() + 1;
                let of = at + set.not_tried.len();
                let stopped = format!(
                    "set stopped at field {at} of {of}, {}: {message}",
                    set.field
                );
                if alone {
                    stopped
                } else {
                    format!(
                        "step {} of {} failed: {stopped}",
                        earlier.steps + f.step,
                        earlier.steps + sent
                    )
                }
            }
            None => format!(
                "step {} of {} failed: {message}",
                earlier.steps + f.step,
                earlier.steps + sent
            ),
        };
        for l in &lines {
            text.push('\n');
            text.push_str(l);
        }
        if let Some(set) = &f.set {
            let indent = if alone { "" } else { "   " };
            for field in &set.done {
                text.push_str(&format!("\n{indent}{}", field.line()));
            }
            if !set.not_tried.is_empty() {
                text.push_str(&format!(
                    "\n{indent}not tried: {}",
                    set.not_tried.join(", ")
                ));
            }
        }
        if !r.observation.text.is_empty() {
            text.push_str("\nscreen now, against what you last saw:\n");
            text.push_str(&r.observation.text);
        }
        let mut data = f.error["data"].clone();
        if let Some(hint) = data["hint"]
            .as_str()
            .filter(|_| !r.observation.text.is_empty())
        {
            data["hint"] = json!(hint.replacen(
                phonedriver_core::error::SNAPSHOT_TO_SEE,
                "Use what the screen above shows.",
                1
            ));
        }
        if let Some(o) = data.as_object_mut() {
            o.insert("step".into(), json!(f.step));
            o.insert("done".into(), json!(lines[said_before..]));
            if let Some(set) = &f.set {
                let fields: Vec<String> = set.done.iter().map(FieldResult::line).collect();
                o.insert("done_fields".into(), json!(fields));
            }
        }
        return Err(Failure::Rpc(crate::daemon::rpc::RpcError::new(
            code, text, data,
        )));
    }
    if json {
        return Ok(result.to_string());
    }
    let mut head = match r.steps.as_slice() {
        [only] if alone && !only.fields.is_empty() => format!("ok {}", only.summary),
        _ => format!("ok {}", plural(total as u64, "step")),
    };
    // A check, an assert and most waits only read the screen: there was nothing to settle and nothing to have changed.
    let acted = r.settled || r.settle_ms > 0;
    let mut redrawn = false;
    if acted && !r.settled {
        head.push_str(&format!(" · not settled after {}ms", r.settle_ms));
    } else if acted && !r.changed {
        head.push_str(&format!(" · no change after {}ms", r.settle_ms));
    } else if r.observation.kind == Kind::Full {
        head.push_str(" · new screen");
    } else if acted
        && r.observation.text.is_empty()
        && !r.steps.iter().any(|s| s.fields.iter().any(|f| !f.already))
    {
        head.push_str(" · no element changed");
        redrawn = r
            .steps
            .iter()
            .rfind(|s| !s.summary.starts_with(crate::wire::READ))
            .is_some_and(|s| s.nochange.is_none() && taps(&s.summary));
    }
    head.push_str(&animating_words(&r.animating));
    let mut out = vec![head];
    out.extend(lines);
    if !r.observation.text.is_empty() {
        out.push(r.observation.text);
    }
    if redrawn && said_before == 0 {
        out.push(REDRAWN.to_string());
    }
    Ok(out.join("\n"))
}

pub(super) fn role_json(word: &str) -> Result<Value, Failure> {
    phonedriver_core::element::Role::from_word(word)
        .and_then(|r| serde_json::to_value(r).ok())
        .ok_or_else(|| Failure::Local(format!("unknown role {word:?}; use a word from a snapshot line such as button, cell, textbox or switch")))
}
