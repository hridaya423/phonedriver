use super::*;

impl Actor {
    /// One more run of a call whose connection went, over whichever of the device's connections answers: when
    /// nothing of it can have reached the device, or running it twice ends the same (decision D821).
    pub(super) async fn carry(
        &mut self,
        s: &mut Session,
        call: Call,
        display: DisplayMode,
    ) -> Result<Value, Error> {
        let look = call.shows_what_landed();
        let pushes = matches!(&call, Call::Files(p) if p.push.is_some());
        if self.live.is_some() && self.source.better(&self.id).await {
            let previous = self.live.take();
            if let Err(e) = self.reopen(display).await {
                eprintln!("{} was not opened again over its cable: {e}", self.id);
                self.live = previous;
            }
        }
        let holds = call.holds_secret();
        if holds && (self.moved.is_some() || self.downgraded.is_some()) {
            self.keeps_the_secret()?;
        }
        let secret = holds && self.source.encrypted(&self.id);
        let movable = self.source.can_move(&self.id).await;
        if secret && movable && self.live.is_none() && self.opened_on.is_some() {
            self.reopen(display).await?;
            self.keeps_the_secret()?;
        }
        let spare = movable.then(|| call.clone());
        let began = tokio::time::Instant::now();
        let sent = self.inputs.load(Ordering::SeqCst);
        let result = self.watched(s, call).await;
        let (Err(e), Some(again)) = (&result, spare) else {
            let copying = pushes && self.inputs.load(Ordering::SeqCst) != sent;
            return match result {
                Err(e @ (Error::Transport { .. } | Error::DeviceGone { .. })) if copying => {
                    if crate::daemon::dropped(&e) {
                        self.live = None;
                    }
                    Err(Error::Interrupted {
                        detail: format!(
                            "the connection was lost while this file was being copied ({e}). It may or may not be on the device: {look} before repeating it"
                        ),
                    })
                }
                other => other,
            };
        };
        // An `interrupted` call left no connection, or one opened since the drop, which dropping would end.
        let interrupted = matches!(e, Error::Interrupted { .. });
        if !interrupted && !self.lost_its_connection(e).await {
            return result;
        }
        let unsent = self.inputs.load(Ordering::SeqCst) == sent;
        if !interrupted {
            self.live = None;
        }
        if unsent || (again.same_twice() && !self.guarded_out) {
            if unsent {
                (self.once_spent, self.guarded_out) = (false, false);
            }
            self.reopen(display).await?;
            if secret {
                self.keeps_the_secret()?;
            }
            let mut again = again;
            let earlier = again.resume_wait(began.elapsed());
            let result = self.watched(s, again).await;
            return result.map_err(|e| waited_before(earlier, e));
        }
        self.follow().await;
        if self.live.is_none() {
            return result;
        }
        let since = self
            .moved
            .take()
            .unwrap_or_else(|| "the connection was lost and opened again".into());
        Err(Error::Interrupted {
            detail: match e {
                Error::Interrupted { detail } => format!("{detail}; {since}"),
                _ => format!(
                    "{since} while this call was being carried out ({e}). What it sent may or may not have landed: {look} before repeating it"
                ),
            },
        })
    }

    /// Refuses a call that carries a secret once the device has moved off an encrypted connection onto one that is
    /// not (decision D826); nothing of the call has been sent over the new one.
    fn keeps_the_secret(&mut self) -> Result<(), Error> {
        if self.source.encrypted(&self.id) {
            self.downgraded = None;
            return Ok(());
        }
        let moved = self
            .moved
            .take()
            .or_else(|| self.downgraded.clone())
            .unwrap_or_else(|| "moved to a connection that is not encrypted".into());
        Err(Error::Refused {
            detail: format!(
                "{} {moved}; this connection is not encrypted (over Wi-Fi from a Mac the runner's traffic is plain TCP), so nothing of this call, which carries a secret, was sent over it. Plug the cable back in to send secrets over an encrypted connection",
                self.id
            ),
        })
    }

