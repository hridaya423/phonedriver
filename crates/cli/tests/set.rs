use crate::fakes;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use fakes::OneDevice;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{AppId, Filled, TextInput};
use phonedriver_core::geometry::{Point, Scale};
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

const FIELD: &str = "android.widget.EditText";
const SWITCH: &str = "android.widget.Switch";
const BOX: &str = "android.widget.CheckBox";
const SLIDER: &str = "android.widget.SeekBar";
const SPINNER: &str = "android.widget.Spinner";
const TAB: &str = "com.google.android.material.tabs.TabLayout$TabView";
const RADIO: &str = "android.widget.RadioButton";
const BUTTON: &str = "android.widget.Button";
const TEXT: &str = "android.widget.TextView";

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

#[derive(Clone)]
struct N {
    key: String,
    class: &'static str,
    label: String,
    value: String,
    flags: String,
    at: [f32; 4],
    range: Option<(f32, f32, f32, &'static str)>,
    id: &'static str,
    within: Option<&'static str>,
    inert: bool,
    source: Option<String>,
}

fn n(key: impl Into<String>, class: &'static str, at: [f32; 4]) -> N {
    let key = key.into();
    N {
        label: key.clone(),
        key,
        class,
        value: String::new(),
        flags: String::new(),
        at,
        range: None,
        id: "",
        within: None,
        inert: false,
        source: None,
    }
}

impl N {
    fn label(mut self, label: impl Into<String>) -> N {
        self.label = label.into();
        self
    }
    fn value(mut self, value: impl Into<String>) -> N {
        self.value = value.into();
        self
    }
    fn flags(mut self, flags: &str) -> N {
        self.flags = flags.into();
        self
    }
    fn id(mut self, id: &'static str) -> N {
        self.id = id;
        self
    }
    fn within(mut self, key: &'static str) -> N {
        self.within = Some(key);
        self
    }
    fn inert(mut self) -> N {
        self.inert = true;
        self
    }
    fn source(mut self, source: &str) -> N {
        self.source = Some(source.to_string());
        self
    }
    fn on(self, on: bool) -> N {
        self.flags(if on { "cC" } else { "c" })
    }
}

fn drawn(nodes: &[N]) -> RawTree {
    let mut all = vec![
        json!({"p": -1, "w": 1, "cls": "android.widget.FrameLayout", "b": [0, 0, 360, 800], "f": "vVe"}),
    ];
    let dialog = nodes.iter().any(|n| n.key.starts_with("dialog "));
    if dialog {
        all.push(json!({"p": -1, "w": 2, "cls": "android.widget.FrameLayout", "b": [30, 300, 330, 520], "f": "vVe"}));
    }
    for n in nodes {
        let [x, y, w, h] = n.at;
        let (parent, window) = if n.key.starts_with("dialog ") {
            (1, 2)
        } else {
            let before = if dialog { 2 } else { 1 };
            let parent = n
                .within
                .and_then(|k| nodes.iter().position(|o| o.key == k))
                .map_or(0, |i| i + before);
            (parent, 1)
        };
        let mut one = json!({"p": parent, "w": window, "cls": n.class, "b": [x, y, x + w, y + h], "f": format!("vVe{}", n.flags), "a": ["tap"]});
        if n.class == FIELD {
            one["desc"] = json!(n.label);
            one["text"] = json!(n.value);
            one["a"] = json!(["tap", "set_text"]);
        } else if n.class == SLIDER && n.range.is_none() {
            one["desc"] = json!(n.value);
        } else {
            one["text"] = json!(n.label);
            if !n.value.is_empty() {
                one["sd"] = json!(n.value);
            }
        }
        if n.inert {
            one["a"] = json!([]);
        }
        if let Some(source) = &n.source {
            one["n"] = json!(source);
        }
        if let Some((cur, min, max, kind)) = n.range {
            one["range"] = json!({"cur": cur, "min": min, "max": max, "type": kind});
        }
        if !n.id.is_empty() {
            one["id"] = json!(n.id);
        }
        all.push(one);
    }
    let mut windows = vec![
        json!({"id": 1, "type": "application", "package": "com.example", "bounds": [0, 0, 360, 800]}),
    ];
    if dialog {
        windows.insert(
            0,
            json!({"id": 2, "type": "application", "package": "com.example", "bounds": [30, 300, 330, 520]}),
        );
    }
    let whole = json!({
        "windows": windows,
        "nodes": all,
    });
    RawTree::from_android_json(&whole.to_string(), Scale { density: 1.0 }).unwrap()
}

const PLANS: [&str; 3] = ["Free", "Pro", "Team"];
const DANGER: [&str; 2] = ["Keep", "Delete account"];

#[derive(Clone)]
struct Form {
    name: String,
    email: String,
    focus: Option<&'static str>,
    dark: bool,
    terms: bool,
    volume: f32,
    brightness: f32,
    dark_level: f32,
    plan: &'static str,
    danger: &'static str,
    open: Option<&'static str>,
    yearly: bool,
    text_me: bool,
    date: (i32, u32, u32),
    calendar: Option<(i32, u32, (i32, u32, u32))>,
    stubborn: Vec<&'static str>,
    /// A switch whose turning on raises the app's dialog, as a notification switch asks before it holds.
    asks: Option<&'static str>,
    asking: bool,
    dialog_button: &'static str,
    refuses_text: bool,
    /// A UIKit slider moves only under a drag that starts on its thumb, and its thumb moves further than the finger
    /// (its track is shorter than the element); Android's jumps to the finger.
    thumb_only: bool,
    /// The iOS 26 slider ignores a drag shorter than about 12 pt.
    dead_zone: bool,
    /// The iOS 26 slider on the iPhone 17 Simulator: it moves only under a drag that starts on its thumb, on a track
    /// inset by half its height; the first 13 points move nothing, then a percent for every 3.3; and the thumb runs
    /// on after the finger lifts by 26 points for each point a millisecond the finger was still moving.
    coasts: bool,
    /// The date button sits in a row of the field's name, as an iOS form puts it (`cell "Date"`).
    date_in_row: bool,
    /// The billing period is an iOS segmented control: buttons, one of them selected.
    segments: bool,
    /// The plan is a SwiftUI menu in a form: a row "Plan" around a button "Plan, Free" that has no value.
    menu_in_row: bool,
    /// React Native's form: a `Text` on the switch's row and over the slider and the picker, which have no name of
    /// their own, and a picker that is a new element after each choice.
    beside: bool,
    /// Flutter's slider: a node the size of its thumb, at the thumb, its share in its description, in steps of ten.
    thumb_node: bool,
    /// The theme switch reveals a slider of its own and moves every control below it down a row, as a settings screen
    /// that inserts a section does.
    reveals: bool,
    /// A control whose new state the screen shows only after this many reads of it, as an app that repaints its row a
    /// moment after it answers the tap does.
    late: Option<(&'static str, usize)>,
    /// A control whose tap turns it on and whose screen shows it back in its old state on the next read, as a form
    /// whose validation refuses the change does.
    rolls_back: Option<&'static str>,
    /// The two text fields carry the platform's own identity, as a read reports one (`n`), so one request can name both
    /// of them (decision D1357).
    identities: bool,
    /// A password field under the form, which no read of it shows the text of.
    password: bool,
    password_value: String,
}

fn top(i: usize) -> f32 {
    60.0 + 60.0 * i as f32
}

fn row(i: usize) -> [f32; 4] {
    [0.0, top(i), 360.0, 50.0]
}

fn days_in(year: i32, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Form {
    fn new() -> Form {
        Form {
            name: String::new(),
            email: String::new(),
            focus: None,
            dark: false,
            terms: false,
            volume: 30.0,
            brightness: 3.0,
            dark_level: 2.0,
            plan: "Free",
            danger: "Keep",
            open: None,
            yearly: false,
            text_me: false,
            date: (2026, 1, 15),
            calendar: None,
            stubborn: Vec::new(),
            asks: None,
            asking: false,
            dialog_button: "Not now",
            refuses_text: false,
            thumb_only: false,
            dead_zone: false,
            coasts: false,
            date_in_row: false,
            segments: false,
            menu_in_row: false,
            beside: false,
            thumb_node: false,
            reveals: false,
            late: None,
            rolls_back: None,
            identities: false,
            password: false,
            password_value: String::new(),
        }
    }

    fn draw(&self) -> Vec<N> {
        if let Some((year, month, chosen)) = self.calendar {
            let mut all = vec![
                n("year", BUTTON, [10.0, 240.0, 140.0, 48.0])
                    .label(format!("{} {year}", MONTHS[month as usize - 1]))
                    .id("android:id/date_picker_header_year"),
                n("back", BUTTON, [250.0, 240.0, 48.0, 48.0])
                    .label("Previous month")
                    .id("android:id/prev"),
                n("forward", BUTTON, [300.0, 240.0, 48.0, 48.0])
                    .label("Next month")
                    .id("android:id/next"),
            ];
            for day in 1..=days_in(year, month) {
                let i = day - 1;
                let on = (year, month, day) == chosen;
                all.push(
                    n(
                        format!("day {day}"),
                        BUTTON,
                        [
                            12.0 + 48.0 * (i % 7) as f32,
                            300.0 + 48.0 * (i / 7) as f32,
                            48.0,
                            48.0,
                        ],
                    )
                    .label(format!("{day:02} {} {year}", MONTHS[month as usize - 1]))
                    .flags(if on { "s" } else { "" }),
                );
            }
            all.push(
                n("cancel", BUTTON, [150.0, 700.0, 100.0, 48.0])
                    .label("Cancel")
                    .id("android:id/button2"),
            );
            all.push(
                n("confirm", BUTTON, [260.0, 700.0, 90.0, 48.0])
                    .label("OK")
                    .id("android:id/button1"),
            );
            return all;
        }
        let focused = |key: &str| if self.focus == Some(key) { "F" } else { "" };
        let shift = |i: usize| {
            if self.reveals && self.dark && i >= 5 {
                i + 1
            } else {
                i
            }
        };
        let identity = |key: &str| -> Option<String> {
            self.identities.then(|| match key {
                "name" => "101".into(),
                "email" => "102".into(),
                _ => "103".into(),
            })
        };
        let field = |key: &str, label: &str, value: &str, at: [f32; 4]| {
            let one = n(key, FIELD, at)
                .label(label)
                .value(value)
                .flags(&format!("E{}", focused(key)));
            match identity(key) {
                Some(source) => one.source(&source),
                None => one,
            }
        };
        let mut all = vec![
            field("name", "Name", &self.name.clone(), row(0)),
            field("email", "Email", &self.email.clone(), row(1)),
        ];
        if self.password {
            all.push(
                n("password", FIELD, row(11))
                    .label("Password")
                    .value(self.password_value.clone())
                    .flags(&format!("EP{}", focused("password"))),
            );
        }
        if self.beside {
            all.push(
                n("dark label", TEXT, [0.0, top(2), 150.0, 50.0])
                    .label("Dark theme")
                    .inert(),
            );
            all.push(
                n("dark", SWITCH, [200.0, top(2), 80.0, 50.0])
                    .label("")
                    .on(self.dark),
            );
        } else {
            all.push(n("dark", SWITCH, row(2)).label("Dark theme").on(self.dark));
        }
        all.push(n("terms", BOX, row(3)).label("Accept terms").on(self.terms));
        let under = |i: usize| [0.0, top(i) + 20.0, 360.0, 25.0];
        let mut volume = if self.thumb_node {
            let thumb = 24.0 + self.volume / 100.0 * 312.0;
            n("volume", SLIDER, [thumb - 24.0, top(4) + 20.0, 48.0, 48.0])
                .label("")
                .value(format!("{}%", self.volume))
        } else if self.beside {
            n("volume", SLIDER, under(4)).label("")
        } else {
            n("volume", SLIDER, row(4)).label("Volume")
        };
        if self.beside || self.thumb_node {
            all.push(
                n("volume label", TEXT, [0.0, top(4), 360.0, 20.0])
                    .label(format!("Volume {}", self.volume / 10.0))
                    .inert(),
            );
        }
        if !self.thumb_node {
            volume.range = Some((self.volume, 0.0, 100.0, "percent"));
        }
        let mut brightness = n("brightness", SLIDER, row(shift(5))).label("Brightness");
        brightness.range = Some((self.brightness, 0.0, 10.0, "int"));
        all.push(volume);
        if self.reveals && self.dark {
            let mut level = n("dark level", SLIDER, row(5)).label("Dark level");
            level.range = Some((self.dark_level, 0.0, 10.0, "int"));
            all.push(level);
        }
        all.push(brightness);
        if self.beside {
            all.push(
                n("plan label", TEXT, [0.0, top(shift(6)), 360.0, 20.0])
                    .label("Plan")
                    .inert(),
            );
            let mut plan = n("plan", SPINNER, under(shift(6))).label(self.plan);
            plan.source = Some(format!("plan {}", self.plan));
            all.push(plan);
        } else if self.menu_in_row {
            all.push(n("plan_row", "android.widget.LinearLayout", row(shift(6))).label("Plan"));
            all.push(
                n("plan", BUTTON, [200.0, top(shift(6)), 160.0, 50.0])
                    .label(format!("Plan, {}", self.plan))
                    .within("plan_row"),
            );
        } else {
            all.push(
                n("plan", SPINNER, row(shift(6)))
                    .label("Plan")
                    .value(self.plan),
            );
        }
        all.push(
            n("danger", SPINNER, row(shift(7)))
                .label("Account")
                .value(self.danger),
        );
        let tab = if self.segments { BUTTON } else { TAB };
        all.push(
            n("monthly", tab, [0.0, top(shift(8)), 180.0, 50.0])
                .label("Monthly")
                .flags(if self.yearly { "" } else { "s" }),
        );
        all.push(
            n("yearly", tab, [180.0, top(shift(8)), 180.0, 50.0])
                .label("Yearly")
                .flags(if self.yearly { "s" } else { "" }),
        );
        all.push(
            n("email_me", RADIO, [0.0, top(shift(9)), 180.0, 50.0])
                .label("Email me")
                .on(!self.text_me),
        );
        all.push(
            n("text_me", RADIO, [180.0, top(shift(9)), 180.0, 50.0])
                .label("Text me")
                .on(self.text_me),
        );
        let (y, m, d) = self.date;
        let shown = format!("{d} {} {y}", MONTHS[m as usize - 1]);
        if self.date_in_row {
            all.push(n("date_row", "android.widget.LinearLayout", row(shift(10))).label("Date"));
            all.push(
                n("date", BUTTON, [240.0, top(shift(10)), 120.0, 50.0])
                    .label("Date Picker")
                    .value(shown)
                    .within("date_row"),
            );
        } else {
            all.push(n("date", BUTTON, row(shift(10))).label("Date").value(shown));
        }
        if self.asking {
            all.push(
                n("dialog title", TEXT, [40.0, 320.0, 280.0, 50.0]).label("Allow notifications?"),
            );
            all.push(
                n("dialog not now", BUTTON, [40.0, 440.0, 130.0, 50.0]).label(self.dialog_button),
            );
        }
        if let Some(menu) = self.open {
            let (from, options): (usize, &[&str]) = match menu {
                "plan" => (6, &PLANS),
                _ => (7, &DANGER),
            };
            for (k, option) in options.iter().enumerate() {
                all.push(
                    n(
                        format!("option {option}"),
                        TEXT,
                        [60.0, top(shift(from)) + 50.0 + 50.0 * k as f32, 200.0, 50.0],
                    )
                    .label(*option),
                );
            }
        }
        all
    }

    fn tree(&self) -> RawTree {
        drawn(&self.draw())
    }

    fn tap(&mut self, key: &str) {
        if let Some(option) = key.strip_prefix("option ") {
            match self.open.take() {
                Some("plan") => self.plan = PLANS.into_iter().find(|p| *p == option).unwrap(),
                _ => self.danger = DANGER.into_iter().find(|p| *p == option).unwrap(),
            }
            return;
        }
        self.open = None;
        if let Some((year, month, chosen)) = self.calendar {
            let step = |by: i32| {
                let at = year * 12 + month as i32 - 1 + by;
                (at.div_euclid(12), at.rem_euclid(12) as u32 + 1)
            };
            match key {
                "back" => {
                    let (y, m) = step(-1);
                    self.calendar = Some((y, m, chosen));
                }
                "forward" => {
                    let (y, m) = step(1);
                    self.calendar = Some((y, m, chosen));
                }
                "confirm" => {
                    self.date = chosen;
                    self.calendar = None;
                }
                "cancel" => self.calendar = None,
                _ => {
                    if let Some(day) = key.strip_prefix("day ") {
                        self.calendar = Some((year, month, (year, month, day.parse().unwrap())));
                    }
                }
            }
            return;
        }
        if self.asking {
            self.asking = key != "dialog not now";
            return;
        }
        if self.asks == Some(key) {
            self.asking = true;
        }
        match key {
            "name" => self.focus = Some("name"),
            "email" => self.focus = Some("email"),
            "password" => self.focus = Some("password"),
            "dark" if !self.stubborn.contains(&"dark") => self.dark = !self.dark,
            "terms" if !self.stubborn.contains(&"terms") => self.terms = !self.terms,
            "plan" => self.open = Some("plan"),
            "danger" => self.open = Some("danger"),
            "monthly" => self.yearly = false,
            "yearly" => self.yearly = true,
            "email_me" => self.text_me = false,
            "text_me" => self.text_me = true,
            "date" => self.calendar = Some((self.date.0, self.date.1, self.date)),
            _ => {}
        }
    }

    fn slide(&mut self, key: &str, from: Point, at: Point, speed: f32) {
        if self.stubborn.contains(&"volume") {
            self.volume = (self.volume + 2.0).min(100.0);
            return;
        }
        if self.coasts && key == "volume" {
            let thumb = 25.0 + self.volume / 100.0 * 310.0;
            if (from.x - thumb).abs() > 14.0 {
                return;
            }
            let d = at.x - from.x + 26.0 * speed;
            let moved = (d.abs() - 13.0).max(0.0) / 3.3 * d.signum();
            self.volume = (self.volume + moved).round().clamp(0.0, 100.0) + 0.0;
            return;
        }
        if self.thumb_node && key == "volume" {
            if (from.x - (24.0 + self.volume / 100.0 * 312.0)).abs() > 24.0 {
                return;
            }
            self.volume = (((at.x - 24.0) / 312.0).clamp(0.0, 1.0) * 10.0).round() * 10.0;
            return;
        }
        let thumb = 360.0
            * match key {
                "volume" => self.volume / 100.0,
                "dark level" => self.dark_level / 10.0,
                _ => self.brightness / 10.0,
            };
        if self.thumb_only && (from.x - thumb).abs() > 20.0 {
            return;
        }
        if self.dead_zone && (at.x - from.x).abs() < 12.0 {
            return;
        }
        let share = if self.thumb_only {
            ((self.volume / 100.0 * 360.0 + 1.3 * (at.x - from.x)) / 360.0).clamp(0.0, 1.0)
        } else {
            (at.x / 360.0).clamp(0.0, 1.0)
        };
        match key {
            "volume" => self.volume = (share * 100.0).round(),
            "dark level" => self.dark_level = (share * 10.0).round(),
            _ => self.brightness = (share * 10.0).round(),
        }
    }

    fn text(&mut self, text: &str) {
        if self.refuses_text {
            return;
        }
        match self.focus {
            Some("name") => self.name = text.into(),
            Some("email") => self.email = text.into(),
            Some("password") => self.password_value = text.into(),
            _ => {}
        }
    }
}

struct Rig {
    daemon: Arc<Daemon>,
    form: Arc<Mutex<Form>>,
    taps: Arc<Mutex<Vec<String>>>,
    fake: Arc<FakeDevice>,
    _home: tempfile::TempDir,
}

fn rig(form: Form) -> Rig {
    let form = Arc::new(Mutex::new(form));
    let taps = Arc::new(Mutex::new(Vec::new()));
    let fake = Arc::new(FakeDevice::new(vec![form.lock().unwrap().tree()]));
    let (f, log) = (form.clone(), taps.clone());
    fake.on_gesture(move |g| {
        let path = g.fingers.first()?;
        let (from, to) = (path.first()?.at, path.last()?.at);
        let mut form = f.lock().unwrap();
        let at = |p: Point| {
            move |n: &N| {
                (n.at[0]..n.at[0] + n.at[2]).contains(&p.x)
                    && (n.at[1]..n.at[1] + n.at[3]).contains(&p.y)
            }
        };
        let drawn = form.draw();
        let thumb = drawn
            .iter()
            .find(|n| form.thumb_node && n.key == "volume")
            .filter(|n| at(from)(n) && from != to)
            .map(|n| n.key.clone());
        let hit = thumb.or_else(|| drawn.into_iter().rev().find(|n| at(to)(n)).map(|n| n.key));
        match hit {
            Some(key) if key == "volume" || key == "brightness" || key == "dark level" => {
                log.lock().unwrap().push(format!("slide {key}"));
                let speed = path.windows(2).last().map_or(0.0, |w| {
                    (w[1].at.x - w[0].at.x) / w[1].t_ms.saturating_sub(w[0].t_ms).max(1) as f32
                });
                form.slide(&key, from, to, speed);
            }
            Some(key) => {
                log.lock().unwrap().push(key.clone());
                let before = form.tree();
                let original = form
                    .rolls_back
                    .is_some_and(|back| key == back)
                    .then(|| (*form).clone());
                form.tap(&key);
                let after = form.tree();
                let mut shown = Vec::new();
                if let Some((late, reads)) = form.late
                    && key == late
                {
                    for _ in 0..reads {
                        shown.push(before.clone());
                    }
                }
                shown.push(after);
                if let Some(original) = original {
                    shown.push(before);
                    *form = original;
                }
                return Some(shown);
            }
            None => log.lock().unwrap().push(format!("{},{}", to.x, to.y)),
        }
        Some(vec![form.tree()])
    });
    let f = form.clone();
    fake.on_text(move |t| {
        let (TextInput::Paste(text)
        | TextInput::PasteSecret(text)
        | TextInput::SetValue(text)
        | TextInput::SetSecret(text)
        | TextInput::Keystrokes(text)) = t;
        let mut form = f.lock().unwrap();
        form.text(text);
        Some(vec![form.tree()])
    });
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    Rig {
        daemon,
        form,
        taps,
        fake,
        _home: home,
    }
}

fn pairs(fields: &[(&str, &str)]) -> Value {
    json!({"kind": "set", "fields": fields.iter().map(|(f, v)| json!({"field": {"text": f}, "value": v})).collect::<Vec<_>>()})
}

impl Rig {
    /// What the platform does with a `fill`: it writes each field it is given into the form's node of that identity,
    /// and stops at the field numbered by `refusing`, as an app that takes some fields and not others does.
    fn filling(&self, refusing: Option<usize>) {
        let form = self.form.clone();
        self.fake.on_fill(move |fields| {
            let mut form = form.lock().unwrap();
            let wrote = refusing.unwrap_or(fields.len()).min(fields.len());
            for f in &fields[..wrote] {
                match f.node.source_id.as_deref() {
                    Some("101") => form.name = f.text.clone(),
                    Some("102") => form.email = f.text.clone(),
                    _ => {}
                }
            }
            (Filled { set: wrote }, Some(vec![form.tree()]))
        });
    }

    async fn set(&self, fields: &[(&str, &str)]) -> Result<Value, RpcError> {
        self.daemon.call("s", "snapshot", json!({})).await.unwrap();
        self.daemon
            .call("s", "act", json!({"action": pairs(fields)}))
            .await
    }

    async fn batched(&self, fields: &[(&str, &str)], approval: Option<&str>) -> Value {
        self.daemon.call("s", "snapshot", json!({})).await.unwrap();
        let mut params = json!({"steps": [pairs(fields)]});
        if let Some(a) = approval {
            params["approval"] = json!(a);
        }
        self.daemon.call("s", "batch", params).await.unwrap()
    }

    fn taps(&self) -> Vec<String> {
        self.taps.lock().unwrap().clone()
    }
}

fn line(field: &str, shows: &str) -> Value {
    json!({"field": format!("\"{field}\""), "shows": shows})
}

/// How many fields each `fill` the device was sent named.
fn fills(rig: &Rig) -> Vec<usize> {
    rig.fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Fill(_, n) => Some(n),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_set_types_a_text_field_and_turns_a_switch_and_a_checkbox_on_and_reads_each_back() {
    let rig = rig(Form::new());
    let r = rig
        .set(&[
            ("Name", "Ada Lovelace"),
            ("Dark theme", "on"),
            ("Accept terms", "on"),
        ])
        .await
        .unwrap();
    assert_eq!(
        r["fields"],
        json!([
            line("Name", "Ada Lovelace"),
            line("Dark theme", "on"),
            line("Accept terms", "on")
        ]),
        "{r}"
    );
    let form = rig.form.lock().unwrap();
    assert_eq!(form.name, "Ada Lovelace");
    assert!(form.dark && form.terms);
    assert_eq!(rig.taps(), ["name", "dark", "terms"]);
}

/// The theme switch reveals a slider of its own and moves every control under it down a row, so the "Brightness"
/// field after it names a slider that is no longer on the row it was read on. Each field is resolved on the screen
/// the field before it left: the brightness slider at its new row, then the revealed one. Resolving on the screen
/// the switch was found on drags the revealed slider in the brightness slider's place and leaves the brightness
/// slider as it was.
#[tokio::test]
async fn a_field_after_a_non_text_write_is_resolved_on_the_screen_that_write_left() {
    let mut form = Form::new();
    form.reveals = true;
    let rig = rig(form);
    let r = rig
        .set(&[
            ("Dark theme", "on"),
            ("Brightness", "8"),
            ("Dark level", "7"),
        ])
        .await
        .unwrap();
    assert_eq!(
        r["fields"],
        json!([
            line("Dark theme", "on"),
            line("Brightness", "8"),
            line("Dark level", "7")
        ]),
        "{r}"
    );
    let taps = rig.taps();
    assert_eq!(taps.first().map(String::as_str), Some("dark"), "{taps:?}");
    assert!(
        taps.iter().any(|t| t == "slide brightness"),
        "the brightness slider was not the one dragged: {taps:?}"
    );
    let form = rig.form.lock().unwrap();
    assert!(form.dark);
    assert_eq!(form.brightness, 8.0, "{taps:?}");
    assert_eq!(form.dark_level, 7.0, "{taps:?}");
    assert_eq!(form.volume, 30.0, "{taps:?}");
}

#[tokio::test]
async fn a_set_stops_before_its_next_field_when_its_client_goes_away() {
    let rig = rig(Form::new());
    rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
    let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watch = {
        let (gone, fake) = (gone.clone(), rig.fake.clone());
        tokio::spawn(async move {
            while !fake.calls().iter().any(|c| matches!(c, Call::Gesture(_))) {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            gone.store(true, std::sync::atomic::Ordering::SeqCst);
        })
    };
    let fields = [("Dark theme", "on"), ("Accept terms", "on")];
    let _ = phonedriver::daemon::progress::hung_up_by(
        Some(gone),
        rig.daemon
            .call("s", "act", json!({"action": pairs(&fields)})),
    )
    .await;
    watch.await.unwrap();
    assert_eq!(rig.taps(), ["dark"], "the field after the hang-up was set");
    assert!(!rig.form.lock().unwrap().terms);
}

#[tokio::test]
async fn text_given_as_a_secret_is_typed_and_never_comes_back_in_the_reply() {
    let rig = rig(Form::new());
    rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
    let action = json!({"kind": "set", "fields": [
        {"field": {"text": "Name"}, "value": "hunter2-hunter2", "secret": true},
    ]});
    let r = rig
        .daemon
        .call("s", "act", json!({"action": action}))
        .await
        .unwrap();
    assert!(!r.to_string().contains("hunter2"), "{r}");
    assert_eq!(rig.form.lock().unwrap().name, "hunter2-hunter2");
    assert!(
        rig.fake
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Text(TextInput::SetSecret(_)))),
        "{:?}",
        rig.fake.calls()
    );
}

/// D1357: the leading native text fields of one `set` are written by one request, and the screen that request is
/// settled with is where each of them is read: no field is tapped, nothing is typed, and the values land in the fields
/// the caller named them for.
#[tokio::test]
async fn two_native_text_fields_are_written_by_one_request_and_read_back_from_one_screen() {
    let mut form = Form::new();
    form.identities = true;
    let rig = rig(form);
    rig.filling(None);
    let r = rig
        .set(&[("Name", "Ada Lovelace"), ("Email", "ada@example.com")])
        .await
        .unwrap();
    assert_eq!(
        r["fields"],
        json!([
            line("Name", "Ada Lovelace"),
            line("Email", "ada@example.com")
        ]),
        "{r}"
    );
    assert_eq!(
        rig.fake.calls(),
        vec![Call::Fill(AppId("com.example".into()), 2)],
        "one request, and not a tap or a key on the glass"
    );
    let form = rig.form.lock().unwrap();
    assert_eq!(form.name, "Ada Lovelace");
    assert_eq!(form.email, "ada@example.com");
}

/// D1357: a field the one request refuses, and a field whose text does not read back, are set the way they always
/// have, and so is every field after them.
#[tokio::test]
async fn a_field_the_one_request_refuses_or_did_not_write_is_set_the_way_it_always_has() {
    let mut form = Form::new();
    form.identities = true;
    let refused = rig(form.clone());
    refused.filling(Some(1));
    let r = refused
        .set(&[("Name", "Ada Lovelace"), ("Email", "ada@example.com")])
        .await
        .unwrap();
    assert_eq!(
        r["fields"],
        json!([
            line("Name", "Ada Lovelace"),
            line("Email", "ada@example.com")
        ]),
        "{r}"
    );
    assert_eq!(refused.taps(), ["email"], "the refused field was typed");
    let mut form = Form::new();
    form.identities = true;
    let misread = rig(form);
    let f = misread.form.clone();
    misread.fake.on_fill(move |fields| {
        let mut form = f.lock().unwrap();
        form.name = fields[0].text.clone();
        (Filled { set: fields.len() }, Some(vec![form.tree()]))
    });
    let r = misread
        .set(&[("Name", "Ada Lovelace"), ("Email", "ada@example.com")])
        .await
        .unwrap();
    assert_eq!(
        r["fields"],
        json!([
            line("Name", "Ada Lovelace"),
            line("Email", "ada@example.com")
        ]),
        "{r}"
    );
    assert_eq!(misread.taps(), ["email"], "the field that read back empty");
}

/// D1357: a field marked secret is never in the one request, and its text is in no reply and in nothing the device was
/// sent.
#[tokio::test]
async fn a_secret_field_is_never_in_the_one_request_and_its_text_is_nowhere() {
    let mut form = Form::new();
    form.identities = true;
    form.password = true;
    let rig = rig(form);
    rig.filling(None);
    rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
    let action = json!({"kind": "set", "fields": [
        {"field": {"text": "Name"}, "value": "Ada Lovelace"},
        {"field": {"text": "Email"}, "value": "ada@example.com"},
        {"field": {"text": "Password"}, "value": "hunter2-hunter2", "secret": true},
    ]});
    let r = rig
        .daemon
        .call("s", "act", json!({"action": action}))
        .await
        .unwrap();
    assert_eq!(
        fills(&rig),
        vec![2],
        "the two fields before it, and no secret among them"
    );
    assert_eq!(rig.form.lock().unwrap().password_value, "hunter2-hunter2");
    assert!(!r.to_string().contains("hunter2"), "{r}");
    assert!(
        !format!("{:?}", rig.fake.calls()).contains("hunter2"),
        "{:?}",
        rig.fake.calls()
    );
}

/// D1357: plain text for a password field is refused as before, with nothing sent in one request and nothing after it.
#[tokio::test]
async fn a_password_field_stops_the_run_before_it() {
    let mut form = Form::new();
    form.identities = true;
    form.password = true;
    let rig = rig(form);
    rig.filling(None);
    let e = rig
        .set(&[
            ("Name", "Ada Lovelace"),
            ("Password", "hunter2-hunter2"),
            ("Email", "ada@example.com"),
        ])
        .await
        .unwrap_err();
    assert_eq!(e.code, -32020, "{e:?}");
    assert!(!format!("{e:?}").contains("hunter2"), "{e:?}");
    assert!(
        !rig.fake.calls().iter().any(|c| matches!(c, Call::Fill(..))),
        "one field before the password is no run: {:?}",
        rig.fake.calls()
    );
    let form = rig.form.lock().unwrap();
    assert_eq!(
        (form.password_value.as_str(), form.email.as_str()),
        ("", "")
    );
}

#[tokio::test]
async fn a_tap_the_guard_holds_stops_the_set_and_a_set_cannot_go_around_it() {
    let rig = rig(Form::new());
    let r = rig
        .batched(&[("Name", "Ada"), ("Account", "Delete account")], None)
        .await;
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["failed"]["error"]["code"], -32019, "{r}");
    assert_eq!(
        r["failed"]["set"]["done"],
        json!([line("Name", "Ada")]),
        "{r}"
    );
    assert_eq!(rig.form.lock().unwrap().danger, "Keep");
    assert!(!rig.taps().contains(&"option Delete account".to_string()));
    let r = rig
        .batched(
            &[("Name", "Ada"), ("Account", "Delete account")],
            Some("autonomous"),
        )
        .await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(rig.form.lock().unwrap().danger, "Delete account");
}

#[tokio::test]
async fn an_order_between_fields_never_taps_what_the_guard_would_ask_about() {
    let mut form = Form::new();
    form.asks = Some("dark");
    form.dialog_button = "Delete account";
    let rig = rig(form);
    rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
    let r = rig
        .daemon
        .call(
            "s",
            "batch",
            json!({
                "steps": [pairs(&[("Dark theme", "on"), ("Accept terms", "on")])],
                "expect": ["dismiss:\"Delete account\""]
            }),
        )
        .await
        .unwrap();
    assert_eq!(r["failed"]["error"]["code"], -32019, "{r}");
    assert_eq!(
        r["failed"]["set"]["done"],
        json!([line("Dark theme", "on")]),
        "{r}"
    );
    assert_eq!(rig.taps(), ["dark"]);
}

/// A sign-up form: each field's label, what it holds, and whether it hides its text. The note under the fields shows
/// the password in the clear, as an app's "show password" does.
#[derive(Clone)]
struct SignUp {
    fields: Vec<(&'static str, String, bool)>,
    focus: Option<usize>,
}

impl SignUp {
    fn new() -> SignUp {
        SignUp {
            fields: [
                ("Full name", false),
                ("Email address", false),
                ("Phone number", false),
                ("Password", true),
                ("City", false),
                ("ZIP code", false),
                ("Promo code", false),
                ("Confirm password", true),
            ]
            .into_iter()
            .map(|(label, hidden)| (label, String::new(), hidden))
            .collect(),
            focus: None,
        }
    }

