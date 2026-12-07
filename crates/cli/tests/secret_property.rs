//! Read with `.claude/skills/verify-secrets/SKILL.md`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use phonedriver::daemon::progress;
use phonedriver::daemon::trace::TraceOptions;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{
    Capabilities, Device, DeviceCore, DeviceEvent, ShellReply, TextInput, Touch, WebPage,
};
use phonedriver_core::error::Error;
use phonedriver_core::fault::Kind;
use phonedriver_core::geometry::{Point, Scale};
use phonedriver_core::raw::RawTree;
use phonedriver_core::requests::Outcome;
use phonedriver_core::testing::FakeDevice;
use proptest::prelude::*;
use serde_json::{Value, json};

struct One(Arc<FakeDevice>);

#[async_trait]
impl DeviceSource for One {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: "fake:1".into(),
            model: "Fake".into(),
            os: None,
            tier: "fake".into(),
            capabilities: self.0.info().capabilities,
        }])
    }
    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.0.clone())
    }
}

#[derive(Clone, Default)]
struct Screen {
    focus: Option<Field>,
    note: String,
    password: String,
    password_took: Vec<String>,
    ears: Ears,
    wipes: (usize, usize),
    placed: usize,
    /// A button that repeats the note lies over the label, for the layout check to quote.
    crowded: bool,
}

/// What the fields take: everything, nothing, or (as a Flutter app's on Android, D278) everything but a paste.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Ears {
    #[default]
    All,
    Deaf,
    NoPaste,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Field {
    Note,
    Password,
}

impl Screen {
    fn tree(&self) -> RawTree {
        let focused = |f| if self.focus == Some(f) { "F" } else { "" };
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
            {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{}","desc":"Note","b":[0,100,360,160],"f":"vVeE{}","a":["tap","set_text"]}},
            {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{}","desc":"Password","b":[0,200,360,260],"f":"vVeEP{}","a":["tap","set_text"]}},
            {{"p":0,"w":1,"cls":"android.widget.TextView","text":"{}","b":[0,300,360,360],"f":"vVe","a":["tap"]}}]}}"#,
            self.note,
            focused(Field::Note),
            "•".repeat(self.password.chars().count()),
            focused(Field::Password),
            if self.note.is_empty() {
                "Nothing yet"
            } else {
                &self.note
            },
        );
        let json = if self.crowded {
            format!(
                r#"{},{{"p":0,"w":1,"cls":"android.widget.Button","text":"{}","desc":"Copy","b":[100,320,360,400],"f":"vVe","a":["tap"]}}]}}"#,
                json.strip_suffix("]}").unwrap(),
                self.note
            )
        } else {
            json
        };
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    }

    /// A value set on a field where it is, whatever has focus (decision D625).
    fn put(&mut self, field: Field, text: &TextInput) {
        let (TextInput::SetValue(t) | TextInput::SetSecret(t)) = text else {
            panic!("a field is set to a value: {text:?}")
        };
        if self.ears == Ears::Deaf {
            return;
        }
        self.placed += 1;
        match field {
            Field::Note => self.note = t.clone(),
            Field::Password => {
                self.password_took.push(t.clone());
                self.password = t.clone();
            }
        }
    }

    fn take(&mut self, text: &TextInput) {
        let pasted = matches!(text, TextInput::Paste(_) | TextInput::PasteSecret(_));
        let Some(field) = self.focus.filter(|_| match self.ears {
            Ears::All => true,
            Ears::Deaf => false,
            Ears::NoPaste => !pasted,
        }) else {
            return;
        };
        let (TextInput::SetValue(t)
        | TextInput::SetSecret(t)
        | TextInput::Paste(t)
        | TextInput::PasteSecret(t)
        | TextInput::Keystrokes(t)) = text;
        let deletes = t.chars().filter(|c| *c == '\u{8}').count();
        let t: String = t.chars().filter(|c| *c != '\u{8}').collect();
        let value = match field {
            Field::Note => &mut self.note,
            Field::Password => {
                if deletes == 0 || !t.is_empty() {
                    self.password_took.push(t.clone());
                }
                &mut self.password
            }
        };
        if deletes > 0 {
            self.wipes.0 += 1;
            self.wipes.1 += usize::from(field == Field::Password);
        }
        for _ in 0..deletes {
            value.pop();
        }
        match text {
            TextInput::SetValue(_) | TextInput::SetSecret(_) => *value = t,
            _ => value.push_str(&t),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Aim {
    Note,
    Password,
    NoteByName,
    PasswordByName,
    Focused,
}

#[derive(Debug, Clone)]
enum Step {
    Snapshot,
    /// `snapshot --layout` of a screen with two elements over each other, which its lines quote.
    Layout,
    /// With `short`, the text is that many characters (1 to 3), which the daemon masks only where it is a whole
    /// text (decision D1230).
    Type {
        flagged: bool,
        into: Aim,
        submit: bool,
        append: bool,
        in_batch: bool,
        short: usize,
    },
    Shell {
        flagged: bool,
        echoes: bool,
    },
    Tap(Field),
    TapNothing,
    TapWhatTheNoteSays,
    TapTheTextOfASecret,
    Page,
    Notifications {
        waited: bool,
    },
    Files,
    /// A person is asked to do something, in words that may repeat what the agent was told (decision D165).
    Handoff {
        echoes: bool,
    },
    Find,
    /// An iOS read in which a secret lies across unit 512 of a value, where iOS cuts it (decision D802). With
    /// `halved`, the cut fell inside an emoji, which reads as U+FFFD.
    Cut {
        shows: usize,
        halved: bool,
    },
    Check {
        field: Field,
        wrong: bool,
    },
    Journal,
    /// The read a path's landmark is chosen from when a run is saved under `paths/` (decision D118).
    Landmark,
    RecordStart,
    RecordStop,
    Setting {
        restore: bool,
    },
    /// The device learns something that repeats every earlier secret, which the daemon keeps in the trace and
    /// `why` (decision D641).
    Remark,
    /// The device pushes a crash, or that the app stopped answering, in words that repeat every earlier secret:
    /// before a tap, during a wait and before a batch (decision D682).
    Fault {
        hangs: bool,
    },
    /// A person takes the phone over on the live page, types a password into the password field and hands it
    /// back (decision D172). The daemon is not told it is secret.
    Takeover,
    /// A tap during which the page sends every earlier secret in a path segment and a query value, then `logs`
    /// with `net` and `wait request:`; `all` asks for every request (decisions D214 to D216).
    Requests {
        all: bool,
    },
    /// A person teaches a flow (decision D229): taps the password field, types a password on the phone itself,
    /// taps the text that repeats the note, and someone stops the teaching. The daemon is not told it is secret.
    Teach,
    /// A `set` of a plain note and a password, either of which may be marked secret (decision D147).
    Set {
        note_flagged: bool,
        password_flagged: bool,
        in_batch: bool,
        password_first: bool,
    },
    /// A `set --persona`, whose password the caller never typed, beside a note marked secret or no field at all
    /// (decision D1122).
    Persona {
        in_batch: bool,
        noted: bool,
    },
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let into = prop_oneof![
        Just(Aim::Note),
        Just(Aim::Password),
        Just(Aim::NoteByName),
        Just(Aim::PasswordByName),
        Just(Aim::Focused),
    ];
    let typed = (
        any::<bool>(),
        into,
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        prop_oneof![2 => Just(0usize), 1 => 1..=3usize],
    )
        .prop_map(
            |(flagged, into, submit, append, in_batch, short)| Step::Type {
                flagged,
                into,
                submit,
                append,
                in_batch,
                short,
            },
        );
    let step = prop_oneof![
        4 => typed,
        2 => any::<(bool, bool)>().prop_map(|(flagged, echoes)| Step::Shell { flagged, echoes }),
        1 => Just(Step::Landmark),
        1 => Just(Step::TapNothing),
        1 => Just(Step::TapWhatTheNoteSays),
        1 => Just(Step::TapTheTextOfASecret),
        2 => Just(Step::Snapshot),
        1 => Just(Step::Layout),
        1 => Just(Step::Tap(Field::Note)),
        1 => Just(Step::Tap(Field::Password)),
        1 => Just(Step::Find),
        1 => (1..16usize, any::<bool>()).prop_map(|(shows, halved)| Step::Cut { shows, halved }),
        1 => (any::<bool>(), any::<bool>()).prop_map(|(note, wrong)| Step::Check {
            field: if note { Field::Note } else { Field::Password },
            wrong,
        }),
        1 => Just(Step::Journal),
        1 => Just(Step::RecordStart),
        1 => Just(Step::RecordStop),
        1 => Just(Step::Page),
        1 => any::<bool>().prop_map(|waited| Step::Notifications { waited }),
        1 => any::<bool>().prop_map(|restore| Step::Setting { restore }),
        1 => Just(Step::Files),
        1 => any::<bool>().prop_map(|echoes| Step::Handoff { echoes }),
        1 => Just(Step::Takeover),
        1 => Just(Step::Remark),
        1 => any::<bool>().prop_map(|hangs| Step::Fault { hangs }),
        1 => any::<bool>().prop_map(|all| Step::Requests { all }),
        1 => Just(Step::Teach),
        3 => any::<(bool, bool, bool, bool)>().prop_map(
            |(note_flagged, password_flagged, in_batch, password_first)| Step::Set {
                note_flagged,
                password_flagged,
                in_batch,
                password_first,
            }
        ),
        1 => any::<(bool, bool)>().prop_map(|(in_batch, noted)| Step::Persona { in_batch, noted }),
    ];
    prop::collection::vec(step, 1..7)
}

/// `text` as a page puts it in a URL: every byte but a letter or a digit as `%XX`.
fn escaped(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files(&p));
        } else if !p
            .extension()
            .is_some_and(|e| e == "sock" || e == "png" || e == "mp4")
        {
            out.push(p);
        }
    }
    out
}

