use super::*;

/// Asks the daemon whether the control a saved step names is still there as it was. A step that names none, or has
/// no evidence saved with it, is left as it is. A control that was renamed in its place comes back as the step with
/// the new control as its target, and what to keep in the file.
pub(super) async fn heal_step(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    step: &Value,
) -> Result<Option<(Value, Value)>, Failure> {
    let action = &step["params"]["action"];
    let field = match action["kind"].as_str() {
        Some("tap" | "clear") => "target",
        Some("type") => "into",
        _ => return Ok(None),
    };
    let target = &action[field];
    if !target.is_object() || target["point"].is_object() || !step["near"].is_object() {
        return Ok(None);
    }
    let r = client
        .call(
            "heal",
            with(json!({"target": target, "near": step["near"]})),
        )
        .await?;
    if r["status"] != "healed" {
        return Ok(None);
    }
    let mut new = step.clone();
    new["params"]["action"][field] = json!({"ref": r["ref"]});
    let record = json!({"field": field, "target": r["target"], "near": r["near"], "why": r["why"]});
    Ok(Some((new, record)))
}

/// Puts each healed step's new target and evidence in the steps file, leaving every other line as it was.
pub(super) fn write_healed(file: &str, healed: &[Value]) -> Result<(), Failure> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| Failure::Local(format!("cannot read {file}: {e}")))?;
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let steps: Vec<usize> = (0..lines.len())
        .filter(|&i| !lines[i].trim().is_empty())
        .collect();
    for h in healed {
        let line = steps[h["step"].as_u64().unwrap_or(0) as usize];
        let mut step: Value = serde_json::from_str(&lines[line]).map_err(|e| {
            Failure::Local(format!("line {} of {file} is not a step: {e}", line + 1))
        })?;
        let field = h["field"].as_str().unwrap_or("target");
        step["params"]["action"][field] = h["target"].clone();
        step["near"] = h["near"].clone();
        lines[line] = step.to_string();
    }
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    std::fs::write(file, out).map_err(|e| Failure::Local(format!("cannot write {file}: {e}")))
}

pub(super) fn is_assertion(step: &Value) -> bool {
    step["method"] == "assert"
        || (step["method"] == "check" && step["params"]["equals"].is_string())
}

/// Observed on the API 37 emulator, about one replay in seven: a step's screenshot caught a switch's thumb halfway
/// across (read as "q•") or the app's window still black after a restart, and the same screen matched a moment later.
/// So a screen that differs is looked at again, every `LOOK_AGAIN`, until it has stayed the same for `STILL_FOR` or
/// `LOOK_FOR` has passed, and one about to be kept must first stay the same for `KEEP_STILL`.
///
/// Observed on the API 37 emulator: a tapped button stays shaded for about 1 s, past the end of the tap's settle, and
/// two looks 250 ms apart can both show it.
///
/// Observed on GitHub's Linux runner (2026-11-24, run 45499616335): with `STILL_FOR` at 1.5 s a step failed on the
/// 0.2% of the screen that is the switch it had tapped, the tree said the switch was on, and the picture taken
/// after the failure matched the kept one. The app's log of that replay has `Davey! duration=2370ms` (and 2584 ms
/// in the replay before it): the app drew nothing for longer than the wait, so its last picture was one from
/// before the change.
pub(super) const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(250);
pub(super) const STILL_FOR: std::time::Duration = std::time::Duration::from_secs(3);
pub(super) const LOOK_FOR: std::time::Duration = std::time::Duration::from_secs(5);
pub(super) const KEEP_STILL: std::time::Duration = std::time::Duration::from_millis(1500);

