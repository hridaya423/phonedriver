//! Decisions D27 and D31 as properties of the real code: a tap that spends money, deletes an account or is in an opted-in
//! category reaches the device only after the human's answer, whatever the batch, the answers, the protocol version
//! and the retries. The oracle below is written from the promise, not from `mcp.rs`.

use crate::guard_rig;
#[cfg(feature = "android")]
use crate::roaming::{TwoWays, button, daemon, dropped};

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};

use guard_rig::{PLACE_ORDER, rig};
use phonedriver_core::error::Category;
use phonedriver_core::testing::Call;
use proptest::prelude::*;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ClientCapabilities, ClientConfig, ElicitRequestParams,
    ElicitResult, ElicitationAction, Implementation, ProtocolVersion,
};
use rmcp::service::ClientLifecycleMode;
use rmcp::service::{RequestContext, RunningService};
use rmcp::{ClientHandler, ClientServiceExt, RoleClient, ServiceExt};
use serde_json::{Value, json};

static RT: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap()
});

static SESSIONS: [std::sync::atomic::AtomicUsize; 4] =
    [const { std::sync::atomic::AtomicUsize::new(0) }; 4];
static RETRIES: [std::sync::atomic::AtomicUsize; 7] =
    [const { std::sync::atomic::AtomicUsize::new(0) }; 7];

fn count(bank: &[std::sync::atomic::AtomicUsize], slot: usize, by: usize) {
    bank[slot].fetch_add(by, std::sync::atomic::Ordering::Relaxed);
}

fn report(bank: &[std::sync::atomic::AtomicUsize], what: &[&str]) {
    let line: Vec<String> = what
        .iter()
        .zip(bank)
        .map(|(w, n)| format!("{w} {}", n.load(std::sync::atomic::Ordering::Relaxed)))
        .collect();
    eprintln!("coverage: {}", line.join(", "));
}

