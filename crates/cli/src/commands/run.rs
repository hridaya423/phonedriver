use super::*;

/// Why a command cannot run on a device of a farm host, or `None` when it goes to the host with its calls or names
/// no device. Every command is here, with no wildcard, so a new one is classed before it builds (D557).
pub(super) fn stays_here(verb: &Verb) -> Option<&'static str> {
    match verb {
        Verb::Doctor(..) => Some("`doctor` checks the machine it runs on"),
        Verb::Init(..) | Verb::Start(..) => Some("it sets up the machine it runs on"),
        Verb::Wifi(WifiVerb { command }) => Some(match command {
            #[cfg(feature = "android")]
            WifiCommand::Pair | WifiCommand::Untether => {
                "it reaches the phone through this machine's adb"
            }
            WifiCommand::On | WifiCommand::Off => {
                "`wifi on` and `wifi off` reach an iPhone through this machine's Xcode and cable"
            }
        }),
        Verb::Ios(..) => Some("`ios` prepares an iPhone through this machine's Xcode and cable"),
        Verb::Boot(..) | Verb::Fork(..) => {
            Some("virtual devices are started and copied on the machine that holds them")
        }
        Verb::Devices
        | Verb::Daemon(..)
        | Verb::Farm(..)
        | Verb::Live(..)
        | Verb::Skill
        | Verb::Version => None,
        Verb::DiffBuilds(..) => Some("`diff-builds` installs builds from this machine's files"),
        Verb::Checkpoint(..)
        | Verb::Snapshot(..)
        | Verb::Screenshot(..)
        | Verb::Tap(..)
        | Verb::Drag(..)
        | Verb::Pinch(..)
        | Verb::Launch(..)
        | Verb::Open(..)
        | Verb::Apps(..)
        | Verb::Swipe(..)
        | Verb::Scroll(..)
        | Verb::Where(..)
        | Verb::Find(..)
        | Verb::Type(..)
        | Verb::Set(..)
        | Verb::Clear(..)
        | Verb::Shell(..)
        | Verb::Save(..)
        | Verb::Replay(..)
        | Verb::Assert(..)
        | Verb::Dev(..)
        | Verb::Teach(..)
        | Verb::Record(..)
        | Verb::Demo(..)
        | Verb::Env(..)
        | Verb::Matrix(..)
        | Verb::StoreShots(..)
        | Verb::Logs(..)
        | Verb::Sensor(..)
        | Verb::Notifications(..)
        | Verb::Page(..)
        | Verb::Setting(..)
        | Verb::Files(..)
        | Verb::Clipboard(..)
        | Verb::Press(..)
        | Verb::Back
        | Verb::Home
        | Verb::Wait(..)
        | Verb::Check(..)
        | Verb::Batch(..)
        | Verb::Expect(..)
        | Verb::Profile(..)
        | Verb::Release
        | Verb::Resume
        | Verb::Bug(..)
        | Verb::Mcp
        | Verb::Expose(..)
        | Verb::Perf
        | Verb::Storage(..)
        | Verb::Drain(..)
        | Verb::Routes(..) => None,
    }
}

/// `host/device` split into the two, for a name of that shape.
pub(crate) fn of_a_host(device: &str) -> Option<(&str, &str)> {
    let (host, rest) = device.split_once('/')?;
    let named = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    (named && !rest.is_empty()).then_some((host, rest))
}

