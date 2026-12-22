//! `assert`: a condition the screen must meet, read fresh, touching nothing (decision D380). A condition that can
//! come true by itself (a text, a value, a landmark, a request) is waited for; one that says nothing is there or
//! nothing went wrong is read once, after the screen settled (decision D381). A wait for the screen is answered by
//! the screen's own change, a frame or a window event, as soon as it arrives (decision D1326), and falls back on its
//! timer where the device pushes nothing.

use super::*;
use crate::compare::{self, Picture};
use crate::wire::{AssertParams, Assertion};
use phonedriver_core::perf;
use phonedriver_core::render::{plural, quote};
use phonedriver_core::requests;
use phonedriver_core::storage;
use phonedriver_core::text::fold;

const LANDMARKS_SHOWN: usize = 6;
const LINES_SHOWN: usize = 3;
const CHANGES_SHOWN: usize = 6;
const LOOK_AGAIN: Duration = Duration::from_millis(250);
const LOOK_FOR: Duration = Duration::from_secs(5);
const BAR_LEARNED: Duration = Duration::from_millis(600);
const POLL: Duration = Duration::from_millis(200);
/// What one read of the tree costs the wait that follows it. A stream that draws every 16 ms would otherwise have the
/// next read start the moment the last one returned, and a read is a round trip the device cannot overlap; a read
/// slower than this one answers the next change at once.
const READ_COST: Duration = Duration::from_millis(50);
/// How long an assert waits for its answer when the step gives no `timeout_ms`.
pub(crate) const WAIT: Duration = Duration::from_secs(5);
const DARK_BELOW: f32 = 110.0;

/// What an assertion came to: the reply's summary and what the client keeps (a baseline's picture and what it was
/// taken on, after `--update`).
pub struct Asserted {
    pub summary: String,
    pub extra: Value,
}

enum Held {
    Yes(String),
    No {
        detail: String,
        expected: String,
        actual: String,
    },
}

fn no(detail: String, expected: String, actual: String) -> Held {
    Held::No {
        detail,
        expected,
        actual,
    }
}

fn kind(that: &Assertion) -> &'static str {
    match that {
        Assertion::Text { .. } => "text",
        Assertion::NoText { .. } => "no-text",
        Assertion::Screen { .. } => "screen",
        Assertion::Value { .. } => "value",
        Assertion::Audit => "audit",
        Assertion::NetClean => "net-clean",
        Assertion::NetSeen { .. } => "net-seen",
        Assertion::Pixels { .. } => "pixels",
        Assertion::Perf { .. } => "perf",
        Assertion::Storage { .. } => "storage",
    }
}

pub(super) fn waits(that: &Assertion) -> bool {
    matches!(
        that,
        Assertion::Text { .. }
            | Assertion::Screen { .. }
            | Assertion::Value { .. }
            | Assertion::NetSeen { .. }
    )
}

/// Whether a wait for this assertion is answered by reading the screen, so that the screen changing may answer it
/// before the wait's own timer does. A request arrives with no frame and no window event.
fn reads_the_screen(that: &Assertion) -> bool {
    matches!(
        that,
        Assertion::Text { .. } | Assertion::Screen { .. } | Assertion::Value { .. }
    )
}

fn unchecked(why: String) -> Error {
    Error::Refused {
        detail: format!("{why}; nothing was checked"),
    }
}

fn entries(n: u64) -> String {
    match n {
        1 => "1 entry".into(),
        n => format!("{n} entries"),
    }
}

/// The first few of `lines`, and how many more there are.
fn some_of(lines: &[String]) -> String {
    let rest = lines.len().saturating_sub(CHANGES_SHOWN);
    let mut listed = lines[..lines.len() - rest].join("; ");
    if rest > 0 {
        listed.push_str(&format!("; +{rest} more"));
    }
    listed
}

