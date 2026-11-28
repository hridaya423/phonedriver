use crate::fakes;

use std::sync::{Arc, Mutex};

use fakes::OneDevice;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::TextInput;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

#[derive(Clone)]
struct Row {
    key: &'static str,
    class: &'static str,
    label: &'static str,
    value: String,
    flags: &'static str,
    checked: bool,
}

const FIELD: &str = "android.widget.EditText";
const SWITCH: &str = "android.widget.Switch";
const BOX: &str = "android.widget.CheckBox";

struct Form {
    rows: Vec<Row>,
    focus: Option<usize>,
    stubborn: Vec<&'static str>,
    refuses_text: bool,
}

fn row(key: &'static str, class: &'static str, label: &'static str) -> Row {
    let flags = match class {
        FIELD => "vVeE",
        _ => "vVec",
    };
    Row {
        key,
        class,
        label,
        value: String::new(),
        flags,
        checked: false,
    }
}

impl Form {
    fn new() -> Form {
        Form {
            rows: vec![
                row("name", FIELD, "Name"),
                row("email", FIELD, "Email"),
                row("dark", SWITCH, "Dark theme"),
                row("terms", BOX, "Accept terms"),
            ],
            focus: None,
            stubborn: Vec::new(),
            refuses_text: false,
        }
    }

    fn top(i: usize) -> f32 {
        100.0 + 100.0 * i as f32
    }

    fn tree(&self) -> RawTree {
        let mut nodes = vec![
            json!({"p": -1, "w": 1, "cls": "android.widget.FrameLayout", "b": [0, 0, 360, 800], "f": "vVe"}),
        ];
        for (i, r) in self.rows.iter().enumerate() {
            let top = Form::top(i);
            let mut flags = r.flags.to_string();
            if r.checked {
                flags.push('C');
            }
            if self.focus == Some(i) {
                flags.push('F');
            }
            let mut n = json!({"p": 0, "w": 1, "cls": r.class, "b": [0.0, top, 360.0, top + 60.0], "f": flags});
            if r.class == FIELD {
                n["desc"] = json!(r.label);
                n["text"] = json!(r.value);
                n["a"] = json!(["tap", "set_text"]);
            } else {
                n["text"] = json!(r.label);
                n["a"] = json!(["tap"]);
            }
            nodes.push(n);
        }
        let whole = json!({
            "windows": [{"id": 1, "type": "application", "package": "com.example", "bounds": [0, 0, 360, 800]}],
            "nodes": nodes,
        });
        RawTree::from_android_json(&whole.to_string(), Scale { density: 1.0 }).unwrap()
    }

    fn tap(&mut self, y: f32) -> Option<&'static str> {
        let i = (0..self.rows.len()).find(|&i| (Form::top(i)..Form::top(i) + 60.0).contains(&y))?;
        let key = self.rows[i].key;
        if self.rows[i].class == FIELD {
            self.focus = Some(i);
        } else if !self.stubborn.contains(&key) {
            self.rows[i].checked = !self.rows[i].checked;
        }
        Some(key)
    }

    fn text(&mut self, text: &str) {
        if self.refuses_text {
            return;
        }
        if let Some(i) = self.focus {
            self.rows[i].value = text.to_string();
        }
    }
}

struct Rig {
    daemon: Arc<Daemon>,
    form: Arc<Mutex<Form>>,
    taps: Arc<Mutex<Vec<&'static str>>>,
    fake: Arc<FakeDevice>,
    _home: tempfile::TempDir,
}

fn rig(form: Form) -> Rig {
    let form = Arc::new(Mutex::new(form));
    let taps = Arc::new(Mutex::new(Vec::new()));
    let fake = Arc::new(FakeDevice::new(vec![form.lock().unwrap().tree()]));
    let (f, log) = (form.clone(), taps.clone());
    fake.on_gesture(move |g| {
        let at = g.fingers.first()?.first()?.at;
        let mut form = f.lock().unwrap();
        if let Some(key) = form.tap(at.y) {
            log.lock().unwrap().push(key);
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

    async fn batched(&self, fields: &[(&str, &str)]) -> Value {
        self.daemon.call("s", "snapshot", json!({})).await.unwrap();
        self.daemon
            .call("s", "batch", json!({"steps": [pairs(fields)]}))
            .await
            .unwrap()
    }

    fn inputs(&self) -> usize {
        self.fake
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Gesture(_) | Call::Text(_)))
            .count()
    }

    fn value(&self, key: &str) -> (String, bool) {
        let form = self.form.lock().unwrap();
        let r = form.rows.iter().find(|r| r.key == key).unwrap();
        (r.value.clone(), r.checked)
    }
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
            {"field": "\"Name\"", "shows": "Ada Lovelace"},
            {"field": "\"Dark theme\"", "shows": "on"},
            {"field": "\"Accept terms\"", "shows": "on"},
        ]),
        "{r}"
    );
    assert_eq!(rig.value("name").0, "Ada Lovelace");
    assert!(rig.value("dark").1 && rig.value("terms").1);
    assert_eq!(*rig.taps.lock().unwrap(), ["name", "dark", "terms"]);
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
            {"field": "\"Name\"", "shows": "Ada Lovelace", "already": true},
            {"field": "\"Dark theme\"", "shows": "on", "already": true},
            {"field": "\"Accept terms\"", "shows": "on", "already": true},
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
    assert_eq!(*rig.taps.lock().unwrap(), ["dark", "dark"]);
}

#[tokio::test]
async fn a_set_stops_at_the_first_field_that_is_not_on_the_screen_and_names_the_closest_one() {
    let rig = rig(Form::new());
    let r = rig
        .batched(&[
            ("Name", "Ada"),
            ("Dark theme", "on"),
            ("Acept terms", "on"),
            ("Email", "ada@example.com"),
        ])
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
            "done": [
                {"field": "\"Name\"", "shows": "Ada"},
                {"field": "\"Dark theme\"", "shows": "on"},
            ],
            "field": "\"Acept terms\"",
            "not_tried": ["\"Email\""],
        }),
        "{r}"
    );
    assert_eq!(rig.value("name").0, "Ada");
    assert!(rig.value("dark").1);
    assert_eq!(
        rig.value("email").0,
        "",
        "the field after the failure was tried"
    );
    assert_eq!(*rig.taps.lock().unwrap(), ["name", "dark"]);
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
    assert_eq!(rig.value("name").0, "Ada", "the field before it stays set");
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
    assert_eq!(rig.value("name").0, "hunter2-hunter2");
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
