use crate::fakes;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{
    AppId, Capabilities, ClipboardOp, Device, Gesture, Image, ImageFormat, WebPage,
};
use phonedriver_core::error::Error;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

const SIM: &str = "sim:AAAA";
const ANDROID: &str = "android:emulator-5554";
const IPHONE: &str = "ios:00008110-ABC";
const PHONE: &str = "android:R5CT000000";

struct Many(Vec<(&'static str, Arc<FakeDevice>)>);

#[async_trait]
impl DeviceSource for Many {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(self
            .0
            .iter()
            .map(|(id, d)| Listed {
                id: (*id).into(),
                model: "Fake".into(),
                os: None,
                tier: "fake".into(),
                capabilities: d.info().capabilities,
            })
            .collect())
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        self.0
            .iter()
            .find(|(own, _)| *own == id)
            .map(|(_, d)| d.clone() as Arc<dyn Device>)
            .ok_or_else(|| Error::DeviceGone { id: id.into() })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Bar {
    Compact,
    Shown,
    Focused,
    Notice,
}

fn safari(bar: Bar, field: &str) -> RawTree {
    let nodes = match bar {
        Bar::Notice => r#"{"p":1,"cls":"XCUIElementTypeButton","id":"TranslationButton","text":"Page Menu","b":[94,796,134,836],"f":"vVe","a":["tap"]},{"p":1,"cls":"XCUIElementTypeStaticText","text":"Translation Available","b":[136,806,291,826],"f":"vVe"}"#.to_string(),
        Bar::Compact => r#"{"p":1,"cls":"XCUIElementTypeOther","id":"TabBarItemTitle","text":"Address","sd":"‎example.com","b":[153,837,248,851],"f":"vVe"}"#.to_string(),
        Bar::Shown => r#"{"p":1,"cls":"XCUIElementTypeTextField","id":"TabBarItemTitle","text":"Address","sd":"‎example.com","b":[137,806,264,826],"f":"vVeE","a":["tap"]}"#.to_string(),
        Bar::Focused => format!(
            r#"{{"p":1,"cls":"XCUIElementTypeTextField","id":"URL","text":"Address","sd":{},"b":[20,510,294,558],"f":"vVeFE","a":["tap"]}},{{"p":1,"cls":"XCUIElementTypeButton","id":"CancelBarItemButton","text":"Close","b":[346,510,394,558],"f":"vVe","a":["tap"]}}"#,
            json!(field)
        ),
    };
    let json = format!(
        r#"{{"windows":[{{"id":0,"type":"application","package":"com.apple.mobilesafari","bounds":[0,0,402,874]}}],"nodes":[{{"p":-1,"cls":"XCUIElementTypeApplication","text":"Safari","b":[0,0,402,874],"f":"vVe"}},{{"p":0,"cls":"XCUIElementTypeWindow","b":[0,0,402,874],"f":"vVe"}},{nodes}]}}"#
    );
    RawTree::from_ios_json(&json).unwrap()
}

/// A Safari whose bar answers taps as the iOS 26.5 Simulator's did: a compact bar grows, the bar's field takes the
/// focus and shows the whole address, the first Close is dropped while the field still rises, and the next gives the
/// page back.
fn safari_device(start: Bar, field: &'static str) -> Arc<FakeDevice> {
    safari_after(0, start, field)
}

/// The same, whose first `notices` reads show the notice Safari puts where the bar was for about a second after a
/// page in another language loads.
fn safari_after(notices: usize, start: Bar, field: &'static str) -> Arc<FakeDevice> {
    safari_that(notices, 0, start, field)
}

/// The same, which drops the first `dropped` taps on its bar, as the iOS 27.0 Simulator did with a tap sent right
/// after the field closed.
fn safari_that(notices: usize, dropped: usize, start: Bar, field: &'static str) -> Arc<FakeDevice> {
    let mut trees = vec![safari(Bar::Notice, field); notices];
    trees.push(safari(start, field));
    Arc::new(answering(
        FakeDevice::new(trees).with_id(SIM),
        dropped,
        start,
        field,
    ))
}

/// The same Safari on an iPhone.
fn safari_iphone(field: &'static str) -> Arc<FakeDevice> {
    let fake = FakeDevice::new(vec![safari(Bar::Shown, field)]).with_id(IPHONE);
    Arc::new(answering(fake, 0, Bar::Shown, field))
}

fn answering(fake: FakeDevice, dropped: usize, start: Bar, field: &'static str) -> FakeDevice {
    let to_drop = Mutex::new(dropped);
    let bar = Mutex::new(start);
    let rising = std::sync::atomic::AtomicBool::new(false);
    fake.on_gesture(move |g: &Gesture| {
        let at = g.fingers[0][0].at;
        let mut bar = bar.lock().unwrap();
        let mut left = to_drop.lock().unwrap();
        if *bar != Bar::Focused && *left > 0 {
            *left -= 1;
            return None;
        }
        let next = match *bar {
            Bar::Compact if at.y > 830.0 => Bar::Shown,
            Bar::Shown if (806.0..826.0).contains(&at.y) => {
                rising.store(true, Ordering::SeqCst);
                Bar::Focused
            }
            Bar::Focused if at.x > 340.0 && !rising.swap(false, Ordering::SeqCst) => Bar::Shown,
            _ => return None,
        };
        *bar = next;
        Some(vec![safari(next, field)])
    });
    fake
}

fn android() -> Arc<FakeDevice> {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["Home"])]).with_id(ANDROID));
    fake.set_foreground(Some(AppId("com.android.chrome".into())));
    fake
}

