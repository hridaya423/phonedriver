use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::trace::TraceOptions;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device, DeviceCore};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::scope::AppScope;
use phonedriver_core::sight::{Made, Sight};
use phonedriver_core::testing::{Call, FakeDevice, FakeSight};
use serde_json::{Value, json};

const BUILT_IN: &str = "/home/someone-made-up/src/shop";

struct One(Arc<FakeDevice>);

#[async_trait]
impl DeviceSource for One {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: "android:fake".into(),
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

/// A Flutter screen as the testbed's debug build shows it: two buttons with semantics identifiers, an icon button
/// with only an identifier, a note, and two rows whose "Open" buttons one line of code makes.
fn screen(package: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.Button","desc":"Elevated","id":"b1","b":[0,100,360,148],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","id":"icon_star","b":[0,160,48,208],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"android.view.View","desc":"Total","b":[0,220,360,240],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.Button","desc":"Open","b":[0,300,100,348],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","desc":"Open","b":[0,360,100,408],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","desc":"Pay","b":[0,420,360,468],"f":"vVe","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn made(widget: &str, line: u32, parent: Option<usize>) -> Made {
    Made {
        widget: widget.into(),
        file: "lib/main.dart".into(),
        line,
        column: 11,
        parent,
        ..Made::default()
    }
}

fn sight() -> Sight {
    let text = |line, parent, t: &str| Made {
        text: Some(t.into()),
        ..made("Text", line, Some(parent))
    };
    let sem = |id: &str| Made {
        identifier: Some(id.into()),
        ..made("Semantics", 105, Some(0))
    };
    Sight {
        framework: "Flutter debug build".into(),
        note: None,
        drawn: None,
        root: BUILT_IN.into(),
        made: vec![
            made("ListView", 113, None),
            sem("b1"),
            made("ElevatedButton", 118, Some(1)),
            text(121, 2, "Elevated"),
            sem("icon_star"),
            made("IconButton", 165, Some(4)),
            text(172, 0, "Total"),
            made("TextButton", 340, Some(0)),
            text(342, 7, "Open"),
            made("TextButton", 340, Some(0)),
            text(342, 9, "Open"),
            text(400, 0, "Pay"),
            text(410, 0, "Pay"),
        ],
    }
}

fn setup(package: &str, scope: Option<&str>) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    setup_on(screen(package), scope)
}

/// A screen of `n` buttons stacked on one box.
fn crowd(package: &str, n: usize) -> RawTree {
    let buttons: String = (0..n)
        .map(|i| {
            format!(
                r#",{{"p":0,"w":1,"cls":"android.widget.Button","desc":"Pay {i}","b":[0,420,360,468],"f":"vVe","a":["tap"]}}"#
            )
        })
        .collect();
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}}{buttons}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn setup_on(
    tree: RawTree,
    scope: Option<&str>,
) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![tree]).lacking(Capabilities::FRAMES));
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::start(
        Arc::new(One(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
        TraceOptions {
            full: true,
            screens: false,
        },
        Vec::new(),
        phonedriver::daemon::policy::Policy::default(),
        scope.map(|s| AppScope::parse(s).unwrap().unwrap()),
    );
    (d, fake, home)
}

async fn ok(d: &Daemon, method: &str, params: Value) -> Value {
    d.call("default", method, params)
        .await
        .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
}

async fn err(d: &Daemon, method: &str, params: Value) -> RpcError {
    d.call("default", method, params)
        .await
        .expect_err("expected an error")
}

fn sights(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Sight(_)))
        .count()
}

