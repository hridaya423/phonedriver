//! Decision D27: a tap that spends money or cannot be undone needs the human's word, asked by phonedriver itself.

use crate::fakes;

use std::sync::{Arc, Mutex};

use fakes::PNG;
use phonedriver::client::{Client, Failure};
use phonedriver_core::error::Category;
use phonedriver_core::testing::{Call, FakeDevice};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ElicitRequestParams,
    ElicitResult, ElicitationAction, Implementation, ProtocolVersion,
};
use rmcp::service::{ClientLifecycleMode, RequestContext, RunningService};
use rmcp::{ClientHandler, ClientServiceExt, RoleClient, ServiceExt};
use serde_json::{Value, json};

use crate::guard_rig;

use guard_rig::{PLACE_ORDER, Rig, composer, rig, rig_showing};

fn tap(text: &str) -> Value {
    json!({"kind": "tap", "target": {"text": text}})
}

fn refused(r: Result<Value, Failure>) -> Value {
    match r {
        Err(Failure::Rpc(e)) => {
            assert_eq!(e.code, -32019, "{e:?}");
            e.data
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn a_guarded_tap_is_refused_with_the_app_the_label_and_what_the_screen_says() {
    let rig = rig().await;
    let data = refused(rig.act(tap("Place order"), None).await);
    assert_eq!(data["label"], PLACE_ORDER);
    assert_eq!(data["app"], "com.example.shop");
    let details = data["details"].to_string();
    for want in ["Total $34.10", "Deliver to 12 Elm St", "2 x Pad thai"] {
        assert!(details.contains(want), "{details}");
    }
    assert!(!details.contains("Back"), "{details}");
    assert_eq!(rig.gestures(), 0);
}

/// Decision D140: a tap looks down a list for text the screen does not show. The button it finds there is held as
/// any other, and until the human's word only the drag has reached the device.
#[tokio::test]
async fn a_guarded_button_that_a_tap_scrolled_to_is_held_before_it_is_tapped() {
    let cart = |rows: [&str; 2]| {
        let row = |text: &str, top: i32| {
            format!(
                r#"{{"p":1,"w":1,"cls":"android.widget.Button","text":"{text}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
                top + 50
            )
        };
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example.shop","bounds":[0,0,360,800]}}],"nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
            {{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVeS","a":["scroll_down"]}},
            {},{}]}}"#,
            row(rows[0], 100),
            row(rows[1], 150)
        );
        phonedriver_core::raw::RawTree::from_android_json(
            &json,
            phonedriver_core::geometry::Scale { density: 1.0 },
        )
        .unwrap()
    };
    let rig = rig_showing(cart(["2 x Pad thai", "Total $34.10"])).await;
    let below = cart(["Total $34.10", PLACE_ORDER]);
    let dragged = |g: &phonedriver_core::device::Gesture| {
        let path = &g.fingers[0];
        matches!((path.first(), path.last()), (Some(a), Some(b)) if (a.at.y - b.at.y).abs() > 20.0)
    };
    rig.fake
        .on_gesture(move |g| dragged(g).then(|| vec![below.clone()]));
    let mut c = Client::connect_to(&rig.socket, "guard-test").await.unwrap();
    let held = refused(c.call("act", json!({"action": tap("Place order")})).await);
    assert_eq!(held["label"], PLACE_ORDER);
    let touches = |rig: &Rig| -> Vec<bool> {
        rig.fake
            .calls()
            .iter()
            .filter_map(|c| match c {
                Call::Gesture(g) => Some(dragged(g)),
                _ => None,
            })
            .collect()
    };
    assert_eq!(touches(&rig), [true], "one drag and no tap");
    let r = c
        .call(
            "act",
            json!({"action": tap("Place order"), "approval": "once"}),
        )
        .await
        .unwrap();
    assert!(r["summary"].as_str().unwrap().contains("approved"), "{r}");
    assert_eq!(touches(&rig), [true, false], "the tap, with no more drags");
}

/// A button that floats over a list: a tap by name on the row under it went to the middle of the row, on the button,
/// and nothing was asked. The tap now goes beside the button, and is held only where the button leaves no room.
#[tokio::test]
async fn a_tap_by_name_under_a_guarded_button_that_lies_over_it_never_reaches_the_button_unasked() {
    let row = |name: &str, top: i32| {
        format!(
            r#"{{"p":1,"w":1,"cls":"android.widget.Button","text":"{name}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 100
        )
    };
    let over = |b: &str| {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example.shop","bounds":[0,0,360,800]}}],"nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
            {{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,800],"f":"vVeS","a":["scroll_down"]}},
            {},{},
            {{"p":0,"w":1,"cls":"android.widget.Button","text":"{PLACE_ORDER}","b":{b},"f":"vVe","a":["tap"]}}]}}"#,
            row("Pad thai", 100),
            row("Green curry", 500),
        );
        phonedriver_core::raw::RawTree::from_android_json(
            &json,
            phonedriver_core::geometry::Scale { density: 1.0 },
        )
        .unwrap()
    };
    let rig = rig_showing(over("[0,490,360,610]")).await;
    let data = refused(rig.act(tap("Green curry"), None).await);
    assert_eq!(data["label"], PLACE_ORDER);
    assert_eq!(rig.gestures(), 0);
    rig.act(tap("Pad thai"), None).await.unwrap();
    assert_eq!(rig.gestures(), 1);

    let rig = rig_showing(over("[40,520,320,580]")).await;
    rig.act(tap("Green curry"), None).await.unwrap();
    let at = rig
        .fake
        .calls()
        .iter()
        .find_map(|c| match c {
            Call::Gesture(g) => Some(g.fingers[0][0].at),
            _ => None,
        })
        .unwrap();
    assert!(
        !((40.0..=320.0).contains(&at.x) && (520.0..=580.0).contains(&at.y)),
        "{at:?} is on the order button"
    );
}

