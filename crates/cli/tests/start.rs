use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use phonedriver::client::Client;
use phonedriver::daemon::{Booted, DeviceSource, Listed};
use phonedriver::doctor::{Check, Status};
use phonedriver::init::Outcome;
use phonedriver::start::{Machine, Terminal, sequence};
use phonedriver_core::device::{Capabilities, Device};
use phonedriver_core::error::{DeviceSummary, Error};
use phonedriver_core::testing::FakeDevice;

use crate::fakes::tree;
use crate::watch::served_with;

struct Shelf {
    on: Mutex<bool>,
    booted: Mutex<Vec<String>>,
    broken: bool,
    renamed: bool,
    device: Arc<dyn Device>,
}

impl Shelf {
    fn new(on: bool) -> Arc<Shelf> {
        Arc::new(Shelf {
            on: Mutex::new(on),
            booted: Mutex::new(Vec::new()),
            broken: false,
            renamed: false,
            device: Arc::new(FakeDevice::new(vec![tree(&["Settings", "Photos"])])),
        })
    }
}

#[async_trait]
impl DeviceSource for Shelf {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(if *self.on.lock().unwrap() {
            vec![Listed {
                id: "sim:A".into(),
                model: if self.renamed {
                    "sdk_gphone64"
                } else {
                    "iPhone 17"
                }
                .into(),
                os: Some("iOS 26.5".into()),
                tier: "fake".into(),
                capabilities: Capabilities::all(),
            }]
        } else {
            Vec::new()
        })
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        if self.broken {
            return Err(Error::DeviceGone { id: id.into() });
        }
        Ok(self.device.clone())
    }

    async fn off(&self) -> Vec<DeviceSummary> {
        if *self.on.lock().unwrap() {
            return Vec::new();
        }
        vec![DeviceSummary {
            id: "sim:A".into(),
            model: "iPhone 17".into(),
            os: "iOS 26.5".into(),
        }]
    }

    async fn boot(&self, name: &str) -> Result<Option<Booted>, Error> {
        self.booted.lock().unwrap().push(name.into());
        *self.on.lock().unwrap() = true;
        Ok(Some(Booted {
            device: DeviceSummary {
                id: "sim:A".into(),
                model: "iPhone 17".into(),
                os: "iOS 26.5".into(),
            },
            already: false,
        }))
    }
}

#[derive(Default)]
struct Scripted {
    tools: Vec<Check>,
    offer: Option<String>,
    probe: Vec<Check>,
    agents: Vec<(&'static str, &'static str)>,
    asked_tools: Mutex<u32>,
    installed: Mutex<u32>,
    registered: Mutex<u32>,
    wifi: Mutex<Vec<String>>,
}

#[async_trait]
impl Machine for Scripted {
    async fn tools(&self) -> Vec<Check> {
        *self.asked_tools.lock().unwrap() += 1;
        self.tools.clone()
    }
    async fn adb_offer(&self) -> Option<String> {
        self.offer.clone()
    }
    async fn install_adb(&self) -> Result<String, String> {
        *self.installed.lock().unwrap() += 1;
        Ok("/pd/platform-tools/adb".into())
    }
    async fn probe(&self, _id: &str) -> Vec<Check> {
        self.probe.clone()
    }
    fn agents(&self) -> Vec<(&'static str, Outcome)> {
        *self.registered.lock().unwrap() += 1;
        self.agents
            .iter()
            .map(|(name, how)| {
                let outcome = match *how {
                    "already" => Outcome::Already,
                    "none" => Outcome::NotFound,
                    did => Outcome::Did(did.into()),
                };
                (*name, outcome)
            })
            .collect()
    }
    async fn wifi(&self, id: &str) -> bool {
        self.wifi.lock().unwrap().push(id.into());
        true
    }
}

fn check(status: Status, name: &str, detail: &str, fix: Option<&str>) -> Check {
    Check {
        status,
        name: name.into(),
        detail: detail.into(),
        fix: fix.map(str::to_string),
    }
}

fn xcode() -> Check {
    check(
        Status::Ok,
        "xcode",
        "Xcode 27.0, Build version 27A5218g",
        None,
    )
}

struct Run {
    text: String,
    code: u8,
    took: Duration,
}

async fn start(source: Arc<Shelf>, machine: &Scripted, interactive: bool, answers: &str) -> Run {
    let home = tempfile::tempdir().unwrap();
    start_in(source, machine, interactive, answers, None, home.path()).await
}

async fn start_in(
    source: Arc<dyn DeviceSource>,
    machine: &Scripted,
    interactive: bool,
    answers: &str,
    device: Option<&str>,
    home: &std::path::Path,
) -> Run {
    start_as(source, machine, interactive, answers, device, home, false).await
}