fn everything_under(dir: &Path) -> String {
    let mut all = String::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            all.push_str(&everything_under(&path));
        } else if let Ok(text) = std::fs::read_to_string(&path) {
            all.push_str(&text);
        }
    }
    all
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_not_asked_for_sources_is_the_same_to_the_byte_and_reads_none() {
    let (plain, plain_fake, _h1) = setup("com.example.shop", None);
    let (sighted, sighted_fake, _h2) = setup("com.example.shop", None);
    sighted_fake.show_sight(FakeSight::Answer(sight()));
    let a = ok(&plain, "snapshot", json!({})).await;
    let b = ok(&sighted, "snapshot", json!({})).await;
    assert_eq!(a.to_string(), b.to_string());
    assert!(!a["text"].as_str().unwrap().contains('←'));
    assert_eq!(sights(&sighted_fake), 0);
    assert_eq!(plain_fake.calls().len(), sighted_fake.calls().len());
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_with_sources_puts_each_placed_line_beside_its_element_and_counts_them() {
    let (d, fake, home) = setup("com.example.shop", None);
    fake.show_sight(FakeSight::Answer(sight()));
    let r = ok(&d, "snapshot", json!({"source": true})).await;
    let text = r["text"].as_str().unwrap();
    assert!(
        text.contains("@e1 button \"Elevated\"  ← lib/main.dart:118\n"),
        "{text}"
    );
    assert!(
        text.contains("@e2 button #icon_star  ← lib/main.dart:165\n"),
        "{text}"
    );
    assert!(text.contains("\"Total\"  ← lib/main.dart:172\n"), "{text}");
    assert!(
        text.contains("@e4 button \"Open\"  ← lib/main.dart:342\n"),
        "{text}"
    );
    assert!(
        text.contains("@e6 button \"Pay\"\n"),
        "two places make Pay: {text}"
    );
    assert!(
        text.ends_with("\nsource: Flutter debug build, 5 of 6 elements"),
        "{text}"
    );
    assert_eq!(sights(&fake), 1);
    let on_disk = everything_under(home.path());
    assert!(
        on_disk.contains("lib/main.dart:118"),
        "the trace holds the reply"
    );
    assert!(!on_disk.contains("someone-made-up"));
    assert!(!text.contains("someone-made-up"));
}

#[tokio::test(start_paused = true)]
async fn where_names_the_file_line_and_widget_and_says_why_when_it_cannot() {
    let (d, fake, home) = setup("com.example.shop", None);
    fake.show_sight(FakeSight::Answer(sight()));
    ok(&d, "snapshot", json!({})).await;
    let r = ok(&d, "where", json!({"target": {"ref": "e1"}})).await;
    assert_eq!(
        r["line"],
        "lib/main.dart:118:11  ElevatedButton (label at :121)"
    );
    let r = ok(&d, "where", json!({"target": {"text": "Total"}})).await;
    assert_eq!(r["line"], "lib/main.dart:172:11  Text");
    let e = err(&d, "where", json!({"target": {"text": "Pay"}})).await;
    assert!(
        e.message
            .contains("no source line for @e6 button \"Pay\": the app's own widgets with its text were made in 2 places"),
        "{}",
        e.message
    );
    let e = err(
        &d,
        "where",
        json!({"target": {"point": {"x": 5.0, "y": 5.0}}}),
    )
    .await;
    assert!(e.message.contains("a point is not one"), "{}", e.message);
    let on_disk = everything_under(home.path());
    assert!(
        on_disk.contains("no source line for"),
        "the trace holds the error"
    );
    assert!(!on_disk.contains("someone-made-up"));
}

#[tokio::test(start_paused = true)]
async fn a_path_is_shown_from_the_folder_the_command_runs_in_when_the_file_is_there() {
    let (d, fake, _home) = setup("com.example.shop", None);
    let work = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(work.path().join("apps/shop/lib")).unwrap();
    std::fs::write(work.path().join("apps/shop/lib/main.dart"), "").unwrap();
    let mut s = sight();
    s.root = format!(
        "{}/apps/shop",
        work.path().to_string_lossy().replace('\\', "/")
    );
    fake.show_sight(FakeSight::Answer(s));
    let r = ok(
        &d,
        "snapshot",
        json!({"source": true, "folder": work.path()}),
    )
    .await;
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("← apps/shop/lib/main.dart:118\n"), "{text}");
    let r = ok(
        &d,
        "where",
        json!({"target": {"id": "icon_star"}, "folder": work.path()}),
    )
    .await;
    assert_eq!(r["line"], "apps/shop/lib/main.dart:165:11  IconButton");
    let r = ok(&d, "where", json!({"target": {"id": "icon_star"}})).await;
    assert_eq!(r["line"], "lib/main.dart:165:11  IconButton");
}