/// A `launch` order whose button lay under `Place order` asked about `Place order`, and Allow tapped it: the order
/// named neither.
#[tokio::test]
async fn a_standing_order_taps_its_own_button_or_nothing_and_never_asks_about_another() {
    let cart = |got_it: &str, got_z: u32, pay_z: u32| {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
            {{"p":0,"w":1,"z":{got_z},"cls":"android.widget.Button","text":"Got it","b":{got_it},"f":"vVe","a":["tap"]}},
            {{"p":0,"w":1,"z":{pay_z},"cls":"android.widget.Button","text":"{PLACE_ORDER}","b":[0,500,360,600],"f":"vVe","a":["tap"]}}]}}"#
        );
        phonedriver_core::raw::RawTree::from_android_json(
            &json,
            phonedriver_core::geometry::Scale { density: 1.0 },
        )
        .unwrap()
    };
    let under = "[40,520,320,580]";
    // What is drawn on top: unknown, the order button's cover, the order button, and unknown with a hit test that
    // answers with the order button.
    for (case, tree, hit, taps) in [
        ("unknown", cart(under, 0, 0), None, 0),
        ("covered", cart(under, 1, 2), None, 0),
        ("on top", cart(under, 2, 1), None, 1),
        (
            "hit says on top",
            cart(under, 0, 0),
            Some([40.0, 520.0, 280.0, 60.0]),
            1,
        ),
    ] {
        for approval in [Value::Null, json!("autonomous")] {
            let rig = rig_showing(tree.clone()).await;
            rig.fake.install(&[("com.example", "Example")]);
            rig.fake.on_gesture(|_| Some(vec![composer()]));
            if let Some([x, y, w, h]) = hit {
                rig.fake
                    .set_hit(phonedriver_core::geometry::Rect { x, y, w, h });
            }
            let mut c = Client::connect_to(&rig.socket, "guard-test").await.unwrap();
            let mut p = json!({"action": {"kind": "launch", "app": "com.example"}, "expect": ["dismiss:\"Got it\""]});
            if !approval.is_null() {
                p["approval"] = approval.clone();
            }
            let r = c
                .call("act", p)
                .await
                .unwrap_or_else(|e| panic!("{case} {approval}: {e:?}"));
            assert_eq!(rig.gestures(), taps, "{case} {approval}: {r}");
            let summary = r["summary"].as_str().unwrap();
            assert_eq!(
                summary.contains("the order to tap \"Got it\" failed"),
                taps == 0,
                "{case} {approval}: {summary}"
            );
        }
    }
}

#[tokio::test]
async fn a_point_on_a_guarded_button_is_guarded() {
    let rig = rig().await;
    let on_button = json!({"kind": "tap", "target": {"point": {"x": 180.0, "y": 420.0}}});
    refused(rig.act(on_button, None).await);
    let elsewhere = json!({"kind": "tap", "target": {"point": {"x": 180.0, "y": 700.0}}});
    rig.act(elsewhere, None).await.unwrap();
    assert_eq!(rig.gestures(), 1);
}

#[tokio::test]
async fn a_set_stops_at_a_guarded_tap_unless_autonomous() {
    let rig = rig().await;
    let step =
        json!({"kind": "set", "fields": [{"field": {"text": "Place order"}, "value": "Pro"}]});
    let mut c = Client::connect_to(&rig.socket, "guard-test").await.unwrap();
    let r = c.call("batch", json!({"steps": [step]})).await.unwrap();
    assert_eq!(r["failed"]["error"]["code"], -32019, "{r}");
    assert_eq!(rig.gestures(), 0);
    let r = c
        .call("batch", json!({"steps": [step], "approval": "autonomous"}))
        .await
        .unwrap();
    assert_eq!(r["failed"]["set"]["field"], "\"Place order\"", "{r}");
    assert_ne!(r["failed"]["error"]["code"], -32019, "{r}");
    assert_eq!(rig.gestures(), 1);
}

fn a_form_over_pay(value: &str) -> phonedriver_core::raw::RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example.shop","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{value}","desc":"Email","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"{PLACE_ORDER}","b":[0,400,360,450],"f":"vVe","a":["tap"]}}]}}"#
    );
    phonedriver_core::raw::RawTree::from_android_json(
        &json,
        phonedriver_core::geometry::Scale { density: 1.0 },
    )
    .unwrap()
}

/// Decision D1216: a guarded text in `set`'s `then` is held as one in `tap`'s is: the fields stay set, and the tap
/// reaches the device only on Allow.
async fn a_set_then_that_names_a_guarded_button_taps_it_only_on_allow(v: ProtocolVersion) {
    use phonedriver_core::device::TextInput;
    let pay_taps = |m: &Mcp2| {
        m.rig
            .fake
            .calls()
            .iter()
            .filter(
                |c| matches!(c, Call::Gesture(g) if (400.0..450.0).contains(&g.fingers[0][0].at.y)),
            )
            .count()
    };
    for (answer, taps) in [
        (Some((ElicitationAction::Decline, None)), 0),
        (accept("allow"), 1),
    ] {
        let fake = Arc::new(FakeDevice::new(vec![a_form_over_pay("")]));
        fake.on_text(|t| {
            let (TextInput::Paste(text)
            | TextInput::PasteSecret(text)
            | TextInput::SetValue(text)
            | TextInput::SetSecret(text)
            | TextInput::Keystrokes(text)) = t;
            Some(vec![a_form_over_pay(text)])
        });
        let m = mcp_serving(
            guard_rig::rig_of(fake).await,
            answer,
            v.clone(),
            vec![],
            std::time::Duration::ZERO,
            None,
        )
        .await;
        let r = m
            .call(
                "set",
                json!({"fields": [{"field": "Email", "value": "ada"}], "then": [PLACE_ORDER]}),
            )
            .await;
        assert_eq!(pay_taps(&m), taps, "{}", text(&r));
        assert_eq!(m.asked.lock().unwrap().len(), 1, "{}", text(&r));
        assert!(text(&r).contains("Email"), "{}", text(&r));
    }
}