    fn tree(&self) -> RawTree {
        let mut nodes = vec![
            json!({"p": -1, "w": 1, "cls": "android.widget.FrameLayout", "b": [0, 0, 360, 800], "f": "vVe"}),
        ];
        for (i, (label, value, hidden)) in self.fields.iter().enumerate() {
            let focused = if self.focus == Some(i) { "F" } else { "" };
            let secure = if *hidden { "P" } else { "" };
            let shown = if *hidden {
                "•".repeat(value.chars().count())
            } else {
                value.clone()
            };
            let top = 60 * i + 20;
            nodes.push(json!({"p": 0, "w": 1, "cls": FIELD, "desc": label, "text": shown,
                "b": [0, top, 360, top + 50], "f": format!("vVeE{secure}{focused}"), "a": ["tap", "set_text"]}));
        }
        if let Some((_, password, _)) = self
            .fields
            .iter()
            .find(|f| f.0 == "Password" && !f.1.is_empty())
        {
            nodes.push(
                json!({"p": 0, "w": 1, "cls": TEXT, "text": format!("You typed {password}"),
                "b": [0, 600, 360, 650], "f": "vVe"}),
            );
        }
        let whole = json!({
            "windows": [{"id": 1, "type": "application", "package": "com.example", "bounds": [0, 0, 360, 800]}],
            "nodes": nodes,
        });
        RawTree::from_android_json(&whole.to_string(), Scale { density: 1.0 }).unwrap()
    }

