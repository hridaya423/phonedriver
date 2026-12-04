//! An iPhone moved between its cable and Wi-Fi under one id (decisions D826, D1152, D1153). The source decides through
//! the `Roam` that `PhysicalSource` uses; usbmuxd, the network browse and the runner are faked.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::ios::{FIND_EVERY, FIND_WITHIN, Roam, Way, listed_within};
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Device, DeviceCore, DeviceEvent, DisplayMode};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};
use tokio::time::Instant;

const UDID: &str = "00008110-000A1B2C3D4E";
const PHONE: &str = "ios:00008110-000A1B2C3D4E";
const USB: usize = 0;
const WIFI: usize = 1;

struct Links {
    cable: bool,
    /// When the device starts answering on the network; `None` while it does not.
    wifi_from: Option<Instant>,
    /// The person turned Wi-Fi on for it (`wifi on`).
    remembered: bool,
    /// The computer is a Mac, where the runner's traffic over Wi-Fi is plain TCP.
    mac: bool,
    roam: Roam,
    opened: Vec<usize>,
    /// If true, opening over USB returns an error while Wi-Fi still works.
    fail_usb_open: bool,
    /// Times the network was asked about the device, and times usbmuxd was asked on behalf of a move.
    network_asks: usize,
    cable_asks: usize,
}

struct Iphone {
    links: Mutex<Links>,
    /// One listing at a time, as `PhysicalSource` holds its cached listing while it takes one.
    listing: tokio::sync::Mutex<()>,
    fakes: [Arc<FakeDevice>; 2],
}

fn field(value: &str) -> RawTree {
    RawTree::from_android_json(
        &r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.EditText","text":"VALUE","desc":"Field","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}]}"#
            .replace("VALUE", value),
        Scale { density: 1.0 },
    )
    .unwrap()
}

fn gone() -> Error {
    Error::DeviceGone { id: PHONE.into() }
}

impl Iphone {
    fn new(remembered: bool, mac: bool) -> Arc<Iphone> {
        Arc::new(Iphone {
            links: Mutex::new(Links {
                cable: true,
                wifi_from: Some(Instant::now()),
                remembered,
                mac,
                roam: Roam::default(),
                opened: Vec::new(),
                fail_usb_open: false,
                network_asks: 0,
                cable_asks: 0,
            }),
            listing: tokio::sync::Mutex::new(()),
            fakes: [field(""), field("")].map(|t| Arc::new(FakeDevice::new(vec![t]))),
        })
    }

    fn links(&self) -> std::sync::MutexGuard<'_, Links> {
        self.links.lock().unwrap()
    }

    /// The cable comes out: what was open over it fails from now on.
    fn unplug(&self) {
        self.links().cable = false;
        self.fakes[USB].fail_trees(vec![gone(); 8]);
        self.fakes[USB].fail_text(vec![gone(); 8]);
    }

    fn plug_in(&self) {
        self.links().cable = true;
        self.fakes[USB].fail_trees(vec![]);
        self.fakes[USB].fail_text(vec![]);
    }

    fn opened(&self) -> Vec<usize> {
        self.links().opened.clone()
    }

    fn typed(&self, way: usize) -> usize {
        self.fakes[way]
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Text(_)))
            .count()
    }

    /// What usbmuxd and the browse list now, as `PhysicalSource::list_attached` merges them: the cable wins, and the
    /// network is asked only about a remembered device.
    fn listed(&self) -> Vec<Way> {
        let mut l = self.links();
        let mut ways = Vec::new();
        if l.cable {
            ways.push(Way::Usb);
        }
        if l.remembered {
            l.network_asks += 1;
            if l.wifi_from.is_some_and(|at| Instant::now() >= at) {
                ways.push(Way::Wifi);
            }
        }
        ways
    }
}