fn shows(now: &Rendered) -> String {
    let mut seen: Vec<String> = Vec::new();
    for label in now.elements.iter().filter_map(|e| e.label.as_deref()) {
        let label = label.trim();
        if !label.is_empty() && !seen.iter().any(|s| s == label) {
            seen.push(label.to_string());
        }
    }
    let more = seen.len().saturating_sub(LANDMARKS_SHOWN);
    let mut text = seen
        .iter()
        .take(LANDMARKS_SHOWN)
        .map(|l| quote(l))
        .collect::<Vec<_>>()
        .join(", ");
    if more > 0 {
        text.push_str(&format!(" and {more} more"));
    }
    if text.is_empty() {
        "no text".into()
    } else {
        text
    }
}

fn cropped(p: &Picture, [x, y, w, h]: [usize; 4]) -> Picture {
    let (x1, y1) = ((x + w).min(p.width), (y + h).min(p.height));
    let (x, y) = (x.min(x1), y.min(y1));
    let mut luma = Vec::with_capacity((x1 - x) * (y1 - y));
    for row in y..y1 {
        luma.extend_from_slice(&p.luma[row * p.width + x..row * p.width + x1]);
    }
    Picture {
        width: x1 - x,
        height: y1 - y,
        luma,
    }
}

fn theme(p: &Picture, bar: usize) -> &'static str {
    let body = cropped(p, [0, bar, p.width, p.height.saturating_sub(bar)]);
    let sum: u64 = body.luma.iter().map(|&l| u64::from(l)).sum();
    if (sum as f32 / body.luma.len().max(1) as f32) < DARK_BELOW {
        "dark"
    } else {
        "light"
    }
}

fn major(os: &str) -> &str {
    os.split('.').next().unwrap_or_default()
}

fn waited_text(ms: u64) -> String {
    if ms < 100 {
        String::new()
    } else {
        format!(" (waited {:.1} s)", ms as f64 / 1000.0)
    }
}

impl Actor {
    pub(super) async fn assert_result(
        &mut self,
        s: &mut Session,
        p: AssertParams,
    ) -> Result<(ActionResult, Value), Error> {
        let done = self.assert(s, p).await?;
        let result = self.waited(s, done.summary).await?;
        Ok((result, done.extra))
    }

    pub(super) async fn assert(
        &mut self,
        s: &mut Session,
        p: AssertParams,
    ) -> Result<Asserted, Error> {
        let step = (!p.unsaved).then(|| journal::assertion(&p, s));
        match &p.that {
            Assertion::Perf { limits } if limits.is_empty() => {
                return Err(unchecked(format!(
                    "assert perf takes at least one limit: {}",
                    crate::assertion::LIMITS
                )));
            }
            Assertion::Storage {
                clean: false,
                max_added: None,
                no_secrets: false,
            } => {
                return Err(unchecked(format!(
                    "assert storage takes {}",
                    crate::assertion::CHECKS
                )));
            }
            Assertion::Pixels {
                update: true,
                baseline,
                ..
            } => {
                let (png, bar) = self.settled_shot(s).await?;
                let picture = compare::decode(&png).map_err(|e| Error::Transport {
                    detail: format!("the screenshot cannot be read: {e}"),
                })?;
                let os = self.device()?.info().os.clone();
                let extra = json!({
                    "data_b64": base64::engine::general_purpose::STANDARD.encode(&png),
                    "baseline_meta": {
                        "size": format!("{}x{}", picture.width, picture.height),
                        "theme": theme(&picture, bar),
                        "os": os,
                    },
                });
                return Ok(Asserted {
                    summary: format!("kept the screen as {baseline}"),
                    extra,
                });
            }
            _ => {}
        }
        let timeout = if waits(&p.that) {
            p.timeout_ms.map_or(WAIT, Duration::from_millis)
        } else {
            Duration::ZERO
        };
        let began = Instant::now();
        let deadline = began + timeout;
        let held = loop {
            let read_at = Instant::now();
            match self.holds(s, &p).await? {
                Held::Yes(summary) => break Held::Yes(summary),
                no @ Held::No { .. } => {
                    if Instant::now() >= deadline {
                        break no;
                    }
                    if crate::daemon::progress::client_gone() {
                        return Err(Error::Refused {
                            detail: "the client went away, so the assert ended".into(),
                        });
                    }
                    let poll = (Instant::now() + POLL).min(deadline);
                    match reads_the_screen(&p.that) {
                        true => self.until_changed(read_at + READ_COST, poll).await,
                        false => tokio::time::sleep_until(poll).await,
                    }
                }
            }
        };
        match held {
            Held::Yes(summary) => {
                if let Some(mut step) = step {
                    step["summary"] = json!(summary);
                    s.journal.push(step);
                }
                Ok(Asserted {
                    summary,
                    extra: Value::Null,
                })
            }
            Held::No {
                detail,
                expected,
                actual,
            } => {
                let waited_ms = if waits(&p.that) {
                    began.elapsed().as_millis() as u64
                } else {
                    0
                };
                Err(Error::AssertFailed {
                    detail: format!("{detail}{}", waited_text(waited_ms)),
                    kind: kind(&p.that).into(),
                    expected,
                    actual,
                    waited_ms,
                })
            }
        }
    }

