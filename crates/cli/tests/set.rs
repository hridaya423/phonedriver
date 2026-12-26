use crate::fakes;

use std::sync::{Arc, Mutex};

use fakes::OneDevice;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{Filled, TextInput};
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
        let mut brightness = n("brightness", SLIDER, row(shift(5)))
            .label("Brightness")
            .source("105");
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
        let mut tree = drawn(&self.draw());
        if let Some(node) = tree
            .nodes
            .iter_mut()
            .find(|n| n.source_id.as_deref() == Some("105"))
        {
            node.bounds.h = 47.0 / 2.625;
        }
        tree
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
            (
                Filled {
                    set: wrote,
                    read: wrote,
                },
                Some(vec![form.tree()]),
            )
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

fn spinner(owner: &'static str, selected: &'static str, closes_at: usize) -> Rig {
    let rig = rig(Form::new());
    let option = |i, label: &'static str| {
        n(label, "android.widget.CheckedTextView", row(i))
            .label(label)
            .on(false)
    };
    let closed = move |name: &'static str, value, at| {
        drawn(&[
            n("plan", SPINNER, row(at)).label(name),
            option(at, value).within("plan").inert(),
        ])
    };
    rig.fake.set_tree(closed("Plan", "Free", 6));
    rig.fake.on_gesture(move |g| {
        Some(vec![if g.fingers[0][0].at.y >= top(6) {
            drawn(&[
                option(1, "Free").on(true),
                option(2, "Pro"),
                option(3, "Team"),
            ])
        } else {
            closed(owner, selected, closes_at)
        }])
    });
    rig
}

#[tokio::test(start_paused = true)]
async fn a_full_page_editor_leaves_save_to_the_next_step() {
    let page = |value: &str| {
        let mut tree = drawn(&[
            n("Name", FIELD, row(1)).value(value).flags("EF"),
            n("Save", BUTTON, row(2)),
        ]);
        tree.windows[0].id = 2;
        for node in &mut tree.nodes {
            node.window = 2;
        }
        tree
    };
    let rig = rig(Form::new());
    rig.fake.set_tree(drawn(&[n("Name", BUTTON, row(0))]));
    rig.fake.on_gesture(move |_| Some(vec![page("")]));
    rig.fake.on_text(move |_| Some(vec![page("X")]));
    let r = rig.set(&[("Name", "X")]).await.unwrap();
    assert_eq!(r["fields"], json!([line("Name", "X")]), "{r}");
    assert!(
        !rig.fake
            .calls()
            .iter()
            .any(|c| { matches!(c, Call::Gesture(g) if g.fingers[0][0].at.y >= top(2)) })
    );
}

#[tokio::test(start_paused = true)]
async fn a_spinner_confirms_only_its_own_selected_row() {
    for owner in ["Plan", "Account"] {
        let rig = spinner(owner, "Pro", 6);
        rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
        for text in ["Plan", "Pro"] {
            let reply = rig
                .daemon
                .call(
                    "s",
                    "act",
                    json!({"action":{"kind":"tap","target":{"text":text}}}),
                )
                .await
                .unwrap();
            if text == "Pro" {
                assert_eq!(
                    reply["verified"] == false,
                    owner != "Plan",
                    "{owner}: {reply}"
                );
            }
        }
        if owner == "Plan" {
            let set = rig.set(&[("Plan", "Pro")]).await.unwrap();
            assert_eq!(set["fields"][0]["already"], true, "{set}");
        }
    }
    let moved = spinner("Plan", "Pro", 7);
    let set = moved.set(&[("Plan", "Pro")]).await.unwrap();
    assert!(set["fields"][0]["already"] != true, "{set}");
    for (owner, selected) in [("Plan", "Team"), ("Account", "Pro")] {
        let stop = stopped(spinner(owner, selected, 6).set(&[("Plan", "Pro")]).await);
        assert_eq!(stop.code, -32029, "{}", stop.said);
    }
}

#[tokio::test(start_paused = true)]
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

/// D1357: a field the one request refuses, and a field whose text does not read back, are set the way they always
/// have, and so is every field after them.
#[tokio::test(start_paused = true)]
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
        (
            Filled {
                set: fields.len(),
                read: 1,
            },
            Some(vec![form.tree()]),
        )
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

#[tokio::test(start_paused = true)]
async fn a_do_stops_at_the_field_that_was_not_written() {
    for written in [0, 1] {
        let mut form = Form::new();
        form.identities = true;
        form.refuses_text = true;
        let rig = rig(form);
        rig.filling(Some(written));
        rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
        let steps = [
            pairs(&[("Name", "Ada Lovelace")]),
            pairs(&[("Email", "ada@example.com")]),
            json!({"kind":"tap","target":{"text":"Accept terms"}}),
        ];
        let r = rig
            .daemon
            .call("s", "batch", json!({"reach": true, "steps": steps}))
            .await
            .unwrap();
        assert!(
            rig.fake
                .calls()
                .iter()
                .any(|c| matches!(c, Call::Fill(_, 2)))
        );
        assert_eq!(r["failed"]["step"], written + 1, "{r}");
        assert_eq!(r["steps"].as_array().unwrap().len(), written, "{r}");
        assert!(!rig.form.lock().unwrap().terms, "{r}");
    }
}

/// D1357: a field marked secret is never in the one request, and its text is in no reply and in nothing the device was
/// sent.
#[tokio::test(start_paused = true)]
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
#[tokio::test(start_paused = true)]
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

