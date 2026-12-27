//! `tap` with `select`: opens a date or time picker, sets it, reads the value back from the picker and confirms
//! (decisions D122 and D125). Each kind below was set and read back on the API 37 emulator against the testbed's
//! event log (`docs/spikes/pickers.md`); a picker of another kind is refused with what is on screen, and nothing
//! is confirmed. No word of a language is in this file: months and the halves of the day are named by the device
//! (`Device::calendar_names`), and the controls are found by their ids or by where they are.

use phonedriver_core::calendar::{CalendarNames, digit, fold};

use super::observe::{field_focused, keyboard_up, screen_against_last};
use super::*;
use crate::wire::PathPoint;

/// A calendar is stepped a month at a time, and each step is a tap that settles. A date further away than a year
/// goes through the picker's list of years first; this bounds the steps when a picker has no such list.
const MONTH_STEPS: i32 = 36;

/// How many pages of a list of years are scrolled before giving up (the platform's list holds 1900 to 2100, eight
/// to a page).
const YEAR_PAGES: usize = 60;

/// How often a wheel's column or a clock's minute is set again when the picker does not show it after the first
/// time. Observed on the API 37 emulator: the first text typed into a wheel after its dialog opened did not land
/// (`@e51 shows "Jan"` for `Dec`), and the second did.
const TRIES: usize = 3;

/// A wheel of an iPhone's picker moves to the row that is tapped: one, two or three rows away from its middle,
/// this far above or below it. The wheel is a drum, so the rows further out are closer together (iOS 26.5
/// Simulator: taps 32, 59 and 79 points above the middle of the year wheel took 2026 to 2025, 2023 and 2020; a tap
/// 34 points under the middle of the day wheel took 15 to 16).
const ROWS: [f32; 3] = [34.0, 59.0, 79.0];

/// How many such taps a picker gets before it is given up on: a minute is at most 30 away, a year can be further.
const WHEEL_STEPS: usize = 150;

/// A wheel further from its value than a tap reaches is dragged: it turns a row for about this many points of a
/// drag that starts `DRAG_START` from its middle and slows to a stop before it lifts (iOS 26.5 Simulator: 150, 250,
/// 400 and 550 points turned the year wheel 3 to 4, 6 to 7, 11 and 14 rows, each in about 0.7 s). A drag that ends
/// at speed flings the wheel on, 10 rows for 160 points, and one that starts near the edge of the wheel's frame
/// scrolls the form instead.
const ROW_DRAG: f32 = 38.0;
const DRAG_START: f32 = 60.0;
const DRAG_MS: u32 = 400;
/// How close to the top or the bottom of the screen a drag on a wheel may end.
const DRAG_EDGE: f32 = 20.0;

/// How long after an iPhone's wheels first show the value they are read again before it is taken. A read can catch a
/// wheel on a row it is passing: `set Alarm=09:00` answered `✓` while the testbed logged 08:00, 1 of 40 sets on the
/// iOS 26.5 Simulator.
pub(super) const WHEEL_STOP_WAIT: Duration = Duration::from_millis(300);

/// A column of a picker with wheels as `turn` moves it.
#[derive(Debug, Clone, Copy)]
struct Column {
    at: Ref,
    typed: bool,
    middle: Point,
    /// How many rows from its middle a tap reaches (`ROWS`).
    reach: u32,
    /// The bottom of the screen.
    bottom: f32,
}

fn wheel_column(now: &Rendered, e: &Element) -> Column {
    let reach = ROWS
        .iter()
        .take_while(|r| **r + ROWS[0] / 2.0 <= e.bounds.h / 2.0)
        .count()
        .max(1) as u32;
    Column {
        at: e.r#ref,
        typed: e.role == Role::TextField,
        middle: e.bounds.center(),
        reach,
        bottom: now
            .header
            .device
            .as_ref()
            .map_or(e.bounds.y + e.bounds.h, |d| d.screen.h),
    }
}

/// A drag that turns the wheel `rows` the way `forward` says, as far as the screen leaves room for.
fn wheel_drag(c: Column, forward: bool, rows: u32) -> Action {
    let from = c.middle.y + if forward { DRAG_START } else { -DRAG_START };
    let room = if forward {
        from - DRAG_EDGE
    } else {
        c.bottom - DRAG_EDGE - from
    };
    let length = (rows as f32 * ROW_DRAG).min(room.max(0.0));
    let to = if forward {
        from - length
    } else {
        from + length
    };
    let x = c.middle.x;
    Action::Gesture {
        fingers: vec![eased(Point { x, y: from }, Point { x, y: to })],
    }
}

/// A drag that slows to a stop before it lifts, so what it drags does not run on after the finger: a wheel or an
/// iOS 26 slider flings on by as fast as the finger was moving (D212, D213).
pub(super) fn eased(from: Point, to: Point) -> Vec<PathPoint> {
    let n = 30u32;
    let mut path: Vec<PathPoint> = (0..=n)
        .map(|i| {
            let k = 1.0 - (1.0 - i as f32 / n as f32).powi(3);
            PathPoint {
                x: from.x + (to.x - from.x) * k,
                y: from.y + (to.y - from.y) * k,
                t_ms: DRAG_MS * i / n,
            }
        })
        .collect();
    path.push(PathPoint {
        x: to.x,
        y: to.y,
        t_ms: DRAG_MS + 60,
    });
    path
}

/// What `select` asks for: `2026-12-18` or `19:45`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Date { year: i32, month: u32, day: u32 },
    Time { hour: u32, minute: u32 },
}

impl Want {
    pub fn parse(text: &str) -> Result<Want, String> {
        let bad =
            || "`select` is a date as `2026-12-18` or a time as `19:45` (24-hour)".to_string();
        let numbers =
            |sep: char| -> Option<Vec<u32>> { text.split(sep).map(|n| n.parse().ok()).collect() };
        if let Some(n) = numbers('-').filter(|n| n.len() == 3) {
            let (year, month, day) = (n[0] as i32, n[1], n[2]);
            let long = matches!(month, 1 | 3 | 5 | 7 | 8 | 10 | 12);
            let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
            let days = match month {
                2 if leap => 29,
                2 => 28,
                _ if long => 31,
                _ => 30,
            };
            if !(1..=12).contains(&month) || !(1..=days).contains(&day) || text.len() != 10 {
                return Err(bad());
            }
            return Ok(Want::Date { year, month, day });
        }
        match numbers(':').filter(|n| n.len() == 2) {
            Some(n) if n[0] < 24 && n[1] < 60 => Ok(Want::Time {
                hour: n[0],
                minute: n[1],
            }),
            _ => as_said(text).ok_or_else(bad),
        }
    }
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// Whether a text a form shows is a date, or a time, as `want` is: `December 23 (Wed)` for a date, with no year.
pub(super) fn is_such(want: Want, text: &str) -> bool {
    let said = Want::parse(text.trim());
    match want {
        Want::Time { .. } => matches!(said, Ok(Want::Time { .. })),
        Want::Date { .. } => {
            let words = fold(text);
            let mut words = words
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty());
            matches!(said, Ok(Want::Date { .. }))
                || words.clone().count() <= 5
                    && words
                        .clone()
                        .any(|w| w.parse().is_ok_and(|d: u32| (1..=31).contains(&d)))
                    && words
                        .any(|w| w.len() >= 3 && MONTHS.contains(&w.get(..3).unwrap_or_default()))
        }
    }
}

/// The button that confirms a picker of `want`'s kind that is open, with nothing else on screen to set.
pub(super) fn open_picker(now: &Rendered, want: Want) -> Option<Ref> {
    // Compose draws its date picker in a window as wide as the screen, which no header calls a dialog.
    let compose = now
        .elements
        .iter()
        .any(|e| texts(e).any(|t| fold(t).starts_with("switch to text input mode")));
    let there = match want {
        Want::Time { .. } => {
            now.elements.iter().any(|e| {
                matches!(id(e), "toggle_mode" | "material_timepicker_mode_button")
                    || texts(e).any(|t| {
                        let t = fold(t);
                        t.starts_with("switch to text input mode")
                            || t.starts_with("switch to clock mode")
                    })
            }) || matches!(wheels(now, None).len(), 2 | 3)
                || face(now).is_some()
                || dial(now).is_some()
        }
        Want::Date { .. } => {
            now.elements.iter().any(|e| {
                matches!(
                    id(e),
                    "date_picker_header_date" | "mtrl_picker_header_toggle"
                )
            }) || wheels(now, None).len() == 3
                || compose && face(now).is_none() && dial(now).is_none()
        }
    };
    confirm(now, None)
        .filter(|_| there && (compose || now.dialog_in_front()))
        .map(|e| e.r#ref)
}

/// The kind of picker that is open, and a value it takes.
pub(super) fn open_kind(now: &Rendered) -> Option<(&'static str, &'static str)> {
    let (time, date) = (
        Want::Time { hour: 0, minute: 0 },
        Want::Date {
            year: 2027,
            month: 1,
            day: 1,
        },
    );
    if open_picker(now, date).is_some() {
        return Some(("Date", "2027-01-14"));
    }
    let year = |e: &&Element| {
        e.value
            .as_deref()
            .is_some_and(|v| matches!(numbers(v).as_slice(), [(_, 4)]))
    };
    let wheels = wheels(now, None);
    if wheels.len() == 2 && wheels.iter().any(year) {
        return confirm(now, None).map(|_| ("Month", "May 2027"));
    }
    open_picker(now, time).map(|_| ("Time", "14:05"))
}

/// A date or a time as people write it: `2:00 PM`, `7 am`, `January 14, 2027`, `14 Jan 2027`.
fn as_said(text: &str) -> Option<Want> {
    let text = text.trim().to_lowercase();
    let half = [("am", 0), ("a.m.", 0), ("pm", 12), ("p.m.", 12)]
        .iter()
        .find_map(|(end, add)| Some((text.strip_suffix(end)?.trim(), *add)));
    if let Some((clock, add)) = half {
        let (hour, minute) = clock.split_once(':').unwrap_or((clock, "0"));
        let (hour, minute): (u32, u32) = (hour.parse().ok()?, minute.parse().ok()?);
        return ((1..=12).contains(&hour) && minute < 60).then_some(Want::Time {
            hour: hour % 12 + add,
            minute,
        });
    }
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let [a, b, year] = words[..] else {
        return None;
    };
    let (month, day) = if a.parse::<u32>().is_ok() {
        (b, a)
    } else {
        (a, b)
    };
    let month = MONTHS.iter().position(|m| month.starts_with(m))? + 1;
    let day: u32 = day.trim_end_matches(char::is_alphabetic).parse().ok()?;
    let year: u32 = year.parse().ok().filter(|y| (1900..2200).contains(y))?;
    Want::parse(&format!("{year:04}-{month:02}-{day:02}")).ok()
}

/// A month and its year, or a day with a time, as a web page's `month` and `datetime-local` fields take them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Moment {
    date: (i32, u32, Option<u32>),
    time: Option<(u32, u32)>,
}

impl Moment {
    /// The day and the time apart, as a form that has a control for each takes them.
    pub(super) fn parts(self) -> Option<[Want; 2]> {
        let ((year, month, Some(day)), Some((hour, minute))) = (self.date, self.time) else {
            return None;
        };
        Some([Want::Date { year, month, day }, Want::Time { hour, minute }])
    }

    /// `28 Dec 2026 16:30`, `2026-12-28T16:30`, `May 2027`, `2027-05`.
    pub(super) fn parse(text: &str) -> Option<Moment> {
        let text = text.trim();
        let whole = text.split([' ', 'T', ',']).enumerate();
        let cuts = whole.scan(0, |at, (_, part)| {
            let cut = *at;
            *at += part.len() + 1;
            Some(cut)
        });
        for cut in cuts.skip(1) {
            let sides = (text[..cut - 1].trim(), text[cut..].trim());
            for (date, time) in [sides, (sides.1, sides.0)] {
                let date = date.trim_end_matches([',', ' ']).trim_end_matches(" at");
                if let (Ok(Want::Date { year, month, day }), Ok(Want::Time { hour, minute })) =
                    (Want::parse(date), Want::parse(time))
                {
                    return Some(Moment {
                        date: (year, month, Some(day)),
                        time: Some((hour, minute)),
                    });
                }
            }
        }
        let first = match text.split_once('-') {
            Some(_) => Want::parse(&format!("{text}-01")),
            None => Want::parse(&format!("1 {text}")),
        };
        match first {
            Ok(Want::Date { year, month, .. }) => Some(Moment {
                date: (year, month, None),
                time: None,
            }),
            _ => None,
        }
    }
}

impl std::fmt::Display for Want {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Want::Date { year, month, day } => write!(f, "{year:04}-{month:02}-{day:02}"),
            Want::Time { hour, minute } => write!(f, "{hour:02}:{minute:02}"),
        }
    }
}