#[tokio::test(start_paused = true)]
async fn an_app_without_sources_gives_an_ordinary_snapshot_with_one_line_and_where_names_the_id() {
    let (d, fake, _home) = setup("com.example.shop", None);
    let plain = ok(&d, "snapshot", json!({})).await;
    let r = ok(&d, "snapshot", json!({"source": true})).await;
    let text = r["text"].as_str().unwrap();
    assert_eq!(
        text,
        format!(
            "{}\nsource: none: com.example.shop gives no source lines: its log has no Dart VM service",
            plain["text"].as_str().unwrap()
        )
    );
    let e = err(&d, "where", json!({"target": {"id": "icon_star"}})).await;
    assert_eq!(
        e.message,
        "no source line for @e2 button #icon_star: com.example.shop gives no source lines: its log has no Dart VM service; search the project for its id `icon_star`"
    );
    assert_eq!(sights(&fake), 2);
}

#[tokio::test(start_paused = true)]
async fn a_source_read_that_never_answers_ends_in_its_own_time_and_the_snapshot_comes_back() {
    let (d, fake, _home) = setup("com.example.shop", None);
    fake.show_sight(FakeSight::Hang);
    let started = tokio::time::Instant::now();
    let r = ok(&d, "snapshot", json!({"source": true})).await;
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("@e1 button \"Elevated\"\n"), "{text}");
    assert!(
        text.ends_with("\nsource: none: com.example.shop did not give its source lines within 5 s"),
        "{text}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(7),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn a_session_held_to_one_app_reads_no_other_apps_sources() {
    let (d, fake, _home) = setup("com.other", Some("com.example.shop"));
    fake.show_sight(FakeSight::Answer(sight()));
    let r = ok(&d, "snapshot", json!({"source": true})).await;
    let text = r["text"].as_str().unwrap();
    assert!(
        text.contains(
            "source: none: reading source lines is refused: com.other is outside the app scope"
        ),
        "{text}"
    );
    assert!(!text.contains('←'), "{text}");
    assert_eq!(sights(&fake), 0);
}

#[tokio::test(start_paused = true)]
async fn a_react_native_dev_build_names_its_elements_by_id_and_by_text_and_never_its_projects_folder()
 {
    let (d, fake, home) = setup("com.example.shop", None);
    let at = |widget: &str, line: u32, column: u32| Made {
        widget: widget.into(),
        file: "App.tsx".into(),
        line,
        column,
        ..Made::default()
    };
    let carrier = |id: &str, m: Made| Made {
        identifier: Some(id.into()),
        ..m
    };
    let child = |parent: usize, m: Made| Made {
        parent: Some(parent),
        ..m
    };
    let text = |parent: usize, t: &str, m: Made| Made {
        text: Some(t.into()),
        ..child(parent, m)
    };
    fake.show_sight(FakeSight::Answer(Sight {
        framework: "React Native dev build".into(),
        note: None,
        drawn: None,
        root: "C:/Users/someone-made-up/shop".into(),
        made: vec![
            carrier("b1", at("Button", 129, 7)),
            child(0, at("Button", 129, 7)),
            text(1, "Elevated", at("Text", 133, 9)),
            carrier("icon_star", at("TouchableOpacity", 152, 7)),
            child(3, at("TouchableOpacity", 152, 7)),
            text(0, "Total", at("Text", 159, 7)),
        ],
    }));
    let r = ok(&d, "snapshot", json!({"source": true})).await;
    let shown = r["text"].as_str().unwrap();
    assert!(
        shown.contains("@e1 button \"Elevated\"  ← App.tsx:129\n"),
        "{shown}"
    );
    assert!(
        shown.contains("@e2 button #icon_star  ← App.tsx:152\n"),
        "{shown}"
    );
    assert!(shown.contains("\"Total\"  ← App.tsx:159\n"), "{shown}");
    assert!(
        shown.ends_with("\nsource: React Native dev build, 3 of 6 elements"),
        "{shown}"
    );
    let r = ok(&d, "where", json!({"target": {"ref": "e1"}})).await;
    assert_eq!(r["line"], "App.tsx:129:7  Button (label at :133)");
    let on_disk = everything_under(home.path());
    assert!(on_disk.contains("App.tsx:129"), "the trace holds the reply");
    assert!(!on_disk.contains("someone-made-up") && !shown.contains("someone-made-up"));
}

