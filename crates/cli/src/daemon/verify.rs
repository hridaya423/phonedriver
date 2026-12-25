//! Did typing land? What a text field shows after `type`, `clear` or a replace, and why not when it differs.

use phonedriver_core::element::{Element, ElementState, Ref, Role};
use phonedriver_core::raw::IOS_VALUE_UNITS;
use phonedriver_core::render::Rendered;
use serde::{Deserialize, Serialize};

/// What the field should hold afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// Exactly this text: a replace, or a clear (empty).
    Exactly(String),
    /// The text typed after what was there: an append, or typing into the focused field. `at_end` for an append,
    /// where the field must read as `before` followed by `text`; typing at a cursor may take the place of a selection.
    Appended {
        before: String,
        text: String,
        at_end: bool,
    },
}

#[derive(Debug, Clone)]
pub struct Verify {
    pub field: Option<Ref>,
    pub expect: Expect,
    pub secure: bool,
    /// The `--mode` that was used, so a hint never suggests the mode that just failed.
    pub mode: Option<&'static str>,
    /// Enter followed the text.
    pub submitted: bool,
    /// The app the keys were meant for, where the app in front is asked for before each run of them (D566).
    pub app: Option<String>,
}

/// `Unknown`: Enter was sent and the field is gone (a form that submits, a search overlay that closes), so the text
/// can be neither confirmed nor refuted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Landed,
    Failed(Unverified),
    Unknown,
}

impl Verdict {
    pub fn verified(&self) -> Option<bool> {
        match self {
            Verdict::Landed => Some(true),
            Verdict::Failed(_) => Some(false),
            Verdict::Unknown => None,
        }
    }
}

/// Why typing is not confirmed: what the field shows and what to do about that cause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unverified {
    pub shows: String,
    pub hint: String,
    /// The text plainly went wrong: into another field, or the field shows other characters than typed (case,
    /// spaces and punctuation aside). A batch does not go on after it.
    #[serde(skip)]
    pub wrong: bool,
}

/// The field as the screen shows it after the action.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FieldView {
    /// The target field (or the focused one, when there was no target) is on screen.
    pub found: bool,
    pub focused: bool,
    pub value: Option<String>,
    /// The device cut `value`, which ends with `…`.
    pub cut: bool,
    /// The ref of another focused text field, when the target is not the focused one.
    pub focus_elsewhere: Option<Ref>,
    pub target: Option<Ref>,
}

impl Verify {
    /// The text that was typed.
    pub fn typed(&self) -> &str {
        match &self.expect {
            Expect::Exactly(t) => t.as_str(),
            Expect::Appended { text, .. } => text.as_str(),
        }
    }