/// The runs of digits in a text, of any script, each with how many digits it has.
fn numbers(text: &str) -> Vec<(u32, usize)> {
    let mut all = Vec::new();
    let mut run: Option<(u32, usize)> = None;
    for c in text.chars() {
        match (digit(c), run) {
            (Some(d), Some((n, len))) => {
                run = Some((n.saturating_mul(10).saturating_add(d), len + 1))
            }
            (Some(d), None) => run = Some((d, 1)),
            (None, Some(done)) => {
                all.push(done);
                run = None;
            }
            (None, None) => {}
        }
    }
    all.extend(run);
    all
}

/// The one number a text holds, when it holds exactly one.
fn number(text: &str) -> Option<u32> {
    match numbers(text).as_slice() {
        [(n, _)] => Some(*n),
        _ => None,
    }
}

/// What a text says of a date: `18 December 2026`, `Friday, December 18, 2026`, `2026年12月18日`,
/// `١٨ ديسمبر ٢٠٢٦` name a day; `Thursday, January 15` (Material Components) names one without its year;
/// `January 2026` names a month.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Said {
    year: Option<i32>,
    month: u32,
    day: Option<u32>,
}

fn said(text: &str, names: &CalendarNames) -> Option<Said> {
    let text = fold(text);
    let mut found: Option<(usize, usize, u32)> = None;
    let mut tie = false;
    for (month, forms) in names.months.iter().enumerate() {
        for form in forms {
            let form = fold(form);
            if form.is_empty() {
                continue;
            }
            for (at, _) in text.match_indices(&form) {
                let before = text[..at].chars().next_back();
                let after = text[at + form.len()..].chars().next();
                let first = form.chars().next().is_some_and(|c| c.is_ascii_digit());
                let last = form.chars().next_back().is_some_and(|c| c.is_ascii_digit());
                // `1月` is in `11月`, and `mar` is in `market`.
                let joined = |edge: Option<char>, digits: bool| {
                    edge.is_some_and(|c| {
                        if digits {
                            c.is_ascii_digit()
                        } else {
                            c.is_alphabetic()
                        }
                    })
                };
                if joined(before, first) || joined(after, last) {
                    continue;
                }
                match found {
                    Some((_, len, m)) if len == form.len() && m != month as u32 + 1 => tie = true,
                    Some((_, len, _)) if len >= form.len() => {}
                    _ => {
                        found = Some((at, form.len(), month as u32 + 1));
                        tie = false;
                    }
                }
            }
        }
    }
    let (at, len, month) = found.filter(|_| !tie)?;
    let rest = format!("{} {}", &text[..at], &text[at + len..]);
    let (mut year, mut day) = (None, None);
    for (n, digits) in numbers(&rest) {
        match digits {
            4 if year.is_none() => year = Some(n as i32),
            1 | 2 if day.is_none() && (1..=31).contains(&n) => day = Some(n),
            // Flutter's calendar names a day with its number first: `18, Wednesday, November 18, 2026` (D279).
            1 | 2 if day == Some(n) => {}
            _ => return None,
        }
    }
    Some(Said { year, month, day })
}

/// Whether a button's text says the date or time asked: `None` when the text does not name one in words this
/// device's names can read.
pub(super) fn shows(want: Want, text: &str, names: Option<&CalendarNames>) -> Option<bool> {
    if let Ok(said) = Want::parse(text.trim()) {
        return Some(said == want);
    }
    match want {
        Want::Date { year, month, day } => {
            let said = said(text, names?)?;
            Some((said.year?, said.month, said.day?) == (year, month, day))
        }
        Want::Time { hour, minute } => {
            let found = numbers(text);
            let [(h, _), (m, 2)] = found.as_slice() else {
                return None;
            };
            let half =
                names.and_then(|n| fold(text).split_whitespace().find_map(|w| n.half_named(w)));
            let hour24 = match half {
                Some(true) => h % 12 + 12,
                Some(false) => h % 12,
                None => *h,
            };
            Some(hour24 == hour && *m == minute)
        }
    }
}

fn texts(e: &Element) -> impl Iterator<Item = &str> {
    [e.label.as_deref(), e.value.as_deref()]
        .into_iter()
        .flatten()
}

fn says(e: &Element, text: &str) -> bool {
    texts(e).any(|t| t.eq_ignore_ascii_case(text))
}

/// The name of an element's id without its package: `next` of `android:id/next`.
fn id(e: &Element) -> &str {
    e.id.as_deref()
        .map_or("", |id| id.rsplit('/').next().unwrap_or(id))
}

fn chosen(e: &Element) -> bool {
    e.state
        .intersects(ElementState::SELECTED | ElementState::CHECKED)
}

fn taps(e: &Element) -> bool {
    e.actions.contains(Actions::TAP)
}

fn inside(outer: &Rect, at: Point) -> bool {
    (outer.x..outer.x + outer.w).contains(&at.x) && (outer.y..outer.y + outer.h).contains(&at.y)
}

fn inside_height(outer: &Rect, at: Point) -> bool {
    (outer.y - outer.h..=outer.y + 2.0 * outer.h).contains(&at.y)
}

fn at(now: &Rendered, place: Point) -> Option<&Element> {
    now.elements.iter().find(|e| {
        let c = e.bounds.center();
        taps(e) && (c.x - place.x).abs() < 1.5 && (c.y - place.y).abs() < 1.5
    })
}

/// Whether the wheels were not read and nothing was turned yet.
pub(super) fn unread(e: &Error) -> bool {
    matches!(e, Error::NotPicked { detail, .. } if detail.contains("wheels on screen are not"))
}

/// Why wheels were not set, with what they show when they were already moved: an iPhone's wheels take each value
/// as it is set, with nothing to confirm.
fn unreadable(now: &Rendered, scope: Option<Rect>, kind: &str, moved: bool) -> Error {
    let parts = match kind {
        "date" => "a year, a month the device names and a day",
        _ => "an hour, a minute and the halves of the day as the device names them",
    };
    if !moved {
        return not_picked(format!("the {kind} wheels on screen are not {parts}"));
    }
    let shows: Vec<&str> = wheels(now, scope)
        .iter()
        .filter_map(|e| e.value.as_deref())
        .collect();
    not_picked(format!(
        "the {kind} wheels stopped reading as {parts} after they were moved, and are left at {}",
        shows.join(" ")
    ))
}

fn not_picked(detail: impl Into<String>) -> Error {
    Error::NotPicked {
        detail: detail.into(),
        changed: false,
        screen: None,
    }
}

fn readings(now: &Rendered, scope: Option<Rect>) -> Vec<String> {
    wheels(now, scope)
        .iter()
        .filter_map(|e| e.value.clone())
        .collect()
}

/// What a picker's refusal is held against: the screen before the call, what the wheels showed first, and where the
/// page had a button that would pass for the picker's before the picker was there.
struct Opening {
    before: Option<Rendered>,
    wheels: Vec<String>,
    page_button: Option<Rect>,
}

/// The columns of a picker with wheels, left to right: on Android the text field each `NumberPicker` has
/// (`android:id/numberpicker_input`), on an iPhone the picker wheels themselves. When the element that was tapped
/// holds wheels they are the ones meant (a form with two inline pickers); else every wheel on screen is.
fn wheels(now: &Rendered, scope: Option<Rect>) -> Vec<&Element> {
    let bottom = now.header.device.as_ref().map(|d| d.screen.h);
    let all: Vec<&Element> = now
        .elements
        .iter()
        .filter(|e| {
            let field = e.role == Role::TextField && id(e) == "numberpicker_input";
            // A wheel at the end of a form shows only what the screen holds of it: 97 points of 291 on the test
            // iPhone, under its tab bar.
            let cut = bottom.is_some_and(|b| e.bounds.y + e.bounds.h >= b - 1.0);
            let wheel = e.role == Role::Slider
                && e.value.is_some()
                && (e.bounds.h > 100.0 || cut && e.bounds.h > 40.0)
                && e.bounds.h > e.bounds.w;
            field || wheel
        })
        .collect();
    let within: Vec<&Element> = all
        .iter()
        .copied()
        .filter(|e| scope.is_some_and(|scope| inside(&scope, e.bounds.center())))
        .collect();
    let mut all = if within.is_empty() { all } else { within };
    all.sort_by(|a, b| a.bounds.x.total_cmp(&b.bounds.x));
    all
}

/// `area` narrowed to the widest strip beside the picker wheels it holds, for a scroll up or down: a finger that goes
/// down on a wheel turns it and the form does not move. `area` comes back as it was when no wheel is in it.
pub(super) fn beside_wheels(now: &Rendered, area: Rect, across: bool) -> Rect {
    if across {
        return area;
    }
    let mut blocked: Vec<(f32, f32)> = wheels(now, None)
        .iter()
        .filter(|w| {
            w.bounds.y < area.y + area.h
                && w.bounds.y + w.bounds.h > area.y
                && w.bounds.x < area.x + area.w
                && w.bounds.x + w.bounds.w > area.x
        })
        .map(|w| (w.bounds.x, w.bounds.x + w.bounds.w))
        .collect();
    if blocked.is_empty() {
        return area;
    }
    blocked.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (mut best, mut from) = ((area.x, area.x), area.x);
    for (lo, hi) in blocked {
        if lo - from > best.1 - best.0 {
            best = (from, lo);
        }
        from = from.max(hi);
    }
    if area.x + area.w - from > best.1 - best.0 {
        best = (from, area.x + area.w);
    }
    if best.1 - best.0 < 8.0 {
        return area;
    }
    Rect {
        x: best.0,
        w: best.1 - best.0,
        ..area
    }
}

