use crate::fakes;

use std::sync::{Arc, Mutex};

use fakes::OneDevice;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::calendar::CalendarNames;
use phonedriver_core::device::TextInput;
use phonedriver_core::geometry::{Point, Scale};
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{FakeDevice, english_names};
use serde_json::{Value, json};

#[derive(Clone)]
struct Node {
    key: String,
    class: &'static str,
    text: String,
    id: &'static str,
    at: [f32; 4],
    flags: String,
    tap: bool,
}

fn node(key: impl Into<String>, class: &'static str, at: [f32; 4]) -> Node {
    let key = key.into();
    Node {
        text: key.clone(),
        key,
        class,
        id: "",
        at: [at[0], at[1], at[0] + at[2], at[1] + at[3]],
        flags: String::new(),
        tap: true,
    }
}

const BUTTON: &str = "android.widget.Button";
const TEXT: &str = "android.widget.TextView";
const FIELD: &str = "android.widget.EditText";

impl Node {
    fn id(mut self, id: &'static str) -> Node {
        self.id = id;
        self
    }
    fn text(mut self, text: impl Into<String>) -> Node {
        self.text = text.into();
        self
    }
    fn flags(mut self, flags: &str) -> Node {
        self.flags = flags.into();
        self
    }
    fn inert(mut self) -> Node {
        self.tap = false;
        self
    }
}

fn drawn(nodes: &[Node]) -> RawTree {
    let mut all = vec![
        json!({"p": -1, "w": 1, "cls": "android.widget.FrameLayout", "b": [0, 0, 360, 800], "f": "vVe"}),
    ];
    for n in nodes {
        let mut one = json!({"p": 0, "w": 1, "cls": n.class, "text": n.text, "b": n.at, "f": format!("vVe{}", n.flags)});
        if n.tap {
            one["a"] = json!(["tap"]);
        }
        if !n.id.is_empty() {
            one["id"] = json!(n.id);
        }
        all.push(one);
    }
    let whole = json!({
        "windows": [{"id": 1, "type": "application", "package": "com.example", "bounds": [0, 0, 360, 800]}],
        "nodes": all,
    });
    RawTree::from_android_json(&whole.to_string(), Scale { density: 1.0 }).unwrap()
}

trait World: Send + 'static {
    fn draw(&self) -> Vec<Node>;
    fn tap(&mut self, key: &str);
    fn touch(&mut self, _at: Point) -> bool {
        false
    }
    fn tree(&self) -> RawTree {
        drawn(&self.draw())
    }
    fn text(&mut self, _text: &str) {}
    fn drag(&mut self, _from: Point, _to: Point) {}
    /// What the reads of the action that touched a wheel show while it is still turning (the fake's settle and
    /// observation take five), as on the iOS 26.5 Simulator, where the reply showed `"24" → "2"` and the wheel
    /// stopped at 1.
    fn passing(&mut self) -> Option<RawTree> {
        None
    }
}

struct Rig<W> {
    daemon: Arc<Daemon>,
    world: Arc<Mutex<W>>,
    taps: Arc<Mutex<Vec<String>>>,
    fake: Arc<FakeDevice>,
    _home: tempfile::TempDir,
}

