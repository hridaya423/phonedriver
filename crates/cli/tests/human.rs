use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use phonedriver::daemon::notify::Notice;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device, DeviceCore};
use phonedriver_core::error::{Error, UserAction};
use serde_json::json;

use crate::fakes::{OneDevice, pixel_device, tree};

struct Phone {
    name: &'static str,
    locked: AtomicBool,
    inner: OneDevice,
}

#[async_trait]
impl DeviceSource for Phone {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: "fake:1".into(),
            model: self.name.into(),
            os: None,
            tier: "fake".into(),
            capabilities: Capabilities::all(),
        }])
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        if self.locked.load(Ordering::SeqCst) {
            return Err(Error::NeedsUser {
                action: UserAction::UnlockDevice,
            });
        }
        self.inner.connect(id).await
    }
}

fn daemon(
    name: &'static str,
    labels: &[&str],
) -> (Arc<Daemon>, Arc<Phone>, Seen, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let phone = Arc::new(Phone {
        name,
        locked: AtomicBool::new(true),
        inner: OneDevice(pixel_device(vec![tree(labels)])),
    });
    let d = Daemon::new(
        phone.clone(),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let seen = Seen::default();
    let log = seen.0.clone();
    d.notify_with(move |n| log.lock().unwrap().push(n.clone()));
    (d, phone, seen, home)
}

#[derive(Default)]
struct Seen(Arc<Mutex<Vec<Notice>>>);

impl Seen {
    fn bodies(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|n| n.body.clone())
            .collect()
    }
}

async fn settle_tasks() {
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
}

#[tokio::test]
async fn a_locked_phone_notifies_once_however_many_calls_find_it_locked() {
    let (d, phone, seen, _home) = daemon("Pixel 9", &["Home"]);
    for _ in 0..10 {
        let e = d.call("s", "snapshot", json!({})).await.unwrap_err();
        assert_eq!(e.code, -32005);
    }
    settle_tasks().await;
    assert_eq!(
        seen.bodies(),
        ["Pixel 9: Unlock the device, then retry the command."]
    );
    phone.locked.store(false, Ordering::SeqCst);
    d.call("s", "snapshot", json!({})).await.unwrap();
    phone.locked.store(true, Ordering::SeqCst);
    d.call("s", "release", json!({})).await.unwrap();
    d.call("s", "snapshot", json!({})).await.unwrap_err();
    settle_tasks().await;
    assert_eq!(seen.bodies().len(), 2, "{:?}", seen.bodies());
}

#[tokio::test]
async fn a_device_name_with_quotes_and_a_newline_is_one_line_of_the_notice() {
    let (d, _phone, seen, _home) = daemon("Pixel \"9\"\n'; touch /tmp/pwned #", &["Home"]);
    d.call("s", "snapshot", json!({})).await.unwrap_err();
    settle_tasks().await;
    let bodies = seen.bodies();
    assert_eq!(bodies.len(), 1);
    assert!(!bodies[0].contains('\n'), "{bodies:?}");
    assert!(
        bodies[0].starts_with("Pixel \"9\" '; touch /tmp/pwned #: "),
        "{bodies:?}"
    );
}

