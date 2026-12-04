//! Booted iOS simulators, driven through the PhonedriverRunner (Simulator tier).

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use phonedriver_core::device::{Capabilities, Device};
use phonedriver_core::error::{DeviceSummary, Error, UserAction};
use phonedriver_ios::coredevice::CoreDevice;
use phonedriver_ios::device::IosDevice;
use phonedriver_ios::lan::Lan;
use phonedriver_ios::setup::XCODE;
use phonedriver_ios::simfork;
use phonedriver_ios::simulator::Simulator;
use phonedriver_ios::{discovery, transport};
use tokio::sync::Mutex;
use tokio::time::Instant;

use super::progress::after_a_second;
use super::{Asked, Booted, DeviceSource, Forked, Listed, named, names};

/// `simctl list` takes about 70 ms on the Mac mini and the daemon lists devices on every request, which added that
/// much to every iOS call; a listing this recent is reused.
const LIST_TTL: Duration = Duration::from_secs(2);
/// A request that names a Simulator the last listing (younger than this) holds is answered from it while a new one is
/// taken in the background: with the 2 s reuse alone, every other call of a benchmark run waited 110 ms for `simctl`.
/// A Simulator the listing does not hold, and every request that names none, still waits for a new listing.
const LIST_STALE: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq)]
enum Use {
    Kept,
    KeptAndRefresh,
    Taken,
}

fn use_listing(age: Option<Duration>, holds_requested: bool, refreshing: bool) -> Use {
    match age {
        Some(a) if a < LIST_TTL => Use::Kept,
        Some(a) if a < LIST_STALE && holds_requested && refreshing => Use::Kept,
        Some(a) if a < LIST_STALE && holds_requested => Use::KeptAndRefresh,
        _ => Use::Taken,
    }
}

/// The Simulator `udid` from a listing younger than `LIST_TTL`: the request that connects was answered from it.
fn kept_simulator(taken: &Option<(Instant, Vec<Simulator>)>, udid: &str) -> Option<Simulator> {
    let (_, sims) = taken.as_ref().filter(|(at, _)| at.elapsed() < LIST_TTL)?;
    sims.iter().find(|s| s.udid == udid).cloned()
}

/// The last `simctl` listing; `generation` moves when a boot drops it, so a refresh begun before cannot put it back.
#[derive(Default)]
struct SimListing {
    generation: u64,
    taken: Option<(Instant, Vec<Simulator>)>,
    refreshing: bool,
}

/// The usbmuxd listing of attached devices is reused for this long, failures included: on Windows a missing usbmuxd
/// cost 2 s per request. usbmuxd attach and detach events are not exposed by the `idevice` client we use, so a
/// device plugged in is seen within this time rather than at once.
const ATTACHED_TTL: Duration = Duration::from_secs(5);
/// A listing that found no device is reused this long: the first device plugged in is the one most often waited for.
const NONE_ATTACHED_TTL: Duration = Duration::from_secs(1);

/// Whether a listing `age` old answers a request; `named` is the udid of the `ios:` device the request names. A
/// device named that the listing lacks, or a failed listing, is listed again for it (decision D1004).
fn reuse_attached(
    age: Duration,
    answer: &Result<Vec<transport::Attached>, Error>,
    named: Option<&str>,
) -> bool {
    match answer {
        Err(_) => named.is_none() && age < ATTACHED_TTL,
        Ok(list) if named.is_some_and(|u| !list.iter().any(|a| a.udid == u)) => false,
        Ok(list) if list.is_empty() => age < NONE_ATTACHED_TTL,
        Ok(_) => age < ATTACHED_TTL,
    }
}

/// The udid of the iPhone or iPad a request names by its `ios:` id.
fn named_iphone(requested: &str) -> Option<&str> {
    requested.strip_prefix("ios:")
}

fn starting_runner(name: &str, home: &std::path::Path) -> String {
    format!(
        "starting the iOS runner on {name} (the first run builds it; logs are in {})",
        home.join("runner").display()
    )
}

