use std::sync::Arc;

use async_trait::async_trait;
use phonedriver::daemon::sources::Sources;
use phonedriver::daemon::{DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device};
use phonedriver_core::error::Error;
use phonedriver_core::testing::FakeDevice;

struct Fixed(Result<Vec<&'static str>, &'static str>);

#[async_trait]
impl DeviceSource for Fixed {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        match &self.0 {
            Ok(ids) => Ok(ids
                .iter()
                .map(|id| Listed {
                    id: id.to_string(),
                    model: "m".into(),
                    os: None,
                    tier: "t".into(),
                    capabilities: Capabilities::empty(),
                })
                .collect()),
            Err("ios gone") => Err(Error::DeviceGone { id: "ios".into() }),
            Err(detail) => Err(Error::Transport {
                detail: detail.to_string(),
            }),
        }
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        match &self.0 {
            Ok(ids) if ids.contains(&id) => Ok(Arc::new(FakeDevice::new(vec![]))),
            _ => Err(Error::NoDevice {
                requested: None,
                connected: vec![],
                unasked: vec![],
                off: vec![],
            }),
        }
    }
}

fn sources(adb: Fixed, sim: Fixed) -> Sources {
    Sources(vec![("android:", Arc::new(adb)), ("sim:", Arc::new(sim))])
}

fn ids(list: Vec<Listed>) -> Vec<String> {
    list.into_iter().map(|l| l.id).collect()
}

#[tokio::test]
async fn lists_the_union_of_every_source() {
    let s = sources(Fixed(Ok(vec!["android:a"])), Fixed(Ok(vec!["sim:b"])));
    assert_eq!(ids(s.list().await.unwrap()), ["android:a", "sim:b"]);
}

#[tokio::test]
async fn a_failing_source_is_left_out_when_another_answers() {
    let s = sources(Fixed(Err("no adb server")), Fixed(Ok(vec!["sim:b"])));
    assert_eq!(ids(s.list().await.unwrap()), ["sim:b"]);
    let s = sources(Fixed(Err("no adb server")), Fixed(Ok(vec![])));
    assert_eq!(ids(s.list().await.unwrap()), Vec::<String>::new());
}

#[tokio::test]
async fn when_every_source_fails_the_first_error_is_the_answer() {
    let s = sources(Fixed(Err("no adb server")), Fixed(Err("no xcrun")));
    assert_eq!(
        s.list().await.unwrap_err(),
        Error::Transport {
            detail: "no adb server".into()
        }
    );
}

#[tokio::test]
async fn connect_goes_to_the_source_that_owns_the_prefix() {
    let s = sources(Fixed(Ok(vec!["android:a"])), Fixed(Ok(vec!["sim:b"])));
    assert!(s.connect("sim:b").await.is_ok());
    assert!(s.connect("android:a").await.is_ok());
    assert!(matches!(
        s.connect("ios:c").await,
        Err(Error::DeviceGone { .. })
    ));
}

struct Counting(Fixed, std::sync::atomic::AtomicUsize);

#[async_trait]
impl DeviceSource for Counting {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.0.list().await
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        self.0.connect(id).await
    }
}

fn counted(ids: Vec<&'static str>) -> Arc<Counting> {
    Arc::new(Counting(Fixed(Ok(ids)), Default::default()))
}

fn calls(c: &Counting) -> usize {
    c.1.load(std::sync::atomic::Ordering::SeqCst)
}

#[tokio::test]
async fn a_request_for_an_android_device_never_calls_the_ios_sources() {
    let (adb, sim, phys) = (
        counted(vec!["android:emulator-5554"]),
        counted(vec!["sim:s"]),
        counted(vec!["ios:p"]),
    );
    let s = Sources(vec![
        ("android:", adb.clone()),
        ("sim:", sim.clone()),
        ("ios:", phys.clone()),
    ]);
    let got = s.list_for(Some("android:emulator-5554")).await.unwrap();
    assert_eq!(ids(got), ["android:emulator-5554"]);
    let got = s.list_for(Some("emulator-5554")).await.unwrap();
    assert_eq!(ids(got), ["android:emulator-5554"]);
    assert_eq!((calls(&adb), calls(&sim), calls(&phys)), (2, 0, 0));
}

#[tokio::test]
async fn a_prefixed_request_asks_only_its_owner_and_a_bare_one_falls_through() {
    let (adb, sim, phys) = (
        counted(vec![]),
        counted(vec!["sim:s"]),
        counted(vec!["ios:p"]),
    );
    let s = Sources(vec![
        ("android:", adb.clone()),
        ("sim:", sim.clone()),
        ("ios:", phys.clone()),
    ]);
    assert_eq!(ids(s.list_for(Some("ios:p")).await.unwrap()), ["ios:p"]);
    assert_eq!((calls(&adb), calls(&sim), calls(&phys)), (0, 0, 1));
    assert_eq!(ids(s.list_for(Some("s")).await.unwrap()), ["sim:s"]);
    assert_eq!((calls(&adb), calls(&sim), calls(&phys)), (1, 1, 1));
    assert_eq!(ids(s.list_for(None).await.unwrap()), ["sim:s", "ios:p"]);
}

#[tokio::test]
async fn a_bare_id_that_is_nowhere_says_which_source_could_not_be_asked() {
    let s = sources(
        Fixed(Err("cannot reach the adb server")),
        Fixed(Ok(vec!["sim:b"])),
    );
    let e = s.list_for(Some("emulator-5554")).await.unwrap_err();
    assert_eq!(
        e.to_string(),
        "no device \"emulator-5554\"; connected: sim:b (m); could not ask: connection error: cannot reach the adb server"
    );
    assert!(
        e.hint().starts_with("Run `phonedriver doctor`"),
        "{}",
        e.hint()
    );
}

#[tokio::test]
async fn a_bare_id_a_later_source_has_is_found_although_an_earlier_one_failed() {
    let s = sources(
        Fixed(Err("cannot reach the adb server")),
        Fixed(Ok(vec!["sim:b"])),
    );
    assert_eq!(ids(s.list_for(Some("b")).await.unwrap()), ["sim:b"]);
}

#[tokio::test]
async fn a_machine_without_xcode_does_not_add_it_to_a_refusal_about_a_device_that_is_not_there() {
    let s = sources(
        Fixed(Ok(vec!["android:a"])),
        Fixed(Err(
            "cannot run xcrun simctl (is Xcode installed?): program not found",
        )),
    );
    let got = s.list_for(Some("bogus")).await.unwrap();
    assert_eq!(ids(got), ["android:a"]);
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_machine_that_is_not_a_mac_does_not_add_its_missing_iphone_service_to_a_refusal() {
    let s = Sources(vec![
        ("android:", Arc::new(Fixed(Ok(vec!["android:a"])))),
        ("ios:", Arc::new(Fixed(Err("ios gone")))),
    ]);
    let got = s.list_for(Some("bogus")).await.unwrap();
    assert_eq!(ids(got), ["android:a"]);
}

/// An AVD that is off is named `avd:<name>`, and the Android source is the one that starts its forks (D1140).
#[tokio::test]
async fn a_fork_of_an_avd_goes_to_the_android_source() {
    let s = sources(Fixed(Ok(vec!["android:a"])), Fixed(Ok(vec!["sim:b"])));
    let names = ["copy".to_string()];
    match s.fork("avd:Pixel", &names, false).await {
        Err(Error::Refused { detail }) => {
            assert!(detail.starts_with("avd:Pixel cannot be forked"), "{detail}")
        }
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("forked"),
    }
}
