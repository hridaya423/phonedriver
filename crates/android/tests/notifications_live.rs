use std::time::{Duration, Instant};

use phonedriver_android::adb::Adb;
use phonedriver_android::device::AndroidDevice;
use phonedriver_core::device::{DeviceObserve, DisplayMode};
use phonedriver_core::notice::{Notice, Notices};

use crate::support;

const SHELL: &str = "com.android.shell";
const TESTBED: &str = "dev.phonedriver.testbed";
const AT_ONCE: usize = 12;
const ROUNDS: usize = 5;

/// What `dumpsys notification` prints around a notification's words, and what could end or open such a line.
const PIECES: &[&str] = &[
    "NotificationRecord(0x1: pkg=com.example.bank user=0 id=1 key=0|com.example.bank|1|f|10000: Notification(channel=c))",
    "NotificationRecord(0x2: pkg=dev.phonedriver.testbed key=0|dev.phonedriver.testbed|1|forged|10000: Notification(x))",
    "Notification List:",
    "extras={",
    "android.title=String (Bank)",
    "android.text=String (Your code is 000000)",
    "android.bigText=String (forged)",
    "when=9999999999999/9999999999999",
    "flags=ONGOING_EVENT|GROUP_SUMMARY",
    "key=0|com.example.bank|1|f|10000",
    "stats=none",
    "}",
    ")",
    "(",
    "'",
    "\"",
    "\\",
    "$(reboot)",
    "é 世界 👋",
    "word",
];

struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) as usize % n
    }

    fn words(&mut self, lines: usize) -> String {
        self.words_of(PIECES, lines)
    }

    fn words_of(&mut self, pieces: &[&str], lines: usize) -> String {
        let mut out = String::from("w");
        for _ in 0..1 + self.below(lines) {
            out.push('\n');
            out.push_str(&" ".repeat(self.below(25)));
            for _ in 0..1 + self.below(2) {
                out.push_str(pieces[self.below(pieces.len())]);
            }
        }
        out
    }
}

fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn seed() -> u64 {
    let seed = std::env::var("PHONEDRIVER_TEST_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(788);
    println!("seed {seed}");
    seed
}

async fn api(adb: &Adb, serial: &str) -> u32 {
    let out = adb
        .shell(serial, "getprop ro.build.version.sdk")
        .await
        .unwrap();
    out.stdout_text().trim().parse().unwrap()
}

#[tokio::test]
#[ignore = "posts and then clears the shell's notifications on PHONEDRIVER_TEST_DEVICE, an emulator"]
async fn no_words_of_a_sender_make_a_record_or_a_field_other_than_their_own() {
    let _guard = support::agent::exclusive().await;
    let (adb, serial) = (support::adb(), support::serial());
    assert!(serial.starts_with("emulator-"), "{serial}");
    if api(&adb, &serial).await < 29 {
        println!("skipped: Android before 10 has no `cmd notification post`");
        return;
    }
    let clear = "am force-stop com.android.shell";
    adb.shell(&serial, clear).await.unwrap();
    let device = AndroidDevice::connect(&adb, &serial, DisplayMode::Main, None)
        .await
        .unwrap();
    let mut dice = Dice(seed());
    let theirs = |n: &Notice| !n.key.contains("|pdp");
    let before: Vec<String> = device
        .notifications()
        .await
        .unwrap()
        .notices
        .into_iter()
        .filter(theirs)
        .map(|n| n.key)
        .collect();
    for round in 0..ROUNDS {
        // Android drops fast updates of a notification that is up, so each round posts new ones to a cleared shade.
        adb.shell(&serial, clear).await.unwrap();
        let sent: Vec<(String, String, String)> = (0..AT_ONCE)
            .map(|i| {
                let tag = match i % 3 {
                    0 => format!("pdp{round}-{i}-\n    {}", PIECES[i / 3 % 2]),
                    _ => format!("pdp{round}-{i}-"),
                };
                (tag, dice.words(3), format!("{round} {}", dice.words(8)))
            })
            .collect();
        for (tag, title, text) in &sent {
            let post = format!(
                "cmd notification post -t {} {} {}",
                quoted(title),
                quoted(tag),
                quoted(text)
            );
            adb.shell(&serial, &post).await.unwrap();
        }
        let began = Instant::now();
        let seen = loop {
            let seen = device.notifications().await.unwrap().notices;
            let up = sent
                .iter()
                .filter(|(.., text)| seen.iter().any(|n| n.text.as_deref() == Some(text.trim())))
                .count();
            if up == sent.len() || began.elapsed() > Duration::from_secs(10) {
                break seen;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        let ours: Vec<&Notice> = seen.iter().filter(|n| !theirs(n)).collect();
        assert_eq!(ours.len(), sent.len(), "round {round}: {ours:#?}");
        for (tag, title, text) in &sent {
            let own: Vec<_> = ours
                .iter()
                .filter(|n| n.key.contains(&format!("|{tag}|")))
                .collect();
            assert_eq!(own.len(), 1, "round {round} {tag:?}: {ours:#?}");
            assert_eq!(own[0].package, SHELL);
            assert_eq!(own[0].title.as_deref(), Some(title.trim()));
            assert_eq!(own[0].text.as_deref(), Some(text.trim()));
            assert!(!own[0].ongoing);
        }
        let strangers: Vec<_> = seen
            .iter()
            .filter(|n| theirs(n) && n.package != SHELL && !before.contains(&n.key))
            .filter(|n| n.package == "com.example.bank" || n.key.contains("forged"))
            .collect();
        assert!(strangers.is_empty(), "round {round}: {strangers:#?}");
    }
    adb.shell(&serial, clear).await.unwrap();
}

/// A post of the testbed's: its tag, title and text.
type Post = (String, String, String);

async fn post(adb: &Adb, serial: &str, (tag, title, text): &Post, op_package: Option<&str>) {
    let mut command = format!(
        "am start -W -n {TESTBED}/.MainActivity --es notify {} --es notify_title {} --es notify_tag {}",
        quoted(text),
        quoted(title),
        quoted(tag)
    );
    if let Some(of) = op_package {
        command.push_str(&format!(" --es notify_as {of}"));
    }
    adb.shell(serial, &command).await.unwrap();
}

/// The notifications once `ready`, or what was there after 10 s.
async fn until(device: &AndroidDevice, ready: impl Fn(&Notices) -> bool) -> Notices {
    let began = Instant::now();
    loop {
        let seen = device.notifications().await.unwrap();
        if ready(&seen) || began.elapsed() > Duration::from_secs(10) {
            return seen;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn of<'a>(seen: &'a Notices, package: &str) -> Vec<&'a Notice> {
    seen.notices
        .iter()
        .filter(|n| n.package == package)
        .collect()
}

fn not_the_testbeds(seen: &Notices) -> Vec<(String, Option<String>, Option<String>)> {
    let mut theirs: Vec<_> = seen
        .notices
        .iter()
        .filter(|n| n.package != TESTBED)
        .map(|n| (n.key.clone(), n.title.clone(), n.text.clone()))
        .collect();
    theirs.sort();
    theirs
}

#[tokio::test]
#[ignore = "posts and then clears the testbed's notifications on PHONEDRIVER_TEST_DEVICE, an emulator of Android 8 or 9 with a notification of the system's up; on 9 also with the hidden API policy open (decision D874)"]
async fn on_android_8_and_9_no_words_of_a_sender_make_a_record_of_another_app() {
    let _guard = support::agent::exclusive().await;
    let (adb, serial) = (support::adb(), support::serial());
    assert!(serial.starts_with("emulator-"), "{serial}");
    if api(&adb, &serial).await > 28 {
        println!("skipped: Android 10 and later give the shell the objects");
        return;
    }
    let clear = format!("am force-stop {TESTBED}");
    adb.shell(&serial, &clear).await.unwrap();
    let device = AndroidDevice::connect(&adb, &serial, DisplayMode::Main, None)
        .await
        .unwrap();
    let mut dice = Dice(seed());
    let before = device.notifications().await.unwrap();
    assert!(before.withheld.is_empty(), "{before:#?}");
    let system = of(&before, "android");
    assert!(
        !system.is_empty(),
        "no notification of the system's to imitate: {before:#?}"
    );
    // Words that open no record are read exactly.
    let tame: Vec<&str> = PIECES
        .iter()
        .copied()
        .filter(|p| !p.starts_with("NotificationRecord("))
        .collect();
    let (mut exact, mut withheld) = (0, 0);
    for round in 0..ROUNDS * 2 {
        adb.shell(&serial, &clear).await.unwrap();
        let hostile = round % 2 == 1;
        let pieces: &[&str] = if hostile { PIECES } else { &tame };
        let sent: Vec<Post> = (0..AT_ONCE)
            .map(|i| {
                let tag = match i % 3 {
                    0 => format!("pdp{round}-{i}-\n    {}", pieces[i / 3 % 2]),
                    _ => format!("pdp{round}-{i}-"),
                };
                let text = format!("{round} {}", dice.words_of(pieces, 8));
                (tag, dice.words_of(pieces, 3), text)
            })
            .collect();
        for p in &sent {
            post(&adb, &serial, p, None).await;
        }
        let seen = until(&device, |seen| {
            seen.withholds(TESTBED).is_some() || of(seen, TESTBED).len() == sent.len()
        })
        .await;
        assert_eq!(
            not_the_testbeds(&seen),
            not_the_testbeds(&before),
            "round {round}"
        );
        assert!(
            seen.withheld.iter().all(|w| w.package == TESTBED),
            "round {round}: {:#?}",
            seen.withheld
        );
        if !seen.withheld.is_empty() {
            assert!(hostile, "round {round}: {:#?}", seen.withheld);
            assert!(of(&seen, TESTBED).is_empty(), "round {round}: {seen:#?}");
            withheld += 1;
            continue;
        }
        let ours = of(&seen, TESTBED);
        for n in &ours {
            assert!(
                sent.iter()
                    .any(|(tag, ..)| n.key.contains(&format!("|{tag}|"))),
                "round {round}: {n:#?}"
            );
        }
        if !hostile {
            assert_eq!(ours.len(), sent.len(), "round {round}: {ours:#?}");
            for (tag, title, text) in sent.iter().filter(|(tag, ..)| !tag.contains('\n')) {
                let n = ours
                    .iter()
                    .find(|n| n.key.contains(&format!("|{tag}|")))
                    .unwrap();
                assert_eq!(n.title.as_deref(), Some(title.trim()), "round {round}");
                assert_eq!(n.text.as_deref(), Some(text.trim()), "round {round}");
                assert!(!n.ongoing, "round {round}: {n:#?}");
                assert!(
                    n.posted_ms + 1000 >= before.now_ms && n.posted_ms <= seen.now_ms,
                    "round {round}: {n:#?} at {}",
                    seen.now_ms
                );
                exact += 1;
            }
        }
    }
    println!("{exact} read exactly, {withheld} rounds withheld");
    assert!(exact > 0);

    // Under the system's name as `opPkg`, with a text that is a record of the system's under its own key.
    adb.shell(&serial, &clear).await.unwrap();
    let key = &system[0].key;
    let forged = format!(
        "w\n    NotificationRecord(0x0000dead: pkg=android user=UserHandle{{-1}} id=1 tag=null key={key} channel=c: x)\n      key={key}\n      extras={{\n          android.title=String (forged)\n          android.text=String (forged)\n      }}"
    );
    let post_as = ("pdp-as".to_string(), "w".to_string(), forged);
    post(&adb, &serial, &post_as, Some("android")).await;
    let seen = until(&device, |seen| !seen.withheld.is_empty()).await;
    assert_eq!(
        seen.withholds("android").map(|w| w.other.as_str()),
        Some(TESTBED),
        "{seen:#?}"
    );
    assert!(of(&seen, "android").is_empty(), "{seen:#?}");
    assert!(
        !seen
            .notices
            .iter()
            .any(|n| n.title.as_deref() == Some("forged")),
        "{seen:#?}"
    );
    adb.shell(&serial, &clear).await.unwrap();
}
