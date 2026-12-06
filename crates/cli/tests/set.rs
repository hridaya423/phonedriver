use crate::fakes;

use std::sync::{Arc, Mutex};

use fakes::OneDevice;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::TextInput;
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

struct Form {
    name: String,
    email: String,
    focus: Option<&'static str>,
    dark: bool,
    terms: bool,
    volume: f32,
    brightness: f32,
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
        let mut all = vec![
            n("name", FIELD, row(0))
                .label("Name")
                .value(self.name.clone())
                .flags(&format!("E{}", focused("name"))),
            n("email", FIELD, row(1))
                .label("Email")
                .value(self.email.clone())
                .flags(&format!("E{}", focused("email"))),
        ];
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
        let mut brightness = n("brightness", SLIDER, row(5)).label("Brightness");
        brightness.range = Some((self.brightness, 0.0, 10.0, "int"));
        all.push(volume);
        all.push(brightness);
        if self.beside {
            all.push(
                n("plan label", TEXT, [0.0, top(6), 360.0, 20.0])
                    .label("Plan")
                    .inert(),
            );
            let mut plan = n("plan", SPINNER, under(6)).label(self.plan);
            plan.source = Some(format!("plan {}", self.plan));
            all.push(plan);
        } else if self.menu_in_row {
            all.push(n("plan_row", "android.widget.LinearLayout", row(6)).label("Plan"));
            all.push(
                n("plan", BUTTON, [200.0, top(6), 160.0, 50.0])
                    .label(format!("Plan, {}", self.plan))
                    .within("plan_row"),
            );
        } else {
            all.push(n("plan", SPINNER, row(6)).label("Plan").value(self.plan));
        }
        all.push(
            n("danger", SPINNER, row(7))
                .label("Account")
                .value(self.danger),
        );
        let tab = if self.segments { BUTTON } else { TAB };
        all.push(
            n("monthly", tab, [0.0, top(8), 180.0, 50.0])
                .label("Monthly")
                .flags(if self.yearly { "" } else { "s" }),
        );
        all.push(
            n("yearly", tab, [180.0, top(8), 180.0, 50.0])
                .label("Yearly")
                .flags(if self.yearly { "s" } else { "" }),
        );
        all.push(
            n("email_me", RADIO, [0.0, top(9), 180.0, 50.0])
                .label("Email me")
                .on(!self.text_me),
        );
        all.push(
            n("text_me", RADIO, [180.0, top(9), 180.0, 50.0])
                .label("Text me")
                .on(self.text_me),
        );
        let (y, m, d) = self.date;
        let shown = format!("{d} {} {y}", MONTHS[m as usize - 1]);
        if self.date_in_row {
            all.push(n("date_row", "android.widget.LinearLayout", row(10)).label("Date"));
            all.push(
                n("date", BUTTON, [240.0, top(10), 120.0, 50.0])
                    .label("Date Picker")
                    .value(shown)
                    .within("date_row"),
            );
        } else {
            all.push(n("date", BUTTON, row(10)).label("Date").value(shown));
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
                        [60.0, top(from) + 50.0 + 50.0 * k as f32, 200.0, 50.0],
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
            Some(key) if key == "volume" || key == "brightness" => {
                log.lock().unwrap().push(format!("slide {key}"));
                let speed = path.windows(2).last().map_or(0.0, |w| {
                    (w[1].at.x - w[0].at.x) / w[1].t_ms.saturating_sub(w[0].t_ms).max(1) as f32
                });
                form.slide(&key, from, to, speed);
            }
            Some(key) => {
                log.lock().unwrap().push(key.clone());
                form.tap(&key);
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

    fn inputs(&self) -> usize {
        self.fake
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Gesture(_) | Call::Text(_)))
            .count()
    }

    fn taps(&self) -> Vec<String> {
        self.taps.lock().unwrap().clone()
    }
}

fn line(field: &str, shows: &str) -> Value {
    json!({"field": format!("\"{field}\""), "shows": shows})
}