/// Compares the screen after step `n` with the screenshot `dir` keeps for it, or keeps it there when there is none.
/// The keyboard, the toasts and a heads-up notification either of the two shows are left out of both (decisions D739
/// and D745), and each caret is painted over where it is (D854). A failure comes with the hint for it.
pub(super) async fn screen(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    dir: &std::path::Path,
    n: usize,
) -> Result<Screen, (Failure, Option<String>)> {
    let path = dir.join(format!("{n:02}.png"));
    let local = |m: String| (refused(&m), None);
    let kept = match std::fs::read(&path) {
        Ok(kept) => Some(kept),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(local(format!("cannot read {}: {e}", path.display()))),
    };
    let recorded = kept
        .as_deref()
        .map(crate::compare::transient_of)
        .unwrap_or_default();
    let mut first = shoot(client, with, kept.is_none() || !recorded.is_empty()).await?;
    let (bar, strip) = (first.bar, first.strip);
    let still = |a: &Shot, b: &Shot| {
        let skip = left_out(&a.transient, &b.transient, strip);
        let (first, second) =
            crate::compare::without_carets(&a.png, &a.transient, &b.png, &b.transient);
        crate::compare::still_without(&first, &second, bar, &skip)
            .map_err(|e| local(format!("its screen cannot be compared with itself: {e}")))
    };
    let Some(kept) = kept else {
        let (before, first) = at_rest(first, &mut Phone { client, with }, still).await?;
        // A toast on both of two equal pictures was up when the first one's areas were asked for.
        let mut passing = before.transient;
        passing.retain(|t| !a_caret(t));
        let areas = both(&passing, &first.transient);
        std::fs::create_dir_all(dir)
            .and_then(|()| {
                std::fs::write(&path, crate::compare::with_transient(&first.png, &areas))
            })
            .map_err(|e| local(format!("cannot keep {}: {e}", path.display())))?;
        return Ok(Screen::Kept);
    };
    let compare = |now: &Shot| {
        let skip = left_out(&recorded, &now.transient, strip);
        let (was, is) = crate::compare::without_carets(&kept, &recorded, &now.png, &now.transient);
        crate::compare::compare_without(&was, &is, bar, &skip).map_err(|e| {
            local(format!(
                "its screen cannot be compared with {}: {e}",
                path.display()
            ))
        })
    };
    // Asking what is passing costs a tree read and a `dumpsys`, so a screen that matches without it is not asked.
    if !first.asked {
        let skip = left_out(&recorded, &[], strip);
        let same = crate::compare::still_without(&kept, &first.png, bar, &skip).unwrap_or(false);
        if !same {
            first = shoot(client, with, true).await?;
        }
    }
    let shown = path.with_extension("now.png");
    let looked = look(first, &mut Phone { client, with }, compare, still).await?;
    let (report, now) = match looked {
        Looked::Different(report, now) => (report, now),
        Looked::Same(now) => {
            let _ = std::fs::remove_file(&shown);
            return Ok(Screen::Same(named(&recorded, &now.transient)));
        }
        Looked::Silent(now, regions) => {
            let _ = std::fs::remove_file(&shown);
            return Ok(Screen::Silent(regions, named(&recorded, &now.transient)));
        }
    };
    let without = named(&recorded, &now.transient);
    let blind = match report.unread {
        Some(_) => "Where text cannot be read, any change of pixels stops the replay. ",
        None => "",
    };
    let hint = match std::fs::write(
        &shown,
        crate::compare::with_transient(&now.png, &now.transient),
    ) {
        Ok(()) => format!(
            "The screen it showed is in {}. If that one is right, put it in place of {}.",
            shown.display(),
            path.display()
        ),
        Err(_) => format!(
            "If the new screen is right, delete {} and replay again to keep it.",
            path.display()
        ),
    };
    Err((
        refused(&format!(
            "its screen is not the one in {}{}\n{}",
            path.display(),
            compared_without(&without),
            crate::compare::render(&report)
        )),
        Some(format!("{blind}{hint}")),
    ))
}

/// The areas of both pictures, and the strip the system draws along the bottom of the one on the phone.
pub(super) fn left_out(
    a: &[Transient],
    b: &[Transient],
    strip: Option<usize>,
) -> Vec<phonedriver_core::geometry::Rect> {
    let rect = |x, y, w, h| phonedriver_core::geometry::Rect { x, y, w, h };
    a.iter()
        .chain(b)
        .filter(|t| !a_caret(t))
        .map(|t| rect(t.x, t.y, t.w, t.h))
        .chain(strip.map(|end| rect(0.0, end as f32, f32::MAX, f32::MAX)))
        .collect()
}

/// A caret is painted over in the picture that has it ([`crate::compare::without_carets`]), not left out of both.
pub(super) fn a_caret(t: &Transient) -> bool {
    [crate::compare::CARET, crate::compare::EMPTY_FIELD].contains(&t.kind.as_str())
}

pub(super) fn both(a: &[Transient], b: &[Transient]) -> Vec<Transient> {
    let mut out = a.to_vec();
    out.extend(b.iter().filter(|t| !a.contains(t)).cloned());
    out
}

/// What was left out of a comparison, by kind. A keyboard only one of the two screens had is said, because what it
/// covers on that one was compared with nothing.
pub(super) fn named(kept: &[Transient], now: &[Transient]) -> Vec<String> {
    let has = |areas: &[Transient], kind: &str| areas.iter().any(|t| t.kind == kind);
    let mut out = Vec::new();
    match (has(kept, "keyboard"), has(now, "keyboard")) {
        (true, true) => out.push("keyboard".to_string()),
        (true, false) => out.push("keyboard (only on the kept screen)".to_string()),
        (false, true) => out.push("keyboard (only on this screen)".to_string()),
        (false, false) => {}
    }
    for kind in ["toast", "notification"] {
        if has(kept, kind) || has(now, kind) {
            out.push(kind.to_string());
        }
    }
    if kept.iter().chain(now).any(a_caret) {
        out.push("caret".to_string());
    }
    out
}

pub(super) fn compared_without(names: &[String]) -> String {
    match names {
        [] => String::new(),
        names => format!(" · screen compared without: {}", names.join(", ")),
    }
}

/// What a screen came to after it was looked at until it matched the kept one or stayed different.
pub(super) enum Looked<S> {
    Same(S),
    Silent(S, usize),
    Different(crate::compare::Report, S),
}

