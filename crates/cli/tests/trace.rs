use crate::fakes;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use fakes::{OneDevice, field_tree, pixel_device, tree};
use phonedriver::daemon::trace::TraceOptions;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::FakeDevice;
use proptest::prelude::*;
use serde_json::{Value, json};

fn daemon(trees: Vec<RawTree>, trace: TraceOptions, home: &Path) -> Arc<Daemon> {
    Daemon::with_trace(
        Arc::new(OneDevice(pixel_device(trees))),
        Config {
            home: home.to_path_buf(),
        },
        trace,
    )
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files(&p));
        } else {
            out.push(p);
        }
    }
    out.sort();
    out
}

fn lines(home: &Path) -> Vec<Value> {
    let traces: Vec<_> = files(&home.join("traces"))
        .into_iter()
        .filter(|f| f.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    assert_eq!(traces.len(), 1, "one trace per session: {traces:?}");
    std::fs::read_to_string(&traces[0])
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn type_secret(text: &str, flag: bool) -> Value {
    json!({"action": {"kind": "type", "text": text, "into": {"ref": "e1"}, "secret": flag}})
}

fn run<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap()
        .block_on(f)
}

/// `heatmap` draws each tap over its own device's screen, so a line says which device the daemon sent the call to,
/// named or not (D667).
#[test]
fn a_line_of_a_call_on_a_device_names_the_device_it_went_to() {
    run(async {
        let home = tempfile::tempdir().unwrap();
        let d = daemon(vec![tree(&["One"])], TraceOptions::default(), home.path());
        d.call("s", "snapshot", json!({})).await.unwrap();
        d.call("s", "devices", json!({})).await.unwrap();
        let lines = lines(home.path());
        assert_eq!(lines[0]["device"], "fake:1", "{lines:?}");
        assert!(lines[1].get("device").is_none(), "{lines:?}");
    })
}

/// The taps of a `batch` are taps of the run: `heatmap` draws them as it draws single ones (D668).
#[tokio::test(flavor = "multi_thread")]
async fn heatmap_draws_the_taps_a_batch_made() {
    let fake = pixel_device(vec![tree(&["One", "Two"])]);
    let (home, socket) = crate::replay::served_from(Arc::new(OneDevice(fake))).await;
    let (ok, shown) = crate::replay::run(
        &home,
        &socket,
        &["batch", "tap One", "press back", "tap Two"],
    )
    .await;
    assert!(ok, "{shown}");
    let out = home.path().join("map.png");
    let args = ["heatmap", "-o", out.to_str().unwrap()];
    let (ok, shown) = crate::replay::run(&home, &socket, &args).await;
    assert!(ok && shown.contains("2 taps"), "{shown}");
}

/// `heatmap` stops drawing a picture under taps once a call reaches another screen, so the line says it did, and a
/// `batch` marks the touches made after a step of its own reached one (D691).
#[test]
fn a_line_says_when_a_call_reached_another_screen() {
    run(async {
        let home = tempfile::tempdir().unwrap();
        let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
        fake.on_gesture(|_| Some(vec![tree(&["Alpha", "Beta", "Gamma", "Delta"])]));
        let d = Daemon::with_trace(
            Arc::new(OneDevice(fake)),
            Config {
                home: home.path().to_path_buf(),
            },
            TraceOptions::default(),
        );
        d.call("s", "snapshot", json!({})).await.unwrap();
        let tap = |text| json!({"kind": "tap", "target": {"text": text}});
        d.call("s", "batch", json!({"steps": [tap("One"), tap("Beta")]}))
            .await
            .unwrap();
        d.call("s", "act", json!({"action": tap("Gamma")}))
            .await
            .unwrap();
        let l = lines(home.path());
        assert_eq!(l[1]["new_screen"], true, "{l:?}");
        assert!(l[1]["touches"][0]["after_new_screen"] != true, "{l:?}");
        assert_eq!(l[1]["touches"][1]["after_new_screen"], true, "{l:?}");
        assert!(l[2].get("new_screen").is_none(), "{l:?}");
    })
}

fn under_a_window_with_no_package() -> RawTree {
    RawTree::from_android_json(
        r#"{"windows":[{"id":1,"type":"application","package":"com.example","layer":1,"bounds":[0,0,360,800]},
        {"id":2,"type":"application","layer":2,"bounds":[0,0,360,80],"title":"Splash Screen com.example"}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"One","b":[0,100,360,160],"f":"vVe","a":["tap"]}]}"#,
        phonedriver_core::geometry::Scale { density: 1.0 },
    )
    .unwrap()
}