#[test]
fn a_set_then_that_names_a_guarded_button_taps_it_only_on_allow_on_the_open_connection() {
    phonedriver::mcp::server_runtime().unwrap().block_on(
        a_set_then_that_names_a_guarded_button_taps_it_only_on_allow(ProtocolVersion::V_2025_11_25),
    );
}

#[tokio::test]
async fn opt_in_categories_hold_a_tap_only_when_asked_for() {
    let rig = rig().await;
    let table = [
        ("Send", "send"),
        ("Delete photo", "delete"),
        ("Install", "install"),
    ];
    for (label, category) in table {
        let before = rig.gestures();
        rig.act(tap(label), None).await.unwrap();
        assert_eq!(
            rig.gestures(),
            before + 1,
            "{label} is not asked by default"
        );
        let others: Vec<&str> = table
            .iter()
            .map(|t| t.1)
            .filter(|c| *c != category)
            .collect();
        rig.act_asking(tap(label), None, &others).await.unwrap();
        assert_eq!(rig.gestures(), before + 2, "{label} with {others:?}");
        let data = refused(rig.act_asking(tap(label), None, &[category]).await);
        assert_eq!(data["category"], category);
        assert_eq!(data["label"], label);
        assert_eq!(
            rig.gestures(),
            before + 2,
            "{label} was tapped when asked for"
        );
        let r = rig
            .act_asking(tap(label), Some("once"), &[category])
            .await
            .unwrap();
        assert!(
            r["summary"]
                .as_str()
                .unwrap()
                .contains("approved by the human")
        );
    }
}

type Asked = Arc<Mutex<Vec<ElicitRequestParams>>>;

struct Human {
    version: ProtocolVersion,
    answer: Option<(ElicitationAction, Option<Value>)>,
    asked: Asked,
    thinks: std::time::Duration,
}

impl ClientHandler for Human {
    fn get_info(&self) -> ClientConfig {
        let caps = if self.answer.is_some() {
            ClientCapabilities::builder().enable_elicitation().build()
        } else {
            ClientCapabilities::builder().build()
        };
        ClientConfig::new(caps, Implementation::new("guard-test", "0"))
            .with_protocol_version(self.version.clone())
    }

    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _context: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, rmcp::ErrorData> {
        self.asked.lock().unwrap().push(request);
        tokio::time::sleep(self.thinks).await;
        let (action, content) = self.answer.clone().expect("a client without elicitation");
        let mut r = ElicitResult::new(action);
        if let Some(c) = content {
            r = r.with_content(c);
        }
        Ok(r)
    }
}

struct Mcp2 {
    rig: Rig,
    client: RunningService<RoleClient, Human>,
    asked: Asked,
    _folder: Option<tempfile::TempDir>,
}

async fn mcp(answer: Option<(ElicitationAction, Option<Value>)>, version: ProtocolVersion) -> Mcp2 {
    mcp_asking(answer, version, vec![]).await
}

async fn mcp_asking(
    answer: Option<(ElicitationAction, Option<Value>)>,
    version: ProtocolVersion,
    ask: Vec<Category>,
) -> Mcp2 {
    mcp_thinking(answer, version, ask, std::time::Duration::ZERO).await
}

async fn mcp_thinking(
    answer: Option<(ElicitationAction, Option<Value>)>,
    version: ProtocolVersion,
    ask: Vec<Category>,
    thinks: std::time::Duration,
) -> Mcp2 {
    mcp_serving(rig().await, answer, version, ask, thinks, None).await
}

/// The server `phonedriver expose com.example` starts, for a folder holding one saved run of these taps.
async fn mcp_exposing(
    answer: Option<(ElicitationAction, Option<Value>)>,
    version: ProtocolVersion,
    taps: &[&str],
) -> Mcp2 {
    let steps = taps
        .iter()
        .map(|t| json!({"method": "act", "params": {"action": tap(t)}}));
    mcp_running(rig().await, answer, version, steps.collect()).await
}

async fn mcp_running(
    rig: Rig,
    answer: Option<(ElicitationAction, Option<Value>)>,
    version: ProtocolVersion,
    steps: Vec<Value>,
) -> Mcp2 {
    let folder = tempfile::tempdir().unwrap();
    let app = folder.path().join("paths/com.example");
    std::fs::create_dir_all(&app).unwrap();
    let file: String = steps.iter().map(|step| format!("{step}\n")).collect();
    std::fs::write(app.join("checkout.steps"), file).unwrap();
    mcp_serving(
        rig,
        answer,
        version,
        vec![],
        std::time::Duration::ZERO,
        Some(folder),
    )
    .await
}