#[tokio::test(start_paused = true)]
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

#[tokio::test(start_paused = true)]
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
    Signing {
        form,
        fake,
        source,
        _home: home,
    }
}

impl Signing {}

const LEAP_PASSWORD: &str = "Pd-Leap-0229-pw!";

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

#[tokio::test(start_paused = true)]
async fn a_known_slider_never_moves_for_an_impossible_or_already_met_goal() {
    let rig = rig(Form::new());
    for goal in ["11", "-1"] {
        stopped(rig.set(&[("Brightness", goal)]).await);
        assert_eq!(rig.form.lock().unwrap().brightness, 3.0);
    }
    rig.set(&[("Brightness", "3")]).await.unwrap();
    assert!(rig.taps().is_empty());
    for (goal, value) in [("max", 10.0), ("min", 0.0), ("6", 6.0)] {
        rig.set(&[("Brightness", goal)]).await.unwrap();
        assert_eq!(rig.form.lock().unwrap().brightness, value);
        rig.taps.lock().unwrap().clear();
        rig.set(&[("Brightness", goal)]).await.unwrap();
        assert!(rig.taps().is_empty());
    }
}

/// A tap the app does nothing for is not reported as a state: the call is refused with that field named and the fields
/// after it untried, and its one tap is not sent again or followed by the next field's.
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

#[tokio::test]
async fn repeated_search_does_not_tap_the_focused_query() {
    fn screen(query: &str, first: &str) -> RawTree {
        let mut nodes = vec![
            json!({"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}),
            json!({"p":0,"w":1,"cls":FIELD,"text":query,"b":[0,10,360,60],"f":"vVeEF","a":["tap","set_text"]}),
        ];
        if query.is_empty() {
            nodes[1]["desc"] = json!("Search");
        } else {
            for (i, name) in [
                first,
                "Yokohama, Kanagawa, Japan",
                "Tama, Tokyo, Japan",
                "Ota City, Tokyo, Japan",
                "Setagaya City, Tokyo, Japan",
            ]
            .iter()
            .enumerate()
            {
                let y = 80 + i * 60;
                nodes.push(json!({"p":0,"w":1,"cls":BUTTON,"text":name,"b":[0,y,360,y+50],"f":"vVe","a":["tap"]}));
            }
        }
        let tree = json!({"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":nodes});
        RawTree::from_android_json(&tree.to_string(), Scale { density: 1.0 }).unwrap()
    }
    for (query, first, target, expected_y) in [
        ("Tokyo", "Tokyo, Japan", json!({"text":"Tokyo"}), None),
        ("tokyo", "Tokyo, Japan", json!({"text":"tokyo"}), None),
        ("Tokyo", "Tokyo", json!({"text":"Tokyo"}), Some(80.0)),
        ("Tokyo", "Tokyo, Japan", json!({"ref":"e3"}), Some(80.0)),
        ("Oslo", "Oslo, Norway", json!({"text":"Oslo"}), Some(80.0)),
        (
            "Oslo",
            "Search for Oslo in all locations",
            json!({"text":"Oslo"}),
            Some(10.0),
        ),
        ("Tokyo", "Tokyo, Japan", json!({"ref":"e2"}), Some(10.0)),
        (
            "Tokyo",
            "Tokyo, Japan",
            json!({"text":"Tokyo","role":"text_field"}),
            Some(10.0),
        ),
        (
            "Tokyo",
            "Tokyo, Japan",
            json!({"text":"Tokyo, Japan"}),
            Some(80.0),
        ),
        ("ear", "Clear text", json!({"text":"ear"}), Some(10.0)),
        ("text", "Clear text", json!({"text":"text"}), Some(10.0)),
    ] {
        let fake = Arc::new(FakeDevice::new(vec![screen("", first)]));
        fake.on_text(move |_| Some(vec![screen(query, first)]));
        let home = tempfile::tempdir().unwrap();
        let daemon = Daemon::new(
            Arc::new(OneDevice(fake.clone())),
            Config {
                home: home.path().to_owned(),
            },
        );
        daemon.call("s", "snapshot", json!({})).await.unwrap();
        let steps = [
            pairs(&[("Search", query)]),
            json!({"kind":"tap","target":target}),
        ];
        let reply = daemon
            .call("s", "batch", json!({"reach": true, "steps": steps}))
            .await
            .unwrap();
        let calls = fake.calls();
        let typed = calls
            .iter()
            .position(|c| matches!(c, Call::Text(_)))
            .unwrap();
        let taps: Vec<_> = calls[typed + 1..]
            .iter()
            .filter_map(|c| match c {
                Call::Gesture(g) => Some(g.fingers[0][0].at),
                _ => None,
            })
            .collect();
        if let Some(y) = expected_y {
            assert!(reply["failed"].is_null());
            assert!(matches!(taps.as_slice(), [p] if (y..y+50.0).contains(&p.y)));
            continue;
        }
        assert!(taps.is_empty());
        let failure = &reply["failed"];
        assert_eq!(failure["step"], 2);
        assert_eq!(failure["error"]["code"], -32008);
        let choices = failure["error"]["data"]["matches"].as_array().unwrap();
        for city in ["Tokyo, Japan", "Tama, Tokyo, Japan"] {
            assert!(
                choices
                    .iter()
                    .any(|line| line.as_str().unwrap().ends_with(&format!("\"{city}\"")))
            );
        }
    }
}