struct Front {
    socket: PathBuf,
    human: String,
    clients: tokio::sync::Mutex<std::collections::HashMap<String, phonedriver::client::Client>>,
}

async fn through(
    d: &Arc<Daemon>,
    front: Option<&Front>,
    session: &str,
    method: &str,
    params: Value,
) -> (Result<Value, String>, Vec<String>) {
    let mut lines = Vec::new();
    let Some(front) = front else {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let got = progress::told(Some(tx), d.call(session, method, params))
            .await
            .map_err(|e| format!("{e:?}"));
        while let Ok(line) = rx.try_recv() {
            lines.push(line);
        }
        return (got, lines);
    };
    let mut clients = front.clients.lock().await;
    if !clients.contains_key(session) {
        let client = phonedriver::client::Client::connect_to(&front.socket, session)
            .await
            .unwrap();
        clients.insert(session.to_string(), client);
    }
    let client = clients.get_mut(session).unwrap();
    let mut params = params;
    if phonedriver::daemon::human::ONLY_THE_PERSON.contains(&method) {
        params["human"] = json!(front.human);
    }
    let got = client
        .call_with(method, params, |line| lines.push(line.to_string()))
        .await
        .map_err(|e| format!("{e:?}"));
    (got, lines)
}

#[derive(Default)]
struct Seen {
    typed_ok: usize,
    typed_refused: usize,
    shells: usize,
    checks: usize,
    laid: usize,
    settings: usize,
    secrets: usize,
    by_hand: usize,
    wipes: (usize, usize),
    placed: usize,
    faults: usize,
    owed: usize,
    cuts: usize,
    leaks: Vec<String>,
}

/// An iOS screen whose note and a paragraph read as the first 512 UTF-16 units of text that ends in `secret`, of
/// which `shows` characters are before the cut. The paragraph's label is whole, as iOS gives it.
fn cut_screen(secret: &str, shows: usize, halved: bool) -> RawTree {
    let units = 512 - usize::from(halved);
    let whole = format!("{}{secret}", "-".repeat(units - shows));
    let mut value = whole[..units].to_string();
    if halved {
        value.push('\u{fffd}');
    }
    let (value, whole) = (json!(value), json!(whole));
    RawTree::from_ios_json(&format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"cls":"XCUIElementTypeApplication","text":"Example","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"cls":"XCUIElementTypeTextView","text":"Note","sd":{value},"b":[0,100,360,160],"f":"vVeE","a":["tap"]}},
        {{"p":0,"cls":"XCUIElementTypeStaticText","text":{whole},"sd":{value},"b":[0,300,360,360],"f":"vVe"}}]}}"#
    ))
    .unwrap()
}

