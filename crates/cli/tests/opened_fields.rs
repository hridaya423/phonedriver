use std::sync::{Arc, Mutex};

use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{Capabilities, TextInput};
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

use crate::fakes::OneDevice;

const CLOSED: &str = "127.0.0.1";

fn tree(field: &str, id: &str, bounds: &str, flags: &str, value: &str) -> RawTree {
    let units: Vec<u16> = value.encode_utf16().take(512).collect();
    RawTree::from_ios_json(&format!(
        r#"{{"windows":[{{"id":0,"type":"application","package":"com.example","bounds":[0,0,402,874]}}],"nodes":[
        {{"p":-1,"cls":"XCUIElementTypeApplication","text":"Example","b":[0,0,402,874],"f":"vVe"}},
        {{"p":0,"cls":"{field}","text":"Address","id":"{id}","sd":{},"b":{bounds},"f":"{flags}","a":["tap"]}},
        {{"p":0,"cls":"XCUIElementTypeButton","text":"Done","b":[20,300,380,360],"f":"vVe","a":["tap"]}}]}}"#,
        json!(String::from_utf16_lossy(&units))
    ))
    .unwrap()
}

fn closed() -> RawTree {
    tree(
        "XCUIElementTypeTextField",
        "bar",
        "[60,800,340,840]",
        "vVeE",
        CLOSED,
    )
}

fn open(value: &str) -> RawTree {
    tree(
        "XCUIElementTypeSearchField",
        "URL",
        "[20,480,330,520]",
        "vVeFE",
        value,
    )
}

struct Field {
    value: String,
    selected: bool,
}

struct Rig {
    d: Arc<Daemon>,
    fake: Arc<FakeDevice>,
    field: Arc<Mutex<Field>>,
    _home: tempfile::TempDir,
}

#[derive(Clone, Copy, PartialEq)]
enum On {
    /// A Simulator whose field takes a value set on it.
    Simulator,
    /// A Simulator's field that cannot be set: a web page's, or a view of several lines.
    Unsettable,
    Iphone,
}

/// Safari's address bar: closed it reads the host; a tap swaps in another field that holds the whole address with
/// all of it selected, so that typed text takes its place.
fn safari(url: &str, on: On) -> Rig {
    rig(url, on, false, true)
}

fn rig(url: &str, on: On, already_open: bool, selected: bool) -> Rig {
    let home = tempfile::tempdir().unwrap();
    let first = if already_open { open(url) } else { closed() };
    let fake = FakeDevice::new(vec![first]).lacking(Capabilities::TEXT_SET);
    let fake = match on {
        On::Iphone => fake.with_id("ios:00008110-ABC"),
        On::Simulator | On::Unsettable => fake.with_id("sim:AAAA").setting_fields(),
    };
    let fake = Arc::new(fake);
    let field = Arc::new(Mutex::new(Field {
        value: url.to_string(),
        selected,
    }));
    let is_open = Arc::new(Mutex::new(already_open));
    let (held, opened) = (field.clone(), is_open.clone());
    fake.on_gesture(move |_| {
        let mut opened = opened.lock().unwrap();
        (!std::mem::replace(&mut *opened, true)).then(|| vec![open(&held.lock().unwrap().value)])
    });
    let held = field.clone();
    fake.on_text(move |t| {
        let (TextInput::Paste(text) | TextInput::PasteSecret(text) | TextInput::Keystrokes(text)) =
            t
        else {
            panic!("unexpected input {t:?}")
        };
        let mut field = held.lock().unwrap();
        if std::mem::take(&mut field.selected) {
            field.value.clear();
        }
        field.value.push_str(text);
        Some(vec![open(&field.value)])
    });
    let held = field.clone();
    fake.on_field(move |_, t| {
        let (TextInput::SetValue(v) | TextInput::SetSecret(v)) = t else {
            panic!("a field is set to a value: {t:?}")
        };
        if on == On::Unsettable {
            return (Ok(false), None);
        }
        held.lock().unwrap().value = v.clone();
        (Ok(true), Some(vec![open(v)]))
    });
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    Rig {
        d,
        fake,
        field,
        _home: home,
    }
}

impl Rig {
    async fn act(&self, action: Value) -> Result<Value, String> {
        self.d.call("s", "snapshot", json!({})).await.unwrap();
        self.d
            .call("s", "act", json!({ "action": action }))
            .await
            .map_err(|e| e.message)
    }

    fn value(&self) -> String {
        self.field.lock().unwrap().value.clone()
    }

    fn typed(&self) -> usize {
        self.fake
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Text(_) | Call::Key(_)))
            .count()
    }
}

fn append(text: &str) -> Value {
    json!({"kind": "type", "text": text, "into": {"text": "Address"}, "append": true})
}

fn with(mut action: Value, key: &str) -> Value {
    action[key] = json!(true);
    action
}

fn address(chars: usize) -> String {
    let mut url = "http://127.0.0.1:8791/p?q=".to_string();
    url.extend(
        (0..)
            .map(|i| char::from(b'a' + (i % 23) as u8))
            .take(chars - url.len()),
    );
    url
}

#[tokio::test(start_paused = true)]
async fn an_append_through_a_bar_that_opens_with_its_text_selected_adds_to_the_end() {
    let url = address(100);
    for (action, added) in [
        (append("ZZ"), "ZZ"),
        (with(append("ZZ"), "submit"), "ZZ"),
        (with(append("Zq7RkW9v"), "secret"), "Zq7RkW9v"),
        (
            with(with(append("Zq7RkW9v"), "secret"), "submit"),
            "Zq7RkW9v",
        ),
    ] {
        let r = safari(&url, On::Simulator);
        let done = r.act(action).await.unwrap();
        assert_eq!(r.value(), format!("{url}{added}"));
        assert_ne!(done["verified"], false, "{done}");
    }
}

#[tokio::test(start_paused = true)]
async fn where_the_whole_value_cannot_be_written_a_field_its_tap_changed_gets_nothing() {
    let url = address(100);
    let mut paste = append("ZZ");
    paste["mode"] = json!("paste");
    for (on, action) in [
        (On::Iphone, append("ZZ")),
        (On::Iphone, with(append("ZZ"), "submit")),
        (On::Iphone, with(append("Zq7RkW9v"), "secret")),
        (On::Unsettable, append("ZZ")),
        (On::Simulator, paste),
    ] {
        let r = safari(&url, on);
        let said = r.act(action).await.unwrap_err();
        assert!(said.starts_with("nothing was typed"), "{said}");
        assert_eq!((r.typed(), r.value()), (0, url.clone()));
    }
}