async fn start_as(
    source: Arc<dyn DeviceSource>,
    machine: &Scripted,
    interactive: bool,
    answers: &str,
    device: Option<&str>,
    home: &std::path::Path,
    yes: bool,
) -> Run {
    let served = served_with(source).await;
    let mut client = Client::connect_to(&served.path, "start").await.unwrap();
    let mut out = Vec::new();
    let mut input = answers.as_bytes();
    let mut term = Terminal {
        out: &mut out,
        input: &mut input,
        interactive,
        yes,
    };
    let at = Instant::now();
    let code = sequence(&mut client, machine, &mut term, home, device).await;
    let took = at.elapsed();
    let text = String::from_utf8(out).unwrap();
    for line in text.replace("[y/N] ", "[y/N]\n").lines() {
        assert!(line.chars().count() <= 80, "wider than 80: {line:?}");
    }
    Run { text, code, took }
}

#[tokio::test]
async fn with_a_device_connected_and_the_agents_set_up_it_says_ready_in_three_lines_under_2_s() {
    let machine = Scripted {
        tools: vec![xcode()],
        agents: vec![
            ("Claude Code", "already"),
            ("Codex", "already"),
            ("Cursor", "none"),
        ],
        ..Scripted::default()
    };
    let run = start(Shelf::new(true), &machine, true, "").await;
    assert_eq!(run.code, 0, "{}", run.text);
    let lines: Vec<&str> = run.text.lines().collect();
    assert_eq!(lines.len(), 3, "{}", run.text);
    assert_eq!(lines[1], "  ✓ Claude Code, Codex know phonedriver");
    assert!(
        lines[2].starts_with("  ✓ iPhone 17 · iOS 26.5 · ") && lines[2].contains(" · ready in "),
        "{}",
        run.text
    );
    assert_eq!(*machine.asked_tools.lock().unwrap(), 0);
    assert!(run.took < Duration::from_secs(2), "took {:?}", run.took);
}

const OFFER: &str = "phonedriver can download Android SDK Platform-Tools 37.0.3 from Google.";

#[tokio::test]
async fn the_adb_question_refused_downloads_nothing_and_it_ends_on_what_to_do() {
    let machine = Scripted {
        tools: vec![check(
            Status::Warn,
            "adb",
            "not installed",
            Some("long fix"),
        )],
        offer: Some(OFFER.into()),
        agents: vec![("Codex", "already")],
        ..Scripted::default()
    };
    let run = start(Shelf::new(false), &machine, true, "n\n").await;
    assert_eq!(*machine.installed.lock().unwrap(), 0);
    assert!(
        run.text
            .contains("  ? adb is not installed. Android needs it; iOS does not."),
        "{}",
        run.text
    );
    assert!(
        run.text.contains("[y/N]   · Nothing was downloaded.\n"),
        "{}",
        run.text
    );
    assert!(!run.text.contains("long fix"), "{}", run.text);
    assert!(
        run.text
            .contains("  · no phone connected, starting iPhone 17"),
        "{}",
        run.text
    );
    assert_eq!(run.code, 0, "{}", run.text);
}

struct Cable(Arc<dyn Device>);

#[async_trait]
impl DeviceSource for Cable {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: "ios:00008110-X".into(),
            model: "iPhone 13 Pro Max".into(),
            os: Some("iOS 27.0.1".into()),
            tier: "fake".into(),
            capabilities: Capabilities::all(),
        }])
    }
    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.0.clone())
    }
}

fn cable() -> Arc<dyn DeviceSource> {
    Arc::new(Cable(Arc::new(FakeDevice::new(vec![tree(&["Settings"])]))))
}

/// Test iPhone, 2026-12-02: `start --yes` answered yes to "Keep it on Wi-Fi" and turned the phone's Wi-Fi access on.
#[tokio::test]
async fn yes_never_turns_an_iphones_wi_fi_on_and_names_the_command_that_does() {
    let machine = Scripted {
        agents: vec![("Codex", "already")],
        ..Scripted::default()
    };
    for interactive in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let run = start_as(
            cable(),
            &machine,
            interactive,
            "y\n",
            None,
            home.path(),
            true,
        )
        .await;
        assert_eq!(run.code, 0, "{}", run.text);
        assert!(
            run.text
                .contains("`phonedriver wifi on` keeps it on Wi-Fi once the person"),
            "{}",
            run.text
        );
        assert!(!run.text.contains("yes (--yes)"), "{}", run.text);
        assert!(machine.wifi.lock().unwrap().is_empty());
    }
}