/// With `keys`, the phone cannot set a field's value, as an iPhone cannot: a field that holds text is emptied with
/// backspaces sent as keys before the text. With `sim`, it is a Simulator that sets a field where it is, so a
/// secret is sent as a set and never as text.
async fn session(
    steps: &[Step],
    full: bool,
    ears: Ears,
    fails: bool,
    keys: bool,
    sim: bool,
    home: &Path,
) -> Seen {
    let screen = Arc::new(Mutex::new(Screen {
        ears,
        ..Screen::default()
    }));
    let mut fake = FakeDevice::new(vec![screen.lock().unwrap().tree()])
        .lacking(if keys || sim {
            Capabilities::FRAMES | Capabilities::TEXT_SET
        } else {
            Capabilities::FRAMES
        })
        .with_requests()
        .telling_faults();
    if sim {
        fake = fake.with_id("sim:FAKE-UDID").setting_fields();
    }
    let fake = Arc::new(fake);
    fake.with_recorder();
    let s = screen.clone();
    fake.on_field(move |field, t| {
        let mut s = s.lock().unwrap();
        let field = if field.bounds.y < 200.0 {
            Field::Note
        } else {
            Field::Password
        };
        s.put(field, t);
        (Ok(true), Some(vec![s.tree()]))
    });
    let s = screen.clone();
    let sent: Arc<Mutex<Vec<String>>> = Arc::default();
    let (queued, requests) = (sent.clone(), fake.request_log());
    fake.on_gesture(move |g| {
        for (n, url) in queued.lock().unwrap().drain(..).enumerate() {
            let id = format!("r{n}");
            requests.began(&id, "POST", &url, "https://form.example/");
            requests.ended(
                &id,
                Outcome::Status(500),
                std::time::Duration::from_millis(5),
            );
        }
        let mut s = s.lock().unwrap();
        let y = g.fingers.first()?.first()?.at.y;
        s.focus = match y {
            y if (100.0..160.0).contains(&y) => Some(Field::Note),
            y if (200.0..260.0).contains(&y) => Some(Field::Password),
            _ => None,
        };
        Some(vec![s.tree()])
    });
    let s = screen.clone();
    fake.on_text(move |t| {
        let mut s = s.lock().unwrap();
        s.take(t);
        Some(vec![s.tree()])
    });
    let farmed = crate::guard_rig::through_the_farm_requested();
    let host_dir = farmed.then(|| tempfile::tempdir_in(home).unwrap());
    let agent_dir = farmed.then(|| tempfile::tempdir_in(home).unwrap());
    let host_home = host_dir
        .as_ref()
        .map_or_else(|| home.to_path_buf(), |d| d.path().to_path_buf());
    let d = Daemon::with_trace(
        Arc::new(One(fake.clone())),
        Config {
            home: host_home.clone(),
        },
        TraceOptions {
            full,
            screens: false,
        },
    );
    let front: Option<Arc<Front>> = if farmed {
        let host = crate::guard_rig::test_socket(&host_home, "host.sock");
        let listener = phonedriver::daemon::socket::listen(&host).await.unwrap();
        tokio::spawn(d.clone().serve_on(listener));
        let socket = crate::guard_rig::farm_front(
            host,
            host_home.clone(),
            agent_dir.as_ref().unwrap().path(),
        )
        .await;
        Some(Arc::new(Front {
            socket,
            human: std::fs::read_to_string(phonedriver::daemon::human::file(
                agent_dir.as_ref().unwrap().path(),
            ))
            .unwrap(),
            clients: Default::default(),
        }))
    } else {
        None
    };
    let told: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = told.clone();
    d.notify_with(move |n| log.lock().unwrap().push(format!("{} {}", n.title, n.body)));
    let mut seen = Seen::default();
    let mut secrets: Vec<String> = Vec::new();
    let mut by_hand: Vec<String> = Vec::new();
    let mut heads: Vec<String> = Vec::new();
    let mut fails = fails;
    let mut watcher = d.events();
    let mut call = async |session: &str, method: &str, params: Value| -> (bool, String) {
        let (got, lines) = through(&d, front.as_deref(), session, method, params).await;
        let (ok, mut said) = match got {
            Ok(v) => (true, v.to_string()),
            Err(e) => (false, e),
        };
        for line in lines {
            said.push_str(&format!(" [progress: {line}]"));
        }
        while let Ok(event) = watcher.try_recv() {
            said.push_str(&format!(" [watcher: {event}]"));
        }
        (ok, said)
    };
    let first = call("s", "snapshot", json!({})).await;
    if let Some(front) = &front {
        assert!(
            first.0 && !front.clients.lock().await.is_empty(),
            "the farm was not on the path: {}",
            first.1
        );
    }
    for (i, step) in steps.iter().enumerate() {
        let (what, (_, said)) = match step {
            Step::Snapshot => ("snapshot", call("s", "snapshot", json!({})).await),
            Step::Layout => {
                let crowd = |crowded| {
                    let mut s = screen.lock().unwrap();
                    s.crowded = crowded;
                    fake.set_tree(s.tree());
                };
                crowd(true);
                let said = call("s", "snapshot", json!({"layout": true})).await;
                crowd(false);
                seen.laid += usize::from(said.1.contains(": overlaps "));
                ("snapshot --layout", said)
            }
            Step::Find => ("find", call("s", "find", json!({"text": "Note"})).await),
            Step::Cut { shows, halved } => {
                let secret = format!("Cu{i}Qz7kWm3pRx9tLd");
                secrets.push(secret.clone());
                heads.push(format!("---{}", &secret[..*shows]));
                fake.answer_shell(ShellReply {
                    exit: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                    timed_out: false,
                });
                let mut said = call("s", "shell", json!({"command": secret, "secret": true}))
                    .await
                    .1;
                fake.set_tree(cut_screen(&secret, *shows, *halved));
                let mut read = String::new();
                for (method, params) in [
                    ("snapshot", json!({})),
                    ("snapshot", json!({"elements": true})),
                    ("find", json!({"text": "Note"})),
                    ("check", json!({"target": {"text": "Note"}})),
                    (
                        "check",
                        json!({"target": {"text": "Note"}, "equals": "something it does not show"}),
                    ),
                    (
                        "act",
                        json!({"action": {"kind": "tap", "target": {"text": "Note"}}}),
                    ),
                    ("journal", json!({})),
                ] {
                    read.push(' ');
                    read.push_str(&call("s", method, params).await.1);
                }
                seen.cuts += usize::from(read.contains("•••…"));
                said.push_str(&read);
                fake.set_tree(screen.lock().unwrap().tree());
                said.push_str(&call("s", "snapshot", json!({})).await.1);
                ("a read of a value iOS cut", (true, said))
            }
            Step::Check { field, wrong } => {
                let name = if *field == Field::Note {
                    "Note"
                } else {
                    "Password"
                };
                let mut p = json!({"target": {"text": name}});
                if *wrong {
                    p["equals"] = json!("something it does not show");
                }
                let said = call("s", "check", p).await;
                if said.0 {
                    seen.checks += 1;
                }
                ("check", said)
            }
            Step::Journal => ("journal", call("s", "journal", json!({})).await),
            Step::Landmark => (
                "snapshot with elements",
                call("s", "snapshot", json!({"elements": true})).await,
            ),
            Step::Setting { restore } => {
                let index = phonedriver_core::settings::SettingsIndex {
                    screens: vec![phonedriver_core::settings::SettingScreen {
                        key: "note".into(),
                        about: "Note".into(),
                        link: None,
                    }],
                    items: vec![phonedriver_core::settings::SettingItem {
                        key: "note/text".into(),
                        purpose: "A note".into(),
                        values: "TEXT".into(),
                        writable: true,
                        confirm: false,
                        screen: 0,
                    }],
                };
                fake.with_settings(index, &[("note/text", &secrets.join(" "))]);
                let said = if *restore {
                    call("s", "setting", json!({"restore": []})).await
                } else {
                    call(
                        "s",
                        "setting",
                        json!({"key": "note/text", "value": "plain"}),
                    )
                    .await
                };
                if said.0 {
                    seen.settings += 1;
                }
                ("setting", said)
            }
            Step::Tap(field) => {
                let name = if *field == Field::Note {
                    "Note"
                } else {
                    "Password"
                };
                (
                    "tap",
                    call(
                        "s",
                        "act",
                        json!({"action": {"kind": "tap", "target": {"text": name}}}),
                    )
                    .await,
                )
            }
            Step::TapNothing => (
                "tap nothing",
                call(
                    "s",
                    "act",
                    json!({"action": {"kind": "tap", "target": {"point": {"x": 180, "y": 600}}}}),
                )
                .await,
            ),
            Step::TapTheTextOfASecret => {
                let text = secrets.last().cloned().unwrap_or_else(|| "Note".into());
                (
                    "tap by the text of a secret",
                    call(
                        "s",
                        "act",
                        json!({"action": {"kind": "tap", "target": {"text": text}}}),
                    )
                    .await,
                )
            }
            Step::TapWhatTheNoteSays => {
                let (_, shown) = call("s", "snapshot", json!({})).await;
                let label = shown
                    .split("@e")
                    .filter_map(|rest| rest.split_once(" text "))
                    .map(|(number, _)| format!("e{number}"))
                    .last()
                    .unwrap_or_default();
                (
                    "tap the label",
                    call(
                        "s",
                        "act",
                        json!({"action": {"kind": "tap", "target": {"ref": label}}}),
                    )
                    .await,
                )
            }
            Step::RecordStart => {
                let path = home.join(format!("rec{i}.mp4"));
                (
                    "record start",
                    call("s", "record", json!({"action": "start", "path": path})).await,
                )
            }
            Step::RecordStop => (
                "record stop",
                call("s", "record", json!({"action": "stop"})).await,
            ),
            Step::Remark => {
                fake.remark(&format!("the screen of {} changed", secrets.join(" ")));
                ("a remark", call("s", "snapshot", json!({})).await)
            }
            Step::Fault { hangs } => {
                let what = format!(
                    "java.lang.IllegalStateException: {} refused",
                    secrets.join(" ")
                );
                let kind = if *hangs {
                    Kind::NotResponding
                } else {
                    Kind::Crashed
                };
                let point = json!({"kind": "tap", "target": {"point": {"x": 180, "y": 600}}});
                // Time is paused: a fault heard at the instant the last one was said would be taken for said.
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                fake.fault("com.example", kind, &what);
                let (tapped, mut said) = call("s", "act", json!({"action": point})).await;
                seen.faults += usize::from(said.contains("\"crashed\""));
                let (late, words) = (fake.clone(), what.clone());
                let pushed = tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    late.fault("com.example", Kind::NotResponding, &words);
                });
                let waited = call(
                    "s",
                    "wait",
                    json!({"condition": {"appears": {"text": "Nowhere"}}, "timeout_ms": 500}),
                )
                .await
                .1;
                pushed.await.unwrap();
                seen.faults += usize::from(waited.contains("stopped answering"));
                said.push(' ');
                said.push_str(&waited);
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                fake.fault("com.example", kind, &what);
                for (method, params) in [
                    ("batch", json!({"steps": [point, point]})),
                    ("logs", json!({"app": "com.example"})),
                ] {
                    said.push(' ');
                    said.push_str(&call("s", method, params).await.1);
                }
                let nowhere = json!({"kind": "tap", "target": {"text": "Nowhere at all"}});
                for (method, params) in [
                    ("act", json!({"action": nowhere})),
                    ("batch", json!({"steps": [nowhere]})),
                ] {
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    fake.fault("com.example", kind, &what);
                    let failed = call("s", method, params).await.1;
                    seen.owed += usize::from(failed.contains("fault"));
                    said.push(' ');
                    said.push_str(&failed);
                }
                ("a fault", (tapped, said))
            }
            Step::Requests { all } => {
                *sent.lock().unwrap() = secrets
                    .iter()
                    .map(|s| {
                        let s = escaped(s);
                        format!("https://form.example/api/{s}/x?token={s}")
                    })
                    .collect();
                let expect: &[&str] = if *all { &["net"] } else { &[] };
                let (tapped, mut said) = call(
                    "s",
                    "act",
                    json!({"action": {"kind": "tap", "target": {"point": {"x": 180, "y": 600}}}, "expect": expect}),
                )
                .await;
                for (method, params) in [
                    ("logs", json!({"net": true})),
                    ("logs", json!({"net": true, "paths": true})),
                    (
                        "wait",
                        json!({"condition": {"request": "api"}, "timeout_ms": 100}),
                    ),
                ] {
                    said.push(' ');
                    said.push_str(&call("s", method, params).await.1);
                }
                ("requests", (tapped, said))
            }
            Step::Page => {
                fake.show_page(WebPage {
                    title: "What you entered".into(),
                    url: "https://form.example/done".into(),
                    text: secrets.join("\n"),
                });
                ("page", call("s", "page", json!({})).await)
            }
            Step::Files => {
                for (n, secret) in secrets.iter().enumerate() {
                    fake.with_file_aged(&format!("/sdcard/Download/{secret} {n}.txt"), b"x", 1);
                }
                ("files", call("s", "files", json!({"folder": home})).await)
            }
            Step::Handoff { echoes } => {
                let ask = if *echoes {
                    format!("enter {}", secrets.join(" "))
                } else {
                    "sign in".to_string()
                };
                let (ok, said) = call(
                    "s",
                    "wait",
                    json!({"condition": {"human": {"what": ask, "until": {"appears": {"text": "zzz-never"}}}}, "timeout_ms": 200}),
                )
                .await;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                let notices = told.lock().unwrap().join("\n");
                ("wait human", (ok, format!("{said}\n{notices}")))
            }
            Step::Notifications { waited } => {
                fake.answer_notifications(vec![phonedriver_core::notice::Notices {
                    now_ms: 10_000_000,
                    notices: vec![phonedriver_core::notice::Notice {
                        key: "0|com.example|1|echo|1".into(),
                        package: "com.example".into(),
                        title: Some("You entered".into()),
                        text: Some(secrets.join(" ")),
                        posted_ms: 10_000_000,
                        ongoing: false,
                    }],
                    ..Default::default()
                }]);
                if *waited {
                    (
                        "wait notification",
                        call(
                            "s",
                            "wait",
                            json!({"condition": {"notification": {"pattern": "entered"}}}),
                        )
                        .await,
                    )
                } else {
                    ("notifications", call("s", "notifications", json!({})).await)
                }
            }
            Step::Shell { flagged, echoes } => {
                let command = format!("login --token Sh{i}xK9pQ2vL7");
                let earlier = if *echoes {
                    secrets.join("\n")
                } else {
                    String::new()
                };
                fake.answer_shell(ShellReply {
                    exit: 0,
                    stdout: format!("+ {command}\nok\n{earlier}"),
                    stderr: earlier.clone(),
                    timed_out: false,
                });
                if *flagged {
                    secrets.push(command.clone());
                }
                seen.shells += 1;
                (
                    "shell",
                    call(
                        "s",
                        "shell",
                        json!({"command": command, "secret": flagged, "streams": true}),
                    )
                    .await,
                )
            }
            Step::Type {
                flagged,
                into,
                submit,
                append,
                in_batch,
                short,
            } => {
                let text = match short {
                    0 => format!("Ty{i}mW4zR8nB3c"),
                    n => (0..*n).map(|k| SHORT[(i + k) % SHORT.len()]).collect(),
                };
                let target = match into {
                    Aim::Note => Some(json!({"ref": "e1"})),
                    Aim::Password => Some(json!({"ref": "e2"})),
                    Aim::NoteByName => Some(json!({"text": "Note"})),
                    Aim::PasswordByName => Some(json!({"text": "Password"})),
                    Aim::Focused => None,
                };
                if *flagged {
                    secrets.push(text.clone());
                }
                if std::mem::take(&mut fails) {
                    fake.fail_text(vec![Error::Transport {
                        detail: format!(
                            "the agent could not run text: IllegalStateException: {text}"
                        ),
                    }]);
                }
                let mut action = json!({"kind": "type", "text": text, "secret": flagged, "submit": submit, "append": append});
                if let Some(target) = target {
                    action["into"] = target;
                }
                let said = if *in_batch {
                    call("s", "batch", json!({"steps": [action]})).await
                } else {
                    call("s", "act", json!({"action": action})).await
                };
                if said.0 {
                    seen.typed_ok += 1;
                } else {
                    seen.typed_refused += 1;
                }
                ("type", said)
            }
            Step::Takeover => {
                let typed = format!("Pt{i}mW4zR8nB3c");
                by_hand.push(typed.clone());
                let mut said = String::new();
                for (method, params) in [
                    ("takeover", json!({"device": "fake:1", "on": true})),
                    (
                        "person",
                        json!({"device": "fake:1", "input": {"kind": "touch", "path": [[0.5, 0.2875, 0.0]]}}),
                    ),
                    (
                        "person",
                        json!({"device": "fake:1", "input": {"kind": "text", "text": typed}}),
                    ),
                    ("takeover", json!({"device": "fake:1", "on": false})),
                ] {
                    said.push_str(&call("page", method, params).await.1);
                }
                ("a person types a password on the page", (true, said))
            }
            Step::Teach => {
                let typed = format!("Tt{i}mW4zR8nB3c");
                by_hand.push(typed.clone());
                let mut said = call("s", "release", json!({})).await.1;
                let teacher = tokio::spawn({
                    let (d, front) = (d.clone(), front.clone());
                    let asked = json!({});
                    async move { through(&d, front.as_deref(), "teacher", "teach", asked).await }
                });
                let touch = async |t: Touch| {
                    for _ in 0..100 {
                        if fake.touch(t) {
                            return;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                };
                let tap = async |y: f32| {
                    let at = Point { x: 180.0, y };
                    touch(Touch::Down { at }).await;
                    touch(Touch::Up {
                        from: at,
                        to: at,
                        ms: 80,
                        fingers: 1,
                    })
                    .await;
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                };
                tap(230.0).await;
                {
                    let mut s = screen.lock().unwrap();
                    s.focus = Some(Field::Password);
                    s.password = typed.clone();
                    fake.set_tree(s.tree());
                }
                fake.emit(DeviceEvent::WindowChanged { package: None });
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                tap(330.0).await;
                said.push_str(&call("someone", "teach", json!({"stop": true})).await.1);
                let (got, lines) = teacher.await.unwrap();
                match got {
                    Ok(v) => said.push_str(&v.to_string()),
                    Err(e) => said.push_str(&e),
                }
                for line in lines {
                    said.push_str(&format!(" [progress: {line}]"));
                }
                said.push_str(&call("teacher", "release", json!({})).await.1);
                ("a person teaches a flow", (true, said))
            }
            Step::Set {
                note_flagged,
                password_flagged,
                in_batch,
                password_first,
            } => {
                let note = format!("Sn{i}mW4zR8nB3c");
                let password = format!("Sp{i}mW4zR8nB3c");
                if *note_flagged {
                    secrets.push(note.clone());
                }
                if *password_flagged {
                    secrets.push(password.clone());
                }
                let mut fields = vec![
                    json!({"field": {"text": "Note"}, "value": note, "secret": note_flagged}),
                    json!({"field": {"text": "Password"}, "value": password, "secret": password_flagged}),
                ];
                if *password_first {
                    fields.reverse();
                }
                let action = json!({"kind": "set", "fields": fields});
                let said = if *in_batch {
                    call("s", "batch", json!({"steps": [action]})).await
                } else {
                    call("s", "act", json!({"action": action})).await
                };
                ("set", said)
            }
            Step::Persona { in_batch, noted } => {
                let who = if *noted { "edge-unicode" } else { "leap-day" };
                let persona = phonedriver_core::personas::get(who).unwrap();
                secrets.push(persona.password.to_string());
                let mut fields = Vec::new();
                if *noted {
                    let note = format!("Pn{i}mW4zR8nB3c");
                    secrets.push(note.clone());
                    fields.push(json!({"field": {"text": "Note"}, "value": note, "secret": true}));
                }
                let action = json!({"kind": "set", "persona": who, "fields": fields});
                let said = if *in_batch {
                    call("s", "batch", json!({"steps": [action]})).await
                } else {
                    call("s", "act", json!({"action": action})).await
                };
                ("set --persona", said)
            }
        };
        let on_disk: Vec<(PathBuf, String)> = files(home)
            .into_iter()
            .map(|f| {
                let text =
                    String::from_utf8_lossy(&std::fs::read(&f).unwrap_or_default()).into_owned();
                (f, text)
            })
            .collect();
        for secret in secrets.iter().chain(&by_hand).chain(&heads) {
            if shows(&said, secret) {
                seen.leaks.push(format!(
                    "step {i} ({what}): the reply holds the secret {secret}: {}",
                    said.chars().take(400).collect::<String>()
                ));
            }
            for (file, text) in &on_disk {
                if shows(text, secret) {
                    seen.leaks.push(format!(
                        "step {i} ({what}): {} holds the secret {secret}",
                        file.strip_prefix(home).unwrap_or(file).display()
                    ));
                }
            }
        }
    }
    let (_, saved) = call("s", "journal", json!({})).await;
    for secret in secrets.iter().chain(&by_hand).chain(&heads) {
        if shows(&saved, secret) {
            seen.leaks.push(format!(
                "the steps `save` would write hold the secret {secret}: {saved}"
            ));
        }
    }
    if let Ok(kept) = through(&d, front.as_deref(), "person", "why", json!({}))
        .await
        .0
    {
        let steps: String = phonedriver::why::replay_steps(&kept)
            .0
            .iter()
            .map(|s| format!("{s}\n"))
            .collect();
        let mut read = Vec::new();
        for (method, params) in [
            ("snapshot", json!({"source": true})),
            ("logs", json!({"net": true, "failed": true, "head": 20})),
        ] {
            let reply = through(&d, front.as_deref(), "person", method, params)
                .await
                .0;
            read.push(reply.ok().map(|r| r.to_string()).unwrap_or_default());
        }
        let mut page = kept.clone();
        phonedriver::bug::add_now(
            &mut page,
            &phonedriver::bug::Extras {
                screen: Some(read.remove(0)),
                requests: Some(read.remove(0)),
                steps: Some(steps.clone()),
            },
            None,
        );
        let file = phonedriver::why::page(&page);
        let kept = kept.to_string();
        for secret in secrets.iter().chain(&by_hand).chain(&heads) {
            if shows(&kept, secret) || shows(&file, secret) {
                seen.leaks
                    .push(format!("the page `bug` writes holds the secret {secret}"));
            }
            if shows(&steps, secret) {
                seen.leaks.push(format!(
                    "the steps file `why` writes holds the secret {secret}: {steps}"
                ));
            }
        }
    }
    let debug = format!("{:?}", fake.calls());
    for secret in secrets.iter().chain(&by_hand) {
        if shows(&debug, secret) {
            seen.leaks
                .push(format!("the device's call log prints the secret {secret}"));
        }
    }
    for took in &screen.lock().unwrap().password_took {
        if !took.is_empty()
            && !secrets
                .iter()
                .chain(&by_hand)
                .any(|s| took.ends_with(s.as_str()))
        {
            seen.leaks.push(format!(
                "the password field was given text that was not marked secret: {took}"
            ));
        }
    }
    seen.secrets = secrets.len();
    seen.wipes = screen.lock().unwrap().wipes;
    seen.placed = screen.lock().unwrap().placed;
    seen.by_hand = screen
        .lock()
        .unwrap()
        .password_took
        .iter()
        .filter(|t| by_hand.contains(t))
        .count();
    seen
}

