use crate::fakes;
use crate::replay::{run, served_from};

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use assert_cmd::cargo::cargo_bin;
use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::{DeviceSource, Listed};
use phonedriver_core::device::{AppOp, Capabilities, Device, DeviceCore, Image, ImageFormat};
use phonedriver_core::env::EnvStep;
use phonedriver_core::error::Error;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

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

async fn bench(devices: &[&Arc<FakeDevice>]) -> (tempfile::TempDir, PathBuf) {
    served_from(Arc::new(Several(
        devices
            .iter()
            .map(|d| ((*d).clone(), "Android 17"))
            .collect(),
    )))
    .await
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

    fn met(&self) -> bool {
        self.inside.lock().unwrap().1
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

fn fake(id: &str, shot: Image) -> Arc<FakeDevice> {
    let fake = Arc::new(
        FakeDevice::new(vec![tree(&["One"])])
            .lacking(Capabilities::FRAMES)
            .with_id(id)
            .with_screenshot(shot),
    );
    fake.with_env(&[
        ("locale", Some("en-US")),
        ("animations", Some("1.0/1.0/null")),
    ]);
    fake.with_demo(&[("global/sysui_demo_allowed", Some("0"))]);
    fake.install(&[("dev.x", "Shop")]);
    fake
}

fn phone(id: &str) -> Arc<FakeDevice> {
    fake(id, picture(1080, 1920))
}

fn locale(fake: &FakeDevice) -> Option<String> {
    fake.env_values().unwrap().get("locale").cloned().flatten()
}

fn as_it_was(fake: &FakeDevice) {
    let env = fake.env_values().unwrap();
    assert_eq!(env["locale"].as_deref(), Some("en-US"), "{env:?}");
    assert_eq!(env.get("size").cloned().flatten(), None, "{env:?}");
    assert_eq!(
        env["animations"].as_deref(),
        Some("1.0/1.0/null"),
        "{env:?}"
    );
    let demo = fake.demo_values().unwrap();
    assert_ne!(
        demo.get("global/sysui_tuner_demo_on").cloned().flatten(),
        Some("1".into()),
        "{demo:?}"
    );
}

fn launch_step() -> String {
    json!({"method": "act", "params": {"action": {"kind": "launch", "app": "dev.x", "restart": true}}, "summary": "l"}).to_string()
}

fn wait_step(text: &str, timeout_ms: u64) -> String {
    json!({"method": "wait", "params": {"condition": {"appears": {"role": null, "text": text}}, "timeout_ms": timeout_ms}, "summary": "w"}).to_string()
}

fn shot_step(name: &str) -> String {
    json!({"method": "shot", "params": {"name": name}}).to_string()
}

fn steps(home: &Path, name: &str, lines: &[String]) -> String {
    let path = home.join(name);
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    path.to_str().unwrap().to_string()
}

fn under(home: &tempfile::TempDir, name: &str) -> String {
    home.path().join(name).to_str().unwrap().to_string()
}

fn manifest(out: &str) -> (String, Value) {
    let text = std::fs::read_to_string(format!("{out}/manifest.json")).unwrap_or_default();
    let value = serde_json::from_str(&text).unwrap_or_default();
    (text, value)
}

fn listed(manifest: &Value) -> Vec<(String, String, String)> {
    manifest["shots"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| {
            let of = |k: &str| s[k].as_str().unwrap_or_default().to_string();
            (of("size"), of("locale"), of("name"))
        })
        .collect()
}

fn sessions(home: &Path, device: &str, method: &str) -> BTreeSet<String> {
    std::fs::read_dir(home.join("traces"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| std::fs::read_to_string(f.path()).ok())
        .flat_map(|text| {
            text.lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .collect::<Vec<_>>()
        })
        .filter(|l| l["method"] == method && l["device"] == device)
        .filter_map(|l| l["session"].as_str().map(str::to_string))
        .collect()
}

fn pinned(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Env(EnvStep::Put(_))))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn store_shots_on_two_devices_replays_at_once_each_in_its_own_session_and_sorts_the_manifest()
{
    let (a, b) = (phone(A), phone(B));
    a.set_hardware_serial("EMULATOR37X2X13X0");
    b.set_hardware_serial("EMULATOR37X2X13X0");
    let meet = Arc::new(Meet::default());
    for d in [&a, &b] {
        let meet = meet.clone();
        d.on_launch(move |_| {
            meet.arrive();
            None
        });
    }
    let (home, socket) = bench(&[&a, &b]).await;
    let file = steps(
        home.path(),
        "run.steps",
        &[
            launch_step(),
            wait_step("One", 2000),
            shot_step("b-second"),
            shot_step("a-first"),
        ],
    );
    let (ok, said) = run(&home, &socket, &["expect", "dismiss:\"Not now\""]).await;
    assert!(ok, "{said}");
    let (ok, said) = run(&home, &socket, &["--device", A, "snapshot"]).await;
    assert!(ok, "{said}");
    let on = format!("{A},{B}");
    let shoot = |out: String| {
        let (file, on) = (file.clone(), on.clone());
        let (home, socket) = (&home, &socket);
        async move {
            run(
                home,
                socket,
                &[
                    "store-shots",
                    "run",
                    &file,
                    "--on",
                    &on,
                    "--sizes",
                    "android-tablet-10,android-phone",
                    "--locales",
                    "en-US,de-DE",
                    "--out",
                    &out,
                ],
            )
            .await
        }
    };
    b.launch_lasts(Duration::from_millis(600));
    let first = under(&home, "first");
    let (ok, said) = shoot(first.clone()).await;
    assert!(ok, "{said}");
    assert!(
        said.contains("8 pictures") && said.contains("on 2 devices"),
        "{said}"
    );
    assert!(
        meet.met(),
        "the devices never replayed at the same time: {said}"
    );

    let (text, got) = manifest(&first);
    let mut want = Vec::new();
    for size in ["android-phone", "android-tablet-10"] {
        for l in ["de-DE", "en-US"] {
            for name in ["a-first", "b-second"] {
                want.push((size.to_string(), l.to_string(), name.to_string()));
            }
        }
    }
    assert_eq!(listed(&got), want, "{text}");
    assert_eq!(got["devices"], json!([A, B]), "{text}");
    for (size, l, name) in want {
        assert!(
            Path::new(&first)
                .join(size)
                .join(l)
                .join(format!("{name}.png"))
                .exists()
        );
    }

    let of_a = sessions(home.path(), A, "env");
    let of_b = sessions(home.path(), B, "env");
    assert_eq!((of_a.len(), of_b.len()), (1, 1), "{of_a:?} {of_b:?}");
    assert!(of_a.is_disjoint(&of_b), "{of_a:?} {of_b:?}");
    assert!(!of_a.contains("default") && !of_b.contains("default"));
    let (worker_a, worker_b) = (of_a.first().unwrap(), of_b.first().unwrap());
    for worker in [worker_a, worker_b] {
        let (ok, said) = run(&home, &socket, &["--session", worker, "expect"]).await;
        assert!(ok && said.contains("Not now"), "{worker}: {said}");
    }
    as_it_was(&a);
    as_it_was(&b);
    for d in [A, B] {
        let (ok, said) = run(&home, &socket, &["--device", d, "snapshot"]).await;
        assert!(ok, "{d} is still held after the run: {said}");
    }

    a.launch_lasts(Duration::from_millis(600));
    b.launch_lasts(Duration::ZERO);
    let second = under(&home, "second");
    let (ok, said) = shoot(second.clone()).await;
    assert!(ok, "{said}");
    assert_eq!(manifest(&second).0, text);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn store_shots_on_keeps_every_picture_it_could_take_when_a_run_fails() {
    let (a, b) = (phone(A), phone(B));
    for d in [&a, &b] {
        let me: Weak<FakeDevice> = Arc::downgrade(d);
        d.on_launch(move |_| {
            let shown = match locale(&*me.upgrade()?).as_deref() {
                Some("de-DE") => "Eins",
                _ => "One",
            };
            Some(vec![tree(&[shown])])
        });
    }
    let (home, socket) = bench(&[&a, &b]).await;
    let file = steps(
        home.path(),
        "run.steps",
        &[launch_step(), wait_step("One", 400), shot_step("home")],
    );
    let out = under(&home, "out");
    let (ok, said) = run(
        &home,
        &socket,
        &[
            "store-shots",
            "run",
            &file,
            "--on",
            &format!("{A},{B}"),
            "--sizes",
            "android-phone",
            "--locales",
            "en-US,de-DE,fr-FR,ja-JP",
            "--out",
            &out,
        ],
    )
    .await;
    assert!(!ok && said.contains("3 pictures"), "{said}");
    assert!(
        said.contains("android-phone de-DE on android:emulator-55"),
        "{said}"
    );
    assert!(!said.contains("error:"), "{said}");
    let (text, got) = manifest(&out);
    let taken: Vec<String> = listed(&got).into_iter().map(|s| s.1).collect();
    assert_eq!(taken, ["en-US", "fr-FR", "ja-JP"], "{text}");
    assert_eq!(got["failures"].as_array().map(Vec::len), Some(1), "{text}");
    assert_eq!(got["failures"][0]["locale"], "de-DE", "{text}");
    as_it_was(&a);
    as_it_was(&b);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn store_shots_on_gives_what_a_device_cannot_pin_to_one_that_can() {
    let (a, held) = (phone(A), phone(PHONE));
    let (home, socket) = bench(&[&held, &a]).await;
    let file = steps(
        home.path(),
        "run.steps",
        &[launch_step(), wait_step("One", 2000), shot_step("home")],
    );
    let out = under(&home, "out");
    let (ok, said) = run(
        &home,
        &socket,
        &[
            "store-shots",
            "run",
            &file,
            "--on",
            &format!("{PHONE},{A}"),
            "--sizes",
            "android-phone",
            "--locales",
            "en-US,de-DE,fr-FR",
            "--out",
            &out,
        ],
    )
    .await;
    assert!(ok && said.contains("3 pictures"), "{said}");
    assert!(
        said.contains(&format!("on {PHONE}")) && said.contains("another device took it"),
        "{said}"
    );
    assert_eq!(listed(&manifest(&out).1).len(), 3);
    assert_eq!(pinned(&held), 0);
    as_it_was(&a);

    let other = phone("android:R59N");
    let (home, socket) = bench(&[&held, &other]).await;
    let file = steps(
        home.path(),
        "run.steps",
        &[launch_step(), shot_step("home")],
    );
    let out = under(&home, "out");
    let (ok, said) = run(
        &home,
        &socket,
        &[
            "store-shots",
            "run",
            &file,
            "--on",
            &format!("{PHONE},android:R59N"),
            "--sizes",
            "android-phone",
            "--locales",
            "en-US,de-DE",
            "--out",
            &out,
        ],
    )
    .await;
    assert!(!ok && said.contains("0 pictures"), "{said}");
    assert_eq!(
        manifest(&out).1["failures"].as_array().map(Vec::len),
        Some(2),
        "{said}"
    );
    assert!(
        held.calls()
            .iter()
            .all(|c| !matches!(c, Call::Env(EnvStep::Put(_))))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn store_shots_on_gives_each_apple_size_to_the_device_that_has_it() {
    let (pad, handset) = (
        fake("sim:PAD", picture(2064, 2752)),
        fake("sim:PHONE", picture(1206, 2622)),
    );
    let (home, socket) = bench(&[&pad, &handset]).await;
    let file = steps(
        home.path(),
        "run.steps",
        &[launch_step(), shot_step("home")],
    );
    let out = under(&home, "out");
    let (ok, said) = run(
        &home,
        &socket,
        &[
            "store-shots",
            "run",
            &file,
            "--on",
            "sim:PAD,sim:PHONE",
            "--sizes",
            "iphone-6.3,ipad-13",
            "--locales",
            "en-US,de-DE",
            "--out",
            &out,
        ],
    )
    .await;
    assert!(
        ok && said.contains("4 pictures") && said.contains("4 at the store size"),
        "{said}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn store_shots_on_refuses_a_list_it_cannot_work_before_anything_is_pinned() {
    let (a, b, sim) = (phone(A), phone(B), phone("sim:ONE"));
    let (home, socket) = bench(&[&a, &b, &sim]).await;
    let file = steps(
        home.path(),
        "run.steps",
        &[launch_step(), shot_step("home")],
    );
    let out = under(&home, "out");
    let cases = [
        (
            format!("emulator-5554,{A}"),
            "android-phone",
            "names android:emulator-5554 twice",
        ),
        (
            format!("{A},{B}"),
            "iphone-6.3",
            "iphone-6.3 is an App Store size",
        ),
        (
            format!("{A},sim:ONE"),
            "android-phone",
            "sim:ONE takes none of the sizes",
        ),
        (format!("{A},android:absent"), "android-phone", "absent"),
    ];
    for (on, size, says) in cases {
        let (ok, said) = run(
            &home,
            &socket,
            &[
                "store-shots",
                "run",
                &file,
                "--on",
                &on,
                "--sizes",
                size,
                "--out",
                &out,
            ],
        )
        .await;
        assert!(!ok && said.contains(says), "{on} {size}: {said}");
    }
    for d in [&a, &b, &sim] {
        assert_eq!(pinned(d), 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn store_shots_on_a_killed_run_leaves_no_device_pinned() {
    let (a, b) = (phone(A), phone(B));
    let (home, socket) = bench(&[&a, &b]).await;
    let file = steps(
        home.path(),
        "run.steps",
        &[wait_step("Never", 60_000), shot_step("home")],
    );
    let mut child = std::process::Command::new(cargo_bin("phonedriver"))
        .env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", &socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .args(["store-shots", "run", &file, "--on", &format!("{A},{B}")])
        .args([
            "--sizes",
            "android-phone",
            "--locales",
            "de-DE,fr-FR",
            "--out",
        ])
        .arg(under(&home, "out"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let both_pinned = |want: bool| {
        [&a, &b]
            .iter()
            .all(|d| (locale(d).as_deref() != Some("en-US")) == want)
    };
    let started = Instant::now();
    while !both_pinned(true) {
        assert!(
            started.elapsed().as_secs() < 30,
            "the two devices were never pinned together"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let killed = Instant::now();
    while !both_pinned(false) {
        assert!(
            killed.elapsed().as_secs() < 90,
            "a pin of the killed run is still there"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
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

fn without_times(out: &str) -> Value {
    let text = std::fs::read_to_string(format!("{out}/report.json")).unwrap_or_default();
    let mut report: Value = serde_json::from_str(&text).unwrap_or_default();
    if let Some(fields) = report.as_object_mut() {
        for timing in ["settle_ms", "stall_ms", "drawn_ms"] {
            fields.remove(timing);
        }
    }
    report
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn diff_builds_on_two_devices_runs_each_pair_on_one_of_them_at_once_in_turns() {
    let (a, b) = (
        app_device(A, picture(360, 800)),
        app_device(B, picture(360, 800)),
    );
    let meet = Arc::new(Meet::default());
    builds_label(&a, Some(meet.clone()));
    builds_label(&b, Some(meet.clone()));
    let (home, socket) = bench(&[&a, &b]).await;
    let (flow, old, new) = build_files(&home);
    let (ok, said) = run(&home, &socket, &["--device", A, "snapshot"]).await;
    assert!(ok, "{said}");
    let out = under(&home, "report");
    let (ok, said) = run(
        &home,
        &socket,
        &[
            "diff-builds",
            &flow,
            "--old",
            &old,
            "--new",
            &new,
            "--on",
            &format!("{A},{B}"),
            "--out",
            &out,
        ],
    )
    .await;
    assert!(
        !ok && said.contains("\"Pay\" now reads \"Pay now\""),
        "{said}"
    );
    assert!(
        said.contains("3 runs of each, in pairs on 2 devices"),
        "{said}"
    );
    assert!(meet.met(), "the devices never ran at the same time: {said}");
    assert_eq!(
        installed(&a),
        ["old.apk", "new.apk", "old.apk", "new.apk"],
        "{said}"
    );
    assert_eq!(installed(&b), ["old.apk", "new.apk"], "{said}");
    let report = without_times(&out);
    assert_eq!(report["devices"], json!([A, B, A]), "{report}");
    for file in ["report.html", "summary.md", "step-1.png"] {
        assert!(Path::new(&out).join(file).exists(), "{file}");
    }
    let of_a = sessions(home.path(), A, "env");
    let of_b = sessions(home.path(), B, "env");
    assert_eq!((of_a.len(), of_b.len()), (1, 1), "{of_a:?} {of_b:?}");
    assert!(
        of_a.is_disjoint(&of_b) && !of_a.contains("default"),
        "{of_a:?} {of_b:?}"
    );
    for d in [&a, &b] {
        assert_eq!(
            d.env_values().unwrap()["animations"].as_deref(),
            Some("1.0/1.0/null")
        );
    }
    for d in [A, B] {
        let (ok, said) = run(&home, &socket, &["--device", d, "snapshot"]).await;
        assert!(ok, "{d} is still held after the run: {said}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn diff_builds_on_two_devices_takes_less_time_and_writes_the_same_report_whoever_ends_first()
{
    let (a, b) = (
        app_device(A, picture(360, 800)),
        app_device(B, picture(360, 800)),
    );
    builds_label(&a, None);
    builds_label(&b, None);
    let (home, socket) = bench(&[&a, &b]).await;
    let (flow, old, new) = build_files(&home);
    let compare = |on: String, out: String| {
        let (flow, old, new) = (flow.clone(), old.clone(), new.clone());
        let (home, socket) = (&home, &socket);
        async move {
            let began = Instant::now();
            let (_, said) = run(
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
                    "--runs",
                    "2",
                    "--out",
                    &out,
                ],
            )
            .await;
            (began.elapsed(), said)
        }
    };
    let slow = Duration::from_millis(2500);
    a.launch_lasts(slow);
    b.launch_lasts(slow);
    let (alone, said) = compare(A.into(), under(&home, "alone")).await;
    assert!(said.contains("2 runs of each, in turns"), "{said}");
    assert_eq!(installed(&a), ["old.apk", "new.apk", "old.apk", "new.apk"]);
    assert!(installed(&b).is_empty());
    assert!(without_times(&under(&home, "alone"))["devices"].is_null());

    let (together, said) = compare(format!("{A},{B}"), under(&home, "together")).await;
    assert!(said.contains("in pairs on 2 devices"), "{said}");
    assert!(
        together + Duration::from_secs(3) < alone,
        "one device {alone:?}, two {together:?}"
    );

    b.launch_lasts(Duration::ZERO);
    let (_, said) = compare(format!("{A},{B}"), under(&home, "a-last")).await;
    assert!(said.contains("in pairs on 2 devices"), "{said}");
    a.launch_lasts(Duration::ZERO);
    b.launch_lasts(slow);
    let (_, said) = compare(format!("{A},{B}"), under(&home, "b-last")).await;
    assert!(said.contains("in pairs on 2 devices"), "{said}");
    let (first, second) = (under(&home, "a-last"), under(&home, "b-last"));
    assert_eq!(without_times(&first), without_times(&second));
    for file in ["summary.md", "step-1.png"] {
        assert_eq!(
            std::fs::read(format!("{first}/{file}")).unwrap(),
            std::fs::read(format!("{second}/{file}")).unwrap(),
            "{file}"
        );
    }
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
