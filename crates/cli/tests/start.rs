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

async fn start_named(
    source: Arc<Shelf>,
    machine: &Scripted,
    interactive: bool,
    answers: &str,
    device: Option<&str>,
) -> Run {
    let home = tempfile::tempdir().unwrap();
    start_in(source, machine, interactive, answers, device, home.path()).await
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
async fn with_nothing_connected_it_starts_the_first_device_boot_lists_and_ends_on_its_screen() {
    let shelf = Shelf::new(false);
    let machine = Scripted {
        tools: vec![xcode()],
        agents: vec![
            ("Claude Code", "added, for every project"),
            ("Codex", "none"),
        ],
        ..Scripted::default()
    };
    let run = start(shelf.clone(), &machine, true, "").await;
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(*shelf.booted.lock().unwrap(), ["sim:A"]);
    let lines: Vec<&str> = run.text.lines().collect();
    assert!(lines[0].starts_with("phonedriver "), "{}", run.text);
    assert_eq!(lines[1], "  ✓ Xcode 27.0");
    assert!(
        lines[2].starts_with("  · no phone connected, starting iPhone 17 (Simulator)… ")
            && lines[2].ends_with(" s"),
        "{}",
        run.text
    );
    assert_eq!(
        lines[3],
        "  ✓ Claude Code knows phonedriver; restart it (added, for every project)"
    );
    assert!(
        lines[4].starts_with("  ✓ iPhone 17 · iOS 26.5 · ") && lines[4].contains(" elements"),
        "{}",
        run.text
    );
    assert!(
        run.text.contains("\n  try   phonedriver snapshot\n"),
        "{}",
        run.text
    );
    assert!(
        run.text.contains("        phonedriver tap \"Settings\"\n"),
        "{}",
        run.text
    );
}

#[tokio::test]
async fn the_tap_it_suggests_is_not_one_two_elements_answer_to() {
    let shelf = Arc::new(Shelf {
        device: Arc::new(FakeDevice::new(vec![tree(&["Maps", "Maps", "Photos"])])),
        ..Arc::into_inner(Shelf::new(true)).unwrap()
    });
    let run = start(shelf, &Scripted::default(), false, "").await;
    assert_eq!(run.code, 0, "{}", run.text);
    assert!(
        run.text.contains("phonedriver tap \"Photos\""),
        "{}",
        run.text
    );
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

#[tokio::test]
async fn a_device_that_does_not_answer_gets_doctor_s_checks_with_their_fixes() {
    let shelf = Arc::new(Shelf {
        broken: true,
        ..Arc::into_inner(Shelf::new(true)).unwrap()
    });
    let machine = Scripted {
        probe: vec![
            check(Status::Ok, "adb server", "0029 at 127.0.0.1:5037", None),
            check(
                Status::Fail,
                "uiautomation sim:A",
                "another client holds UiAutomation",
                Some("Stop the other UiAutomation client, then run doctor again."),
            ),
        ],
        agents: vec![("Claude Code", "already")],
        ..Scripted::default()
    };
    let run = start(shelf, &machine, true, "").await;
    assert_eq!(run.code, 4, "{}", run.text);
    assert!(run.text.contains("  ✗ iPhone 17 sim:A: "), "{}", run.text);
    assert!(
        run.text.contains(
            "  ✗ uiautomation sim:A another client holds UiAutomation\n    fix: Stop the other UiAutomation client, then run doctor again.\n"
        ),
        "{}",
        run.text
    );
    assert!(!run.text.contains("adb server"), "{}", run.text);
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

#[tokio::test]
async fn without_a_terminal_it_asks_nothing_and_stops_at_the_question_naming_the_command() {
    let shelf = Shelf::new(false);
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
    let run = start(shelf.clone(), &machine, false, "y\n").await;
    assert_eq!(run.code, 3, "{}", run.text);
    assert_eq!(*machine.installed.lock().unwrap(), 0);
    assert!(shelf.booted.lock().unwrap().is_empty());
    assert!(
        run.text.contains("`phonedriver doctor --install-adb`"),
        "{}",
        run.text
    );
    assert!(!run.text.contains("[y/N]"), "{}", run.text);
}

#[tokio::test]
async fn with_nothing_connected_and_nothing_to_start_it_says_what_to_connect() {
    let machine = Scripted {
        tools: vec![check(
            Status::Fail,
            "xcode",
            "xcodebuild does not run",
            Some("Install Xcode."),
        )],
        agents: vec![("Claude Code", "none")],
        ..Scripted::default()
    };
    let served = served_with(Arc::new(Nothing)).await;
    let mut client = Client::connect_to(&served.path, "start").await.unwrap();
    let mut out = Vec::new();
    let mut input: &[u8] = b"";
    let mut term = Terminal {
        out: &mut out,
        input: &mut input,
        interactive: false,
        yes: false,
    };
    let home = tempfile::tempdir().unwrap();
    let code = sequence(&mut client, &machine, &mut term, home.path(), None).await;
    let text = String::from_utf8(out).unwrap();
    assert_eq!(code, 4, "{text}");
    assert!(
        text.contains("  ✗ xcode xcodebuild does not run\n    fix: Install Xcode.\n"),
        "{text}"
    );
    assert!(
        text.contains("  ✗ no phone connected, and none to start\n"),
        "{text}"
    );
    assert!(
        text.contains("  · no agent found on this machine"),
        "{text}"
    );
}

struct Nothing;

#[async_trait]
impl DeviceSource for Nothing {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(Vec::new())
    }
    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        Err(Error::DeviceGone { id: id.into() })
    }
}

#[tokio::test]
async fn a_device_named_while_off_is_started_and_driven_under_the_id_it_comes_up_with() {
    let shelf = Arc::new(Shelf {
        renamed: true,
        ..Arc::into_inner(Shelf::new(false)).unwrap()
    });
    let machine = Scripted {
        agents: vec![("Codex", "already")],
        ..Scripted::default()
    };
    let run = start_named(shelf.clone(), &machine, false, "", Some("iPhone 17")).await;
    assert_eq!(run.code, 0, "{}", run.text);
    assert_eq!(*shelf.booted.lock().unwrap(), ["iPhone 17"]);
    assert!(
        run.text.contains("  · starting iPhone 17… "),
        "{}",
        run.text
    );
    assert!(
        run.text.contains("  ✓ sdk_gphone64 · iOS 26.5 · "),
        "{}",
        run.text
    );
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

#[tokio::test]
async fn a_cable_phone_is_offered_wi_fi_once_and_the_answer_is_kept() {
    let home = tempfile::tempdir().unwrap();
    let machine = Scripted {
        agents: vec![("Codex", "already")],
        ..Scripted::default()
    };
    let first = start_in(cable(), &machine, true, "y\n", None, home.path()).await;
    assert_eq!(first.code, 0, "{}", first.text);
    assert!(
        first
            .text
            .contains("  ? Keep iPhone 13 Pro Max on Wi-Fi, so the cable can come off?"),
        "{}",
        first.text
    );
    assert_eq!(*machine.wifi.lock().unwrap(), ["ios:00008110-X"]);
    let again = start_in(cable(), &machine, true, "y\n", None, home.path()).await;
    assert!(!again.text.contains("Wi-Fi"), "{}", again.text);
    assert_eq!(again.text.lines().count(), 3, "{}", again.text);
    assert_eq!(machine.wifi.lock().unwrap().len(), 1);
    assert_eq!(
        phonedriver::start::remembered(home.path()).as_deref(),
        Some("ios:00008110-X")
    );
}

#[tokio::test]
async fn a_refused_wi_fi_offer_is_kept_and_no_terminal_only_names_the_command() {
    let machine = Scripted {
        agents: vec![("Codex", "already")],
        ..Scripted::default()
    };
    let quiet = tempfile::tempdir().unwrap();
    let run = start_in(cable(), &machine, false, "", None, quiet.path()).await;
    assert_eq!(run.code, 0, "{}", run.text);
    assert!(
        run.text
            .contains("`phonedriver ios wifi on` keeps it on Wi-Fi once the person"),
        "{}",
        run.text
    );
    let home = tempfile::tempdir().unwrap();
    let no = start_in(cable(), &machine, true, "n\n", None, home.path()).await;
    assert!(no.text.contains("  · stays on the cable"), "{}", no.text);
    let again = start_in(cable(), &machine, true, "y\n", None, home.path()).await;
    assert!(!again.text.contains("Wi-Fi"), "{}", again.text);
    assert!(machine.wifi.lock().unwrap().is_empty());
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
                .contains("`phonedriver ios wifi on` keeps it on Wi-Fi once the person"),
            "{}",
            run.text
        );
        assert!(!run.text.contains("yes (--yes)"), "{}", run.text);
        assert!(machine.wifi.lock().unwrap().is_empty());
    }
}

struct Unreadable;

#[async_trait]
impl DeviceSource for Unreadable {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Err(Error::Transport {
            detail: "no adb server is running and no adb is installed".into(),
        })
    }
    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        Err(Error::DeviceGone { id: id.into() })
    }
}

#[tokio::test]
async fn a_device_list_that_cannot_be_read_goes_on_to_the_adb_question() {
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
    let home = tempfile::tempdir().unwrap();
    let run = start_in(Arc::new(Unreadable), &machine, false, "", None, home.path()).await;
    assert_eq!(run.code, 3, "{}", run.text);
    assert!(
        run.text.contains("`phonedriver doctor --install-adb`"),
        "{}",
        run.text
    );
    let run = start_in(
        Arc::new(Unreadable),
        &machine,
        true,
        "n\n",
        None,
        home.path(),
    )
    .await;
    assert_eq!(run.code, 4, "{}", run.text);
    assert!(run.text.contains("Nothing was downloaded."), "{}", run.text);
    assert!(
        run.text
            .contains("  ✗ no phone connected, and none to start"),
        "{}",
        run.text
    );
}