#[async_trait]
impl DeviceSource for Iphone {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        let _one = self.listing.lock().await;
        let mut ways = self.listed();
        let waited = {
            let mut l = self.links();
            let remembered: Vec<String> =
                l.remembered.then(|| UDID.to_string()).into_iter().collect();
            let on_cable: Vec<String> = (!ways.is_empty())
                .then(|| UDID.to_string())
                .into_iter()
                .collect();
            l.roam.awaited(&on_cable, &remembered, None).is_some()
        };
        if waited {
            ways = listed_within(
                || async { self.listed() },
                |w| !w.is_empty(),
                FIND_WITHIN,
                FIND_EVERY,
            )
            .await;
        }
        Ok((!ways.is_empty())
            .then(|| Listed {
                id: PHONE.into(),
                model: "iPhone".into(),
                os: Some("iOS 27.0".into()),
                tier: "runner".into(),
                capabilities: self.fakes[0].info().capabilities,
            })
            .into_iter()
            .collect())
    }

    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        let way = *self.listed().first().ok_or_else(gone)?;
        let mut l = self.links();
        if way == Way::Usb && l.fail_usb_open {
            return Err(gone());
        }
        l.roam.opened(UDID, way, Instant::now());
        let at = match way {
            Way::Usb => USB,
            Way::Wifi => WIFI,
        };
        l.opened.push(at);
        Ok(self.fakes[at].clone())
    }

    async fn connect_again(
        &self,
        id: &str,
        display: DisplayMode,
    ) -> Result<Arc<dyn Device>, Error> {
        self.list().await?;
        self.connect_on(id, display).await
    }

    fn over(&self, _id: &str) -> Option<String> {
        let l = self.links();
        let way = l.roam.way(UDID)?;
        l.remembered.then(|| way.name().to_string())
    }

    async fn can_move(&self, _id: &str) -> bool {
        let l = self.links();
        l.roam.can_move(UDID, l.remembered)
    }

    async fn is_gone(&self, _id: &str) -> bool {
        let mut l = self.links();
        if l.roam.way(UDID) != Some(Way::Usb) || !l.remembered {
            return false;
        }
        l.cable_asks += 1;
        let cabled: Vec<String> = l.cable.then(|| UDID.to_string()).into_iter().collect();
        l.roam.cable_gone(UDID, &cabled)
    }

    fn encrypted(&self, _id: &str) -> bool {
        let l = self.links();
        l.roam.way(UDID).is_none_or(|w| w.encrypted(l.mac))
    }

    async fn better(&self, _id: &str) -> bool {
        let mut l = self.links();
        let remembered = l.roam.way(UDID) == Some(Way::Wifi) && l.remembered;
        if !l.roam.look_for_cable(UDID, remembered, Instant::now()) {
            return false;
        }
        l.cable_asks += 1;
        l.cable
    }
}

fn daemon(source: Arc<Iphone>) -> (Arc<Daemon>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let config = Config {
        home: home.path().to_path_buf(),
    };
    (Daemon::new(source, config), home)
}

async fn ok(d: &Daemon, method: &str, params: Value) -> Value {
    d.call("s", method, params)
        .await
        .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
}

fn type_secret() -> Value {
    json!({"action": {"kind": "type", "text": "hunter2", "into": {"text": "Field"}, "secret": true}})
}

const TO_WIFI: &str = "moved from usb to wifi";
const TO_USB: &str = "moved from wifi to usb";

#[tokio::test(start_paused = true)]
async fn a_cable_pulled_under_a_read_moves_the_iphone_to_wifi_under_its_own_id_and_lease() {
    let phone = Iphone::new(true, true);
    let (d, _home) = daemon(phone.clone());
    ok(&d, "snapshot", json!({})).await;
    phone.unplug();
    let r = ok(&d, "snapshot", json!({})).await;
    assert_eq!(r["moved"], TO_WIFI, "{r}");
    assert_eq!(phone.opened(), [USB, WIFI]);
    let e = d.call("another", "snapshot", json!({})).await.unwrap_err();
    assert_eq!(
        e.data["code_name"], "device_busy",
        "the lease stayed: {e:?}"
    );
    let listed = ok(&d, "devices", json!({})).await;
    let entry = listed
        .as_array()
        .into_iter()
        .flatten()
        .find(|e| e["id"] == PHONE)
        .unwrap_or_else(|| panic!("{listed}"));
    assert_eq!(entry["over"], "wifi", "{listed}");
    let again = ok(
        &d,
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Field"}}}),
    )
    .await;
    assert!(again.get("moved").is_none(), "told once: {again}");
    assert_eq!(phone.opened(), [USB, WIFI]);
}