async fn mcp_serving(
    rig: Rig,
    answer: Option<(ElicitationAction, Option<Value>)>,
    version: ProtocolVersion,
    ask: Vec<Category>,
    thinks: std::time::Duration,
    folder: Option<tempfile::TempDir>,
) -> Mcp2 {
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    let mut server = rig.mcp().asking(ask);
    if let Some(f) = &folder {
        rig.fake.install(&[("com.example", "Example")]);
        let runs = phonedriver::expose::read(f.path(), "com.example").unwrap();
        server = server
            .in_folder(f.path().into())
            .exposing("com.example", runs);
    }
    tokio::spawn(async move {
        let running = server.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let asked = Asked::default();
    let lifecycle = if version >= ProtocolVersion::V_2026_07_28 {
        ClientLifecycleMode::Discover {
            preferred_versions: vec![version.clone()],
        }
    } else {
        ClientLifecycleMode::Initialize
    };
    let client = Human {
        version,
        answer,
        asked: asked.clone(),
        thinks,
    }
    .serve_with_lifecycle(client_io, lifecycle)
    .await
    .unwrap();
    Mcp2 {
        rig,
        client,
        asked,
        _folder: folder,
    }
}

impl Mcp2 {
    async fn batch(&self, steps: Vec<Value>) -> CallToolResult {
        let args = json!({ "steps": steps });
        self.client
            .call_tool(
                CallToolRequestParams::new("batch")
                    .with_arguments(args.as_object().unwrap().clone()),
            )
            .await
            .unwrap()
    }

    async fn call(&self, tool: &'static str, args: Value) -> CallToolResult {
        self.client
            .call_tool(
                CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone()),
            )
            .await
            .unwrap()
    }

    async fn tap(&self, args: Value) -> CallToolResult {
        self.client
            .call_tool(
                CallToolRequestParams::new("tap").with_arguments(args.as_object().unwrap().clone()),
            )
            .await
            .unwrap()
    }
}

fn text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn accept(choice: &str) -> Option<(ElicitationAction, Option<Value>)> {
    Some((ElicitationAction::Accept, Some(json!({"choice": choice}))))
}

async fn the_human_allows_and_the_tap_runs_inside_the_same_call(v: ProtocolVersion) {
    let m = mcp(accept("allow"), v).await;
    let r = m.tap(json!({"target": "Place order"})).await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    assert!(text(&r).contains("approved by the human"), "{}", text(&r));
    assert_eq!(m.rig.gestures(), 1);
    let first = m.asked.lock().unwrap()[0].clone();
    let ElicitRequestParams::FormElicitationParams {
        message,
        requested_schema,
        ..
    } = &first
    else {
        panic!("a form was expected");
    };
    for want in [
        PLACE_ORDER,
        "com.example.shop",
        "Total $34.10",
        "Deliver to 12 Elm St",
    ] {
        assert!(message.contains(want), "{message}");
    }
    let schema = serde_json::to_string(requested_schema).unwrap();
    assert!(schema.contains("Allow for this session"), "{schema}");
    let again = m.tap(json!({"target": "Place order"})).await;
    assert!(text(&again).contains("approved by the human"));
    assert_eq!(
        m.asked.lock().unwrap().len(),
        2,
        "allow once asks every time"
    );
}

async fn a_client_that_cannot_ask_gets_the_question_and_nothing_is_tapped(v: ProtocolVersion) {
    let m = mcp(None, v).await;
    let r = m.tap(json!({"target": "Place order"})).await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let t = text(&r);
    assert!(
        t.contains("Needs the human's approval; nothing was tapped"),
        "{t}"
    );
    assert!(
        t.contains("Total $34.10")
            && t.contains("Do not call this tool again until they say yes")
            && !t.contains("autonomous"),
        "{t}"
    );
    assert_eq!(m.rig.gestures(), 0);
    let r = m
        .tap(json!({"target": "Place order", "autonomous": true}))
        .await;
    assert!(!text(&r).contains("Needs the human"), "{}", text(&r));
    assert_eq!(m.rig.gestures(), 1);
}

fn step(target: &str) -> Value {
    json!({"tool": "tap", "target": target})
}

async fn a_held_step_in_a_batch_is_asked_and_the_batch_resumes_there(v: ProtocolVersion) {
    let m = mcp(accept("allow"), v).await;
    let r = m.batch(vec![step("Back"), step("Place order")]).await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    assert!(text(&r).contains("approved by the human"), "{}", text(&r));
    assert_eq!(m.asked.lock().unwrap().len(), 1);
    assert_eq!(m.rig.gestures(), 2, "the step before the held one ran once");
}

async fn a_then_tap_that_needs_approval_is_asked_and_the_chain_goes_on(v: ProtocolVersion) {
    let m = mcp(accept("allow"), v).await;
    let r = m
        .tap(json!({"target": "Back", "then": ["Place order"]}))
        .await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    assert!(text(&r).contains("approved by the human"), "{}", text(&r));
    assert_eq!(m.asked.lock().unwrap().len(), 1);
    assert_eq!(m.rig.gestures(), 2);
}

/// A serde error quotes the value it could not read, and a misplaced secret is exactly that value.
async fn a_malformed_argument_is_named_without_its_value(v: ProtocolVersion) {
    let m = mcp(None, v).await;
    let said = |r: Result<CallToolResult, rmcp::ServiceError>| match r {
        Ok(r) => text(&r),
        Err(e) => e.to_string(),
    };
    let r = m
        .client
        .call_tool(
            CallToolRequestParams::new("type").with_arguments(
                json!({"text": "x", "secret": "hunter2pass"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await;
    let t = said(r);
    assert!(!t.contains("hunter2pass"), "{t}");
    let r = m
        .client
        .call_tool(
            CallToolRequestParams::new("batch").with_arguments(
                json!({"steps": [{"tool": "type", "text": "x", "into": "Field", "secret": "hunter2pass"}]})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await;
    let t = said(r);
    assert!(!t.contains("hunter2pass"), "{t}");
    assert!(t.contains("expected"), "{t}");
}

async fn declining_a_guarded_tap_in_an_exposed_run_stops_it_there(v: ProtocolVersion) {
    let m = mcp_exposing(
        Some((ElicitationAction::Decline, None)),
        v,
        &["Back", PLACE_ORDER, "Back"],
    )
    .await;
    let r = m.call("checkout", json!({})).await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    assert!(text(&r).contains("The human declined"), "{}", text(&r));
    assert_eq!(m.rig.gestures(), 1);
}

/// A Simulator that seems to drop a tap the person allowed is not given it again: the tap may have done what it was
/// allowed to do without drawing (D825).
async fn an_allowed_tap_a_simulator_seems_to_drop_is_not_sent_again(v: ProtocolVersion) {
    let fake = FakeDevice::new(vec![guard_rig::checkout()]).with_id("sim:0EF08F28");
    let step = json!({"method": "act", "params": {"action": tap(PLACE_ORDER)}, "changed": true});
    let m = mcp_running(
        guard_rig::rig_of(Arc::new(fake)).await,
        accept("allow"),
        v,
        vec![step],
    )
    .await;
    let r = m.call("checkout", json!({})).await;
    assert_eq!(m.asked.lock().unwrap().len(), 1, "{}", text(&r));
    assert_eq!(m.rig.gestures(), 1, "{}", text(&r));
    assert!(text(&r).contains("not sent again"), "{}", text(&r));
}

macro_rules! on_protocols {
    (legacy: $($legacy:ident),*; mrtr: $($mrtr:ident),*) => {
        mod legacy {
            use super::*;
            $(#[tokio::test]
            async fn $legacy() {
                super::$legacy(ProtocolVersion::V_2025_11_25).await
            })*
        }
        mod mrtr {
            use super::*;
            $(#[tokio::test]
            async fn $mrtr() {
                super::$mrtr(ProtocolVersion::V_2026_07_28).await
            })*
        }
    };
}

on_protocols!(
    legacy:
    the_human_allows_and_the_tap_runs_inside_the_same_call,
    a_client_that_cannot_ask_gets_the_question_and_nothing_is_tapped,
    a_then_tap_that_needs_approval_is_asked_and_the_chain_goes_on,
    a_malformed_argument_is_named_without_its_value,
    a_client_that_cannot_ask_is_answered_from_the_page_and_the_tap_runs,
    a_client_without_the_human_token_cannot_answer_a_question_it_watches,
    declining_a_guarded_tap_in_an_exposed_run_stops_it_there,
    an_allowed_tap_a_simulator_seems_to_drop_is_not_sent_again
    ;
    mrtr:
    a_held_step_in_a_batch_is_asked_and_the_batch_resumes_there,
    a_then_tap_that_needs_approval_is_asked_and_the_chain_goes_on
);

async fn open_page(m: &Mcp2) -> Client {
    let mut page = Client::connect_to(&m.rig.socket, "page").await.unwrap();
    page.call("watch", json!({"human": m.rig.human()}))
        .await
        .unwrap();
    page
}

async fn question(page: &mut Client) -> Value {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let e = page.event().await.unwrap();
            if e["kind"] == "approval" {
                return e;
            }
        }
    })
    .await
    .expect("the page was shown no question in 10 s")
}

async fn a_client_that_cannot_ask_is_answered_from_the_page_and_the_tap_runs(v: ProtocolVersion) {
    let m = mcp(None, v).await;
    let mut page = open_page(&m).await;
    let (r, ()) = tokio::join!(m.tap(json!({"target": "Place order"})), async {
        let q = question(&mut page).await;
        assert_eq!(q["label"], PLACE_ORDER, "{q}");
        assert_eq!(q["category"], "payment");
        assert!(q["why"].as_str().unwrap().contains("spends money"), "{q}");
        assert!(q["details"].to_string().contains("Total $34.10"), "{q}");
        assert_eq!(q["device"], m.rig.named("fake:1"));
        let said = page
            .call("approval_answer", json!({"id": q["id"], "allow": true}))
            .await
            .unwrap();
        assert_eq!(said["answered"], true);
    });
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let t = text(&r);
    for question in [
        "spends money",
        "Needs the human",
        "Your agent wants",
        "Category:",
    ] {
        assert!(
            !t.contains(question),
            "the model was shown `{question}`: {t}"
        );
    }
    assert_eq!(m.rig.gestures(), 1);
}

/// Only a connection that presents the daemon's human token answers a question or takes a phone over, whatever
/// client it says it is; a watcher without it is shown no question's id (decision D1160).
async fn a_client_without_the_human_token_cannot_answer_a_question_it_watches(v: ProtocolVersion) {
    let m = mcp(None, v).await;
    let mut page = open_page(&m).await;
    let mut others = Vec::new();
    for kind in [Some("cli"), None] {
        let mut c = match kind {
            Some(kind) => Client::connect_to_as(&m.rig.socket, "other", kind).await,
            None => Client::connect_to(&m.rig.socket, "other").await,
        }
        .unwrap();
        c.call("watch", json!({"human": "0".repeat(64)}))
            .await
            .unwrap();
        others.push(c);
    }
    let (r, ()) = tokio::join!(m.tap(json!({"target": "Place order"})), async {
        let q = question(&mut page).await;
        assert!(q["id"].is_string(), "{q}");
        for c in &mut others {
            let shown = question(c).await;
            assert_eq!(shown["label"], PLACE_ORDER, "{shown}");
            assert!(shown.get("id").is_none(), "{shown}");
            let open = c.call("watch", json!({})).await.unwrap();
            assert!(
                open["approvals"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|a| a.get("id").is_none()),
                "{open}"
            );
            for params in [
                json!({"id": q["id"], "allow": true}),
                json!({"id": q["id"], "allow": true, "human": true}),
            ] {
                let refused = c.call("approval_answer", params).await;
                assert!(
                    matches!(&refused, Err(Failure::Rpc(e)) if e.code == -32025),
                    "{refused:?}"
                );
            }
            for (method, params) in [
                ("takeover", json!({"device": "fake:1", "on": true})),
                ("resume", json!({"device": "fake:1", "how": "page"})),
            ] {
                let refused = c.call(method, params).await;
                assert!(
                    matches!(&refused, Err(Failure::Rpc(e)) if e.code == -32025),
                    "{method}: {refused:?}"
                );
            }
        }
        page.call("approval_answer", json!({"id": q["id"], "allow": false}))
            .await
            .unwrap();
    });
    assert!(text(&r).contains("The human declined"), "{}", text(&r));
    assert_eq!(m.rig.gestures(), 0);
}

#[allow(dead_code)]
const _: &[u8] = PNG;

fn transfer(enabled: bool, focused: bool) -> phonedriver_core::raw::RawTree {
    let pay = if enabled { "vVe" } else { "vV" };
    let field = if focused { "vVeEF" } else { "vVeE" };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example.bank","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.TextView","text":"Total €250.00","b":[0,100,360,150],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"","id":"iban","b":[0,300,360,350],"f":"{field}","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"Pay €250.00","b":[0,400,360,450],"f":"{pay}","a":["tap"]}}]}}"#
    );
    phonedriver_core::raw::RawTree::from_android_json(
        &json,
        phonedriver_core::geometry::Scale { density: 1.0 },
    )
    .unwrap()
}