/// How far the wheels must move up for every row a step taps to be clear of the keyboard and of whatever is drawn
/// over them (a tab bar that rose with the keyboard), with an x beside the wheels to drag at (a drag on a wheel turns
/// it) and the top of what covers them. Something
/// that holds a whole wheel is behind it, and so is the list the wheel scrolls in. A list that spans a whole wheel
/// without holding it is behind the wheel with all its rows: Contacts' birthday wheels float over its form in a
/// window of their own (iOS 26.5 Simulator, decision D968).
fn wheels_covered(now: &Rendered, scope: Option<Rect>) -> Option<(f32, f32, f32)> {
    let reach = ROWS[ROWS.len() - 1];
    let index = |w: &Element| now.index_of(w.r#ref);
    let mut clear = now.header.keyboard.map_or(f32::MAX, |k| k.y);
    let mut lowest = f32::MIN;
    let (mut left, mut right) = (f32::MAX, f32::MIN);
    let bottom = now.header.device.as_ref().map(|d| d.screen.h);
    for w in wheels(now, scope) {
        let Some(wi) = index(w) else { continue };
        let c = w.bounds.center();
        let r = reach.min(w.bounds.h / 2.0);
        // A wheel cut off by the bottom of the screen has its frame cut there too, so its middle is lower than the
        // frame's: the testbed's time wheels at the end of its form read 162 points of their 291.
        let cut = bottom.is_some_and(|b| w.bounds.y + w.bounds.h >= b - 1.0);
        lowest = lowest.max(if cut {
            w.bounds.y + w.bounds.h + reach
        } else {
            c.y + r
        });
        let up = |i: usize| std::iter::successors(now.parents[i], |&p| now.parents[p]);
        let (holder, row) = picker_row(now, wi);
        left = left.min(row.x);
        right = right.max(row.x + row.w);
        let behind = |j: usize| {
            up(j).any(|a| {
                let list = &now.elements[a];
                list.actions.intersects(Actions::SCROLL)
                    && list.bounds.contains(w.bounds)
                    && !up(wi).any(|b| b == a)
            })
        };
        // A `NumberPicker` draws its `Decrease` and `Increase` right against its number, a point or two over it.
        let own_button = |e: &Element| {
            let over =
                (e.bounds.y + e.bounds.h).min(w.bounds.y + w.bounds.h) - e.bounds.y.max(w.bounds.y);
            let in_its_column = (e.bounds.center().x - c.x).abs() < 2.0;
            w.role == Role::TextField && e.role == Role::Button && in_its_column && over < 4.0
        };
        for (j, e) in now.elements.iter().enumerate() {
            let on_top = e.actions.contains(Actions::TAP)
                && j != holder
                && !own_button(e)
                && !e.bounds.contains(w.bounds)
                && !behind(j)
                && !up(j).any(|a| a == holder)
                && (e.bounds.x..=e.bounds.x + e.bounds.w).contains(&c.x)
                && e.bounds.y < c.y + r
                && e.bounds.y + e.bounds.h > c.y - r;
            if on_top {
                clear = clear.min(e.bounds.y);
            }
        }
    }
    let screen = now.header.device.as_ref().map_or(right, |d| d.screen.w);
    let x = if left > 16.0 {
        left / 2.0
    } else {
        (right + screen) / 2.0
    };
    let lift = lowest + 8.0 - clear;
    (lowest > f32::MIN && lift > 0.0).then_some((lift, x, clear))
}

/// How long past the settle a reply waits for picker wheels to come to rest (decision D303).
pub(super) const WHEEL_REST_WAIT: Duration = Duration::from_millis(1000);

/// The values of the picker wheels in `tree`, left to right, and the box around them: what `wheels` finds, on a tree
/// not yet rendered. A wheel snaps to its row after the finger lifts, drawing for about 220 ms with less change than
/// the settle counts (at most 4,032 of 4,096 pt², iPhone 17 Pro Simulator, iOS 26.5), so the screen goes quiet while
/// the wheel still moves.
fn wheel_values(tree: &RawTree) -> Option<(Vec<(i32, &str)>, Rect)> {
    let wheels: Vec<&phonedriver_core::raw::RawNode> = tree
        .nodes
        .iter()
        .filter(|n| {
            n.role == Role::Slider
                && n.value.is_some()
                && n.bounds.h > 100.0
                && n.bounds.h > n.bounds.w
        })
        .collect();
    let around = wheels.iter().map(|n| n.bounds).reduce(|a, b| a.union(b))?;
    let mut values: Vec<(i32, &str)> = wheels
        .iter()
        .map(|n| {
            (
                n.bounds.x.round() as i32,
                n.value.as_deref().unwrap_or_default(),
            )
        })
        .collect();
    values.sort();
    Some((values, around))
}

/// Whether the newest of `reads` holds picker wheels that are not at rest: at rest is two reads begun `READ_LAG` after
/// the last frame that drew over them (`drawn_over` of the box around them) agreeing on what they show.
pub(super) fn wheels_moving(reads: &[Read], drawn_over: impl Fn(Rect) -> Option<Duration>) -> bool {
    let Some((_, around)) = reads.last().and_then(|r| wheel_values(&r.tree)) else {
        return false;
    };
    let over = drawn_over(around);
    let after: Vec<&Read> = reads
        .iter()
        .filter(|r| over.is_none_or(|over| r.at >= over + READ_LAG))
        .collect();
    let [.., a, b] = after.as_slice() else {
        return true;
    };
    wheel_values(&a.tree).map(|w| w.0) != wheel_values(&b.tree).map(|w| w.0)
}

/// The list wheel `wi` scrolls in, and the bounds of the row inside it that holds the wheel's picker. A drag anywhere
/// on the picker turns its nearest wheel: one beside the time wheels in the testbed's form row moved the hour two rows
/// (iOS 26.5 Simulator), so a drag that must not turn them goes beside that row.
fn picker_row(now: &Rendered, wi: usize) -> (usize, Rect) {
    let up = |i: usize| std::iter::successors(now.parents[i], |&p| now.parents[p]);
    let holder = up(wi)
        .find(|&a| {
            let p = &now.elements[a];
            p.role == Role::List || p.actions.intersects(Actions::SCROLL)
        })
        .unwrap_or(wi);
    let row = up(wi)
        .take_while(|&a| a != holder)
        .last()
        .filter(|_| holder != wi)
        .map_or(now.elements[wi].bounds, |a| now.elements[a].bounds);
    (holder, row)
}

/// The rows that hold picker wheels on `now`.
pub(super) fn picker_rows(now: &Rendered) -> Vec<Rect> {
    wheels(now, None)
        .into_iter()
        .filter_map(|w| Some(picker_row(now, now.index_of(w.r#ref)?).1))
        .collect()
}

/// The date the wheels inside `scope` show as `2026-01-15`, when one wheel names a month, one shows a year and one a
/// day: a date picker with wheels inline in a form has no value of its own to read.
pub(super) fn wheels_show(now: &Rendered, scope: Rect, names: &CalendarNames) -> Option<String> {
    if let Some(time) = time_wheels_show(now, scope, names) {
        return Some(time);
    }
    let (mut year, mut month, mut day) = (None, None, None);
    for wheel in wheels(now, Some(scope)) {
        if !inside(&scope, wheel.bounds.center()) {
            return None;
        }
        let value = wheel.value.as_deref().unwrap_or_default();
        let named = names
            .months
            .iter()
            .position(|forms| forms.iter().any(|f| fold(f) == fold(value)));
        let slot = match (named, numbers(value).as_slice()) {
            (Some(m), _) => (&mut month, m as u32 + 1),
            (None, [(n, 4)]) => (&mut year, *n),
            (None, [(n, 1 | 2)]) => (&mut day, *n),
            _ => return None,
        };
        if slot.0.replace(slot.1).is_some() {
            return None;
        }
    }
    Some(format!("{:04}-{:02}-{:02}", year?, month?, day?))
}

/// An hour wheel then a minute wheel (and the half of the day's), each showing a number, read as `HH:MM`.
fn time_wheels_show(now: &Rendered, scope: Rect, names: &CalendarNames) -> Option<String> {
    let wheels = wheels(now, Some(scope));
    if !(2..=3).contains(&wheels.len()) || wheels.iter().any(|w| !inside(&scope, w.bounds.center()))
    {
        return None;
    }
    let value = |w: &Element| w.value.clone().unwrap_or_default();
    let named = |text: &str| {
        names
            .months
            .iter()
            .any(|forms| forms.iter().any(|f| fold(f) == fold(text)))
    };
    if wheels.iter().any(|w| named(&value(w))) {
        return None;
    }
    let one = |w: &Element| match numbers(&value(w)).as_slice() {
        [(n, 1 | 2)] => Some(*n),
        _ => None,
    };
    let (hour, minute) = (one(wheels[0])?, one(wheels[1])?);
    if minute > 59 {
        return None;
    }
    let hour24 = match wheels.get(2) {
        Some(w) => {
            let pm = fold(&value(w))
                .split_whitespace()
                .find_map(|x| names.half_named(x))?;
            hour % 12 + if pm { 12 } else { 0 }
        }
        None => hour,
    };
    (hour24 < 24).then(|| format!("{hour24:02}:{minute:02}"))
}

fn fields(now: &Rendered) -> Vec<&Element> {
    now.elements
        .iter()
        .filter(|e| e.role == Role::TextField && id(e) != "numberpicker_input")
        .collect()
}

/// Which half of the day an element stands for: `Some(true)` is the second.
fn half(e: &Element, names: Option<&CalendarNames>) -> Option<bool> {
    match id(e) {
        "am_label" | "material_clock_period_am_button" => return Some(false),
        "pm_label" | "material_clock_period_pm_button" => return Some(true),
        _ => {}
    }
    texts(e).find_map(|t| names?.half_named(t))
}

/// The other of two halves of the day when only `one` is in the device's words: Compose in German shows `AM`
/// beside `Nachmittags` where the device says `PM`, 48 by 40 points over 48 by 48 (API 37 emulator). It is the
/// one checkable element in the same column or row that touches `one`.
fn beside<'a>(now: &'a Rendered, one: &Element) -> Option<&'a Element> {
    let touches = |a: (f32, f32), b: (f32, f32)| {
        (a.0 + a.1 - b.0).abs() < 3.0 || (b.0 + b.1 - a.0).abs() < 3.0
    };
    let same = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 3.0 && (a.1 - b.1).abs() < 3.0;
    let mut others = now.elements.iter().filter(|e| {
        let (a, b) = (e.bounds, one.bounds);
        let column = same((a.x, a.w), (b.x, b.w)) && touches((a.y, a.h), (b.y, b.h));
        let row = same((a.y, a.h), (b.y, b.h)) && touches((a.x, a.w), (b.x, b.w));
        e.r#ref != one.r#ref
            && taps(e)
            && e.state.contains(ElementState::CHECKABLE)
            && (column || row)
    });
    let other = others.next()?;
    others.next().is_none().then_some(other)
}

/// The days a calendar shows, each with its date, and what else on the screen says a whole date (the heading that
/// names the selection).
struct Calendar<'a> {
    cells: Vec<(&'a Element, (i32, u32, u32))>,
    shown: (i32, u32),
    heads: Vec<(i32, u32, u32)>,
    top: f32,
    height: f32,
}

fn calendar<'a>(now: &'a Rendered, screen: Rect, names: &CalendarNames) -> Option<Calendar<'a>> {
    let all: Vec<(&Element, Said)> = now
        .elements
        .iter()
        .filter(|e| inside(&screen, e.bounds.center()))
        .filter_map(|e| texts(e).find_map(|t| said(t, names)).map(|said| (e, said)))
        .collect();
    let days: Vec<&(&Element, Said)> = all.iter().filter(|(_, said)| said.day.is_some()).collect();
    // A day cell is one of many of one size. Compose heads its calendar with `Current selection: Thursday,
    // January 15, 2026`, which read as the first day cell and was tapped in place of the day (API 37 emulator).
    let mut widths: Vec<f32> = days.iter().map(|(e, _)| e.bounds.w).collect();
    let mut heights: Vec<f32> = days.iter().map(|(e, _)| e.bounds.h).collect();
    widths.sort_by(f32::total_cmp);
    heights.sort_by(f32::total_cmp);
    let (w, h) = (
        *widths.get(widths.len() / 2)?,
        *heights.get(heights.len() / 2)?,
    );
    let cell = |e: &Element| (e.bounds.w - w).abs() <= 3.0 && (e.bounds.h - h).abs() <= 3.0;
    let month_year = |month: u32| {
        all.iter()
            .filter(|(e, _)| !cell(e))
            .find_map(|(_, said)| (said.month == month).then_some(said.year).flatten())
    };
    let cells: Vec<(&Element, (i32, u32, u32))> = days
        .iter()
        .filter(|(e, _)| cell(e))
        .filter_map(|(e, said)| {
            Some((
                *e,
                (
                    said.year.or_else(|| month_year(said.month))?,
                    said.month,
                    said.day?,
                ),
            ))
        })
        .collect();
    if cells.len() < 7 {
        return None;
    }
    let heads = all
        .iter()
        .filter(|(e, _)| !cell(e))
        .filter_map(|(_, said)| Some((said.year?, said.month, said.day?)))
        .collect();
    let first = cells[0].1;
    Some(Calendar {
        top: cells
            .iter()
            .map(|(e, _)| e.bounds.y)
            .fold(f32::MAX, f32::min),
        height: h,
        shown: (first.0, first.1),
        heads,
        cells,
    })
}

/// The buttons that step a calendar a month, as they were found. A picker that names them by id needs no search;
/// one that does not (Compose) has them in the row above its days, and a tap on each tells which way it goes.
#[derive(Default)]
struct Steps {
    forward: Option<Point>,
    back: Option<Point>,
    tried: Vec<Point>,
    trying: Option<(Point, i32, f32)>,
}

/// The numbers round a clock face, when that is what the screen shows: the hours `1` to `12` or `0` to `23`, or
/// the minutes in fives.
struct Face<'a> {
    marks: Vec<(&'a Element, u32)>,
    minutes: bool,
    whole_day: bool,
}

fn face(now: &Rendered) -> Option<Face<'_>> {
    let mut marks: Vec<(&Element, u32)> = now
        .elements
        .iter()
        .filter(|e| taps(e) && e.role != Role::TextField)
        .filter_map(|e| Some((e, e.label.as_deref().and_then(number)?)))
        .collect();
    // The part above the face that shows the chosen hour holds a number too (`9 o'clock`, Material Components),
    // and is several marks large.
    let area = |e: &Element| e.bounds.w * e.bounds.h;
    let mut areas: Vec<f32> = marks.iter().map(|(e, _)| area(e)).collect();
    areas.sort_by(f32::total_cmp);
    let usual = *areas.get(areas.len() / 2)?;
    marks.retain(|(e, _)| area(e) <= usual * 1.6);
    let mut set: Vec<u32> = marks.iter().map(|(_, n)| *n).collect();
    set.sort_unstable();
    set.dedup();
    if set.len() != marks.len() {
        return None;
    }
    let is = |want: &mut dyn Iterator<Item = u32>| want.eq(set.iter().copied());
    let (minutes, whole_day) = if is(&mut (0..12).map(|n| n * 5)) {
        (true, false)
    } else if is(&mut (1..=12)) {
        (false, false)
    } else if is(&mut (0..24)) {
        (false, true)
    } else {
        return None;
    };
    Some(Face {
        marks,
        minutes,
        whole_day,
    })
}