fn chrome_on(url: &str) -> Arc<FakeDevice> {
    let fake = android();
    fake.show_page(WebPage {
        title: "A page".into(),
        url: url.into(),
        text: "words".into(),
    });
    fake
}

async fn put(fake: &FakeDevice, text: &str) {
    fake.clipboard(ClipboardOp::Set(text.into())).await.unwrap();
}

async fn held(fake: &FakeDevice) -> Option<String> {
    fake.clipboard(ClipboardOp::Get).await.unwrap()
}

struct Rig {
    d: Arc<Daemon>,
    home: tempfile::TempDir,
    socket: std::path::PathBuf,
}

async fn rig(devices: Vec<(&'static str, Arc<FakeDevice>)>) -> Rig {
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(Many(devices)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let socket = if cfg!(windows) {
        std::path::PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{}-beam",
            std::process::id(),
            home.path().file_name().unwrap().to_string_lossy()
        ))
    } else {
        home.path().join("run").join("d.sock")
    };
    let listener = phonedriver::daemon::socket::listen(&socket).await.unwrap();
    tokio::spawn(d.clone().serve_on(listener));
    Rig { d, home, socket }
}

impl Rig {
    async fn cli(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let mut c = assert_cmd::Command::cargo_bin("phonedriver").unwrap();
        c.env("PHONEDRIVER_HOME", self.home.path())
            .env("PHONEDRIVER_SOCKET", &self.socket)
            .env_remove("PHONEDRIVER_SESSION")
            .env_remove("PHONEDRIVER_DEVICE")
            .env_remove("CI")
            .current_dir(self.home.path())
            .args(["--session", "s"])
            .args(args);
        let out = tokio::task::spawn_blocking(move || c.output().unwrap())
            .await
            .unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    async fn beam(&self, from: &str, to: &str, kind: &[&str]) -> (Option<i32>, String, String) {
        let mut args = vec!["beam", "--from", from, "--to", to];
        args.extend(kind);
        self.cli(&args).await
    }

    async fn steps(&self, device: &str) -> Value {
        self.d
            .call("s", "journal", json!({"device": device, "keep": true}))
            .await
            .unwrap()["steps"]
            .clone()
    }
}

fn opened(fake: &FakeDevice) -> Vec<String> {
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::OpenUrl(url, _) => Some(url.0),
            _ => None,
        })
        .collect()
}

fn taps(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count()
}

const LONG: &str = "https://example.com/a/b?c=1";