fn starting_installed_runner(name: &str, home: &std::path::Path) -> String {
    format!(
        "starting the iOS runner installed on {name} (logs are in {})",
        home.join("runner").display()
    )
}

pub struct SimSource {
    home: PathBuf,
    listed: Arc<Mutex<SimListing>>,
}

impl SimSource {
    /// `home` holds the runner build and its logs.
    pub fn new(home: PathBuf) -> SimSource {
        phonedriver_ios::simulator::keep_forks_in(home.join("sims"));
        SimSource {
            home,
            listed: Arc::default(),
        }
    }

    /// The Simulators `simctl` lists; `requested`, a `sim:` id, may be answered from a listing up to `LIST_STALE` old.
    async fn simulators(&self, requested: Option<&str>) -> Result<Vec<Simulator>, Error> {
        let mut listed = self.listed.lock().await;
        let age = listed.taken.as_ref().map(|(at, _)| at.elapsed());
        let holds = |sims: &[Simulator]| {
            requested.is_some_and(|r| {
                sims.iter()
                    .any(|s| r.strip_prefix("sim:") == Some(s.udid.as_str()))
            })
        };
        let holds_requested = listed.taken.as_ref().is_some_and(|(_, sims)| holds(sims));
        match (
            use_listing(age, holds_requested, listed.refreshing),
            &listed.taken,
        ) {
            (Use::Kept, Some((_, sims))) => return Ok(sims.clone()),
            (Use::KeptAndRefresh, Some((_, sims))) => {
                let sims = sims.clone();
                listed.refreshing = true;
                let (shared, generation) = (self.listed.clone(), listed.generation);
                tokio::spawn(async move {
                    let fresh = Simulator::list().await;
                    let mut listed = shared.lock().await;
                    listed.refreshing = false;
                    if let Ok(fresh) = fresh
                        && listed.generation == generation
                    {
                        listed.taken = Some((Instant::now(), fresh));
                    }
                });
                return Ok(sims);
            }
            _ => {}
        }
        let sims = Simulator::list().await?;
        listed.taken = Some((Instant::now(), sims.clone()));
        Ok(sims)
    }

    fn listed(sims: Vec<Simulator>) -> Vec<Listed> {
        sims.into_iter()
            .map(|s| Listed {
                id: format!("sim:{}", s.udid),
                model: s.name,
                os: Some(s.os),
                tier: "simulator".into(),
                capabilities: IosDevice::CAPABILITIES,
            })
            .collect()
    }
}

#[async_trait]
impl DeviceSource for SimSource {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(SimSource::listed(self.simulators(None).await?))
    }

    async fn list_for(&self, requested: Option<&str>) -> Result<Vec<Listed>, Error> {
        Ok(SimSource::listed(self.simulators(requested).await?))
    }

    async fn off(&self) -> Vec<DeviceSummary> {
        Simulator::off()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|s| DeviceSummary {
                id: format!("sim:{}", s.udid),
                model: s.name,
                os: s.os,
            })
            .collect()
    }

    async fn boot(&self, name: &str) -> Result<Option<Booted>, Error> {
        let off = self.off().await;
        let Some(device) = off.into_iter().find(|d| named(name, &d.id, &d.model)) else {
            return Ok(None);
        };
        Simulator::boot(device.id.trim_start_matches("sim:")).await?;
        let mut listed = self.listed.lock().await;
        listed.generation += 1;
        listed.taken = None;
        Ok(Some(Booted {
            device,
            already: false,
        }))
    }

    async fn fork(&self, id: &str, names: &[String], stop: bool) -> Result<Forked, Error> {
        let udid = id.trim_start_matches("sim:");
        let source = simfork::entry(udid)
            .await?
            .ok_or_else(|| Error::DeviceGone { id: id.to_string() })?;
        let restart = source.booted();
        if restart && !stop {
            return Err(Error::Refused {
                detail: format!(
                    "{id} is on, and a copy is only consistent from a Simulator that is shut down. `fork {id} --stop` shuts it down for the copy and starts it again; its running apps are closed"
                ),
            });
        }
        if restart {
            simfork::shut_down(udid).await?;
        }
        let made = self.clone_and_boot(udid, names).await;
        if restart {
            let _ = simfork::boot(udid).await;
        }
        let mut listed = self.listed.lock().await;
        listed.generation += 1;
        listed.taken = None;
        drop(listed);
        Ok(Forked {
            devices: made?,
            boot_ids: Vec::new(),
        })
    }

    async fn unfork(&self, id: &str) -> Result<(), Error> {
        simfork::remove(id.trim_start_matches("sim:")).await?;
        let mut listed = self.listed.lock().await;
        listed.generation += 1;
        listed.taken = None;
        Ok(())
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        let udid = id.strip_prefix("sim:").unwrap_or(id);
        let kept = kept_simulator(&self.listed.lock().await.taken, udid);
        let sim = match kept {
            Some(sim) => sim,
            None => Simulator::list()
                .await?
                .into_iter()
                .find(|s| s.udid == udid)
                .ok_or_else(|| Error::DeviceGone { id: id.to_string() })?,
        };
        let connecting = IosDevice::connect(&sim, &self.home);
        let device = after_a_second(|| starting_runner(&sim.name, &self.home), connecting).await?;
        Ok(Arc::new(device))
    }
}

