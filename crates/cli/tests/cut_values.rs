use std::sync::{Arc, Mutex};
use std::time::Duration;

use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{DeviceEvent, TextInput, Touch};
use phonedriver_core::geometry::Point;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::FakeDevice;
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

fn rig(held: &str) -> Rig {
    let home = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeDevice::new(vec![screen(held)]).with_id("sim:AAAA"));
    let sent = Arc::new(Mutex::new(Vec::new()));
    let field = Mutex::new(held.to_string());
    let seen = sent.clone();
    fake.on_text(move |t| {
        let mut field = field.lock().unwrap();
        let text = match t {
            TextInput::SetValue(v) => {
                *field = v.clone();
                v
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
            TextInput::Paste(v) => {
                field.push_str(v);
                v
            }
            other => panic!("unexpected input {other:?}"),
        };
        seen.lock().unwrap().push(text.clone());
        Some(vec![screen(&field)])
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
async fn adding_to_a_cut_value_in_set_mode_writes_no_mark_into_the_field() {
    let r = rig(&"a".repeat(600));
    r.act(json!({"kind": "type", "text": "tail", "into": {"text": "Note"}, "mode": "set", "append": true}))
        .await;
    assert_eq!(r.sent(), [format!("{}tail", "a".repeat(512))]);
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