fn already(field: &str, shows: &str) -> Value {
    json!({"field": format!("\"{field}\""), "shows": shows, "already": true})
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
async fn a_second_set_of_the_same_values_sends_no_input_at_all() {
    let rig = rig(Form::new());
    let asked = [
        ("Name", "Ada Lovelace"),
        ("Dark theme", "on"),
        ("Accept terms", "on"),
    ];
    rig.set(&asked).await.unwrap();
    let before = rig.inputs();
    let again = rig.set(&asked).await.unwrap();
    assert_eq!(
        again["fields"],
        json!([
            already("Name", "Ada Lovelace"),
            already("Dark theme", "on"),
            already("Accept terms", "on")
        ]),
        "{again}"
    );
    assert_eq!(rig.inputs(), before, "{:?}", rig.fake.calls());
}

#[tokio::test]
async fn a_switch_is_tapped_only_when_it_is_not_in_the_state_asked() {
    let rig = rig(Form::new());
    rig.set(&[("Dark theme", "on")]).await.unwrap();
    let r = rig.set(&[("Dark theme", "off")]).await.unwrap();
    assert_eq!(r["fields"][0]["shows"], "off", "{r}");
    assert_eq!(r["fields"][0].get("already"), None, "{r}");
    let r = rig.set(&[("Dark theme", "off")]).await.unwrap();
    assert_eq!(r["fields"][0]["already"], true, "{r}");
    assert_eq!(rig.taps(), ["dark", "dark"]);
}

#[tokio::test]
async fn a_set_stops_at_the_first_field_that_is_not_on_the_screen_and_names_the_closest_one() {
    let rig = rig(Form::new());
    let r = rig
        .batched(
            &[
                ("Name", "Ada"),
                ("Dark theme", "on"),
                ("Acept terms", "on"),
                ("Email", "ada@example.com"),
            ],
            None,
        )
        .await;
    assert_eq!(r["ok"], false, "{r}");
    let failed = &r["failed"];
    assert_eq!(failed["step"], 1, "{r}");
    assert_eq!(failed["error"]["code"], -32007, "{r}");
    assert!(
        failed["error"]["data"]["similar"][0]
            .as_str()
            .is_some_and(|line| line.contains("\"Accept terms\"")),
        "{r}"
    );
    assert_eq!(
        failed["set"],
        json!({
            "done": [line("Name", "Ada"), line("Dark theme", "on")],
            "field": "\"Acept terms\"",
            "not_tried": ["\"Email\""],
        }),
        "{r}"
    );
    let form = rig.form.lock().unwrap();
    assert_eq!(form.name, "Ada");
    assert!(form.dark);
    assert_eq!(form.email, "", "the field after the failure was tried");
    assert_eq!(rig.taps(), ["name", "dark"]);
}

#[tokio::test]
async fn a_switch_that_does_not_change_is_a_failure_that_says_what_it_shows() {
    let mut form = Form::new();
    form.stubborn.push("dark");
    let rig = rig(form);
    let e = rig
        .set(&[("Name", "Ada"), ("Dark theme", "on")])
        .await
        .unwrap_err();
    assert_eq!(e.code, -32029, "{e:?}");
    assert!(
        e.message.contains("\"Dark theme\"") && e.message.contains("still shows off"),
        "{e:?}"
    );
    assert_eq!(rig.form.lock().unwrap().name, "Ada");
}

#[tokio::test]
async fn a_text_field_that_keeps_other_text_is_a_failure_that_says_what_it_shows() {
    let mut form = Form::new();
    form.refuses_text = true;
    let rig = rig(form);
    let e = rig.set(&[("Name", "Ada")]).await.unwrap_err();
    assert_eq!(e.code, -32029, "{e:?}");
    assert!(e.message.contains("\"Name\""), "{e:?}");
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
            .any(|c| matches!(c, Call::Text(TextInput::PasteSecret(_)))),
        "{:?}",
        rig.fake.calls()
    );
}

#[tokio::test]
async fn a_set_with_no_fields_or_a_field_that_is_a_point_is_refused_before_anything_is_touched() {
    let rig = rig(Form::new());
    let e = rig
        .daemon
        .call("s", "act", json!({"action": {"kind": "set", "fields": []}}))
        .await
        .unwrap_err();
    assert_eq!(e.code, -32602, "{e:?}");
    let point =
        json!({"kind": "set", "fields": [{"field": {"point": {"x": 1, "y": 2}}, "value": "on"}]});
    let e = rig
        .daemon
        .call("s", "act", json!({"action": point}))
        .await
        .unwrap_err();
    assert_eq!(e.code, -32602, "{e:?}");
    assert_eq!(rig.inputs(), 0);
}

#[tokio::test]
async fn a_slider_is_dragged_to_a_share_of_its_track_and_read_back() {
    let rig = rig(Form::new());
    let r = rig.set(&[("Volume", "50%")]).await.unwrap();
    assert_eq!(r["fields"], json!([line("Volume", "50%")]), "{r}");
    assert_eq!(rig.form.lock().unwrap().volume, 50.0);
    let before = rig.inputs();
    let again = rig.set(&[("Volume", "50%")]).await.unwrap();
    assert_eq!(
        again["fields"],
        json!([already("Volume", "50%")]),
        "{again}"
    );
    assert_eq!(rig.inputs(), before);
}