fn sent(rig: &Rig) -> (usize, usize, usize) {
    let calls = rig.fake.calls();
    let count = |f: fn(&Call) -> bool| calls.iter().filter(|c| f(c)).count();
    (
        count(|c| matches!(c, Call::Gesture(_))),
        count(|c| matches!(c, Call::Text(_))),
        count(|c| matches!(c, Call::Key(_))),
    )
}

#[tokio::test]
async fn typing_into_a_guarded_button_is_held_before_its_focus_tap() {
    let rig = rig().await;
    let typed = json!({"kind": "type", "text": "x", "into": {"text": "Place order"}});
    let data = refused(rig.act(typed, None).await);
    assert_eq!(data["label"], PLACE_ORDER);
    assert_eq!(sent(&rig), (0, 0, 0));
}

#[tokio::test]
async fn submitting_a_form_whose_pay_button_waits_for_the_text_is_held_before_anything_is_typed() {
    let rig = rig_showing(transfer(false, false)).await;
    rig.fake.on_text(|_| Some(vec![transfer(true, true)]));
    let typed = json!({"kind": "type", "text": "NL91ABNA", "into": {"id": "iban"}, "submit": true});
    let data = refused(rig.act(typed.clone(), None).await);
    assert_eq!(data["label"], "Pay €250.00");
    assert_eq!(sent(&rig), (0, 0, 0));
    rig.act(typed, Some("once")).await.unwrap();
    assert_eq!(sent(&rig).2, 1, "enter after the human's word");
}