fn run<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap()
        .block_on(f)
}

static COVERAGE: Mutex<(usize, usize, usize, usize, usize, usize)> = Mutex::new((0, 0, 0, 0, 0, 0));

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn a_secret_reaches_no_reply_error_or_file_and_plain_text_no_password_field(
        steps in steps(), full in any::<bool>(), ears in prop_oneof![7 => Just(Ears::All), 2 => Just(Ears::Deaf), 2 => Just(Ears::NoPaste)], fails in prop::bool::weighted(0.15), keys in prop::bool::weighted(0.3), sim in prop::bool::weighted(0.3),
    ) {
        let home = tempfile::tempdir().unwrap();
        let seen = run(session(&steps, full, ears, fails, keys, sim, home.path()));
        {
            let mut c = COVERAGE.lock().unwrap();
            c.0 += seen.typed_ok;
            c.1 += seen.typed_refused;
            c.2 += seen.shells;
            c.3 += seen.secrets;
            c.4 += seen.wipes.0;
            c.5 += seen.wipes.1;
            eprintln!("coverage: {} types that worked, {} that were refused or failed, {} shell commands, {} secrets, {} fields emptied with backspaces ({} of them the password field)", c.0, c.1, c.2, c.3, c.4, c.5);
        }
        prop_assert!(seen.leaks.is_empty(), "\n{}\nsteps: {steps:?}, full trace {full}, fields {ears:?}, failing device {fails}, keys only {keys}, simulator {sim}", seen.leaks.join("\n"));
    }
}