#[tokio::test]
async fn a_slider_that_moves_only_under_its_thumb_is_dragged_from_where_its_value_puts_the_thumb() {
    let mut form = Form::new();
    form.thumb_only = true;
    let rig = rig(form);
    let r = rig.set(&[("Volume", "70%")]).await.unwrap();
    assert_eq!(r["fields"], json!([line("Volume", "70%")]), "{r}");
    assert_eq!(rig.form.lock().unwrap().volume, 70.0);
}

#[tokio::test]
async fn a_slider_that_ignores_a_short_drag_is_backed_off_and_corrected() {
    let mut form = Form::new();
    form.thumb_only = true;
    form.dead_zone = true;
    let rig = rig(form);
    for want in [70.0, 73.0, 71.0] {
        let r = rig.set(&[("Volume", &format!("{want}%"))]).await.unwrap();
        assert_eq!(
            r["fields"],
            json!([line("Volume", &format!("{want}%"))]),
            "{r}"
        );
        assert_eq!(rig.form.lock().unwrap().volume, want);
    }
}

#[tokio::test]
async fn a_slider_whose_thumb_runs_on_after_the_lift_is_set_within_one_step_and_says_where_it_stopped()
 {
    let mut form = Form::new();
    form.coasts = true;
    let rig = rig(form);
    for want in [70.0, 5.0, 95.0, 100.0, 0.0, 33.0, 50.0, 71.0, 69.0] {
        let r = rig.set(&[("Volume", &format!("{want}%"))]).await;
        let volume = rig.form.lock().unwrap().volume;
        let r = r.unwrap_or_else(|e| panic!("{want}%: {e:?}, slider at {volume}"));
        assert!(
            (volume - want).abs() <= 1.0,
            "{want}%: slider at {volume}: {r}"
        );
        assert_eq!(
            r["fields"],
            json!([line("Volume", &format!("{volume}%"))]),
            "{r}"
        );
    }
}

#[tokio::test]
async fn a_slider_that_ends_further_than_a_step_away_is_not_set_and_says_what_it_shows() {
    let mut form = Form::new();
    form.stubborn.push("volume");
    let rig = rig(form);
    let e = rig.set(&[("Volume", "20%")]).await.unwrap_err();
    let volume = rig.form.lock().unwrap().volume;
    assert_eq!(
        e.message,
        format!("\"Volume\" shows {volume}% after it was moved to \"20%\""),
        "{e:?}"
    );
}

#[tokio::test]
async fn a_menu_that_names_its_value_after_its_label_is_chosen_and_read_back() {
    let mut form = Form::new();
    form.menu_in_row = true;
    let rig = rig(form);
    let r = rig.set(&[("Plan", "Pro")]).await.unwrap();
    assert_eq!(r["fields"], json!([line("Plan", "Pro")]), "{r}");
    let before = rig.inputs();
    let again = rig.set(&[("Plan", "Pro")]).await.unwrap();
    assert_eq!(again["fields"], json!([already("Plan", "Pro")]), "{again}");
    assert_eq!(rig.inputs(), before);
}

#[tokio::test]
async fn a_segment_is_chosen_with_on_and_left_alone_when_it_is() {
    let mut form = Form::new();
    form.segments = true;
    let rig = rig(form);
    let r = rig.set(&[("Yearly", "on")]).await.unwrap();
    assert_eq!(r["fields"], json!([line("Yearly", "on")]), "{r}");
    assert!(rig.form.lock().unwrap().yearly);
    let before = rig.inputs();
    rig.set(&[("Yearly", "on")]).await.unwrap();
    assert_eq!(rig.inputs(), before);
}

#[tokio::test]
async fn a_row_named_for_the_field_is_set_through_the_one_control_inside_it() {
    let mut form = Form::new();
    form.date_in_row = true;
    let rig = rig(form);
    let r = rig.set(&[("Date", "2026-12-18")]).await;
    assert!(r.is_ok(), "{r:?} {:?}", rig.taps());
    assert_eq!(rig.form.lock().unwrap().date, (2026, 12, 18));
    assert_eq!(
        rig.taps().first().map(String::as_str),
        Some("date"),
        "{:?}",
        rig.taps()
    );
}