    pub(super) async fn handle(
        &mut self,
        session: String,
        terminal: bool,
        share: bool,
        display: DisplayMode,
        call: Call,
    ) -> Result<Value, Error> {
        self.stuck = None;
        (self.once_spent, self.guarded_out) = (false, false);
        if matches!(call, Call::ProfileEnd) {
            if session == "daemon" {
                self.end_recording_for_release().await;
            }
            let mut reply = json!({});
            self.end_profile(&mut reply).await;
            return Ok(reply);
        }
        if let Ok(device) = self.device() {
            device.call_begins(call.only_looks());
        }
        if matches!(call, Call::Release | Call::Forget) {
            let mut left = self.settings_left().await;
            let holds = self.lease.as_ref().is_some_and(|l| l.session == session);
            if holds {
                if let Some(ended) = self.end_recording_for_release().await
                    && matches!(call, Call::Release)
                {
                    left["recording_ended"] = ended;
                }
                self.end_profile(&mut left).await;
                self.drop_lease();
            } else if self.lease.is_none() && self.kept_for(&session) {
                self.end_profile(&mut left).await;
            }
            if matches!(call, Call::Forget) {
                self.sessions.remove(&session);
                return Ok(json!({}));
            }
            return Ok(left);
        }
        if let Call::Teach(p) = &call
            && p.stop
        {
            return self.teach_stop(p).await;
        }
        if matches!(call, Call::Resume) {
            if let Some(device) = self.live.as_ref().map(|l| l.device.clone()) {
                device.resume().await?;
            }
            return Ok(json!({}));
        }
        if matches!(call, Call::Attach) {
            if self.lease.is_none() {
                self.lease = Some(Lease {
                    session: session.clone(),
                    last_call: Instant::now(),
                    terminal: true,
                    viewer: true,
                    person: false,
                });
            } else if let Some(l) = self.lease.as_mut().filter(|l| l.session == session) {
                l.last_call = Instant::now();
            }
            if self.lease.as_ref().is_some_and(|l| l.session == session) {
                self.ensure_live(display).await?;
            }
            self.publish();
            return Ok(json!({"connected": self.live.is_some()}));
        }
        match call {
            Call::Take => {
                self.lease = Some(Lease {
                    session,
                    last_call: Instant::now(),
                    terminal: false,
                    viewer: false,
                    person: true,
                });
                self.publish();
                self.ensure_live(DisplayMode::Main).await?;
                self.publish();
                return Ok(json!({"taken": true}));
            }
            Call::HandBack => {
                let held = self
                    .lease
                    .as_ref()
                    .is_some_and(|l| l.person && l.session == session);
                if held {
                    self.lease = None;
                }
                for (name, s) in &mut self.sessions {
                    if *name != session {
                        s.set_last(None);
                        s.handed_back = true;
                    }
                }
                self.publish();
                if held {
                    self.remember_what_the_person_typed().await?;
                }
                return Ok(json!({}));
            }
            Call::Person(input) => {
                if !self
                    .lease
                    .as_ref()
                    .is_some_and(|l| l.person && l.session == session)
                {
                    return Err(Error::Refused {
                        detail: "this page has not taken the phone over".into(),
                    });
                }
                self.ensure_live(DisplayMode::Main).await?;
                if self.teaching.is_some() {
                    self.teach_person(&input).await;
                }
                return self.person(input).await.map(|()| json!({}));
            }
            _ => {}
        }
        let taken_for_a_profile = self.lease.is_none()
            && self.live.is_none()
            && matches!(&call, Call::Profile(p) if matches!(p.action, crate::wire::ProfileAction::New));
        self.acquire(&session, terminal, share)?;
        self.busy = true;
        self.publish();
        let t = Instant::now();
        let live = self.ensure_live(display).await;
        self.lap("connect", t);
        if let Err(e) = live {
            self.busy = false;
            if self.lease.as_ref().is_some_and(|l| l.session == session) {
                self.lease = None;
            }
            self.publish();
            return Err(e);
        }
        let look = call.shows_what_landed();
        let mut s = self.sessions.remove(&session).unwrap_or_default();
        let seen = s.last.clone();
        let result = if let Call::Teach(p) = &call {
            self.teach_start(&mut s, &session, p).await
        } else if std::mem::take(&mut s.handed_back) && acts(&call) {
            self.after_hand_back(&mut s).await
        } else if call.ends_when_its_client_goes() {
            let what = match call {
                Call::Wait(_) => "wait",
                Call::Assert(_) => "assert",
                _ => "wait for the command",
            };
            tokio::select! {
                result = self.carry(&mut s, call, display) => result,
                () = crate::daemon::progress::gone() => Err(Error::Refused {
                    detail: format!("the client went away, so the {what} ended"),
                }),
            }
        } else {
            self.carry(&mut s, call, display).await
        };
        if crate::daemon::progress::client_gone() {
            s.last = seen;
        }
        if matches!(result, Err(Error::NeedsApproval { .. })) {
            s.asked_of = Some(self.agent());
        }
        let result = result.map(|mut done| {
            if let (Some(moved), Value::Object(fields)) = (self.moved.take(), &mut done) {
                if let Some(Value::String(summary)) = fields.get_mut("summary") {
                    summary.push_str(&format!(" · {moved}"));
                }
                fields.insert("moved".into(), Value::from(moved));
            }
            done
        });
        self.release_motion();
        for step in s.journal.fresh() {
            self.why.step(step);
        }
        if let Some(last) = &s.last {
            let fresh = !self
                .seen
                .as_ref()
                .is_some_and(|(seen, _)| seen.elements == last.elements);
            if fresh {
                self.seen = Some((Arc::new(last.clone()), self.screen_size()));
            }
        }
        // A session is idle from when its call ends: a 35 s `wait` had left the device to be taken at once (D693).
        self.busy = false;
        if taken_for_a_profile && result.is_err() {
            self.drop_lease();
        }
        if let Some(l) = self
            .lease
            .as_mut()
            .filter(|l| l.session == session || share)
        {
            l.last_call = Instant::now();
        }
        self.publish();
        self.sessions.insert(session, s);
        if result.as_ref().is_err_and(crate::daemon::dropped) {
            self.live = None;
            self.follow().await;
        }
        match result {
            Err(e) if self.guarded_out && crate::daemon::dropped(&e) => Err(Error::Interrupted {
                detail: format!(
                    "the connection to {} dropped after the guard let an input of this call through ({e}): it may or may not have landed, and nothing of the call is run again; {look} to see",
                    self.id
                ),
            }),
            other => other,
        }
    }