    pub fn view(&self, now: &Rendered) -> FieldView {
        let focused_entry = |now: &'_ Rendered| -> Option<usize> {
            now.elements
                .iter()
                .position(|e| e.state.contains(ElementState::FOCUSED) && e.role.is_text_entry())
        };
        let target = self
            .field
            .and_then(|r| now.index_of(r))
            .filter(|&i| now.elements[i].role.is_text_entry());
        let chosen = target.or_else(|| focused_entry(now));
        let Some(i) = chosen else {
            return FieldView {
                target: self.field,
                ..FieldView::default()
            };
        };
        let e: &Element = &now.elements[i];
        let focused = e.state.contains(ElementState::FOCUSED);
        let elsewhere = if target.is_some() && !focused {
            focused_entry(now).map(|j| now.elements[j].r#ref)
        } else {
            None
        };
        FieldView {
            found: true,
            focused,
            value: e.value.clone(),
            cut: e.state.contains(ElementState::CUT),
            focus_elsewhere: elsewhere,
            target: Some(e.r#ref),
        }
    }

    pub fn check(&self, now: &Rendered, navigated: bool) -> Verdict {
        if let Some(u) = self.came_up_instead(now) {
            return Verdict::Failed(u);
        }
        self.verdict(&self.view(now), self.secure_on(now), navigated)
    }

    /// Whether the field holds the text, wherever the focus is: a fill writes several fields and leaves it on the last.
    pub fn holds(&self, now: &Rendered) -> bool {
        let view = FieldView {
            focus_elsewhere: None,
            ..self.view(now)
        };
        self.came_up_instead(now).is_none() && self.judge(&view, self.secure_on(now)).is_none()
    }

    fn secure_on(&self, now: &Rendered) -> bool {
        self.secure
            || self.field.and_then(|r| now.index_of(r)).is_some_and(|i| {
                let e = &now.elements[i];
                e.role == Role::SecureField || e.state.contains(ElementState::PASSWORD)
            })
    }

    /// The field should hold more than the device reads back, and what it reads back is the start of that: the rest
    /// can be neither confirmed nor refuted (decision D859).
    pub fn past_the_cut(&self, now: &Rendered) -> bool {
        self.unread_rest(&self.view(now), self.secure_on(now))
    }

    fn unread_rest(&self, v: &FieldView, secure: bool) -> bool {
        let Some(value) = v
            .value
            .as_deref()
            .filter(|_| v.found && v.cut && v.focus_elsewhere.is_none())
        else {
            return false;
        };
        let want = self.wants();
        want.encode_utf16().count() > IOS_VALUE_UNITS
            && (secure || want.starts_with(value.strip_suffix('…').unwrap_or(value)))
    }

    /// What the field should hold afterwards.
    fn wants(&self) -> String {
        match &self.expect {
            Expect::Exactly(t) => t.clone(),
            Expect::Appended { before, text, .. } => format!("{before}{text}"),
        }
    }

    /// A Simulator names the app it is leaving for a moment, so keys sent as another one came up can reach that one
    /// with the app asked for just before having answered as before.
    fn came_up_instead(&self, now: &Rendered) -> Option<Unverified> {
        let want = self.app.as_deref().filter(|_| !self.submitted)?;
        let front = now.header.app.as_ref()?.id.as_str();
        (!takes_keys_of(want, front)).then(|| Unverified {
            shows: format!("{front} came to the front while this was typed"),
            hint: format!(
                "some or all of the keys may have gone into {front}; look at what both apps hold before typing again"
            ),
            wrong: true,
        })
    }

    /// `navigated`: the screen changed beyond the field. After Enter that means the text was sent somewhere, and
    /// Chrome's address bar then shows the completed URL instead of what was typed.
    fn verdict(&self, view: &FieldView, secure: bool, navigated: bool) -> Verdict {
        if self.unread_rest(view, secure) {
            return Verdict::Unknown;
        }
        match self.judge(view, secure) {
            None => Verdict::Landed,
            Some(_) if self.submitted && (!view.found || navigated) => Verdict::Unknown,
            Some(u) => Verdict::Failed(u),
        }
    }

    pub fn judge(&self, v: &FieldView, secure: bool) -> Option<Unverified> {
        let want = self.wants();
        let name = v
            .target
            .or(self.field)
            .map_or_else(|| "the field".to_string(), |r| format!("@{r}"));
        if !v.found && self.field.is_none() {
            return Some(Unverified {
                shows: "this page lists no text field".into(),
                hint: "the keys went to the app; its page below shows whether they arrived".into(),
                wrong: false,
            });
        }
        if !v.found {
            return Some(Unverified {
                shows: "no text field is on screen".into(),
                hint:
                    "the screen moved away from the field; `phonedriver snapshot` shows what is there"
                        .into(),
                wrong: false,
            });
        }
        if let Some(other) = v.focus_elsewhere {
            return Some(Unverified {
                shows: shown(&name, v.value.as_deref(), secure),
                hint: format!(
                    "focus is on @{other}, not {name}, so the text went there; tap {name} and type again"
                ),
                wrong: true,
            });
        }
        let Some(shown_text) = v.value.as_deref() else {
            let ok = matches!(&self.expect, Expect::Exactly(t) if t.is_empty());
            return (!ok).then(|| Unverified {
                shows: format!("{name} shows no text"),
                hint: "the text may not have landed (type again, or `--mode keys`), or the field does not expose its text; `phonedriver screenshot` shows what it displays".into(),
                wrong: false,
            });
        };
        let value = match shown_text.strip_suffix('…') {
            Some(read) if v.cut => read,
            _ => shown_text,
        };
        let (got, wanted) = (value.chars().count(), want.chars().count());
        if secure {
            return (got != wanted).then(|| Unverified {
                shows: format!("{name} holds {got} characters, not {wanted}"),
                hint: "the field kept a different number of characters than typed".into(),
                wrong: false,
            });
        }
        let twice = matches!(&self.expect, Expect::Appended { text, .. }
            if !text.is_empty() && value.ends_with(&text.repeat(2)) && !want.ends_with(&text.repeat(2)));
        let ok = match &self.expect {
            Expect::Exactly(t) => {
                value == t || capitalised(t, value) || self.phone_formatted(value)
            }
            Expect::Appended {
                before,
                at_end: true,
                ..
            } => {
                value == want
                    || capitalised(&want, value)
                    || (before.is_empty() && self.phone_formatted(value))
                    || (!before.is_empty() && same_phone_number(&want, value))
            }
            Expect::Appended { text, .. } => {
                (value.ends_with(text.as_str()) && !twice) || self.phone_formatted(value)
            }
        };
        if ok {
            return None;
        }
        let replaced = matches!(&self.expect, Expect::Appended { before, text, at_end: true }
            if !before.is_empty() && value == text);
        let shows = shown(&name, Some(shown_text), false);
        let typed = self.typed();
        let hint = if replaced {
            "the typing took the place of what the field held, which was likely selected; look at the field, then type the whole text into it".to_string()
        } else if twice {
            "the field holds the text twice: the app took it twice".to_string()
        } else if self.plus_left_over(value) {
            "the field kept a `+` from before, so the first digits read as a country code: clear the field (type an empty text into it), then type again".to_string()
        } else if !typed.is_empty()
            && (value.is_empty()
                || matches!(&self.expect, Expect::Appended { before, .. } if value == before))
        {
            let other = match self.mode {
                Some("keys") => "",
                _ => "; `--mode keys` types key by key",
            };
            format!(
                "the field took none of the text: it may be read-only, filter what it accepts, or not be the view that has focus{other}"
            )
        } else if !typed.is_empty() && is_prefix(value, &want) {
            format!(
                "the field kept the first {got} of {wanted} characters: it limits its length (maxLength)"
            )
        } else if !typed.is_empty() && is_subsequence(value, &want) {
            "the field dropped some characters: it accepts only some kinds (digits, for one)".into()
        } else if typed.is_empty() {
            "the field would not clear; `phonedriver snapshot` shows what it holds".into()
        } else {
            "the field holds other text than typed: it may reformat what it receives or have taken input from elsewhere".into()
        };
        let plain = |s: &str| -> String {
            s.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect()
        };
        let wrong = !value.is_empty()
            && match &self.expect {
                Expect::Exactly(t) => plain(value) != plain(t),
                Expect::Appended { at_end: true, .. } => plain(value) != plain(&want),
                Expect::Appended { text, .. } => !plain(value).ends_with(&plain(text)),
            };
        Some(Unverified { shows, hint, wrong })
    }
}

impl Verify {
    fn phone_formatted(&self, value: &str) -> bool {
        !self.plus_left_over(value) && same_phone_number(self.typed(), value)
    }

