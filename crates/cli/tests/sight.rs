use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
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
