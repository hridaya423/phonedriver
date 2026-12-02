//! Text on a Simulator, whose keys go to whatever has the keyboard when they arrive while it goes on naming an app it
//! is leaving: a secret is set on the aimed field itself (decision D625), and other text goes in short runs, the next
//! sent only once the field shows the last (D626).

use phonedriver_core::taken;

use super::*;
use crate::daemon::verify::takes_keys_of;

/// The most characters of a Simulator's typing that go unconfirmed, and so the most an app that comes up can take.
pub(super) const RUN_CHARS: usize = 16;
const RUN_SHOWS: Duration = Duration::from_millis(1500);
/// A field moves while the keyboard comes up after the tap that focused it.
const FIELD_STILL: Duration = Duration::from_secs(2);

pub(super) const SECRET_AS_KEYS: &str =
    " (as keys: an app that came to the front meanwhile could have received some of the secret)";

pub(super) fn no_field_for_secret() -> Error {
    Error::Refused {
        detail: "nothing was typed: on a Simulator a secret is set on its field, never sent as keys that an app coming up could receive, and no field was found to set it on; name it with into".into(),
    }
}

pub(super) const NO_FIELD_THERE: &str =
    "the app showed no field there that could be set, and a web page's field never can be";

pub(super) fn not_set(field: Ref, why: &str) -> Error {
    Error::Refused {
        detail: format!(
            "nothing was typed: @{field} could not be set on the app's own field ({why}), and a secret sent as keys could reach an app that comes up meanwhile. Put it in a single-line or password field if the app has one. To type it into this one as keys: `phonedriver daemon stop`, then set PHONEDRIVER_SIM_SECRET_KEYS=1 where the daemon is started (an MCP client: the server's env), and keep other apps from coming to the front while it types"
        ),
    }
}

/// The input that carries one run of a longer text.
pub(super) fn one_run(mode: TypeMode, secret: bool) -> impl Fn(String) -> TextInput + Copy {
    move |run| match (mode, secret) {
        (TypeMode::Keys, _) => TextInput::Keystrokes(run),
        (_, true) => TextInput::PasteSecret(run),
        (_, false) => TextInput::Paste(run),
    }
}

/// `text` in runs of at most [`RUN_CHARS`] characters, none ending inside a character made of several.
fn runs(text: &str) -> Vec<&str> {
    let joins = |c: char| matches!(c, '\u{200d}' | '\u{fe0f}' | '\u{300}'..='\u{36f}' | '\u{1f3fb}'..='\u{1f3ff}');
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let ends: Vec<usize> = rest
            .char_indices()
            .map(|(i, c)| i + c.len_utf8())
            .take(RUN_CHARS)
            .collect();
        let whole =
            |end: usize| !rest[end..].starts_with(joins) && !rest[..end].ends_with('\u{200d}');
        let end = ends
            .iter()
            .rev()
            .copied()
            .find(|end| whole(*end))
            .unwrap_or(ends[ends.len() - 1]);
        out.push(&rest[..end]);
        rest = &rest[end..];
    }
    out
}

impl Actor {
    /// Sets `input` on `field` where it now is, once two reads put it in one place. `false` when `app` showed no
    /// field there that could be set.
    pub(super) async fn set_where_it_is(
        &mut self,
        s: &mut Session,
        field: &Element,
        app: &str,
        input: &TextInput,
    ) -> Result<bool, Error> {
        let began = Instant::now();
        let device = self.device()?;
        let app_id = AppId(app.to_string());
        let mut read = field.clone();
        loop {
            let tree = device.tree().await?;
            let now = self.build(s, &tree, None);
            if let Some(i) = now.index_of(read.r#ref) {
                let still = now.elements[i].bounds == read.bounds;
                read = now.elements[i].clone();
                if still
                    && self
                        .watching(device.set_field(&app_id, &read, input.clone()))
                        .await?
                {
                    return Ok(true);
                }
            }
            if began.elapsed() >= FIELD_STILL {
                return Ok(false);
            }
            tokio::time::sleep(TREE_STEP).await;
        }
    }

    /// Types `text` into the field `field` of `app`, which held `held` characters, in short runs: each run after
    /// the first is sent only once the field has grown by the one before. Keys that went to another app do not show
    /// there, so an app that comes up takes one run at most. A field cannot be read past a tab or a line end, which
    /// may move the keyboard on; from there only the app in front is asked for.
    pub(super) async fn type_in_runs(
        &mut self,
        s: &mut Session,
        field: Ref,
        app: &str,
        text: &str,
        held: usize,
        input: impl Fn(String) -> TextInput,
    ) -> Result<(), Error> {
        let device = self.device()?;
        let total = text.chars().count();
        let runs = runs(text);
        let mut sent = 0;
        let mut readable = true;
        for (i, run) in runs.iter().enumerate() {
            if i > 0 {
                self.still_typing_into(s).await?;
            }
            self.watching(device.text(input(run.to_string()))).await?;
            let chars = run.chars().count();
            sent += chars;
            readable &= !run.contains(['\n', '\t']);
            if i + 1 == runs.len() || !readable {
                continue;
            }
            if let Err(front) = self.field_grew_to(s, field, app, held + sent).await? {
                let came =
                    front.map_or_else(String::new, |other| format!(" ({other} came to the front)"));
                return Err(Error::Refused {
                    detail: format!(
                        "@{field} did not show the {chars} characters just sent{came}, so the rest was not typed: {sent} of {total} characters were sent. If another app came up while they went, at most those {chars} reached it; a field that changes or cuts what is typed into it stops here too"
                    ),
                });
            }
        }
        Ok(())
    }

    /// Waits for `field` of `app` to hold at least `chars` characters. The error is the other app then in front, if
    /// one is.
    async fn field_grew_to(
        &mut self,
        s: &mut Session,
        field: Ref,
        app: &str,
        chars: usize,
    ) -> Result<Result<(), Option<String>>, Error> {
        let began = Instant::now();
        let device = self.device()?;
        loop {
            let tree = device.tree().await?;
            let other = taken::front(&tree, self.screen_size())
                .package
                .filter(|front| !takes_keys_of(app, front));
            let now = self.build(s, &tree, None);
            if other.is_none()
                && let Some(i) = now.index_of(field)
                && now.elements[i]
                    .value
                    .as_deref()
                    .map_or(0, |v| v.chars().count())
                    >= chars
            {
                return Ok(Ok(()));
            }
            if began.elapsed() >= RUN_SHOWS {
                return Ok(Err(other));
            }
            tokio::time::sleep(TREE_STEP).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_are_short_whole_and_add_up() {
        let joined = "abcdefghijklmn\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} e\u{301}".repeat(3);
        for text in ["", "short", &"x".repeat(40), &joined] {
            let runs = runs(text);
            assert_eq!(runs.concat(), text);
            for run in &runs {
                assert!((1..=RUN_CHARS).contains(&run.chars().count()), "{run:?}");
                assert!(!run.starts_with(['\u{200d}', '\u{301}']), "{runs:?}");
            }
        }
    }
}
