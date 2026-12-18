use std::sync::{Arc, Mutex};

use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{Capabilities, DeviceInput, TextInput};
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

use crate::fakes::OneDevice;

fn screen(held: &str) -> RawTree {
    let units: Vec<u16> = held.encode_utf16().take(512).collect();
    let value = String::from_utf16_lossy(&units);
    RawTree::from_ios_json(&format!(
        r#"{{"windows":[{{"id":0,"type":"application","package":"com.example","bounds":[0,0,402,874]}}],"nodes":[
        {{"p":-1,"cls":"XCUIElementTypeApplication","text":"Example","b":[0,0,402,874],"f":"vVe"}},
        {{"p":0,"cls":"XCUIElementTypeTextField","text":"Note","sd":{},"b":[20,100,380,160],"f":"vVeFE","a":["tap"]}},
        {{"p":0,"cls":"XCUIElementTypeButton","text":"Done","b":[20,300,380,360],"f":"vVe","a":["tap"]}}]}}"#,
        json!(value)
    ))
    .unwrap()
}

struct Rig {
    d: Arc<Daemon>,
    fake: Arc<FakeDevice>,
    _home: tempfile::TempDir,
}

/// An iOS Simulator as phonedriver drives it: text is typed or pasted, and a field can be set where it is.
fn rig(held: &str) -> Rig {
    on(
        FakeDevice::new(vec![screen(held)])
            .with_id("sim:AAAA")
            .setting_fields(),
        held,
    )
}

/// An iPhone or iPad through the runner: text is typed or pasted, and a long erase selects all.
fn phone(held: &str) -> Rig {
    on(iphone(held).erasing_by_selecting(), held)
}

/// An iPhone or iPad with nothing installed: every backspace is a key of its own.
fn no_install(held: &str) -> Rig {
    on(iphone(held), held)
}

fn iphone(held: &str) -> FakeDevice {
    FakeDevice::new(vec![screen(held)]).with_id("ios:00008110-ABC")
}

fn on(fake: FakeDevice, held: &str) -> Rig {
    let home = tempfile::tempdir().unwrap();
    let fake = Arc::new(fake.lacking(Capabilities::TEXT_SET));
    let field = Arc::new(Mutex::new(held.to_string()));
    let typed = field.clone();
    let selects = fake.long_erase_empties();
    fake.on_text(move |t| {
        let mut field = typed.lock().unwrap();
        match t {
            TextInput::Keystrokes(keys)
                if selects && keys.len() > 32 && keys.starts_with('\u{8}') =>
            {
                field.clear();
            }
            TextInput::Keystrokes(keys) => {
                for c in keys.chars() {
                    if c == '\u{8}' {
                        field.pop();
                    } else {
                        field.push(c);
                    }
                }
            }
            TextInput::Paste(v) | TextInput::PasteSecret(v) => field.push_str(v),
            other => panic!("unexpected input {other:?}"),
        }
        Some(vec![screen(&field)])
    });
    fake.on_field(move |_, t| {
        let (TextInput::SetValue(v) | TextInput::SetSecret(v)) = t else {
            panic!("a field is set to a value: {t:?}")
        };
        *field.lock().unwrap() = v.clone();
        (Ok(true), Some(vec![screen(v)]))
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
        _home: home,
    }
}

impl Rig {
    async fn call(&self, method: &str, params: Value) -> Value {
        self.d
            .call("s", method, params)
            .await
            .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
    }

    /// The refusal of `action`, which must have touched nothing.
    async fn refused(&self, action: Value) -> String {
        self.call("snapshot", json!({})).await;
        let inputs = || {
            self.fake
                .calls()
                .iter()
                .filter(|c| matches!(c, Call::Gesture(_) | Call::Text(_) | Call::FieldSet(..)))
                .count()
        };
        let before = inputs();
        let e = self
            .d
            .call("s", "act", json!({ "action": action }))
            .await
            .expect_err(&format!("{action} was not refused"));
        assert_eq!(inputs(), before, "{:?}", e.message);
        e.message
    }
}

fn into_note(text: &str) -> Value {
    json!({"kind": "type", "text": text, "into": {"text": "Note"}})
}

fn with(mut action: Value, key: &str, value: Value) -> Value {
    action[key] = value;
    action
}

#[tokio::test(start_paused = true)]
async fn a_cut_value_reads_with_the_mark_and_equals_what_ios_gave_of_it() {
    let r = rig(&"a".repeat(600));
    let shot = r.call("snapshot", json!({"elements": true})).await;
    assert!(
        shot.to_string()
            .contains(&format!("\"{}…\"", "a".repeat(512))),
        "{shot}"
    );
    r.call(
        "assert",
        json!({"that": "value", "target": {"text": "Note"}, "equals": "a".repeat(512)}),
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn nothing_is_added_to_a_field_ios_reads_only_the_start_of() {
    let long = "a".repeat(600);
    let append = with(into_note("tail"), "append", json!(true));
    let at_cursor = json!({"kind": "type", "text": "tail"});
    for action in [
        append.clone(),
        with(append.clone(), "secret", json!(true)),
        with(at_cursor, "secret", json!(true)),
    ] {
        let said = rig(&long).refused(action).await;
        assert!(said.contains("only the first 512 characters"), "{said}");
    }
    for r in [phone(&long), no_install(&long)] {
        let said = r.refused(append.clone()).await;
        assert!(said.contains("only the first 512 characters"), "{said}");
    }
}
