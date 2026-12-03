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

fn shown_at(config: bool, keyframe: bool, data: &[u8], pts_us: u64) -> VideoUnit {
    VideoUnit {
        pts_us,
        config,
        keyframe,
        data: data.to_vec(),
    }
}

/// A tap whose screen the device showed 20 ms before the reply, with the picture reaching the daemon 300 ms after
/// it, as the API 37 emulator's encoder sent it under load, and the device's clock read when the first picture came.
/// Returns the `why` after that picture and the tap's end.
async fn picture_after_the_reply(fake: &Arc<FakeDevice>, s: &crate::watch::Served) -> (Value, u64) {
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let pts = 5_000_000;
    let read = std::time::Instant::now();
    fake.set_video_clock(phonedriver_core::device::ClockSample {
        sent: read,
        received: read,
        device_us: pts,
    });
    fake.send_video(shown_at(true, false, &[0, 0, 0, 1, 0x67, 1], pts));
    fake.send_video(shown_at(false, true, &[0, 0, 0, 1, 0x65, 1], pts));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    s.daemon
        .call("agent", "act", crate::watch::tap("Two"))
        .await
        .unwrap();
    let before = why(s).await;
    let key_at = before["video"]["units"][0]["t"].as_u64().unwrap();
    let t1 = before["calls"][1]["t1"].as_u64().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    fake.send_video(shown_at(
        false,
        false,
        &[0, 0, 0, 1, 0x41, 2],
        pts + (t1 - 20 - key_at) * 1000,
    ));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    (why(s).await, t1)
}

#[tokio::test]
async fn a_steps_picture_is_the_screen_it_left_though_the_video_reached_the_daemon_after_its_reply()
{
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]).streaming());
    let s = served(fake.clone()).await;
    let (kept, t1) = picture_after_the_reply(&fake, &s).await;
    let units = kept["video"]["units"].as_array().unwrap();
    assert_eq!(units.len(), 2, "{kept}");
    let placed = units[1]["t"].as_u64().unwrap();
    assert!(
        placed <= t1 && placed + 25 >= t1,
        "the tap's picture is placed at {placed}, the reply at {t1}"
    );
    let tap = &kept["calls"][1];
    assert_eq!(tap["after"]["unit"], 1, "{tap}");
    let older = tap["after"]["older_ms"].as_u64().unwrap_or(0);
    assert!(
        (15..=25).contains(&older),
        "nothing came after the picture and the stream was never caught up, so it is marked as 20 ms older than the reply: {tap}"
    );
}

#[tokio::test]
async fn a_steps_picture_is_not_marked_once_the_stream_has_caught_up_past_its_end() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]).streaming());
    fake.hold_frames(Vec::new());
    let s = served(fake.clone()).await;
    let (kept, _) = picture_after_the_reply(&fake, &s).await;
    let tap = &kept["calls"][1];
    assert_eq!(tap["after"], json!({"unit": 1}), "{tap}");
    assert!(kept["video"]["until"].as_u64().unwrap() >= tap["t1"].as_u64().unwrap());
}

/// Frames of a large change pushed every 60 ms until the test ends, each shown at `shown()`.
fn frames_without_end(
    fake: Arc<FakeDevice>,
    shown: impl Fn() -> Option<std::time::Instant> + Send + 'static,
) {
    tokio::spawn(async move {
        let mut seq = 0;
        loop {
            seq += 1;
            fake.push_frame(phonedriver_core::device::FrameRef {
                seq,
                shown_by: shown(),
                device_us: None,
                changed_area_pt2: 20_000.0,
                changed_box: Some(phonedriver_core::geometry::Rect {
                    x: 0.0,
                    y: 100.0,
                    w: 200.0,
                    h: 100.0,
                }),
            });
            tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        }
    });
}

#[tokio::test]
async fn a_tap_that_changed_nothing_says_so_though_the_earlier_steps_frames_arrive_during_it_as_still_animating_on_the_emulator()
 {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let before = std::time::Instant::now() - std::time::Duration::from_secs(4);
    frames_without_end(fake.clone(), move || Some(before));
    let r = s
        .daemon
        .call("agent", "act", crate::watch::tap("Two"))
        .await
        .unwrap();
    assert_eq!(r["settled"], true, "{r}");
    assert_eq!(r["changed"], false, "{r}");
}

fn stamped(seq: u64, device_us: u64, area: f32) -> phonedriver_core::device::FrameRef {
    phonedriver_core::device::FrameRef {
        seq,
        shown_by: None,
        device_us: Some(device_us),
        changed_area_pt2: area,
        changed_box: Some(phonedriver_core::geometry::Rect {
            x: 0.0,
            y: 100.0,
            w: 400.0,
            h: area / 400.0,
        }),
    }
}

/// The skeleton tap of the second pass's trace (`load3-new`, tap 33): nothing came for 1.5 s, the stream said it was
/// current, and the tap's own frame, shown 133 ms after it, arrived 306 ms after the reply said `no change`. The
/// device had already presented frames up to the moment it was asked (decision D284).
#[tokio::test]
async fn a_tap_whose_frames_are_still_in_the_encoder_when_the_stream_says_current_waits_for_them() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let g = 1_152_752_700;
    fake.push_frame(stamped(1, g - 2_000_000, 0.0));
    fake.stuck_frames(
        g + 1_510_000,
        vec![
            stamped(2, g + 41_000, 0.0),
            stamped(3, g + 133_000, 56_737.0),
            stamped(4, g + 210_000, 13_714.0),
            stamped(5, g + 1_526_000, 18_877.0),
        ],
        std::time::Duration::from_millis(306),
    );
    let r = s
        .daemon
        .call("agent", "act", crate::watch::tap("Two"))
        .await
        .unwrap();
    assert_eq!(r["changed"], true, "{r}");
}