impl SimSource {
    /// A copy of the shut-down Simulator `udid` for each name, all booted. Copies that were made when a later step
    /// fails are removed, so a failed fork leaves nothing behind.
    async fn clone_and_boot(
        &self,
        udid: &str,
        names: &[String],
    ) -> Result<Vec<DeviceSummary>, Error> {
        let mut made = Vec::new();
        let result = Self::make(udid, names, &mut made).await;
        if result.is_err() {
            for new in &made {
                let _ = simfork::remove(new).await;
            }
        }
        let os = result?;
        Ok(made
            .into_iter()
            .zip(names)
            .map(|(new, name)| DeviceSummary {
                id: format!("sim:{new}"),
                model: name.clone(),
                os: os.clone(),
            })
            .collect())
    }

    /// Clones, points each copy at its own apps, boots them together and checks they run their own apps. The system
    /// of the source.
    async fn make(udid: &str, names: &[String], made: &mut Vec<String>) -> Result<String, Error> {
        let devices = phonedriver_ios::simulator::fork_set().ok_or_else(|| Error::Transport {
            detail: "this daemon has no folder for forks".into(),
        })?;
        for name in names {
            let new = simfork::clone(udid, name, &devices).await?;
            made.push(new.clone());
            simfork::repoint(&devices, udid, &new)?;
        }
        let mut booting = tokio::task::JoinSet::new();
        for new in made.iter() {
            let new = new.clone();
            booting.spawn(async move { simfork::boot(&new).await });
        }
        while let Some(done) = booting.join_next().await {
            done.map_err(|e| Error::Transport {
                detail: format!("a Simulator boot did not finish: {e}"),
            })??;
        }
        for new in made.iter() {
            let apps = phonedriver_ios::simulator::simctl(&["listapps", new]).await?;
            if simfork::names_the_source(&apps, udid) {
                return Err(Error::Transport {
                    detail: format!(
                        "the copy {new} still runs the apps of {udid}, so forks would share their data; the copies were removed"
                    ),
                });
            }
        }
        Ok(simfork::entry(udid)
            .await?
            .map(|e| e.os)
            .unwrap_or_default())
    }
}

/// Which tier drives a device (decision D145). The runner, where one can be had: it reads a tree in 13 ms, where
/// a walk of the accessibility service took DIYgod/pinky 0.2 s and more. An iOS 27 device whose runner cannot be
/// had (no signing team on a Mac, none installed off one) is driven with nothing installed instead of being refused.
/// `PHONEDRIVER_IOS_TIER` (`asked`) names a tier outright.
fn tier_of(found: discovery::Tier, asked: Option<&str>, runner_to_be_had: bool) -> discovery::Tier {
    match (found, asked) {
        (discovery::Tier::CoreDevice, Some("coredevice")) => discovery::Tier::CoreDevice,
        (discovery::Tier::CoreDevice, None) if !runner_to_be_had => discovery::Tier::CoreDevice,
        _ => discovery::Tier::Runner,
    }
}