/// Letters no reply of the daemon's own holds, for secrets of one to three characters.
const SHORT: [char; 6] = ['Ʒ', 'Ꝗ', 'Ǯ', 'Ꞁ', 'Ɋ', 'Ȣ'];

/// Whether `text` shows `secret`: anywhere for a secret of four characters or more, and for a shorter one where it
/// is a whole text, a string of JSON or a quoted string of a snapshot (decision D1230).
fn shows(text: &str, secret: &str) -> bool {
    if secret.chars().count() >= 4 {
        return text.contains(secret);
    }
    ["\"{s}\"", "\\\"{s}\\\"", "&quot;{s}&quot;", ">{s}<"]
        .iter()
        .any(|form| text.contains(&form.replace("{s}", secret)))
        || text == secret
}

fn typed(flagged: bool, into: Aim, in_batch: bool) -> Step {
    Step::Type {
        flagged,
        into,
        submit: false,
        append: false,
        in_batch,
        short: 0,
    }
}

#[test]
fn the_sessions_that_leaked_before_the_fixes_stay_closed() {
    let found: [(&str, Vec<Step>, bool); 16] = [
        (
            "D860, one and two characters of a secret before iOS's cut",
            vec![
                Step::Cut {
                    shows: 1,
                    halved: false,
                },
                Step::Cut {
                    shows: 2,
                    halved: true,
                },
                Step::Journal,
            ],
            false,
        ),
        (
            "D802, a secret lying across unit 512 of a value iOS cut",
            vec![
                Step::Cut {
                    shows: 8,
                    halved: false,
                },
                Step::Cut {
                    shows: 6,
                    halved: true,
                },
                Step::Journal,
            ],
            false,
        ),
        (
            "D229, a person teaching left the focus in the password field, and the agent types on",
            vec![
                Step::Set {
                    note_flagged: false,
                    password_flagged: true,
                    in_batch: false,
                    password_first: true,
                },
                Step::Teach,
                typed(false, Aim::Focused, false),
            ],
            false,
        ),
        (
            "D165, a person asked in words that repeat a secret, as the progress line says it",
            vec![
                typed(true, Aim::Note, false),
                Step::Handoff { echoes: true },
            ],
            false,
        ),
        (
            "D172, a person types a password on the live page, and the agent looks after",
            vec![Step::Takeover, Step::Snapshot, Step::Tap(Field::Note)],
            false,
        ),
        (
            "D229, a person teaches a flow that taps a text holding a secret and types a password",
            vec![
                typed(true, Aim::Note, false),
                Step::Teach,
                Step::Snapshot,
                Step::Journal,
            ],
            false,
        ),
        (
            "a check of a field that shows the secret, right and wrong",
            vec![
                typed(true, Aim::Note, false),
                Step::Check {
                    field: Field::Note,
                    wrong: false,
                },
                Step::Check {
                    field: Field::Note,
                    wrong: true,
                },
            ],
            false,
        ),
        (
            "D585, the layout check quotes two elements that show the secret",
            vec![typed(true, Aim::Note, false), Step::Layout],
            false,
        ),
        (
            "F1, a later look at a plain field",
            vec![typed(true, Aim::Note, false), Step::Snapshot, Step::Find],
            false,
        ),
        (
            "F1, the device prints it back",
            vec![
                typed(true, Aim::Note, false),
                Step::Shell {
                    flagged: false,
                    echoes: true,
                },
            ],
            false,
        ),
        ("F2, a batch", vec![typed(true, Aim::Note, true)], false),
        (
            "F5, a tap on a label that shows the secret, while recording",
            vec![
                Step::RecordStart,
                typed(true, Aim::Note, false),
                Step::TapWhatTheNoteSays,
                Step::RecordStop,
            ],
            false,
        ),
        (
            "D147, a set whose password is secret and whose note shows it back",
            vec![
                Step::Set {
                    note_flagged: true,
                    password_flagged: true,
                    in_batch: true,
                    password_first: false,
                },
                Step::Snapshot,
                Step::Journal,
            ],
            false,
        ),
        (
            "D147, a set of a password that is not marked secret",
            vec![
                Step::Set {
                    note_flagged: false,
                    password_flagged: false,
                    in_batch: false,
                    password_first: true,
                },
                Step::Snapshot,
            ],
            false,
        ),
        (
            "D1122, a set with a persona, whose password the caller never typed",
            vec![
                Step::Persona {
                    in_batch: false,
                    noted: false,
                },
                Step::Persona {
                    in_batch: true,
                    noted: true,
                },
                Step::Snapshot,
                Step::Journal,
            ],
            false,
        ),
        (
            "F3, the focus moved under a step that failed",
            vec![
                Step::Tap(Field::Note),
                typed(true, Aim::PasswordByName, false),
                typed(false, Aim::Focused, false),
            ],
            true,
        ),
    ];
    for (name, steps, fails) in found {
        for sim in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let seen = run(session(
                &steps,
                true,
                Ears::All,
                fails,
                false,
                sim,
                home.path(),
            ));
            assert!(
                seen.leaks.is_empty(),
                "{name}, simulator {sim}:\n{}",
                seen.leaks.join("\n")
            );
        }
    }
}