#[tokio::test(flavor = "multi_thread")]
async fn safaris_whole_address_is_read_from_the_opened_field_and_opened_on_the_other_device() {
    let (from, to) = (safari_device(Bar::Shown, LONG), android());
    let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
    let (code, out, err) = r.beam(SIM, ANDROID, &[]).await;
    assert_eq!(code, Some(0), "{err}");
    assert!(
        out.starts_with(&format!(
            "ok beamed url {LONG} · {SIM} (Safari) → {ANDROID}"
        )),
        "{out}"
    );
    assert_eq!(out.lines().count(), 1, "{out}");
    assert_eq!(opened(&to), [LONG]);
    assert_eq!(
        taps(&from),
        3,
        "the bar, a Close dropped, a Close taken: {:?}",
        from.calls()
    );
    assert_eq!(r.steps(SIM).await, json!([]), "reading is not a step");
    assert_eq!(r.steps(ANDROID).await[0]["params"]["action"]["url"], LONG);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_safari_shows_without_a_scheme_is_a_http_page() {
    for (shown, address) in [
        (
            "localhost:8765/form.html",
            "http://localhost:8765/form.html",
        ),
        ("127.0.0.1:8765", "http://127.0.0.1:8765"),
        ("neverssl.com/online?a=1", "http://neverssl.com/online?a=1"),
    ] {
        let (from, to) = (safari_device(Bar::Shown, shown), android());
        let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
        let (code, _, err) = r.beam(SIM, ANDROID, &[]).await;
        assert_eq!(code, Some(0), "{shown}: {err}");
        assert_eq!(opened(&to), [address]);
    }
    for words in ["cats", "node.js", "how to/cook", "about:blank"] {
        let (from, to) = (safari_device(Bar::Shown, words), android());
        let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
        let (code, _, err) = r.beam(SIM, ANDROID, &[]).await;
        assert_eq!(code, Some(1), "{words}: {err}");
        assert!(err.contains("not a web address"), "{words}: {err}");
        assert!(opened(&to).is_empty(), "{words}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn safaris_field_is_being_closed_while_the_other_device_opens_the_address() {
    let (from, to) = (safari_device(Bar::Shown, LONG), android());
    let source = from.clone();
    let beside = Arc::new(AtomicBool::new(false));
    let seen = beside.clone();
    to.on_open(move |_| {
        for _ in 0..300 {
            if taps(&source) >= 2 {
                seen.store(true, Ordering::SeqCst);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    });
    let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
    let (code, out, err) = r.beam(SIM, ANDROID, &[]).await;
    assert_eq!(code, Some(0), "{err}");
    assert!(
        beside.load(Ordering::SeqCst),
        "no Close reached Safari while the other device was opening the address"
    );
    assert_eq!(out.lines().count(), 1, "{out}");
    assert_eq!(taps(&from), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn safaris_field_is_closed_also_when_the_other_device_refuses_the_address() {
    let (from, to) = (safari_device(Bar::Shown, LONG), android());
    to.refuse_opening("example.com");
    let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
    let (code, _, err) = r.beam(SIM, ANDROID, &[]).await;
    assert_ne!(code, Some(0));
    assert!(err.contains("is not a valid URL"), "{err}");
    assert_eq!(taps(&from), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bar_safari_covers_with_a_notice_is_waited_for() {
    let (from, to) = (safari_after(8, Bar::Shown, LONG), android());
    let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
    let (code, _, err) = r.beam(SIM, ANDROID, &[]).await;
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(opened(&to), [LONG]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bar_safari_shrank_is_tapped_once_to_grow_and_once_to_open() {
    let (from, to) = (safari_device(Bar::Compact, LONG), android());
    let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
    let (code, _, err) = r.beam(SIM, ANDROID, &["url"]).await;
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(opened(&to), [LONG]);
    assert_eq!(taps(&from), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tap_on_the_bar_that_safari_drops_is_sent_again() {
    for (start, sent) in [(Bar::Shown, 4), (Bar::Compact, 5)] {
        let (from, to) = (safari_that(0, 1, start, LONG), android());
        let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
        let (code, _, err) = r.beam(SIM, ANDROID, &[]).await;
        assert_eq!(code, Some(0), "{err}");
        assert_eq!(opened(&to), [LONG]);
        assert_eq!(taps(&from), sent, "{:?}", from.calls());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_field_that_was_already_open_is_read_and_left_open() {
    let (from, to) = (safari_device(Bar::Focused, LONG), android());
    let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
    let (code, out, err) = r.beam(SIM, ANDROID, &[]).await;
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(out.lines().count(), 1, "{out}");
    assert_eq!(taps(&from), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_field_that_holds_a_search_and_no_address_is_closed_again_and_nothing_is_opened() {
    let (from, to) = (safari_device(Bar::Shown, "red shoes"), android());
    let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
    let (code, _, err) = r.beam(SIM, ANDROID, &[]).await;
    assert_ne!(code, Some(0));
    assert!(err.contains("not a web address"), "{err}");
    assert!(err.contains("`clipboard` or `screenshot`"), "{err}");
    assert_eq!(opened(&to), Vec::<String>::new());
    assert_eq!(taps(&from), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_other_than_safari_on_a_simulator_has_no_link_to_beam_and_nothing_is_touched() {
    let from = Arc::new(FakeDevice::new(vec![tree(&["Home"])]).with_id(SIM));
    put(&from, "kept").await;
    let to = android();
    let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
    let (code, _, err) = r.beam(SIM, ANDROID, &[]).await;
    assert_ne!(code, Some(0));
    assert!(err.contains("Safari is not in front"), "{err}");
    assert!(err.contains("`clipboard` or `screenshot`"), "{err}");
    assert_eq!(taps(&from), 0);
    assert_eq!(to.calls(), []);
}

#[tokio::test(flavor = "multi_thread")]
async fn chromes_page_address_is_opened_on_the_simulator() {
    let (from, to) = (chrome_on(LONG), safari_device(Bar::Shown, LONG));
    let r = rig(vec![(ANDROID, from.clone()), (SIM, to.clone())]).await;
    let (code, out, err) = r.beam(ANDROID, SIM, &["url"]).await;
    assert_eq!(code, Some(0), "{err}");
    assert!(
        out.starts_with(&format!(
            "ok beamed url {LONG} · {ANDROID} (com.android.chrome) → {SIM}"
        )),
        "{out}"
    );
    assert_eq!(opened(&to), [LONG]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_reply_names_no_app_on_the_other_device_which_may_not_have_drawn_the_page_yet() {
    let to = android();
    to.set_foreground(Some(AppId("com.google.android.apps.nexuslauncher".into())));
    let r = rig(vec![(SIM, safari_device(Bar::Shown, LONG)), (ANDROID, to)]).await;
    let (code, out, err) = r.beam(SIM, ANDROID, &[]).await;
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(
        out.trim(),
        format!("ok beamed url {LONG} · {SIM} (Safari) → {ANDROID}")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_android_app_with_no_web_page_or_a_page_that_is_no_web_address_is_refused_with_no_fallback()
 {
    for from in [android(), chrome_on("chrome-native://newtab/")] {
        let to = safari_device(Bar::Shown, LONG);
        let r = rig(vec![(ANDROID, from.clone()), (SIM, to.clone())]).await;
        let (code, _, err) = r.beam(ANDROID, SIM, &[]).await;
        assert_ne!(code, Some(0));
        assert!(err.contains("`clipboard` or `screenshot`"), "{err}");
        assert_eq!(to.calls(), []);
    }
}

const START: &str = "https://example.com/?x=";

/// An address of `units` UTF-16 units, which is what iOS counts a field's value in.
fn address(units: usize, end: &str) -> &'static str {
    let pad = units - START.len() - end.encode_utf16().count();
    Box::leak(format!("{START}{}{end}", "a".repeat(pad)).into_boxed_str())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_as_long_as_ios_cuts_a_field_to_is_refused_and_never_shown_or_opened() {
    // Seen on the iOS 26.5 Simulator: a longer address arrives as its first 512 UTF-16 units.
    for field in [
        address(512, ""),
        address(512, &"😀".repeat(200)),
        address(600, ""),
    ] {
        for from in [safari_device(Bar::Shown, field), safari_iphone(field)] {
            let id = if from.info().id == SIM { SIM } else { IPHONE };
            let to = android();
            let r = rig(vec![(id, from.clone()), (ANDROID, to.clone())]).await;
            let (code, out, err) = r.beam(id, ANDROID, &[]).await;
            assert_eq!(code, Some(1), "{out}{err}");
            assert!(
                err.contains("512") && err.contains("`clipboard` or `screenshot`"),
                "{err}"
            );
            assert!(!format!("{out}{err}").contains(START), "{out}{err}");
            assert_eq!(opened(&to), Vec::<String>::new());
            assert_eq!(taps(&from), 3, "the field is closed again");
            assert!(!err.contains("still open"), "{err}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_one_unit_short_of_the_cut_is_carried_whole() {
    let field = address(511, "&token=END");
    let (from, to) = (safari_device(Bar::Shown, field), android());
    let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
    let (code, out, err) = r.beam(SIM, ANDROID, &[]).await;
    assert_eq!(code, Some(0), "{out}{err}");
    assert_eq!(opened(&to), [field]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_from_android_is_carried_at_any_length() {
    let long = address(4000, "&token=END");
    let (from, to) = (chrome_on(long), safari_iphone(""));
    let r = rig(vec![(ANDROID, from.clone()), (IPHONE, to.clone())]).await;
    let (code, out, err) = r.beam(ANDROID, IPHONE, &[]).await;
    assert_eq!(code, Some(0), "{out}{err}");
    assert_eq!(opened(&to), [long]);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_part_of_a_secret_that_the_cut_splits_leaves_the_source() {
    let secret = "Zq9vTk2mWx7pLr4sNd8y";
    let field = address(512, &format!("&k={}", &secret[..12]));
    let (from, to) = (safari_device(Bar::Shown, field), android());
    let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
    type_secret(&r, ANDROID, secret).await;
    for kind in [&[][..], &["--json"][..]] {
        let (code, out, err) = r.beam(SIM, ANDROID, kind).await;
        assert_eq!(code, Some(1), "{out}{err}");
        assert!(!format!("{out}{err}").contains(&secret[..4]), "{out}{err}");
    }
    assert_eq!(opened(&to), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_does_not_answer_in_time_is_refused_naming_the_other_kinds() {
    let (source, target) = (chrome_on("https://example.com/"), safari_iphone(""));
    source.fail_pages(vec![Error::Timeout {
        waited_ms: 5000,
        condition: "the page's debugging socket to answer".into(),
    }]);
    let r = rig(vec![(ANDROID, source.clone()), (IPHONE, target.clone())]).await;
    let (code, out, err) = r.beam(ANDROID, IPHONE, &[]).await;
    assert_eq!(code, Some(1), "{out}{err}");
    assert!(
        err.contains("5000 ms") && err.contains("`clipboard` or `screenshot`"),
        "{err}"
    );
    assert!(!err.contains("--timeout"), "{err}");
    assert!(opened(&target).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_clipboard_is_set_on_the_other_device_and_its_text_is_never_printed() {
    let (from, to) = (android(), safari_device(Bar::Shown, LONG));
    put(&from, "grüße 👋 42").await;
    let r = rig(vec![(ANDROID, from.clone()), (SIM, to.clone())]).await;
    let (code, out, err) = r.beam(ANDROID, SIM, &["clipboard"]).await;
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(
        out.trim(),
        format!("ok beamed the clipboard (10 characters) · {ANDROID} → {SIM}")
    );
    assert_eq!(held(&to).await.as_deref(), Some("grüße 👋 42"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_clipboard_is_refused_and_the_other_ones_is_left() {
    let (from, to) = (android(), safari_device(Bar::Shown, LONG));
    put(&to, "kept").await;
    let r = rig(vec![(ANDROID, from.clone()), (SIM, to.clone())]).await;
    let (code, _, err) = r.beam(ANDROID, SIM, &["clipboard"]).await;
    assert_ne!(code, Some(0));
    assert!(err.contains("holds no text"), "{err}");
    assert_eq!(held(&to).await.as_deref(), Some("kept"));
}

async fn type_secret(r: &Rig, device: &str, text: &str) {
    r.d.call(
        "s",
        "act",
        json!({"device": device, "settle": false,
               "action": {"kind": "type", "text": text, "secret": true}}),
    )
    .await
    .ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn text_given_with_secret_does_not_cross_in_a_clipboard_or_an_address() {
    let secret = "s3cr3t-Pa55";
    let from = chrome_on(&format!("https://example.com/?token={secret}"));
    put(&from, &format!("pw {secret}")).await;
    let to = safari_device(Bar::Shown, LONG);
    put(&to, "kept").await;
    let r = rig(vec![(ANDROID, from.clone()), (SIM, to.clone())]).await;
    type_secret(&r, ANDROID, secret).await;
    for kind in ["url", "clipboard"] {
        let (code, out, err) = r.beam(ANDROID, SIM, &[kind]).await;
        assert_ne!(code, Some(0), "{kind}: {out}");
        assert!(err.contains("--secret"), "{kind}: {err}");
        assert!(
            !format!("{out}{err}").contains(secret),
            "{kind}: {out}{err}"
        );
    }
    assert_eq!(opened(&to), Vec::<String>::new());
    assert_eq!(held(&to).await.as_deref(), Some("kept"));
}

fn png() -> Image {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, 360, 800);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.write_header()
        .unwrap()
        .write_image_data(&vec![9u8; 360 * 800 * 3])
        .unwrap();
    Image {
        width: 360,
        height: 800,
        format: ImageFormat::Png,
        bytes: out,
    }
}

fn with_picture(id: &str, label: &str) -> Arc<FakeDevice> {
    Arc::new(
        FakeDevice::new(vec![tree(&[label])])
            .with_id(id)
            .with_screenshot(png()),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screenshot_lands_in_the_android_devices_pictures_and_leaves_no_file_or_step_behind() {
    let (from, to) = (with_picture(SIM, "Home"), android());
    let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
    let (code, out, err) = r.beam(SIM, ANDROID, &["screenshot"]).await;
    assert_eq!(code, Some(0), "{err}");
    let (head, path) = out.trim().rsplit_once(':').unwrap();
    assert!(
        head.starts_with("ok beamed a screenshot 360x800 (")
            && head.ends_with(&format!("{SIM} → {ANDROID}")),
        "{out}"
    );
    assert!(
        path.starts_with("/sdcard/Pictures/beam-") && path.ends_with(".png"),
        "{path}"
    );
    let pushed: Vec<(String, usize)> = to
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::FilePush(path, n) => Some((path, n)),
            _ => None,
        })
        .collect();
    assert_eq!(pushed.len(), 1);
    assert_eq!(pushed[0].0, path);
    assert!(pushed[0].1 > 0);
    assert_eq!(r.steps(ANDROID).await, json!([]));
    let left: Vec<_> = std::fs::read_dir(r.home.path().join("tmp"))
        .map(|d| {
            d.flatten()
                .filter(|f| f.file_name().to_string_lossy().starts_with("beam"))
                .collect()
        })
        .unwrap_or_default();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_that_shows_text_given_with_secret_is_not_beamed_as_a_picture() {
    let secret = "s3cr3t-Pa55";
    let (from, to) = (with_picture(SIM, secret), android());
    let r = rig(vec![(SIM, from.clone()), (ANDROID, to.clone())]).await;
    type_secret(&r, SIM, secret).await;
    let (code, out, err) = r.beam(SIM, ANDROID, &["screenshot"]).await;
    assert_ne!(code, Some(0), "{out}");
    assert!(err.contains("--secret"), "{err}");
    assert!(!format!("{out}{err}").contains(secret));
    assert!(
        !to.calls().iter().any(|c| matches!(c, Call::FilePush(..))),
        "{:?}",
        to.calls()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screenshot_to_a_simulator_or_onto_a_persons_phone_is_refused_with_the_reason() {
    let (from, sim, phone) = (
        with_picture(ANDROID, "Home"),
        safari_device(Bar::Shown, LONG),
        with_picture(PHONE, "Home"),
    );
    let r = rig(vec![
        (ANDROID, from.clone()),
        (SIM, sim.clone()),
        (PHONE, phone.clone()),
    ])
    .await;
    let (code, _, err) = r.beam(ANDROID, SIM, &["screenshot"]).await;
    assert_ne!(code, Some(0));
    assert!(err.contains("PHPhotosErrorDomain 3301"), "{err}");
    let (code, _, err) = r.beam(ANDROID, PHONE, &["screenshot"]).await;
    assert_ne!(code, Some(0));
    assert!(err.contains("approval"), "{err}");
    assert_eq!(sim.calls(), []);
    assert_eq!(phone.calls(), []);
}

#[tokio::test(flavor = "multi_thread")]
async fn safaris_address_on_an_iphone_is_read_as_a_simulators_is_and_opened_on_an_emulator() {
    let (from, to) = (safari_iphone(LONG), android());
    let r = rig(vec![(IPHONE, from.clone()), (ANDROID, to.clone())]).await;
    let (code, out, err) = r.beam(IPHONE, ANDROID, &[]).await;
    assert_eq!(code, Some(0), "{err}");
    assert!(
        out.starts_with(&format!(
            "ok beamed url {LONG} · {IPHONE} (Safari) → {ANDROID}"
        )),
        "{out}"
    );
    assert_eq!(opened(&to), [LONG]);
    assert_eq!(taps(&from), 3);
    assert_eq!(r.steps(IPHONE).await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_and_a_clipboard_go_from_an_emulator_to_an_iphone_and_back() {
    let (a, phone) = (chrome_on(LONG), safari_iphone(LONG));
    let r = rig(vec![(ANDROID, a.clone()), (IPHONE, phone.clone())]).await;
    let (code, _, err) = r.beam(ANDROID, IPHONE, &["url"]).await;
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(opened(&phone), [LONG]);
    put(&a, "to the phone").await;
    let (code, _, err) = r.beam(ANDROID, IPHONE, &["clipboard"]).await;
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(held(&phone).await.as_deref(), Some("to the phone"));
    put(&phone, "from the phone").await;
    let (code, out, err) = r.beam(IPHONE, ANDROID, &["clipboard"]).await;
    assert_eq!(code, Some(0), "{err}");
    assert!(!out.contains("from the phone"), "{out}");
    assert_eq!(held(&a).await.as_deref(), Some("from the phone"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screenshot_comes_off_an_iphone_and_none_is_put_on_one() {
    let (a, phone) = (android(), with_picture(IPHONE, "Home"));
    let r = rig(vec![(ANDROID, a.clone()), (IPHONE, phone.clone())]).await;
    let (code, _, err) = r.beam(ANDROID, IPHONE, &["screenshot"]).await;
    assert_ne!(code, Some(0));
    assert!(err.contains("an iPhone's photos or Files"), "{err}");
    assert_eq!(a.calls(), []);
    assert_eq!(phone.calls(), []);
    let (code, out, err) = r.beam(IPHONE, ANDROID, &["screenshot"]).await;
    assert_eq!(code, Some(0), "{err}");
    assert!(out.contains("/sdcard/Pictures/beam-"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_iphone_driven_with_nothing_installed_has_no_address_to_beam_and_is_not_touched() {
    let from = Arc::new(
        FakeDevice::new(vec![safari(Bar::Shown, LONG)])
            .with_id(IPHONE)
            .lacking(Capabilities::OPEN_URL),
    );
    let to = android();
    let r = rig(vec![(IPHONE, from.clone()), (ANDROID, to.clone())]).await;
    let (code, _, err) = r.beam(IPHONE, ANDROID, &[]).await;
    assert_ne!(code, Some(0));
    assert!(err.contains("nothing installed"), "{err}");
    assert_eq!(from.calls(), []);
    assert_eq!(to.calls(), []);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_device_twice_and_a_farm_hosts_device_are_refused_before_anything_happens() {
    let (a, b) = (chrome_on(LONG), safari_device(Bar::Shown, LONG));
    let r = rig(vec![(ANDROID, a.clone()), (SIM, b.clone())]).await;
    for (from, to, why) in [
        (ANDROID, ANDROID, "the same device"),
        ("studio/android:emulator-5554", SIM, "farm host"),
        (ANDROID, "studio/sim:AAAA", "farm host"),
    ] {
        for kind in ["url", "clipboard", "screenshot"] {
            let (code, _, err) = r.beam(from, to, &[kind]).await;
            assert_ne!(code, Some(0));
            assert!(err.contains(why), "{from} {to} {kind}: {err}");
        }
    }
    assert_eq!(a.calls(), []);
    assert_eq!(b.calls(), []);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_json_reply_names_the_kind_both_ends_and_the_address() {
    let (from, to) = (chrome_on(LONG), safari_device(Bar::Shown, LONG));
    let r = rig(vec![(ANDROID, from), (SIM, to)]).await;
    let (code, out, err) = r
        .cli(&["--json", "beam", "--from", ANDROID, "--to", SIM])
        .await;
    assert_eq!(code, Some(0), "{err}");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(
        (&v["kind"], &v["from"], &v["to"], &v["url"]),
        (&json!("url"), &json!(ANDROID), &json!(SIM), &json!(LONG))
    );
}