fn asked_tier() -> Option<String> {
    std::env::var("PHONEDRIVER_IOS_TIER").ok()
}

/// Physical devices usbmuxd lists (ids `ios:<udid>`), driven through the PhonedriverRunner signed with the Apple developer
/// team `phonedriver_ios::team::signing_team` finds.
pub struct PhysicalSource {
    home: PathBuf,
    described: Mutex<Vec<discovery::Found>>,
    attached: Mutex<Option<Listing>>,
    browse: Mutex<Browse>,
    team: OnceLock<String>,
}

#[derive(Default)]
struct Browse {
    lan: Option<Lan>,
    cabled: Vec<String>,
}

/// A browse is kept while it serves the remembered devices, and replaced when a cable comes off: the device then
/// withdraws the announcement it made on the cable's own network interface, the browse drops the device, and it
/// took up to 45 s to find it again on Wi-Fi (observed 2026-11-12). A new browse asks at once.
fn keeps_browse(
    browsing: Option<&[String]>,
    remembered: &[String],
    was_cabled: &[String],
    cabled: &[String],
) -> bool {
    browsing == Some(remembered) && was_cabled.iter().all(|u| cabled.contains(u))
}

type Listing = (Instant, Result<Vec<transport::Attached>, Error>);

impl PhysicalSource {
    pub fn new(home: PathBuf) -> PhysicalSource {
        PhysicalSource {
            home,
            described: Mutex::new(Vec::new()),
            attached: Mutex::new(None),
            browse: Mutex::new(Browse::default()),
            team: OnceLock::new(),
        }
    }

    /// A team once found is kept. A failure is not, so a certificate made later is seen without a restart.
    fn team(&self) -> Result<String, Error> {
        if let Some(team) = self.team.get() {
            return Ok(team.clone());
        }
        let team = phonedriver_ios::team::signing_team()?;
        Ok(self.team.get_or_init(|| team).clone())
    }

    /// Off a Mac a runner is taken to be installed until starting it says otherwise (`connect`).
    fn tier(&self, found: discovery::Tier) -> discovery::Tier {
        let asked = asked_tier();
        let runner = found != discovery::Tier::CoreDevice
            || asked.is_some()
            || !XCODE
            || self.team().is_ok();
        tier_of(found, asked.as_deref(), runner)
    }

    async fn attached(&self, named: Option<&str>) -> Result<Vec<transport::Attached>, Error> {
        let mut cached = self.attached.lock().await;
        if let Some((at, answer)) = cached.as_ref()
            && reuse_attached(at.elapsed(), answer, named)
        {
            return answer.clone();
        }
        let answer = self.list_attached().await;
        *cached = Some((Instant::now(), answer.clone()));
        answer
    }

    async fn list_attached(&self) -> Result<Vec<transport::Attached>, Error> {
        let cabled = transport::cabled()
            .await
            .map_err(|e| transport::classify(&"ios".to_string(), &e))?;
        let udids: Vec<String> = cabled.iter().map(|d| d.udid.clone()).collect();
        let remembered = phonedriver_ios::lan::remembered(&self.home);
        let mut browse = self.browse.lock().await;
        if !keeps_browse(
            browse.lan.as_ref().map(Lan::udids),
            &remembered,
            &browse.cabled,
            &udids,
        ) {
            browse.lan = match remembered.is_empty() {
                true => None,
                false => Some(Lan::watch(&self.home, remembered)?),
            };
        }
        browse.cabled = udids;
        Ok(transport::with_network(cabled, browse.lan.as_ref()).await)
    }

