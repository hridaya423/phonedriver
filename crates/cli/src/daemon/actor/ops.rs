//! The calls that are not touches: apps, shell, recordings, logs, web pages, settings, health, screenshots and builds.

use phonedriver_core::device::{Gesture, Installed};
use phonedriver_core::error::{INSTALL_DROPPED, INSTALL_NOT_BEGUN};
use phonedriver_video::compose;

use crate::daemon::guard::FILE_LISTING;

use super::*;

/// How many files a listing shows, newest first: of each shelf when it reads all three, and of one folder.
const LISTED_OF_A_SHELF: usize = 10;
const LISTED_OF_A_FOLDER: usize = 50;
/// An app's log lines an unfiltered `logs` keeps. At 40, one such reply was 3,600 to 5,200 characters that the agent
/// read again on each of its next 5 to 14 turns (0.2.0 token audit, 2026-12-05).
const DEFAULT_LOGS_HEAD: usize = 20;
/// How long an install waits for the app in front that it replaced: Android 17 shows "Updating..." and starts it again.
const BACK_WITHIN: Duration = Duration::from_secs(20);
/// This long with another app or the home screen in front, and the replaced app is not coming back.
const CLOSED_AFTER: Duration = Duration::from_secs(4);
/// The package of the "Updating..." screen.
pub(super) const SYSTEM_UI: &str = "com.android.systemui";

/// An install refusal after which the connection that carried it is of no more use.
fn lost_the_device(e: &Error) -> bool {
    matches!(e, Error::Refused { detail } if detail.starts_with(INSTALL_DROPPED) || detail.starts_with(INSTALL_NOT_BEGUN))
}