/// A claim that something lies over the app is kept with the window list it was made on, so that a window nothing
/// names can be named afterwards (D777).
#[test]
fn a_claim_that_a_window_is_over_the_screen_is_traced_with_the_window_list() {
    run(async {
        let home = tempfile::tempdir().unwrap();
        let d = daemon(
            vec![under_a_window_with_no_package()],
            TraceOptions::default(),
            home.path(),
        );
        d.call("s", "snapshot", json!({})).await.unwrap();
        let tap = json!({"action": {"kind": "tap", "target": {"text": "One"}}});
        let r = d.call("s", "act", tap).await.unwrap();
        let summary = r["summary"].as_str().unwrap();
        assert!(
            summary.ends_with("· another app (unknown) is over the screen"),
            "{r}"
        );
        for line in lines(home.path()) {
            assert_eq!(
                line["claims"][0]["claim"], "another app (unknown)",
                "{line}"
            );
            assert_eq!(
                line["claims"][0]["windows"][1],
                r#"- application layer 2 [0,0,360,80] 0 nodes "Splash Screen com.example""#,
                "{line}"
            );
        }
    })
}

/// A screen that is off draws every window black and has nothing over it. On API 26 the volume panel was still
/// listed, its package gone, in the read after `press lock` (D888).
#[test]
fn nothing_is_claimed_to_hide_or_cover_a_screen_that_is_off() {
    run(async {
        let home = tempfile::tempdir().unwrap();
        let mut off = under_a_window_with_no_package();
        off.screen_off = true;
        let fake = Arc::new(FakeDevice::new(vec![off]));
        fake.set_secure_hidden(true);
        let d = Daemon::with_trace(
            Arc::new(OneDevice(fake)),
            Config {
                home: home.path().to_path_buf(),
            },
            TraceOptions::default(),
        );
        let lock = json!({"action": {"kind": "press", "key": "lock"}});
        let r = d.call("s", "act", lock).await.unwrap();
        let summary = r["summary"].as_str().unwrap();
        assert!(!summary.contains("over the screen"), "{r}");
        let r = d.call("s", "snapshot", json!({})).await.unwrap();
        let text = r["text"].as_str().unwrap();
        assert!(!text.contains("secure content hidden"), "{text}");
        assert!(
            text.contains("hint: the screen is off; any action wakes it first"),
            "{text}"
        );
        for line in lines(home.path()) {
            assert!(line.get("claims").is_none(), "{line}");
        }
    })
}

/// So is a claim that a secure window hid its pixels, with the video frame the claim read (D779).
#[test]
fn a_claim_of_hidden_secure_content_is_traced_with_the_windows_and_the_frame() {
    run(async {
        let home = tempfile::tempdir().unwrap();
        let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]));
        fake.set_secure_hidden(true);
        let d = Daemon::with_trace(
            Arc::new(OneDevice(fake)),
            Config {
                home: home.path().to_path_buf(),
            },
            TraceOptions::default(),
        );
        let r = d.call("s", "snapshot", json!({})).await.unwrap();
        assert!(
            r["text"]
                .as_str()
                .unwrap()
                .contains("secure content hidden"),
            "{r}"
        );
        let l = lines(home.path());
        let claims = l[0]["claims"].as_array().expect("claims");
        assert_eq!(claims.len(), 1, "{l:?}");
        assert_eq!(claims[0]["claim"], "secure content hidden", "{l:?}");
        assert!(
            claims[0]["windows"][0]
                .as_str()
                .unwrap()
                .contains("application"),
            "{l:?}"
        );
        assert!(claims[0]["frame"]["seq"].is_u64(), "{l:?}");
    })
}

#[test]
fn each_request_is_one_line_with_method_params_the_reply_summary_and_ms() {
    run(async {
        let home = tempfile::tempdir().unwrap();
        let d = daemon(
            vec![field_tree("", false), field_tree("abcdefg", false)],
            TraceOptions::default(),
            home.path(),
        );
        d.call("s", "snapshot", json!({"interactive": true}))
            .await
            .unwrap();
        d.call("s", "act", type_secret("abcdefg", true))
            .await
            .unwrap();
        let e = d
            .call(
                "s",
                "act",
                json!({"action": {"kind": "tap", "target": {"ref": "e99"}}}),
            )
            .await
            .unwrap_err();
        let l = lines(home.path());
        assert_eq!(l.len(), 3, "{l:?}");
        assert_eq!(l[0]["method"], "snapshot");
        assert_eq!(l[0]["params"]["interactive"], true);
        assert_eq!(l[1]["method"], "act");
        assert_eq!(l[1]["params"]["action"]["text"], json!({"secret_len": 7}));
        assert_eq!(l[1]["params"]["action"]["into"], json!({"ref": "e1"}));
        assert_eq!(l[1]["reply"], "typed into @e1");
        assert_eq!(l[1]["ok"], true);
        assert_eq!(l[2]["ok"], false);
        assert_eq!(l[2]["reply"], e.message);
        for line in &l {
            assert!(line["ms"].is_u64(), "{line}");
            assert_eq!(line["session"], "s");
        }
    });
}

