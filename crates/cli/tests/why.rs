use std::sync::Arc;

use phonedriver_core::device::VideoUnit;
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

use crate::fakes::{field_tree, tree};
use crate::watch::served;

fn unit(config: bool, keyframe: bool, data: &[u8]) -> VideoUnit {
    VideoUnit {
        pts_us: 0,
        config,
        keyframe,
        data: data.to_vec(),
    }
}

async fn why(s: &crate::watch::Served) -> Value {
    s.daemon.call("person", "why", json!({})).await.unwrap()
}

#[tokio::test]
async fn a_tap_is_kept_with_its_reply_the_screen_it_left_and_where_it_landed() {
    let s = served(Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]))).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    s.daemon
        .call(
            "agent",
            "act",
            json!({"action": {"kind": "tap", "target": {"text": "Two"}}}),
        )
        .await
        .unwrap();
    let kept = why(&s).await;
    let calls = kept["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 2, "{kept}");
    let tap = &calls[1];
    assert_eq!(tap["method"], "act");
    assert_eq!(tap["what"], "tap \"Two\"");
    assert!(
        tap["lines"][0]
            .as_str()
            .unwrap()
            .starts_with("tapped @e2 \"Two\""),
        "{tap}"
    );
    assert!(tap["at"]["x"].is_number(), "{tap}");
    assert!(tap["settle_ms"].is_number(), "{tap}");
    assert!(tap["t1"].as_u64().unwrap() >= tap["t0"].as_u64().unwrap());
    let lines: Vec<&str> = tap["screen"]["elements"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["line"].as_str())
        .collect();
    assert!(lines.iter().any(|l| l.contains("\"Two\"")), "{lines:?}");
    assert_eq!(kept["device"], "fake:1");
}

#[tokio::test]
async fn the_devices_own_stream_is_kept_from_a_keyframe() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).streaming());
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    fake.send_video(unit(false, false, &[0, 0, 0, 1, 0x41, 1]));
    fake.send_video(unit(true, false, &[0, 0, 0, 1, 0x67, 1, 2]));
    fake.send_video(unit(false, true, &[0, 0, 0, 1, 0x65, 9]));
    fake.send_video(unit(false, false, &[0, 0, 0, 1, 0x41, 2]));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let kept = why(&s).await;
    let video = &kept["video"];
    assert_eq!(video["config"], "AAAAAWcBAg==", "{video}");
    let units = video["units"].as_array().unwrap();
    assert_eq!(units.len(), 2, "{video}");
    assert_eq!(units[0]["key"], true);
    assert_eq!(units[0]["data"], "AAAAAWUJ");
    assert!(units[1]["t"].as_u64() >= units[0]["t"].as_u64());
}

#[tokio::test]
async fn nothing_is_written_to_disk_until_someone_asks() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]).streaming());
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let marker = b"why-ring-marker-7f3a9c";
    let mut key = vec![0, 0, 0, 1, 0x65];
    key.extend_from_slice(marker);
    fake.send_video(unit(true, false, &[0, 0, 0, 1, 0x67, 1]));
    fake.send_video(unit(false, true, &key));
    for label in ["One", "Two"] {
        s.daemon
            .call(
                "agent",
                "act",
                json!({"action": {"kind": "tap", "target": {"text": label}}}),
            )
            .await
            .unwrap();
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(why(&s).await["video"]["units"][0]["data"].is_string());
    let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &key);
    let mut found = Vec::new();
    for entry in walk(s.home()) {
        let bytes = std::fs::read(&entry).unwrap_or_default();
        if bytes.windows(marker.len()).any(|w| w == marker)
            || String::from_utf8_lossy(&bytes).contains(&encoded)
        {
            found.push(entry);
        }
    }
    assert!(found.is_empty(), "the kept video reached disk: {found:?}");
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[tokio::test]
async fn a_secret_is_in_no_part_of_what_is_kept_short_or_long() {
    for secret in ["Ty0mW4zR8nB3c", "k9!"] {
        let fake = Arc::new(FakeDevice::new(vec![field_tree("", false)]));
        let s = served(fake.clone()).await;
        s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
        s.daemon
            .call(
                "agent",
                "act",
                json!({"action": {"kind": "type", "text": secret, "into": {"text": "Field"}, "secret": true}}),
            )
            .await
            .unwrap();
        fake.set_tree(field_tree(secret, false));
        s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
        let kept = why(&s).await;
        let text = kept.to_string();
        assert_eq!(kept["calls"].as_array().unwrap().len(), 3, "{text}");
        assert!(text.contains("a secret"), "{text}");
        assert!(
            !text.contains(secret),
            "the kept calls hold {secret:?}: {text}"
        );
    }
}

struct OneHungOther(crate::fakes::OneDevice);

#[async_trait::async_trait]
impl phonedriver::daemon::DeviceSource for OneHungOther {
    async fn list(
        &self,
    ) -> Result<Vec<phonedriver::daemon::Listed>, phonedriver_core::error::Error> {
        std::future::pending().await
    }
    async fn list_for(
        &self,
        requested: Option<&str>,
    ) -> Result<Vec<phonedriver::daemon::Listed>, phonedriver_core::error::Error> {
        match requested {
            Some(_) => self.0.list().await,
            None => std::future::pending().await,
        }
    }
    async fn connect(
        &self,
        id: &str,
    ) -> Result<Arc<dyn phonedriver_core::device::Device>, phonedriver_core::error::Error> {
        self.0.connect(id).await
    }
}

#[tokio::test]
async fn why_answers_while_another_device_hangs_where_it_waited_250_s_on_the_emulator() {
    let fake = crate::watch::fake(&["One", "Two"]);
    let s = crate::watch::served_with(Arc::new(OneHungOther(crate::fakes::OneDevice(fake)))).await;
    let device = json!({"device": "fake:1"});
    s.daemon
        .call("agent", "snapshot", device.clone())
        .await
        .unwrap();
    let asked = std::time::Instant::now();
    let kept = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        s.daemon.call("person", "why", device),
    )
    .await
    .expect("why waited on the listing of every device")
    .unwrap();
    assert_eq!(kept["calls"].as_array().unwrap().len(), 1, "{kept}");
    assert!(asked.elapsed() < std::time::Duration::from_secs(3));
}