#[tokio::test]
async fn a_slider_that_shows_a_plain_number_is_set_to_that_number_after_its_ends_are_read() {
    let rig = rig(Form::new());
    let r = rig.set(&[("Brightness", "7")]).await.unwrap();
    assert_eq!(r["fields"], json!([line("Brightness", "7")]), "{r}");
    assert_eq!(rig.form.lock().unwrap().brightness, 7.0);
    assert!(rig.taps().len() <= 5, "{:?}", rig.taps());
    let before = rig.inputs();
    let again = rig.set(&[("Brightness", "7")]).await.unwrap();
    assert_eq!(
        again["fields"],
        json!([already("Brightness", "7")]),
        "{again}"
    );
    assert_eq!(rig.inputs(), before);
}

#[tokio::test]
async fn a_number_beyond_the_ends_of_a_slider_is_a_failure_that_names_them() {
    let rig = rig(Form::new());
    let e = rig.set(&[("Brightness", "70")]).await.unwrap_err();
    assert_eq!(e.code, -32029, "{e:?}");
    assert!(
        e.message.contains("0 to 10") && e.message.contains("\"Brightness\""),
        "{e:?}"
    );
}

#[tokio::test]
async fn a_dropdown_is_opened_the_option_with_that_text_chosen_and_the_field_read_back() {
    let rig = rig(Form::new());
    let r = rig.set(&[("Plan", "Pro")]).await.unwrap();
    assert_eq!(r["fields"], json!([line("Plan", "Pro")]), "{r}");
    assert_eq!(rig.taps(), ["plan", "option Pro"]);
    let before = rig.inputs();
    let again = rig.set(&[("Plan", "Pro")]).await.unwrap();
    assert_eq!(again["fields"], json!([already("Plan", "Pro")]), "{again}");
    assert_eq!(rig.inputs(), before);
}

#[tokio::test]
async fn a_dropdown_with_no_such_option_fails_with_the_options_it_shows() {
    let rig = rig(Form::new());
    let e = rig.set(&[("Plan", "Gold")]).await.unwrap_err();
    assert_eq!(e.code, -32007, "{e:?}");
    let shown = format!("{e:?}");
    assert!(shown.contains("Pro") && shown.contains("Free"), "{shown}");
}

#[tokio::test]
async fn a_tab_and_a_radio_button_are_chosen_with_on_and_left_alone_when_they_are() {
    let rig = rig(Form::new());
    let r = rig
        .set(&[("Yearly", "on"), ("Text me", "on"), ("Email me", "off")])
        .await
        .unwrap();
    assert_eq!(
        r["fields"],
        json!([
            line("Yearly", "on"),
            line("Text me", "on"),
            already("Email me", "off")
        ]),
        "{r}"
    );
    let e = rig.set(&[("Text me", "off")]).await.unwrap_err();
    assert_eq!(e.code, -32029, "{e:?}");
    assert!(e.message.contains("radio"), "{e:?}");
}