/// Where the next picture of the screen comes from: the phone, or a test's list.
#[async_trait::async_trait]
pub(super) trait Shots<S, E> {
    async fn next(&mut self) -> Result<S, E>;
}

pub(super) struct Phone<'a> {
    client: &'a mut Client,
    with: &'a (dyn Fn(Value) -> Value + Sync),
}

#[async_trait::async_trait]
impl Shots<Shot, (Failure, Option<String>)> for Phone<'_> {
    async fn next(&mut self) -> Result<Shot, (Failure, Option<String>)> {
        shoot(self.client, self.with, true).await
    }
}

/// Looks every `LOOK_AGAIN` until a screen about to be kept has stayed the same for `KEEP_STILL`, or `LOOK_FOR` has
/// passed, and gives the first look of that run and the last one.
pub(super) async fn at_rest<S: Send, E>(
    first: S,
    shots: &mut (dyn Shots<S, E> + Send),
    still: impl Fn(&S, &S) -> Result<bool, E>,
) -> Result<(S, S), E> {
    let started = tokio::time::Instant::now();
    let (mut anchor, mut since) = (first, started);
    loop {
        tokio::time::sleep(LOOK_AGAIN).await;
        let next = shots.next().await?;
        let same = still(&anchor, &next)?;
        if (same && since.elapsed() >= KEEP_STILL) || started.elapsed() >= LOOK_FOR {
            return Ok((anchor, next));
        }
        if !same {
            (anchor, since) = (next, tokio::time::Instant::now());
        }
    }
}

/// Looks at the screen again, every `LOOK_AGAIN`, while it differs from the kept one and is still changing.
pub(super) async fn look<S: Send, E>(
    mut now: S,
    shots: &mut (dyn Shots<S, E> + Send),
    compare: impl Fn(&S) -> Result<crate::compare::Report, E>,
    still: impl Fn(&S, &S) -> Result<bool, E>,
) -> Result<Looked<S>, E> {
    let started = tokio::time::Instant::now();
    loop {
        let report = compare(&now)?;
        if report.regions.is_empty() {
            return Ok(Looked::Same(now));
        }
        let silent = report.text.is_empty() && report.unread.is_none();
        let still_since = tokio::time::Instant::now();
        loop {
            if still_since.elapsed() >= STILL_FOR || started.elapsed() >= LOOK_FOR {
                return Ok(match silent {
                    true => Looked::Silent(now, report.regions.len()),
                    false => Looked::Different(report, now),
                });
            }
            tokio::time::sleep(LOOK_AGAIN).await;
            let next = shots.next().await?;
            if !still(&now, &next)? {
                now = next;
                break;
            }
        }
    }
}

pub(super) struct Shot {
    png: Vec<u8>,
    /// The rows the status bar covers.
    bar: f32,
    /// The row at which a strip the system draws along the bottom begins.
    strip: Option<usize>,
    /// Whether the keyboard and toasts were asked for.
    asked: bool,
    transient: Vec<Transient>,
}

pub(super) async fn shoot(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    transient: bool,
) -> Result<Shot, (Failure, Option<String>)> {
    let result = client
        .call(
            "screenshot",
            with(json!({"marks": false, "inline": true, "transient": transient})),
        )
        .await
        .map_err(|f| (f, None))?;
    let shot: ScreenshotResult = decode(&result).map_err(|f| (f, None))?;
    let png = base64::engine::general_purpose::STANDARD
        .decode(shot.data_b64.unwrap_or_default())
        .map_err(|e| {
            (
                Failure::Local(format!("the daemon sent bad image data: {e}")),
                None,
            )
        })?;
    Ok(Shot {
        png,
        bar: shot.status_bar.unwrap_or(0) as f32,
        strip: shot.system_strip.map(|end| end as usize),
        asked: transient,
        transient: shot.transient,
    })
}

pub(super) fn unexpected_exit(step: &Value, reply: &Value) -> Option<String> {
    if step["method"] != "shell" {
        return None;
    }
    let expected = match step.get("expect_exit") {
        None => 0,
        Some(Value::Null) => return None,
        Some(n) => match n.as_i64() {
            Some(n) => n,
            None => {
                return Some("the step's expect_exit is neither a whole number nor null".into());
            }
        },
    };
    if reply["timed_out"] == true {
        return Some("it ran past its time limit and was stopped".into());
    }
    let exit = reply["exit"].as_i64()?;
    (exit != expected).then(|| format!("it exited {exit}; the step expects {expected}"))
}

/// `Error::Interrupted`: the step may or may not have landed.
pub(super) const INTERRUPTED: i32 = -32033;

/// A refusal about the device rather than the step (another session holds it, another daemon drives it, it is gone,
/// or the daemon failed partway): doing the step by hand would meet the same refusal, so its own hint stands.
pub(crate) fn about_the_device(code: i32) -> bool {
    matches!(code, -32003 | -32004 | -32021 | -32026)
}

pub(super) fn refused(detail: &str) -> Failure {
    Failure::Rpc(
        phonedriver_core::error::Error::Refused {
            detail: detail.to_string(),
        }
        .into(),
    )
}
