//! Source Sight (decisions D332 and D333): an element's file and line in the app's code, read only when asked.

use std::path::Path;

use phonedriver_core::sight::{self, Unplaced};

use super::*;

/// How long a source read may take before the snapshot comes back without it. A debug app stopped at a breakpoint
/// never answers its VM service.
const SIGHT_LIMIT: Duration = Duration::from_secs(5);

const REDRAWN: &str =
    "the app recomposed while its screen was read, so no Compose call is given a line";

const UNSURE: &str = "Compose's record of the calls drawn there fell out of order in a recomposition, or changed while it was read, so which call made it cannot be told";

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
    /// The app's source read and what `work` makes of it, within `SIGHT_LIMIT` in all. `work` runs off the actor's
    /// thread, so a reply that is slow to match cannot hold the daemon (decision D899).
    ///
    /// `before` is what the device's Compose readers counted before the screen was read: when they count otherwise
    /// now, the app recomposed in between and no Compose call gets a line (decision D908).
    async fn sight_then<T: Send + 'static>(
        &self,
        rendered: &Rendered,
        before: Option<String>,
        work: impl FnOnce(sight::Sight) -> T + Send + 'static,
    ) -> Result<T, String> {
        let app = front(rendered).ok_or("no app is in front")?;
        let device = self.device().map_err(|e| why(&e))?;
        let job = async {
            let mut sight = device.sight(&app).await.map_err(|e| why(&e))?;
            if before.is_some() && device.compose_changes().await != before {
                for m in sight.made.iter_mut().filter(|m| m.boxed) {
                    m.unsure = true;
                }
                sight.note = Some(REDRAWN.into());
            }
            tokio::task::spawn_blocking(move || work(sight))
                .await
                .map_err(|e| e.to_string())
        };
        tokio::time::timeout(SIGHT_LIMIT, job)
            .await
            .unwrap_or_else(|_| {
                Err(format!(
                    "{} did not give its source lines within {} s",
                    app.0,
                    SIGHT_LIMIT.as_secs()
                ))
            })
    }

    /// A snapshot's text with each placed element's location and one closing line, or with one line saying why
    /// there are none.
    pub(super) async fn sourced(
        &self,
        rendered: &Rendered,
        text: String,
        folder: Option<&Path>,
        before: Option<String>,
    ) -> (String, Option<sight::Sight>) {
        let (shown, on, from) = (
            text.clone(),
            rendered.clone(),
            folder.map(Path::to_path_buf),
        );
        let work = move |sight: sight::Sight| {
            let sight = sight.placed(from.as_deref());
            (sight::annotate(&shown, &on, &sight, from.as_deref()), sight)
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
        let before = self.device()?.compose_changes().await;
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
        let work = move |sight: sight::Sight| {
            let sight = sight.placed(from.as_deref());
            (sight.spot(&target, from.as_deref()), sight.note)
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