pub fn run(cli: Cli) -> ExitCode {
    let Some(verb) = cli.command else {
        eprintln!("{}", usage());
        return ExitCode::from(2);
    };
    let positional = match &verb {
        Verb::Boot(BootVerb { name }) => name.as_deref(),
        Verb::Fork(ForkVerb { args, .. }) => args.first().map(String::as_str),
        _ => None,
    };
    if let Some(why) = stays_here(&verb)
        && let Some((host, rest)) = positional
            .and_then(of_a_host)
            .or_else(|| cli.device.as_deref().and_then(of_a_host))
    {
        eprintln!(
            "error: {why}, so it does not reach a device of the host `{host}`: run it on `{host}` itself, with `{rest}`"
        );
        return ExitCode::from(2);
    }
    match verb {
        Verb::Version => {
            println!("phonedriver {VERSION}");
            ExitCode::SUCCESS
        }
        Verb::Daemon(DaemonVerb {
            command: Some(DaemonCommand::Stop),
            ..
        }) => stop_daemon(),
        Verb::Daemon(DaemonVerb {
            stdio: true, env, ..
        }) => run_stdio(&env),
        Verb::Farm(FarmVerb { command }) => match command {
            FarmCommand::Up { config } => crate::farm::report::up(config),
            FarmCommand::Down => crate::farm::report::down(),
            FarmCommand::Status => crate::farm::report::status(),
        },
        Verb::Daemon(DaemonVerb {
            trace_full,
            trace_screens,
            ..
        }) => run_daemon(TraceOptions {
            full: trace_full,
            screens: trace_screens,
        }),
        Verb::Wifi(WifiVerb { command }) => match command {
            #[cfg(feature = "android")]
            WifiCommand::Pair => crate::wireless::pair(),
            #[cfg(feature = "android")]
            WifiCommand::Untether => crate::wireless::untether(cli.device.as_deref()),
            WifiCommand::On | WifiCommand::Off => {
                let on = matches!(command, WifiCommand::On);
                if crate::ios_wifi::run(&socket::home(), on, cli.device.as_deref()) {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                }
            }
        },
        Verb::Mcp => crate::mcp::run(cli.device),
        Verb::Expose(ExposeVerb { app, list }) => crate::expose::run(cli.device, &app, list),
        Verb::Live(LiveVerb { port, notify_link }) => crate::live::run(port, notify_link),
        Verb::Screenshot(ScreenshotVerb {
            compare,
            diff_image,
            ..
        }) if compare.len() == 2 => {
            let compared = read_picture(&compare[0]).and_then(|b| {
                let a = read_picture(&compare[1])?;
                compared(&b, &a, diff_image.as_deref())
            });
            match compared {
                Ok(text) => {
                    println!("{text}");
                    ExitCode::SUCCESS
                }
                Err(why) => {
                    eprintln!("error: {why}");
                    ExitCode::from(1)
                }
            }
        }
        Verb::Init(InitVerb {
            dry_run,
            remove: true,
            ..
        }) => crate::init::remove(&socket::home(), dry_run),
        Verb::Init(InitVerb {
            dry_run,
            register_only,
            skill,
            remove: false,
        }) => crate::init::run(
            &socket::home(),
            cli.device.as_deref(),
            dry_run,
            register_only,
            skill,
        ),
        Verb::Start(StartVerb { yes }) => {
            crate::start::run(&socket::home(), cli.device.as_deref(), yes, &cli.session)
        }
        Verb::Skill => {
            print!("{}", crate::init::SKILL);
            ExitCode::SUCCESS
        }
        Verb::Ios(IosVerb {
            command: IosCommand::Setup { download_ddi, ddi },
        }) => {
            if crate::doctor::ios_setup(&socket::home(), download_ddi, ddi.as_deref()) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Verb::Ios(IosVerb {
            command: IosCommand::Register,
        }) => {
            if crate::ios_wifi::register(&socket::home(), cli.device.as_deref()) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Verb::Doctor(DoctorVerb {
            all_devices,
            install_adb,
        }) => crate::doctor::run(
            &socket::home(),
            cli.device.as_deref(),
            all_devices,
            install_adb,
            cli.json,
        ),
        verb => {
            let secret = match secret_text(&verb) {
                Ok(s) => s,
                Err(message) => {
                    eprintln!("error: {message}");
                    return ExitCode::from(2);
                }
            };
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                eprintln!("error: cannot start the async runtime");
                return ExitCode::from(1);
            };
            let ask = match ask_env() {
                Ok(a) => a,
                Err(message) => {
                    eprintln!("error: {message}");
                    return ExitCode::from(2);
                }
            };
            let globals = Globals {
                device: cli.device,
                json: cli.json,
                no_settle: cli.no_settle,
                timeout: cli.timeout,
                expect_change: cli.expect_change,
                expect: cli
                    .expect
                    .into_iter()
                    .chain(cli.net.then(|| "net".to_string()))
                    .collect(),
                share: cli.share,
                display: display_mode(&cli.display),
                approval: None,
                approved: None,
                files: files_folder(),
                ask,
                until_checked: None,
                folder: None,
                mcp: false,
            };
            if let Verb::Dev(DevVerb {
                artifact,
                path,
                once,
                vars,
                build,
                hot_reload,
                vm_service,
                metro_port,
            }) = verb
            {
                let dev = crate::dev::Dev {
                    artifact,
                    path,
                    once,
                    vars,
                    build,
                    hot_reload,
                    vm_service,
                    metro_port,
                };
                return rt.block_on(Box::pin(dev.run(&cli.session, &globals)));
            }
            let printed = |out: &str| match globals.json {
                true => println!("{}", json_safe(out)),
                false => println!("{out}"),
            };
            match rt.block_on(Box::pin(execute(verb, secret, &cli.session, &globals))) {
                Ok(out) => {
                    printed(&out);
                    ExitCode::SUCCESS
                }
                Err(crate::client::Failure::Report(out)) => {
                    printed(&out);
                    ExitCode::from(1)
                }
                Err(f) => {
                    if globals.json
                        && let Some(failed) = f.assertions()
                    {
                        printed(&failed.to_string());
                    }
                    eprintln!("error: {}", f.message());
                    if let Some(h) = f.hint() {
                        eprintln!("hint: {h}");
                    }
                    if let Some(fault) = f.fault() {
                        eprintln!("{fault}");
                    }
                    if let Some(screen) = f.screen() {
                        eprintln!("{screen}");
                    }
                    ExitCode::from(f.exit_code())
                }
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Globals {
    pub device: Option<String>,
    pub json: bool,
    pub no_settle: bool,
    pub timeout: Option<u64>,
    pub expect_change: Option<u64>,
    /// Standing orders for the call (decision D150).
    pub expect: Vec<String>,
    pub share: bool,
    pub display: DisplayMode,
    pub approval: Option<Approval>,
    /// The one folder `files` copies from and to, from `PHONEDRIVER_FILES`.
    pub files: Option<std::path::PathBuf>,
    /// What the human approved, so the daemon runs the action only if the screen still shows it (decision D104).
    pub approved: Option<crate::wire::Approved>,
    pub ask: Vec<Category>,
    /// The state a standalone `tap` asked to see on the control it taps (`until_checked` on the wire), and `None` for
    /// every other call: the MCP server sets it, and it is sent only to a daemon that greets with the capability.
    pub until_checked: Option<bool>,
    /// Where `paths/` is looked for (decision D118): the MCP server's folder, else the working directory.
    pub folder: Option<PathBuf>,
    /// The call is the MCP server's.
    pub mcp: bool,
}

/// The opt-in categories of tap the human wants to be asked about, from `PHONEDRIVER_ASK` (decision D30). A name that
/// is not one of them is an error: a typo must not leave a category unguarded without saying so.
pub(crate) fn parse_ask(env: Option<&str>) -> Result<Vec<Category>, String> {
    let mut ask = Vec::new();
    for word in env.unwrap_or_default().split(',').map(str::trim) {
        if word.is_empty() {
            continue;
        }
        let Some(category) = Category::from_opt_in(word) else {
            let valid: Vec<_> = Category::OPT_IN.iter().map(|c| c.name()).collect();
            return Err(format!(
                "PHONEDRIVER_ASK has \"{word}\", which is not a category; use a comma list of {}",
                valid.join(", ")
            ));
        };
        if !ask.contains(&category) {
            ask.push(category);
        }
    }
    Ok(ask)
}

pub(crate) fn ask_env() -> Result<Vec<Category>, String> {
    parse_ask(std::env::var("PHONEDRIVER_ASK").ok().as_deref())
}

pub(crate) fn display_mode(name: &str) -> DisplayMode {
    if name == "hidden" {
        DisplayMode::Hidden
    } else {
        DisplayMode::Main
    }
}

pub(crate) fn put_display(params: &mut Value, display: DisplayMode) {
    if display == DisplayMode::Hidden {
        params["display"] = json!("hidden");
    }
}

/// The guard's answer that does not come from asking: `--autonomous`, or `PHONEDRIVER_GUARD=off` for the whole process.
pub(super) fn guard_override(
    verb: &Verb,
    given: Option<Approval>,
    env: Option<&str>,
) -> Option<Approval> {
    let flag = matches!(
        verb,
        Verb::Tap(TapVerb {
            autonomous: true,
            ..
        }) | Verb::Type(TypeVerb {
            autonomous: true,
            ..
        }) | Verb::Swipe(SwipeVerb {
            autonomous: true,
            ..
        }) | Verb::Drag(DragVerb {
            autonomous: true,
            ..
        }) | Verb::Pinch(PinchVerb {
            autonomous: true,
            ..
        }) | Verb::Scroll(ScrollVerb {
            autonomous: true,
            ..
        }) | Verb::Clear(ClearVerb {
            autonomous: true,
            ..
        }) | Verb::Set(SetVerb {
            autonomous: true,
            ..
        }) | Verb::Press(PressVerb {
            autonomous: true,
            ..
        }) | Verb::Files(FilesVerb {
            autonomous: true,
            ..
        })
    );
    if flag || guard_off(env) {
        Some(Approval::Autonomous)
    } else {
        given
    }
}

pub(super) fn guard_off(env: Option<&str>) -> bool {
    env.is_some_and(|v| v.eq_ignore_ascii_case("off"))
}

/// `force` on a shell or setting call: the flag, or `PHONEDRIVER_GUARD=off`, with which the person turned off every
/// check that stands between the agent and a physical device.
pub(super) fn forced(force: bool, env: Option<&str>) -> bool {
    force || guard_off(env)
}

pub(super) fn guard_env() -> Option<String> {
    std::env::var("PHONEDRIVER_GUARD").ok()
}

/// The text of a `type --secret`, read before any connection is made so a usage error types nothing.
pub(super) fn secret_text(verb: &Verb) -> Result<Option<String>, String> {
    let (text, secret) = match verb {
        Verb::Set(SetVerb { secret, .. }) => {
            return secret.as_ref().map(|_| read_secret()).transpose();
        }
        Verb::Type(TypeVerb { text, secret, .. }) => (text, secret),
        Verb::Shell(ShellVerb {
            command, secret, ..
        }) => (command, secret),
        _ => return Ok(None),
    };
    match (secret, text) {
        (true, Some(_)) => Err(
            "with --secret the text must come from stdin or PHONEDRIVER_SECRET, not from the command line (arguments show in `ps` and shell history)\nexample: echo -n \"$PW\" | phonedriver type --secret --into @e3".into(),
        ),
        (false, None) if matches!(verb, Verb::Shell(..)) => Err("shell needs a command\nexample: phonedriver shell \"cmd uimode night yes\"".into()),
        (false, None) => Err("type needs the text to type\nexample: phonedriver type \"hello\" --into @e3".into()),
        (true, None) => read_secret().map(Some),
        (false, Some(_)) => Ok(None),
    }
}

pub(super) fn read_secret() -> Result<String, String> {
    let text = match std::env::var("PHONEDRIVER_SECRET") {
        Ok(t) if !t.is_empty() => t,
        _ => {
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| format!("cannot read the secret from stdin: {e}"))?;
            buf
        }
    };
    secret_of(&text)
}

pub(super) fn secret_of(text: &str) -> Result<String, String> {
    let secret = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    if secret.is_empty() {
        return Err("the secret is empty: stdin gave nothing and PHONEDRIVER_SECRET is empty or not set; nothing was typed\nexample: echo -n \"$PW\" | phonedriver type --secret --into @e3".into());
    }
    Ok(secret.to_string())
}

pub(super) fn blank_name(file: &std::path::Path) -> bool {
    file.to_string_lossy().trim().is_empty()
}

pub(super) fn set_target(field: &str) -> Result<Value, Failure> {
    let target = parse_target(field);
    if target.get("point").is_some() {
        return Err(Failure::Local(format!(
            "`{field}` is a point, and a field is an element named by its text or its ref"
        )));
    }
    Ok(target)
}

pub fn parse_target(s: &str) -> Value {
    let body = s.strip_prefix('@').unwrap_or(s);
    if let Some(n) = body.strip_prefix('e')
        && !n.is_empty()
        && n.chars().all(|c| c.is_ascii_digit())
    {
        return json!({"ref": body});
    }
    if let Some((x, y)) = s.split_once(',')
        && let (Ok(x), Ok(y)) = (x.trim().parse::<f32>(), y.trim().parse::<f32>())
    {
        return json!({"point": {"x": x, "y": y}});
    }
    if let Some(id) = s.strip_prefix('#')
        && !id.is_empty()
        && !id.contains(char::is_whitespace)
    {
        return json!({"id": id, "text": s});
    }
    json!({"text": s})
}

pub(super) async fn execute(
    verb: Verb,
    secret: Option<String>,
    session: &str,
    g: &Globals,
) -> Result<String, Failure> {
    let mut client = Client::connect(session.to_string()).await?;
    let out = execute_with(&mut client, verb, secret, g).await?;
    if g.json {
        return Ok(out);
    }
    Ok(without_repeated_device_line(&mut client, out).await)
}

/// A CLI call is its own process, so the daemon remembers per session which device line was last shown. The agent
/// keeps every reply, so a line it already has is not printed again.
pub(super) async fn without_repeated_device_line(client: &mut Client, out: String) -> String {
    let Some(at) = crate::wire::device_line_at(&out) else {
        return out;
    };
    let mut lines: Vec<&str> = out.lines().collect();
    if client.told(lines[at]).await.unwrap_or(false) {
        lines.remove(at);
        return lines.join("\n");
    }
    out
}

/// `params` with the device, the sharing and the display the command line asked for.
pub(super) fn on_device(g: &Globals, mut params: Value) -> Value {
    if let Some(d) = &g.device {
        params["device"] = json!(d);
    }
    if g.share {
        params["share"] = json!(true);
    }
    put_display(&mut params, g.display);
    params
}

/// What `act` is sent for `action`: the guard's word, the waits and the orders the command line gave, on its device.
pub(super) fn act_params(g: &Globals, approval: Option<Approval>, action: Value) -> Value {
    let mut p = json!({"action": action, "settle": !g.no_settle});
    if let Some(a) = approval {
        p["approval"] = json!(a);
    }
    if let Some(shown) = &g.approved {
        p["approved"] = json!(shown);
    }
    if !g.ask.is_empty() {
        p["ask"] = json!(g.ask);
    }
    if let Some(t) = g.timeout {
        p["timeout_ms"] = json!(t);
    }
    if let Some(t) = g.expect_change {
        p["expect_change_ms"] = json!(t);
    }
    if !g.expect.is_empty() {
        p["expect"] = json!(g.expect);
    }
    if let Some(checked) = g.until_checked {
        p["until_checked"] = json!(checked);
    }
    on_device(g, p)
}

pub(crate) async fn execute_with(
    client: &mut Client,
    verb: Verb,
    secret: Option<String>,
    g: &Globals,
) -> Result<String, Failure> {
    client.late = None;
    let out = execute_verb(client, verb, secret, g).await?;
    Ok(match client.late.take() {
        Some(late) if !g.json && !out.ends_with(&late) => format!("{out}\n{late}"),
        _ => out,
    })
}