#[tokio::test]
async fn press_enter_after_typing_into_the_form_is_held() {
    let rig = rig_showing(transfer(false, false)).await;
    rig.fake.on_text(|_| Some(vec![transfer(true, true)]));
    rig.act(
        json!({"kind": "type", "text": "NL91ABNA", "into": {"id": "iban"}}),
        None,
    )
    .await
    .unwrap();
    let data = refused(
        rig.act(json!({"kind": "press", "key": "enter"}), None)
            .await,
    );
    assert_eq!(data["label"], "Pay €250.00");
    assert_eq!(sent(&rig).2, 0, "no enter reached the device");
    rig.act(json!({"kind": "press", "key": "back"}), None)
        .await
        .unwrap();
}

#[tokio::test]
async fn swipes_drags_pinches_and_gestures_that_click_a_guarded_button_are_held() {
    let rig = rig().await;
    let place = json!({"text": "Place order"});
    let held = [
        json!({"kind": "swipe", "direction": "up", "from": place, "distance": 0.0, "fast": true}),
        json!({"kind": "drag", "from": place, "to": place}),
        json!({"kind": "pinch", "direction": "out", "at": place, "distance": 0.1}),
        json!({"kind": "gesture", "fingers": [[{"x": 180.0, "y": 425.0, "t_ms": 0}, {"x": 181.0, "y": 425.0, "t_ms": 60}]]}),
    ];
    for action in held {
        let data = refused(rig.act(action.clone(), None).await);
        assert_eq!(data["label"], PLACE_ORDER, "{action}");
    }
    assert_eq!(rig.gestures(), 0);
    rig.act(
        json!({"kind": "swipe", "direction": "up", "from": place}),
        None,
    )
    .await
    .unwrap();
    assert_eq!(rig.gestures(), 1, "a swipe that leaves the button scrolls");
    let r = rig
        .act(
            json!({"kind": "swipe", "direction": "up", "from": place, "distance": 0.0}),
            Some("autonomous"),
        )
        .await
        .unwrap();
    assert!(!r["summary"].as_str().unwrap().contains("approved"), "{r}");
    assert_eq!(rig.gestures(), 2);
}

fn slider() -> phonedriver_core::raw::RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example.ride","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.TextView","text":"Total $18.40","b":[0,100,360,150],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.SeekBar","text":"Slide to pay","b":[20,600,340,660],"f":"vVe","a":["scroll_fwd"]}]}"#;
    phonedriver_core::raw::RawTree::from_android_json(
        json,
        phonedriver_core::geometry::Scale { density: 1.0 },
    )
    .unwrap()
}

