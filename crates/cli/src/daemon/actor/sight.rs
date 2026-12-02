//! Source Sight (decisions D332 and D333): an element's file and line in the app's code, read only when asked.

use std::path::Path;

use phonedriver_core::sight::{self, Unplaced};

use super::*;

/// How long a source read may take before the snapshot comes back without it. A debug app stopped at a breakpoint
/// never answers its VM service.
const SIGHT_LIMIT: Duration = Duration::from_secs(5);

/// How long a read that held the app's main thread is reused for a screen that has not changed (decision D498).
const SIGHT_KEPT: Duration = Duration::from_secs(30);

fn screen_key(rendered: &Rendered) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    rendered.header.app.as_ref().map(|a| &a.id).hash(&mut h);
    for e in &rendered.elements {
        (&e.label, &e.id, e.role).hash(&mut h);
        [e.bounds.x, e.bounds.y, e.bounds.w, e.bounds.h]
            .map(|v| v.round() as i64)
            .hash(&mut h);
    }
    h.finish()
}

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
    async fn sight_of(&self, rendered: &Rendered) -> Result<sight::Sight, String> {
        let app = front(rendered).ok_or("no app is in front")?;
        let device = self.device().map_err(|e| why(&e))?;
        let key = screen_key(rendered);
        if let Some((_, _, kept)) = self
            .sights
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .filter(|(k, at, _)| *k == key && at.elapsed() < SIGHT_KEPT)
        {
            return Ok(kept);
        }
        match tokio::time::timeout(SIGHT_LIMIT, device.sight(&app)).await {
            Ok(Ok(sight)) => {
                if sight.slow()
                    && let Ok(mut kept) = self.sights.lock()
                {
                    *kept = Some((key, Instant::now(), sight.clone()));
                }
                Ok(sight)
            }
            Ok(Err(e)) => Err(why(&e)),
            Err(_) => Err(format!(
                "{} did not give its source lines within {} s",
                app.0,
                SIGHT_LIMIT.as_secs()
            )),
        }
    }

    /// A snapshot's text with each placed element's location and one closing line, or with one line saying why
    /// there are none.
    pub(super) async fn sourced(
        &self,
        rendered: &Rendered,
        text: String,
        folder: Option<&Path>,
    ) -> (String, Option<sight::Sight>) {
        match self.sight_of(rendered).await {
            Ok(sight) => {
                let sight = sight.placed(folder);
                (
                    sight::annotate(&text, rendered, &sight, folder),
                    Some(sight),
                )
            }
            Err(why) => (format!("{text}\nsource: none: {why}"), None),
        }
    }

    pub(super) async fn made_where(
        &mut self,
        s: &mut Session,
        p: crate::wire::WhereParams,
    ) -> Result<Value, Error> {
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
        let sight = self.sight_of(&now).await.map_err(|why| {
            let id =
                e.id.as_deref()
                    .map(|i| i.split_once(":id/").map_or(i, |(_, n)| n));
            match id.filter(|i| !i.is_empty()) {
                Some(id) => no(format!("{why}; search the project for its id `{id}`")),
                None => no(why),
            }
        })?;
        let sight = sight.placed(p.folder.as_deref());
        match sight.spot(&e, p.folder.as_deref()) {
            Ok(spot) => Ok(json!({"line": spot.line(), "element": line})),
            Err(Unplaced::NotMade) => Err(no(match &sight.note {
                Some(note) => {
                    format!("no widget of the app's own code has its id or its text; {note}")
                }
                None => "no widget of the app's own code has its id or its text".into(),
            })),
            Err(Unplaced::Places(n)) => Err(no(format!(
                "the app's own widgets with its text were made in {n} places"
            ))),
        }
    }
}
