use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use phonedriver::daemon::notify::Notice;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device, DeviceCore};
use phonedriver_core::error::{Error, UserAction};
use serde_json::json;

use crate::fakes::OneDevice;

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
}