#[tokio::test]
async fn a_slide_to_pay_track_is_held_whatever_verb_moves_it() {
    let rig = rig_showing(slider()).await;
    let held = [
        json!({"kind": "swipe", "direction": "right", "from": {"text": "Slide to pay"}}),
        json!({"kind": "drag", "from": {"point": {"x": 30.0, "y": 630.0}}, "to": {"point": {"x": 330.0, "y": 630.0}}}),
        json!({"kind": "scroll", "direction": "right", "in": {"text": "Slide to pay"}}),
    ];
    for action in held {
        let data = refused(rig.act(action.clone(), None).await);
        assert_eq!(data["label"], "Slide to pay", "{action}");
        assert_eq!(data["category"], "payment");
    }
    assert_eq!(rig.gestures(), 0);
}

#[tokio::test]
async fn an_approval_covers_only_the_button_and_details_the_human_was_shown() {
    let rig = rig().await;
    let shown = refused(rig.act(tap("Place order"), None).await);
    let approved = |label: &str| {
        json!({"action": tap("Place order"), "settle": false, "approval": "once",
               "approved": {"label": label, "details": shown["details"]}})
    };
    let call = async |p: Value| {
        let mut c = Client::connect_to(&rig.socket, "guard-test").await.unwrap();
        c.call("act", p).await
    };
    refused(call(approved("Place order · $3.41")).await);
    assert_eq!(rig.gestures(), 0, "a changed amount is asked again");
    call(approved(PLACE_ORDER)).await.unwrap();
    assert_eq!(rig.gestures(), 1);
}

fn shop(package: &str, rows: [&str; 2]) -> phonedriver_core::raw::RawTree {
    let row = |text: &str, top: i32| {
        format!(
            r#"{{"p":1,"w":1,"cls":"android.widget.Button","text":"{text}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 50
        )
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVeS","a":["scroll_down"]}},
        {},{}]}}"#,
        row(rows[0], 100),
        row(rows[1], 150)
    );
    phonedriver_core::raw::RawTree::from_android_json(
        &json,
        phonedriver_core::geometry::Scale { density: 1.0 },
    )
    .unwrap()
}

/// Decision D560: an approval names the app the human saw the question about, and nothing is sent in another: not
/// a tap on a button that reads the same there, not a tap on the approved point, not a drag looking for the target.
#[tokio::test]
async fn an_approval_given_in_one_app_sends_nothing_in_another() {
    let rows = ["Total $34.10", PLACE_ORDER];
    let point = json!({"kind": "tap", "target": {"point": {"x": 180.0, "y": 175.0}}});
    for (action, then) in [
        (tap("Place order"), rows),
        (tap("Place order"), ["Wi-Fi", "Bluetooth"]),
        (point, ["Wi-Fi", "Bluetooth"]),
    ] {
        let rig = rig_showing(shop("com.example.shop", rows)).await;
        let shown = refused(rig.act(action.clone(), None).await);
        rig.fake.set_tree(shop("com.example.other", then));
        let mut c = Client::connect_to(&rig.socket, "guard-test").await.unwrap();
        let r = c
            .call(
                "act",
                json!({"action": action, "approval": "once", "approved":
                    {"label": shown["label"], "details": shown["details"], "app": shown["app"]}}),
            )
            .await;
        let said = format!("{r:?}");
        assert!(r.is_err(), "{action} {then:?}: {said}");
        assert!(
            said.contains("com.example.shop") && said.contains("com.example.other is in front"),
            "{said}"
        );
        assert_eq!(rig.gestures(), 0, "{action} {then:?}");
    }
}

fn one_button(label: &str) -> phonedriver_core::raw::RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example.shop","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"{label}","id":"cta","b":[0,400,360,450],"f":"vVe","a":["tap"]}}]}}"#
    );
    phonedriver_core::raw::RawTree::from_android_json(
        &json,
        phonedriver_core::geometry::Scale { density: 1.0 },
    )
    .unwrap()
}

/// A ref keeps its element when the element's label changes in place, so the guard must judge the label the screen
/// shows now. It judged the label the agent was last shown: "Add to list" became "Pay $20.00" and the tap went out.
#[tokio::test]
async fn a_ref_whose_button_now_says_pay_is_judged_by_what_it_says_now() {
    let rig = rig_showing(one_button("Add to list")).await;
    let mut c = Client::connect_to(&rig.socket, "guard-test").await.unwrap();
    let shown = c.call("snapshot", json!({})).await.unwrap();
    assert!(
        shown["text"]
            .as_str()
            .unwrap()
            .contains("@e1 button \"Add to list\""),
        "{shown}"
    );
    rig.fake.set_tree(one_button("Pay $20.00"));
    let data = refused(
        rig.act(json!({"kind": "tap", "target": {"ref": "e1"}}), None)
            .await,
    );
    assert_eq!(data["label"], "Pay $20.00");
    assert_eq!(rig.gestures(), 0);
}

async fn stopped_from_the_page(m: &Mcp2) {
    let mut page = Client::connect_to_as(&m.rig.socket, "live-page", "live")
        .await
        .unwrap();
    page.call("stop", json!({"at": "20:01:30"})).await.unwrap();
}

async fn still_stopped(m: &Mcp2) -> bool {
    let r = m.call("snapshot", json!({})).await;
    r.is_error == Some(true) && text(&r).contains("the person stopped the agent")
}