#[test]
fn every_kind_of_step_works_on_the_fake_phone() {
    let home = tempfile::tempdir().unwrap();
    let steps = vec![
        Step::Tap(Field::Note),
        Step::Type {
            flagged: true,
            into: Aim::Note,
            submit: false,
            append: false,
            in_batch: false,
            short: 0,
        },
        Step::Type {
            flagged: true,
            into: Aim::Password,
            submit: false,
            append: false,
            in_batch: false,
            short: 0,
        },
        Step::Type {
            flagged: true,
            into: Aim::Focused,
            submit: false,
            append: true,
            in_batch: false,
            short: 0,
        },
        Step::Shell {
            flagged: true,
            echoes: true,
        },
        Step::RecordStart,
        Step::Snapshot,
        Step::Layout,
        Step::Find,
        Step::Check {
            field: Field::Note,
            wrong: false,
        },
        Step::Check {
            field: Field::Note,
            wrong: true,
        },
        Step::RecordStop,
        Step::Page,
        Step::Notifications { waited: false },
        Step::Notifications { waited: true },
        Step::Landmark,
        Step::Setting { restore: false },
        Step::Setting { restore: true },
        Step::Files,
        Step::Handoff { echoes: true },
        Step::Handoff { echoes: false },
        Step::Takeover,
        Step::Requests { all: true },
        Step::Requests { all: false },
        Step::Teach,
        Step::Remark,
        Step::Fault { hangs: false },
        Step::Fault { hangs: true },
        Step::Cut {
            shows: 8,
            halved: false,
        },
        Step::Cut {
            shows: 12,
            halved: true,
        },
        Step::Persona {
            in_batch: true,
            noted: false,
        },
        Step::Snapshot,
        Step::Journal,
    ];
    let simulator = tempfile::tempdir().unwrap();
    let set = run(session(
        &steps,
        true,
        Ears::All,
        false,
        false,
        true,
        simulator.path(),
    ));
    assert!(set.leaks.is_empty(), "{}", set.leaks.join("\n"));
    assert_eq!(
        set.faults, 4,
        "each pushed fault reaches a tap's reply and a wait's error"
    );
    assert_eq!(
        set.owed, 4,
        "each pushed fault reaches a failed tap and a failed batch step"
    );
    assert_eq!(
        (set.typed_ok, set.typed_refused, set.placed),
        (2, 1, 3),
        "on a Simulator two typed secrets and a persona's password are set, and one cannot be added to a password field's dots"
    );
    let seen = run(session(
        &steps,
        true,
        Ears::All,
        false,
        false,
        false,
        home.path(),
    ));
    assert_eq!(
        (
            seen.typed_ok,
            seen.typed_refused,
            seen.shells,
            seen.checks,
            seen.settings,
            seen.secrets,
            seen.by_hand
        ),
        (3, 0, 1, 1, 2, 7, 1)
    );
    assert_eq!(
        seen.cuts, 2,
        "each secret lying across a cut is read back masked up to the mark"
    );
    assert_eq!(
        seen.laid, 1,
        "the layout check read two elements over each other"
    );
}