impl Actor {
    /// Install, stop, clear data or uninstall. On a physical device only an app phonedriver installed (recorded in
    /// `installed.json` under the daemon's home) can be cleared or removed.
    pub(super) async fn app(&mut self, s: &mut Session, p: AppParams) -> Result<Value, Error> {
        let device = self.device()?;
        if p.action == "install" {
            let path = p.path.ok_or_else(|| Error::Refused {
                detail: "install needs the path of an app file".into(),
            })?;
            let front = front_and_stamp(&*device).await;
            let display = self.live.as_ref().map_or(DisplayMode::Main, |l| l.display);
            let installed = device.install(std::path::Path::new(&path)).await;
            if installed.as_ref().is_err_and(lost_the_device) {
                self.live = None;
            }
            let Installed { new: added, cut } = installed?;
            let mut device = device;
            let mut gone = false;
            if cut.is_some() {
                match self.reconnected(display).await {
                    Some(again) => device = again,
                    None => gone = true,
                }
                s.set_last(None);
            }
            self.forget_apps();
            let summary = match added.as_slice() {
                [] if self.physical() => "installed (it replaced an app already there, which phonedriver counts as its own only if it installed that one; if not, `apps clear`, `uninstall` and `checkpoint` refuse it until phonedriver installs it where none is, or it is listed in PHONEDRIVER_APPS_UNDER_TEST)".to_string(),
                [] => "installed (it replaced an app already there)".to_string(),
                [id] => {
                    if self.physical() {
                        let installed_at = device.installed_at(id).await?;
                        let key = self.ledger_key(&*device).await?;
                        self.ledger
                            .update(&key, |l| {
                                l.retain(|e| e.id != id.0);
                                l.push(Entry {
                                    id: id.0.clone(),
                                    installed_at,
                                });
                            })
                            .map_err(|why| Error::Transport {
                                detail: format!("installed {}, but {why}", id.0),
                            })?;
                    }
                    format!("installed {}", id.0)
                }
                several => {
                    let names: Vec<&str> = several.iter().map(|a| a.0.as_str()).collect();
                    format!(
                        "installed, but {} packages are new ({}) and phonedriver cannot tell which is this app, so it records none of them",
                        several.len(),
                        names.join(", ")
                    )
                }
            };
            let mut summary = summary;
            if let Some(found) = &cut {
                let names: Vec<&str> = found.iter().map(|a| a.0.as_str()).collect();
                summary.push_str(&format!(
                    "; the connection dropped during the install, and {} {} found installed once the device was back",
                    names.join(", "),
                    if names.len() == 1 { "was" } else { "were" }
                ));
            }
            if gone {
                summary.push_str(
                    "; phonedriver could not connect to it again yet: `snapshot` shows the screen",
                );
            } else if let Some((app, before)) = front
                && device
                    .updated_at(&app)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|after| after != before)
            {
                summary.push_str(&self.after_replacement(device.clone(), display, &app).await);
                s.set_last(None);
            }
            let apps: Vec<&str> = added.iter().map(|a| a.0.as_str()).collect();
            return Ok(json!({"ok": true, "summary": summary, "apps": apps}));
        }
        let op = match p.action.as_str() {
            "stop" => Some(AppOp::Stop),
            "clear" => Some(AppOp::ClearData),
            "uninstall" => Some(AppOp::Uninstall),
            "grant" | "revoke" | "notify" => None,
            _ => {
                return Err(Error::Refused {
                    detail: format!(
                        "`{}` is not an app action: use install, stop, clear, uninstall, grant, revoke or notify",
                        p.action
                    ),
                });
            }
        };
        let query = p.app.ok_or_else(|| Error::Refused {
            detail: format!("{} needs the app's name or id", p.action),
        })?;
        let found = self.app_named(&*device, &query).await?;
        if op == Some(AppOp::Uninstall) {
            self.forget_apps();
        }
        let Some(op) = op else {
            if p.action == "notify" {
                let payload = p.payload.ok_or_else(|| Error::Refused {
                    detail: "notify needs the push notification as a JSON `payload`, such as {\"aps\": {\"alert\": \"Hello\"}}".into(),
                })?;
                device.push(&found.id, &payload).await?;
                s.set_last(None);
                return Ok(json!({
                    "ok": true,
                    "summary": format!("sent a push notification to {}", found.name),
                }));
            }
            if p.permissions.is_empty() {
                return Err(Error::Refused {
                    detail: format!(
                        "{} needs a permission to {}, such as camera or location",
                        p.action, p.action
                    ),
                });
            }
            if self.physical() && !self.installed_by_us(&*device, &found.id).await? {
                return Err(Error::Unsupported {
                    op: Op::App,
                    reason: concat!(
                        "phonedriver did not install this app on this physical device, or it was installed again since, so it will not change its permissions",
                        own_app_hint!()
                    ),
                });
            }
            let names = p.permissions.join(", ");
            let summary = if p.action == "grant" {
                device.grant(&found.id, &p.permissions).await?;
                format!("granted {names} to {}", found.name)
            } else {
                device.revoke(&found.id, &p.permissions).await?;
                format!("revoked {names} from {}", found.name)
            };
            s.set_last(None);
            return Ok(json!({"ok": true, "summary": summary}));
        };
        if op != AppOp::Stop
            && self.physical()
            && !self.installed_by_us(&*device, &found.id).await?
        {
            return Err(Error::Unsupported {
                op: Op::App,
                reason: concat!(
                    "phonedriver did not install this app on this physical device, or it was installed again since, so it will not clear or remove it",
                    own_app_hint!()
                ),
            });
        }
        device.app_op(op, &found.id).await?;
        if op == AppOp::Uninstall && self.physical() {
            let key = self.ledger_key(&*device).await?;
            self.ledger
                .update(&key, |l| l.retain(|e| e.id != found.id.0))
                .map_err(|why| Error::Transport {
                    detail: format!("uninstalled {}, but {why}", found.name),
                })?;
        }
        s.set_last(None);
        let word = match op {
            AppOp::Stop => "stopped",
            AppOp::ClearData => "cleared the data of",
            AppOp::Uninstall => "uninstalled",
        };
        Ok(json!({"ok": true, "summary": format!("{word} {}", found.name)}))
    }

    /// Runs a command in the device's shell, then (unless it only reads) settles and reports what changed on screen.
    pub(super) async fn shell(
        &mut self,
        s: &mut Session,
        p: ShellParams,
    ) -> Result<ShellResult, Error> {
        self.need(
            Capabilities::SHELL,
            Op::Shell,
            "an iPhone or iPad has no shell for anyone to run commands in; use launch, open, type and the other verbs, or a Simulator",
        )?;
        if self.physical() && !p.force {
            let device = self.device()?;
            let key = self.ledger_key(&*device).await?;
            let named: Vec<String> = self
                .ledger
                .entries(&key)
                .map_err(|detail| Error::Transport { detail })?
                .into_iter()
                .map(|e| e.id)
                .filter(|id| p.command.contains(id.as_str()))
                .collect();
            let mut mine = Vec::new();
            for id in named {
                let app = AppId(id);
                if matches!(self.installed_by_us(&*device, &app).await, Ok(true)) {
                    mine.push(app.0);
                }
            }
            if let Some(reason) = shell::refuse_on_physical(&p.command, &mine) {
                return Err(Error::Unsupported {
                    op: Op::Shell,
                    reason,
                });
            }
        }
        let settle = p.settle && !shell::only_reads(&p.command);
        let mut cfg = Config::action();
        cfg.expect_change = Some(Duration::from_millis(p.expect_change_ms.unwrap_or(250)));
        if let Some(t) = p.timeout_ms {
            cfg.timeout = Duration::from_millis(t);
        }
        if settle && s.last.is_none() {
            let now = self.fresh(s).await?;
            s.set_last(Some(now));
        }
        let limit = Duration::from_secs(p.time_limit_s.unwrap_or(30));
        let device = self.device()?;
        let req = ShellRequest {
            command: p.command.clone(),
            timeout: limit,
        };
        let started = self.begin_action();
        let ran = Instant::now();
        let reply = tokio::time::timeout(limit + Duration::from_secs(5), device.shell(&req))
            .await
            .map_err(|_| Error::Timeout {
                waited_ms: (limit.as_millis() + 5000) as u32,
                condition: "the shell command to return".into(),
            })??;
        let ms = ran.elapsed().as_millis() as u32;
        let tidy = shell::tidy(
            &reply.stdout,
            &reply.stderr,
            p.grep.as_deref(),
            p.head.unwrap_or(shell::DEFAULT_HEAD),
        );
        let action = if settle {
            let summary = if p.secret {
                format!("ran a command ({} chars)", p.command.chars().count())
            } else {
                "ran".to_string()
            };
            Some(
                self.finish(s, true, cfg, started, summary, None, None)
                    .await?,
            )
        } else {
            if !p.settle {
                self.unobserved = Some(started);
            }
            None
        };
        Ok(ShellResult {
            exit: reply.exit,
            output: tidy.text,
            stdout: p.streams.then_some(tidy.stdout),
            stderr: p.streams.then_some(tidy.stderr),
            omitted: tidy.omitted,
            timed_out: reply.timed_out,
            ms,
            action,
        })
    }

    /// Starts or stops a recording of the screen (decision D59). The device writes the file; the daemon keeps the
    /// actions done meanwhile beside it.
    pub(super) async fn record(&mut self, p: RecordParams) -> Result<Value, Error> {
        let fps = p.fps.or(p.ripples.then_some(compose::MAX_FPS));
        let refused = |detail: &str| {
            Err(Error::Refused {
                detail: detail.into(),
            })
        };
        if p.action == RecordAction::Stop && fps.is_some() {
            return refused("`record stop` takes no fps or ripples: say them at `record start`");
        }
        if fps.is_some_and(|fps| !(1..=compose::MAX_FPS).contains(&fps)) {
            return refused("fps is from 1 to 60");
        }
        let device = self.device()?;
        match p.action {
            RecordAction::Start => {
                let named = p.path.is_some();
                let path = p.path.unwrap_or_else(|| self.tmp_file("mp4"));
                if let Some(dir) = path.parent() {
                    if named {
                        std::fs::create_dir_all(dir)
                    } else {
                        crate::private::dir(dir)
                    }
                    .map_err(|e| Error::Transport {
                        detail: format!("cannot create {}: {e}", dir.display()),
                    })?;
                }
                if self
                    .copies
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&copy_key(&path))
                {
                    return refused(&format!(
                        "the copy of the last recording to {} is still being made; wait for its `record stop` answer or record to another path",
                        path.display()
                    ));
                }
                device
                    .record_start(&path, fps.filter(|fps| *fps > DEVICE_FPS))
                    .await
                    .map_err(|e| match (e, &self.recording) {
                        (Error::Refused { .. }, Some(running)) => Error::Refused {
                            detail: format!(
                                "a recording is already running to {}; `record stop` ends it",
                                running.path.display()
                            ),
                        },
                        (e, _) => e,
                    })?;
                let taping = Taping {
                    path: path.clone(),
                    began: Instant::now(),
                    steps: 0,
                    copy: fps.map(|fps| Copied {
                        fps,
                        ripples: p.ripples,
                        screen: device.current_screen().unwrap_or(device.info().screen),
                    }),
                };
                match std::fs::remove_file(taping.steps_path()) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        let _ = device.record_stop().await;
                        return Err(Error::Refused {
                            detail: format!(
                                "the steps file of an earlier recording to this path cannot be replaced: {e}"
                            ),
                        });
                    }
                    _ => {}
                }
                *self.tape.lock().unwrap_or_else(|e| e.into_inner()) = p.ripples.then(Vec::new);
                self.recording = Some(taping);
                let mut reply = json!({"path": path});
                if let Some(fps) = fps {
                    reply["fps"] = json!(fps);
                }
                if p.ripples {
                    reply["ripples"] = json!(true);
                }
                Ok(reply)
            }
            RecordAction::Stop => {
                if self.recording.is_none()
                    && let Some(ended) = self.ended_by_release.take()
                {
                    return Ok(ended);
                }
                let Some(taping) = self.recording.take() else {
                    return Err(Error::Refused {
                        detail: "no recording is running; `record start` begins one".into(),
                    });
                };
                self.finish_recording(&*device, taping).await
            }
        }
    }

    async fn finish_recording(
        &mut self,
        device: &dyn Device,
        taping: Taping,
    ) -> Result<Value, Error> {
        let stopped = device.record_stop().await;
        let tape = self.tape.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some(done) = stopped? else {
            return Err(Error::Refused {
                detail: format!(
                    "the recording ended when the connection to the device did; {} holds the video up to then",
                    taping.path.display()
                ),
            });
        };
        let mut reply = json!({
            "path": done.path,
            "ms": done.ms,
            "frames": done.frames,
            "width": done.width,
            "height": done.height,
            "steps": taping.steps,
        });
        if taping.steps > 0 {
            reply["steps_path"] = json!(taping.steps_path());
        }
        if let Some(why) = done.early {
            reply["early"] = json!(why);
        }
        let Some(copy) = taping.copy else {
            reply["bytes"] = json!(std::fs::metadata(&done.path).map(|m| m.len()).unwrap_or(0));
            return Ok(reply);
        };
        let taps = taps(&tape.unwrap_or_default(), taping.began);
        self.copying = Some(Copying::begin(&self.copies, done.path, &copy, taps));
        Ok(reply)
    }

    /// A release ends the connection a recording runs on, so the recording is finished first: its file is kept, the
    /// release says so, and a later `record stop` answers with the same file (decision D523).
    pub(super) async fn end_recording_for_release(&mut self) -> Option<Value> {
        let taping = self.recording.take()?;
        let Ok(device) = self.device() else {
            self.tape.lock().unwrap_or_else(|e| e.into_inner()).take();
            return None;
        };
        let mut ended = self.finish_recording(&*device, taping).await.ok()?;
        if let Some(copying) = self.copying.take() {
            ended = copying.fill(ended).await;
        }
        self.ended_by_release = Some(ended.clone());
        Some(ended)
    }

    /// Keeps the claim that a secure window hid its pixels with the windows and the video frame it was read from, for
    /// the trace: the claim has been made where no window was secure (decision D779).
    fn claim_hidden(&self, tree: &RawTree) {
        let mut claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
        if !claims.is_empty() {
            return;
        }
        let frame = self.live.as_ref().and_then(|l| l.device.frames()).map(|f| {
            let f = f.borrow();
            let ago = f.shown_by.map(|at| at.elapsed().as_millis() as u64);
            json!({"seq": f.seq, "shown_ms_ago": ago})
        });
        claims.push(json!({"claimed": {
            "claim": "secure content hidden",
            "windows": tree.window_list(),
            "frame": frame,
        }}));
    }

    /// Waits for the app in front that an install replaced, and says what became of it (decision D776): Android stops
    /// a replaced app, and Android 17 starts it again behind an "Updating..." screen, where a touch is lost.
    async fn reconnected(&mut self, display: DisplayMode) -> Option<Arc<dyn Device>> {
        self.live = None;
        self.ensure_live(display).await.ok()?;
        self.device().ok()
    }

    async fn after_replacement(
        &mut self,
        mut device: Arc<dyn Device>,
        display: DisplayMode,
        app: &AppId,
    ) -> String {
        let began = tokio::time::Instant::now();
        let mut elsewhere = None;
        let was = format!("; it was the app in front ({})", app.0);
        let mut lost = false;
        while began.elapsed() < BACK_WITHIN {
            let read = device.foreground().await;
            lost = read.as_ref().is_err_and(crate::daemon::dropped);
            if lost && let Some(again) = self.reconnected(display).await {
                device = again;
                continue;
            }
            match read.ok().flatten() {
                Some(front) if front == *app => {
                    elsewhere = None;
                    if on_top(&*device, app).await {
                        let (cfg, started) = self.observe(Config::action(), None);
                        self.settle(cfg, started).await;
                        return format!(
                            "{was}: Android stopped it and started it again, without the extras or link it was opened with, and it is on screen again"
                        );
                    }
                }
                Some(front) if front.0 != SYSTEM_UI => {
                    if elsewhere
                        .get_or_insert_with(tokio::time::Instant::now)
                        .elapsed()
                        >= CLOSED_AFTER
                    {
                        return format!("{was}, and Android closed it: `launch` it to go on");
                    }
                }
                _ => elsewhere = None,
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if lost {
            return format!(
                "{was}, and the connection to the device dropped while phonedriver waited for it: `snapshot` shows the screen now"
            );
        }
        format!(
            "{was} and was not back after {} s: `snapshot` shows the screen now",
            BACK_WITHIN.as_secs()
        )
    }

    /// A new file name under this device's folder in the daemon's `tmp`.
    pub(super) fn tmp_file(&self, extension: &str) -> PathBuf {
        self.home
            .join("tmp")
            .join(self.id.replace([':', '/', '\\'], "_"))
            .join(format!("{}.{extension}", ulid::Ulid::generate()))
    }

    /// The last lines an app logged, the app in front unless one is named, and its last crash (decision D58).
    pub(super) async fn logs(&mut self, s: &mut Session, p: LogsParams) -> Result<Value, Error> {
        let device = self.device()?;
        if p.net {
            let log = device.requests().ok_or(Error::Unsupported {
                op: Op::Page,
                reason: "this device's requests cannot be seen; on Android, those of a page in Chrome or in a debug build's web view can, and on the iOS Simulator those of an app launched with `net`",
            })?;
            let now = Instant::now();
            let hidden = !p.paths && self.paths_hidden(s);
            let instead = hidden.then_some(PATH_LEFT_OUT);
            let lines: Vec<String> = log
                .since(s.opened.unwrap_or(now))
                .iter()
                .filter(|r| !p.failed || r.failed())
                .filter_map(|r| r.line_as(instead, now))
                .collect();
            let keep = match p.head.unwrap_or(shell::DEFAULT_HEAD) {
                0 => lines.len(),
                n => n.min(lines.len()),
            };
            let omitted = lines.len() - keep;
            let mut reply = json!({"requests": lines[omitted..], "omitted": omitted});
            if hidden && !lines.is_empty() {
                reply["paths_left_out"] = json!(true);
            }
            return Ok(reply);
        }
        let named = p.app.is_some();
        let app = match p.app {
            Some(name) => self.find_app(&device.apps().await?, &name)?.id.clone(),
            None => {
                let now = self.fresh(s).await?;
                let front = now.header.app.as_ref().map(|a| a.id.clone());
                AppId(front.ok_or(Error::Unsupported {
                    op: Op::Logs,
                    reason: "no app is in front; name one with `app`",
                })?)
            }
        };
        let reply = device
            .logs(&LogRequest {
                app: app.clone(),
                since: Duration::from_secs(p.since_s.unwrap_or(LOGS_SINCE_S)),
                crashes: false,
            })
            .await?;
        let grep = p.grep.as_deref().filter(|g| !g.is_empty());
        let since = p.since_s.unwrap_or(LOGS_SINCE_S);
        let (text, framework) = if grep.is_none() && p.head.is_none() {
            shell::without_framework(&reply.text, &app.0)
        } else {
            (reply.text, 0)
        };
        let all = shell::tidy(&text, "", grep, 0);
        if let (Some(total), Some(grep)) = (all.missed, grep) {
            let (whose, widen) = if named {
                ("", "`since` reads further back")
            } else {
                (" (the app in front)", "`app` reads another app")
            };
            return Ok(json!({
                "app": app.0,
                "output": format!(
                    "no line of {total} from {}{whose} in the last {since} s matches \"{grep}\"; {widen}",
                    app.0
                ),
                "omitted": 0,
                "crash": reply.crash,
            }));
        }
        let lines: Vec<&str> = all.text.lines().collect();
        let keep = match p.head.unwrap_or(DEFAULT_LOGS_HEAD) {
            0 => lines.len(),
            n => n.min(lines.len()),
        };
        let omitted = lines.len() - keep;
        let mut result = json!({
            "app": app.0,
            "output": lines[omitted..].join("\n"),
            "omitted": omitted,
            "crash": reply.crash,
        });
        if framework > 0 {
            result["framework"] = json!(framework);
        }
        Ok(result)
    }

    /// The web page in front as text, whole (decision D71): no blank lines, and cut at a line end near `PAGE_CHARS`
    /// unless `all`. With `grep`, only the lines with one of its words, each with the `GREP_LINES_AFTER` lines after it.
    pub(super) async fn page(&mut self, p: PageParams) -> Result<Value, Error> {
        let page = self.device()?.page(None).await?;
        let keep = p
            .grep
            .as_deref()
            .filter(|g| !g.is_empty())
            .map(shell::matcher);
        let all: Vec<&str> = page
            .text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let lines: Vec<&str> = match &keep {
            None => all,
            Some(keep) => (0..all.len())
                .filter(|&i| (i.saturating_sub(GREP_LINES_AFTER)..=i).any(|j| keep(all[j])))
                .map(|i| all[i])
                .collect(),
        };
        let mut text = String::new();
        let mut shown = 0;
        let mut used = 0;
        let mut cut = 0;
        for line in &lines {
            let length = line.chars().count();
            if !p.all && used + length > PAGE_CHARS {
                if shown == 0 {
                    text.extend(line.chars().take(PAGE_CHARS));
                    text.push('…');
                    cut = length - PAGE_CHARS;
                    shown = 1;
                }
                break;
            }
            if shown > 0 {
                text.push('\n');
            }
            text.push_str(line);
            used += length;
            shown += 1;
        }
        let left: usize = cut
            + lines[shown..]
                .iter()
                .map(|l| l.chars().count())
                .sum::<usize>();
        Ok(json!({
            "title": page.title, "url": page.url, "text": text,
            "lines": lines.len(), "omitted_lines": lines.len() - shown, "omitted_chars": left,
        }))
    }

    /// Finds, reads, writes or opens a system setting by key (decision D57). A write settles and reports the
    /// screen change, as `shell` does.
    pub(super) async fn setting(
        &mut self,
        s: &mut Session,
        p: SettingParams,
    ) -> Result<Value, Error> {
        let device = self.device()?;
        let SettingReply::Index(index) = device.setting(SettingOp::Index).await? else {
            return Err(Error::Transport {
                detail: "the device answered a settings index request with a value".into(),
            });
        };
        if let Some(query) = &p.find {
            let searches: Vec<&str> = query.split('|').filter(|q| !q.trim().is_empty()).collect();
            let (limit, screens) = if searches.len() > 1 {
                (SETTING_LINES_OF_MANY, 1)
            } else {
                (SETTING_LINES, 3)
            };
            let mut lines: Vec<String> = Vec::new();
            let mut more = 0;
            for search in searches {
                let found = index.find(search, limit, screens);
                more += found.more;
                for line in found.lines {
                    if !lines.contains(&line) {
                        lines.push(line);
                    }
                }
            }
            return Ok(json!({"lines": lines, "more": more}));
        }
        if let Some(name) = p.open {
            let Some(found) = index.named(&name) else {
                let near: Vec<String> = index
                    .near(&name, SETTING_SCREENS_NEAR)
                    .iter()
                    .map(|s| format!("{} ({})", s.key, s.title()))
                    .collect();
                return Err(Error::Refused {
                    detail: if near.is_empty() {
                        format!(
                            "no settings screen has the key {name:?}; `find` lists screens as `screen <key>`"
                        )
                    } else {
                        format!(
                            "no settings screen has the key {name:?}; open one of: {}",
                            near.join(", ")
                        )
                    },
                });
            };
            let screen = found.key.clone();
            let link = found.link.clone().ok_or_else(|| Error::Refused {
                detail: format!(
                    "the settings screen {screen} cannot be opened by key: it shows one item (an app, a SIM) the device must be told; `shell` with `am start -a android.settings.APPLICATION_DETAILS_SETTINGS -d package:<id>` opens an app's page"
                ),
            })?;
            let act = ActParams {
                drawn: false,
                action: Action::Open {
                    url: link,
                    app: None,
                },
                approval: None,
                approved: None,
                ask: Vec::new(),
                settle: p.settle,
                timeout_ms: p.timeout_ms,
                expect_change_ms: p.expect_change_ms,
                secret_field_only: false,
                on: None,
                next: None,
                expect: Vec::new(),
                until_checked: None,
            };
            let mut result = self.act(s, act).await?;
            result.summary = format!("opened the settings screen {screen}");
            return Ok(to_value(result));
        }
        let unknown = |key: &str| {
            let found = index.find(&key.replace(['/', '_'], " "), 3, 0);
            let close: Vec<&str> = found
                .lines
                .iter()
                .filter_map(|l| l.split_whitespace().next())
                .collect();
            Error::Refused {
                detail: if close.is_empty() {
                    format!("no setting has the key {key:?}; `find` with a word lists keys")
                } else {
                    format!(
                        "no setting has the key {key:?}; closest: {}",
                        close.join(", ")
                    )
                },
            }
        };
        if let Some(keys) = p.restore {
            return self
                .restore_settings(s, &index, keys, p.force, p.settle, p.timeout_ms)
                .await;
        }
        let single = p.values.is_none();
        let writes: Vec<(String, String)> = match (p.values, p.key, p.value) {
            (Some(values), _, _) => values.into_iter().collect(),
            (None, Some(key), Some(value)) => vec![(key, value)],
            (None, key, _) => {
                let key = key.unwrap_or_default();
                if index.item(&key).is_none() {
                    return Err(unknown(&key));
                }
                let SettingReply::Value { value, hint } =
                    device.setting(SettingOp::Get(key.clone())).await?
                else {
                    return Err(Error::Transport {
                        detail: "the device answered a settings read with an index".into(),
                    });
                };
                return Ok(json!({"key": key, "value": value, "hint": hint}));
            }
        };
        for (key, _) in &writes {
            let item = index.item(key).ok_or_else(|| unknown(key))?;
            if !item.writable {
                return Err(Error::Refused {
                    detail: format!("{key} is read-only"),
                });
            }
            if item.confirm && self.physical() && !p.force {
                return Err(Error::Unsupported {
                    op: Op::Setting,
                    reason: "the device marks this setting as one its user must confirm; pass `force` only when the user asked for exactly this change",
                });
            }
        }
        let mut cfg = Config::action();
        cfg.expect_change = Some(Duration::from_millis(p.expect_change_ms.unwrap_or(250)));
        if let Some(t) = p.timeout_ms {
            cfg.timeout = Duration::from_millis(t);
        }
        if p.settle && s.last.is_none() {
            let now = self.fresh(s).await?;
            s.set_last(Some(now));
        }
        let store = self.ledger_key(device.as_ref()).await?;
        self.settings_store = Some(store.clone());
        let stored = |detail| Error::Transport { detail };
        let mut kept = originals::read(&self.home, &store).map_err(stored)?;
        let started = self.begin_action();
        let mut done: Vec<(String, String)> = Vec::new();
        let mut was = serde_json::Map::new();
        for (key, value) in writes {
            let first = !kept.contains_key(&key);
            if first {
                match device.setting(SettingOp::Get(key.clone())).await {
                    Ok(SettingReply::Value { value: before, .. })
                        if self.secrets.masked(&before) == before
                            && self.secrets.masked(&value) == value =>
                    {
                        kept.insert(
                            key.clone(),
                            Original {
                                was: before,
                                set: value.clone(),
                            },
                        );
                        originals::write(&self.home, &store, &kept).map_err(stored)?;
                    }
                    Ok(_) | Err(Error::Refused { .. }) => {}
                    Err(e) => return Err(e),
                }
            }
            let op = SettingOp::Set {
                key: key.clone(),
                value,
            };
            let wrote = device.setting(op).await;
            match (&wrote, kept.get(&key).cloned()) {
                (Ok(SettingReply::Value { value, .. }), Some(o)) if *value == o.was => {
                    kept.remove(&key);
                    originals::write(&self.home, &store, &kept).map_err(stored)?;
                }
                (Ok(SettingReply::Value { value, .. }), Some(o)) => {
                    if first {
                        was.insert(key.clone(), json!(o.was));
                    }
                    if self.secrets.masked(value) != *value {
                        kept.remove(&key);
                        originals::write(&self.home, &store, &kept).map_err(stored)?;
                    } else if *value != o.set {
                        kept.insert(
                            key.clone(),
                            Original {
                                set: value.clone(),
                                ..o
                            },
                        );
                        originals::write(&self.home, &store, &kept).map_err(stored)?;
                    }
                }
                (Err(_), Some(_)) if first => {
                    kept.remove(&key);
                    originals::write(&self.home, &store, &kept).map_err(stored)?;
                }
                _ => {}
            }
            match wrote {
                Ok(SettingReply::Value { value, .. }) => done.push((key, value)),
                Ok(SettingReply::Index(_)) => {
                    return Err(Error::Transport {
                        detail: "the device answered a settings write with an index".into(),
                    });
                }
                Err(Error::Refused { detail }) if !done.is_empty() => {
                    let before: Vec<String> =
                        done.iter().map(|(k, v)| format!("{k} = {v}")).collect();
                    return Err(Error::Refused {
                        detail: format!(
                            "{detail}{}{}",
                            phonedriver_core::error::ALREADY_SET,
                            before.join(", ")
                        ),
                    });
                }
                Err(e) => return Err(e),
            }
        }
        let action = self
            .finish(s, p.settle, cfg, started, "set".to_string(), None, None)
            .await?;
        if single {
            let (key, value) = done.remove(0);
            let mut reply = json!({"key": key, "value": value, "action": action});
            if let Some(before) = was.remove(&key) {
                reply["was"] = before;
            }
            return Ok(reply);
        }
        let values: serde_json::Map<String, Value> =
            done.into_iter().map(|(k, v)| (k, json!(v))).collect();
        let mut reply = json!({"values": values, "action": action});
        if !was.is_empty() {
            reply["was"] = Value::Object(was);
        }
        Ok(reply)
    }

    /// Writes back what each of `keys` (every changed key when there are none) was before phonedriver first wrote
    /// it, and says what happened to each (decision D120). A key whose value is no longer the one phonedriver left
    /// was changed by someone else since: it keeps that value.
    async fn restore_settings(
        &mut self,
        s: &mut Session,
        index: &phonedriver_core::settings::SettingsIndex,
        keys: Vec<String>,
        force: bool,
        settle: bool,
        timeout_ms: Option<u64>,
    ) -> Result<Value, Error> {
        let device = self.device()?;
        let store = self.ledger_key(device.as_ref()).await?;
        self.settings_store = Some(store.clone());
        let stored = |detail| Error::Transport { detail };
        let mut kept = originals::read(&self.home, &store).map_err(stored)?;
        if let Some(key) = keys.iter().find(|k| !kept.contains_key(*k)) {
            let changed: Vec<&str> = kept.keys().map(String::as_str).collect();
            return Err(Error::Refused {
                detail: if changed.is_empty() {
                    format!("phonedriver did not change {key} on this device, or any other setting")
                } else {
                    format!(
                        "phonedriver did not change {key} on this device; it changed {}",
                        changed.join(", ")
                    )
                },
            });
        }
        let keys: Vec<String> = if keys.is_empty() {
            kept.keys().cloned().collect()
        } else {
            keys
        };
        let mut cfg = Config::action();
        if let Some(t) = timeout_ms {
            cfg.timeout = Duration::from_millis(t);
        }
        if settle && s.last.is_none() && !keys.is_empty() {
            let now = self.fresh(s).await?;
            s.set_last(Some(now));
        }
        let started = self.begin_action();
        let mut lines: Vec<Value> = Vec::new();
        let mut wrote = false;
        for key in keys {
            let Some(o) = kept.get(&key).cloned() else {
                continue;
            };
            let now = match device.setting(SettingOp::Get(key.clone())).await {
                Ok(SettingReply::Value { value, .. }) => value,
                Ok(SettingReply::Index(_)) => {
                    return Err(Error::Transport {
                        detail: "the device answered a settings read with an index".into(),
                    });
                }
                Err(Error::Refused { detail }) => {
                    lines.push(json!({"key": key, "state": "failed", "value": o.set, "was": o.was, "why": detail}));
                    continue;
                }
                Err(e) => return Err(e),
            };
            let confirm = index.item(&key).is_some_and(|i| i.confirm);
            let line = if now == o.was {
                kept.remove(&key);
                json!({"key": key, "state": "already", "value": now, "was": o.was})
            } else if now != o.set {
                kept.remove(&key);
                json!({"key": key, "state": "kept", "value": now, "was": o.was})
            } else if confirm && self.physical() && !force {
                json!({"key": key, "state": "needs_force", "value": now, "was": o.was})
            } else {
                let op = SettingOp::Set {
                    key: key.clone(),
                    value: o.was.clone(),
                };
                match device.setting(op).await {
                    Ok(SettingReply::Value { value, .. }) => {
                        wrote = true;
                        kept.remove(&key);
                        json!({"key": key, "state": "restored", "value": value, "was": o.was, "from": now})
                    }
                    Ok(SettingReply::Index(_)) => {
                        return Err(Error::Transport {
                            detail: "the device answered a settings write with an index".into(),
                        });
                    }
                    Err(Error::Refused { detail }) => {
                        json!({"key": key, "state": "failed", "value": now, "was": o.was, "why": detail})
                    }
                    Err(e) => return Err(e),
                }
            };
            originals::write(&self.home, &store, &kept).map_err(stored)?;
            lines.push(line);
        }
        let mut reply = json!({"restored": lines});
        if wrote {
            reply["action"] = to_value(
                self.finish(s, settle, cfg, started, "restored".to_string(), None, None)
                    .await?,
            );
        }
        Ok(reply)
    }

    /// What `release` answers: the settings phonedriver changed on this device that it has not put back. Nothing is
    /// restored here, because the change may be what the agent was asked for.
    pub(super) async fn settings_left(&mut self) -> Value {
        if self.settings_store.is_none()
            && let Ok(device) = self.device()
        {
            self.settings_store = self.ledger_key(device.as_ref()).await.ok();
        }
        let Some(store) = self.settings_store.clone() else {
            return json!({});
        };
        let left: Vec<Value> = originals::read(&self.home, &store)
            .unwrap_or_default()
            .into_iter()
            .map(|(key, o)| json!({"device": self.id, "key": key, "was": o.was, "set": o.set}))
            .collect();
        if left.is_empty() {
            json!({})
        } else {
            json!({"settings_changed": left})
        }
    }

    /// Copies one file between the folder the person allowed and the device's shared storage (decision D119). The
    /// reply is a receipt: where the file is now, its size and its SHA-256, never its bytes.
    pub(super) async fn files(
        &mut self,
        s: &mut Session,
        p: crate::wire::FilesParams,
    ) -> Result<Value, Error> {
        use super::super::files as host;
        let refused = |detail| Error::Refused { detail };
        let device = self.device()?;
        let folder = host::folder(p.folder.as_deref()).map_err(refused)?;
        if p.push.is_none() && p.pull.is_none() {
            return self.files_listed(s, p).await;
        }
        if let Some(name) = p.push {
            let from = host::source(&folder, &name).map_err(refused)?;
            let base = from
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| refused(format!("{name} has a name that is not text")))?;
            let base = phonedriver_core::files::name(base).map_err(refused)?;
            let to = p.to.unwrap_or(phonedriver_core::files::Shelf::of(base));
            let bytes = tokio::fs::read(&from)
                .await
                .map_err(|e| refused(format!("cannot read {}: {e}", from.display())))?;
            host::too_large(&name, bytes.len() as u64).map_err(refused)?;
            let sha256 = host::sha256(&bytes);
            self.transfer_allowed(
                p.approval,
                p.approved.as_ref(),
                format!("copy {base} to the phone's {} folder", to.folder()),
                vec![
                    format!("from {}", from.display()),
                    format!("{} bytes, SHA-256 {sha256}", bytes.len()),
                ],
            )?;
            let at = device.file_push(to, base, &bytes).await?;
            return Ok(
                json!({"pushed": name, "to": to, "device_path": at, "bytes": bytes.len(), "sha256": sha256}),
            );
        }
        let asked = p.pull.unwrap_or_default();
        let path = phonedriver_core::files::shared(&asked).map_err(refused)?;
        let base = path.rsplit('/').next().unwrap_or_default().to_string();
        let to = host::destination(&folder, &base).map_err(refused)?;
        let named = path.strip_prefix("/sdcard/").unwrap_or(&path);
        self.transfer_allowed(
            p.approval,
            p.approved.as_ref(),
            format!("copy {named} from the phone"),
            vec![format!("to {}", to.display())],
        )?;
        let bytes = device.file_pull(&path, host::LIMIT).await?;
        host::keep(&to, &bytes).map_err(refused)?;
        Ok(
            json!({"pulled": named, "file": base, "bytes": bytes.len(), "sha256": host::sha256(&bytes)}),
        )
    }

    /// What a pull could name: the newest files of each shelf, or more of the one folder asked for, each with its
    /// size and when it was written. The names of a person's files are theirs, so on their phone a listing waits
    /// for their word, which may be for the session; it moves no file.
    async fn files_listed(
        &mut self,
        s: &mut Session,
        p: crate::wire::FilesParams,
    ) -> Result<Value, Error> {
        let within = p
            .list
            .as_deref()
            .map(phonedriver_core::files::folder)
            .transpose()
            .map_err(|detail| Error::Refused { detail })?;
        let label = match &within {
            Some(folder) => format!("{FILE_LISTING}{folder} folder"),
            None => format!(
                "{FILE_LISTING}{} folders",
                phonedriver_core::files::PULL_FROM.join(", ")
            ),
        };
        if self.physical() && !s.files_listed {
            match (p.approval, p.approved.as_ref()) {
                (Some(Approval::Autonomous), _) => {}
                (Some(Approval::Once), Some(shown)) if shown.label == label => {}
                (Some(Approval::Session), Some(shown)) if shown.label == label => {
                    s.files_listed = true;
                }
                _ => {
                    return Err(Error::NeedsApproval {
                        label,
                        category: Category::Files,
                        app: None,
                        details: Vec::new(),
                    });
                }
            }
        }
        let listing = self.device()?.file_list(within.as_deref()).await?;
        let mut files = listing.files;
        files.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.path.cmp(&b.path)));
        let all = files.len();
        let shown: Vec<_> = match within {
            Some(_) => files.into_iter().take(LISTED_OF_A_FOLDER).collect(),
            None => {
                let mut of_shelf = std::collections::BTreeMap::<String, usize>::new();
                files
                    .into_iter()
                    .filter(|f| {
                        let shelf = f.path.split('/').next().unwrap_or_default();
                        let n = of_shelf.entry(shelf.to_string()).or_default();
                        *n += 1;
                        *n <= LISTED_OF_A_SHELF
                    })
                    .collect()
            }
        };
        let mut reply = json!({"files": shown, "more": all - shown.len(), "now": listing.now});
        if listing.unnamed > 0 {
            reply["unnamed"] = listing.unnamed.into();
        }
        Ok(reply)
    }

    /// On a person's phone every transfer waits for their word, and their word is for the transfer they were
    /// shown: this file, these bytes, this place. An approval for the session does not cover the next file.
    fn transfer_allowed(
        &self,
        approval: Option<Approval>,
        approved: Option<&Approved>,
        label: String,
        details: Vec<String>,
    ) -> Result<(), Error> {
        if !self.physical() {
            return Ok(());
        }
        match (approval, approved) {
            (Some(Approval::Autonomous), _) => Ok(()),
            (Some(Approval::Once | Approval::Session), Some(shown))
                if shown.label == label && shown.details == details =>
            {
                Ok(())
            }
            _ => Err(Error::NeedsApproval {
                label,
                category: Category::Files,
                app: None,
                details,
            }),
        }
    }

    /// Everything but an emulator or a Simulator belongs to a person.
    pub(super) fn physical(&self) -> bool {
        match self.id.split_once(':') {
            Some(("android", serial)) => !serial.starts_with("emulator-"),
            Some(("sim" | "fake", _)) => false,
            _ => true,
        }
    }

    /// The key of this device's entries in the record: the phone's own serial number, which a change of connection
    /// does not change, so a phone that later gets this one's address does not inherit its list.
    pub(super) async fn ledger_key(&self, device: &dyn Device) -> Result<String, Error> {
        let live = self.live.as_ref().ok_or_else(|| Error::DeviceGone {
            id: self.id.clone(),
        })?;
        live.ledger_key
            .get_or_try_init(|| async {
                if !self.physical() {
                    return Ok(self.id.clone());
                }
                Ok(match device.hardware_serial().await? {
                    Some(serial) => format!("android:{serial}"),
                    None => self.id.clone(),
                })
            })
            .await
            .cloned()
    }

    /// Whether phonedriver installed this app on this device and nobody has installed it again since.
    pub(super) async fn installed_by_us(
        &self,
        device: &dyn Device,
        app: &AppId,
    ) -> Result<bool, Error> {
        if self.ledger.is_under_test(&app.0) {
            return Ok(true);
        }
        let key = self.ledger_key(device).await?;
        let entries = self
            .ledger
            .entries(&key)
            .map_err(|detail| Error::Transport { detail })?;
        let Some(entry) = entries.into_iter().find(|e| e.id == app.0) else {
            return Ok(false);
        };
        Ok(match entry.installed_at {
            Some(then) => device.installed_at(app).await?.as_deref() == Some(then.as_str()),
            None => true,
        })
    }

    pub(super) async fn health(&mut self) -> Result<Value, Error> {
        let device = self.device()?;
        device.tree().await?;
        let frames_ms = match device.frames() {
            None => None,
            Some(mut rx) => {
                rx.mark_unchanged();
                let started = Instant::now();
                match tokio::time::timeout(Duration::from_secs(1), rx.changed()).await {
                    Ok(Ok(())) => Some(started.elapsed().as_millis() as u64),
                    _ => None,
                }
            }
        };
        // Android sends no frame while nothing on the screen changes (decision D978).
        let still = frames_ms.is_none()
            && device.frames().is_some_and(|rx| rx.borrow().seq > 0)
            && device.screen_state().await.is_ok_and(|s| s.on)
            && !matches!(device.stream_current().await, Some(Err(_)));
        let crash_watch = match device.faults() {
            None => None,
            // The agent says after reading `dumpsys`, which a call right after the connection is ahead of.
            Some(mut faults) => {
                tokio::time::timeout(CRASH_WATCH_WAIT, faults.wait_for(|f| f.answered()))
                    .await
                    .ok()
                    .and_then(|r| r.ok().map(|f| f.watching()))
            }
        };
        let info = device.info();
        Ok(
            json!({"id": info.id, "model": info.model, "os": info.os, "frames_ms": frames_ms, "still": still, "hidden_display": device.hidden_display(), "crash_watch": crash_watch}),
        )
    }

    /// With `marks`, boxes every element that takes a tap, a long press or text, labelled with the ref a tap on it
    /// would use. Screenshots are one pixel per point, so element bounds are pixel coordinates.
    pub(super) async fn screenshot(
        &mut self,
        s: &mut Session,
        p: ScreenshotParams,
    ) -> Result<ScreenshotResult, Error> {
        let inline = p.inline || p.inline_only;
        let keep = !p.inline_only;
        self.need(
            Capabilities::SCREENSHOT,
            Op::Screenshot,
            "this device has no screen capture",
        )?;
        if p.unlabeled && p.marks {
            return Err(Error::Refused {
                detail: "`unlabeled` is a picture of its own: leave `marks` out".into(),
            });
        }
        if p.unexplained && (p.marks || p.unlabeled || p.within.is_some()) {
            return Err(Error::Refused {
                detail: "`unexplained` is pictures of their own: leave `marks`, `unlabeled` and `within` out"
                    .into(),
            });
        }
        let device = self.device()?;
        let now = if p.marks || p.within.is_some() || p.unlabeled || p.unexplained {
            Some(self.fresh(s).await?)
        } else {
            None
        };
        let part = match (&p.within, &now) {
            (Some(target), Some(now)) => {
                let found = s.resolve_read(target, now)?;
                let Some(e) = found.element else {
                    return Err(Error::Refused {
                        detail: "`within` takes an element (a ref or its text), not a point".into(),
                    });
                };
                Some((e.r#ref, e.bounds))
            }
            _ => None,
        };
        let controls: Option<Vec<Element>> = match (p.unlabeled, &now) {
            (true, Some(now)) => {
                let root = part.map(|(r, _)| r);
                let found = now.unlabeled(root).map_err(|r| Error::Refused {
                    detail: format!("@{r} is not on the screen"),
                })?;
                if found.is_empty() {
                    return Ok(no_picture());
                }
                Some(found.into_iter().cloned().collect())
            }
            _ => None,
        };
        let part = part.filter(|_| !p.unlabeled);
        let shot = if p.pixels {
            device.screenshot_pixels().await
        } else {
            device.screenshot(Quality(100)).await
        };
        // Observed on GitHub's Linux runner (2026-11-24): the video stream ended, and the reconnect below ran
        // while this handle still held the old control connection open, so the agent kept the lane and
        // answered "lane in use" until the wait for it ran out.
        drop(device);
        let mut image = match shot {
            Err(Error::DeviceGone { .. }) => {
                let display = self.live.as_ref().map(|l| l.display);
                self.live = None;
                self.ensure_live(display.unwrap_or(DisplayMode::Main))
                    .await?;
                self.device()?.screenshot(Quality(100)).await?
            }
            shot => shot?,
        };
        let transient = if p.transient && p.within.is_none() && !p.unlabeled && !p.unexplained {
            self.transient(&image).await?
        } else {
            Vec::new()
        };
        if p.unexplained {
            let mut explained = now.as_ref().map(Rendered::explained).unwrap_or_default();
            let bar = self
                .shown
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(|t| t.status_bar);
            if let Some(bar) = bar {
                explained.push(Rect {
                    x: 0.0,
                    y: 0.0,
                    w: image.width as f32,
                    h: bar,
                });
            }
            return self.unexplained(image, explained, inline, keep).await;
        }
        let mut strip_refs = None;
        if let Some(controls) = controls {
            let png = std::mem::take(&mut image.bytes);
            let strip = tokio::task::spawn_blocking(move || {
                let shown: Vec<&Element> = controls.iter().collect();
                phonedriver_video::marks::unlabeled_strip(&png, &shown)
            })
            .await
            .map_err(|e| Error::Transport {
                detail: format!("the strip task failed: {e}"),
            })?
            .map_err(|detail| Error::Transport {
                detail: format!("cannot make the strip: {detail}"),
            })?;
            let Some(strip) = strip else {
                return Ok(no_picture());
            };
            (image.width, image.height, image.bytes) = (strip.width, strip.height, strip.png);
            strip_refs = Some(strip.refs);
        }
        let mut origin = None;
        let part = match part {
            Some((r, b)) => {
                let m = crate::wire::CROP_MARGIN;
                let (x, y) = ((b.x - m).max(0.0).floor(), (b.y - m).max(0.0).floor());
                let (right, bottom) = (
                    (b.x + b.w + m).min(image.width as f32).ceil(),
                    (b.y + b.h + m).min(image.height as f32).ceil(),
                );
                if b.w <= 0.0 || b.h <= 0.0 || right <= x || bottom <= y {
                    return Err(Error::Refused {
                        detail: format!(
                            "@{r} is not on the screen, so there is no picture of it; scroll to it first"
                        ),
                    });
                }
                origin = Some(crate::wire::PointJson { x, y });
                Some((x, y, right - x, bottom - y))
            }
            None => None,
        };
        let mut marked = None;
        if let Some(now) = now.filter(|_| p.marks) {
            let marks: Vec<phonedriver_video::marks::Mark> = now
                .elements
                .iter()
                .filter(|e| {
                    e.actions
                        .intersects(Actions::TAP | Actions::LONG_PRESS | Actions::EDIT)
                        && e.bounds.w > 0.0
                        && e.bounds.h > 0.0
                        && part.is_none_or(|(x, y, w, h)| {
                            let c = e.bounds.center();
                            (x..x + w).contains(&c.x) && (y..y + h).contains(&c.y)
                        })
                })
                .map(|e| phonedriver_video::marks::Mark {
                    label: e.r#ref.to_string(),
                    x: e.bounds.x,
                    y: e.bounds.y,
                    w: e.bounds.w,
                    h: e.bounds.h,
                })
                .collect();
            let png = std::mem::take(&mut image.bytes);
            let drawn = tokio::task::spawn_blocking(move || {
                phonedriver_video::marks::draw_marks(&png, &marks).map(|b| (b, marks.len()))
            })
            .await
            .map_err(|e| Error::Transport {
                detail: format!("the marks task failed: {e}"),
            })?
            .map_err(|detail| Error::Transport {
                detail: format!("cannot draw marks: {detail}"),
            })?;
            image.bytes = drawn.0;
            marked = Some(drawn.1 as u32);
        }
        if let Some((x, y, w, h)) = part {
            let png = std::mem::take(&mut image.bytes);
            let (w, h, bytes) = tokio::task::spawn_blocking(move || {
                phonedriver_video::marks::crop(&png, x as u32, y as u32, w as u32, h as u32)
            })
            .await
            .map_err(|e| Error::Transport {
                detail: format!("the crop task failed: {e}"),
            })?
            .map_err(|detail| Error::Transport {
                detail: format!("cannot cut the picture: {detail}"),
            })?;
            (image.width, image.height, image.bytes) = (w, h, bytes);
        }
        let path = match keep {
            false => String::new(),
            true => {
                let path = self.tmp_file("png");
                path.parent()
                    .map_or(Ok(()), crate::private::dir)
                    .and_then(|()| crate::private::write(&path, &image.bytes))
                    .map_err(|e| Error::Transport {
                        detail: format!("cannot write {}: {e}", path.display()),
                    })?;
                path.display().to_string()
            }
        };
        let bar = self
            .shown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|t| t.status_bar)
            .or_else(|| {
                let bars = self.device().ok()?.system_bars();
                bars.iter().find(|r| r.y == 0.0).map(|r| r.h)
            });
        let status_bar = bar
            .zip(self.live.as_ref().map(|l| l.screen().h))
            .filter(|&(_, h)| h > 0.0)
            .map(|(bar, h)| (bar * image.height as f32 / h).ceil() as u32);
        let whole = origin.is_none() && strip_refs.is_none();
        let system_strip = Some(self.above_the_system_strip(image.height as usize) as u32)
            .filter(|&end| whole && end < image.height);
        Ok(ScreenshotResult {
            path,
            width: image.width,
            height: image.height,
            scale: 1.0,
            data_b64: inline
                .then(|| base64::engine::general_purpose::STANDARD.encode(&image.bytes)),
            marks: marked,
            status_bar: status_bar.filter(|_| whole),
            system_strip,
            transient,
            origin,
            unlabeled: strip_refs,
            unexplained: None,
        })
    }

    /// The keyboard, the caret and what the system draws over the app for a moment on the screen `image` shows, in its
    /// pixels. The device's overlays are asked for first: they are gone soonest.
    async fn transient(
        &self,
        image: &phonedriver_core::device::Image,
    ) -> Result<Vec<Transient>, Error> {
        let Some(screen) = self.live.as_ref().map(|l| l.screen()) else {
            return Ok(Vec::new());
        };
        let device = self.device()?;
        let overlays = device.overlays().await;
        let tree = device.tree().await?;
        let keyboard = tree
            .windows
            .iter()
            .filter(|w| w.kind == "input_method")
            .map(|w| ("keyboard", w.bounds));
        let (x, y) = (
            image.width as f32 / screen.w,
            image.height as f32 / screen.h,
        );
        Ok(keyboard
            .chain(overlays)
            .map(|(kind, r)| Transient {
                kind: kind.into(),
                x: (r.x * x).floor(),
                y: (r.y * y).floor(),
                w: ((r.x + r.w) * x).ceil() - (r.x * x).floor(),
                h: ((r.y + r.h) * y).ceil() - (r.y * y).floor(),
            })
            .collect())
    }

    /// Cuts the parts with detail outside `explained` out of a screenshot and, unless the caller asked for the pictures
    /// only, writes each to a file (decision D224).
    async fn unexplained(
        &self,
        image: phonedriver_core::device::Image,
        explained: Vec<Rect>,
        inline: bool,
        keep: bool,
    ) -> Result<ScreenshotResult, Error> {
        let rects: Vec<(f32, f32, f32, f32)> =
            explained.iter().map(|r| (r.x, r.y, r.w, r.h)).collect();
        let png = image.bytes;
        let cut = tokio::task::spawn_blocking(move || {
            phonedriver_video::marks::unexplained(&png, &rects)?
                .into_iter()
                .map(|(x, y, w, h)| {
                    phonedriver_video::marks::crop(&png, x, y, w, h).map(|c| ((x, y), c))
                })
                .collect::<Result<Vec<_>, String>>()
        })
        .await
        .map_err(|e| Error::Transport {
            detail: format!("the crop task failed: {e}"),
        })?
        .map_err(|detail| Error::Transport {
            detail: format!("cannot cut the picture: {detail}"),
        })?;
        let mut parts = Vec::new();
        for ((x, y), (width, height, bytes)) in cut {
            let path = match keep {
                false => String::new(),
                true => {
                    let path = self.tmp_file("png");
                    path.parent()
                        .map_or(Ok(()), crate::private::dir)
                        .and_then(|()| crate::private::write(&path, &bytes))
                        .map_err(|e| Error::Transport {
                            detail: format!("cannot write {}: {e}", path.display()),
                        })?;
                    path.display().to_string()
                }
            };
            parts.push(crate::wire::Part {
                origin: crate::wire::PointJson {
                    x: x as f32,
                    y: y as f32,
                },
                width,
                height,
                path,
                data_b64: inline.then(|| base64::engine::general_purpose::STANDARD.encode(&bytes)),
            });
        }
        let first = parts.first();
        Ok(ScreenshotResult {
            path: first.map(|p| p.path.clone()).unwrap_or_default(),
            width: first.map_or(0, |p| p.width),
            height: first.map_or(0, |p| p.height),
            scale: 1.0,
            data_b64: None,
            marks: None,
            status_bar: None,
            system_strip: None,
            transient: Vec::new(),
            origin: first.map(|p| p.origin),
            unlabeled: None,
            unexplained: Some(parts),
        })
    }

    /// Renders a tree read just now: it is also the newest window list, good for the events heard so far. A tree
    /// read earlier, while events were still being heard, is rendered with `rendered` and noted with the count its
    /// read began at.
    pub(super) fn build(
        &self,
        s: &mut Session,
        tree: &RawTree,
        settle: Option<SettleLine>,
    ) -> Rendered {
        self.see(tree, self.windows_heard);
        self.rendered(s, tree, settle)
    }

    /// `build` for a tree whose read began after `heard` window events, when that is known.
    pub(super) fn build_noted(
        &self,
        s: &mut Session,
        tree: &RawTree,
        heard: Option<u64>,
    ) -> Rendered {
        match heard {
            Some(heard) => {
                self.see(tree, heard);
                self.rendered(s, tree, None)
            }
            None => self.build(s, tree, None),
        }
    }

    pub(super) fn rendered(
        &self,
        s: &mut Session,
        tree: &RawTree,
        settle: Option<SettleLine>,
    ) -> Rendered {
        let tree = &*self.secrets.without_cut_heads(tree);
        *self.shown.lock().unwrap_or_else(|e| e.into_inner()) = Some(tree.clone());
        let (info, screen, secure_hidden, notice) = match &self.live {
            Some(l) => (
                l.device.info().clone(),
                l.screen(),
                !tree.screen_off && l.device.secure_content_hidden(tree),
                l.device.notice(),
            ),
            None => return Rendered::build(Vec::new(), &[], Header::default()),
        };
        let nodes = prune(tree);
        let refs = s.refs.assign(tree, &nodes);
        let alerts = phonedriver_core::alert::find(tree, screen);
        let front = tree
            .windows
            .iter()
            .filter(|w| !alerts.iter().any(|(id, _)| *id == w.id))
            .find(|w| w.kind == "application" && w.package.is_some());
        let (left, right) = front
            .filter(|_| tree.outside.is_empty())
            .map_or((false, false), |w| {
                (w.bounds.x > 1.0, w.bounds.x + w.bounds.w < screen.w - 1.0)
            });
        let app = match tree.outside.first() {
            Some(o) => Some(AppLine {
                id: o.package.clone().unwrap_or_else(|| "unknown".into()),
                name: Some(phonedriver_core::scope::OUTSIDE_NAME.into()),
            }),
            None => front.and_then(|w| w.package.clone()).map(|id| {
                let name = self
                    .names
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&id)
                    .cloned();
                AppLine { id, name }
            }),
        };
        let keyboard = tree
            .windows
            .iter()
            .find(|w| w.kind == "input_method")
            .map(|w| w.bounds);
        let header = Header {
            device: Some(DeviceLine {
                id: info.id,
                model: info.model,
                os: info.os,
                screen,
                orientation: if screen.w > screen.h {
                    Orientation::Landscape
                } else {
                    Orientation::Portrait
                },
                notice: notice.map(str::to_string),
            }),
            app,
            keyboard,
            settle,
            secure_hidden,
            alerts: alerts.into_iter().map(|(_, a)| a).collect(),
            popup: left && right,
            partial: left != right,
            cut: tree.cut,
            too_large: tree.cut && tree.nodes.len() >= phonedriver_core::raw::MAX_NODES,
            unread: tree.unread,
        };
        if header.secure_hidden {
            self.claim_hidden(tree);
        }
        let drawn = nodes.iter().map(|n| tree.drawn(n.raw)).collect();
        let mut built = Rendered::build(nodes, &refs, header);
        built.drawn = drawn;
        if built
            .elements
            .iter()
            .any(|e| secret_field::kind(e).is_some())
        {
            *self.secret_seen.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(tokio::time::Instant::now());
        }
        built
    }
}

