//! Text on a Simulator, whose keys go to whatever has the keyboard when they arrive while it goes on naming an app it
//! is leaving: a secret is set on the aimed field itself (decision D625), and other text goes in short runs, the next
//! sent only once the field shows the last (D626).

use phonedriver_core::raw::IOS_VALUE_UNITS;
use phonedriver_core::taken;

use super::*;
use crate::daemon::verify::takes_keys_of;

/// What a `type` has set out to send, so that a connection that drops under it can be answered by reading the field
/// (decision D740).
pub(super) struct Typing {
    pub verify: Verify,
    /// What the field showed before anything was sent.
    was: String,
    enter: Enter,
    /// The call's `once` was already used when the guard was asked about Enter (decision D825).
    spent_before_enter: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Enter {
    NotSent,
    Sending,
    Sent,
}

impl Typing {
    /// For `text` typed into `field`, `replace`-ing what it holds, appended to it (`append`), or at its cursor.
    pub fn new(
        field: Option<&Element>,
        replace: bool,
        append: bool,
        text: &str,
        verify: Verify,
        spent_before_enter: bool,
    ) -> Typing {
        let was = field.and_then(|f| f.value.clone()).unwrap_or_default();
        let expect = if replace {
            Expect::Exactly(text.to_string())
        } else {
            Expect::Appended {
                before: was.clone(),
                text: text.to_string(),
                at_end: append,
            }
        };
        Typing {
            verify: Verify {
                field: field.map(|f| f.r#ref),
                expect,
                ..verify
            },
            was,
            enter: Enter::NotSent,
            spent_before_enter,
        }
    }

    /// The text goes into `field` as it reads after the tap for it: another one where a window the tap brought up
    /// holds it (decision D950) or where the tap swapped it (D959).
    pub fn now_into(&mut self, field: &Element) {
        self.was = field.value.clone().unwrap_or_default();
        if let Expect::Appended { before, .. } = &mut self.verify.expect {
            before.clone_from(&self.was);
        }
        self.verify.secure |= is_secure(field);
    }

    fn wants(&self) -> String {
        match &self.verify.expect {
            Expect::Exactly(t) => t.clone(),
            Expect::Appended { before, text, .. } => format!("{before}{text}"),
        }
    }
}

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

/// What a reply adds when the field should hold more than iOS reads back.
pub(super) const REST_UNREAD: &str = "; iOS reads back only the first 512 characters of a field, so what lies past the first 512 is not checked";

/// Nothing can be added to a field whose value was cut; `whole` when the field would be written as one value, from
/// what was read of it (decision D803).
pub(super) fn no_adding(field: Ref, whole: bool) -> Error {
    let why = if whole {
        "setting it, as a secret on a Simulator and `--mode set` do, writes the whole field, so the rest would be lost"
    } else {
        "an addition to it cannot be checked"
    };
    let instead = if whole {
        "Replace all it holds with `type --into` without `--append`, or add to it by hand"
    } else {
        "To add to it, tap where the text should go, then `type --mode paste` with no target"
    };
    Error::Refused {
        detail: format!(
            "nothing was typed: iOS reads back only the first 512 characters of @{field}, which holds that many or more, and {why}. {instead}"
        ),
    }
}

/// An addition whose tap changed what the field holds, where the whole value cannot be written (decision D959).
pub(super) fn may_replace(field: Ref) -> Error {
    Error::Refused {
        detail: format!(
            "nothing was typed: the tap for it changed what @{field} holds, as Safari's closed address bar does, so all of it may be selected and the text would take its place, and its value cannot be set here. Give the whole text with `type --into` without `--append`"
        ),
    }
}

pub(super) fn no_erasing(field: Ref) -> Error {
    Error::Refused {
        detail: format!(
            "nothing was erased or typed: iOS reads back only the first 512 characters of @{field}, which holds that many or more, and this device empties a field with one backspace for each character read, which would leave the rest. Select all it holds (hold the field, `Select All`), then `type` with no target"
        ),
    }
}

pub(super) fn too_long_for_runs() -> Error {
    Error::Refused {
        detail: "nothing was typed: the field would hold more than the 512 characters iOS reads back, and on a Simulator long text goes in short runs that each wait for the field to show the one before. `--mode paste` sends it in one piece without waiting (an app that came to the front meanwhile could receive part of it), and what lies past the first 512 is then not checked".into(),
    }
}

/// Whether typing `text` in runs into a field that holds `held` UTF-16 units would wait for the field to show more
/// than iOS reads back. Past a tab or a line end the field is not waited for.
pub(super) fn runs_outgrow(text: &str, held: usize) -> bool {
    let runs = runs(text);
    let waited_for = runs
        .iter()
        .take(runs.len().saturating_sub(1))
        .take_while(|run| !run.contains(['\n', '\t']))
        .map(|run| run.encode_utf16().count())
        .sum::<usize>();
    waited_for > 0 && held + waited_for > IOS_VALUE_UNITS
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

    /// Replaces what `field` of `app` holds with `text` by setting its value where it is, with no key sent and no
    /// wait for the keyboard. `false` when the field cannot take a set, so the caller types it.
    pub(super) async fn replace_in_place(
        &mut self,
        s: &mut Session,
        field: &Element,
        app: &str,
        text: &str,
    ) -> Result<bool, Error> {
        let t = Instant::now();
        let set = self
            .set_where_it_is(s, field, app, &TextInput::SetValue(text.to_string()))
            .await;
        self.lap("text", t);
        match set {
            Err(Error::Unsupported { .. }) => Ok(false),
            set => set,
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
                    .value_read()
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

impl Actor {
    pub(super) fn entering(&mut self, enter: Enter) {
        if let Some(typing) = &mut self.typing {
            typing.enter = enter;
        }
    }

    /// Answers a `type` the connection dropped under (decision D740): once the device is back the field is read. Text
    /// that landed is not sent again, text goes once more where the field still shows what it showed before, a
    /// password or secret never does, and anything else ends the call.
    pub(super) async fn after_a_drop(
        &mut self,
        s: &mut Session,
        p: ActParams,
        lost: Error,
    ) -> Result<ActionResult, Error> {
        let id = self.id.clone();
        let ended = |why: String| Error::Interrupted {
            detail: format!("the connection to {id} dropped while typing ({lost}): {why}"),
        };
        crate::daemon::progress::say(format!(
            "the connection to {id} dropped while typing ({lost}); reading the field once it is back"
        ));
        let typing = self.typing.take();
        let display = self.live.take().map_or(DisplayMode::Main, |l| l.display);
        if let Err(e) = self.ensure_live(display).await {
            return Err(ended(format!(
                "it did not come back ({e}), so the text may or may not have landed"
            )));
        }
        match self.take_up(s, p, typing).await {
            Ok(Ok(done)) => Ok(done),
            Ok(Err(why)) => Err(ended(why)),
            Err(e) if self.can_come_back(&e) => {
                self.live = None;
                Err(ended(
                    "it dropped again, so the text may or may not have landed".into(),
                ))
            }
            Err(e) => Err(e),
        }
    }

    /// The rest of a dropped `type` on the device that came back, or why nothing more is sent.
    async fn take_up(
        &mut self,
        s: &mut Session,
        p: ActParams,
        typing: Option<Typing>,
    ) -> Result<Result<ActionResult, String>, Error> {
        let Some(typing) = typing else {
            return self.once_more(s, p).await.map(Ok);
        };
        if typing.enter == Enter::NotSent {
            self.once_spent = typing.spent_before_enter;
        }
        if typing.enter == Enter::Sending {
            return Ok(Err(
                "whether Enter was sent is not known, so nothing more was sent".into(),
            ));
        }
        let started = self.begin_action();
        let mut found = "the connection dropped after Enter";
        if typing.enter == Enter::NotSent {
            let now = self.fresh(s).await?;
            let Some(field) = typing
                .verify
                .field
                .and_then(|r| now.index_of(r))
                .map(|i| &now.elements[i])
            else {
                return Ok(Err(
                    "no field can be read back, so nothing more was sent; check what the screen shows".into(),
                ));
            };
            let shows = field.value.clone().unwrap_or_default();
            let wants = typing.wants();
            if typing.verify.secure {
                // A password reads as one dot a character, which says something only of a field that was empty.
                let landed = typing.was.is_empty()
                    && !wants.is_empty()
                    && shows.chars().count() == wants.chars().count()
                    && shows.chars().all(|c| c == '\u{2022}');
                if !landed {
                    return Ok(Err(
                        "a password or secret is never typed again, and the field does not show one dot for each character in a field that was empty, so check it before you go on".into(),
                    ));
                }
            } else if shows != wants {
                if shows != typing.was {
                    return Ok(Err(
                        "after reconnecting the field shows neither the text nor what it held before, so nothing more was sent".into(),
                    ));
                }
                return self.once_more(s, p).await.map(Ok);
            }
            if typing.verify.submitted {
                // The approval guard let the Enter through on a screen from before the drop.
                let consent = Consent {
                    approval: p.approval,
                    ask: p.ask.clone(),
                    approved: p.approved.clone(),
                };
                let field = field.clone();
                s.unsure = true;
                if let Err(e) = self.guard_submit(s, &consent, Some(&field)).await {
                    if self.can_come_back(&e) {
                        return Err(e);
                    }
                    return Ok(Err(format!("the text landed and Enter was not sent: {e}")));
                }
                self.still_typing_into(s).await?;
                let device = self.device()?;
                self.watching(device.key(Key::Enter)).await?;
            }
            found = "the connection dropped, and the field already held the text";
        }
        let mut cfg = Config::action();
        if let Some(t) = p.timeout_ms {
            cfg.timeout = Duration::from_millis(t);
        }
        if !typing.verify.submitted {
            cfg.expect_change = Some(TYPED_QUIET);
            cfg.quiet = TYPED_QUIET;
        }
        let field = typing
            .verify
            .field
            .map_or_else(|| "the field".to_string(), |r| format!("@{r}"));
        self.finish(
            s,
            p.settle,
            cfg,
            started,
            format!("typed into {field} · {found}"),
            typing.verify.mode,
            Some(typing.verify),
        )
        .await
        .map(Ok)
    }

    async fn once_more(&mut self, s: &mut Session, p: ActParams) -> Result<ActionResult, Error> {
        let mut done = Box::pin(self.act_now(s, p)).await?;
        done.summary
            .push_str(" · the connection dropped before the text landed; typed once more");
        Ok(done)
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