#[test]
fn a_type_into_a_field_times_finding_it_tapping_it_and_its_focus_apart() {
    run(async {
        let home = tempfile::tempdir().unwrap();
        let d = daemon(
            vec![field_tree("", false), field_tree("abc", false)],
            TraceOptions::default(),
            home.path(),
        );
        d.call("s", "snapshot", json!({})).await.unwrap();
        d.call("s", "act", type_secret("abc", false)).await.unwrap();
        let phases = &lines(home.path())[1]["phases"];
        for part in ["resolve", "input", "focus", "text", "settle"] {
            assert!(phases.get(part).is_some(), "no {part} in {phases}");
        }
    });
}

#[test]
fn typed_text_that_is_not_flagged_secret_is_still_recorded_by_length_only() {
    run(async {
        let home = tempfile::tempdir().unwrap();
        let d = daemon(
            vec![field_tree("", false), field_tree("plain words", false)],
            TraceOptions::default(),
            home.path(),
        );
        d.call("s", "snapshot", json!({})).await.unwrap();
        d.call("s", "act", type_secret("plain words", false))
            .await
            .unwrap();
        let all = std::fs::read_to_string(&files(&home.path().join("traces"))[0]).unwrap();
        assert!(!all.contains("plain words"), "{all}");
        assert!(all.contains("\"text_len\":11"), "{all}");
    });
}

fn every_file_is_free_of(home: &Path, secret: &str) {
    for f in files(home) {
        if f.extension().is_some_and(|e| e == "sock" || e == "png") {
            continue;
        }
        let text = std::fs::read(&f).unwrap();
        assert!(
            !String::from_utf8_lossy(&text).contains(secret),
            "{} holds {secret}",
            f.display()
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn a_secret_never_reaches_a_trace_flagged_or_typed_into_a_secure_field(
        secret in "[A-Za-z0-9]{12}", via_flag in any::<bool>(), full in any::<bool>(),
    ) {
        run(async {
            let home = tempfile::tempdir().unwrap();
            let masked = "•".repeat(12);
            let (before, after) = if via_flag {
                (field_tree("", false), field_tree(&secret, false))
            } else {
                (field_tree("", true), field_tree(&masked, true))
            };
            let d = daemon(
                vec![before, after],
                TraceOptions { full, screens: false },
                home.path(),
            );
            d.call("s", "snapshot", json!({})).await.unwrap();
            let _ = d.call("s", "act", type_secret(&secret, via_flag)).await;
            let _ = d.call("s", "act", type_secret(&secret, via_flag)).await;
            let _ = d.call("s", "clipboard", json!({"set": secret})).await;
            every_file_is_free_of(home.path(), &secret);
        });
    }
}

#[test]
fn a_shell_command_is_traced_but_a_secret_one_is_only_a_length_and_output_is_only_a_length() {
    run(async {
        let home = tempfile::tempdir().unwrap();
        let d = daemon(vec![tree(&["One"])], TraceOptions::default(), home.path());
        d.call(
            "s",
            "shell",
            json!({"command": "settings get system font_scale"}),
        )
        .await
        .unwrap();
        d.call(
            "s",
            "shell",
            json!({"command": "cmd wifi connect-network x wpa2 hunter2hunter2", "secret": true}),
        )
        .await
        .unwrap();
        let all = lines(home.path());
        assert_eq!(
            all[0]["params"]["command"],
            "settings get system font_scale"
        );
        assert_eq!(all[1]["params"]["command"], json!({"secret_len": 46}));
        assert!(all[0]["reply"].as_str().unwrap().starts_with("exit 0, "));
        every_file_is_free_of(home.path(), "hunter2hunter2");
    });
}

#[test]
fn a_remembered_secret_is_masked_in_the_parameters_of_every_method_the_trace_keeps() {
    run(async {
        let home = tempfile::tempdir().unwrap();
        let d = daemon(vec![tree(&["One"])], TraceOptions::default(), home.path());
        d.call(
            "s",
            "shell",
            json!({"command": "otp-C10-778899", "secret": true}),
        )
        .await
        .unwrap();
        let _ = d
            .call(
                "s",
                "app",
                json!({"action": "notify", "app": "Example", "payload": "{\"aps\":{\"alert\":\"Your code is otp-C10-778899\"}}"}),
            )
            .await;
        d.call("s", "shell", json!({"command": "echo otp-C10-778899"}))
            .await
            .unwrap();
        let all = lines(home.path());
        assert_eq!(all.len(), 3, "{all:?}");
        assert_eq!(all[2]["params"]["command"], "echo •••");
        every_file_is_free_of(home.path(), "otp-C10-778899");
    });
}

#[test]
fn with_trace_full_an_action_keeps_what_its_settle_was_fed_and_how_it_ended() {
    run(async {
        for full in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let d = daemon(
                vec![tree(&["Open"])],
                TraceOptions {
                    full,
                    screens: false,
                },
                home.path(),
            );
            d.call("s", "snapshot", json!({})).await.unwrap();
            d.call(
                "s",
                "act",
                json!({"action": {"kind": "tap", "target": {"text": "Open"}}}),
            )
            .await
            .unwrap();
            let tap = &lines(home.path())[1];
            if !full {
                assert!(tap.get("settles").is_none(), "{tap}");
                continue;
            }
            let settle = &tap["settles"][0];
            assert_eq!(settle["expect_ms"], 500.0, "{tap}");
            assert_eq!(settle["quiet_ms"], 250.0, "{tap}");
            assert_eq!(settle["changed"], false, "{tap}");
            assert!(settle["settle_ms"].is_number(), "{tap}");
            assert!(settle["fed"].is_array(), "{tap}");
        }
    });
}

#[test]
fn observation_text_and_text_targets_appear_only_with_trace_full() {
    run(async {
        for full in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let d = daemon(
                vec![tree(&["Open", "Balance 4,512"])],
                TraceOptions {
                    full,
                    screens: false,
                },
                home.path(),
            );
            d.call("s", "snapshot", json!({})).await.unwrap();
            d.call(
                "s",
                "act",
                json!({"action": {"kind": "tap", "target": {"text": "Open"}}}),
            )
            .await
            .unwrap();
            let all = std::fs::read_to_string(&files(&home.path().join("traces"))[0]).unwrap();
            assert_eq!(all.contains("Balance 4,512"), full, "full={full}: {all}");
            assert_eq!(all.contains("\"text\":\"Open\""), full, "{all}");
            if !full {
                assert!(all.contains("\"text_len\":4"), "{all}");
            }
        }
    });
}

