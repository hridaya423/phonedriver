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

#[tokio::test(start_paused = true)]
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