    /// Waits out the poll interval, or less when the screen's own change answers first, and never past `wake_by`.
    /// The next read starts no sooner than `not_before`: a change that woke the wait while the read before it was in
    /// flight is kept, and the wait sleeps out the rest of that instead of asking for another.
    async fn until_changed(&mut self, not_before: Instant, wake_by: Instant) {
        let mut changed = false;
        loop {
            let until = if changed {
                not_before.min(wake_by)
            } else {
                wake_by
            };
            if Instant::now() >= until {
                return;
            }
            let heard = tokio::select! {
                _ = tokio::time::sleep_until(until) => None,
                sig = next_signal(&mut self.live) => Some(sig),
            };
            let Some(sig) = heard else { return };
            changed |= self.changed(sig);
        }
    }

    /// Takes what the device pushed into what the actor knows of it, and says whether the screen may have changed: a
    /// window, a display, an event the channel dropped, a frame that moved more than a caret, or the connection going,
    /// whose read then finds it gone (decision D821).
    fn changed(&mut self, sig: Signal) -> bool {
        let gone = matches!(sig, Signal::Gone);
        match self.absorb(sig, self.now()) {
            Some(Input::WindowChanged) => true,
            Some(Input::Frame {
                changed_area_pt2, ..
            }) => changed_area_pt2 > Config::action().first_change_area,
            None => gone,
        }
    }

    async fn settle_now(&mut self) {
        let (cfg, started) = self.observe(Config::snapshot(), None);
        self.settle(cfg, started).await;
    }

