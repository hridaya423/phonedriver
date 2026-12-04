use std::sync::{Arc, Mutex};
use std::time::Duration;

use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{Capabilities, DeviceEvent, DeviceInput, TextInput, Touch};
use phonedriver_core::geometry::Point;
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
    sent: Arc<Mutex<Vec<String>>>,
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
    let sent = Arc::new(Mutex::new(Vec::new()));
    let field = Arc::new(Mutex::new(held.to_string()));
    let (seen, typed) = (sent.clone(), field.clone());
    let selects = fake.long_erase_empties();
    fake.on_text(move |t| {
        let mut field = typed.lock().unwrap();
        let text = match t {
            TextInput::Keystrokes(keys)
                if selects && keys.len() > 32 && keys.starts_with('\u{8}') =>
            {
                field.clear();
                keys
            }
            TextInput::Keystrokes(keys) => {
                for c in keys.chars() {
                    if c == '\u{8}' {
                        field.pop();
                    } else {
                        field.push(c);
                    }
                }
                keys
            }
            TextInput::Paste(v) | TextInput::PasteSecret(v) => {
                field.push_str(v);
                v
            }
            other => panic!("unexpected input {other:?}"),
        };
        seen.lock().unwrap().push(text.clone());
        Some(vec![screen(&field)])
    });
    let seen = sent.clone();
    fake.on_field(move |_, t| {
        let (TextInput::SetValue(v) | TextInput::SetSecret(v)) = t else {
            panic!("a field is set to a value: {t:?}")
        };
        *field.lock().unwrap() = v.clone();
        seen.lock().unwrap().push(format!("set:{v}"));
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
        sent,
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

    async fn act(&self, action: Value) -> Value {
        self.call("snapshot", json!({})).await;
        self.call("act", json!({ "action": action })).await
    }

    fn sent(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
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
async fn typing_as_much_as_ios_reads_back_is_verified() {
    let r = rig("old");
    let text = "b".repeat(512);
    let done = r
        .act(json!({"kind": "type", "text": text, "into": {"text": "Note"}}))
        .await;
    assert_eq!(done["verified"], true, "{done}");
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

#[tokio::test(start_paused = true)]
async fn a_field_ios_reads_only_the_start_of_is_not_emptied_one_backspace_at_a_time() {
    let long = "a".repeat(2000);
    for action in [
        into_note("new"),
        json!({"kind": "clear", "target": {"text": "Note"}}),
    ] {
        let said = no_install(&long).refused(action).await;
        assert!(said.contains("only the first 512 characters"), "{said}");
    }
    let r = rig(&long);
    let done = r.act(into_note("new")).await;
    assert_eq!(done["verified"], true, "{done}");
    assert_eq!(r.sent(), ["set:", "new"]);
    let r = phone(&long);
    let done = r.act(into_note("new")).await;
    assert_eq!(done["verified"], true, "{done}");
    assert_eq!(r.sent(), ["\u{8}".repeat(512), "new".to_string()]);
}

#[tokio::test(start_paused = true)]
async fn a_simulator_refuses_long_text_up_front_and_sends_it_in_one_paste_when_asked() {
    let long = "b".repeat(600);
    let keys = with(into_note(&long), "mode", json!("keys"));
    let append = with(into_note(&"c".repeat(200)), "append", json!(true));
    let at_cursor = json!({"kind": "type", "text": "c".repeat(40)});
    for (held, action) in [
        (String::new(), into_note(&long)),
        (String::new(), keys),
        ("a".repeat(400), append),
        ("a".repeat(600), at_cursor),
    ] {
        let said = rig(&held).refused(action).await;
        assert!(said.contains("`--mode paste`"), "{said}");
    }
    let r = rig("");
    let done = r.act(with(into_note(&long), "mode", json!("paste"))).await;
    assert_eq!(r.sent(), [long]);
    assert_eq!(done["verified"], Value::Null, "{done}");
    let summary = done["summary"].as_str().unwrap();
    assert!(summary.contains("past the first 512"), "{summary}");
}

#[tokio::test(start_paused = true)]
async fn text_whose_runs_never_need_to_be_read_past_512_still_goes_in_runs() {
    let r = rig("");
    let text = format!("a\n{}", "b".repeat(600));
    r.act(into_note(&text)).await;
    assert_eq!(r.sent().concat(), text);
    assert!(r.sent().len() > 30, "{}", r.sent().len());
}

#[tokio::test(start_paused = true)]
async fn what_cannot_be_read_back_is_neither_verified_nor_called_wrong() {
    let long = "b".repeat(600);
    let done = phone("").act(into_note(&long)).await;
    assert_eq!(done["verified"], Value::Null, "{done}");
    let done = rig(&"a".repeat(600))
        .act(json!({"kind": "type", "text": "tail"}))
        .await;
    assert_eq!(done["verified"], Value::Null, "{done}");
    assert!(done["unverified"].is_null(), "{done}");
}

#[tokio::test(start_paused = true)]
async fn setting_a_field_to_the_512_characters_it_reads_sends_nothing() {
    let r = rig(&"c".repeat(512));
    r.act(
        json!({"kind": "set", "fields": [{"field": {"text": "Note"}, "value": "c".repeat(512)}]}),
    )
    .await;
    assert_eq!(r.sent(), Vec::<String>::new());
}

#[tokio::test]
async fn a_value_a_person_typed_past_the_cut_is_saved_as_a_blank_with_no_example() {
    let r = rig("");
    let (tx, mut lines) = tokio::sync::mpsc::unbounded_channel();
    let teacher = tokio::spawn({
        let d = r.d.clone();
        async move {
            phonedriver::daemon::progress::told(Some(tx), d.call("teacher", "teach", json!({})))
                .await
        }
    });
    let mut line = async || {
        tokio::time::timeout(Duration::from_secs(5), lines.recv())
            .await
            .expect("a line within 5 s")
            .expect("the teaching is still on")
    };
    line().await;
    let tap = |x: f32, y: f32| {
        let at = Point { x, y };
        for _ in 0..500 {
            if r.fake.touch(Touch::Down { at }) {
                r.fake.touch(Touch::Up {
                    from: at,
                    to: at,
                    ms: 80,
                    fingers: 1,
                });
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the daemon never read the device's touches");
    };
    tap(200.0, 130.0);
    line().await;
    r.fake.set_tree(screen(&"d".repeat(600)));
    r.fake.emit(DeviceEvent::WindowChanged { package: None });
    tokio::time::sleep(Duration::from_millis(50)).await;
    tap(200.0, 330.0);
    assert_eq!(line().await, "  2 type {{note}} --into textbox \"Note\"");
    r.call("teach", json!({"stop": true})).await;
    teacher.await.unwrap().unwrap();
}
