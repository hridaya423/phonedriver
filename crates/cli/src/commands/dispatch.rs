use super::*;

pub(super) async fn execute_verb(
    client: &mut Client,
    verb: Verb,
    secret: Option<String>,
    g: &Globals,
) -> Result<String, Failure> {
    let with = |params: Value| on_device(g, params);
    let approval = guard_override(&verb, g.approval, guard_env().as_deref());
    let act = |action: Value| act_params(g, approval, action);
    let verb = match verb {
        Verb::Launch {
            app,
            grant,
            restart,
            path: Some(name),
            vars,
            jump: _,
            source: _,
        } => {
            let folder = g.folder.as_deref().unwrap_or(".".as_ref());
            let found = client.call("build", with(json!({"app": app}))).await?;
            let id = found["app"].as_str().unwrap_or(&app);
            let shown = found["name"].as_str().unwrap_or(&app);
            let file = paths::file(folder, id, shown, &name).map_err(Failure::Local)?;
            let text = std::fs::read_to_string(&file)
                .map_err(|e| Failure::Local(format!("cannot read {}: {e}", file.display())))?;
            if !paths::opens(&text) {
                let open = json!({"kind": "launch", "app": id, "grant": grant, "restart": restart});
                client.call("act", act(open)).await?;
            }
            let down = Verb::Replay {
                file,
                from: 1,
                screens: None,
                vars,
                any_build: false,
                until: None,
                keep_going: false,
                heal: false,
                write: false,
                people: Vec::new(),
                profiles: Vec::new(),
                env: None,
                no_env: true,
                chaos: None,
                persona: Vec::new(),
            };
            return Box::pin(execute_with(client, down, None, g)).await;
        }
        other => other,
    };
    match verb {
        Verb::Snapshot { .. }
        | Verb::Screenshot { .. }
        | Verb::Logs { .. }
        | Verb::Notifications { .. }
        | Verb::Page { .. }
        | Verb::Apps { .. }
        | Verb::Where { .. }
        | Verb::Find { .. }
        | Verb::Files { .. }
        | Verb::Routes { .. }
        | Verb::Drain { .. }
        | Verb::Storage { .. }
        | Verb::Perf => Box::pin(look_verb(client, verb, g)).await,
        Verb::Wait { .. }
        | Verb::Check { .. }
        | Verb::Assert { .. }
        | Verb::Tap { .. }
        | Verb::Swipe { .. }
        | Verb::Drag { .. }
        | Verb::Pinch { .. }
        | Verb::Scroll { .. }
        | Verb::Launch { .. }
        | Verb::Open { .. }
        | Verb::Type { .. }
        | Verb::Clear { .. }
        | Verb::Press { .. }
        | Verb::Back
        | Verb::Home
        | Verb::Shell { .. }
        | Verb::Set { .. }
        | Verb::Batch { .. }
        | Verb::Clipboard { .. }
        | Verb::Expect { .. } => Box::pin(act_verb(client, verb, secret, g)).await,
        Verb::Devices
        | Verb::Boot { .. }
        | Verb::Checkpoint { .. }
        | Verb::Fork { .. }
        | Verb::Env { .. }
        | Verb::Record { .. }
        | Verb::Demo { .. }
        | Verb::Sensor { .. }
        | Verb::Setting { .. }
        | Verb::Release
        | Verb::Profile { .. }
        | Verb::Resume => Box::pin(device_verb(client, verb, g)).await,
        Verb::Save { .. }
        | Verb::Teach { .. }
        | Verb::Replay { .. }
        | Verb::StoreShots { .. }
        | Verb::Matrix { .. }
        | Verb::DiffBuilds { .. }
        | Verb::Bug { .. } => Box::pin(scenes_verb(client, verb, g)).await,
        Verb::Daemon { .. }
        | Verb::Farm { .. }
        | Verb::Wifi { .. }
        | Verb::Dev { .. }
        | Verb::Doctor { .. }
        | Verb::Init { .. }
        | Verb::Start { .. }
        | Verb::Ios { .. }
        | Verb::Live { .. }
        | Verb::Mcp
        | Verb::Expose { .. }
        | Verb::Skill
        | Verb::Version => Ok(String::new()),
    }
}