    /// The field shows a `+` that was not typed, in front of exactly the digits typed, so the first of them read as
    /// a country code. Contacts on the API 37 tablet emulator, 1 run in 3: its phone field starts as `+1`, the clear
    /// left the `+`, and `4631121` became `+46 31 121` (Sweden) and was reported as verified.
    fn plus_left_over(&self, value: &str) -> bool {
        let typed = match &self.expect {
            Expect::Exactly(t) => t.as_str(),
            Expect::Appended { text, .. } => text.as_str(),
        };
        let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
        value.contains('+') && !typed.contains('+') && digits(value) == digits(typed)
    }
}

/// Keys and touches meant for `want` are right in `front`: the same app, or the search its own search field opens: Spotlight from
/// the Home Screen, a package of its own from Android's Settings.
pub fn takes_keys_of(want: &str, front: &str) -> bool {
    want == front
        || (want == "com.apple.springboard" && front == "com.apple.Spotlight")
        || (want == "com.android.settings" && front.ends_with("android.settings.intelligence"))
}

/// `shown` is the number `typed` as an app formats it: a phone field rewrites `3710658` as `+1 371-065-8`, so the
/// digits typed are the last digits shown, behind at most a three-digit country code. A number typed with its
/// national 0 (`0622222222`) loses that 0 to a country code, so a code in front of the 0 (`+10622222222`) is a `+1`
/// the field already held and another number.
pub fn same_phone_number(typed: &str, shown: &str) -> bool {
    let phone_like = typed
        .chars()
        .all(|c| c.is_ascii_digit() || "+-(). ".contains(c));
    let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
    let national = !typed.contains('+') && typed.trim_start().starts_with('0');
    let (typed, shown) = (digits(typed), digits(shown));
    phone_like
        && typed.len() >= 4
        && shown.ends_with(&typed)
        && shown.len() <= typed.len() + if national { 0 } else { 3 }
}

fn shown(name: &str, value: Option<&str>, secure: bool) -> String {
    match value {
        _ if secure => format!("{name} is a secure field"),
        Some(v) if !v.is_empty() => format!("{name} shows {}", phonedriver_core::render::quote(v)),
        _ => format!("{name} shows nothing"),
    }
}

/// Whether the keyboard did no more to the text than start its sentences with a capital, as an iPhone's does.
fn capitalised(typed: &str, shown: &str) -> bool {
    let mut starts = true;
    let mut ended = false;
    typed.chars().count() == shown.chars().count()
        && typed.chars().zip(shown.chars()).all(|(t, s)| {
            let same = t == s || starts && t.is_lowercase() && t.to_uppercase().eq([s]);
            starts = t == '\n' || t.is_whitespace() && (ended || starts);
            ended = matches!(t, '.' | '!' | '?');
            same
        })
}

fn is_prefix(value: &str, want: &str) -> bool {
    !value.is_empty() && value.len() < want.len() && want.starts_with(value)
}

fn is_subsequence(value: &str, want: &str) -> bool {
    let mut it = want.chars();
    !value.is_empty() && value.chars().all(|c| it.any(|w| w == c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verify(expect: Expect) -> Verify {
        Verify {
            field: Some(Ref(5)),
            expect,
            secure: false,
            mode: Some("paste"),
            submitted: false,
            app: None,
        }
    }

    fn view(value: Option<&str>) -> FieldView {
        FieldView {
            found: true,
            focused: true,
            value: value.map(str::to_string),
            cut: false,
            focus_elsewhere: None,
            target: Some(Ref(5)),
        }
    }

    fn exactly(t: &str) -> Verify {
        verify(Expect::Exactly(t.into()))
    }

    #[test]
    fn an_append_must_read_as_what_was_there_and_then_the_text() {
        let added = |before: &str, text: &str, at_end: bool| {
            verify(Expect::Appended {
                before: before.into(),
                text: text.into(),
                at_end,
            })
        };
        let bad = added("127.0.0.1/q", "QQ", true)
            .judge(&view(Some("QQ")), false)
            .unwrap();
        assert!(bad.wrong && bad.hint.contains("selected"), "{bad:?}");
        let mid = added("ab", "cd", true).judge(&view(Some("xcd")), false);
        assert!(mid.is_some_and(|u| u.wrong));
        assert_eq!(
            added("old", "QQ", false).judge(&view(Some("QQ")), false),
            None
        );
        let formatted = added("(555) 12", "34", true);
        assert_eq!(formatted.judge(&view(Some("555-1234")), false), None);
        let replaced = added("5551212", "9999", true);
        assert!(replaced.judge(&view(Some("9999")), false).is_some());
        assert_eq!(
            added("", "3710658", true).judge(&view(Some("+1 371-065-8")), false),
            None
        );
    }

    #[test]
    fn a_secure_field_is_compared_by_length_and_never_shown() {
        let v = exactly("hunter2");
        assert_eq!(v.judge(&view(Some("•••••••")), true), None);
        let bad = v.judge(&view(Some("••")), true).unwrap();
        assert!(
            !bad.shows.contains("hunter2") && bad.shows.contains("2 characters"),
            "{}",
            bad.shows
        );
    }

    #[test]
    fn a_submit_that_moved_the_screen_is_unknown_not_failed() {
        let mut v = exactly("en.wikipedia.org");
        v.submitted = true;
        let completed = view(Some("https://en.wikipedia.org/wiki/Main_Page"));
        assert_eq!(v.verdict(&completed, false, true), Verdict::Unknown);
        assert!(matches!(
            v.verdict(&completed, false, false),
            Verdict::Failed(_)
        ));
        assert_eq!(
            v.verdict(&view(Some("en.wikipedia.org")), false, true),
            Verdict::Landed
        );
        assert_eq!(
            v.verdict(&FieldView::default(), false, false),
            Verdict::Unknown
        );
        v.submitted = false;
        assert!(matches!(
            v.verdict(&completed, false, true),
            Verdict::Failed(_)
        ));
    }

    #[test]
    fn a_phone_field_that_formats_the_digits_is_verified_and_a_wrong_digit_is_not() {
        let v = verify(Expect::Exactly("3710658".into()));
        let shows = |value: &str| FieldView {
            found: true,
            focused: true,
            value: Some(value.into()),
            cut: false,
            focus_elsewhere: None,
            target: Some(Ref(5)),
        };
        assert!(v.judge(&shows("+1 371-065-8"), false).is_none());
        assert!(v.judge(&shows("+1 371-065-9"), false).is_some());
        assert!(v.judge(&shows("+1 371"), false).is_some());
        let word = verify(Expect::Exactly("hello".into()));
        assert!(word.judge(&shows("h-e-l-l-o"), false).is_some());
    }
}