#[tokio::test]
async fn a_stream_without_the_devices_clock_answers_at_once_as_before() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    fake.push_frame(phonedriver_core::device::FrameRef {
        seq: 1,
        ..Default::default()
    });
    fake.stuck_frames(5_000_000, Vec::new(), std::time::Duration::from_secs(10));
    let r = s
        .daemon
        .call("agent", "act", crate::watch::tap("Two"))
        .await
        .unwrap();
    assert_eq!(r["changed"], false, "{r}");
    assert!(r["nochange"].is_null(), "{r}");
    assert!(r["settle_ms"].as_u64().unwrap() < 1_000, "{r}");
}

#[tokio::test]
async fn a_tap_whose_stream_never_reaches_what_the_device_presented_says_the_video_is_behind() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    fake.push_frame(stamped(1, 4_000_000, 0.0));
    fake.stuck_frames(5_000_000, Vec::new(), std::time::Duration::from_secs(10));
    let r = s
        .daemon
        .call("agent", "act", crate::watch::tap("Two"))
        .await
        .unwrap();
    assert_eq!(r["changed"], false, "{r}");
    assert_eq!(r["nochange"]["reason"], "behind", "{r}");
    assert_eq!(r["nochange"]["ms"], 1_000, "{r}");
    let ms = r["settle_ms"].as_u64().unwrap();
    assert!(
        (2_000..3_500).contains(&ms),
        "the hold is bounded at 2 s: {r}"
    );
}

#[tokio::test]
async fn a_tap_whose_stream_does_not_answer_the_catch_up_says_the_video_is_behind() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    fake.catch_up_unanswered(std::time::Duration::from_millis(1_500));
    let r = s
        .daemon
        .call("agent", "act", crate::watch::tap("Two"))
        .await
        .unwrap();
    assert_eq!(r["changed"], false, "{r}");
    assert_eq!(r["nochange"]["reason"], "behind", "{r}");
    assert!(r["nochange"]["ms"].as_u64().unwrap() >= 1_500, "{r}");
}

/// The sick emulator of D321: a scroll's frames reached the daemon 8 s after the screen showed them, and the settle,
/// asking whether the stream was current, waited as long as the agent said the stream was behind.
#[tokio::test]
async fn a_tap_whose_stream_catches_up_eight_seconds_late_answers_inside_its_timeout() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    fake.catch_up_late(
        std::time::Duration::from_secs(8),
        vec![stamped(2, 9_000_000, 22_178.0)],
    );
    let r = s
        .daemon
        .call("agent", "act", crate::watch::tap("Two"))
        .await
        .unwrap();
    let ms = r["settle_ms"].as_u64().unwrap();
    assert!(ms <= 5_500, "a settle keeps to its 5 s: {r}");
    assert_eq!(r["nochange"]["reason"], "behind", "{r}");
}

#[tokio::test]
async fn a_tap_whose_stream_catches_up_inside_the_time_left_counts_its_late_frame() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    fake.catch_up_late(
        std::time::Duration::from_secs(1),
        vec![stamped(2, 9_000_000, 56_737.0)],
    );
    let r = s
        .daemon
        .call("agent", "act", crate::watch::tap("Two"))
        .await
        .unwrap();
    assert_eq!(r["changed"], true, "{r}");
}

/// A catch-up delivers the frames it held at once, and the settle reads each: the tap's change is in the first of
/// them and the last changed nothing. Read through a one-slot channel, only the last was seen and the tap replied
/// that it changed nothing.
#[tokio::test]
async fn frames_a_catch_up_delivers_together_are_each_read() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    fake.catch_up_late(
        std::time::Duration::from_millis(300),
        vec![stamped(2, 9_000_000, 56_737.0), stamped(3, 9_016_000, 0.0)],
    );
    let r = s
        .daemon
        .call("agent", "act", crate::watch::tap("Two"))
        .await
        .unwrap();
    assert_eq!(r["changed"], true, "{r}");
}

/// Both can be true at once: the screen was still changing when the settle gave up, and the stream was behind.
#[tokio::test]
async fn a_screen_that_moves_while_the_stream_is_behind_says_both() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    fake.catch_up_unanswered(std::time::Duration::from_millis(1_500));
    let later = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        frames_without_end(later, || Some(std::time::Instant::now()));
    });
    let r = s
        .daemon
        .call("agent", "act", crate::watch::tap("Two"))
        .await
        .unwrap();
    assert_eq!(r["settled"], false, "{r}");
    assert_eq!(r["nochange"]["reason"], "behind", "{r}");
}

#[tokio::test]
async fn a_dead_tap_whose_frames_already_reach_what_the_device_presented_does_not_wait() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    fake.push_frame(stamped(1, 5_000_000, 0.0));
    fake.stuck_frames(4_900_000, Vec::new(), std::time::Duration::from_secs(10));
    let r = s
        .daemon
        .call("agent", "act", crate::watch::tap("Two"))
        .await
        .unwrap();
    assert_eq!(r["changed"], false, "{r}");
    assert!(r["nochange"].is_null(), "{r}");
    assert!(r["settle_ms"].as_u64().unwrap() < 1_000, "{r}");
}

#[tokio::test]
async fn a_screen_that_moves_during_the_tap_still_says_still_animating() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    frames_without_end(fake.clone(), || Some(std::time::Instant::now()));
    let r = s
        .daemon
        .call("agent", "act", crate::watch::tap("Two"))
        .await
        .unwrap();
    assert_eq!(r["settled"], false, "{r}");
}