    /// The attached devices `wanted` says yes to, each described once per udid: describing one opens a lockdown
    /// session, and an iOS 27 device a CoreDevice tunnel, and a tunnel opened while the display stream runs stopped
    /// its frames (observed 2026-11-06 on the iPad: the daemon listed devices on every request and the screenshot went
    /// stale). A device already described is among them whether wanted or not; the udids of the rest come second.
    async fn each_found(
        &self,
        named: Option<&str>,
        refused: impl Fn(&str) -> bool,
        wanted: impl Fn(&str) -> bool,
    ) -> Result<(Described, Vec<String>), Error> {
        let mut described = self.described.lock().await;
        let (mut out, mut unasked) = (Vec::new(), Vec::new());
        for attached in self.attached(named).await? {
            let id = format!("ios:{}", attached.udid);
            if refused(&id) {
                continue;
            }
            let known = described.iter().find(|f| f.udid == attached.udid).cloned();
            let found = match known {
                Some(f) => Ok(f),
                None if !wanted(&id) => {
                    unasked.push(id);
                    continue;
                }
                None => discovery::describe(&attached).await.inspect(|f| {
                    described.push(f.clone());
                }),
            };
            out.push((attached, found));
        }
        Ok((out, unasked))
    }

    async fn listed(
        &self,
        named: Option<&str>,
        refused: impl Fn(&str) -> bool,
        wanted: impl Fn(&str) -> bool,
    ) -> Result<Vec<Listed>, Error> {
        let (each, unasked) = self.each_found(named, refused, wanted).await?;
        let mut out: Vec<Listed> = described_only(each)?
            .into_iter()
            .map(|(_, d)| Listed {
                id: format!("ios:{}", d.udid),
                model: d.name,
                os: Some(d.os),
                tier: self.tier(d.tier).name().into(),
                capabilities: match self.tier(d.tier) {
                    discovery::Tier::CoreDevice => CoreDevice::CAPABILITIES,
                    discovery::Tier::Runner => IosDevice::CAPABILITIES,
                },
            })
            .collect();
        out.extend(unasked.into_iter().map(|id| Listed {
            id,
            model: "iPhone or iPad".into(),
            os: None,
            tier: "-".into(),
            capabilities: Capabilities::empty(),
        }));
        Ok(out)
    }
}

type Described = Vec<(transport::Attached, Result<discovery::Found, Error>)>;