fn picker<W: World>(world: W) -> Rig<W> {
    let world = Arc::new(Mutex::new(world));
    let taps = Arc::new(Mutex::new(Vec::new()));
    let fake = Arc::new(FakeDevice::new(vec![world.lock().unwrap().tree()]));
    let (w, log) = (world.clone(), taps.clone());
    fake.on_gesture(move |g| {
        let path = g.fingers.first()?;
        let (from, to) = (path.first()?.at, path.last()?.at);
        let mut world = w.lock().unwrap();
        if (from.x - to.x).hypot(from.y - to.y) < 4.0 && world.touch(from) {
            log.lock().unwrap().push("wheel".into());
            if let Some(turning) = world.passing() {
                return Some(
                    std::iter::repeat_n(turning, 5)
                        .chain([world.tree()])
                        .collect(),
                );
            }
        } else if (from.x - to.x).hypot(from.y - to.y) < 4.0 {
            let hit = world.draw().into_iter().rev().find(|n| {
                n.tap
                    && (n.at[0]..n.at[2]).contains(&from.x)
                    && (n.at[1]..n.at[3]).contains(&from.y)
            });
            match hit {
                Some(hit) => {
                    log.lock().unwrap().push(hit.key.clone());
                    world.tap(&hit.key);
                }
                None => log.lock().unwrap().push(format!("{},{}", from.x, from.y)),
            }
        } else {
            log.lock().unwrap().push("drag".into());
            world.drag(from, to);
        }
        Some(vec![world.tree()])
    });
    let w = world.clone();
    fake.on_text(move |t| {
        let (TextInput::Paste(text) | TextInput::SetValue(text) | TextInput::Keystrokes(text)) = t
        else {
            return None;
        };
        let mut world = w.lock().unwrap();
        world.text(text);
        Some(vec![world.tree()])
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
        world,
        taps,
        fake,
        _home: home,
    }
}

impl<W: World> Rig<W> {
    async fn select(&self, target: &str, value: &str) -> Result<Value, String> {
        self.daemon.call("s", "snapshot", json!({})).await.unwrap();
        self.taps.lock().unwrap().clear();
        let action = json!({"kind": "tap", "target": {"text": target}, "select": value});
        self.daemon
            .call("s", "act", json!({"action": action}))
            .await
            .map_err(|e| format!("{e:?}"))
    }

    fn taps(&self) -> Vec<String> {
        self.taps.lock().unwrap().clone()
    }
}

fn days_in(year: i32, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn names(locale: &str, months: [&str; 12], am: &str, pm: &str) -> CalendarNames {
    CalendarNames {
        locale: locale.into(),
        months: months
            .iter()
            .map(|m| {
                let short: String = m.chars().take(3).collect();
                vec![m.to_string(), m.to_string(), short.clone(), short]
            })
            .collect(),
        am: vec![am.into()],
        pm: vec![pm.into()],
        digits: String::new(),
    }
}

fn german() -> CalendarNames {
    names(
        "de-DE",
        [
            "Januar",
            "Februar",
            "März",
            "April",
            "Mai",
            "Juni",
            "Juli",
            "August",
            "September",
            "Oktober",
            "November",
            "Dezember",
        ],
        "AM",
        "PM",
    )
}

fn japanese() -> CalendarNames {
    names(
        "ja-JP",
        [
            "1月", "2月", "3月", "4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月", "12月",
        ],
        "午前",
        "午後",
    )
}

/// Date wheels as the platform's: a typed column moves its neighbours when it goes from one end to the other
/// (`Jan` to `Dec` is one month back, into the year before), and a day the month does not have is not taken.
struct DateWheels {
    names: CalendarNames,
    open: bool,
    at: (i32, u32, u32),
    numbered: bool,
    focus: Option<&'static str>,
    picked: String,
}

impl World for DateWheels {
    fn draw(&self) -> Vec<Node> {
        if !self.open {
            return vec![
                node("Date", BUTTON, [0.0, 60.0, 180.0, 48.0]),
                node("picked", TEXT, [0.0, 120.0, 360.0, 40.0])
                    .text(&self.picked)
                    .inert(),
            ];
        }
        let (y, m, d) = self.at;
        let column = |key: &'static str, x: f32, value: String| {
            node(key, FIELD, [x, 348.0, 80.0, 48.0])
                .text(value)
                .id("android:id/numberpicker_input")
                .flags(if self.focus == Some(key) { "EF" } else { "E" })
        };
        let ok = node("OK", BUTTON, [260.0, 700.0, 90.0, 48.0]).id("android:id/button1");
        if self.numbered {
            return vec![
                column("year", 40.0, y.to_string()),
                column("month", 140.0, m.to_string()),
                column("day", 240.0, d.to_string()),
                ok,
            ];
        }
        vec![
            column("month", 40.0, self.names.months[m as usize - 1][2].clone()),
            column("day", 140.0, format!("{d:02}")),
            column("year", 240.0, y.to_string()),
            ok,
        ]
    }

    fn tap(&mut self, key: &str) {
        match key {
            "Date" => self.open = true,
            "month" => self.focus = Some("month"),
            "day" => self.focus = Some("day"),
            "year" => self.focus = Some("year"),
            _ => {
                self.open = false;
                let (y, m, d) = self.at;
                self.picked = format!("picked {y:04}-{m:02}-{d:02}");
            }
        }
    }

    fn text(&mut self, text: &str) {
        let (y, m, d) = &mut self.at;
        match self.focus {
            Some("year") => *y = text.parse().unwrap_or(*y),
            Some("month") => {
                let named = match text.parse::<u32>() {
                    Ok(n) if self.numbered => Some((n + 11) % 12 + 1),
                    _ => self.names.month_named(text),
                };
                let Some(to) = named else {
                    return;
                };
                match (*m, to) {
                    (1, 12) => *y -= 1,
                    (12, 1) => *y += 1,
                    _ => {}
                }
                *m = to;
            }
            Some("day") => match text.parse() {
                Ok(to) if (1..=days_in(*y, *m)).contains(&to) => *d = to,
                _ => {}
            },
            _ => {}
        }
        *d = (*d).min(days_in(*y, *m));
    }
}

fn date_wheels(names: CalendarNames) -> DateWheels {
    DateWheels {
        names,
        open: false,
        at: (2026, 1, 15),
        numbered: false,
        focus: None,
        picked: "nothing picked".into(),
    }
}

#[tokio::test]
async fn date_wheels_are_typed_into_until_one_read_shows_the_whole_date() {
    for date in ["2031-12-31", "2028-02-29", "1990-03-07", "2026-01-15"] {
        let rig = picker(date_wheels(english_names()));
        rig.select("Date", date).await.unwrap();
        assert_eq!(rig.world.lock().unwrap().picked, format!("picked {date}"));
    }
    let rig = picker(date_wheels(german()));
    rig.fake.answer_calendar_names(Some(german()));
    rig.select("Date", "2027-03-31").await.unwrap();
    assert_eq!(rig.world.lock().unwrap().picked, "picked 2027-03-31");
}

/// Time wheels: an hour, a minute and the device's word for the half of the day; the hour typed from 11 to 12
/// turns the half over, as the platform's does.
struct TimeWheels {
    names: CalendarNames,
    open: bool,
    at: (u32, u32, bool),
    from_zero: bool,
    focus: Option<&'static str>,
    picked: String,
}

impl World for TimeWheels {
    fn draw(&self) -> Vec<Node> {
        if !self.open {
            return vec![node("Time", BUTTON, [0.0, 60.0, 180.0, 48.0])];
        }
        let (h, m, pm) = self.at;
        let column = |key: &'static str, x: f32, value: String| {
            node(key, FIELD, [x, 348.0, 80.0, 48.0])
                .text(value)
                .id("android:id/numberpicker_input")
                .flags(if self.focus == Some(key) { "EF" } else { "E" })
        };
        let half = if pm {
            &self.names.pm[0]
        } else {
            &self.names.am[0]
        };
        vec![
            column("hour", 40.0, h.to_string()),
            column("minute", 140.0, format!("{m:02}")),
            column("half", 240.0, half.clone()),
            node("OK", BUTTON, [260.0, 700.0, 90.0, 48.0]).id("android:id/button1"),
        ]
    }

    fn tap(&mut self, key: &str) {
        match key {
            "Time" => self.open = true,
            "hour" => self.focus = Some("hour"),
            "minute" => self.focus = Some("minute"),
            "half" => self.focus = Some("half"),
            _ => {
                self.open = false;
                let (h, m, pm) = self.at;
                self.picked = format!("picked {:02}:{m:02}", h % 12 + if pm { 12 } else { 0 });
            }
        }
    }

    fn text(&mut self, text: &str) {
        let (h, m, pm) = &mut self.at;
        match self.focus {
            Some("hour") => {
                let Ok(to) = text.parse::<u32>() else { return };
                if self.from_zero && to > 11 {
                    return;
                }
                if (*h, to) == (11, 12) || (*h, to) == (12, 11) {
                    *pm = !*pm;
                }
                *h = to;
            }
            Some("minute") => *m = text.parse().unwrap_or(*m),
            Some("half") => {
                if let Some(second) = self.names.half_named(text) {
                    *pm = second;
                }
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn time_wheels_are_typed_into_and_the_half_of_the_day_is_the_devices_word() {
    for (names, time) in [
        (english_names(), "19:45"),
        (english_names(), "00:00"),
        (english_names(), "12:30"),
        (japanese(), "23:59"),
    ] {
        let rig = picker(TimeWheels {
            names: names.clone(),
            open: false,
            at: (11, 5, false),
            from_zero: false,
            focus: None,
            picked: String::new(),
        });
        rig.fake.answer_calendar_names(Some(names));
        rig.select("Time", time).await.unwrap();
        assert_eq!(rig.world.lock().unwrap().picked, format!("picked {time}"));
    }
}

/// The platform's time picker: a clock, one button that turns it into two fields and a menu for the half of the
/// day, and back. Its ids are the platform's; its words are German.
struct TypedTime {
    typing: bool,
    open: bool,
    menu: bool,
    at: (String, String, bool),
    own_digits: bool,
    closes: Closes,
    focus: Option<&'static str>,
    picked: String,
}

#[derive(PartialEq)]
enum Closes {
    UnlessTheHourIs12,
    Never,
}

impl World for TypedTime {
    fn draw(&self) -> Vec<Node> {
        if !self.open {
            return vec![
                node("Time", BUTTON, [0.0, 60.0, 180.0, 48.0]),
                node("picked", TEXT, [0.0, 120.0, 360.0, 40.0])
                    .text(&self.picked)
                    .inert(),
            ];
        }
        let mut all = vec![
            node("mode", BUTTON, [20.0, 700.0, 48.0, 48.0])
                .text("Zur Texteingabe wechseln")
                .id("android:id/toggle_mode"),
            node("OK", BUTTON, [260.0, 700.0, 90.0, 48.0]).id("android:id/button1"),
        ];
        if !self.typing {
            return all;
        }
        let field = |key: &'static str, x: f32, value: &str| {
            node(key, FIELD, [x, 400.0, 60.0, 56.0])
                .text(value)
                .flags(if self.focus == Some(key) { "EF" } else { "E" })
        };
        all.push(field("hour", 60.0, &self.at.0).id("android:id/input_hour"));
        all.push(field("minute", 130.0, &self.at.1).id("android:id/input_minute"));
        all.push(
            node("half", "android.widget.Spinner", [230.0, 400.0, 90.0, 56.0])
                .text(if self.at.2 { "PM" } else { "AM" })
                .id("android:id/am_pm_spinner"),
        );
        if self.menu {
            all.push(node(
                "AM",
                "android.widget.CheckedTextView",
                [230.0, 460.0, 90.0, 48.0],
            ));
            all.push(node(
                "PM",
                "android.widget.CheckedTextView",
                [230.0, 510.0, 90.0, 48.0],
            ));
        }
        all
    }

    fn tap(&mut self, key: &str) {
        match key {
            "Time" => self.open = true,
            "mode" => self.typing = !self.typing,
            "hour" => self.focus = Some("hour"),
            "minute" => self.focus = Some("minute"),
            "half" => self.menu = true,
            "AM" | "PM" => {
                self.at.2 = key == "PM";
                self.menu = false;
            }
            _ if self.closes == Closes::Never
                || (self.closes == Closes::UnlessTheHourIs12 && self.at.0 == "12") => {}
            _ => {
                self.open = false;
                let plain = |text: &str| -> String {
                    text.chars()
                        .filter_map(phonedriver_core::calendar::digit)
                        .map(|d| char::from_digit(d, 10).unwrap())
                        .collect()
                };
                let hour: u32 = plain(&self.at.0).parse().unwrap_or(99);
                self.picked = format!(
                    "picked {:02}:{}",
                    hour % 12 + if self.at.2 { 12 } else { 0 },
                    plain(&self.at.1)
                );
            }
        }
    }

    fn text(&mut self, text: &str) {
        let text = if self.own_digits && text.chars().any(|c| c.is_ascii_digit()) {
            ""
        } else {
            text
        };
        match self.focus {
            Some("hour") => self.at.0 = text.into(),
            Some("minute") => self.at.1 = text.into(),
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_picker_that_stays_open_when_its_button_is_tapped_is_not_reported_as_set() {
    let typed = |closes: Closes| TypedTime {
        typing: false,
        open: false,
        menu: false,
        at: ("9".into(), "05".into(), false),
        own_digits: false,
        closes,
        focus: None,
        picked: String::new(),
    };
    for time in ["00:30", "12:05"] {
        let rig = picker(typed(Closes::UnlessTheHourIs12));
        let r = rig.select("Time", time).await;
        assert_eq!(
            rig.world.lock().unwrap().picked,
            format!("picked {time}"),
            "a field that counts the hours from 0 is given 0: {r:?}"
        );
    }
    let rig = picker(typed(Closes::Never));
    let e = rig.select("Time", "19:45").await.unwrap_err();
    assert!(
        e.contains("stayed open when the button that confirms it was tapped"),
        "{e}"
    );
    assert!(rig.world.lock().unwrap().open);
}

/// A clock with nothing but its face, as Compose Material 3 draws it: the hours, then by itself the minutes in
/// fives; a tap between two marks goes to the nearer one and a drag stays where it ends, a minute short at first.
struct Clock {
    names: CalendarNames,
    whole_day: bool,
    open: bool,
    minutes: bool,
    at: (u32, u32, bool),
    short: bool,
    picked: String,
}

const MIDDLE: (f32, f32) = (180.0, 450.0);

impl World for Clock {
    fn draw(&self) -> Vec<Node> {
        if !self.open {
            return vec![node("Time", BUTTON, [0.0, 60.0, 180.0, 48.0])];
        }
        let (h, m, pm) = self.at;
        let chip = |key: &'static str, x: f32, says: String, on: bool| {
            node(key, BUTTON, [x, 240.0, 96.0, 80.0])
                .text(if on { says } else { key.to_string() })
                .flags(if on { "cC" } else { "c" })
        };
        let mut all = vec![
            chip("Stunde", 60.0, format!("{h} Uhr"), !self.minutes),
            chip("Minuten", 170.0, format!("{m} Minuten"), self.minutes),
            node("OK", BUTTON, [260.0, 700.0, 90.0, 48.0]),
        ];
        if !self.whole_day {
            for (second, name) in [(false, &self.names.am[0]), (true, &self.names.pm[0])] {
                all.push(
                    node(
                        name.clone(),
                        BUTTON,
                        [
                            290.0,
                            240.0 + if second { 40.0 } else { 0.0 },
                            48.0,
                            if second { 48.0 } else { 40.0 },
                        ],
                    )
                    .flags(if pm == second { "cC" } else { "c" }),
                );
            }
        }
        let marks: Vec<u32> = match (self.minutes, self.whole_day) {
            (true, _) => (0..12).map(|n| n * 5).collect(),
            (false, false) => (1..=12).collect(),
            (false, true) => (0..24).collect(),
        };
        for n in marks {
            let turn = if self.minutes {
                n as f32 / 60.0
            } else {
                (n % 12) as f32 / 12.0
            };
            let angle = turn * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
            let radius = if !self.minutes && self.whole_day && (n == 0 || n > 12) {
                70.0
            } else {
                110.0
            };
            let (x, y) = (
                MIDDLE.0 + radius * angle.cos(),
                MIDDLE.1 + radius * angle.sin(),
            );
            all.push(
                node(
                    format!("mark {n}"),
                    BUTTON,
                    [x - 24.0, y - 24.0, 48.0, 48.0],
                )
                .text(format!(
                    "{n} {}",
                    if self.minutes { "Minuten" } else { "Uhr" }
                ))
                .flags("c"),
            );
        }
        all
    }

    fn tap(&mut self, key: &str) {
        match key.split_once(' ') {
            _ if key == "Time" => self.open = true,
            _ if key == "Stunde" => self.minutes = false,
            _ if key == "Minuten" => self.minutes = true,
            _ if key == "OK" => {
                self.open = false;
                let (h, m, pm) = self.at;
                let hour = if self.whole_day {
                    h
                } else {
                    h % 12 + if pm { 12 } else { 0 }
                };
                self.picked = format!("picked {hour:02}:{m:02}");
            }
            Some(("mark", n)) if self.minutes => self.at.1 = n.parse().unwrap(),
            Some(("mark", n)) => {
                self.at.0 = n.parse().unwrap();
                self.minutes = true;
            }
            _ => self.at.2 = self.names.half_named(key).unwrap_or(self.at.2),
        }
    }

    fn drag(&mut self, _from: Point, to: Point) {
        if !self.minutes {
            return;
        }
        let angle = (to.y - MIDDLE.1).atan2(to.x - MIDDLE.0) + std::f32::consts::FRAC_PI_2;
        let minute = angle.rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU * 60.0;
        let short = if std::mem::take(&mut self.short) {
            1.0
        } else {
            0.0
        };
        self.at.1 = (minute - short).round().rem_euclid(60.0) as u32;
    }
}

#[tokio::test]
async fn a_clock_with_only_its_face_is_set_by_its_marks_and_a_minute_between_two_by_a_drag_that_is_read_back()
 {
    for (names, whole_day, time) in [
        (english_names(), false, "19:45"),
        (english_names(), false, "00:30"),
        (english_names(), false, "07:47"),
        (japanese(), false, "12:01"),
        (english_names(), true, "23:59"),
        (english_names(), true, "00:07"),
    ] {
        let rig = picker(Clock {
            names: names.clone(),
            whole_day,
            open: false,
            minutes: false,
            at: (9, 5, false),
            short: true,
            picked: String::new(),
        });
        rig.fake.answer_calendar_names(Some(names));
        let r = rig.select("Time", time).await;
        assert_eq!(
            rig.world.lock().unwrap().picked,
            format!("picked {time}"),
            "{r:?} {:?}",
            rig.taps()
        );
    }
}