async fn a_resume_asks_the_person_and_only_allow_lets_the_agent_go_on(v: ProtocolVersion) {
    let declined = mcp(Some((ElicitationAction::Decline, None)), v.clone()).await;
    stopped_from_the_page(&declined).await;
    let refused = declined.call("snapshot", json!({})).await;
    assert!(
        text(&refused).contains(
            "hint: Stop and tell your user; once they say go on, call `devices` with `resume: true`. Nothing was sent after the stop."
        ),
        "{}",
        text(&refused)
    );
    let r = declined.call("devices", json!({"resume": true})).await;
    assert!(
        text(&r).starts_with("The human declined; the agent stays stopped."),
        "{}",
        text(&r)
    );
    assert!(still_stopped(&declined).await);
    let first = declined.asked.lock().unwrap()[0].clone();
    let ElicitRequestParams::FormElicitationParams {
        message,
        requested_schema,
        ..
    } = &first
    else {
        panic!("a form was expected");
    };
    assert_eq!(
        message,
        "Your agent wants to do this on your phone:\nLet the agent use fake:1 again. Category: resume (lets the agent act on the phone again after the person stopped it).\n  stopped on the live page, 20:01:30\nAllow it?"
    );
    let schema = serde_json::to_string(requested_schema).unwrap();
    assert!(
        schema.contains("\"allow\"") && !schema.contains("session") && !schema.contains("default"),
        "{schema}"
    );

    let allowed = mcp(accept("allow"), v).await;
    stopped_from_the_page(&allowed).await;
    let r = allowed.call("devices", json!({"resume": true})).await;
    assert_ne!(r.is_error, Some(true), "{r:?}");
    assert!(
        text(&r).contains(&format!("resumed {}: the agent may use it again (stopped on the live page at 20:01:30; allowed by the person's answer to the agent's question)", allowed.rig.named("fake:1"))),
        "{}",
        text(&r)
    );
    assert!(!still_stopped(&allowed).await);
    stopped_from_the_page(&allowed).await;
    assert!(still_stopped(&allowed).await, "a stop after a resume");
    assert_eq!(allowed.asked.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_resume_asks_the_person_on_the_open_connection() {
    a_resume_asks_the_person_and_only_allow_lets_the_agent_go_on(ProtocolVersion::V_2025_11_25)
        .await;
}

fn priced(cents: u32) -> phonedriver_core::raw::RawTree {
    let price = format!("${}.{:02}", cents / 100, cents % 100);
    shop(
        "com.example.shop",
        [&format!("Total {price}"), &format!("Place order · {price}")],
    )
}

/// The price changes once, while the human reads the first question: they are asked again about the new one, and
/// the tap runs on their second allow.
async fn a_price_that_changed_while_the_human_decided_is_asked_about_again(v: ProtocolVersion) {
    let m = mcp_serving(
        rig_showing(priced(3410)).await,
        accept("allow"),
        v,
        vec![],
        std::time::Duration::from_millis(1200),
        None,
    )
    .await;
    let change = async {
        while m.asked.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        m.rig.fake.set_tree(priced(3520));
    };
    let (r, ()) = tokio::join!(m.tap(json!({"target": "Place order"})), change);
    let asked: Vec<String> = m
        .asked
        .lock()
        .unwrap()
        .iter()
        .map(|q| format!("{q:?}"))
        .collect();
    assert_eq!(asked.len(), 2, "{asked:?}\n{}", text(&r));
    assert!(asked[1].contains("$35.20"), "{}", asked[1]);
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert!(text(&r).contains("approved by the human"), "{}", text(&r));
    assert_eq!(m.rig.gestures(), 1);
}

#[tokio::test]
async fn a_changed_price_is_asked_about_again_on_the_open_connection() {
    a_price_that_changed_while_the_human_decided_is_asked_about_again(
        ProtocolVersion::V_2025_11_25,
    )
    .await;
}

/// A price that changes every time the human is asked (a countdown) is asked about three times, then the call ends
/// with nothing tapped and a reply that says why, never the hint to pass `autonomous`.
#[tokio::test]
async fn a_price_that_changes_at_every_answer_is_asked_three_times_and_nothing_is_tapped() {
    let m = mcp_serving(
        rig_showing(priced(3410)).await,
        accept("allow"),
        ProtocolVersion::V_2025_11_25,
        vec![],
        std::time::Duration::from_millis(600),
        None,
    )
    .await;
    let tick = async {
        let mut seen = 0;
        let mut cents = 3410;
        loop {
            let now = m.asked.lock().unwrap().len();
            if now > seen {
                seen = now;
                cents += 1;
                m.rig.fake.set_tree(priced(cents));
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    let r = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::select! {
            r = m.tap(json!({"target": "Place order"})) => r,
            () = tick => unreachable!(),
        }
    })
    .await
    .expect("the call asked on and on");
    let t = text(&r);
    assert_eq!(m.asked.lock().unwrap().len(), 3, "{t}");
    assert_eq!(m.rig.gestures(), 0, "{t}");
    assert!(!t.contains("autonomous"), "{t}");
    assert!(t.contains("changed"), "{t}");
}

/// Decision D1219: two guarded taps in one model turn queue behind each other, and each is asked and answered on its own.
async fn two_guarded_taps_sent_together_each_get_their_own_answer(v: ProtocolVersion) {
    let m = mcp_thinking(
        accept("allow"),
        v,
        vec![Category::Delete],
        std::time::Duration::from_millis(150),
    )
    .await;
    let (a, b) = tokio::join!(
        m.tap(json!({"target": "Place order"})),
        m.tap(json!({"target": "Delete photo"}))
    );
    for (what, r) in [("Place order", &a), ("Delete photo", &b)] {
        assert_ne!(r.is_error, Some(true), "{what}: {r:?}");
        assert!(
            text(r).contains("approved by the human"),
            "{what}: {}",
            text(r)
        );
    }
    assert_eq!(m.rig.gestures(), 2);
}

#[test]
fn two_guarded_taps_sent_together_are_asked_and_answered_one_by_one_on_the_open_connection() {
    phonedriver::mcp::server_runtime().unwrap().block_on(
        two_guarded_taps_sent_together_each_get_their_own_answer(ProtocolVersion::V_2025_11_25),
    );
}