impl Face<'_> {
    fn mark(&self, n: u32) -> Option<&Element> {
        self.marks.iter().find(|(_, m)| *m == n).map(|(e, _)| *e)
    }

    /// Where on the face a minute is, on the circle of its marks; `minute` may lie between two whole minutes.
    fn place(&self, minute: f32) -> Option<Point> {
        let minute = minute.rem_euclid(60.0);
        let base = (minute / 5.0).floor() as u32 * 5;
        let center = |n: u32| self.mark(n % 60).map(|e| e.bounds.center());
        let (a, b) = (center(base)?, center(base + 5)?);
        let count = self.marks.len() as f32;
        let middle = Point {
            x: self
                .marks
                .iter()
                .map(|(e, _)| e.bounds.center().x)
                .sum::<f32>()
                / count,
            y: self
                .marks
                .iter()
                .map(|(e, _)| e.bounds.center().y)
                .sum::<f32>()
                / count,
        };
        let angle = |p: Point| (p.y - middle.y).atan2(p.x - middle.x);
        let radius = |p: Point| (p.x - middle.x).hypot(p.y - middle.y);
        let mut turn = angle(b) - angle(a);
        if turn > std::f32::consts::PI {
            turn -= 2.0 * std::f32::consts::PI;
        } else if turn < -std::f32::consts::PI {
            turn += 2.0 * std::f32::consts::PI;
        }
        let part = (minute - base as f32) / 5.0;
        let (angle, radius) = (angle(a) + turn * part, (radius(a) + radius(b)) / 2.0);
        Some(Point {
            x: middle.x + radius * angle.cos(),
            y: middle.y + radius * angle.sin(),
        })
    }
}

/// A clock face that draws its numbers itself and says only what it is set to: `Hours circular slider: 8`, the picker
/// many apps carried over from Android 4 (Loop Habit Tracker). `true` with the minutes on it.
struct Dial<'a> {
    on: &'a Element,
    minutes: bool,
    shows: u32,
}

fn dial(now: &Rendered) -> Option<Dial<'_>> {
    now.elements.iter().find_map(|on| {
        let (what, shows) = on.label.as_deref()?.split_once(" circular slider: ")?;
        Some(Dial {
            on,
            minutes: what == "Minutes",
            shows: shows.trim().parse().ok()?,
        })
    })
}

impl Dial<'_> {
    /// Where on its ring a part of a whole turn is. `inner` is the second ring of a day of 24 hours. The face with AM
    /// and PM under it sits half their size higher.
    fn place(&self, turn: f32, inner: bool, halves: bool) -> Target {
        let b = self.on.bounds;
        let size = b.w.min(b.h);
        let middle = b.center();
        let lift = if halves { size * 0.038 } else { 0.0 };
        let radius = size * if inner { 0.24 } else { 0.335 };
        let angle = turn * std::f32::consts::TAU;
        Target::Point {
            point: crate::wire::PointJson {
                x: middle.x + radius * angle.sin(),
                y: middle.y - lift - radius * angle.cos(),
            },
        }
    }
}