/// The devices that could be described. One that could not (locked, not trusted yet) is left out while others list,
/// and its error is the answer only when it is the only device: it made the whole list fail for every device.
fn described_only<A, F>(each: Vec<(A, Result<F, Error>)>) -> Result<Vec<(A, F)>, Error> {
    let mut out = Vec::new();
    let mut first_error = None;
    for (attached, found) in each {
        match found {
            Ok(f) => out.push((attached, f)),
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    match first_error {
        Some(e) if out.is_empty() => Err(e),
        _ => Ok(out),
    }
}

#[async_trait]
impl DeviceSource for PhysicalSource {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        self.listed(None, |_| false, |_| true).await
    }

    /// An iPhone is asked about itself only when the call is about it (decision D747).
    async fn list_asking(
        &self,
        refused: &(dyn for<'x> Fn(&'x str) -> bool + Sync),
        asked: Asked<'_>,
    ) -> Result<Vec<Listed>, Error> {
        let named = match asked {
            Asked::Named(name) => named_iphone(name),
            Asked::All | Asked::Nothing => None,
        };
        self.listed(named, refused, |id| asked.covers(id, "")).await
    }

    async fn list_for(&self, requested: Option<&str>) -> Result<Vec<Listed>, Error> {
        let Some(requested) = requested else {
            return self.list().await;
        };
        let other = |id: &str| !names(id, requested);
        self.listed(named_iphone(requested), other, |_| true).await
    }

    fn blocker(&self, id: &str) -> Option<&'static str> {
        let udid = id.strip_prefix("ios:").unwrap_or(id);
        let runner_tier = self.described.try_lock().map_or(true, |known| {
            known
                .iter()
                .find(|f| f.udid == udid)
                .is_none_or(|f| self.tier(f.tier) == discovery::Tier::Runner)
        });
        (XCODE && runner_tier && self.team().is_err()).then_some("no signing team")
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        let udid = id.strip_prefix("ios:").unwrap_or(id);
        let (attached, found) = self
            .each_found(Some(udid), |id| !names(id, udid), |_| true)
            .await?
            .0
            .into_iter()
            .find(|(w, _)| w.udid == udid)
            .ok_or_else(|| Error::DeviceGone { id: id.to_string() })?;
        let found = found?;
        if self.tier(found.tier) == discovery::Tier::CoreDevice {
            let device = CoreDevice::connect(&attached, &found.model).await?;
            return Ok(Arc::new(match asked_tier() {
                Some(_) => device,
                None => device.chosen(),
            }));
        }
        if !XCODE {
            phonedriver_ios::setup::mount_cached(&attached, &self.home).await?;
            let connecting = IosDevice::connect_installed(&attached, &found.model, &self.home);
            let started = after_a_second(
                || starting_installed_runner(&found.model, &self.home),
                connecting,
            )
            .await;
            let none_installed = matches!(
                started,
                Err(Error::NeedsUser {
                    action: UserAction::InstallRunner
                })
            );
            let no_install = tier_of(found.tier, asked_tier().as_deref(), false);
            if none_installed && no_install == discovery::Tier::CoreDevice {
                let device = CoreDevice::connect(&attached, &found.model).await?;
                return Ok(Arc::new(match asked_tier() {
                    Some(_) => device,
                    None => device.chosen(),
                }));
            }
            return Ok(Arc::new(started?));
        }
        let team = self.team()?;
        let connecting = IosDevice::connect_physical(&attached, &found.model, &team, &self.home);
        let device =
            after_a_second(|| starting_runner(&found.model, &self.home), connecting).await?;
        Ok(Arc::new(device))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ios_27_device_takes_the_runner_when_one_can_be_had_and_nothing_installed_when_not() {
        use discovery::Tier::{CoreDevice, Runner};
        assert_eq!(tier_of(CoreDevice, None, true), Runner);
        assert_eq!(tier_of(CoreDevice, None, false), CoreDevice);
        assert_eq!(tier_of(Runner, None, false), Runner);
    }

    #[test]
    fn the_tier_asked_for_is_the_tier_where_the_device_has_it() {
        use discovery::Tier::{CoreDevice, Runner};
        assert_eq!(tier_of(CoreDevice, Some("coredevice"), true), CoreDevice);
        assert_eq!(tier_of(CoreDevice, Some("runner"), false), Runner);
        assert_eq!(tier_of(Runner, Some("coredevice"), false), Runner);
    }

    /// The entry is one no usbmuxd holds, so whatever describes it fails.
    #[tokio::test]
    async fn a_request_about_another_device_asks_an_attached_iphone_nothing() {
        let home = tempfile::tempdir().unwrap();
        let source = PhysicalSource::new(home.path().into());
        *source.attached.lock().await = Some((
            Instant::now(),
            Ok(vec![transport::Attached {
                udid: "NO-SUCH-PHONE".into(),
                link: transport::Link::Usb { mux_id: u32::MAX },
            }]),
        ));
        let ids = |list: Vec<Listed>| list.into_iter().map(|l| l.id).collect::<Vec<_>>();
        for asked in [
            Asked::Named("sim:AAAA"),
            Asked::Named("emulator-5554"),
            Asked::Named("no-such-name"),
            Asked::Nothing,
        ] {
            let list = source.list_asking(&|_| false, asked).await.unwrap();
            assert_eq!(ids(list), ["ios:NO-SUCH-PHONE"], "{asked:?}");
        }
        let denied = source.list_asking(&|_| true, Asked::All).await.unwrap();
        assert_eq!(ids(denied), Vec::<String>::new());
        let other = source.list_for(Some("sim:AAAA")).await.unwrap();
        assert_eq!(ids(other), Vec::<String>::new());
        for asked in [Asked::All, Asked::Named("ios:NO-SUCH-PHONE")] {
            assert!(
                source.list_asking(&|_| false, asked).await.is_err(),
                "{asked:?}"
            );
        }
        assert!(source.list_for(Some("NO-SUCH-PHONE")).await.is_err());
    }

    #[test]
    fn a_listing_is_taken_again_for_a_named_iphone_it_lacks_and_soon_when_it_found_none() {
        let s = Duration::from_millis;
        let one = |udid: &str| {
            Ok(vec![transport::Attached {
                udid: udid.into(),
                link: transport::Link::Usb { mux_id: 1 },
            }])
        };
        let failed = Err(Error::Transport {
            detail: "no usbmuxd".into(),
        });
        assert!(reuse_attached(s(4_000), &one("A"), None));
        assert!(reuse_attached(s(4_000), &one("A"), Some("A")));
        assert!(!reuse_attached(s(5_000), &one("A"), None));
        assert!(
            !reuse_attached(s(0), &one("A"), Some("B")),
            "B was plugged in since"
        );
        assert!(reuse_attached(s(900), &Ok(Vec::new()), None));
        assert!(
            !reuse_attached(s(1_000), &Ok(Vec::new()), None),
            "none: look again soon"
        );
        assert!(
            reuse_attached(s(4_000), &failed, None),
            "a missing usbmuxd costs 2 s on Windows"
        );
        assert!(
            !reuse_attached(s(0), &failed, Some("A")),
            "asked for by name"
        );
    }

    #[test]
    fn a_device_that_cannot_be_described_leaves_the_others_listed() {
        let gone = || Error::DeviceGone { id: "ios:b".into() };
        let listed = described_only(vec![("a", Ok(1)), ("b", Err(gone())), ("c", Ok(3))]).unwrap();
        assert_eq!(listed, vec![("a", 1), ("c", 3)]);
        let alone = described_only::<&str, i32>(vec![("b", Err(gone()))]).unwrap_err();
        assert!(matches!(alone, Error::DeviceGone { .. }), "{alone:?}");
        assert!(described_only::<&str, i32>(vec![]).unwrap().is_empty());
    }

    fn ids(udids: &[&str]) -> Vec<String> {
        udids.iter().map(|u| u.to_string()).collect()
    }

    #[test]
    fn the_browse_is_replaced_when_a_cable_comes_off_or_the_remembered_devices_change() {
        let remembered = ids(&["A"]);
        let browsing = Some(remembered.as_slice());
        assert!(keeps_browse(
            browsing,
            &remembered,
            &ids(&["A"]),
            &ids(&["A"])
        ));
        assert!(keeps_browse(browsing, &remembered, &[], &ids(&["A"])));
        assert!(!keeps_browse(browsing, &remembered, &ids(&["A"]), &[]));
        assert!(!keeps_browse(browsing, &ids(&["A", "B"]), &[], &[]));
        assert!(!keeps_browse(None, &remembered, &[], &[]));
    }

    #[test]
    fn a_listing_is_kept_two_seconds_and_answers_for_a_simulator_it_holds_while_a_new_one_is_taken_until_thirty()
     {
        let s = Duration::from_secs;
        assert_eq!(use_listing(None, true, false), Use::Taken);
        assert_eq!(use_listing(Some(s(1)), false, false), Use::Kept);
        assert_eq!(use_listing(Some(s(5)), true, false), Use::KeptAndRefresh);
        assert_eq!(use_listing(Some(s(5)), true, true), Use::Kept);
        assert_eq!(use_listing(Some(s(5)), false, false), Use::Taken);
        assert_eq!(use_listing(Some(s(40)), true, true), Use::Taken);
    }

    #[test]
    fn a_connect_takes_its_simulator_from_a_listing_younger_than_two_seconds() {
        let sim = |udid: &str| Simulator {
            udid: udid.into(),
            name: "iPhone 17 Pro".into(),
            os: "iOS 26.5".into(),
            kind: "iPhone 17 Pro".into(),
        };
        let at = |secs: u64| Instant::now() - Duration::from_secs(secs);
        let listing = |secs| Some((at(secs), vec![sim("A"), sim("B")]));
        assert_eq!(kept_simulator(&listing(0), "B"), Some(sim("B")));
        assert_eq!(kept_simulator(&listing(0), "C"), None);
        assert_eq!(kept_simulator(&listing(3), "B"), None);
        assert_eq!(kept_simulator(&None, "B"), None);
    }
}