#[tokio::test]
async fn a_date_picker_is_set_by_the_picker_code_and_a_date_it_already_shows_is_not_touched() {
    let rig = rig(Form::new());
    let r = rig.set(&[("Date", "2026-12-18")]).await.unwrap();
    assert_eq!(
        r["fields"],
        json!([line("Date", "18 December 2026")]),
        "{r}"
    );
    assert_eq!(rig.form.lock().unwrap().date, (2026, 12, 18));
    let taps = rig.taps();
    assert_eq!(taps.first().unwrap(), "date", "{taps:?}");
    assert_eq!(taps.last().unwrap(), "confirm", "{taps:?}");
    let before = rig.inputs();
    let again = rig.set(&[("Date", "2026-12-18")]).await.unwrap();
    assert_eq!(
        again["fields"],
        json!([already("Date", "18 December 2026")]),
        "{again}"
    );
    assert_eq!(rig.inputs(), before);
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
async fn a_dialog_a_fields_tap_raised_is_dismissed_by_the_calls_orders_and_the_set_goes_on() {
    let mut form = Form::new();
    form.asks = Some("dark");
    let rig = rig(form);
    rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
    let r = rig
        .daemon
        .call(
            "s",
            "act",
            json!({
                "action": pairs(&[("Dark theme", "on"), ("Accept terms", "on")]),
                "expect": ["dismiss:\"Not now\""]
            }),
        )
        .await
        .unwrap();
    assert_eq!(r["summary"], "set 2 fields", "{r}");
    assert_eq!(
        r["fields"],
        json!([
            {"field": "\"Dark theme\"", "shows": "on", "dismissed": [{"label": "Not now", "did": "dismissed"}]},
            line("Accept terms", "on")
        ]),
        "{r}"
    );
    assert_eq!(rig.taps(), ["dark", "dialog not now", "terms"]);
    let form = rig.form.lock().unwrap();
    assert!(form.dark && form.terms && !form.asking);
}

fn late_dialog(rig: &Rig) {
    let (form, fake) = (rig.form.clone(), rig.fake.clone());
    tokio::spawn(async move {
        while !form.lock().unwrap().dark {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(900)).await;
        let tree = {
            let mut f = form.lock().unwrap();
            f.asking = true;
            f.tree()
        };
        fake.set_tree(tree);
        fake.emit(phonedriver_core::device::DeviceEvent::WindowChanged { package: None });
    });
}

/// On the API 37 emulator the permission prompt a switch asks for is displayed 0.93 to 1.19 s after the tap, after
/// the tap's settle has ended: the look between fields came too early for it (D196).
#[tokio::test]
async fn a_prompt_a_switch_raises_after_its_tap_settled_is_dismissed_before_the_next_field() {
    let rig = rig(Form::new());
    late_dialog(&rig);
    rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
    let r = rig
        .daemon
        .call(
            "s",
            "act",
            json!({
                "action": pairs(&[("Dark theme", "on"), ("Accept terms", "on")]),
                "expect": ["dismiss:\"Not now\""]
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        r["fields"][0]["dismissed"],
        json!([{"label": "Not now", "did": "dismissed"}]),
        "{r}"
    );
    assert_eq!(rig.taps(), ["dark", "dialog not now", "terms"]);
}

#[tokio::test]
async fn a_late_dialog_between_fields_never_has_its_guarded_button_tapped_by_an_order() {
    let mut form = Form::new();
    form.dialog_button = "Delete account";
    let rig = rig(form);
    late_dialog(&rig);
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
    assert_eq!(rig.taps(), ["dark"]);
}

#[tokio::test]
async fn without_orders_a_dialog_a_fields_tap_raised_stops_the_set() {
    let mut form = Form::new();
    form.asks = Some("dark");
    let rig = rig(form);
    let e = rig
        .set(&[("Dark theme", "on"), ("Accept terms", "on")])
        .await
        .expect_err("the dialog takes the tap on the next field");
    assert_eq!(e.data["set"]["field"], "\"Accept terms\"");
    assert_eq!(rig.taps(), ["dark", "terms"]);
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

/// D178 and D1010: the MCP `set` takes `expect` and `keep` as `batch` does.
#[tokio::test]
async fn a_set_over_mcp_takes_standing_orders_for_the_call_and_keeps_them_when_asked() {
    use rmcp::ServiceExt;
    for keep in [false, true] {
        let mut form = Form::new();
        form.asks = Some("dark");
        let rig = rig(form);
        let socket = crate::guard_rig::test_socket(rig._home.path(), "daemon.sock");
        let listener = phonedriver::daemon::socket::listen(&socket).await.unwrap();
        tokio::spawn(rig.daemon.clone().serve_on(listener));
        let (client_io, server_io) = tokio::io::duplex(1 << 20);
        let mcp = phonedriver::mcp::Mcp::new(Some(socket.clone()), "mcp-set".into());
        tokio::spawn(async move {
            let running = mcp.serve(server_io).await.unwrap();
            let _ = running.waiting().await;
        });
        let client = ().serve(client_io).await.unwrap();
        let args = json!({
            "fields": [{"field": "Dark theme", "value": "on"}, {"field": "Accept terms", "value": "on"}],
            "expect": "dismiss:\"Not now\"",
            "keep": keep,
        });
        let r = client
            .call_tool(
                rmcp::model::CallToolRequestParams::new("set")
                    .with_arguments(args.as_object().unwrap().clone()),
            )
            .await
            .unwrap();
        assert_ne!(r.is_error, Some(true), "{r:?}");
        assert_eq!(rig.taps(), ["dark", "dialog not now", "terms"], "{r:?}");
        let mut c = phonedriver::client::Client::connect_to(&socket, "mcp-set")
            .await
            .unwrap();
        let held = c.call("expect", json!({})).await.unwrap();
        assert_eq!(
            held.to_string().contains("Not now"),
            keep,
            "kept {keep}: {held}"
        );
    }
}

/// D279: React Native's form names a switch, a slider and a picker by a `Text` beside them.
#[tokio::test]
async fn a_switch_a_slider_and_a_picker_are_set_by_the_text_beside_them() {
    let mut form = Form::new();
    form.beside = true;
    let rig = rig(form);
    let r = rig
        .set(&[("Dark theme", "on"), ("Volume", "70%"), ("Plan", "Pro")])
        .await
        .unwrap();
    assert_eq!(
        r["fields"],
        json!([
            line("Dark theme", "on"),
            line("Volume", "70%"),
            line("Plan", "Pro")
        ]),
        "{r}"
    );
    {
        let form = rig.form.lock().unwrap();
        assert!(form.dark);
        assert_eq!((form.volume, form.plan), (70.0, "Pro"));
    }
    let snap = rig.daemon.call("s", "snapshot", json!({})).await.unwrap();
    let text = snap["text"].as_str().unwrap();
    let picker = text
        .lines()
        .find(|l| l.contains("menu \"Pro\""))
        .and_then(|l| l.split_whitespace().next())
        .unwrap()
        .trim_start_matches('@')
        .to_string();
    let r = rig
        .daemon
        .call(
            "s",
            "act",
            json!({"action": {"kind": "set", "fields": [{"field": {"ref": picker}, "value": "Team"}]}}),
        )
        .await
        .unwrap();
    assert_eq!(r["fields"][0]["shows"], "Team", "{r}");
    assert_eq!(rig.form.lock().unwrap().plan, "Team");
}

/// D279: Flutter's slider is a node the size of its thumb with its share in its description.
#[tokio::test]
async fn a_slider_whose_node_is_its_thumb_is_set_by_measuring_one_drag() {
    let mut form = Form::new();
    form.thumb_node = true;
    let rig = rig(form);
    let r = rig.set(&[("Volume", "70%")]).await.unwrap();
    assert_eq!(r["fields"], json!([line("Volume", "70%")]), "{r}");
    assert_eq!(rig.form.lock().unwrap().volume, 70.0);
    let r = rig.set(&[("Volume", "20%")]).await.unwrap();
    assert_eq!(r["fields"], json!([line("Volume", "20%")]), "{r}");
    assert_eq!(rig.form.lock().unwrap().volume, 20.0);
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

#[tokio::test]
async fn a_pair_given_beside_a_persona_wins_over_it_and_one_the_persona_lacks_is_added() {
    let rig = signing();
    let r = rig
        .persona(
            "leap-day",
            json!([
                {"field": {"text": "Email"}, "value": "me@example.org"},
                {"field": {"text": "Promo code"}, "value": "SAVE10"},
            ]),
        )
        .await
        .unwrap();
    let form = rig.form.lock().unwrap().clone();
    assert_eq!(form.holds("Email address"), "me@example.org");
    assert_eq!(form.holds("Promo code"), "SAVE10");
    assert_eq!(form.holds("Full name"), "Leap Day");
    let typed: Vec<String> = rig
        .fake
        .calls()
        .iter()
        .filter_map(|c| match c {
            Call::Text(TextInput::Paste(v) | TextInput::SetValue(v) | TextInput::Keystrokes(v)) => {
                Some(v.clone())
            }
            _ => None,
        })
        .collect();
    assert!(
        !typed.iter().any(|v| v == "leap.day+0229@example.com"),
        "the persona's own email was never typed: {typed:?}"
    );
    assert_eq!(r["fields"].as_array().unwrap().len(), 8, "{r}");
    assert_eq!(r["summary"], "set 8 fields as leap-day", "{r}");
}

#[tokio::test]
async fn an_unknown_persona_and_a_screen_with_nothing_for_it_are_refused_untouched() {
    let rig = signing();
    let e = rig.persona("nobody", json!([])).await.unwrap_err();
    assert!(
        e.message.contains("`nobody` is not a persona")
            && e.message
                .contains("edge-unicode, rtl-arabic, long-names, leap-day, invalid-email"),
        "{}",
        e.message
    );
    let bare = {
        let mut form = rig.form.lock().unwrap();
        form.fields = vec![("Promo code", String::new(), false)];
        form.tree()
    };
    rig.fake.set_tree(bare);
    let e = rig.persona("leap-day", json!([])).await.unwrap_err();
    assert!(
        e.message
            .contains("no field on this screen takes a value of the persona leap-day")
            && e.message.contains("\"Promo code\""),
        "{}",
        e.message
    );
    assert!(
        !rig.fake
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Gesture(_) | Call::Text(_))),
        "{:?}",
        rig.fake.calls()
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