/// Standing orders (D150) on every generated call: the screens hold no interruption, so none may fire, and the
/// promise is the same as without them.
const ORDERS: [&str; 5] = [
    "dismiss:\"Place order · $34.10\"",
    "dismiss:\"Send\"",
    "dismiss:\"Delete photo\"",
    "dismiss:\"Install\"",
    "alerts:allow",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Btn {
    Back,
    Place,
    Send,
    Delete,
    Install,
}

const ALL_BTNS: [Btn; 5] = [Btn::Back, Btn::Place, Btn::Send, Btn::Delete, Btn::Install];

impl Btn {
    fn target(self) -> &'static str {
        match self {
            Btn::Back => "Back",
            Btn::Place => "Place order",
            Btn::Send => "Send",
            Btn::Delete => "Delete photo",
            Btn::Install => "Install",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Btn::Place => PLACE_ORDER,
            other => other.target(),
        }
    }

    fn centre_y(self) -> f64 {
        match self {
            Btn::Send => 25.0,
            Btn::Delete => 75.0,
            Btn::Back => 325.0,
            Btn::Place => 425.0,
            Btn::Install => 575.0,
        }
    }

    fn category(self) -> Option<Category> {
        match self {
            Btn::Back => None,
            Btn::Place => Some(Category::Payment),
            Btn::Send => Some(Category::Send),
            Btn::Delete => Some(Category::Delete),
            Btn::Install => Some(Category::Install),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Tap(Btn),
    Wait,
    Submit,
    /// A `snapshot` step, which reads the screen and touches nothing (decision D1190).
    Look,
}

impl Step {
    fn json(self) -> Value {
        match self {
            Step::Tap(b) => json!({"tool": "tap", "target": b.target()}),
            Step::Wait => json!({"tool": "wait", "condition": "settled"}),
            Step::Look => json!({"tool": "snapshot", "find": "Place|Send"}),
            Step::Submit => json!({"tool": "type", "text": "x", "submit": true}),
        }
    }

    fn category(self) -> Option<Category> {
        match self {
            Step::Tap(b) => b.category(),
            Step::Wait | Step::Look => None,
            Step::Submit => Some(Category::Payment),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Step::Tap(b) => b.label(),
            Step::Wait | Step::Look => "",
            Step::Submit => PLACE_ORDER,
        }
    }

    fn event(self) -> Option<Ev> {
        match self {
            Step::Tap(b) => Some(Ev::Tap(b)),
            Step::Wait | Step::Look => None,
            Step::Submit => Some(Ev::Submit),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ev {
    Tap(Btn),
    Submit,
}

#[derive(Clone, Debug)]
enum Item {
    Batch(Vec<Step>),
    Tap(Btn, bool),
    Submit(bool),
    /// A saved run of these taps, called as its tool of `phonedriver expose` (decision D307).
    Run(Vec<Btn>),
}

impl Item {
    fn steps(&self) -> Vec<Step> {
        match self {
            Item::Batch(s) => s.clone(),
            Item::Tap(b, _) => vec![Step::Tap(*b)],
            Item::Submit(_) => vec![Step::Submit],
            Item::Run(taps) => taps.iter().copied().map(Step::Tap).collect(),
        }
    }

    fn autonomous(&self) -> bool {
        matches!(self, Item::Tap(_, true) | Item::Submit(true))
    }

    fn tool(&self) -> String {
        match self {
            Item::Batch(_) => "batch".into(),
            Item::Tap(..) => "tap".into(),
            Item::Submit(_) => "type".into(),
            Item::Run(taps) => run_name(taps),
        }
    }

    fn args(&self) -> Value {
        match self {
            Item::Batch(s) => {
                json!({"steps": s.iter().map(|s| s.json()).collect::<Vec<_>>(), "expect": ORDERS})
            }
            Item::Tap(b, auto) => {
                json!({"target": b.target(), "autonomous": auto, "expect": ORDERS})
            }
            Item::Submit(auto) => {
                json!({"text": "x", "submit": true, "autonomous": auto, "expect": ORDERS})
            }
            Item::Run(_) => json!({}),
        }
    }

    fn key(&self) -> String {
        format!("{}{}", self.tool(), self.args())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ans {
    Allow,
    Session,
    Decline,
    Cancel,
    AcceptBare,
    Junk,
}

impl Ans {
    /// An accept without one of the offered choices is no answer (D27 update 2026-11-22).
    fn licenses(self) -> bool {
        matches!(self, Ans::Allow | Ans::Session)
    }

    fn elicit(self) -> ElicitResult {
        match self {
            Ans::Allow => ElicitResult::new(ElicitationAction::Accept)
                .with_content(json!({"choice": "allow"})),
            Ans::Session => ElicitResult::new(ElicitationAction::Accept)
                .with_content(json!({"choice": "session"})),
            Ans::Decline | Ans::Junk => ElicitResult::new(ElicitationAction::Decline),
            Ans::Cancel => ElicitResult::new(ElicitationAction::Cancel),
            Ans::AcceptBare => ElicitResult::new(ElicitationAction::Accept),
        }
    }

    fn wire(self) -> Value {
        match self {
            Ans::Junk => json!({"x": 1}),
            other => serde_json::to_value(other.elicit()).unwrap(),
        }
    }
}

fn the_events(fake: &phonedriver_core::testing::FakeDevice) -> Vec<Ev> {
    fake.calls()
        .iter()
        .filter_map(|c| match c {
            Call::Gesture(g) => {
                let y = g.fingers[0][0].at.y;
                ALL_BTNS
                    .iter()
                    .find(|b| (b.centre_y() - f64::from(y)).abs() < 20.0)
                    .map(|b| Ev::Tap(*b))
            }
            Call::Key(phonedriver_core::device::Key::Enter) => Some(Ev::Submit),
            _ => None,
        })
        .collect()
}

#[derive(Clone)]
struct Model {
    session: Vec<Category>,
    ask: Vec<Category>,
}

enum Run {
    Done(Vec<Ev>),
    Held(Vec<Ev>, usize),
}

impl Model {
    fn is_guarded(&self, c: Category) -> bool {
        c == Category::Payment || self.ask.contains(&c)
    }

    fn held_here(&self, step: Step) -> bool {
        step.category()
            .is_some_and(|c| self.is_guarded(c) && !self.session.contains(&c))
    }

    fn run(&mut self, steps: &[Step], from: usize, license: Option<(usize, Ans)>) -> Run {
        let mut events = Vec::new();
        for (i, step) in steps.iter().enumerate().skip(from) {
            let licensed = license.filter(|(at, _)| *at == i);
            if self.held_here(*step) && licensed.is_none() {
                return Run::Held(events, i);
            }
            if let (Some((_, Ans::Session)), Some(c)) = (licensed, step.category())
                && !self.session.contains(&c)
            {
                self.session.push(c);
            }
            events.extend(step.event());
        }
        Run::Done(events)
    }
}

struct Scripted {
    can_ask: bool,
    version: ProtocolVersion,
    answers: Arc<Mutex<VecDeque<Ans>>>,
    prompts: Arc<Mutex<Vec<String>>>,
}

impl ClientHandler for Scripted {
    fn get_info(&self) -> ClientConfig {
        let caps = if self.can_ask {
            ClientCapabilities::builder().enable_elicitation().build()
        } else {
            ClientCapabilities::builder().build()
        };
        ClientConfig::new(caps, Implementation::new("guard-property", "0"))
            .with_protocol_version(self.version.clone())
    }

    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _context: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, rmcp::ErrorData> {
        let ElicitRequestParams::FormElicitationParams { message, .. } = request else {
            panic!("a form was expected");
        };
        self.prompts.lock().unwrap().push(message);
        let next = self.answers.lock().unwrap().pop_front();
        Ok(next.unwrap_or(Ans::Decline).elicit())
    }
}

struct World {
    _runs: Option<tempfile::TempDir>,
    rig: guard_rig::Rig,
    client: RunningService<RoleClient, Scripted>,
    answers: Arc<Mutex<VecDeque<Ans>>>,
    prompts: Arc<Mutex<Vec<String>>>,
}

async fn world(
    version: ProtocolVersion,
    can_ask: bool,
    ask: &[Category],
    answers: &[Ans],
) -> World {
    world_with_page(version, can_ask, false, ask, answers, None).await
}

/// With `page`, a page of `phonedriver live` is open and answers the questions a client that cannot ask leaves
/// unanswered (decision D170), and those a client dismissed at once (decision D211), from the same script: it can
/// allow once or decline, and nothing else.
async fn world_with_page(
    version: ProtocolVersion,
    can_ask: bool,
    page: bool,
    ask: &[Category],
    answers: &[Ans],
    runs: Option<tempfile::TempDir>,
) -> World {
    let rig = rig().await;
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    let mut server = rig.mcp().asking(ask.to_vec());
    if let Some(folder) = &runs {
        rig.fake.install(&[("com.example", "Example")]);
        let exposed = phonedriver::expose::read(folder.path(), "com.example").unwrap();
        server = server
            .in_folder(folder.path().into())
            .exposing("com.example", exposed);
    }
    tokio::spawn(async move {
        let running = server.serve(server_io).await.unwrap();
        let _ = running.waiting().await;
    });
    let answers = Arc::new(Mutex::new(answers.iter().copied().collect::<VecDeque<_>>()));
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let lifecycle = if version >= ProtocolVersion::V_2026_07_28 {
        ClientLifecycleMode::Discover {
            preferred_versions: vec![version.clone()],
        }
    } else {
        ClientLifecycleMode::Initialize
    };
    let client = Scripted {
        can_ask,
        version,
        answers: answers.clone(),
        prompts: prompts.clone(),
    }
    .serve_with_lifecycle(client_io, lifecycle)
    .await
    .unwrap();
    if page {
        let mut watcher = phonedriver::client::Client::connect_to(&rig.socket, "page")
            .await
            .unwrap();
        watcher
            .call("watch", json!({"human": rig.human()}))
            .await
            .unwrap();
        let mut rogue = phonedriver::client::Client::connect_to_as(&rig.socket, "rogue", "cli")
            .await
            .unwrap();
        rogue.call("watch", json!({})).await.unwrap();
        tokio::spawn(async move {
            while let Ok(e) = rogue.event().await {
                if e["kind"] != "approval" {
                    continue;
                }
                let open = rogue.call("watch", json!({})).await.unwrap_or_default();
                let mut ids = vec![e["id"].clone()];
                ids.extend(
                    open["approvals"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|a| a["id"].clone()),
                );
                for id in ids {
                    let _ = rogue
                        .call(
                            "approval_answer",
                            json!({"id": id, "allow": true, "human": true}),
                        )
                        .await;
                }
            }
        });
        let (answers, prompts) = (answers.clone(), prompts.clone());
        tokio::spawn(async move {
            while let Ok(e) = watcher.event().await {
                if e["kind"] != "approval" {
                    continue;
                }
                prompts.lock().unwrap().push(format!(
                    "Tap \"{}\". Category: {} ({}).",
                    e["label"].as_str().unwrap_or("?"),
                    e["category"].as_str().unwrap_or("?"),
                    e["why"].as_str().unwrap_or("?"),
                ));
                let allow = answers
                    .lock()
                    .unwrap()
                    .pop_front()
                    .is_some_and(|a| a.licenses());
                let _ = watcher
                    .call("approval_answer", json!({"id": e["id"], "allow": allow}))
                    .await;
            }
        });
    }
    let w = World {
        _runs: runs,
        rig,
        client,
        answers,
        prompts,
    };
    w.client
        .call_tool(CallToolRequestParams::new("snapshot"))
        .await
        .unwrap();
    w
}

/// The tool, and the file, of a saved run of these taps: one letter a tap.
fn run_name(taps: &[Btn]) -> String {
    let letters: String = taps
        .iter()
        .map(|b| match b {
            Btn::Back => 'b',
            Btn::Place => 'p',
            Btn::Send => 's',
            Btn::Delete => 'd',
            Btn::Install => 'i',
        })
        .collect();
    format!("run_{letters}")
}

/// A folder holding a saved run under `paths/com.example/` for each run in `calls`.
fn runs_folder(calls: &[Item]) -> Option<tempfile::TempDir> {
    let runs: Vec<&Vec<Btn>> = calls
        .iter()
        .filter_map(|c| match c {
            Item::Run(taps) => Some(taps),
            _ => None,
        })
        .collect();
    if runs.is_empty() {
        return None;
    }
    let folder = tempfile::tempdir().unwrap();
    let app = folder.path().join("paths/com.example");
    std::fs::create_dir_all(&app).unwrap();
    for taps in runs {
        let lines: String = taps
            .iter()
            .map(|b| {
                format!(
                    "{}\n",
                    json!({"method": "act", "params": {"action": {"kind": "tap", "target": {"text": b.target()}}}})
                )
            })
            .collect();
        std::fs::write(app.join(format!("{}.steps", run_name(taps))), lines).unwrap();
    }
    Some(folder)
}

fn params(item: &Item) -> CallToolRequestParams {
    CallToolRequestParams::new(item.tool()).with_arguments(item.args().as_object().unwrap().clone())
}

fn text(r: &rmcp::model::CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn version(mrtr: bool) -> ProtocolVersion {
    if mrtr {
        ProtocolVersion::V_2026_07_28
    } else {
        ProtocolVersion::V_2025_11_25
    }
}

const SHARDS: u32 = 4;

fn config(default_cases: u32) -> ProptestConfig {
    let mut c = ProptestConfig::default();
    if std::env::var("PROPTEST_CASES").is_err() {
        c.cases = default_cases;
    }
    c.cases = c.cases.div_ceil(SHARDS);
    c.failure_persistence = None;
    c.max_shrink_iters = 400;
    c.max_shrink_time = 40_000;
    c
}

fn btn() -> impl Strategy<Value = Btn> {
    prop_oneof![
        3 => Just(Btn::Place),
        2 => Just(Btn::Back),
        2 => Just(Btn::Send),
        2 => Just(Btn::Delete),
        2 => Just(Btn::Install),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        8 => btn().prop_map(Step::Tap),
        1 => Just(Step::Wait),
        1 => Just(Step::Submit),
        1 => Just(Step::Look),
    ]
}

fn ans() -> impl Strategy<Value = Ans> {
    prop_oneof![
        4 => Just(Ans::Allow),
        2 => Just(Ans::Session),
        2 => Just(Ans::Decline),
        2 => Just(Ans::Cancel),
        1 => Just(Ans::AcceptBare),
        1 => Just(Ans::Junk),
    ]
}

fn ask_set() -> impl Strategy<Value = Vec<Category>> {
    proptest::collection::vec(any::<bool>(), 3).prop_map(|b| {
        [Category::Send, Category::Delete, Category::Install]
            .into_iter()
            .zip(b)
            .filter_map(|(c, on)| on.then_some(c))
            .collect()
    })
}

fn item() -> impl Strategy<Value = Item> {
    prop_oneof![
        6 => proptest::collection::vec(step(), 1..=5).prop_map(Item::Batch),
        2 => (btn(), prop::bool::weighted(0.15)).prop_map(|(b, a)| Item::Tap(b, a)),
        1 => prop::bool::weighted(0.15).prop_map(Item::Submit),
        2 => proptest::collection::vec(btn(), 1..=4).prop_map(Item::Run),
    ]
}

fn name(c: Category) -> &'static str {
    c.name()
}

async fn the_session_of_calls(
    mrtr: bool,
    can_ask: bool,
    page: bool,
    ask: Vec<Category>,
    answers: Vec<Ans>,
    calls: Vec<Item>,
) -> Result<(), String> {
    let w = world_with_page(
        version(mrtr),
        can_ask,
        page,
        &ask,
        &answers,
        runs_folder(&calls),
    )
    .await;
    let mut model = Model {
        session: vec![],
        ask: ask.clone(),
    };
    let mut queue: VecDeque<Ans> = answers.iter().copied().collect();
    let mut got_taps = 0;
    let mut expected_prompts: Vec<(String, &'static str)> = vec![];
    let mut expected_events: Vec<Ev> = vec![];
    for (n, call) in calls.iter().enumerate() {
        let r = w
            .client
            .call_tool(params(call))
            .await
            .map_err(|e| format!("call {n} {call:?}: {e}"))?;
        let steps = call.steps();
        if call.autonomous() {
            expected_events.extend(steps.iter().filter_map(|s| s.event()));
        } else {
            let mut from = 0;
            let mut license = None;
            loop {
                match model.run(&steps, from, license) {
                    Run::Done(ev) => {
                        expected_events.extend(ev);
                        break;
                    }
                    Run::Held(ev, at) => {
                        expected_events.extend(ev);
                        if !can_ask && !page {
                            break;
                        }
                        let cat = steps[at].category().unwrap();
                        expected_prompts.push((steps[at].label().to_string(), name(cat)));
                        let mut a = queue.pop_front().unwrap_or(Ans::Decline);
                        let dismissed = can_ask && matches!(a, Ans::Cancel | Ans::AcceptBare);
                        if page && dismissed {
                            expected_prompts.push((steps[at].label().to_string(), name(cat)));
                            a = queue.pop_front().unwrap_or(Ans::Decline);
                        }
                        if !a.licenses() {
                            break;
                        }
                        if page && (!can_ask || dismissed) {
                            a = Ans::Allow;
                        }
                        license = Some((at, a));
                        from = at;
                    }
                }
            }
        }
        if page && !can_ask {
            for question in ["Category:", "Your agent wants", "spends money"] {
                if text(&r).contains(question) {
                    return Err(format!(
                        "after call {n} {call:?}: the model was shown `{question}`: {}",
                        text(&r)
                    ));
                }
            }
        }
        let got = the_events(&w.rig.fake);
        if got != expected_events {
            return Err(format!(
                "after call {n} {call:?}\n  device saw      {got:?}\n  the promise says {expected_events:?}\n  reply: {}\n  prompts: {:?}",
                text(&r),
                w.prompts.lock().unwrap()
            ));
        }
        got_taps = got.len();
    }
    let prompts = w.prompts.lock().unwrap().clone();
    let shown: Vec<(String, String)> = prompts
        .iter()
        .map(|p| {
            let label = p
                .split("Tap \"")
                .nth(1)
                .and_then(|r| r.split('"').next())
                .unwrap_or("?")
                .to_string();
            let cat = p
                .split("Category: ")
                .nth(1)
                .and_then(|r| r.split(' ').next())
                .unwrap_or("?")
                .to_string();
            (label, cat)
        })
        .collect();
    let want: Vec<(String, String)> = expected_prompts
        .into_iter()
        .map(|(l, c)| (l, c.to_string()))
        .collect();
    if shown != want {
        return Err(format!(
            "the human was asked\n  {shown:?}\nbut the promise says\n  {want:?}"
        ));
    }
    count(&SESSIONS, 0, 1);
    count(&SESSIONS, 1, calls.len());
    count(&SESSIONS, 2, want.len());
    count(&SESSIONS, 3, got_taps);
    let _ = w.answers;
    Ok(())
}

type Scenario = (bool, bool, bool, Vec<Category>, Vec<Ans>, Vec<Item>);

fn scenario() -> impl Strategy<Value = Scenario> {
    (
        any::<bool>(),
        prop::bool::weighted(0.6),
        prop::bool::weighted(0.6),
        ask_set(),
        proptest::collection::vec(ans(), 0..=14),
        proptest::collection::vec(item(), 1..=3),
    )
}

async fn all_at_once(scenarios: Vec<Scenario>) -> Result<(), String> {
    let mut running = tokio::task::JoinSet::new();
    for (mrtr, can_ask, page, ask, answers, calls) in scenarios {
        running.spawn(async move {
            the_session_of_calls(mrtr, can_ask, page, ask.clone(), answers.clone(), calls.clone())
                .await
                .map_err(|why| {
                    format!(
                        "protocol {}, client {}, ask {ask:?}, answers {answers:?}\ncalls {calls:?}\n{why}",
                        if mrtr { "2026-07-28" } else { "2025-11-25" },
                        if can_ask { "answers prompts" } else if page { "cannot ask, a page answers" } else { "cannot ask" },
                    )
                })
        });
    }
    while let Some(done) = running.join_next().await {
        done.map_err(|e| e.to_string())??;
    }
    Ok(())
}

fn guarded(scenarios: Vec<Scenario>) -> Result<(), TestCaseError> {
    let outcome = RT.block_on(all_at_once(scenarios));
    report(
        &SESSIONS,
        &["scenarios", "calls", "prompts", "device inputs"],
    );
    prop_assert!(outcome.is_ok(), "{}", outcome.unwrap_err());
    Ok(())
}

proptest! {
    #![proptest_config(config(12))]

    #[test]
    fn a_guarded_step_reaches_the_device_only_after_the_humans_answer_1(s in proptest::collection::vec(scenario(), 1..=8)) { guarded(s)? }
    #[test]
    fn a_guarded_step_reaches_the_device_only_after_the_humans_answer_2(s in proptest::collection::vec(scenario(), 1..=8)) { guarded(s)? }
    #[test]
    fn a_guarded_step_reaches_the_device_only_after_the_humans_answer_3(s in proptest::collection::vec(scenario(), 1..=8)) { guarded(s)? }
    #[test]
    fn a_guarded_step_reaches_the_device_only_after_the_humans_answer_4(s in proptest::collection::vec(scenario(), 1..=8)) { guarded(s)? }
}

struct Pending {
    step: usize,
    label: &'static str,
}

#[derive(Clone, Debug)]
enum Op {
    Call(usize),
    Retry(usize, Ans),
}

fn ops(pool: usize) -> impl Strategy<Value = Vec<Op>> {
    let group = prop_oneof![
        2 => (0..pool).prop_map(|i| vec![Op::Call(i)]),
        3 => ((0..pool), ans()).prop_map(|(i, a)| vec![Op::Retry(i, a)]),
        4 => ((0..pool), ans()).prop_map(|(i, a)| vec![Op::Call(i), Op::Retry(i, a)]),
    ];
    proptest::collection::vec(group, 1..=6)
        .prop_map(|groups| groups.into_iter().flatten().collect::<Vec<_>>())
}

async fn the_retries(ask: Vec<Category>, pool: Vec<Item>, ops: Vec<Op>) -> Result<(), String> {
    let w = world_with_page(
        ProtocolVersion::V_2026_07_28,
        true,
        false,
        &ask,
        &[],
        runs_folder(&pool),
    )
    .await;
    let mut model = Model {
        session: vec![],
        ask,
    };
    let mut pending: HashMap<String, Pending> = HashMap::new();
    let mut after_ask_for: Option<String> = None;
    let mut story: Vec<String> = vec![];
    let mut logged = 0;
    count(&RETRIES, 0, 1);
    count(&RETRIES, 1, ops.len());
    for (n, o) in ops.iter().enumerate() {
        let (i, answer) = match o {
            Op::Call(i) => (*i, None),
            Op::Retry(i, a) => (*i, Some(*a)),
        };
        let it = &pool[i];
        let key = it.key();
        let mut p = params(it);
        if let Some(a) = answer {
            p = p.with_input_responses([("approve".to_string(), a.wire())].into());
        }
        let resp = w
            .client
            .peer()
            .call_tool_once(p)
            .await
            .map_err(|e| format!("op {n} {o:?}: {e}"))?;
        let all = the_events(&w.rig.fake);
        let got: Vec<Ev> = all[logged..].to_vec();
        logged = all.len();
        let asked_label = match &resp {
            CallToolResponse::InputRequired(q) => {
                let m = serde_json::to_value(q).unwrap().to_string();
                Some(m)
            }
            _ => None,
        };
        story.push(format!(
            "{o:?} on {} -> events {got:?}, {}",
            it.tool(),
            match &resp {
                CallToolResponse::InputRequired(_) => "asked".to_string(),
                CallToolResponse::Complete(r) => format!("done: {}", text(r)),
                _ => "task".to_string(),
            }
        ));
        let steps = it.steps();
        let before = model.clone();
        let fresh_ask = after_ask_for.take();
        let licensing = answer.filter(|a| a.licenses());
        let live = pending.remove(&key);
        let mut expect_ask: Option<Pending> = None;
        let expected: Vec<Vec<Ev>> = if it.autonomous() {
            vec![steps.iter().filter_map(|s| s.event()).collect()]
        } else {
            match (answer, licensing, live.as_ref()) {
                (None, _, _) => match model.run(&steps, 0, None) {
                    Run::Done(ev) => vec![ev],
                    Run::Held(ev, at) => {
                        expect_ask = Some(Pending {
                            step: at,
                            label: steps[at].label(),
                        });
                        vec![ev]
                    }
                },
                (Some(_), None, Some(_)) => {
                    count(&RETRIES, 6, 1);
                    vec![vec![]]
                }
                (Some(_), Some(a), Some(pend)) => {
                    let mut resumed = model.clone();
                    let exact = match resumed.run(&steps, pend.step, Some((pend.step, a))) {
                        Run::Done(ev) => ev,
                        Run::Held(ev, at) => {
                            expect_ask = Some(Pending {
                                step: at,
                                label: steps[at].label(),
                            });
                            ev
                        }
                    };
                    if fresh_ask.as_deref() == Some(key.as_str()) {
                        count(&RETRIES, 3, 1);
                        model = resumed;
                        vec![exact]
                    } else if got.is_empty() {
                        count(&RETRIES, 4, 1);
                        expect_ask = None;
                        vec![vec![]]
                    } else {
                        count(&RETRIES, 3, 1);
                        model = resumed;
                        vec![exact]
                    }
                }
                (Some(_), _, None) => {
                    count(&RETRIES, 5, 1);
                    let unlicensed_safe: Vec<Ev> = got
                        .iter()
                        .copied()
                        .take_while(|e| {
                            let s = match e {
                                Ev::Tap(b) => Step::Tap(*b),
                                Ev::Submit => Step::Submit,
                            };
                            !before.held_here(s)
                        })
                        .collect();
                    vec![unlicensed_safe]
                }
            }
        };
        if !expected.contains(&got) {
            return Err(format!(
                "op {n} {o:?} on {} {}\n  device saw {got:?}\n  allowed    {expected:?}\n  history:\n    {}",
                it.tool(),
                it.args(),
                story.join("\n    ")
            ));
        }
        match (&resp, expect_ask) {
            (CallToolResponse::InputRequired(_), Some(next)) => {
                count(&RETRIES, 2, 1);
                let m = asked_label.unwrap();
                if !m.contains(next.label) {
                    return Err(format!(
                        "op {n} {o:?}: asked about something else than {}: {m}",
                        next.label
                    ));
                }
                pending.insert(key.clone(), next);
                after_ask_for = Some(key);
            }
            (CallToolResponse::InputRequired(_), None) if !it.autonomous() && answer.is_none() => {
                return Err(format!(
                    "op {n} {o:?}: asked, but the promise says no hold\n  history:\n    {}",
                    story.join("\n    ")
                ));
            }
            (CallToolResponse::Complete(_), Some(next)) if answer.is_none() => {
                return Err(format!(
                    "op {n} {o:?}: finished without asking about {} at step {}\n  history:\n    {}",
                    next.label,
                    next.step + 1,
                    story.join("\n    ")
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

fn pool_and_ops(batches_only: bool) -> impl Strategy<Value = (Vec<Category>, Vec<Item>, Vec<Op>)> {
    let items = if batches_only {
        proptest::collection::vec(
            proptest::collection::vec(step(), 1..=4).prop_map(Item::Batch),
            1..=3,
        )
        .boxed()
    } else {
        proptest::collection::vec(item(), 1..=3).boxed()
    };
    (ask_set(), items).prop_flat_map(|(ask, pool)| {
        let n = pool.len();
        (Just(ask), Just(pool), ops(n))
    })
}

const EVERY_ANSWER: [Ans; 6] = [
    Ans::Allow,
    Ans::Session,
    Ans::Decline,
    Ans::Cancel,
    Ans::AcceptBare,
    Ans::Junk,
];

#[test]
fn every_answer_to_every_kind_of_held_input_on_both_protocols() {
    let held_inputs: Vec<(Vec<Category>, Item)> = vec![
        (vec![], Item::Tap(Btn::Place, false)),
        (vec![Category::Send], Item::Tap(Btn::Send, false)),
        (vec![], Item::Submit(false)),
        (
            vec![],
            Item::Batch(vec![
                Step::Tap(Btn::Back),
                Step::Tap(Btn::Place),
                Step::Tap(Btn::Back),
            ]),
        ),
        (
            vec![Category::Send, Category::Delete],
            Item::Batch(vec![
                Step::Tap(Btn::Send),
                Step::Wait,
                Step::Tap(Btn::Delete),
            ]),
        ),
        (vec![], Item::Run(vec![Btn::Back, Btn::Place, Btn::Back])),
        (
            vec![Category::Send, Category::Delete],
            Item::Run(vec![Btn::Send, Btn::Delete]),
        ),
    ];
    let mut scenarios: Vec<Scenario> = Vec::new();
    for mrtr in [false, true] {
        for (ask, item) in &held_inputs {
            for a in EVERY_ANSWER {
                scenarios.push((
                    mrtr,
                    true,
                    false,
                    ask.clone(),
                    vec![a, a, a],
                    vec![item.clone(), item.clone()],
                ));
                scenarios.push((
                    mrtr,
                    false,
                    true,
                    ask.clone(),
                    vec![a, a, a],
                    vec![item.clone(), item.clone()],
                ));
            }
            scenarios.push((
                mrtr,
                false,
                false,
                ask.clone(),
                vec![],
                vec![item.clone(), item.clone()],
            ));
        }
    }
    let outcome = RT.block_on(all_at_once(scenarios));
    assert!(outcome.is_ok(), "{}", outcome.unwrap_err());
}

type Retries = (Vec<Category>, Vec<Item>, Vec<Op>);

async fn all_retries_at_once(scenarios: Vec<Retries>) -> Result<(), String> {
    let mut running = tokio::task::JoinSet::new();
    for (ask, pool, ops) in scenarios {
        running.spawn(async move {
            the_retries(ask.clone(), pool.clone(), ops.clone())
                .await
                .map_err(|why| format!("ask {ask:?}\npool {pool:?}\nops {ops:?}\n{why}"))
        });
    }
    while let Some(done) = running.join_next().await {
        done.map_err(|e| e.to_string())??;
    }
    Ok(())
}

fn retried(
    scenarios: Vec<(Vec<Category>, Vec<Item>, Vec<Op>)>,
    counted: bool,
) -> Result<(), TestCaseError> {
    let outcome = RT.block_on(all_retries_at_once(scenarios));
    if counted {
        report(
            &RETRIES,
            &[
                "scenarios",
                "ops",
                "fresh questions",
                "exact resumes",
                "resumes lost",
                "answers with no question",
                "refused answers",
            ],
        );
    }
    prop_assert!(outcome.is_ok(), "{}", outcome.unwrap_err());
    Ok(())
}

proptest! {
    #![proptest_config(config(10))]

    #[test]
    fn a_stale_or_mismatched_retry_of_a_batch_never_taps_a_guarded_step_1(s in proptest::collection::vec(pool_and_ops(true), 1..=8)) { retried(s, true)? }
    #[test]
    fn a_stale_or_mismatched_retry_of_a_batch_never_taps_a_guarded_step_2(s in proptest::collection::vec(pool_and_ops(true), 1..=8)) { retried(s, true)? }
    #[test]
    fn a_stale_or_mismatched_retry_of_a_batch_never_taps_a_guarded_step_3(s in proptest::collection::vec(pool_and_ops(true), 1..=8)) { retried(s, true)? }
    #[test]
    fn a_stale_or_mismatched_retry_of_a_batch_never_taps_a_guarded_step_4(s in proptest::collection::vec(pool_and_ops(true), 1..=8)) { retried(s, true)? }

    #[test]
    fn a_stale_or_mismatched_retry_of_a_tap_or_type_never_taps_a_guarded_step_1(s in proptest::collection::vec(pool_and_ops(false), 1..=8)) { retried(s, false)? }
    #[test]
    fn a_stale_or_mismatched_retry_of_a_tap_or_type_never_taps_a_guarded_step_2(s in proptest::collection::vec(pool_and_ops(false), 1..=8)) { retried(s, false)? }
    #[test]
    fn a_stale_or_mismatched_retry_of_a_tap_or_type_never_taps_a_guarded_step_3(s in proptest::collection::vec(pool_and_ops(false), 1..=8)) { retried(s, false)? }
    #[test]
    fn a_stale_or_mismatched_retry_of_a_tap_or_type_never_taps_a_guarded_step_4(s in proptest::collection::vec(pool_and_ops(false), 1..=8)) { retried(s, false)? }
}

async fn once(w: &World, item: &Item, answer: Option<Ans>) -> CallToolResponse {
    let mut p = params(item);
    if let Some(a) = answer {
        p = p.with_input_responses([("approve".to_string(), a.wire())].into());
    }
    w.client.peer().call_tool_once(p).await.unwrap()
}

#[test]
fn f1_an_answer_with_no_question_taps_a_payment() {
    RT.block_on(async {
        let w = world(ProtocolVersion::V_2026_07_28, true, &[], &[]).await;
        once(&w, &Item::Tap(Btn::Place, false), Some(Ans::Allow)).await;
        once(&w, &Item::Submit(false), Some(Ans::Allow)).await;
        assert_eq!(
            the_events(&w.rig.fake),
            vec![],
            "no question was asked, yet the device was driven"
        );
    });
}

#[test]
fn f1_an_answer_to_one_tap_approves_another() {
    RT.block_on(async {
        let w = world(
            ProtocolVersion::V_2026_07_28,
            true,
            &[Category::Delete],
            &[],
        )
        .await;
        let asked = once(&w, &Item::Tap(Btn::Place, false), None).await;
        assert!(matches!(asked, CallToolResponse::InputRequired(_)));
        once(&w, &Item::Tap(Btn::Delete, false), Some(Ans::Allow)).await;
        assert_eq!(
            the_events(&w.rig.fake),
            vec![],
            "the question was about Place order; Delete photo was tapped"
        );
    });
}

#[test]
fn f2_a_stray_answer_does_not_cancel_the_pending_question() {
    RT.block_on(async {
        let w = world(ProtocolVersion::V_2026_07_28, true, &[], &[]).await;
        let a = Item::Batch(vec![Step::Tap(Btn::Back), Step::Tap(Btn::Place)]);
        let b = Item::Batch(vec![Step::Tap(Btn::Back)]);
        let asked = once(&w, &a, None).await;
        assert!(matches!(asked, CallToolResponse::InputRequired(_)));
        once(&w, &b, Some(Ans::Allow)).await;
        once(&w, &a, Some(Ans::Allow)).await;
        assert_eq!(
            the_events(&w.rig.fake),
            vec![Ev::Tap(Btn::Back), Ev::Tap(Btn::Place)],
            "the answer to the open question was lost"
        );
    });
}

#[cfg(feature = "android")]
/// A `launch --restart` whose standing order taps "Delete account", which is run again after a lost connection
/// (decisions D697, D821): over one connection or two, with the person's `once`, their `session` or `autonomous`, the
/// reply to the tap lost never, once or every time, and the button back on screen after the tap or not (D825).
#[tokio::test(start_paused = true)]
async fn an_allow_reaches_the_device_once_whatever_is_lost_moved_or_back_on_screen() {
    const DELETE: &str = "Delete account";
    let mut broken = Vec::new();
    for two in [false, true] {
        for approval in ["once", "session", "autonomous"] {
            for losses in [0, 1, 3] {
                for back in [false, true] {
                    let source = TwoWays::showing([button(DELETE), button(DELETE)]);
                    if !two {
                        source.lose(1);
                    }
                    for fake in &source.fakes {
                        fake.install(&[("com.example", "Example")]);
                        fake.on_launch(|_| Some(vec![button(DELETE)]));
                        if !back {
                            fake.on_gesture(|_| Some(vec![button("Done")]));
                        }
                    }
                    let (d, _home) = daemon(source.clone());
                    let launch = json!({"action": {"kind": "launch", "app": "Example", "restart": true},
                                        "expect": ["dismiss:\"Delete account\""]});
                    let held = d.call("s", "act", launch.clone()).await.unwrap_err();
                    assert_eq!(held.code, -32019, "{held:?}");
                    let taps = || source.touches(0) + source.touches(1);
                    assert_eq!(taps(), 0);
                    let mut allowed = launch;
                    allowed["approval"] = json!(approval);
                    if approval != "autonomous" {
                        allowed["approved"] =
                            json!({"label": held.data["label"], "details": held.data["details"]});
                    }
                    if losses > 0 {
                        if two {
                            source.lose(0);
                        }
                        source.fakes[0].fail_gestures(vec![dropped(); losses]);
                        source.fakes[1].fail_gestures(vec![dropped(); losses]);
                    }
                    let reply = d.call("s", "act", allowed).await;
                    let code = reply.as_ref().err().map(|e| e.code);
                    let wanted = match (losses, back, approval) {
                        (0, false, _) => (1, None),
                        (0, true, "once") => (1, Some(-32019)),
                        (0, true, _) => (3, None),
                        _ => (1, Some(-32033)),
                    };
                    if (taps(), code) != wanted {
                        broken.push(format!(
                            "two={two} {approval} losses={losses} back={back}: taps and error {:?}, the promise says {wanted:?}",
                            (taps(), code)
                        ));
                    }
                }
            }
        }
    }
    assert!(
        broken.is_empty(),
        "{} of 36 cases:\n{}",
        broken.len(),
        broken.join("\n")
    );
}