#[test]
fn trace_screens_copies_each_screenshot_next_to_the_trace_and_names_it() {
    run(async {
        for screens in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let d = daemon(
                vec![tree(&["One"])],
                TraceOptions {
                    full: false,
                    screens,
                },
                home.path(),
            );
            d.call("s", "screenshot", json!({})).await.unwrap();
            let pngs: Vec<_> = files(&home.path().join("traces"))
                .into_iter()
                .filter(|f| f.extension().is_some_and(|e| e == "png"))
                .collect();
            if screens {
                assert_eq!(pngs.len(), 1);
                let l = lines(home.path());
                assert_eq!(
                    l[0]["screen"],
                    pngs[0].file_name().unwrap().to_str().unwrap()
                );
                assert_eq!(std::fs::read(&pngs[0]).unwrap(), fakes::PNG);
            } else {
                assert!(pngs.is_empty());
                assert!(lines(home.path())[0].get("screen").is_none());
            }
        }
    });
}

#[cfg(unix)]
#[test]
fn the_trace_directory_is_private_to_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    run(async {
        let home = tempfile::tempdir().unwrap();
        let d = daemon(vec![tree(&["One"])], TraceOptions::default(), home.path());
        d.call("s", "snapshot", json!({})).await.unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = home.path().join("traces");
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&files(&dir)[0]), 0o600);
    });
}

#[test]
fn a_trace_file_eight_days_old_is_deleted_on_daemon_start_and_one_of_six_days_stays() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("traces");
    std::fs::create_dir_all(&dir).unwrap();
    let age = |name: &str, days: u64| {
        let f = std::fs::File::create(dir.join(name)).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(days * 24 * 3600))
            .unwrap();
    };
    age("old.jsonl", 8);
    age("old-1.png", 8);
    age("recent.jsonl", 6);
    run(async {
        let _ = daemon(vec![tree(&["One"])], TraceOptions::default(), home.path());
    });
    let left: Vec<_> = files(&dir)
        .iter()
        .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, vec!["recent.jsonl"]);
}