/// The app in front and the token that replacing it changes, where there is one; never the home app.
async fn front_and_stamp(device: &dyn Device) -> Option<(AppId, String)> {
    let app = device.foreground().await.ok()??;
    if device.home_app().await.ok().flatten().as_ref() == Some(&app) {
        return None;
    }
    let stamp = device.updated_at(&app).await.ok()??;
    Some((app, stamp))
}

/// Whether the top application window is the app's: the "Updating..." screen can lie over it after it has focus.
async fn on_top(device: &dyn Device, app: &AppId) -> bool {
    device.tree().await.is_ok_and(|tree| {
        tree.windows
            .iter()
            .find(|w| w.kind == "application" && w.package.is_some())
            .is_some_and(|w| w.package.as_deref() == Some(app.0.as_str()))
    })
}

/// The reply of an `unlabeled` screenshot of a screen with nothing to show: no capture, no file, no image.
fn no_picture() -> ScreenshotResult {
    ScreenshotResult {
        path: String::new(),
        width: 0,
        height: 0,
        scale: 1.0,
        data_b64: None,
        marks: None,
        status_bar: None,
        system_strip: None,
        transient: Vec::new(),
        origin: None,
        unlabeled: Some(Vec::new()),
        unexplained: None,
    }
}

/// The most frames a second a device's own recording is left at: the Android agent's stream.
const DEVICE_FPS: u32 = 30;