    /// Whether the device tells when its screen or lock changes (Android's agent does), so a screen once found
    /// awake stays so until it says otherwise.
    pub(super) fn power_is_pushed(&self) -> bool {
        self.live.as_ref().is_some_and(|l| {
            l.device
                .info()
                .capabilities
                .contains(Capabilities::POWER_EVENTS)
        })
    }

    pub(super) fn device(&self) -> Result<Arc<dyn Device>, Error> {
        self.live
            .as_ref()
            .map(|l| l.device.clone())
            .ok_or_else(|| Error::DeviceGone {
                id: self.id.clone(),
            })
    }

    /// The app `query` names. Every launch listed every installed app (`pm` and each app's label on Android) to find
    /// one it had found before, so the list is kept for the connection; a query the kept list does not hold by exact
    /// id or name is listed again, so an app installed since is found and never mistaken for a kept one.
    pub(super) async fn app_named(
        &mut self,
        device: &dyn Device,
        query: &str,
    ) -> Result<App, Error> {
        let known = self
            .apps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
            .and_then(|kept| find_app(kept, query).ok().cloned())
            .filter(|found| found.id.0 == query || found.name.eq_ignore_ascii_case(query));
        if let Some(found) = known {
            return Ok(found);
        }
        let listed = device.apps().await?;
        let found = self.find_app(&listed, query)?.clone();
        *self.apps.lock().unwrap_or_else(|e| e.into_inner()) = Some(listed);
        Ok(found)
    }