fn layout_sight() -> Sight {
    let view = |widget: &str, file: &str, line, id: Option<&str>, text: Option<&str>| Made {
        widget: widget.into(),
        file: file.into(),
        line,
        identifier: id.map(Into::into),
        text: text.map(Into::into),
        exact: true,
        ..Made::default()
    };
    Sight {
        framework: "Android layouts".into(),
        note: None,
        drawn: None,
        root: String::new(),
        made: vec![
            view(
                "Button",
                "res/layout/shop.xml",
                7,
                Some("b1"),
                Some("Elevated"),
            ),
            view(
                "ImageButton",
                "res/layout/shop.xml",
                19,
                Some("icon_star"),
                None,
            ),
            view("TextView", "res/layout/shop.xml", 11, None, Some("Total")),
            view("Button", "res/layout/shop.xml", 30, None, Some("Open")),
            view("Button", "res/layout/abc_dialog.xml", 4, None, Some("Pay")),
            view("Button", "res/layout/cart.xml", 9, None, Some("Pay")),
        ],
    }
}

#[tokio::test(start_paused = true)]
async fn an_android_layout_view_is_placed_at_its_line_and_a_library_layout_is_left_out_of_a_project()
 {
    let (d, fake, _home) = setup("com.example.shop", None);
    fake.show_sight(FakeSight::Answer(layout_sight()));
    let r = ok(&d, "snapshot", json!({"source": true})).await;
    let text = r["text"].as_str().unwrap();
    assert!(
        text.contains("@e1 button \"Elevated\"  ← res/layout/shop.xml:7\n"),
        "{text}"
    );
    assert!(
        text.contains("#icon_star  ← res/layout/shop.xml:19\n"),
        "{text}"
    );
    assert!(
        text.contains("\"Total\"  ← res/layout/shop.xml:11\n"),
        "{text}"
    );
    assert!(text.contains("@e6 button \"Pay\"\n"), "two layouts: {text}");
    assert!(
        text.ends_with("\nsource: Android layouts, 5 of 6 elements"),
        "{text}"
    );

    let work = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(work.path().join("app/src/main/res/layout")).unwrap();
    std::fs::write(work.path().join("app/src/main/res/layout/shop.xml"), "").unwrap();
    std::fs::write(work.path().join("app/src/main/res/layout/cart.xml"), "").unwrap();
    std::fs::create_dir_all(work.path().join("app/build/res/layout")).unwrap();
    std::fs::write(work.path().join("app/build/res/layout/abc_dialog.xml"), "").unwrap();
    let r = ok(
        &d,
        "where",
        json!({"target": {"id": "icon_star"}, "folder": work.path()}),
    )
    .await;
    assert_eq!(
        r["line"],
        "app/src/main/res/layout/shop.xml:19  ImageButton"
    );
    let r = ok(
        &d,
        "where",
        json!({"target": {"text": "Pay"}, "folder": work.path()}),
    )
    .await;
    assert_eq!(r["line"], "app/src/main/res/layout/cart.xml:9  Button");
    let e = err(&d, "where", json!({"target": {"text": "Pay"}})).await;
    assert!(format!("{e:?}").contains("made in 2 places"), "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn an_audit_finding_on_a_placed_element_gets_its_fix_only_when_the_source_is_asked_for() {
    let (d, fake, _home) = setup("com.example.shop", None);
    fake.show_sight(FakeSight::Answer(layout_sight()));
    let plain = ok(&d, "snapshot", json!({"audit": true})).await;
    let text = plain["text"].as_str().unwrap();
    assert!(
        text.contains("@e2 button #icon_star: no name a screen reader can say"),
        "{text}"
    );
    assert!(!text.contains("fix "), "no source was asked for: {text}");
    assert_eq!(sights(&fake), 0);
    let r = ok(&d, "snapshot", json!({"audit": true, "source": true})).await;
    let text = r["text"].as_str().unwrap();
    assert!(
        text.contains(
            "@e2 button #icon_star: no name a screen reader can say\n  fix res/layout/shop.xml:19: add android:contentDescription=\"Icon star\" to the <ImageButton>"
        ),
        "{text}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_compose_call_drawn_where_an_element_is_gives_its_line_and_the_closing_line_names_compose()
 {
    let (d, fake, _home) = setup("com.example.shop", None);
    let mut s = sight();
    s.framework = "Compose and Android layouts".into();
    s.made.push(Made {
        widget: "Button".into(),
        file: "CheckoutScreen.kt".into(),
        line: 40,
        column: 0,
        bounds: Some(phonedriver_core::geometry::Rect {
            x: 0.0,
            y: 417.0,
            w: 360.0,
            h: 54.0,
        }),
        boxed: true,
        ..Made::default()
    });
    fake.show_sight(FakeSight::Answer(s));
    let r = ok(&d, "snapshot", json!({"source": true})).await;
    let text = r["text"].as_str().unwrap();
    assert!(
        text.contains("@e6 button \"Pay\"  ← CheckoutScreen.kt:40\n"),
        "{text}"
    );
    assert!(
        text.ends_with("\nsource: Compose and Android layouts, 6 of 6 elements"),
        "{text}"
    );
    let w = ok(&d, "where", json!({"target": {"text": "Pay"}})).await;
    assert_eq!(w["line"], "CheckoutScreen.kt:40  Button", "{w}");
}

/// A Compose screen that recomposes or moves while it is read (decision D908): the calls the reader reads are not the
/// ones the snapshot shows, so when the readers' count before the snapshot is not what the reader counted as it read,
/// nothing gets a line. A reader that tells no count cannot be checked, and says how to get one that can.
#[tokio::test(start_paused = true)]
async fn a_compose_screen_that_changed_while_it_was_read_gives_no_line_and_says_so() {
    let (d, fake, _home) = setup("com.example.shop", None);
    let mut s = sight();
    s.framework = "Compose and Android layouts".into();
    s.made.push(Made {
        widget: "Button".into(),
        file: "CheckoutScreen.kt".into(),
        line: 40,
        bounds: Some(phonedriver_core::geometry::Rect {
            x: 0.0,
            y: 417.0,
            w: 360.0,
            h: 54.0,
        }),
        boxed: true,
        ..Made::default()
    });
    let shown = |drawn: Option<&str>| {
        let mut s = s.clone();
        s.drawn = drawn.map(String::from);
        FakeSight::Answer(s)
    };
    fake.show_sight(shown(Some("12345=6:77")));
    fake.count_compose_changes(&["12345=5:77 999=1:1"]);
    let r = ok(&d, "snapshot", json!({"source": true})).await;
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("@e6 button \"Pay\"\n"), "{text}");
    assert!(
        text.ends_with("; the app's screen changed while it was read (it recomposed, or its layout moved), so no Compose call is given a line"),
        "{text}"
    );
    fake.count_compose_changes(&["12345=6:78"]);
    let r = ok(&d, "snapshot", json!({"source": true})).await;
    assert!(
        r["text"].as_str().unwrap().contains("its layout moved"),
        "{r}"
    );
    fake.count_compose_changes(&["999=1:1 12345=6:77"]);
    let r = ok(&d, "snapshot", json!({"source": true})).await;
    assert!(
        r["text"]
            .as_str()
            .unwrap()
            .contains("@e6 button \"Pay\"  ← CheckoutScreen.kt:40\n"),
        "{r}"
    );
    fake.count_compose_changes(&["12345=6:79"]);
    let e = err(&d, "where", json!({"target": {"text": "Pay"}})).await;
    assert!(e.message.contains("changed while it was read"), "{e:?}");
    fake.show_sight(shown(None));
    fake.count_compose_changes(&["12345=6"]);
    let r = ok(&d, "snapshot", json!({"source": true})).await;
    assert!(
        r["text"]
            .as_str()
            .unwrap()
            .contains("older than this phonedriver"),
        "{r}"
    );
}

/// The source read answers well inside the limit, and matching its 120,000 calls to the 2,000 buttons on screen takes
/// seconds more (30,000 matched inside the limit once the crate was built at opt-level 1, D1114): the snapshot comes
/// back at the limit without lines, and matching past it would cross the bound. The plain snapshot after it is held to
/// the same snapshot's time before the read, so a slow runner is measured against itself.
#[tokio::test]
async fn a_source_read_slow_to_match_ends_within_the_limit_and_the_device_answers_after() {
    let (d, fake, _home) = setup_on(crowd("com.example.shop", 2_000), None);
    ok(&d, "snapshot", json!({})).await;
    let started = std::time::Instant::now();
    ok(&d, "snapshot", json!({})).await;
    let before = started.elapsed();
    let mut s = sight();
    s.framework = "Compose and Android layouts".into();
    let pay = phonedriver_core::geometry::Rect {
        x: 0.0,
        y: 420.0,
        w: 360.0,
        h: 48.0,
    };
    s.made = (0..120_000)
        .map(|i| Made {
            widget: "Button".into(),
            file: "CheckoutScreen.kt".into(),
            line: 40 + i,
            bounds: Some(pay),
            boxed: true,
            ..Made::default()
        })
        .collect();
    fake.show_sight(FakeSight::Late(s, Duration::from_secs(3)));
    let started = std::time::Instant::now();
    let r = ok(&d, "snapshot", json!({"source": true})).await;
    let took = started.elapsed();
    assert!(took < Duration::from_millis(6_500), "{took:?}");
    assert!(
        r["text"]
            .as_str()
            .unwrap()
            .contains("did not give its source lines within 5 s"),
        "{r}"
    );
    fake.show_sight(FakeSight::Refuse);
    let started = std::time::Instant::now();
    ok(&d, "snapshot", json!({})).await;
    let after = started.elapsed();
    assert!(
        after < before + Duration::from_secs(1),
        "the device answers again at once: {after:?} after the limit, {before:?} before the read"
    );
}

#[tokio::test(start_paused = true)]
async fn launch_with_source_starts_the_app_again_with_its_reader_and_refuses_a_shortcut() {
    let (d, fake, _home) = setup("com.example.shop", None);
    fake.install(&[("com.example.shop", "Shop")]);
    fake.set_launch_takes(0);
    let r = ok(
        &d,
        "act",
        json!({"action": {"kind": "launch", "app": "Shop", "source": true}}),
    )
    .await;
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .starts_with("restarted Shop with its Compose reader"),
        "{r}"
    );
    let shop = phonedriver_core::device::AppId("com.example.shop".into());
    let calls = fake.calls();
    assert!(calls.contains(&Call::LaunchSourced(shop)), "{calls:?}");
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, Call::Launch(_) | Call::Relaunch(_) | Call::AppOp(..))),
        "the device's own start stops the app, after its checks: {calls:?}"
    );
    let e = err(
        &d,
        "act",
        json!({"action": {"kind": "launch", "app": "Shop", "source": true, "jump": "Cart"}}),
    )
    .await;
    assert!(
        format!("{e:?}").contains("launch without `--jump`"),
        "{e:?}"
    );
}