/// The two parts of a time picker that hold the hour and the minute, left to right: text fields, or the chips that
/// show a number and turn into a field when tapped. Material Components keeps the chip under the field it turned
/// into, at the same place (the Clock app's `Add alarm` on the API 37 emulator, 2026-11-26), and there the field
/// is the part.
fn slots<'a>(
    now: &'a Rendered,
    names: Option<&CalendarNames>,
    face: Option<&Face>,
) -> Vec<&'a Element> {
    let mut all: Vec<&Element> = now
        .elements
        .iter()
        .filter(|e| {
            let on_face = face.is_some_and(|f| f.marks.iter().any(|(m, _)| m.r#ref == e.r#ref));
            let field = e.role == Role::TextField && id(e) != "numberpicker_input";
            let chip = e.state.contains(ElementState::CHECKABLE)
                && e.role != Role::Switch
                && half(e, names).is_none();
            !on_face && (field || chip)
        })
        .collect();
    // The chips are the largest of the parts that can be chosen; an AM and PM the device names otherwise is smaller.
    let area = |e: &Element| e.bounds.w * e.bounds.h;
    let largest = all.iter().map(|e| area(e)).fold(0.0, f32::max);
    all.retain(|e| area(e) >= largest * 0.6);
    let chip = |e: &Element| e.role != Role::TextField;
    all.sort_by(|a, b| {
        a.bounds
            .x
            .total_cmp(&b.bounds.x)
            .then(chip(a).cmp(&chip(b)))
    });
    all.dedup_by(|a, b| (a.bounds.x - b.bounds.x).abs() < 2.0);
    all
}

/// The button that confirms a picker: the platform's, Material Components', or one that says so. `page` is where the
/// page had such a button before a tap brought wheels up: Contacts' `Done` saves the whole contact, and its birthday
/// wheels come with no button of their own (iOS 26.5 Simulator, decision D968).
fn confirm(now: &Rendered, page: Option<Rect>) -> Option<&Element> {
    let theirs = || now.elements.iter().filter(move |e| Some(e.bounds) != page);
    theirs()
        .find(|e| {
            matches!(
                id(e),
                "button1" | "confirm_button" | "material_timepicker_ok_button"
            )
        })
        .or_else(|| {
            theirs().find(|e| {
                e.role == Role::Button && ["ok", "set", "done"].iter().any(|word| says(e, word))
            })
        })
}

/// The number a slot shows: what its field holds, what its chip says (`Minute 45 minutes`), or the text drawn in it.
fn slot_number(now: &Rendered, slot: &Element) -> Option<u32> {
    if slot.role == Role::TextField {
        return slot.value.as_deref().and_then(number);
    }
    // Compose says `Not selected` as the value of the chip it is not on and the hour as its hint (MedTimer).
    let said = texts(slot).chain(slot.hint.as_deref()).find_map(number);
    said.or_else(|| {
        now.elements
            .iter()
            .filter(|e| e.r#ref != slot.r#ref && inside(&slot.bounds, e.bounds.center()))
            .flat_map(texts)
            .find_map(number)
    })
}

/// What scrolls down to `e` when its middle is past the end of that.
fn below_the_fold(now: &Rendered, e: &Element) -> Option<Ref> {
    let holders = now.ancestors(now.index_of(e.r#ref)?);
    let mut holders = holders.map(|a| &now.elements[a]);
    holders
        .find(|h| {
            h.actions.contains(Actions::SCROLL_DOWN)
                && e.bounds.center().y > h.bounds.y + h.bounds.h - 1.0
        })
        .map(|h| h.r#ref)
}

/// The dialog in front and the keyboard, when both are up. The dialog moves up from the keyboard as it comes.
pub(super) fn dialog_and_keyboard(tree: &RawTree) -> Option<(Rect, Rect)> {
    let of = |kind: &str| {
        let windows = tree.windows.iter().filter(|w| w.kind == kind);
        windows.max_by_key(|w| w.layer).map(|w| w.bounds)
    };
    let (dialog, keys) = (of("application")?, of("input_method")?);
    (dialog.w < keys.w).then_some((dialog, keys))
}

impl Actor {
    /// The tap that opens the picker, then the picker. `sub` makes the parameters of each tap and text this sends,
    /// with the caller's approval and time limit, so every one of them is guarded and settled as its own action is.
    /// A target that is the button confirming a picker already open is not tapped first: agents sent
    /// `{"target": "OK", "select": "07:30"}` to the Clock app's open picker in 5 of 10 calls (2026-11-26), and the
    /// tap confirmed the time the picker happened to show.
    pub(super) async fn pick(
        &mut self,
        s: &mut Session,
        open: ActParams,
        want: Want,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<ActionResult, Error> {
        let mut opening = Opening {
            before: s.last.clone(),
            wheels: Vec::new(),
            page_button: None,
        };
        let done = Box::pin(self.pick_from(s, open, want, sub, &mut opening)).await;
        match done {
            Err(Error::NotPicked { detail, .. }) => {
                Err(self.left_unpicked(s, detail, opening).await)
            }
            done => done,
        }
    }

    /// The refusal with the screen as it was left and, when the wheels show something else than at first, both.
    async fn left_unpicked(
        &mut self,
        s: &mut Session,
        mut detail: String,
        opening: Opening,
    ) -> Error {
        let Ok(now) = self.fresh(s).await else {
            return not_picked(detail);
        };
        let shows = readings(&now, None);
        let moved = !opening.wheels.is_empty() && !shows.is_empty() && shows != opening.wheels;
        if moved {
            detail = format!(
                "{detail}; the wheels went from {} to {}",
                opening.wheels.join(" · "),
                shows.join(" · ")
            );
        }
        let changed = moved && confirm(&now, opening.page_button).is_none();
        s.set_last(opening.before);
        Error::NotPicked {
            detail,
            changed,
            screen: Some(screen_against_last(s, now)),
        }
    }

    async fn pick_from(
        &mut self,
        s: &mut Session,
        open: ActParams,
        want: Want,
        sub: impl Fn(Action) -> ActParams,
        opening: &mut Opening,
    ) -> Result<ActionResult, Error> {
        let before = s.last.clone();
        let ios = !self.device()?.info().id.starts_with("android:");
        let (scope, confirms, holds) = match &open.action {
            Action::Tap { target, .. } => {
                let now = self.fresh(s).await?;
                let tapped = s.resolve(target, &now).ok().and_then(|found| found.element);
                opening.wheels = readings(&now, None);
                // Calendar on iOS leaves the wheels of the start open in its form, whose `Done` saves the event.
                if ios || opening.wheels.is_empty() {
                    opening.page_button = confirm(&now, None).map(|c| c.bounds);
                }
                let confirms = tapped
                    .as_ref()
                    .is_some_and(|e| confirm(&now, None).is_some_and(|c| c.r#ref == e.r#ref));
                if confirms {
                    opening.page_button = None;
                }
                let holds = tapped.as_ref().is_some_and(|e| {
                    wheels(&now, None)
                        .iter()
                        .any(|w| w.r#ref != e.r#ref && inside(&e.bounds, w.bounds.center()))
                });
                (tapped.map(|e| e.bounds), confirms, holds)
            }
            _ => (None, false, false),
        };
        // The middle of a row that holds its wheels can be under a tab bar: the tap on the testbed's time wheels at
        // the end of its form changed the tab (iOS 26.5 Simulator). So the wheels are moved clear first.
        let scope = match &open.action {
            Action::Tap { target, .. }
                if holds && Box::pin(self.keyboard_off_wheels(s, scope, &sub)).await? =>
            {
                let now = self.fresh(s).await?;
                let row = s.resolve(target, &now).ok().and_then(|found| found.element);
                row.map(|e| e.bounds).or(scope)
            }
            _ => scope,
        };
        let (opened, scope) = if confirms {
            (None, None)
        } else {
            let again = open.clone();
            let mut opened = Box::pin(self.act_now(s, open)).await?;
            // The time of a form whose wheels were open already: the tap closed them (Calendar, iOS 26.5).
            if ios
                && !opening.wheels.is_empty()
                && !holds
                && matches!(want, Want::Time { .. })
                && wheels(&self.fresh(s).await?, None).is_empty()
            {
                opened = Box::pin(self.act_now(s, again)).await?;
            }
            (Some(opened), scope)
        };
        let lead = opened.as_ref().map_or_else(
            || format!("set the open picker to {want}"),
            |opened| format!("{}, set the picker to {want}", opened.summary),
        );
        if opening.wheels.is_empty() {
            opening.wheels = readings(&self.fresh(s).await?, None);
        }
        let names = self.device()?.calendar_names(None).await.ok().flatten();
        match want {
            Want::Date { year, month, day } => {
                self.pick_date(s, (year, month, day), names.as_ref(), scope, &sub)
                    .await?
            }
            Want::Time { hour, minute } => {
                self.pick_time(s, (hour, minute), names.as_ref(), scope, false, &sub)
                    .await?
            }
        }
        let now = self.fresh(s).await?;
        // An iPhone's picker in a popover takes each value as it is set, and a tap beside the popover closes it.
        // The region that takes that tap covers the screen, popover included: tapped in its middle it turned the
        // month wheel under it, and at 10,860 it did nothing (iOS 26.5 Simulator), so the tap goes to a place on
        // the left edge that nothing else covers.
        if let Some(region) = now
            .elements
            .iter()
            .find(|e| id(e) == "PopoverDismissRegion")
        {
            let free = [0.8, 0.6, 0.4, 0.2]
                .into_iter()
                .map(|part| Point {
                    x: region.bounds.x + 10.0,
                    y: region.bounds.y + region.bounds.h * part,
                })
                .find(|place| {
                    !now.elements
                        .iter()
                        .any(|e| e.r#ref != region.r#ref && inside(&e.bounds, *place))
                });
            if let Some(free) = free {
                s.set_last(before);
                let beside = Action::Tap {
                    target: Target::Point {
                        point: crate::wire::PointJson {
                            x: free.x,
                            y: free.y,
                        },
                    },
                    count: None,
                    long: None,
                    select: None,
                };
                let mut done = Box::pin(self.act_now(s, sub(beside))).await?;
                done.summary = format!("{lead}, then closed it");
                done.verified = Some(true);
                done.changed = true;
                return Ok(done);
            }
        }
        let Some(confirm) = confirm(&now, opening.page_button).map(|e| e.r#ref) else {
            let Some(mut left) = opened else {
                return Err(not_picked(
                    "the button that confirms the picker left the screen while the picker was set",
                ));
            };
            // The screen the last turn of a wheel settled on can show the wheel a row before where it stopped: on the
            // iOS 26.5 Simulator `set` replied `"24" → "2"` for a wheel that stopped at 1. This read came after the
            // wheels were read as set, so it is the screen the reply describes.
            s.set_last(Some(now));
            self.rebase(s, opening.before.as_ref(), &mut left);
            left.summary = format!(
                "{}, then set the picker to {want} · it shows no button that confirms it: if it needs one, tap it",
                left.summary
            );
            left.verified = Some(true);
            left.changed = true;
            return Ok(left);
        };
        s.set_last(before.clone());
        let mut done = Box::pin(self.act_now(s, sub(tap(confirm)))).await?;
        // A picker that keeps its button after the tap did not take the value. The platform's time fields in
        // Japanese count a twelve-hour clock from 0: they showed the 12 typed for 00:30, and on `OK` stayed open
        // under `有効な時刻を入力してください` while the reply said the time was set (API 37 emulator). So
        // midnight and noon are typed once more as 0, and anything still open is an error with the screen.
        let open = |now: &Rendered| now.elements.iter().any(|e| e.r#ref == confirm);
        let mut after = self.fresh(s).await?;
        if let (true, Want::Time { hour, minute }) = (open(&after), want)
            && hour % 12 == 0
        {
            self.pick_time(s, (hour, minute), names.as_ref(), scope, true, &sub)
                .await?;
            s.set_last(before);
            done = Box::pin(self.act_now(s, sub(tap(confirm)))).await?;
            after = self.fresh(s).await?;
        }
        if open(&after) {
            return Err(not_picked(format!(
                "the picker shows {want} and stayed open when the button that confirms it was tapped"
            )));
        }
        done.summary = format!("{lead}, then {}", done.summary);
        done.verified = Some(true);
        done.changed = true;
        Ok(done)
    }

    async fn pick_date(
        &mut self,
        s: &mut Session,
        want: (i32, u32, u32),
        names: Option<&CalendarNames>,
        scope: Option<Rect>,
        sub: &impl Fn(Action) -> ActParams,
    ) -> Result<(), Error> {
        let Some(names) = names else {
            return Err(not_picked(
                "this device does not tell the names of its months, so a date picker on it cannot be read",
            ));
        };
        let months = |(year, month): (i32, u32)| year * 12 + month as i32;
        let (mut steps, mut tapped, mut jumped) = (Steps::default(), 0, false);
        for _ in 0..MONTH_STEPS * 2 + 12 {
            let now = self.fresh(s).await?;
            if wheels(&now, scope).len() >= 2 && calendar(&now, self.screen_rect(), names).is_none()
            {
                let want = (want.0, want.1, Some(want.2));
                return self.wheel_date(s, want, names, scope, sub).await;
            }
            let Some(cal) = calendar(&now, self.screen_rect(), names) else {
                // The button that was tried opened something else (the list of years, the text input); it closes it.
                // Compose's button to its text input sits lower once the calendar is gone (German, API 37
                // emulator), so it is found again in its column.
                if let Some((place, _, width)) = steps.trying.take() {
                    steps.tried.push(place);
                    let again = now
                        .elements
                        .iter()
                        .filter(|e| taps(e) && e.role != Role::TextField)
                        .filter(|e| {
                            (e.bounds.center().x - place.x).abs() < 1.5
                                && (e.bounds.w - width).abs() < 1.5
                        })
                        .min_by(|a, b| {
                            (a.bounds.center().y - place.y)
                                .abs()
                                .total_cmp(&(b.bounds.center().y - place.y).abs())
                        });
                    if let Some(e) = again {
                        steps.tried.push(e.bounds.center());
                        Box::pin(self.act_now(s, sub(tap(e.r#ref)))).await?;
                        continue;
                    }
                }
                return Err(not_picked(
                    "no calendar with dated days and no date wheels are on screen",
                ));
            };
            if let Some((place, before, _)) = steps.trying.take() {
                match months(cal.shown) - before {
                    moved if moved > 0 => steps.forward = Some(place),
                    moved if moved < 0 => steps.back = Some(place),
                    _ => {}
                }
                steps.tried.push(place);
            }
            if let Some((cell, _)) = cal.cells.iter().find(|(_, date)| *date == want) {
                // Material Components marks no day as selected; its heading names the selection.
                if chosen(cell) || (tapped > 0 && cal.heads.contains(&want)) {
                    return Ok(());
                }
                if tapped == TRIES {
                    return Err(not_picked(
                        "the calendar did not select the day that was tapped",
                    ));
                }
                tapped += 1;
                // On a phone 569 points high the last weeks are listed where the buttons under the calendar are.
                if let Some(holder) = below_the_fold(&now, cell) {
                    let on = Action::Scroll {
                        direction: Direction::Down,
                        within: Some(Target::Ref { r#ref: holder }),
                        until: None,
                        max: None,
                        collect: None,
                    };
                    Box::pin(self.act_now(s, sub(on))).await?;
                    continue;
                }
                Box::pin(self.act_now(s, sub(tap(cell.r#ref)))).await?;
                continue;
            }
            let away = months((want.0, want.1)) - months(cal.shown);
            if away.abs() > 12 && !jumped {
                jumped = true;
                self.jump_year(s, &now, &cal, (want.0, want.1), names, sub)
                    .await?;
                continue;
            }
            let shown = format!("{:04}-{:02}", cal.shown.0, cal.shown.1);
            if away == 0 {
                return Err(not_picked(format!(
                    "the calendar shows {shown} without the day {}",
                    want.2
                )));
            }
            if away.abs() > MONTH_STEPS {
                return Err(not_picked(format!(
                    "the calendar shows {shown}, {}-{:02} is more than {MONTH_STEPS} months from it, and no list of years opened: choose the year by hand, then `select` again",
                    want.0, want.1
                )));
            }
            let named = |ids: [&str; 3], end: &str| {
                now.elements
                    .iter()
                    .find(|e| ids.contains(&id(e)))
                    .or_else(|| {
                        now.elements
                            .iter()
                            .find(|e| texts(e).any(|t| t.to_lowercase().ends_with(end)))
                    })
                    .map(|e| e.bounds.center())
            };
            let known = if away > 0 {
                named(
                    ["next", "month_navigation_next", "DatePicker.NextMonth"],
                    "next month",
                )
                .or(steps.forward)
            } else {
                named(
                    [
                        "prev",
                        "month_navigation_previous",
                        "DatePicker.PreviousMonth",
                    ],
                    "previous month",
                )
                .or(steps.back)
            };
            let place = match known {
                Some(place) => place,
                None => {
                    // The row above the days holds the two arrows (and the button that opens the years); nothing
                    // in it confirms or cancels.
                    let row = Rect {
                        x: 0.0,
                        y: cal.top - cal.height * 3.0,
                        w: self.screen_rect().w,
                        h: cal.height * 3.0,
                    };
                    let mut row: Vec<&Element> = now
                        .elements
                        .iter()
                        .filter(|e| taps(e) && e.role != Role::TextField)
                        .filter(|e| inside(&row, e.bounds.center()))
                        .filter(|e| {
                            let c = e.bounds.center();
                            !steps
                                .tried
                                .iter()
                                .any(|t| (t.x - c.x).abs() < 1.5 && (t.y - c.y).abs() < 1.5)
                        })
                        .collect();
                    // The arrows are the nearest to the days; a button that names a number opens the years.
                    row.sort_by(|a, b| {
                        let numbered = |e: &Element| texts(e).any(|t| !numbers(t).is_empty());
                        numbered(a)
                            .cmp(&numbered(b))
                            .then(b.bounds.center().y.total_cmp(&a.bounds.center().y))
                    });
                    let Some(next) = row.first() else {
                        return Err(not_picked(format!(
                            "the calendar shows {shown} and no button on it moves it {}",
                            if away > 0 { "forward" } else { "back" }
                        )));
                    };
                    steps.trying = Some((next.bounds.center(), months(cal.shown), next.bounds.w));
                    next.bounds.center()
                }
            };
            let Some(step) = at(&now, place) else {
                return Err(not_picked(format!(
                    "the calendar shows {shown} and its button to another month is gone"
                )));
            };
            Box::pin(self.act_now(s, sub(tap(step.r#ref)))).await?;
        }
        Err(not_picked("the calendar did not reach the month"))
    }

    /// Opens the picker's list of years and taps `year` in it. `false` when the picker has no such list.
    async fn jump_year(
        &mut self,
        s: &mut Session,
        now: &Rendered,
        cal: &Calendar<'_>,
        (year, month): (i32, u32),
        names: &CalendarNames,
        sub: &impl Fn(Action) -> ActParams,
    ) -> Result<bool, Error> {
        let shows_year = |e: &Element| {
            // `January 2026`, `2026年1月` (Compose in Japanese), or the year alone.
            texts(e).any(|t| match said(t, names) {
                Some(said) => said.day.is_none() && said.year == Some(cal.shown.0),
                None => numbers(t).as_slice() == [(cal.shown.0 as u32, 4)],
            })
        };
        let opener = now
            .elements
            .iter()
            .find(|e| {
                matches!(
                    id(e),
                    "date_picker_header_year"
                        | "month_navigation_fragment_toggle"
                        | "DatePicker.Show"
                )
            })
            .or_else(|| {
                now.elements
                    .iter()
                    .find(|e| taps(e) && e.bounds.center().y < cal.top && shows_year(e))
            });
        let Some(opener) = opener else {
            return Ok(false);
        };
        let place = opener.bounds.center();
        Box::pin(self.act_now(s, sub(tap(opener.r#ref)))).await?;
        let mut seen: Vec<u32> = Vec::new();
        for page in 0..YEAR_PAGES {
            let now = self.fresh(s).await?;
            // An iPhone's calendar opens a wheel of months and one of years in place of a list, and the same
            // button closes them (`DatePicker.Show`, `DatePicker.Hide`, iOS 26.5 Simulator).
            if page == 0 && wheels(&now, None).len() >= 2 {
                self.wheel_date(s, (year, month, None), names, None, sub)
                    .await?;
                let now = self.fresh(s).await?;
                let close = now
                    .elements
                    .iter()
                    .find(|e| id(e) == "DatePicker.Hide")
                    .or_else(|| at(&now, place))
                    .map(|e| e.r#ref);
                if let Some(close) = close {
                    Box::pin(self.act_now(s, sub(tap(close)))).await?;
                }
                return Ok(true);
            }
            let years: Vec<(&Element, u32)> = now
                .elements
                .iter()
                .filter(|e| taps(e) && e.bounds.center() != place)
                .filter(|e| texts(e).all(|t| said(t, names).is_none()))
                .filter_map(|e| match texts(e).map(numbers).next() {
                    Some(all) if all.len() == 1 && all[0].1 == 4 => Some((e, all[0].0)),
                    _ => None,
                })
                .collect();
            if years.len() < 3 {
                return Ok(false);
            }
            if let Some((e, _)) = years.iter().find(|(_, y)| *y as i32 == year) {
                Box::pin(self.act_now(s, sub(tap(e.r#ref)))).await?;
                return Ok(true);
            }
            let shown: Vec<u32> = years.iter().map(|(_, y)| *y).collect();
            if shown == seen {
                return Err(not_picked(format!(
                    "the picker's list of years ends at {} and does not reach {year}",
                    if (year as u32) < shown[0] {
                        shown[0]
                    } else {
                        shown[shown.len() - 1]
                    }
                )));
            }
            let direction = if (year as u32) < *shown.iter().min().unwrap_or(&0) {
                Direction::Up
            } else {
                Direction::Down
            };
            seen = shown;
            Box::pin(self.act_now(
                s,
                sub(Action::Scroll {
                    direction,
                    within: None,
                    until: None,
                    max: None,
                    collect: None,
                }),
            ))
            .await?;
        }
        Err(not_picked(format!(
            "the picker's list of years did not reach {year}"
        )))
    }

    /// Moves one column of a picker with wheels `rows` towards its value: types `text` into it and enters it
    /// (Android, where the field holds the text as typed until it loses the keyboard), taps the row beside its middle
    /// (an iPhone), or drags it when the value is further than a tap reaches.
    async fn turn(
        &mut self,
        s: &mut Session,
        wheel: Column,
        text: String,
        forward: bool,
        rows: u32,
        sub: &impl Fn(Action) -> ActParams,
    ) -> Result<(), Error> {
        let (field, middle) = (wheel.at, wheel.middle);
        let row = ROWS[rows.clamp(1, wheel.reach) as usize - 1];
        let action = if wheel.typed {
            Action::Type {
                text,
                into: Some(Target::Ref { r#ref: field }),
                mode: None,
                secret: false,
                submit: true,
                append: false,
            }
        } else if rows > wheel.reach {
            wheel_drag(wheel, forward, rows)
        } else {
            Action::Tap {
                target: Target::Point {
                    point: crate::wire::PointJson {
                        x: middle.x,
                        y: middle.y + if forward { row } else { -row },
                    },
                },
                count: None,
                long: None,
                select: None,
            }
        };
        Box::pin(self.act_now(s, sub(action))).await?;
        Ok(())
    }

    /// A wheel that stops saying a number on the way is moved once more the same way, up to three times: an
    /// iPhone in Arabic says its minute wheel in words at one and two (`دقيقة واحدة`, iOS 26.5 Simulator), and the
    /// wheels are held to what they show at the end either way.
    async fn turn_again(
        &mut self,
        s: &mut Session,
        last: &Option<(Column, String, bool)>,
        blind: &mut usize,
        sub: &impl Fn(Action) -> ActParams,
    ) -> Result<bool, Error> {
        match last {
            Some((wheel, text, forward)) if !wheel.typed && *blind < TRIES => {
                *blind += 1;
                self.turn(s, *wheel, text.clone(), *forward, 1, sub).await?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Sets the wheels of a date picker, and holds them all to one read of the picker; `day` is `None` for the
    /// month and year wheels an iPhone's calendar opens. A wheel moves its neighbours: typed from `Jan` to `Dec`
    /// it counted as one month back and took the year to 2030 for 2031-12-31, which was confirmed and logged by
    /// the app (API 37 emulator, first live run). So a column that is off is set again, round after round, until
    /// a read shows the whole date.
    /// A wheel is stepped by touches a row above and below its middle. With a text field's keyboard still up (a
    /// `set` that typed a name first), those touches landed on the keyboard's keys and its suggestions and typed into
    /// the field (iPhone 17 Simulator, 2026-11-29), so wheels under the keyboard are moved out from under it first.
    /// Says whether it dragged them.
    async fn keyboard_off_wheels(
        &mut self,
        s: &mut Session,
        scope: Option<Rect>,
        sub: &impl Fn(Action) -> ActParams,
    ) -> Result<bool, Error> {
        // The testbed's form kept its keyboard through the drag that hides it, that drag landed on the tab bar
        // which had risen above the keyboard, and the wheel steps after it went to the Dialogs tab, 296 of them; a
        // form dragged up scrolled back to its focused field after a few steps (iPhone 17 Simulator, iOS 26.5). So
        // a native field's editing is ended with return, which a web page could take as a submit, and wheels still
        // under something are dragged up beside them.
        let mut now = self.fresh(s).await?;
        let editing = now.elements.iter().find(|e| {
            e.state.contains(ElementState::FOCUSED)
                && matches!(e.role, Role::TextField | Role::SearchField)
                && !now.in_web_view(e.r#ref)
        });
        if now.header.keyboard.is_some()
            && editing.is_some()
            && wheels_covered(&now, scope).is_some()
        {
            Box::pin(self.act_now(
                s,
                sub(Action::Press {
                    key: "enter".into(),
                }),
            ))
            .await?;
            now = self.fresh(s).await?;
        }
        let mut dragged = false;
        let mut before = f32::MAX;
        let top = |now: &Rendered| {
            wheels(now, scope)
                .iter()
                .map(|w| w.bounds.y)
                .fold(f32::MAX, f32::min)
        };
        loop {
            let Some((lift, x, clear)) = wheels_covered(&now, scope) else {
                return Ok(dragged);
            };
            // A wheel cut off by the screen shows less of itself than it has, so one drag can leave it under the bar
            // still (97 of 291 points showing on the test iPhone): it is dragged again while each drag moves it.
            if dragged && top(&now) >= before - 1.0 {
                return Err(not_picked(
                    "the wheels are under the keyboard or a bar, and a drag did not move them clear; hide the keyboard or scroll them into view",
                ));
            }
            before = top(&now);
            // The form moved 74 points under a drag of 84: a scroll view starts to follow the finger about 10 points in.
            let (from, lift) = (clear - 8.0, lift + 10.0);
            let mut path: Vec<PathPoint> = (0..=10u32)
                .map(|i| PathPoint {
                    x,
                    y: from - lift * i as f32 / 10.0,
                    t_ms: 60 * i,
                })
                .collect();
            path.push(PathPoint {
                x,
                y: from - lift,
                t_ms: 60 * 10 + 200,
            });
            Box::pin(self.act_now(
                s,
                sub(Action::Gesture {
                    fingers: vec![path],
                }),
            ))
            .await?;
            dragged = true;
            now = self.fresh(s).await?;
        }
    }

    /// Sets the wheels of a dialog that holds more than a date or a time, and confirms it. `None` when it has none.
    pub(super) async fn pick_moment(
        &mut self,
        s: &mut Session,
        want: Moment,
        sub: &impl Fn(Action) -> ActParams,
    ) -> Result<Option<ActionResult>, Error> {
        let now = self.fresh(s).await?;
        let names = self.device()?.calendar_names(None).await.ok().flatten();
        let (Some(names), Some(_)) = (names, confirm(&now, None)) else {
            return Ok(None);
        };
        let holds = |now: &Rendered, test: &dyn Fn(&Element) -> bool| -> Option<Rect> {
            wheels(now, None)
                .into_iter()
                .filter(|w| test(w))
                .map(|w| w.bounds)
                .reduce(|a, b| a.union(b))
        };
        let number_of = |e: &Element| numbers(e.value.as_deref().unwrap_or_default());
        let year = holds(&now, &|w| matches!(number_of(w).as_slice(), [(_, 4)]));
        let Some(year) = year else {
            return Ok(None);
        };
        let level = |w: &Element| (w.bounds.center().y - year.center().y).abs() < year.h;
        let (Some(dates), times) = (holds(&now, &level), holds(&now, &|w| !level(w))) else {
            return Ok(None);
        };
        if times.is_some() != want.time.is_some() {
            return Ok(None);
        }
        self.wheel_date(s, want.date, &names, Some(dates), sub)
            .await?;
        if let (Some((hour, minute)), Some(times)) = (want.time, times) {
            self.wheel_time(s, hour, minute, Some(&names), Some(times), sub)
                .await?;
        }
        let now = self.fresh(s).await?;
        let Some(ok) = confirm(&now, None).map(|e| e.r#ref) else {
            return Err(not_picked("the button that confirms the picker left"));
        };
        Box::pin(self.act_now(s, sub(tap(ok)))).await.map(Some)
    }

    async fn wheel_date(
        &mut self,
        s: &mut Session,
        want: (i32, u32, Option<u32>),
        names: &CalendarNames,
        scope: Option<Rect>,
        sub: &impl Fn(Action) -> ActParams,
    ) -> Result<(), Error> {
        Box::pin(self.keyboard_off_wheels(s, scope, sub)).await?;
        #[derive(Clone, Copy, PartialEq)]
        enum Part {
            Month,
            Day,
            Year,
        }
        let mut shows: String;
        let (mut round, mut left) = (0, None);
        let mut last: Option<(Column, String, bool)> = None;
        let mut blind = 0;
        let mut turning = false;
        let (mut day_at, mut probed): (Option<f32>, Option<f32>) = (None, None);
        loop {
            let now = self.fresh(s).await?;
            let mut columns: Vec<(Part, &Element, u32, usize)> = Vec::new();
            for wheel in wheels(&now, scope) {
                let value = wheel.value.as_deref().unwrap_or_default();
                let form = names.months.iter().enumerate().find_map(|(m, forms)| {
                    let at = forms.iter().position(|f| fold(f) == fold(value))?;
                    Some((m as u32 + 1, at))
                });
                match (form, numbers(value).as_slice()) {
                    (Some((month, at)), _) => columns.push((Part::Month, wheel, month, at)),
                    (None, [(n, 4)]) => columns.push((Part::Year, wheel, *n, 0)),
                    (None, [(n, 1 | 2)]) => columns.push((Part::Day, wheel, *n, 0)),
                    _ => {}
                }
            }
            // In Japanese the month wheel shows a number as the day wheel does (`2026`, `1`, `15`, API 37
            // emulator). Only a day can be over 12, so the wheel that shows such a number is the day's, and when
            // neither does, 13 is typed into one: the day's takes it.
            let small: Vec<usize> = (0..columns.len())
                .filter(|i| columns[*i].0 == Part::Day)
                .collect();
            if let (false, [a, b]) = (columns.iter().any(|c| c.0 == Part::Month), small.as_slice())
            {
                let x = |i: usize| columns[i].1.bounds.center().x;
                let is = |i: usize, at: f32| (x(i) - at).abs() < 1.5;
                let over: Vec<usize> = small
                    .iter()
                    .copied()
                    .filter(|i| columns[*i].2 > 12)
                    .collect();
                let day = match (day_at, over.as_slice(), probed) {
                    (Some(at), _, _) => small.iter().copied().find(|i| is(*i, at)),
                    (None, [day], _) => Some(*day),
                    (None, _, Some(at)) => small.iter().copied().find(|i| !is(*i, at)),
                    (None, _, None) => None,
                };
                match day {
                    Some(day) => {
                        day_at = Some(x(day));
                        let month = if day == *a { *b } else { *a };
                        columns[month].0 = Part::Month;
                        columns[month].3 = usize::MAX;
                    }
                    None if columns[*a].1.role == Role::TextField => {
                        probed = Some(x(*a));
                        let wheel = wheel_column(&now, columns[*a].1);
                        self.turn(s, wheel, "13".to_string(), true, 1, sub).await?;
                        continue;
                    }
                    None => {}
                }
            }
            let one = |part: Part| {
                let mut of = columns.iter().filter(|c| c.0 == part);
                of.next().filter(|_| of.next().is_none()).copied()
            };
            let (Some(month), Some(year), day) =
                (one(Part::Month), one(Part::Year), one(Part::Day))
            else {
                if self.turn_again(s, &last, &mut blind, sub).await? {
                    turning = true;
                    continue;
                }
                return Err(unreadable(&now, scope, "date", last.is_some()));
            };
            if want.2.is_some() && day.is_none() {
                if self.turn_again(s, &last, &mut blind, sub).await? {
                    turning = true;
                    continue;
                }
                return Err(unreadable(&now, scope, "date", last.is_some()));
            }
            blind = 0;
            let day = day.filter(|_| want.2.is_some());
            let off = |part: Part| match part {
                Part::Year => year.2 as i32 != want.0,
                Part::Month => month.2 != want.1,
                Part::Day => day.map(|d| d.2) != want.2,
            };
            if !off(Part::Year) && !off(Part::Month) && !off(Part::Day) {
                if !std::mem::take(&mut turning) {
                    return Ok(());
                }
                tokio::time::sleep(WHEEL_STOP_WAIT).await;
                continue;
            }
            shows = format!(
                "{:04}-{:02}{}",
                year.2,
                month.2,
                day.map(|d| format!("-{:02}", d.2)).unwrap_or_default()
            );
            let typed = year.1.role == Role::TextField;
            let left = left.get_or_insert(if typed { TRIES * 3 } else { WHEEL_STEPS });
            if *left == 0 {
                break;
            }
            *left -= 1;
            let part = if typed {
                round += 1;
                [Part::Month, Part::Day, Part::Year][(round - 1) % 3]
            } else {
                [Part::Year, Part::Month, Part::Day]
                    .into_iter()
                    .find(|part| off(*part))
                    .unwrap_or(Part::Day)
            };
            if !off(part) {
                continue;
            }
            let (column, text, forward, rows) = match (part, day) {
                (Part::Year, _) => (
                    year,
                    want.0.to_string(),
                    want.0 > year.2 as i32,
                    want.0.abs_diff(year.2 as i32),
                ),
                (Part::Month, _) => {
                    let ahead = (want.1 + 12 - month.2) % 12;
                    (
                        month,
                        names.months[want.1 as usize - 1]
                            .get(month.3)
                            .cloned()
                            .unwrap_or_else(|| want.1.to_string()),
                        ahead <= 6,
                        ahead.min(12 - ahead),
                    )
                }
                (Part::Day, Some(day)) => {
                    let to = want.2.unwrap_or(day.2);
                    (day, to.to_string(), to > day.2, to.abs_diff(day.2))
                }
                (Part::Day, None) => continue,
            };
            let wheel = wheel_column(&now, column.1);
            last = Some((wheel, text.clone(), forward));
            turning = !wheel.typed;
            self.turn(s, wheel, text, forward, rows, sub).await?;
        }
        Err(not_picked(format!(
            "the date wheels show {shows} and did not take the date"
        )))
    }

    /// Sets the wheels of a time picker the same way. The hour is the column on the left of the minute; the column
    /// that holds the device's own word for a half of the day is the third. These wheels move each other too: the
    /// hour typed from 11 to 12 changes the half of the day.
    async fn wheel_time(
        &mut self,
        s: &mut Session,
        hour: u32,
        minute: u32,
        names: Option<&CalendarNames>,
        scope: Option<Rect>,
        sub: &impl Fn(Action) -> ActParams,
    ) -> Result<(), Error> {
        Box::pin(self.keyboard_off_wheels(s, scope, sub)).await?;
        let now = self.fresh(s).await?;
        // A time picker of older Android, as a web page opens, has its half of the day on a button beside the wheels.
        let button = wheels(&now, scope).first().and_then(|wheel| {
            let mut found = now
                .elements
                .iter()
                .filter(|e| e.role == Role::Button)
                .filter(|e| inside_height(&wheel.bounds, e.bounds.center()))
                .filter_map(|e| Some((e.r#ref, half(e, names)?)));
            found.next().filter(|_| found.next().is_none())
        });
        let hour = match button {
            Some((at, pm)) => {
                if pm != (hour >= 12) {
                    Box::pin(self.act_now(s, sub(tap(at)))).await?;
                }
                (hour + 11) % 12 + 1
            }
            None => hour,
        };
        let mut shows: String;
        let (mut round, mut left) = (0, None);
        let mut last: Option<(Column, String, bool)> = None;
        let mut blind = 0;
        let mut turning = false;
        let (mut typed_twelve, mut from_zero) = (false, false);
        loop {
            let now = self.fresh(s).await?;
            let all = wheels(&now, scope);
            let halves: Vec<&Element> = all
                .iter()
                .copied()
                .filter(|e| half(e, names).is_some())
                .collect();
            let digits: Vec<&Element> = all
                .iter()
                .copied()
                .filter(|e| e.value.as_deref().and_then(number).is_some())
                .collect();
            let ([hours, minutes], true) = (
                digits.as_slice(),
                halves.len() + 2 == all.len() && halves.len() <= 1,
            ) else {
                if self.turn_again(s, &last, &mut blind, sub).await? {
                    turning = true;
                    continue;
                }
                return Err(unreadable(&now, scope, "time", last.is_some()));
            };
            blind = 0;
            let read = |e: &Element| e.value.as_deref().and_then(number);
            // In Japanese the wheel of a twelve-hour clock runs from 0 to 11 and kept its 9 when 12 was typed
            // (API 37 emulator), so midnight and noon are its 0.
            if std::mem::take(&mut typed_twelve) && read(hours) != Some(12) {
                from_zero = true;
            }
            let (span, shown_hour) = match (halves.is_empty(), hour % 12) {
                (false, 0) if from_zero || read(hours) == Some(0) => (12, 0),
                (false, 0) => (12, 12),
                (false, h) => (12, h),
                (true, _) => (24, hour),
            };
            let half_off = halves
                .first()
                .is_some_and(|e| half(e, names) != Some(hour >= 12));
            let off = [
                read(hours) != Some(shown_hour),
                read(minutes) != Some(minute),
                half_off,
            ];
            if off == [false; 3] {
                if !std::mem::take(&mut turning) {
                    return Ok(());
                }
                tokio::time::sleep(WHEEL_STOP_WAIT).await;
                continue;
            }
            shows = all
                .iter()
                .map(|e| e.value.as_deref().unwrap_or_default())
                .collect::<Vec<_>>()
                .join(" ");
            let typed = hours.role == Role::TextField;
            let left = left.get_or_insert(if typed { TRIES * 3 } else { WHEEL_STEPS });
            if *left == 0 {
                break;
            }
            *left -= 1;
            let part = if typed {
                round += 1;
                (round - 1) % 3
            } else {
                off.iter().position(|off| *off).unwrap_or(0)
            };
            if !off[part] {
                continue;
            }
            let gap = |to: u32, at: Option<u32>, span: u32| {
                let ahead = (to + span - at.unwrap_or(0) % span) % span;
                (ahead <= span / 2, ahead.min(span - ahead))
            };
            let (wheel, text, (forward, rows)) = match (part, halves.first(), names) {
                (0, _, _) => (
                    *hours,
                    shown_hour.to_string(),
                    gap(shown_hour % span, read(hours), span),
                ),
                (1, _, _) => (
                    *minutes,
                    format!("{minute:02}"),
                    gap(minute, read(minutes), 60),
                ),
                (_, Some(halves), Some(names)) => {
                    let value = halves.value.as_deref().unwrap_or_default();
                    let (from, to) = if hour >= 12 {
                        (&names.am, &names.pm)
                    } else {
                        (&names.pm, &names.am)
                    };
                    let form = from.iter().position(|f| fold(f) == fold(value));
                    (
                        *halves,
                        to.get(form.unwrap_or(0)).cloned().unwrap_or_default(),
                        (hour >= 12, 1),
                    )
                }
                _ => continue,
            };
            let wheel = wheel_column(&now, wheel);
            typed_twelve = typed && part == 0 && shown_hour == 12 && !halves.is_empty();
            last = Some((wheel, text.clone(), forward));
            turning = !wheel.typed;
            self.turn(s, wheel, text, forward, rows, sub).await?;
        }
        Err(not_picked(format!(
            "the time wheels show {shows} and did not take the time"
        )))
    }

    async fn pick_time(
        &mut self,
        s: &mut Session,
        (hour, minute): (u32, u32),
        names: Option<&CalendarNames>,
        scope: Option<Rect>,
        from_zero: bool,
        sub: &impl Fn(Action) -> ActParams,
    ) -> Result<(), Error> {
        let mut now = self.fresh(s).await?;
        if wheels(&now, scope).len() >= 2 {
            return self.wheel_time(s, hour, minute, names, scope, sub).await;
        }
        // The platform's picker and Material Components' keep one button for both ways in, under one id; a picker
        // shows text fields only once it is in its text input.
        let mode = |now: &Rendered| {
            now.elements
                .iter()
                .find(|e| matches!(id(e), "toggle_mode" | "material_timepicker_mode_button"))
                .or_else(|| {
                    now.elements.iter().find(|e| {
                        texts(e).any(|t| {
                            let t = t.to_lowercase();
                            t.starts_with("switch to text input mode")
                                || t.starts_with("switch to clock mode")
                        })
                    })
                })
                .map(|e| e.r#ref)
        };
        if let (true, Some(mode)) = (fields(&now).is_empty(), mode(&now)) {
            Box::pin(self.act_now(s, sub(tap(mode)))).await?;
            // Clock can list both fields in the old dial window for two reads, even 400 ms
            // after the mode tap. Its resize then moves the hour away from the tap (API 34).
            tokio::time::sleep(Duration::from_millis(400)).await;
            self.picker_rests(false).await?;
            now = self.fresh(s).await?;
        }
        if mode(&now).is_none() || fields(&now).is_empty() {
            if face(&now).is_some() {
                return self.clock_time(s, hour, minute, names, sub).await;
            }
            if dial(&now).is_some() {
                return self.dial_time(s, hour, minute, names, sub).await;
            }
            return Err(not_picked(
                "no time picker is on screen that takes typed digits, has wheels, or has a clock face with its hours on it",
            ));
        }
        let halves = now.elements.iter().any(|e| half(e, names).is_some());
        let shown_hour = match (halves, hour % 12) {
            (true, 0) if from_zero => 0,
            (true, 0) => 12,
            (true, h) => h,
            (false, _) => hour,
        };
        // Observed on the API 37 emulator, a web page's time picker: the hour field took `12`, the dialog moved as
        // the keyboard came up, and the minute typed right after did not land (the app logged 00:05 for 00:30).
        // Typed again after a fresh read it landed, so the pair is typed again when the picker does not show it.
        let mut shows = (None, None);
        for _ in 0..TRIES {
            for (part, digits) in [shown_hour.to_string(), format!("{minute:02}")]
                .into_iter()
                .enumerate()
            {
                now = self.fresh(s).await?;
                let all = slots(&now, names, None);
                let Some(slot) = all.get(part).filter(|_| all.len() == 2) else {
                    return Err(not_picked(
                        "the time picker does not show an hour and a minute to type into",
                    ));
                };
                let field = if slot.role == Role::TextField {
                    slot.r#ref
                } else {
                    Box::pin(self.act_now(s, sub(tap(slot.r#ref)))).await?;
                    now = self.fresh(s).await?;
                    let all = slots(&now, names, None);
                    all.get(part)
                        .filter(|slot| all.len() == 2 && slot.role == Role::TextField)
                        .map(|slot| slot.r#ref)
                        .ok_or_else(|| not_picked("the time picker showed no field to type into"))?
                };
                let digits = names.map_or(digits.clone(), |names| names.written(&digits));
                Box::pin(self.act_now(s, sub(typing_plain(field, digits)))).await?;
                self.picker_rests(part == 0).await?;
            }
            if halves {
                self.pick_half(s, hour >= 12, names, sub).await?;
            }
            shows = self.typed_time(s, names, sub).await?;
            if shows == (Some(shown_hour), Some(minute)) {
                return Ok(());
            }
        }
        let part = |n: Option<u32>| n.map_or("?".to_string(), |n| format!("{n:02}"));
        Err(not_picked(format!(
            "the time picker shows {}:{}, not {shown_hour:02}:{minute:02}",
            part(shows.0),
            part(shows.1),
        )))
    }

    /// Waits for a picker to stop moving for the keyboard that typing into it brings up. While the keyboard slides
    /// in, the tree can hold it partly below the screen and the dialog where it was, for two reads alike; the dialog
    /// then goes 90 points up (API 34), and a tap aimed before that misses. The keyboard can also hold whole on the
    /// screen for two reads, 48 points below where it ends, with the dialog still partly under it.
    async fn picker_rests(&mut self, hour: bool) -> Result<(), Error> {
        if self.dialog_rests(hour).await? {
            Ok(())
        } else {
            Err(not_picked("the time picker is still moving"))
        }
    }

    pub(super) async fn dialog_rests(&mut self, expect: bool) -> Result<bool, Error> {
        let bottom = self.screen_size().h + 1.0;
        let expect_keyboard = expect && !self.keyboard_hidden;
        let device = self.device()?;
        let until = Instant::now() + KEYBOARD_APPEARS_WAIT;
        let mut tree = device.tree().await?;
        loop {
            tokio::time::sleep(TREE_STEP).await;
            let again = device.tree().await?;
            let expired = Instant::now() >= until;
            let due = expect_keyboard
                && field_focused(&again)
                && (!keyboard_up(&again)
                    || dialog_and_keyboard(&again).is_some_and(|(d, k)| d.y + d.h > k.y));
            let still = again.agrees(&tree)
                && again.windows.iter().zip(&tree.windows).all(|(a, b)| {
                    a.bounds == b.bounds
                        && (a.kind != "input_method" || a.bounds.y + a.bounds.h <= bottom)
                });
            if still && (!due || expired) {
                return Ok(true);
            }
            if expired {
                return Ok(false);
            }
            tree = again;
        }
    }

    /// The hour and the minute a time picker in its text input shows. Material Components shows one of the two as
    /// a field that reads `Hour` whatever it holds, and as a chip with its number once the other is tapped.
    async fn typed_time(
        &mut self,
        s: &mut Session,
        names: Option<&CalendarNames>,
        sub: &impl Fn(Action) -> ActParams,
    ) -> Result<(Option<u32>, Option<u32>), Error> {
        let now = self.fresh(s).await?;
        let all = slots(&now, names, None);
        let [hours, minutes] = all.as_slice() else {
            return Ok((None, None));
        };
        let mut shows = (slot_number(&now, hours), slot_number(&now, minutes));
        let other = match shows {
            (None, Some(_)) if minutes.role != Role::TextField => Some(minutes.r#ref),
            (Some(_), None) if hours.role != Role::TextField => Some(hours.r#ref),
            _ => None,
        };
        if let Some(other) = other {
            Box::pin(self.act_now(s, sub(tap(other)))).await?;
            let now = self.fresh(s).await?;
            if let [hours, minutes] = slots(&now, names, None).as_slice() {
                shows.0 = shows.0.or_else(|| slot_number(&now, hours));
                shows.1 = shows.1.or_else(|| slot_number(&now, minutes));
            }
        }
        Ok(shows)
    }

    /// Chooses the half of the day on a picker that shows both, or that shows one in a menu, and holds it to what
    /// the picker then shows.
    async fn pick_half(
        &mut self,
        s: &mut Session,
        second: bool,
        names: Option<&CalendarNames>,
        sub: &impl Fn(Action) -> ActParams,
    ) -> Result<(), Error> {
        for attempt in 0..2 {
            let now = self.fresh(s).await?;
            let named: Vec<&Element> = now
                .elements
                .iter()
                .filter(|e| half(e, names).is_some())
                .collect();
            let menu = named.iter().find(|e| e.role == Role::Menu);
            let wanted = named
                .iter()
                .find(|e| e.role != Role::Menu && half(e, names) == Some(second))
                .copied()
                .or_else(|| match named.as_slice() {
                    [one] if menu.is_none() => beside(&now, one),
                    _ => None,
                });
            let shown = match (menu, wanted) {
                (Some(menu), _) => half(menu, names) == Some(second),
                (None, Some(wanted)) => chosen(wanted),
                (None, None) => false,
            };
            if shown {
                return Ok(());
            }
            if attempt == 1 {
                break;
            }
            match (menu, wanted) {
                (Some(menu), _) => {
                    Box::pin(self.act_now(s, sub(tap(menu.r#ref)))).await?;
                    let open = self.fresh(s).await?;
                    let item = open
                        .elements
                        .iter()
                        .find(|e| e.role != Role::Menu && half(e, names) == Some(second))
                        .ok_or_else(|| {
                            not_picked("the menu of the halves of the day did not open")
                        })?;
                    Box::pin(self.act_now(s, sub(tap(item.r#ref)))).await?;
                }
                (None, Some(wanted)) => {
                    Box::pin(self.act_now(s, sub(tap(wanted.r#ref)))).await?;
                }
                (None, None) => break,
            }
        }
        Err(not_picked(
            "the time picker did not take the half of the day",
        ))
    }

    /// Sets a time picker that has only its clock face (Compose Material 3): the hour's mark, then the minute's
    /// mark or the place between two marks, each read back from the picker's own display of the hour and minute.
    async fn clock_time(
        &mut self,
        s: &mut Session,
        hour: u32,
        minute: u32,
        names: Option<&CalendarNames>,
        sub: &impl Fn(Action) -> ActParams,
    ) -> Result<(), Error> {
        let no_face = || not_picked("the clock face left the screen");
        let no_chips = || {
            not_picked(
                "the clock does not show its hour and its minute as two parts to choose between",
            )
        };
        let mut now = self.fresh(s).await?;
        if face(&now).ok_or_else(no_face)?.minutes {
            let chips = slots(&now, names, face(&now).as_ref());
            let hours = chips
                .first()
                .filter(|_| chips.len() == 2)
                .ok_or_else(no_chips)?;
            Box::pin(self.act_now(s, sub(tap(hours.r#ref)))).await?;
            now = self.fresh(s).await?;
        }
        let hours = face(&now).filter(|f| !f.minutes).ok_or_else(no_face)?;
        let halves = now.elements.iter().any(|e| half(e, names).is_some());
        if !hours.whole_day && !halves {
            return Err(not_picked(
                "the clock has twelve hours and nothing on it is named as the device names the halves of the day",
            ));
        }
        let shown_hour = match (hours.whole_day, hour % 12) {
            (true, _) => hour,
            (false, 0) => 12,
            (false, h) => h,
        };
        let whole_day = hours.whole_day;
        let mark = hours.mark(shown_hour).ok_or_else(no_face)?.r#ref;
        Box::pin(self.act_now(s, sub(tap(mark)))).await?;
        // The face turns from hours to minutes by itself, and for a moment it shows the hours' numbers as minutes
        // (`1 minutes` to `12 minutes`, Compose on the API 37 emulator).
        for _ in 0..TRIES {
            now = self.fresh(s).await?;
            if face(&now).is_some_and(|f| f.minutes) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        if !face(&now).ok_or_else(no_face)?.minutes {
            let chips = slots(&now, names, face(&now).as_ref());
            let minutes = chips
                .get(1)
                .filter(|_| chips.len() == 2)
                .ok_or_else(no_chips)?;
            Box::pin(self.act_now(s, sub(tap(minutes.r#ref)))).await?;
        }
        // Observed on the API 37 emulator (Compose, round 1 of the spike): a tap on `45 minutes` sent while the
        // face was still turning from hours to minutes was reported and chose nothing, 07:05 for 07:45.
        let mut shows = None;
        let (mut aim, mut gain) = (minute as f32, 0.5);
        for _ in 0..=TRIES + 2 {
            now = self.fresh(s).await?;
            let minutes = face(&now).filter(|f| f.minutes).ok_or_else(no_face)?;
            let chips = slots(&now, names, Some(&minutes));
            let chip = chips
                .get(1)
                .filter(|_| chips.len() == 2)
                .ok_or_else(no_chips)?;
            let before = shows;
            shows = slot_number(&now, chip);
            if shows == Some(minute) {
                break;
            }
            // A tap between two marks goes to the nearer mark (07:05 for 07:07), and a finger drawn only as far as
            // from a mark to its neighbour is taken as a tap. A finger drawn from a quarter of the face away
            // leaves the hand where it lifts; it landed a minute short four times of four (46 for 47, 58 for 59),
            // and aimed a whole minute on it landed a minute long (48), so the place aimed at moves by half of what
            // the picker was off by, then a quarter (Compose on the API 37 emulator).
            if let (Some(_), Some(shows)) = (before, shows) {
                let off = (minute as f32 - shows as f32 + 30.0).rem_euclid(60.0) - 30.0;
                aim += off * gain;
                gain /= 2.0;
            }
            let action = match (
                minutes.mark(minute),
                minutes.mark((minute / 5 * 5 + 45) % 60),
            ) {
                (Some(mark), _) => tap(mark.r#ref),
                (None, Some(from)) => {
                    let place = minutes.place(aim).ok_or_else(no_face)?;
                    Action::Drag {
                        from: Target::Ref { r#ref: from.r#ref },
                        to: Target::Point {
                            point: crate::wire::PointJson {
                                x: place.x,
                                y: place.y,
                            },
                        },
                    }
                }
                (None, None) => return Err(no_face()),
            };
            Box::pin(self.act_now(s, sub(action))).await?;
        }
        now = self.fresh(s).await?;
        let (mut shows_hour, hours) = {
            let on = face(&now).ok_or_else(no_face)?;
            let chips = slots(&now, names, Some(&on));
            let [hours, minutes] = chips.as_slice() else {
                return Err(no_chips());
            };
            shows = slot_number(&now, minutes).or(shows);
            (slot_number(&now, hours), hours.r#ref)
        };
        if shows == Some(minute) && shows_hour.is_none() {
            // The part that is not chosen says its number only once it is: look at the hour again.
            Box::pin(self.act_now(s, sub(tap(hours)))).await?;
            let now = self.fresh(s).await?;
            let on = face(&now).ok_or_else(no_face)?;
            shows_hour = slots(&now, names, Some(&on))
                .first()
                .and_then(|chip| slot_number(&now, chip));
        }
        if shows != Some(minute) || shows_hour != Some(shown_hour) {
            let part = |n: Option<u32>| n.map_or("?".to_string(), |n| format!("{n:02}"));
            return Err(not_picked(format!(
                "the clock shows {}:{}, not {shown_hour:02}:{minute:02}",
                part(shows_hour),
                part(shows),
            )));
        }
        if !whole_day {
            self.pick_half(s, hour >= 12, names, sub).await?;
        }
        Ok(())
    }

    /// Sets a `Dial`: a tap on the hour, which turns it to the minutes, then a tap on the minute or a finger drawn to
    /// it, each read back from what the dial says.
    async fn dial_time(
        &mut self,
        s: &mut Session,
        hour: u32,
        minute: u32,
        names: Option<&CalendarNames>,
        sub: &impl Fn(Action) -> ActParams,
    ) -> Result<(), Error> {
        let gone = || not_picked("the clock face left the screen");
        let part = |now: &Rendered, which: &str| {
            now.elements.iter().find(|e| id(e) == which).map(|e| {
                let shows = e
                    .label
                    .as_deref()
                    .and_then(|l| l.trim().parse::<u32>().ok());
                (e.r#ref, shows)
            })
        };
        let tap_at = |target: Target| Action::Tap {
            target,
            count: None,
            long: None,
            select: None,
        };
        let mut now = self.fresh(s).await?;
        let halves: Vec<Ref> = now
            .elements
            .iter()
            .filter(|e| half(e, names).is_some() && taps(e))
            .map(|e| e.r#ref)
            .collect();
        let in_halves = !halves.is_empty();
        let shown_hour = match (in_halves, hour % 12) {
            (false, _) => hour,
            (true, 0) => 12,
            (true, h) => h,
        };
        let mut inner = !in_halves && (hour == 0 || hour > 12);
        for _ in 0..=TRIES {
            if dial(&now).ok_or_else(gone)?.minutes {
                let Some((hours, shows)) = part(&now, "hours") else {
                    break;
                };
                if shows == Some(shown_hour) {
                    break;
                }
                Box::pin(self.act_now(s, sub(tap(hours)))).await?;
                now = self.fresh(s).await?;
            }
            let on = dial(&now).filter(|d| !d.minutes).ok_or_else(gone)?;
            let place = on.place((hour % 12) as f32 / 12.0, inner, in_halves);
            Box::pin(self.act_now(s, sub(tap_at(place)))).await?;
            now = self.fresh(s).await?;
            // Which of its two rings has the afternoon differs by version.
            let set = part(&now, "hours").and_then(|(_, shows)| shows);
            if set.is_some_and(|set| set != shown_hour && set % 12 == shown_hour % 12) {
                inner = !inner;
            }
        }
        if !dial(&now).ok_or_else(gone)?.minutes {
            let (minutes, _) = part(&now, "minutes").ok_or_else(gone)?;
            Box::pin(self.act_now(s, sub(tap(minutes)))).await?;
            now = self.fresh(s).await?;
        }
        let mut aim = minute as f32;
        for _ in 0..=TRIES {
            let on = dial(&now).filter(|d| d.minutes).ok_or_else(gone)?;
            if on.shows == minute {
                break;
            }
            // A tap goes to the nearest five minutes; a finger that moves leaves the hand where it lifts.
            let to = on.place(aim / 60.0, false, in_halves);
            let action = match minute % 5 {
                0 => tap_at(to),
                _ => Action::Drag {
                    from: on.place((aim + 45.0) / 60.0, false, in_halves),
                    to,
                },
            };
            Box::pin(self.act_now(s, sub(action))).await?;
            now = self.fresh(s).await?;
            let shows = dial(&now).ok_or_else(gone)?.shows;
            aim += (minute as f32 - shows as f32 + 30.0).rem_euclid(60.0) - 30.0;
        }
        if in_halves {
            let set = |now: &Rendered| {
                now.elements
                    .iter()
                    .filter(|e| halves.contains(&e.r#ref))
                    .any(|e| half(e, names) == Some(hour >= 12) && (halves.len() == 1 || chosen(e)))
            };
            if !set(&now) {
                let other = now
                    .elements
                    .iter()
                    .filter(|e| halves.contains(&e.r#ref))
                    .find(|e| halves.len() == 1 || half(e, names) == Some(hour >= 12))
                    .map(|e| e.r#ref)
                    .ok_or_else(gone)?;
                Box::pin(self.act_now(s, sub(tap(other)))).await?;
                now = self.fresh(s).await?;
            }
            if !set(&now) && halves.iter().any(|h| now.index_of(*h).is_some()) {
                return Err(not_picked("the clock did not take the half of the day"));
            }
        }
        let shows = (
            part(&now, "hours").and_then(|(_, shows)| shows),
            dial(&now).ok_or_else(gone)?.shows,
        );
        if shows.0.is_some_and(|h| h != shown_hour) || shows.1 != minute {
            return Err(not_picked(format!(
                "the clock shows {}:{:02}, not {shown_hour:02}:{minute:02}",
                shows.0.map_or("?".to_string(), |h| h.to_string()),
                shows.1
            )));
        }
        Ok(())
    }
}

fn tap(r#ref: Ref) -> Action {
    Action::Tap {
        target: Target::Ref { r#ref },
        count: None,
        long: None,
        select: None,
    }
}

fn typing_plain(field: Ref, text: String) -> Action {
    Action::Type {
        text,
        into: Some(Target::Ref { r#ref: field }),
        mode: None,
        secret: false,
        submit: false,
        append: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phonedriver_core::testing::english_names;

    fn date(said: Option<Said>) -> Option<(Option<i32>, u32, Option<u32>)> {
        said.map(|s| (s.year, s.month, s.day))
    }

    #[test]
    fn a_text_names_a_day_a_day_without_its_year_or_a_month() {
        let en = english_names();
        let full = |y, m, d| Some((Some(y), m, Some(d)));
        assert_eq!(date(said("18 December 2026", &en)), full(2026, 12, 18));
        assert_eq!(
            date(said("Friday, December 18, 2026", &en)),
            full(2026, 12, 18)
        );
        assert_eq!(date(said("03 November 2025", &en)), full(2025, 11, 3));
        assert_eq!(
            date(said("Current selection: Jan 15, 2026", &en)),
            full(2026, 1, 15)
        );
        assert_eq!(
            date(said("Thursday, January 15", &en)),
            Some((None, 1, Some(15)))
        );
        assert_eq!(
            date(said("December 2026", &en)),
            Some((Some(2026), 12, None))
        );
        assert_eq!(said("2026", &en), None);
        assert_eq!(said("18 décembre 2026", &en), None);
        assert_eq!(said("Maybe 18, 2026", &en), None);
        assert_eq!(said("March 18, 2026 at 10:30", &en), None);
        assert_eq!(
            date(said("18, Wednesday, November 18, 2026", &en)),
            full(2026, 11, 18)
        );
        assert_eq!(said("1, Sunday, November 2, 2026", &en), None);
    }
}