/// How far a finger may wander and still be drawn as a tap, in points. A swipe or a drag is not one.
const TAP_STILL: f32 = 10.0;

/// Where and when, in a recording that began at `began`, each finger of `sent` tapped or held.
fn taps(sent: &[(Instant, Gesture)], began: Instant) -> Vec<compose::Tap> {
    sent.iter()
        .flat_map(|(at, gesture)| {
            gesture.fingers.iter().filter_map(move |path| {
                let down = path.first()?;
                path.iter()
                    .all(|p| (p.at.x - down.at.x).hypot(p.at.y - down.at.y) <= TAP_STILL)
                    .then(|| compose::Tap {
                        at_ms: at.saturating_duration_since(began).as_millis() as u64
                            + u64::from(down.t_ms),
                        x: down.at.x,
                        y: down.at.y,
                    })
            })
        })
        .collect()
}

/// The screenshot's own end-to-end tests over the fake device: the picture a caller asks for in the reply only keeps
/// no file, the file a caller asks for holds the same bytes, and a trace that keeps screens keeps the picture the
/// daemon did not. They live beside the actor rather than in `tests/` because a test target needs the crate's binary
/// profile, which `blaze` cannot codegen in this tree (`ios_setup`'s coroutine, no-rustc E #85).
#[cfg(test)]
mod shot_tests {
    use std::sync::Arc;