#[tokio::test]
async fn a_tap_the_guard_holds_notifies_with_its_own_question_and_nothing_else_from_the_screen() {
    let (d, phone, seen, _home) = daemon("Pixel 9", &["Pay €250.00", "Account balance 1,234.56"]);
    phone.locked.store(false, Ordering::SeqCst);
    let e = d
        .call(
            "s",
            "act",
            json!({"action": {"kind": "tap", "target": {"text": "Pay €250.00"}}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, -32019, "{e:?}");
    d.call(
        "s",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Pay €250.00"}}}),
    )
    .await
    .unwrap_err();
    settle_tasks().await;
    let bodies = seen.bodies();
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert!(
        bodies[0].starts_with("Pixel 9: \"Pay €250.00\""),
        "{bodies:?}"
    );
    assert!(!bodies[0].contains("1,234.56"), "{bodies:?}");
}

#[tokio::test]
async fn a_daemon_nobody_turned_notifications_on_for_says_nothing_and_still_answers() {
    let home = tempfile::tempdir().unwrap();
    let phone = Arc::new(Phone {
        name: "Pixel 9",
        locked: AtomicBool::new(true),
        inner: OneDevice(pixel_device(vec![tree(&["Home"])])),
    });
    let d = Daemon::new(
        phone,
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let e = d.call("s", "snapshot", json!({})).await.unwrap_err();
    assert_eq!(e.code, -32005);
}

mod handoff {
    use std::time::Duration;

    use phonedriver_core::device::DeviceEvent;
    use phonedriver_core::raw::RawTree;
    use phonedriver_core::testing::{Call, FakeDevice};

    use super::*;
    use crate::fakes::Pixels;

    fn form(buttons: &[&str], field: Option<(&str, &str, bool)>) -> RawTree {
        let mut nodes = vec![
            r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
                .to_string(),
        ];
        if let Some((label, value, password)) = field {
            let flags = if password { "vVeEFP" } else { "vVeEF" };
            nodes.push(format!(
                r#"{{"p":0,"w":1,"cls":"android.widget.EditText","text":"{value}","desc":"{label}","b":[0,100,360,160],"f":"{flags}","a":["tap","set_text"]}}"#
            ));
        }
        for (i, l) in buttons.iter().enumerate() {
            let top = 200 + 100 * i as i32;
            nodes.push(format!(
                r#"{{"p":0,"w":1,"cls":"android.widget.Button","text":"{l}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
                top + 60
            ));
        }
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
            nodes.join(",")
        );
        RawTree::from_android_json(&json, phonedriver_core::geometry::Scale { density: 1.0 })
            .unwrap()
    }

    struct Bench {
        d: Arc<Daemon>,
        fake: Arc<FakeDevice>,
        seen: Seen,
        home: tempfile::TempDir,
    }

    fn bench(first: RawTree) -> Bench {
        let fake = Arc::new(FakeDevice::new(vec![first]));
        let info = fake.info().clone();
        let home = tempfile::tempdir().unwrap();
        let d = Daemon::new(
            Arc::new(Phone {
                name: "Pixel 9",
                locked: AtomicBool::new(false),
                inner: OneDevice(Arc::new(Pixels(fake.clone(), info))),
            }),
            Config {
                home: home.path().to_path_buf(),
            },
        );
        let seen = Seen::default();
        let log = seen.0.clone();
        d.notify_with(move |n| log.lock().unwrap().push(n.clone()));
        Bench {
            d,
            fake,
            seen,
            home,
        }
    }

    impl Bench {
        fn ask(
            &self,
            until: Option<&str>,
            timeout_ms: u64,
        ) -> tokio::task::JoinHandle<Result<serde_json::Value, phonedriver::daemon::rpc::RpcError>>
        {
            let d = self.d.clone();
            let mut human = json!({"what": "sign in to the bank app"});
            if let Some(text) = until {
                human["until"] = json!({"appears": {"text": text}});
            }
            tokio::spawn(async move {
                d.call(
                    "s",
                    "wait",
                    json!({"condition": {"human": human}, "timeout_ms": timeout_ms}),
                )
                .await
            })
        }

        fn the_person_does(&self, tree: RawTree) {
            self.fake.set_tree(tree);
            self.fake.emit(DeviceEvent::WindowChanged { package: None });
        }

        fn files_hold(&self, text: &str) -> Vec<String> {
            let mut found = Vec::new();
            let mut stack = vec![self.home.path().to_path_buf()];
            while let Some(dir) = stack.pop() {
                for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if std::fs::read(&path)
                        .is_ok_and(|b| String::from_utf8_lossy(&b).contains(text))
                    {
                        found.push(path.display().to_string());
                    }
                }
            }
            found
        }
    }

    async fn pass(ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_handoff_ends_when_the_until_text_shows_and_sends_nothing_to_the_device() {
        let b = bench(form(&["Sign in"], Some(("Email", "", false))));
        let call = b.ask(Some("Accounts"), 180_000);
        pass(2_000).await;
        b.the_person_does(form(
            &["Sign in"],
            Some(("Email", "me@bank.example", false)),
        ));
        pass(5_000).await;
        assert!(!call.is_finished(), "ending before the text showed");
        b.the_person_does(form(&["Accounts", "Transfers"], None));
        let r = call.await.unwrap().unwrap();
        let summary = r["summary"].as_str().unwrap();
        assert!(summary.starts_with("a person finished · 7s"), "{summary}");
        assert_eq!(r["observation"]["kind"], "full", "{r}");
        let text = r["observation"]["text"].as_str().unwrap();
        assert!(text.contains("\"Accounts\""), "{text}");
        assert_eq!(
            b.fake.calls(),
            Vec::<Call>::new(),
            "the agent touched the phone"
        );
        pass(100).await;
        assert_eq!(
            b.seen.bodies(),
            ["Pixel 9: sign in to the bank app"],
            "one notice, naming the device and what to do"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn nobody_is_asked_when_the_screen_already_shows_what_the_person_would_do() {
        let b = bench(form(&["Accounts"], None));
        let r = b.ask(Some("Accounts"), 180_000).await.unwrap().unwrap();
        assert_eq!(
            r["summary"],
            "no person was needed: \"Accounts\" was already on screen"
        );
        pass(100).await;
        assert!(b.seen.bodies().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_handoff_with_no_until_ends_on_another_screen_that_stays_still() {
        let b = bench(form(&["Sign in"], Some(("Email", "", false))));
        let call = b.ask(None, 180_000);
        pass(1_000).await;
        b.the_person_does(form(&["Sign in"], Some(("Email", "m", false))));
        pass(2_000).await;
        b.the_person_does(form(
            &["Sign in"],
            Some(("Email", "me@bank.example", false)),
        ));
        pass(10_000).await;
        assert!(
            !call.is_finished(),
            "typing into the same screen is not leaving it"
        );
        b.the_person_does(form(&["Accounts", "Transfers", "Cards"], None));
        pass(2_000).await;
        assert!(
            !call.is_finished(),
            "the new screen had not been still for 3 s"
        );
        b.the_person_does(form(&["Accounts", "Transfers", "Cards", "Pay"], None));
        pass(2_900).await;
        assert!(!call.is_finished(), "the screen was still changing");
        let r = call.await.unwrap().unwrap();
        assert!(
            r["summary"]
                .as_str()
                .unwrap()
                .starts_with("a person finished"),
            "{r}"
        );
        assert_eq!(r["observation"]["kind"], "full", "{r}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_handoff_nobody_finishes_times_out_naming_what_was_asked() {
        let b = bench(form(&["Sign in"], Some(("Email", "", false))));
        let call = b.ask(Some("Accounts"), 20_000);
        let e = call.await.unwrap().unwrap_err();
        assert_eq!(e.code, -32013, "{e:?}");
        assert!(
            e.message
                .contains("a person to finish: sign in to the bank app"),
            "{}",
            e.message
        );
        let hint = e.data["hint"].as_str().unwrap();
        assert!(hint.contains("person did not finish"), "{hint}");
        assert!(hint.contains("sign in to the bank app"), "{hint}");
        pass(100).await;
        let again = b.ask(Some("Accounts"), 20_000).await.unwrap().unwrap_err();
        assert_eq!(again.code, -32013);
        pass(100).await;
        assert_eq!(b.seen.bodies().len(), 2, "each ask is its own need");
    }

    #[tokio::test(start_paused = true)]
    async fn what_the_person_typed_into_a_secret_field_is_in_no_reply_and_no_file() {
        let b = bench(form(&["Sign in"], Some(("Password", "", true))));
        let call = b.ask(Some("Verify"), 180_000);
        pass(1_000).await;
        b.the_person_does(form(
            &["Verify"],
            Some(("Verification code", "482913", false)),
        ));
        let r = call.await.unwrap().unwrap();
        let text = r["observation"]["text"].as_str().unwrap();
        assert!(text.contains("\"Verify\""), "{text}");
        assert!(!text.contains("482913"), "{text}");
        assert!(!r.to_string().contains("482913"), "{r}");
        let after = b.d.call("s", "snapshot", json!({})).await.unwrap();
        assert!(!after.to_string().contains("482913"), "{after}");
        assert_eq!(b.files_hold("482913"), Vec::<String>::new());
    }

    #[tokio::test(start_paused = true)]
    async fn a_three_character_card_code_the_person_typed_is_in_no_reply_and_no_file() {
        let b = bench(form(&["Pay"], Some(("Security code", "", false))));
        let call = b.ask(Some("Paid"), 180_000);
        pass(1_000).await;
        b.the_person_does(form(&["Paid"], Some(("Security code", "7Qz", false))));
        let r = call.await.unwrap().unwrap();
        assert!(
            !r.to_string().contains("7Qz"),
            "the handoff reply holds the code"
        );
        let after = b.d.call("s", "snapshot", json!({})).await.unwrap();
        assert!(
            !after.to_string().contains("7Qz"),
            "the snapshot after holds the code"
        );
        assert_eq!(b.files_hold("7Qz"), Vec::<String>::new());
    }

    #[tokio::test(start_paused = true)]
    async fn a_password_the_person_typed_is_in_no_reply_and_no_file() {
        let b = bench(form(&["Sign in"], Some(("Password", "", true))));
        let call = b.ask(Some("Accounts"), 180_000);
        pass(1_000).await;
        b.the_person_does(form(
            &["Sign in"],
            Some(("Password", "correct-horse-9", true)),
        ));
        pass(1_000).await;
        b.the_person_does(form(
            &["Accounts"],
            Some(("Password", "correct-horse-9", true)),
        ));
        let r = call.await.unwrap().unwrap();
        assert!(!r.to_string().contains("correct-horse-9"), "{r}");
        let after = b.d.call("s", "snapshot", json!({})).await.unwrap();
        assert!(!after.to_string().contains("correct-horse-9"), "{after}");
        assert_eq!(b.files_hold("correct-horse-9"), Vec::<String>::new());
    }
}
