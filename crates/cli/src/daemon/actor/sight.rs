//! Source Sight (decisions D332 and D333): an element's file and line in the app's code, read only when asked.

use std::path::Path;

use phonedriver_core::sight::{self, Unplaced};

use super::*;

/// How long a source read may take before the snapshot comes back without it. A debug app stopped at a breakpoint
/// never answers its VM service.
const SIGHT_LIMIT: Duration = Duration::from_secs(5);

const REDRAWN: &str = "the app's screen changed while it was read (it recomposed, or its layout moved), so no Compose call is given a line";

const OLD_READER: &str = "the app's Compose reader is older than this phonedriver and cannot tell whether the screen changed while it was read, so no Compose call is given a line; start the app again with `phonedriver launch <app> --source`";

/// When a source read's limit began, and what the device's Compose readers counted then: each reader's
/// `pid=changes:layout`, before the screen was read (decision D908).
pub(super) struct Before {
    began: Instant,
    count: Option<String>,
}

const UNSURE: &str = "Compose's record of the calls there does not say which one drew it: a function that returned early, a loop that can skip part of a round, and a recomposition that dropped or moved calls leave the same record";

fn why(e: &Error) -> String {
    match e {
        Error::Refused { detail } => detail.clone(),
        Error::Unsupported { reason, .. } => (*reason).to_string(),
        other => other.to_string(),
    }
}

fn front(rendered: &Rendered) -> Option<AppId> {
    rendered.header.app.as_ref().map(|a| AppId(a.id.clone()))
}

impl Actor {
    /// Starts a source read's limit and takes the device's Compose readers' count, before the screen is read.
    pub(super) async fn before_read(&self) -> Before {
        let began = Instant::now();
        let count = match self.device() {
            Ok(device) => tokio::time::timeout(SIGHT_LIMIT, device.compose_changes())
                .await
                .ok()
                .flatten(),
            Err(_) => None,
        };
        Before { began, count }
    }

    /// The app's source read and what `work` makes of it, within `SIGHT_LIMIT` of `before.began` in all. `work` runs
    /// off the actor's thread, so a reply that is slow to match cannot hold the daemon, and it is given the deadline,
    /// so it stops there instead of keeping a core busy after the reply (decision D899).
    ///
    /// A Compose reader tells what it counted as it read the screen. When the count before the screen was read is
    /// not the same, the app recomposed or its layout moved in between, and no Compose call gets a line (decision
    /// D908).
    async fn sight_then<T: Send + 'static>(
        &self,
        rendered: &Rendered,
        before: Before,
        work: impl FnOnce(sight::Sight, std::time::Instant) -> Option<T> + Send + 'static,
    ) -> Result<T, String> {
        let app = front(rendered).ok_or("no app is in front")?;
        let until = before.began + SIGHT_LIMIT;
        let late = || {
            format!(
                "{} did not give its source lines within {} s",
                app.0,
                SIGHT_LIMIT.as_secs()
            )
        };
        let device = self.device().map_err(|e| why(&e))?;
        let job = async {
            let mut sight = device.sight(&app).await.map_err(|e| why(&e))?;
            let held = |d: &str| {
                before
                    .count
                    .as_deref()
                    .is_some_and(|b| b.split(' ').any(|w| w == d))
            };
            let note = match (&sight.drawn, &before.count) {
                (None, None) => None,
                (Some(d), _) if held(d) => None,
                (Some(_), _) => Some(REDRAWN.to_string()),
                (None, Some(_)) => Some(OLD_READER.replace("<app>", &app.0)),
            };
            if let Some(note) = note.filter(|_| sight.made.iter().any(|m| m.boxed)) {
                for m in sight.made.iter_mut().filter(|m| m.boxed) {
                    m.unsure = true;
                }
                sight.note = Some(note);
            }
            let done = until.into_std();
            tokio::task::spawn_blocking(move || work(sight, done))
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(late)
        };
        tokio::time::timeout_at(until, job)
            .await
            .unwrap_or_else(|_| Err(late()))
    }

    /// A snapshot's text with each placed element's location and one closing line, or with one line saying why
    /// there are none.
    pub(super) async fn sourced(
        &self,
        rendered: &Rendered,
        text: String,
        folder: Option<&Path>,
        before: Before,
    ) -> (String, Option<sight::Sight>) {
        let (shown, on, from) = (
            text.clone(),
            rendered.clone(),
            folder.map(Path::to_path_buf),
        );
        let work = move |sight: sight::Sight, until| {
            let sight = sight.placed(from.as_deref());
            Some((
                sight::annotate(&shown, &on, &sight, from.as_deref(), until)?,
                sight,
            ))
        };
        match self.sight_then(rendered, before, work).await {
            Ok((text, sight)) => (text, Some(sight)),
            Err(why) => (format!("{text}\nsource: none: {why}"), None),
        }
    }

    pub(super) async fn made_where(
        &mut self,
        s: &mut Session,
        p: crate::wire::WhereParams,
    ) -> Result<Value, Error> {
        let before = self.before_read().await;
        let now = self.fresh(s).await?;
        let found = s.resolve_read(&p.target, &now)?;
        let e = found.element.ok_or_else(|| Error::Refused {
            detail: "`where` names an element: a point is not one; give its @ref or its text"
                .into(),
        })?;
        let line = found.line.unwrap_or_else(|| now.line(&e));
        let no = |why: String| Error::Refused {
            detail: format!("no source line for {line}: {why}"),
        };
        let (target, from) = (e.clone(), p.folder.clone());
        let work = move |sight: sight::Sight, _| {
            let sight = sight.placed(from.as_deref());
            Some((sight.spot(&target, from.as_deref()), sight.note))
        };
        let (spot, note) = self.sight_then(&now, before, work).await.map_err(|why| {
            let id =
                e.id.as_deref()
                    .map(|i| i.split_once(":id/").map_or(i, |(_, n)| n));
            match id.filter(|i| !i.is_empty()) {
                Some(id) => no(format!("{why}; search the project for its id `{id}`")),
                None => no(why),
            }
        })?;
        match spot {
            Ok(spot) => Ok(json!({"line": spot.line(), "element": line})),
            Err(Unplaced::NotMade) => Err(no(match &note {
                Some(note) => {
                    format!("no widget of the app's own code has its id or its text; {note}")
                }
                None => "no widget of the app's own code has its id or its text".into(),
            })),
            Err(Unplaced::Places(n)) => Err(no(format!(
                "the app's own widgets with its text were made in {n} places"
            ))),
            Err(Unplaced::Unsure) => Err(no(note.unwrap_or_else(|| UNSURE.into()))),
        }
    }
}