    pub(super) fn forget_apps(&self) {
        *self.apps.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(super) fn find_app<'a>(&self, installed: &'a [App], query: &str) -> Result<&'a App, Error> {
        find_app(installed, query).map_err(|e| match (&self.scope, e) {
            (Some(scope), Error::NoApp { query, .. }) => Error::Refused {
                detail: format!(
                    "no app named \"{query}\" is in the app scope ({}): phonedriver lists, launches and changes only those apps. Name one of them; the scope is the person's setting (PHONEDRIVER_APP_SCOPE)",
                    scope.list()
                ),
            },
            (_, e) => e,
        })
    }

    pub(super) fn live_tree(&self) -> bool {
        self.device()
            .is_ok_and(|d| d.info().capabilities.contains(Capabilities::LIVE_TREE))
    }

    pub(super) fn need(
        &self,
        cap: Capabilities,
        op: Op,
        reason: &'static str,
    ) -> Result<(), Error> {
        let device = self.device()?;
        if device.info().capabilities.contains(cap) {
            Ok(())
        } else {
            Err(Error::Unsupported { op, reason })
        }
    }

    /// The build of the app a launch names. A launch takes a name as readily as an id, and a device reads a build
    /// by id. Observed on the API 37 emulator: asked for `Settings`, `dumpsys package Settings` printed the version
    /// lines of three other packages, and `phonedriver testbed` was no package name at all, so its saved run kept
    /// no build and its replay checked none.
    pub(super) async fn build_of(&mut self, app: &str) -> Result<Option<String>, Error> {
        Ok(self.built(app).await?.1)
    }

    /// The app a launch names, and its build.
    pub(super) async fn built(&mut self, app: &str) -> Result<(App, Option<String>), Error> {
        let device = self.device()?;
        let found = self.app_named(&*device, app).await?;
        let build = device.app_build(&found.id).await?;
        Ok((found, build))
    }

    /// Steps about to be saved, each launch with the build of the app it launches, read once per app. A replay
    /// refuses another build: the steps were saved on that one's screens.
    pub(super) async fn with_builds(&mut self, mut journal: Value) -> Value {
        let mut builds: HashMap<String, Option<String>> = HashMap::new();
        let Some(steps) = journal["steps"].as_array_mut() else {
            return journal;
        };
        for step in steps {
            let action = &step["params"]["action"];
            let Some(app) = action["app"]
                .as_str()
                .filter(|_| action["kind"] == "launch")
            else {
                continue;
            };
            let app = app.to_string();
            if !builds.contains_key(&app) {
                let build = self.build_of(&app).await.ok().flatten();
                builds.insert(app.clone(), build);
            }
            if let Some(build) = &builds[&app] {
                step["build"] = json!(build);
            }
        }
        journal
    }

    /// `reply` with a `net` line for each request since `began` that explains the outcome, or for each one with
    /// `all` (decision D214).
    pub(super) async fn with_requests(
        &self,
        s: &Session,
        mut reply: Value,
        began: Instant,
        all: bool,
    ) -> Value {
        let Some(log) = self.device().ok().and_then(|d| d.requests()) else {
            return reply;
        };
        log.settled(began).await;
        let instead = self.paths_hidden(s).then_some(PATH_LEFT_OUT);
        let mut lines = requests::lines(&log.since(began), all, instead, Instant::now());
        if !lines.is_empty() {
            lines.extend(instead.map(|_| PATHS_NOTE.to_string()));
            reply["net"] = json!(lines);
        }
        reply
    }

    /// Whether a password, code or card-code field was on screen in this session: what a person types there is never
    /// read, so it cannot be masked in a request's path (decisions D651, D775).
    pub(super) fn paths_hidden(&self, s: &Session) -> bool {
        let seen = *self.secret_seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.is_some_and(|at| s.opened.is_none_or(|opened| at >= opened))
    }

    pub(super) fn shown_screen_off(&self) -> bool {
        let shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        shown.as_ref().is_some_and(|tree| tree.screen_off)
    }

    pub(super) async fn dispatch(&mut self, s: &mut Session, call: Call) -> Result<Value, Error> {
        s.opened.get_or_insert_with(Instant::now);
        if !self.env_checked && !matches!(call, Call::Env(_)) && self.device().is_ok() {
            self.env_checked = self.env_recover().await.is_ok();
        }
        let value = match call {
            Call::Snapshot(p) => {
                let mut seen = self.snapshot(s, p).await?;
                seen.empty = nothing_to_act_on(s);
                if seen.empty && self.device()?.screen_state().await.is_ok_and(|s| !s.on) {
                    seen.empty = false;
                    seen.text.push('\n');
                    seen.text.push_str(DARK_SCREEN);
                } else if self.shown_screen_off() {
                    seen.text.push('\n');
                    seen.text.push_str(LISTED_IN_THE_DARK);
                }
                to_value(seen)
            }
            Call::Screenshot(p) => to_value(self.screenshot(s, p).await?),
            Call::Act(p) => {
                let (began, all) = (Instant::now(), every_request(&p.expect));
                let asks_drawn = p.drawn;
                self.drawn_ms = None;
                let perf = self
                    .perf_begin(asks_perf(&p.expect), Some(&p.action))
                    .await?;
                let mut acted = self.act(s, p.clone()).await;
                if let Err(Error::OffScreen {
                    covered_by: Some(_),
                    scroll_hint,
                    ..
                }) = &acted
                    && matches!(p.action, Action::Tap { .. })
                {
                    let way = *scroll_hint;
                    if let Ok(done) = Box::pin(self.out_from_under(s, &p, way, false)).await {
                        acted = Ok(done);
                    }
                }
                if let Err(Error::NotFound { .. }) = &acted
                    && let Some(done) = Box::pin(self.back_up_the_page(s, &p)).await?
                {
                    acted = Ok(done);
                }
                let mut done = match acted {
                    Ok(done) => {
                        if let Some(c) = &done.crashed {
                            self.said(c, began);
                        }
                        done
                    }
                    Err(e) => {
                        if let Some(c) = self.owed.take() {
                            self.said(&c, began);
                            self.settles.push(json!({"fault": c}));
                        }
                        return Err(self.with_screen(s, e).await);
                    }
                };
                done.observation.empty = nothing_to_act_on(s);
                let mut reply = self.with_requests(s, to_value(done), began, all).await;
                if let Some(ms) = self.drawn_ms.filter(|_| asks_drawn) {
                    reply["drawn_ms"] = json!(ms);
                }
                self.perf_end(s, perf, reply).await
            }
            Call::Wait(p) => {
                let began = Instant::now();
                self.owed = None;
                let mut done = match self.wait(s, p).await {
                    Ok(done) => {
                        if let Some(c) = &done.crashed {
                            self.said(c, began);
                        }
                        done
                    }
                    Err(e) => {
                        if let Some(c) = self.owed.take() {
                            self.said(&c, began);
                            self.settles.push(json!({"fault": c}));
                        }
                        return Err(e);
                    }
                };
                done.observation.empty = nothing_to_act_on(s);
                to_value(done)
            }
            Call::Check(p) => {
                let (mut done, read) = match self.check(s, p).await {
                    Ok(done) => done,
                    Err(e) => return Err(self.with_screen(s, e).await),
                };
                done.observation.empty = nothing_to_act_on(s);
                let mut reply = to_value(done);
                reply["reading"] = read;
                reply
            }
            Call::Assert(p) => {
                let (done, extra) = self.assert_result(s, p).await?;
                let mut reply = to_value(done);
                if let (Some(reply), Some(extra)) = (reply.as_object_mut(), extra.as_object()) {
                    reply.extend(extra.clone());
                }
                reply
            }
            Call::Heal(p) => {
                let id = self.device()?.info().id.to_string();
                if id.starts_with("ios:") {
                    return Err(Error::Refused {
                        detail: "`replay --heal` is proven on an Android emulator and the iOS Simulator and not yet on an iPhone or iPad, so it does not run there; replay without --heal".into(),
                    });
                }
                let now = self.fresh(s).await?;
                match crate::daemon::heal::judge(s, &now, &p.target, &p.near) {
                    crate::daemon::heal::Verdict::Same => json!({"status": "same"}),
                    crate::daemon::heal::Verdict::Refused(detail) => {
                        return Err(Error::Refused { detail });
                    }
                    crate::daemon::heal::Verdict::Healed { index, why } => {
                        let (r, near) = (
                            now.elements[index].r#ref,
                            crate::daemon::heal::evidence(&now, index),
                        );
                        s.set_last(Some(now));
                        json!({"status": "healed", "ref": r, "target": journal::kept_ref(r, s), "near": near, "why": why})
                    }
                }
            }
            Call::Batch(p) => {
                let (began, all) = (Instant::now(), every_request(&p.expect));
                let perf = self.perf_begin(asks_perf(&p.expect), None).await?;
                let mut done = self.batch(s, p).await?;
                done.observation.empty = nothing_to_act_on(s);
                let reply = self.with_requests(s, to_value(done), began, all).await;
                self.perf_end(s, perf, reply).await
            }
            Call::Find(p) => {
                let now = self.fresh(s).await?;
                to_value(s.find(&now, &p.text, p.role))
            }
            Call::Where(p) => Box::pin(self.made_where(s, p)).await?,
            Call::Checkpoint(p) => self.checkpoint(s, p).await?,
            Call::Apps => {
                self.need(Capabilities::APPS, Op::Apps, "this device cannot list apps")?;
                to_value(self.device()?.apps().await?)
            }
            Call::Profile(p) => self.profile(p).await?,
            Call::App(p) => {
                let step = journal::call(
                    "app",
                    json!({"action": p.action, "app": p.app, "path": p.given.as_ref().or(p.path.as_ref()), "permissions": p.permissions}),
                );
                let done = self.app(s, p).await?;
                s.journal.push(step);
                done
            }
            Call::Clipboard(p) => {
                self.need(
                    Capabilities::CLIPBOARD,
                    Op::Clipboard,
                    "this device has no clipboard access",
                )?;
                let device = self.device()?;
                match p.set {
                    Some(text) => {
                        device.clipboard(ClipboardOp::Set(text)).await?;
                        json!({})
                    }
                    None => json!({"text": device.clipboard(ClipboardOp::Get).await?}),
                }
            }
            Call::Shell(p) => {
                let (command, secret) = (p.command.clone(), p.secret);
                let done = self.shell(s, p).await?;
                let step = if secret {
                    journal::manual("a shell command was run here with `--secret`; run it again")
                } else {
                    let mut step = journal::call("shell", json!({"command": command}));
                    if done.exit != 0 {
                        step["expect_exit"] = json!(done.exit);
                    }
                    step
                };
                s.journal.push(step);
                to_value(done)
            }
            Call::Setting(p) => {
                let mut params = json!({});
                for (name, value) in [
                    ("key", json!(p.key)),
                    ("value", json!(p.value)),
                    ("values", json!(p.values)),
                ] {
                    if !value.is_null() {
                        params[name] = value;
                    }
                }
                if p.force {
                    params["force"] = json!(true);
                }
                if let Some(keys) = &p.restore {
                    params["restore"] = json!(keys);
                }
                let writes = p.value.is_some() || p.values.is_some();
                let done = self.setting(s, p).await?;
                let restored = done["restored"]
                    .as_array()
                    .is_some_and(|all| all.iter().any(|l| l["state"] == "restored"));
                if writes || restored {
                    s.journal.push(journal::call("setting", params));
                }
                done
            }
            Call::Journal(p) => match p.drop {
                Some(n) => {
                    s.journal.drop_first(n);
                    json!({})
                }
                None if p.keep => self.with_builds(s.journal.peek()).await,
                None => self.with_builds(s.journal.take()).await,
            },
            Call::Jumps(p) => {
                let device = self.device()?;
                let app = self.app_named(&*device, &p.app).await?;
                let line = match device.shortcuts(&app.id).await {
                    Ok(all) => all.and_then(jumps::line),
                    Err(e) => {
                        eprintln!("the shortcuts of {} were not read: {e}", app.id.0);
                        None
                    }
                };
                json!({"line": line})
            }
            Call::Build(p) => {
                let (app, build) = self.built(&p.app).await?;
                json!({"build": build, "app": app.id, "name": app.name})
            }
            Call::Logs(p) => self.logs(s, p).await?,
            Call::Network(p) => self.network_call(s, p).await?,
            Call::Camera(p) => self.camera(s, p).await?,
            Call::Location(p) => self.location(s, p).await?,
            Call::Perf => self.perf_summary(s).await?,
            Call::Memory(p) => {
                let (app, _) = self.built(&p.app).await?;
                json!({"kb": self.device()?.memory_kb(&app.id).await?, "app": app.id})
            }
            Call::Storage(p) => self.storage(s, p).await?,
            Call::Drain(p) => self.drain(s, p).await?,
            Call::Routes(p) => self.routes(s, p).await?,
            Call::Notifications(p) => self.notifications(p).await?,
            Call::Files(p) => {
                let done = self.files(s, p).await?;
                if let Some(name) = done["pushed"].as_str() {
                    s.journal.push(journal::call(
                        "files",
                        json!({"push": name, "to": done["to"]}),
                    ));
                }
                done
            }
            Call::Page(p) => self.page(p).await?,
            Call::Record(p) => self.record(p).await?,
            Call::Demo(p) => Box::pin(self.demo(p)).await?,
            Call::Env(p) => Box::pin(self.env(p)).await?,
            Call::Mark(p) => {
                crate::storeshots::shot_name(&p.name)
                    .map_err(|detail| Error::Refused { detail })?;
                s.journal
                    .push(journal::call("shot", json!({"name": p.name})));
                json!({"name": p.name})
            }
            Call::Health => self.health().await?,
            Call::Release
            | Call::Forget
            | Call::ProfileEnd
            | Call::Attach
            | Call::Take
            | Call::Resume
            | Call::HandBack
            | Call::Person(_)
            | Call::Teach(_) => json!({}),
        };
        Ok(value)
    }
}