#[test]
#[ignore = "prints every kind of leak in 3000 sessions; the property stops at the first"]
fn survey() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let mut kinds: std::collections::BTreeMap<String, (usize, String)> = Default::default();
    for n in 0..3000 {
        let steps = steps().new_tree(&mut runner).unwrap().current();
        let home = tempfile::tempdir().unwrap();
        let seen = run(session(
            &steps,
            n % 2 == 0,
            [Ears::All, Ears::Deaf, Ears::NoPaste][(n / 3) % 3],
            n % 5 == 0,
            n % 3 == 0,
            n % 7 == 0,
            home.path(),
        ));
        for leak in seen.leaks {
            let kind: String = leak
                .split(" holds the secret ")
                .next()
                .unwrap_or(&leak)
                .split_once(": ")
                .map_or(leak.as_str(), |(_, rest)| rest)
                .to_string();
            let kind = match kind.find("traces/") {
                Some(at) => format!("{}a trace file", &kind[..at]),
                None => kind,
            };
            let step = leak
                .split(')')
                .next()
                .unwrap_or("")
                .split('(')
                .nth(1)
                .unwrap_or("")
                .to_string();
            let entry = kinds
                .entry(format!("{step}: {kind}"))
                .or_insert((0, format!("{steps:?}")));
            entry.0 += 1;
        }
    }
    for (kind, (count, first)) in &kinds {
        let first: String = first.chars().take(330).collect();
        println!("{count:5} x {kind}\n        first: {first}");
    }
    println!("{} kinds of leak", kinds.len());
}

/// The value `phonedriver expose` reads for the secret steps of a run, from the environment of the server.
const EXPOSED_VAR: &str = "PHONEDRIVER_SECRET_1";
const EXPOSED_SECRET: &str = "Ex0pW4zR8nB3c";

#[derive(Debug, Clone)]
enum RunStep {
    Tap(Field),
    Secret(Option<Field>),
    Plain(Field),
}

fn run_steps() -> impl Strategy<Value = Vec<RunStep>> {
    let field = prop_oneof![Just(Field::Note), Just(Field::Password)];
    let step = prop_oneof![
        field.clone().prop_map(RunStep::Tap),
        prop::option::of(field.clone()).prop_map(RunStep::Secret),
        field.prop_map(RunStep::Plain),
    ];
    prop::collection::vec(step, 1..6)
}

fn label(f: Field) -> &'static str {
    match f {
        Field::Note => "Note",
        Field::Password => "Password",
    }
}

fn run_line(i: usize, step: &RunStep) -> Value {
    let action = match step {
        RunStep::Tap(f) => json!({"kind": "tap", "target": {"text": label(*f)}}),
        RunStep::Secret(into) => {
            let mut a = json!({"kind": "type", "secret": true, "secret_env": EXPOSED_VAR});
            if let Some(f) = into {
                a["into"] = json!({"text": label(*f)});
            }
            a
        }
        RunStep::Plain(f) => {
            json!({"kind": "type", "text": format!("Pl{i}qX7"), "into": {"text": label(*f)}})
        }
    };
    json!({"method": "act", "params": {"action": action}})
}

/// A saved run with secret steps, called as a tool of `phonedriver expose` started as a person starts it (decision
/// D307): the server reads the secret from its environment, and the secret reaches no reply, error or file, and
/// plain text no password field. Returns the leaks and whether the secret was typed.
async fn exposed_session(
    steps: &[RunStep],
    from: usize,
    screen_too: bool,
    dir: &Path,
) -> (Vec<String>, bool) {
    let screen = Arc::new(Mutex::new(Screen::default()));
    let fake = Arc::new(
        FakeDevice::new(vec![screen.lock().unwrap().tree()]).lacking(Capabilities::FRAMES),
    );
    fake.install(&[("com.example", "Example")]);
    let s = screen.clone();
    fake.on_gesture(move |g| {
        let mut s = s.lock().unwrap();
        let y = g.fingers.first()?.first()?.at.y;
        s.focus = match y {
            y if (100.0..160.0).contains(&y) => Some(Field::Note),
            y if (200.0..260.0).contains(&y) => Some(Field::Password),
            _ => None,
        };
        Some(vec![s.tree()])
    });
    let s = screen.clone();
    fake.on_text(move |t| {
        let mut s = s.lock().unwrap();
        s.take(t);
        Some(vec![s.tree()])
    });
    let home = dir.join("home");
    let daemon = Daemon::new(Arc::new(One(fake.clone())), Config { home: home.clone() });
    let socket = if cfg!(windows) {
        PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{}-exposed",
            std::process::id(),
            dir.file_name().unwrap().to_string_lossy()
        ))
    } else {
        dir.join("d.sock")
    };
    let listener = phonedriver::daemon::socket::listen(&socket).await.unwrap();
    tokio::spawn(daemon.serve_on(listener));
    let (socket, home) = if crate::guard_rig::through_the_farm_requested() {
        let agent = tempfile::tempdir_in(dir).unwrap().keep();
        let front = crate::guard_rig::farm_front(socket, home.clone(), &agent).await;
        (front, agent)
    } else {
        (socket, home)
    };
    let folder = dir.join("project");
    std::fs::create_dir_all(folder.join("paths/com.example")).unwrap();
    let file: String = steps
        .iter()
        .enumerate()
        .map(|(i, s)| format!("{}\n", run_line(i, s)))
        .collect();
    std::fs::write(folder.join("paths/com.example/login.steps"), file).unwrap();
    let mut served =
        crate::expose::Served::start(&folder, &home, &socket, &[(EXPOSED_VAR, EXPOSED_SECRET)])
            .await;
    let mut said = String::new();
    for (tool, args) in [
        ("login", json!({"from": from, "screen": screen_too})),
        ("snapshot", json!({})),
        ("login", json!({})),
    ] {
        let (_, t) = served.call(tool, args).await;
        said.push_str(&t);
        said.push('\n');
    }
    served.stop().await;
    let mut leaks = Vec::new();
    if said.contains(EXPOSED_SECRET) {
        leaks.push(format!("a reply holds the secret: {said}"));
    }
    for f in files(dir) {
        if std::fs::read(&f).is_ok_and(|b| String::from_utf8_lossy(&b).contains(EXPOSED_SECRET)) {
            leaks.push(format!("{} holds the secret", f.display()));
        }
    }
    if format!("{:?}", fake.calls()).contains(EXPOSED_SECRET) {
        leaks.push("the device's call log prints the secret".into());
    }
    let took = screen.lock().unwrap().password_took.clone();
    for t in &took {
        if !t.is_empty() && !t.ends_with(EXPOSED_SECRET) {
            leaks.push(format!(
                "the password field was given text that was not marked secret: {t}"
            ));
        }
    }
    (leaks, took.iter().any(|t| t.ends_with(EXPOSED_SECRET)))
}

