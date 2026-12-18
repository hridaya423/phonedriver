use std::time::{Duration, Instant};

use phonedriver_android::adb::Adb;
use phonedriver_android::device::AndroidDevice;
use phonedriver_core::device::{DeviceObserve, DisplayMode};
use phonedriver_core::notice::Notice;

use crate::support;

const SHELL: &str = "com.android.shell";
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