    fn holds(&self, label: &str) -> &str {
        &self.fields.iter().find(|f| f.0 == label).unwrap().1
    }
}

struct Signing {
    daemon: Arc<Daemon>,
    form: Arc<Mutex<SignUp>>,
    fake: Arc<FakeDevice>,
    source: Arc<dyn phonedriver::daemon::DeviceSource>,
    _home: tempfile::TempDir,
}

fn signing() -> Signing {
    let form = Arc::new(Mutex::new(SignUp::new()));
    let fake = Arc::new(FakeDevice::new(vec![form.lock().unwrap().tree()]));
    let f = form.clone();
    fake.on_gesture(move |g| {
        let at = g.fingers.first()?.last()?.at;
        let mut form = f.lock().unwrap();
        let row = ((at.y - 20.0) / 60.0).floor();
        form.focus = (row >= 0.0 && (row as usize) < form.fields.len()).then_some(row as usize);
        Some(vec![form.tree()])
    });
    let f = form.clone();
    fake.on_text(move |t| {
        let (TextInput::Paste(text)
        | TextInput::PasteSecret(text)
        | TextInput::SetValue(text)
        | TextInput::SetSecret(text)
        | TextInput::Keystrokes(text)) = t;
        let mut form = f.lock().unwrap();
        let i = form.focus?;
        form.fields[i].1 = text.clone();
        Some(vec![form.tree()])
    });
    let home = tempfile::tempdir().unwrap();
    let source: Arc<dyn phonedriver::daemon::DeviceSource> = Arc::new(OneDevice(fake.clone()));
    let daemon = Daemon::new(
        source.clone(),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    Signing {
        daemon,
        form,
        fake,
        source,
        _home: home,
    }
}

impl Signing {
    async fn persona(&self, persona: &str, fields: Value) -> Result<Value, RpcError> {
        self.daemon.call("s", "snapshot", json!({})).await.unwrap();
        self.daemon
            .call(
                "s",
                "act",
                json!({"action": {"kind": "set", "persona": persona, "fields": fields}}),
            )
            .await
    }
}

const LEAP_PASSWORD: &str = "Pd-Leap-0229-pw!";

#[tokio::test]
async fn a_persona_fills_every_field_it_knows_and_leaves_the_others() {
    let rig = signing();
    let r = rig.persona("leap-day", json!([])).await.unwrap();
    let form = rig.form.lock().unwrap().clone();
    assert_eq!(form.holds("Full name"), "Leap Day");
    assert_eq!(form.holds("Email address"), "leap.day+0229@example.com");
    assert_eq!(form.holds("Phone number"), "+1 555 0229");
    assert_eq!(form.holds("City"), "Leapfrog");
    assert_eq!(form.holds("ZIP code"), "02290");
    assert_eq!(form.holds("Password"), LEAP_PASSWORD);
    assert_eq!(form.holds("Confirm password"), LEAP_PASSWORD);
    assert_eq!(form.holds("Promo code"), "");
    let fields = r["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 7, "{r}");
    assert_eq!(fields[0], line("Full name", "Leap Day"), "{r}");
    assert_eq!(fields[3], line("Password", "•••"), "{r}");
    assert_eq!(
        r["summary"], "set 7 fields as leap-day · no persona value for \"Promo code\"",
        "{r}"
    );
    assert!(!r.to_string().contains(LEAP_PASSWORD), "{r}");
    let seen = rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
    assert!(seen.to_string().contains("You typed •••"), "{seen}");
    assert!(!seen.to_string().contains(LEAP_PASSWORD), "{seen}");
    assert!(
        !format!("{:?}", rig.fake.calls()).contains(LEAP_PASSWORD),
        "the password went to the device as a secret"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn set_persona_on_the_command_line_is_saved_by_name_and_replayed_without_a_secret_in_the_file()
 {
    let rig = signing();
    let (home, socket) = crate::replay::served_from(rig.source.clone()).await;
    let (ok, said) = crate::replay::run(&home, &socket, &["set", "--persona", "nobody"]).await;
    assert!(
        !ok && said.contains("`nobody` is not a persona") && said.contains("leap-day"),
        "{said}"
    );
    let (ok, said) = crate::replay::run(
        &home,
        &socket,
        &["set", "--persona", "leap-day", "Promo code=SAVE10"],
    )
    .await;
    assert!(ok, "{said}");
    assert!(
        said.contains("\"Full name\" Leap Day") && !said.contains(LEAP_PASSWORD),
        "{said}"
    );
    let file = home.path().join("signup.steps");
    let path = file.to_str().unwrap();
    let (ok, said) = crate::replay::run(&home, &socket, &["save", path]).await;
    assert!(ok, "{said}");
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(
        saved.contains(r#""persona":"leap-day""#) && saved.contains("SAVE10"),
        "{saved}"
    );
    assert!(
        !saved.contains(LEAP_PASSWORD) && !saved.contains("Leap Day"),
        "{saved}"
    );
    {
        let mut form = rig.form.lock().unwrap();
        *form = SignUp::new();
        rig.fake.set_tree(form.tree());
    }
    let (ok, said) = crate::replay::run(&home, &socket, &["replay", path]).await;
    assert!(ok, "{said}");
    let form = rig.form.lock().unwrap().clone();
    assert_eq!(form.holds("Full name"), "Leap Day", "{said}");
    assert_eq!(form.holds("Password"), LEAP_PASSWORD);
    assert_eq!(form.holds("Promo code"), "SAVE10");
}

/// Whether the daemon under this run proves a `set`'s native controls from the reads each tap left instead of
/// settling after every tap: the switch `set` reads, so `PHONEDRIVER_SET_EARLY_TOGGLES=1` runs these same tests on
/// the other path, and each of them holds on both.
fn proving() -> bool {
    std::env::var("PHONEDRIVER_SET_EARLY_TOGGLES").is_ok_and(|asked| asked != "0")
}

/// A `set` that stopped on a field, however the daemon says it: a single `act` is refused with the error itself
/// (`-32029`, `not_set`) and carries the stop in its `data`, and a reply would carry it in `stopped`.
struct Stopped {
    code: i32,
    field: Value,
    done: Value,
    not_tried: Value,
    said: String,
}

fn stopped(r: Result<Value, RpcError>) -> Stopped {
    let (code, field, done, not_tried, said) = match r {
        Err(e) => (
            e.code,
            e.data["set"]["field"].clone(),
            e.data["set"]["done"].clone(),
            e.data["set"]["not_tried"].clone(),
            e.to_json().to_string(),
        ),
        Ok(reply) => (
            reply["stopped"]["error"]["code"]
                .as_i64()
                .unwrap_or_default() as i32,
            reply["stopped"]["set"]["field"].clone(),
            reply["stopped"]["set"]["done"].clone(),
            reply["stopped"]["set"]["not_tried"].clone(),
            reply.to_string(),
        ),
    };
    Stopped {
        code,
        field,
        done,
        not_tried,
        said,
    }
}

/// A run of native controls is set from the state each tap left: the reply names every field, the app holds every
/// state, and the three taps go once each, in order.
///
/// The work the one call is held to is the same three controls set one field per call, measured in the same run on a
/// fixture of its own: with `PHONEDRIVER_SET_EARLY_TOGGLES=1` each state is proved from the reads its tap left, so the
/// call pays for one settle where three calls pay for three, and it ends sooner. A call of a single field never proves
/// a state (there is no intermediate settle to save), so those three keep the ordinary path even in that run. Both
/// figures are the fake device's paused clock, in one process: no wall-clock budget is asserted.
#[tokio::test(start_paused = true)]
async fn a_set_of_native_controls_is_read_from_the_state_each_tap_left() {
    let fields = [
        ("Dark theme", "on"),
        ("Accept terms", "on"),
        ("Text me", "on"),
    ];
    let rig = rig(Form::new());
    rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
    let began = tokio::time::Instant::now();
    let r = rig
        .daemon
        .call("s", "act", json!({"action": pairs(&fields)}))
        .await
        .unwrap();
    let together = began.elapsed();
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["settled"], true, "{r}");
    assert_eq!(
        r["fields"],
        json!([
            line("Dark theme", "on"),
            line("Accept terms", "on"),
            line("Text me", "on"),
        ]),
        "{r}"
    );
    {
        let form = rig.form.lock().unwrap();
        assert!(form.dark && form.terms && form.text_me);
    }
    assert_eq!(
        rig.taps(),
        ["dark", "terms", "text_me"],
        "a tap went twice, or the fields went in another order"
    );
    // The same three controls, one field per call: the ordinary path even under the flag, so the one call is measured
    // against it here, in this run, rather than against a number from another machine.
    let apart = {
        let rig = self::rig(Form::new());
        rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
        let began = tokio::time::Instant::now();
        for (field, value) in fields {
            rig.daemon
                .call("s", "act", json!({"action": pairs(&[(field, value)])}))
                .await
                .unwrap();
        }
        began.elapsed()
    };
    if proving() {
        assert!(
            together < apart,
            "three controls in one call took {together:?}, and one field per call took {apart:?}"
        );
    } else {
        // Three settles on this fixture measure 1.05 s (`.context/settle-live/linked.log`): the ordinary path is not
        // under a second, and the band sits a tenth below what the fixture itself measured.
        assert!(
            together >= Duration::from_millis(1_000),
            "three settles took {together:?}"
        );
    }
}

/// A control whose new state the screen shows one read after its tap is set as it was before: the state is not taken
/// from the first read after the tap alone, and the reply does not stop on it.
#[tokio::test(start_paused = true)]
async fn a_toggle_the_app_repaints_one_read_late_is_still_set() {
    let mut form = Form::new();
    form.late = Some(("dark", 1));
    let rig = rig(form);
    let r = rig
        .set(&[("Dark theme", "on"), ("Accept terms", "on")])
        .await
        .unwrap();
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(
        r["fields"],
        json!([line("Dark theme", "on"), line("Accept terms", "on")]),
        "{r}"
    );
    assert_eq!(rig.taps(), ["dark", "terms"]);
    let form = rig.form.lock().unwrap();
    assert!(form.dark && form.terms);
}

/// A tap the app does nothing for is not reported as a state: the call is refused with that field named and the fields
/// after it untried, and its one tap is not sent again or followed by the next field's. The reads that prove a state
/// fall back to the same read-back here, so the refusal is this either way.
#[tokio::test(start_paused = true)]
async fn a_toggle_the_app_does_not_turn_is_not_reported_and_its_tap_is_sent_once() {
    let mut form = Form::new();
    form.stubborn = vec!["dark"];
    let rig = rig(form);
    rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
    let stop = stopped(
        rig.daemon
            .call(
                "s",
                "act",
                json!({"action": pairs(&[("Dark theme", "on"), ("Accept terms", "on")])}),
            )
            .await,
    );
    assert_eq!(stop.code, -32029, "the refusal was {}", stop.said);
    assert_eq!(stop.field, json!("\"Dark theme\""), "{}", stop.said);
    assert_eq!(stop.not_tried, json!(["\"Accept terms\""]), "{}", stop.said);
    assert_eq!(
        stop.done,
        json!([]),
        "a field the app never turned was reported as set: {}",
        stop.said
    );
    assert!(
        stop.said.contains("still shows off after it was tapped"),
        "{}",
        stop.said
    );
    assert_eq!(
        rig.taps(),
        ["dark"],
        "the tap that changed nothing was sent again, or the next field was tried on it"
    );
    assert!(!rig.form.lock().unwrap().terms);
}

/// A control the app turns on and then back to its old state is not reported as set, though a read between the two
/// saw it on: the state the last read holds is the one the call gives or refuses, and no second tap follows.
#[tokio::test(start_paused = true)]
async fn a_toggle_whose_state_comes_back_after_it_showed_is_not_reported_as_set() {
    let mut form = Form::new();
    form.rolls_back = Some("dark");
    let rig = rig(form);
    rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
    let stop = stopped(
        rig.daemon
            .call(
                "s",
                "act",
                json!({"action": pairs(&[("Dark theme", "on"), ("Accept terms", "on")])}),
            )
            .await,
    );
    assert_eq!(stop.code, -32029, "the refusal was {}", stop.said);
    assert_eq!(stop.field, json!("\"Dark theme\""), "{}", stop.said);
    assert_eq!(
        stop.done,
        json!([]),
        "a field whose state went back was reported as set: {}",
        stop.said
    );
    assert_eq!(stop.not_tried, json!(["\"Accept terms\""]), "{}", stop.said);
    assert_eq!(rig.taps(), ["dark"], "{}", stop.said);
    assert!(!rig.form.lock().unwrap().dark);
}