    use phonedriver_core::device::{Device, DeviceCore, Image, ImageFormat};
    use phonedriver_core::error::Error;
    use phonedriver_core::geometry::Scale;
    use phonedriver_core::raw::RawTree;
    use phonedriver_core::testing::FakeDevice;
    use serde_json::{Value, json};

    use crate::daemon::policy::Policy;
    use crate::daemon::trace::TraceOptions;
    use crate::daemon::{Config, Daemon, DeviceSource, Listed};

    struct OneDevice(Arc<FakeDevice>);

    #[async_trait::async_trait]
    impl DeviceSource for OneDevice {
        async fn list(&self) -> Result<Vec<Listed>, Error> {
            let capabilities = <FakeDevice as DeviceCore>::info(&self.0).capabilities;
            Ok(vec![Listed {
                id: "fake:1".into(),
                model: "Fake".into(),
                os: Some("FakeOS 1".into()),
                tier: "fake".into(),
                capabilities,
            }])
        }
        async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
            Ok(self.0.clone())
        }
    }

    /// A screen of one app with one control on it, which a screenshot of the whole screen does not read.
    fn screen() -> RawTree {
        let json = r#"{"windows":[{"id":41,"type":"application","package":"dev.phonedriver.testbed","layer":1,"bounds":[0,0,360,800]}],"nodes":[
            {"p":-1,"w":41,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vV","n":"1"},
            {"p":0,"w":41,"cls":"android.widget.Button","text":"One","b":[0,0,360,100],"f":"vVe","a":["tap"],"n":"2"}]}"#;
        RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
    }

    /// A screen's picture at one pixel per point: every luma pixel `y`.
    fn picture(y: u8) -> Image {
        let (w, h) = (360usize, 800usize);
        let frame = phonedriver_video::frame_store::Frame::from_i420(
            w as u32,
            h as u32,
            vec![y; w * h],
            vec![128; w * h / 4],
            vec![128; w * h / 4],
        );
        Image {
            width: w as u32,
            height: h as u32,
            format: ImageFormat::Png,
            bytes: phonedriver_video::image::encode_png(&frame, 1.0).unwrap(),
        }
    }

    fn daemon(trace: TraceOptions) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
        let png = picture(128);
        let fake = Arc::new(FakeDevice::new(vec![screen()]).with_screenshot(png));
        let home = tempfile::tempdir().unwrap();
        let d = Daemon::start(
            Arc::new(OneDevice(fake.clone())),
            Config {
                home: home.path().to_path_buf(),
            },
            trace,
            Vec::new(),
            Policy::default(),
            None,
        );
        (d, fake, home)
    }

    async fn shot(d: &Daemon, params: Value) -> Value {
        let said = params.clone();
        d.call("default", "screenshot", params)
            .await
            .unwrap_or_else(|e| panic!("screenshot {said} failed: {e:?}"))
    }

    fn picture_of(reply: &Value) -> Vec<u8> {
        let data = reply["data_b64"]
            .as_str()
            .unwrap_or_else(|| panic!("no picture in {reply}"));
        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data).unwrap()
    }

    /// Every file under `dir`, and none when it is not there.
    fn files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(files(&p));
            } else {
                out.push(p);
            }
        }
        out.sort();
        out
    }

    /// The picture goes into the reply alone: no file is kept, and its bytes are the device's own. The same request
    /// without the opt-in, which is what every other caller sends, keeps the file and the same bytes in it.
    #[tokio::test]
    async fn a_picture_asked_for_in_the_reply_only_keeps_no_file_and_the_same_bytes() {
        let (d, _fake, home) = daemon(TraceOptions::default());
        let shown = shot(&d, json!({"inline": true, "inline_only": true})).await;
        assert_eq!(
            shown["path"], "",
            "the reply names the file {:?}",
            shown["path"]
        );
        assert_eq!(picture_of(&shown), picture(128).bytes);
        assert!(
            files(&home.path().join("tmp")).is_empty(),
            "a picture asked for in the reply only left {:?}",
            files(&home.path().join("tmp"))
        );
        let kept = shot(&d, json!({"inline": true})).await;
        let path = std::path::PathBuf::from(kept["path"].as_str().unwrap());
        assert_eq!(
            std::fs::read(&path).unwrap(),
            picture(128).bytes,
            "{}",
            path.display()
        );
        assert_eq!(picture_of(&kept), picture_of(&shown));
    }

    /// Each call's picture is the frame taken for it, not one kept from the call before.
    #[tokio::test]
    async fn a_picture_asked_for_in_the_reply_only_is_the_frame_of_that_call() {
        let (d, fake, _home) = daemon(TraceOptions::default());
        let first = shot(&d, json!({"inline": true, "inline_only": true})).await;
        let later = picture(20);
        fake.set_screenshot(later.clone());
        let second = shot(&d, json!({"inline": true, "inline_only": true})).await;
        assert_eq!(picture_of(&first), picture(128).bytes);
        assert_eq!(
            picture_of(&second),
            later.bytes,
            "the second call sent an older frame"
        );
    }

    /// A trace that keeps screens keeps the picture of a screenshot the daemon kept no file for.
    #[tokio::test]
    async fn a_trace_that_keeps_screens_keeps_a_picture_the_daemon_did_not() {
        let (d, _fake, home) = daemon(TraceOptions {
            full: false,
            screens: true,
        });
        let shown = shot(&d, json!({"inline": true, "inline_only": true})).await;
        assert_eq!(
            shown["path"], "",
            "the reply names the file {:?}",
            shown["path"]
        );
        let traces = home.path().join("traces");
        let trace = files(&traces)
            .into_iter()
            .find(|f| f.extension().is_some_and(|e| e == "jsonl"))
            .unwrap_or_else(|| panic!("no trace under {}", traces.display()));
        let line: Value = serde_json::from_str(
            std::fs::read_to_string(&trace)
                .unwrap()
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap();
        let name = line["screen"]
            .as_str()
            .unwrap_or_else(|| panic!("the trace names no screen: {line}"));
        assert_eq!(
            std::fs::read(traces.join(name)).unwrap(),
            picture(128).bytes,
            "the trace's picture is not the one the device gave"
        );
    }

    /// What the file writes a caller asked to skip cost on this host, over the same fake device.
    #[tokio::test]
    async fn the_reply_only_form_writes_the_file_that_the_other_form_writes() {
        let (d, _fake, home) = daemon(TraceOptions::default());
        let rounds = 40;
        let mut only = Vec::new();
        for _ in 0..rounds {
            let started = std::time::Instant::now();
            let _ = shot(&d, json!({"inline": true, "inline_only": true})).await;
            only.push(started.elapsed());
        }
        assert!(
            files(&home.path().join("tmp")).is_empty(),
            "{rounds} pictures in the reply only left {:?}",
            files(&home.path().join("tmp"))
        );
        let mut kept = Vec::new();
        for _ in 0..rounds {
            let started = std::time::Instant::now();
            let _ = shot(&d, json!({"inline": true})).await;
            kept.push(started.elapsed());
        }
        assert_eq!(
            files(&home.path().join("tmp")).len(),
            rounds,
            "the kept form did not write one file per call"
        );
        let p50 = |mut v: Vec<std::time::Duration>| {
            v.sort();
            v[v.len() / 2]
        };
        eprintln!(
            "screenshot of {} bytes on the fake device, {} calls each: reply only p50 {:.2} ms, file p50 {:.2} ms",
            picture(128).bytes.len(),
            rounds,
            p50(only).as_secs_f64() * 1000.0,
            p50(kept).as_secs_f64() * 1000.0
        );
    }
}