#[tokio::test(start_paused = true)]
async fn an_announcement_that_comes_late_is_waited_for_and_one_that_never_comes_fails_in_bounded_time()
 {
    let phone = Iphone::new(true, true);
    let (d, _home) = daemon(phone.clone());
    ok(&d, "snapshot", json!({})).await;
    phone.links().wifi_from = Some(Instant::now() + Duration::from_secs(3));
    phone.unplug();
    let began = Instant::now();
    let r = ok(&d, "snapshot", json!({})).await;
    assert_eq!(r["moved"], TO_WIFI, "{r}");
    assert!(
        began.elapsed() >= Duration::from_secs(3),
        "{:?}",
        began.elapsed()
    );

    let lost = Iphone::new(true, true);
    let (d, _home) = daemon(lost.clone());
    ok(&d, "snapshot", json!({})).await;
    lost.links().wifi_from = None;
    lost.unplug();
    let began = Instant::now();
    let e = d.call("s", "snapshot", json!({})).await.unwrap_err();
    assert!(
        ["device_gone", "no_device"].contains(&e.data["code_name"].as_str().unwrap_or("")),
        "{e:?}"
    );
    assert!(
        began.elapsed() <= FIND_WITHIN + Duration::from_secs(2),
        "{:?}",
        began.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn an_iphone_not_turned_on_for_wifi_is_never_looked_for_on_the_network() {
    let phone = Iphone::new(false, true);
    let (d, _home) = daemon(phone.clone());
    ok(&d, "snapshot", json!({})).await;
    phone.unplug();
    let e = d.call("s", "snapshot", json!({})).await.unwrap_err();
    assert!(
        ["device_gone", "no_device"].contains(&e.data["code_name"].as_str().unwrap_or("")),
        "{e:?}"
    );
    let l = phone.links();
    assert_eq!((l.network_asks, l.cable_asks), (0, 0));
    assert_eq!(l.opened, [USB]);
}

#[tokio::test(start_paused = true)]
async fn back_on_its_cable_the_iphone_moves_back_between_calls_and_not_before_it_rested() {
    let phone = Iphone::new(true, true);
    let (d, _home) = daemon(phone.clone());
    ok(&d, "snapshot", json!({})).await;
    phone.unplug();
    ok(&d, "snapshot", json!({})).await;
    phone.plug_in();
    let soon = ok(&d, "snapshot", json!({})).await;
    assert!(soon.get("moved").is_none(), "within BACK_AFTER: {soon}");
    tokio::time::advance(Duration::from_secs(31)).await;
    let waiting = {
        let d = d.clone();
        let wait = json!({"condition": {"appears": {"text": "Never"}}, "timeout_ms": 3000});
        tokio::spawn(async move { d.call("s", "wait", wait).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        phone.opened(),
        [USB, WIFI, USB],
        "moved back before the wait began"
    );
    let waited = waiting.await.unwrap();
    assert!(waited.is_err(), "the text never comes: {waited:?}");
    let r = ok(&d, "snapshot", json!({})).await;
    assert_eq!(
        r["moved"], TO_USB,
        "an error reply does not carry the move: {r}"
    );
    assert_eq!(phone.opened(), [USB, WIFI, USB]);
    assert!(
        phone.links().cable_asks <= 2,
        "{}",
        phone.links().cable_asks
    );
}

#[tokio::test(start_paused = true)]
async fn a_call_under_way_on_wifi_is_never_moved_back_to_the_cable_in_its_middle() {
    let phone = Iphone::new(true, true);
    let (d, _home) = daemon(phone.clone());
    ok(&d, "snapshot", json!({})).await;
    phone.unplug();
    ok(&d, "snapshot", json!({})).await;
    tokio::time::advance(Duration::from_secs(31)).await;
    let waiting = {
        let d = d.clone();
        let wait = json!({"condition": {"appears": {"text": "Never"}}, "timeout_ms": 8000});
        tokio::spawn(async move { d.call("s", "wait", wait).await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    phone.plug_in();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(phone.opened(), [USB, WIFI], "the wait kept its connection");
    let _ = waiting.await.unwrap();
    let r = ok(&d, "snapshot", json!({})).await;
    assert_eq!(r["moved"], TO_USB, "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_secret_stays_refused_on_plain_wifi_even_after_non_secret_calls_until_cable_returns() {
    let phone = Iphone::new(true, true);
    let (d, _home) = daemon(phone.clone());
    ok(&d, "snapshot", json!({})).await;
    phone.unplug();
    phone.fakes[USB].emit(DeviceEvent::Gone);
    tokio::time::sleep(Duration::from_secs(1)).await;

    // An intervening non-secret call consumes the one-time "moved" notice,
    // but must NOT clear the downgrade guard for later secret calls.
    let snap = ok(&d, "snapshot", json!({})).await;
    assert_eq!(snap["moved"], TO_WIFI, "{snap}");

    let e = d.call("s", "act", type_secret()).await.unwrap_err();
    assert_eq!(e.data["code_name"], "refused", "{e:?}");
    assert!(
        e.message.contains(TO_WIFI) && e.message.contains("not encrypted"),
        "{}",
        e.message
    );
    assert!(!e.message.contains("hunter2"), "{}", e.message);
    assert_eq!((phone.typed(USB), phone.typed(WIFI)), (0, 0));

    // Retrying while still on plain Wi-Fi is still refused.
    let e2 = d.call("s", "act", type_secret()).await.unwrap_err();
    assert_eq!(e2.data["code_name"], "refused", "{e2:?}");
    assert_eq!((phone.typed(USB), phone.typed(WIFI)), (0, 0));

    // A persona carries a secret password too and must be refused on plain Wi-Fi.
    let persona_call = json!({"action": {"kind": "set", "persona": "leap-day", "fields": []}});
    let e3 = d.call("s", "act", persona_call).await.unwrap_err();
    assert_eq!(e3.data["code_name"], "refused", "{e3:?}");
    assert_eq!((phone.typed(USB), phone.typed(WIFI)), (0, 0));

    // Plugging the cable back in restores an encrypted connection; secrets work again over USB.
    phone.plug_in();
    tokio::time::advance(Duration::from_secs(31)).await;
    ok(&d, "act", type_secret()).await;
    assert!(phone.typed(USB) > 0, "secret sent over encrypted USB");
    assert_eq!(phone.typed(WIFI), 0, "never sent over plain Wi-Fi");
}

#[tokio::test(start_paused = true)]
async fn failed_move_back_to_cable_keeps_the_working_wifi_connection() {
    let phone = Iphone::new(true, true);
    let (d, _home) = daemon(phone.clone());
    ok(&d, "snapshot", json!({})).await;
    phone.unplug();
    ok(&d, "snapshot", json!({})).await;

    phone.plug_in();
    phone.links().fail_usb_open = true;
    tokio::time::advance(Duration::from_secs(31)).await;

    // Reopening on USB fails, so the actor must keep its working Wi-Fi connection.
    let r = ok(&d, "snapshot", json!({})).await;
    assert!(r.get("moved").is_none(), "{r}");
    assert_eq!(phone.opened(), [USB, WIFI]);
}

#[tokio::test(start_paused = true)]
async fn a_secret_cut_with_its_cable_is_refused_on_wifi_from_a_mac_and_carried_off_one() {
    for (mac, carried) in [(true, false), (false, true)] {
        let phone = Iphone::new(true, mac);
        let (d, _home) = daemon(phone.clone());
        ok(&d, "snapshot", json!({})).await;
        phone.unplug();
        let r = d.call("s", "act", type_secret()).await;
        assert_eq!(r.is_ok(), carried, "mac {mac}: {r:?}");
        assert_eq!(phone.typed(USB), 0);
        assert_eq!(phone.typed(WIFI) > 0, carried, "mac {mac}");
        if let Err(e) = r {
            assert!(e.message.contains(TO_WIFI), "{}", e.message);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn calls_queued_while_the_iphone_moves_each_run_once_over_one_new_connection() {
    let phone = Iphone::new(true, true);
    let (d, _home) = daemon(phone.clone());
    ok(&d, "snapshot", json!({})).await;
    phone.links().wifi_from = Some(Instant::now() + Duration::from_secs(2));
    phone.unplug();
    let calls: Vec<_> = (0..4)
        .map(|_| {
            let d = d.clone();
            tokio::spawn(async move { d.call("s", "snapshot", json!({})).await })
        })
        .collect();
    let mut moved = 0;
    for c in calls {
        let r = c.await.unwrap().unwrap_or_else(|e| panic!("{e:?}"));
        moved += usize::from(r.get("moved").is_some());
    }
    assert_eq!(moved, 1, "the move is told once");
    assert_eq!(phone.opened(), [USB, WIFI]);
}
