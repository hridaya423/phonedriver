use super::*;

pub(super) async fn act_verb(
    client: &mut Client,
    verb: Verb,
    secret: Option<String>,
    g: &Globals,
) -> Result<String, Failure> {
    let with = |params: Value| on_device(g, params);
    let approval = guard_override(&verb, g.approval, guard_env().as_deref());
    let act = |action: Value| act_params(g, approval, action);
    match verb {
        Verb::Wait(WaitVerb {
            condition,
            app,
            until,
        }) => {
            let mut p =
                json!({"condition": wait_asked(&condition, app.as_deref(), until.as_deref())?});
            if let Some(t) = g.timeout {
                p["timeout_ms"] = json!(t);
            }
            if let Some(t) = g.expect_change {
                p["expect_change_ms"] = json!(t);
            }
            let asking = condition
                .strip_prefix("human:")
                .filter(|_| std::io::stderr().is_terminal());
            let r = match asking {
                Some(what) => {
                    let total = g.timeout.unwrap_or(crate::wire::HANDOFF_TIMEOUT_MS);
                    counting(what.trim(), total, client.call("wait", with(p))).await?
                }
                None => client.call("wait", with(p)).await?,
            };
            show_action(&r, g.json)
        }
        verb @ Verb::Check(..) => {
            let r = client.call("check", with(check_json(&verb))).await?;
            show_action(&r, g.json)
        }
        Verb::Assert(AssertVerb {
            args,
            region,
            tolerance,
            update,
        }) => {
            crate::assertion::run(
                client,
                &with,
                &args,
                (region.as_deref(), tolerance, update, g.timeout),
                g.json,
            )
            .await
        }
        verb @ (Verb::Tap(..)
        | Verb::Swipe(..)
        | Verb::Drag(..)
        | Verb::Pinch(..)
        | Verb::Scroll(..)
        | Verb::Launch(..)
        | Verb::Open(..)
        | Verb::Type(..)
        | Verb::Clear(..)
        | Verb::Press(..)
        | Verb::Back
        | Verb::Home) => {
            let action = step_json(&verb, secret.as_deref())?;
            let r = client.call("act", act(action)).await?;
            let mut shown = show_action(&r, g.json)?;
            if matches!(verb, Verb::Launch(..))
                && !g.json
                && let Some(app) = r["observation"]["header"]["app"]["id"].as_str()
                && let Some(line) = paths::listed(g.folder.as_deref().unwrap_or(".".as_ref()), app)
            {
                shown.push('\n');
                shown.push_str(&line);
            }
            if let Verb::Launch(LaunchVerb {
                app, jump: None, ..
            }) = &verb
                && !g.json
                && !g.mcp
                && let Ok(jumps) = client.call("jumps", with(json!({"app": app}))).await
                && let Some(line) = jumps["line"].as_str()
            {
                shown.push('\n');
                shown.push_str(line);
            }
            Ok(shown)
        }
        Verb::Shell(ShellVerb {
            command,
            grep,
            head,
            force,
            time_limit,
            secret: is_secret,
        }) => {
            let command = secret.or(command).unwrap_or_default();
            let force = forced(force, guard_env().as_deref());
            let mut p = json!({"command": command, "settle": !g.no_settle, "force": force, "secret": is_secret});
            if let Some(v) = grep {
                p["grep"] = json!(v);
            }
            if let Some(v) = head {
                p["head"] = json!(v);
            }
            if let Some(v) = time_limit {
                p["time_limit_s"] = json!(v);
            }
            if let Some(t) = g.timeout {
                p["timeout_ms"] = json!(t);
            }
            if let Some(t) = g.expect_change {
                p["expect_change_ms"] = json!(t);
            }
            let r = client.call("shell", with(p)).await?;
            show_shell(&r, g.json)
        }
        verb @ Verb::Set(..) => {
            let step = step_json(&verb, secret.as_deref())?;
            run_batch(client, vec![step], g, &Earlier::default()).await
        }
        Verb::Batch(BatchVerb { steps }) => {
            let steps = steps
                .iter()
                .enumerate()
                .map(|(i, line)| {
                    parse_step_line(line)
                        .map_err(|why| Failure::Local(crate::wire::refused_step(i + 1, &why)))
                })
                .collect::<Result<Vec<_>, _>>()?;
            run_batch(client, steps, g, &Earlier::default()).await
        }
        Verb::Clipboard(ClipboardVerb { action, text }) => {
            let mut p = json!({});
            if action.as_deref() == Some("set") {
                let text = text
                    .ok_or_else(|| Failure::Local("clipboard set needs the text to set".into()))?;
                p["set"] = json!(text);
            }
            let r = client.call("clipboard", with(p)).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(match r["text"].as_str() {
                Some(t) => t.to_string(),
                None if action.as_deref() == Some("set") => "ok clipboard set".into(),
                None => String::new(),
            })
        }
        Verb::Expect(ExpectVerb { orders, clear }) => {
            let params = match (clear, orders.is_empty()) {
                (true, true) => json!({"clear": true}),
                (false, false) => json!({"set": orders}),
                (false, true) => json!({}),
                (true, false) => {
                    return Err(Failure::Local(
                        "expect takes orders to set or --clear, not both".into(),
                    ));
                }
            };
            let r = client.call("expect", params).await?;
            if g.json {
                return Ok(r.to_string());
            }
            Ok(show_orders(&r, clear, !orders.is_empty()))
        }
        _ => unreachable!("execute_verb sends only act verbs here"),
    }
}