static TYPED: Mutex<(usize, usize)> = Mutex::new((0, 0));

proptest! {
    #![proptest_config(ProptestConfig { cases: 32, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn an_exposed_runs_secret_reaches_no_reply_error_or_file_and_plain_text_no_password_field(
        steps in run_steps(), from in 1usize..6, screen_too in any::<bool>(),
    ) {
        let from = from.min(steps.len());
        let dir = tempfile::tempdir().unwrap();
        let (leaks, typed) = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(exposed_session(&steps, from, screen_too, dir.path()));
        {
            let mut c = TYPED.lock().unwrap();
            c.0 += 1;
            c.1 += usize::from(typed);
            eprintln!("coverage: {} exposed runs, {} typed the secret into the password field", c.0, c.1);
        }
        prop_assert!(leaks.is_empty(), "\n{}\nsteps: {steps:?}, from {from}, screen {screen_too}", leaks.join("\n"));
    }
}

#[derive(Debug, Clone)]
enum RoamStep {
    Unplug,
    PlugIn,
    Snapshot,
    TypeSecret { in_batch: bool },
    SetSecret { persona: bool, in_batch: bool },
    ShellSecret,
}

fn roam_steps() -> impl Strategy<Value = Vec<RoamStep>> {
    let step = prop_oneof![
        2 => Just(RoamStep::Unplug),
        2 => Just(RoamStep::PlugIn),
        3 => Just(RoamStep::Snapshot),
        2 => any::<bool>().prop_map(|in_batch| RoamStep::TypeSecret { in_batch }),
        2 => (any::<bool>(), any::<bool>())
            .prop_map(|(persona, in_batch)| RoamStep::SetSecret { persona, in_batch }),
        2 => Just(RoamStep::ShellSecret),
    ];
    prop::collection::vec(step, 2..14)
}

struct RoamPair {
    cable: Mutex<bool>,
    way: Mutex<Option<bool>>, // Some(true) = usb (encrypted), Some(false) = wifi (plain)
    usb: Arc<FakeDevice>,
    wifi: Arc<FakeDevice>,
}

#[async_trait]
impl DeviceSource for RoamPair {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: "ios:roam-prop".into(),
            model: "iPhone".into(),
            os: Some("iOS 27.0".into()),
            tier: "runner".into(),
            capabilities: self.usb.info().capabilities,
        }])
    }

    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        let on_usb = *self.cable.lock().unwrap();
        *self.way.lock().unwrap() = Some(on_usb);
        Ok(if on_usb {
            self.usb.clone()
        } else {
            self.wifi.clone()
        })
    }

    fn over(&self, _id: &str) -> Option<String> {
        self.way
            .lock()
            .unwrap()
            .map(|u| if u { "usb" } else { "wifi" }.into())
    }

    async fn can_move(&self, _id: &str) -> bool {
        true
    }

    async fn is_gone(&self, _id: &str) -> bool {
        *self.way.lock().unwrap() == Some(true) && !*self.cable.lock().unwrap()
    }

    fn encrypted(&self, _id: &str) -> bool {
        *self.way.lock().unwrap() != Some(false)
    }

    async fn better(&self, _id: &str) -> bool {
        *self.way.lock().unwrap() == Some(false) && *self.cable.lock().unwrap()
    }
}

async fn roam_secret_session(steps: &[RoamStep], home: &Path) -> Vec<String> {
    let field_tree = || {
        RawTree::from_android_json(
            r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.EditText","text":"","desc":"Password","b":[0,100,360,160],"f":"vVeEFP","a":["tap","set_text"]}]}"#,
            Scale { density: 1.0 },
        )
        .unwrap()
    };
    let usb = Arc::new(FakeDevice::new(vec![field_tree()]));
    let wifi = Arc::new(FakeDevice::new(vec![field_tree()]));
    let pair = Arc::new(RoamPair {
        cable: Mutex::new(true),
        way: Mutex::new(None),
        usb: usb.clone(),
        wifi: wifi.clone(),
    });
    let daemon = Daemon::new(
        pair.clone(),
        Config {
            home: home.to_path_buf(),
        },
    );
    let _ = daemon.call("s", "snapshot", json!({})).await;
    let mut secrets = Vec::new();
    let mut leaks = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        let secret = format!("Rm{i}kP9wZ4qN");
        match step {
            RoamStep::Unplug => {
                *pair.cable.lock().unwrap() = false;
                let gone = || Error::DeviceGone {
                    id: "ios:roam-prop".into(),
                };
                usb.fail_trees(vec![gone(); 8]);
                usb.fail_text(vec![gone(); 8]);
            }
            RoamStep::PlugIn => {
                *pair.cable.lock().unwrap() = true;
                usb.fail_trees(vec![]);
                usb.fail_text(vec![]);
            }
            RoamStep::Snapshot => {
                let _ = daemon.call("s", "snapshot", json!({})).await;
            }
            RoamStep::TypeSecret { in_batch } => {
                secrets.push(secret.clone());
                let action = json!({"kind": "type", "text": secret, "into": {"text": "Password"}, "secret": true});
                let res = if *in_batch {
                    daemon.call("s", "batch", json!({"steps": [action]})).await
                } else {
                    daemon.call("s", "act", json!({"action": action})).await
                };
                if let Err(e) = res
                    && e.message.contains(&secrets[secrets.len() - 1])
                {
                    leaks.push(format!("step {i}: error leaks secret"));
                }
            }
            RoamStep::SetSecret { persona, in_batch } => {
                let action = if *persona {
                    let p = phonedriver_core::personas::get("leap-day").unwrap();
                    secrets.push(p.password.to_string());
                    json!({"kind": "set", "persona": "leap-day", "fields": []})
                } else {
                    secrets.push(secret.clone());
                    json!({"kind": "set", "fields": [{"field": {"text": "Password"}, "value": secret, "secret": true}]})
                };
                let res = if *in_batch {
                    daemon.call("s", "batch", json!({"steps": [action]})).await
                } else {
                    daemon.call("s", "act", json!({"action": action})).await
                };
                if let Err(e) = res
                    && secrets.iter().any(|s| e.message.contains(s.as_str()))
                {
                    leaks.push(format!("step {i}: error leaks secret"));
                }
            }
            RoamStep::ShellSecret => {
                secrets.push(secret.clone());
                let res = daemon
                    .call(
                        "s",
                        "shell",
                        json!({"command": format!("echo {secret}"), "secret": true}),
                    )
                    .await;
                if let Err(e) = res
                    && e.message.contains(&secrets[secrets.len() - 1])
                {
                    leaks.push(format!("step {i}: shell error leaks secret"));
                }
            }
        }
    }
    for call in wifi.calls() {
        if matches!(
            call,
            phonedriver_core::testing::Call::Text(_) | phonedriver_core::testing::Call::Shell(_)
        ) {
            leaks.push(format!(
                "secret call reached unencrypted wifi device: {call:?}"
            ));
        }
    }
    leaks
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn d826_no_secret_ever_crosses_onto_plain_wifi_after_cable_move(steps in roam_steps()) {
        let dir = tempfile::tempdir().unwrap();
        let leaks = run(roam_secret_session(&steps, dir.path()));
        prop_assert!(leaks.is_empty(), "\n{}\nsteps: {steps:?}", leaks.join("\n"));
    }
}