    async fn holds(&mut self, s: &mut Session, p: &AssertParams) -> Result<Held, Error> {
        if !waits(&p.that) && !matches!(p.that, Assertion::Pixels { .. }) {
            self.settle_now().await;
        }
        Ok(match &p.that {
            Assertion::Text { text } => {
                let now = self.fresh(s).await?;
                if s.find(&now, text, None).is_empty() {
                    no(
                        format!(
                            "{} is not on the screen; it shows {}",
                            quote(text),
                            shows(&now)
                        ),
                        format!("{} on the screen", quote(text)),
                        shows(&now),
                    )
                } else {
                    s.set_last(Some(now));
                    Held::Yes(format!("asserted {} is on the screen", quote(text)))
                }
            }
            Assertion::NoText { text } => {
                let now = self.fresh(s).await?;
                let found = s.find(&now, text, None);
                if found.is_empty() {
                    s.set_last(Some(now));
                    Held::Yes(format!("asserted {} is not on the screen", quote(text)))
                } else {
                    let lines = found
                        .iter()
                        .take(LINES_SHOWN)
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join("; ");
                    no(
                        format!("{} is on the screen: {lines}", quote(text)),
                        format!("{} not on the screen", quote(text)),
                        lines,
                    )
                }
            }
            Assertion::Screen { text } => {
                let now = self.fresh(s).await?;
                match landmark(&now, text) {
                    None => {
                        s.set_last(Some(now));
                        Held::Yes(format!("asserted the screen is {}", quote(text)))
                    }
                    Some((why, actual)) => no(
                        format!("the screen is not {}: {why}", quote(text)),
                        format!("the screen is {}", quote(text)),
                        actual,
                    ),
                }
            }
            Assertion::Value { target, equals } => {
                let now = self.fresh(s).await?;
                let found = match s.resolve_read(target, &now) {
                    Ok(found) => found,
                    Err(Error::NotFound { .. }) => {
                        let name = match target {
                            Target::Text { text, .. } => quote(text),
                            _ => "the target".into(),
                        };
                        return Ok(no(
                            format!("{name} is not on the screen; it shows {}", shows(&now)),
                            format!("{name} = {}", quote(equals)),
                            format!("{name} not on the screen"),
                        ));
                    }
                    Err(other) => return Err(other),
                };
                let i = found
                    .element
                    .as_ref()
                    .and_then(|e| now.index_of(e.r#ref))
                    .ok_or_else(|| Error::Refused {
                        detail: "an assert value reads an element, so its target is a text or a ref, not a point; nothing was read".into(),
                    })?;
                let asked = match target {
                    Target::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                };
                let reading =
                    crate::daemon::check::read(&now, i, asked).map_err(|why| Error::Refused {
                        detail: format!("{why}; nothing was read"),
                    })?;
                if reading.equals(equals) {
                    s.set_last(Some(now));
                    Held::Yes(format!("asserted {}", reading.line()))
                } else {
                    let actual = reading
                        .value
                        .as_deref()
                        .map_or_else(|| "no value".into(), quote);
                    no(
                        format!("{} shows {actual}, not {}", reading.name, quote(equals)),
                        quote(equals),
                        actual,
                    )
                }
            }
            Assertion::Audit => {
                let now = self.fresh(s).await?;
                let found = phonedriver_core::audit::audit(&now);
                if found.is_empty() {
                    s.set_last(Some(now));
                    Held::Yes("asserted no unnamed controls or small tap targets".into())
                } else {
                    let lines: Vec<&str> =
                        found.iter().take(LINES_SHOWN).map(|f| f.line()).collect();
                    let rest = found.len().saturating_sub(LINES_SHOWN);
                    let listed = format!(
                        "{}{}",
                        lines.join("; "),
                        if rest > 0 {
                            format!("; +{rest} more")
                        } else {
                            String::new()
                        }
                    );
                    no(
                        format!(
                            "the audit found {}: {listed}",
                            plural(found.len() as u64, "finding")
                        ),
                        "no findings".into(),
                        plural(found.len() as u64, "finding"),
                    )
                }
            }
            Assertion::NetClean | Assertion::NetSeen { .. } => self.net_holds(s, &p.that).await?,
            Assertion::Pixels { .. } => self.pixels_hold(s, p).await?,
            Assertion::Perf { limits } => self.perf_holds(limits).await?,
            Assertion::Storage {
                clean,
                max_added,
                no_secrets,
            } => {
                self.storage_holds(s, *clean, *max_added, *no_secrets)
                    .await?
            }
        })
    }

    /// The frames drawn since the count was last started, and the memory now. The count is left running.
    async fn perf_holds(&mut self, limits: &perf::Limits) -> Result<Held, Error> {
        let device = self.device()?;
        let Some(app) = device.foreground().await? else {
            return Err(unchecked("no app is in front to measure".into()));
        };
        let reading = device.perf(&app, false).await?;
        let judged = limits
            .judge(&reading)
            .map_err(|why| unchecked(format!("{}: {why}", app.0)))?;
        if !judged.over.is_empty() {
            return Ok(no(
                format!(
                    "perf of {} is over its limits: {}",
                    app.0,
                    judged.over.join(", ")
                ),
                limits.words().join(", "),
                judged.observed.join(", "),
            ));
        }
        let frames = match reading.frames {
            _ if !limits.reads_frames() => String::new(),
            0 => " (no frames drawn since the count began)".into(),
            n => format!(" ({n} frames)"),
        };
        Ok(Held::Yes(format!(
            "asserted perf of {}: {}{frames}",
            app.0,
            judged.within.join(", ")
        )))
    }

    async fn storage_holds(
        &mut self,
        s: &Session,
        clean: bool,
        max_added: Option<u64>,
        no_secrets: bool,
    ) -> Result<Held, Error> {
        let Some((app, before)) = s.storage.as_ref() else {
            let app = self.device()?.foreground().await?;
            let app = app.map_or_else(|| "<app>".into(), |a| a.0);
            return Err(unchecked(format!(
                "assert storage compares with a baseline and this session has none: run `phonedriver storage {app} --begin` before the actions"
            )));
        };
        let now = self.device()?.storage(&AppId(app.clone())).await?;
        let mut held = Vec::new();
        let mut broken = Vec::new();
        if clean {
            let changes: Vec<String> = storage::diff(before, &now)
                .iter()
                .map(|line| self.secrets.masked(line))
                .collect();
            if changes.is_empty() {
                held.push(format!("the storage of {app} is as it was at the baseline"));
            } else {
                broken.push((
                    format!(
                        "the storage of {app} changed since the baseline: {}",
                        some_of(&changes)
                    ),
                    "no change".to_string(),
                    some_of(&changes),
                ));
            }
        }
        if let Some(most) = max_added {
            let added = storage::added(before, &now);
            let count: u64 = added.iter().map(|(_, n)| n).sum();
            if count <= most {
                held.push(format!(
                    "{app} added {} since the baseline, at most {most}",
                    entries(count)
                ));
            } else {
                let names: Vec<String> = added
                    .iter()
                    .map(|(name, _)| self.secrets.masked(name))
                    .collect();
                broken.push((
                    format!(
                        "{app} added {} since the baseline where at most {most} are allowed: {}",
                        entries(count),
                        some_of(&names)
                    ),
                    format!("at most {most} added"),
                    some_of(&names),
                ));
            }
        }
        if no_secrets {
            let typed = |value: &str| self.secrets.masked(value) != value;
            let found: Vec<String> = storage::secrets(before, &now, &typed)
                .iter()
                .map(|line| self.secrets.masked(line))
                .collect();
            if found.is_empty() {
                held.push(format!(
                    "{app} wrote nothing that looks like a secret since the baseline"
                ));
            } else {
                broken.push((
                    format!(
                        "{app} wrote what looks like a secret since the baseline: {}",
                        some_of(&found)
                    ),
                    "no secret written".to_string(),
                    some_of(&found),
                ));
            }
        }
        let unread = if now.unread_databases.is_empty() {
            String::new()
        } else {
            format!(
                " (no sqlite3 on this device, so tables are not read: {})",
                now.unread_databases
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        if broken.is_empty() {
            return Ok(Held::Yes(format!("asserted {}{unread}", held.join("; "))));
        }
        let join = |part: fn(&(String, String, String)) -> &String| {
            broken
                .iter()
                .map(|b| part(b).as_str())
                .collect::<Vec<_>>()
                .join("; ")
        };
        Ok(no(
            format!("{}{unread}", join(|b| &b.0)),
            join(|b| &b.1),
            join(|b| &b.2),
        ))
    }

    async fn net_holds(&mut self, s: &mut Session, that: &Assertion) -> Result<Held, Error> {
        let Some(log) = self.device()?.requests() else {
            return Err(Error::Unsupported {
                op: Op::Page,
                reason: "this device's requests cannot be seen; those of a page in Chrome or in a debug build's web view on Android can, and those of an app launched with `launch <app> --net` on an iOS Simulator or an iPhone on the cable",
            });
        };
        let since = s.acted_at.map_or(self.base, |at| self.base + at);
        let instead = self.paths_hidden(s).then_some(HIDDEN);
        let seen = log.since(since);
        let now = Instant::now();
        let shown: Vec<&requests::Request> = seen
            .iter()
            .filter(|r| requests::shown(&r.url, &r.page).is_some())
            .collect();
        if shown.is_empty() {
            self.heard().await?;
            if *that == Assertion::NetClean {
                self.a_page_to_hear(s).await?;
            }
        }
        Ok(match that {
            Assertion::NetClean => {
                let bad: Vec<String> = shown
                    .iter()
                    .filter(|r| r.failed())
                    .filter_map(|r| r.line_as(instead, now))
                    .collect();
                if bad.is_empty() {
                    Held::Yes(format!(
                        "asserted no request failed ({} seen since the last action)",
                        shown.len()
                    ))
                } else {
                    let rest = bad.len().saturating_sub(LINES_SHOWN);
                    let listed = format!(
                        "{}{}",
                        bad[..bad.len() - rest].join("; "),
                        if rest > 0 {
                            format!("; +{rest} more")
                        } else {
                            String::new()
                        }
                    );
                    no(
                        format!(
                            "{} failed since the last action: {listed}",
                            plural(bad.len() as u64, "request")
                        ),
                        "no failed request".into(),
                        listed,
                    )
                }
            }
            Assertion::NetSeen { text } => {
                let hit = shown
                    .iter()
                    .filter(|r| {
                        requests::shown(&r.url, &r.page).is_some_and(|p| p.contains(text.as_str()))
                    })
                    .find_map(|r| r.line_as(instead, now));
                match hit {
                    Some(line) => Held::Yes(format!("asserted a request was seen: {line}")),
                    None => no(
                        format!(
                            "no request with {} was seen since the last action; {} other seen",
                            quote(text),
                            shown.len()
                        ),
                        format!("a request with {}", quote(text)),
                        format!("{} other", shown.len()),
                    ),
                }
            }
            _ => unreachable!("only the net assertions come here"),
        })
    }

    /// Where only a web page's requests are seen, a screen with no web page would pass `net clean` with nothing to
    /// hear from (decision D987).
    async fn a_page_to_hear(&mut self, s: &mut Session) -> Result<(), Error> {
        if !self.device()?.requests_from_pages_only() {
            return Ok(());
        }
        let now = self.fresh(s).await?;
        if now.elements.iter().any(|e| e.role == Role::WebView) {
            return Ok(());
        }
        Err(Error::Refused {
            detail: "no request was heard, and no web page is on the screen: this device sees the requests of a page in Chrome or in a debug build's web view only, so this says nothing about a native screen. Nothing was checked".into(),
        })
    }

    /// Whether silence says anything: where requests are heard only from an app started to be watched, an app in
    /// front that was not would pass `net clean` with nothing heard.
    async fn heard(&self) -> Result<(), Error> {
        let device = self.device()?;
        if !device.watches_launches() {
            return Ok(());
        }
        let app = device.foreground().await?;
        if let Some(app) = &app
            && device.watching(app).await?
        {
            return Ok(());
        }
        let app = app.map_or_else(|| "<app>".into(), |a| a.0);
        Err(Error::Refused {
            detail: format!(
                "no request was heard, and {app}, in front, was not started to be watched, so this says nothing about its requests: `launch {app} --net` starts it watched. Nothing was checked"
            ),
        })
    }

    async fn shot(&mut self, s: &mut Session) -> Result<(Vec<u8>, usize), Error> {
        let params: ScreenshotParams =
            serde_json::from_value(json!({"inline": true})).expect("screenshot params");
        let shot = self.screenshot(s, params).await?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(shot.data_b64.unwrap_or_default())
            .map_err(|e| Error::Transport {
                detail: format!("the screenshot was not a picture: {e}"),
            })?;
        let bar = match shot.status_bar {
            Some(bar) => bar as usize,
            None => self.bar_now(shot.height).await,
        };
        Ok((bytes, bar))
    }

    /// Where the status bar ends in a picture `height` pixels high, from the screen as it is now: a replay's
    /// assertions have shown the agent nothing, and a Simulator read without XCTest tells its bar apart from its tree,
    /// learned beside the first read of a session (decision D283).
    async fn bar_now(&self, height: u32) -> usize {
        let Ok(device) = self.device() else { return 0 };
        let mut bar = device.tree().await.ok().and_then(|t| t.status_bar);
        let asked = Instant::now();
        while bar.is_none() {
            bar = device
                .system_bars()
                .iter()
                .find(|r| r.y == 0.0)
                .map(|r| r.h);
            if asked.elapsed() >= BAR_LEARNED {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let screen = self.live.as_ref().map(|l| l.screen().h);
        match bar.zip(screen) {
            Some((bar, h)) if h > 0.0 => (bar * height as f32 / h).ceil() as usize,
            _ => 0,
        }
    }

    /// Where a strip the system draws along the bottom begins in a picture `height` pixels high, or `height` where
    /// the device names none. A Simulator's home indicator differed from its baseline after a tap on 4 of 6 restarts.
    pub(super) fn above_the_system_strip(&self, height: usize) -> usize {
        let (Ok(device), Some(live)) = (self.device(), self.live.as_ref()) else {
            return height;
        };
        let screen = live.screen().h;
        device
            .system_bars()
            .iter()
            .filter(|r| r.y > 0.0 && r.y + r.h >= screen - 0.5)
            .map(|r| (r.y * height as f32 / screen).floor() as usize)
            .min()
            .unwrap_or(height)
    }

    async fn settled_shot(&mut self, s: &mut Session) -> Result<(Vec<u8>, usize), Error> {
        self.settle_now().await;
        let (mut now, bar) = self.shot(s).await?;
        let began = Instant::now();
        loop {
            tokio::time::sleep(LOOK_AGAIN).await;
            let next = self.shot(s).await?.0;
            let still = compare::still(&now, &next, bar as f32).unwrap_or(false);
            now = next;
            if still || began.elapsed() >= LOOK_FOR {
                return Ok((now, bar));
            }
        }
    }

    async fn pixels_hold(&mut self, s: &mut Session, p: &AssertParams) -> Result<Held, Error> {
        let Assertion::Pixels {
            baseline,
            region,
            tolerance,
            ..
        } = &p.that
        else {
            unreachable!("only the pixels assertion comes here")
        };
        let Some(kept) = p.baseline_png.as_deref() else {
            return Err(Error::Refused {
                detail: format!(
                    "there is no baseline at {baseline}; `phonedriver assert pixels {baseline} --update` keeps this screen there. Nothing was checked"
                ),
            });
        };
        let kept = base64::engine::general_purpose::STANDARD
            .decode(kept)
            .map_err(|e| Error::Refused {
                detail: format!("the baseline {baseline} is not a picture: {e}"),
            })?;
        let before = compare::decode(&kept).map_err(|e| Error::Refused {
            detail: format!("the baseline {baseline} cannot be read: {e}"),
        })?;
        self.settle_now().await;
        let (first, bar) = self.shot(s).await?;
        tokio::time::sleep(LOOK_AGAIN).await;
        let second = self.shot(s).await?.0;
        tokio::time::sleep(LOOK_AGAIN).await;
        let third = self.shot(s).await?.0;
        let read = |png: &[u8]| {
            compare::decode(png).map_err(|e| Error::Transport {
                detail: format!("the screenshot cannot be read: {e}"),
            })
        };
        let (a, b, now) = (read(&first)?, read(&second)?, read(&third)?);
        let os = self.device()?.info().os.clone();
        let meta = p.baseline_meta.clone().unwrap_or(Value::Null);
        let here_theme = theme(&now, bar);
        let differs = (before.width, before.height) != (now.width, now.height)
            || meta["theme"].as_str().is_some_and(|t| t != here_theme)
            || meta["os"].as_str().is_some_and(|o| major(o) != major(&os));
        if differs {
            let size = format!("{}x{}", before.width, before.height);
            let was = [
                meta["size"].as_str().unwrap_or(&size),
                meta["theme"].as_str().unwrap_or_default(),
            ]
            .join(" ");
            let was = format!(
                "{}{}",
                was.trim(),
                meta["os"]
                    .as_str()
                    .map(|o| format!(" on {o}"))
                    .unwrap_or_default()
            );
            let here = format!("{}x{} {here_theme} on {os}", now.width, now.height);
            return Ok(no(
                format!(
                    "{baseline} was taken on another screen: baseline was {was}, this device is {here}; keep one for this device with --update"
                ),
                was,
                here,
            ));
        }
        let (x, y, w, h) = match region {
            Some([x, y, w, h]) => (*x as usize, *y as usize, *w as usize, *h as usize),
            None if bar == 0 => {
                return Err(Error::Refused {
                    detail: format!(
                        "this device does not say where its status bar ends, and the clock in it changes by itself, so the whole screen cannot be compared: give the part to hold with --region x,y,w,h below the bar (the picture is {}x{})",
                        now.width, now.height
                    ),
                });
            }
            None => {
                let end = self.above_the_system_strip(before.height);
                (0, bar, before.width, end.saturating_sub(bar))
            }
        };
        let area = [x, y, w, h];
        let moving: Vec<_> = compare::regions(&cropped(&a, area), &cropped(&b, area))
            .0
            .into_iter()
            .chain(compare::regions(&cropped(&b, area), &cropped(&now, area)).0)
            .collect();
        let (found, _) = compare::regions(&cropped(&before, area), &cropped(&now, area));
        let found: Vec<_> = found
            .into_iter()
            .filter(|r| !moving.iter().any(|m| m.clip(*r).is_some()))
            .collect();
        let region_area = (w.min(before.width) * h.min(before.height)).max(1) as f32;
        let percent = found.iter().fold(0.0, |sum, r| sum + r.w * r.h) / region_area * 100.0;
        let allowed = tolerance.unwrap_or(0.0);
        if found.is_empty() || percent <= allowed {
            return Ok(Held::Yes(format!(
                "asserted the screen matches {baseline} ({percent:.1}% differs, up to {allowed}% allowed)"
            )));
        }
        let places: Vec<String> = found
            .iter()
            .take(LINES_SHOWN)
            .map(|r| {
                format!(
                    "{},{} ({}x{})",
                    r.x as usize + x,
                    r.y as usize + y,
                    r.w as usize,
                    r.h as usize
                )
            })
            .collect();
        Ok(no(
            format!(
                "the screen differs from {baseline} in {}, {percent:.1}% of {} where {allowed}% is allowed: {}",
                plural(found.len() as u64, "region"),
                if region.is_some() {
                    "the region"
                } else {
                    "the screen"
                },
                places.join("; ")
            ),
            format!("{baseline}, up to {allowed}% differing"),
            format!("{percent:.1}% differing"),
        ))
    }
}

/// The screen is the one named: a label that is the whole text (or either of `A|B`). What it finds instead is said.
fn landmark(now: &Rendered, text: &str) -> Option<(String, String)> {
    let wanted: Vec<String> = text.split('|').map(|t| fold(t.trim())).collect();
    let label = |e: &Element| fold(e.label.as_deref().unwrap_or_default().trim());
    if now.elements.iter().any(|e| wanted.contains(&label(e))) {
        return None;
    }
    let inside = now
        .elements
        .iter()
        .find(|e| wanted.iter().any(|w| !w.is_empty() && label(e).contains(w)));
    Some(match inside {
        Some(e) => {
            let held = quote(e.label.as_deref().unwrap_or_default());
            (
                format!("the screen holds it only inside {held}"),
                format!("only inside {held}"),
            )
        }
        None => (
            format!(
                "no label on the screen is that text; it shows {}",
                shows(now)
            ),
            shows(now),
        ),
    })
}
