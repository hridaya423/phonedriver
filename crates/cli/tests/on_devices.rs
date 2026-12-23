use crate::fakes;
use crate::replay::{run, served_from};

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::{DeviceSource, Listed};
use phonedriver_core::device::{AppOp, Capabilities, Device, DeviceCore, Image, ImageFormat};
use phonedriver_core::env::EnvStep;
use phonedriver_core::error::Error;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::json;

const A: &str = "android:emulator-5554";
const B: &str = "android:emulator-5556";
const PHONE: &str = "android:R58M";

struct Several(Vec<(Arc<FakeDevice>, &'static str)>);

#[async_trait]
impl DeviceSource for Several {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(self
            .0
            .iter()
            .map(|(d, os)| Listed {
                id: d.info().id.clone(),
                model: "Fake".into(),
                os: Some((*os).to_string()),
                tier: "fake".into(),
                capabilities: d.info().capabilities,
            })
            .collect())
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        match self.0.iter().find(|(d, _)| d.info().id == id) {
            Some((d, _)) => Ok(d.clone()),
            None => Err(Error::DeviceGone { id: id.into() }),
        }
    }
}

#[derive(Default)]
struct Meet {
    inside: Mutex<(usize, bool)>,
    both: Condvar,
}

impl Meet {
    fn arrive(&self) {
        tokio::task::block_in_place(|| {
            let mut inside = self.inside.lock().unwrap();
            inside.0 += 1;
            if inside.0 >= 2 {
                inside.1 = true;
                self.both.notify_all();
            }
            let (mut inside, _) = self
                .both
                .wait_timeout_while(inside, Duration::from_secs(15), |i| !i.1)
                .unwrap();
            inside.0 -= 1;
        });
    }
}

fn picture(width: u32, height: u32) -> Image {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&vec![128u8; (width * height * 3) as usize])
        .unwrap();
    Image {
        width,
        height,
        format: ImageFormat::Png,
        bytes,
    }
}

fn launch_step() -> String {
    json!({"method": "act", "params": {"action": {"kind": "launch", "app": "dev.x", "restart": true}}, "summary": "l"}).to_string()
}

fn wait_step(text: &str, timeout_ms: u64) -> String {
    json!({"method": "wait", "params": {"condition": {"appears": {"role": null, "text": text}}, "timeout_ms": timeout_ms}, "summary": "w"}).to_string()
}

fn steps(home: &Path, name: &str, lines: &[String]) -> String {
    let path = home.join(name);
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    path.to_str().unwrap().to_string()
}

fn under(home: &tempfile::TempDir, name: &str) -> String {
    home.path().join(name).to_str().unwrap().to_string()
}

fn pinned(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Env(EnvStep::Put(_))))
        .count()
}

fn app_device(id: &str, shot: Image) -> Arc<FakeDevice> {
    let d = Arc::new(
        FakeDevice::new(vec![tree(&["Pay"])])
            .lacking(Capabilities::FRAMES)
            .with_id(id)
            .with_screenshot(shot)
            .with_perf(),
    );
    d.with_env(&[
        ("animations", Some("1.0/1.0/null")),
        ("locale", Some("en-US")),
    ]);
    d.with_demo(&[]);
    d.install(&[("dev.x", "Shop")]);
    d.set_installs(&["dev.x"]);
    d
}

fn builds_label(d: &Arc<FakeDevice>, meet: Option<Arc<Meet>>) {
    let me: Weak<FakeDevice> = Arc::downgrade(d);
    d.on_launch(move |_| {
        if let Some(meet) = &meet {
            meet.arrive();
        }
        let calls = me.upgrade()?.calls();
        let last = calls.iter().rev().find_map(|c| match c {
            Call::Install(path) => Some(path.file_name()?.to_str()?.to_string()),
            _ => None,
        })?;
        let label = if last == "new.apk" { "Pay now" } else { "Pay" };
        let started = format!("started {}", calls.len());
        Some(vec![tree(&[label, &started])])
    });
}

fn installed(d: &FakeDevice) -> Vec<String> {
    d.calls()
        .iter()
        .filter_map(|c| match c {
            Call::Install(path) => Some(path.file_name()?.to_str()?.to_string()),
            _ => None,
        })
        .collect()
}

fn build_files(home: &tempfile::TempDir) -> (String, String, String) {
    for build in ["old.apk", "new.apk"] {
        std::fs::write(home.path().join(build), build).unwrap();
    }
    let flow = steps(
        home.path(),
        "pay.steps",
        &[launch_step(), wait_step("started", 2000)],
    );
    (flow, under(home, "old.apk"), under(home, "new.apk"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn diff_builds_on_refuses_unlike_devices_and_puts_every_device_back_when_one_fails() {
    let (a, b) = (
        app_device(A, picture(360, 800)),
        app_device(B, picture(360, 800)),
    );
    let tablet = app_device("android:emulator-5558", picture(600, 960));
    let older = app_device("android:emulator-5560", picture(360, 800));
    let handheld = app_device(PHONE, picture(360, 800));
    let (home, socket) = served_from(Arc::new(Several(vec![
        (a.clone(), "Android 17"),
        (b.clone(), "Android 17"),
        (tablet.clone(), "Android 17"),
        (older.clone(), "Android 14"),
        (handheld.clone(), "Android 17"),
    ])))
    .await;
    let (flow, old, new) = build_files(&home);
    let out = under(&home, "out");
    let compare = |on: String| {
        let (flow, old, new, out) = (flow.clone(), old.clone(), new.clone(), out.clone());
        let (home, socket) = (&home, &socket);
        async move {
            run(
                home,
                socket,
                &[
                    "diff-builds",
                    &flow,
                    "--old",
                    &old,
                    "--new",
                    &new,
                    "--on",
                    &on,
                    "--out",
                    &out,
                ],
            )
            .await
        }
    };
    for (on, says) in [
        (
            format!("{A},emulator-5554"),
            "names android:emulator-5554 twice",
        ),
        (format!("{A},android:emulator-5558"), "360x800"),
        (format!("{A},android:emulator-5560"), "Android 14"),
        (format!("{A},{PHONE}"), "is a phone or tablet"),
        (format!("{A},winbox/{B}"), "run it on `winbox` itself"),
    ] {
        let (ok, said) = compare(on.clone()).await;
        assert!(!ok && said.contains(says), "{on}: {said}");
    }
    for d in [&a, &b, &tablet, &older, &handheld] {
        assert!(installed(d).is_empty() && pinned(d) == 0, "{:?}", d.calls());
    }

    builds_label(&a, None);
    builds_label(&b, None);
    b.fail_app_ops(vec![Error::Refused {
        detail: "the package manager is gone".into(),
    }]);
    let (ok, said) = compare(format!("{A},{B}")).await;
    assert!(
        !ok && said.contains(&format!("on {B}:")) && said.contains("the package manager is gone"),
        "{said}"
    );
    assert!(!Path::new(&out).join("report.json").exists(), "{said}");
    for d in [&a, &b] {
        assert_eq!(
            d.env_values().unwrap()["animations"].as_deref(),
            Some("1.0/1.0/null")
        );
    }
    assert!(
        b.calls()
            .iter()
            .all(|c| !matches!(c, Call::AppOp(AppOp::Uninstall, _))),
        "{:?}",
        b.calls()
    );
}
