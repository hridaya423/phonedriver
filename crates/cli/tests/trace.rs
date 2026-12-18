use crate::fakes;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use fakes::{OneDevice, field_tree, pixel_device, tree};
use phonedriver::daemon::trace::TraceOptions;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::raw::RawTree;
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
