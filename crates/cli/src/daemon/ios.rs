//! Booted iOS simulators, driven through the PhonedriverRunner (Simulator tier).

use std::collections::HashMap;
use std::future::Future;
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
            stopped: Vec::new(),
        })
    }

    /// A Simulator runs on this Mac: nothing it is sent crosses a network.
    fn encrypted(&self, _id: &str) -> bool {
        true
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

/// How a held iPhone or iPad is reached (decisions D1152, D1153).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Usb,
    Wifi,
}

impl Way {
    pub fn of(link: &transport::Link) -> Way {
        match link {
            transport::Link::Usb { .. } => Way::Usb,
            transport::Link::Network { .. } => Way::Wifi,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Way::Usb => "usb",
            Way::Wifi => "wifi",
        }
    }

    /// From a Mac the runner's traffic over Wi-Fi is plain TCP (D106); the cable, and off a Mac the remote pairing's
    /// tunnel, are encrypted (D826).
    pub fn encrypted(self, mac: bool) -> bool {
        self == Way::Usb || !mac
    }
}

/// A device moved between its cable and Wi-Fi is not moved back to the cable within this time of its last move, so a
/// cable that comes and goes does not move it back and forth (D1153).
pub const BACK_AFTER: Duration = Duration::from_secs(30);
/// How often, at most, a device held over Wi-Fi asks usbmuxd whether its cable is back.
pub const LOOK_EVERY: Duration = Duration::from_secs(5);
/// How long a device whose cable came off is looked for on the network before its call fails (D1152): a new browse
/// asks at once and found the device in under 2 s, the old one took up to 45 s (observed 2026-11-12).
pub const FIND_WITHIN: Duration = Duration::from_secs(10);
pub const FIND_EVERY: Duration = Duration::from_millis(500);

struct Held {
    way: Way,
    since: Instant,
    looked: Option<Instant>,
    /// A listing already waited for it on the network since it was last opened.
    awaited: bool,
}

/// Which way each iPhone or iPad was last opened, and what that allows (decisions D1152, D1153). Only a device the
/// person turned Wi-Fi on for (`wifi on`, which remembers it) ever moves; for any other nothing here asks the network
/// or usbmuxd anything.
#[derive(Default)]
pub struct Roam {
    held: HashMap<String, Held>,
}

impl Roam {
    pub fn opened(&mut self, udid: &str, way: Way, now: Instant) {
        let moved = self.held.get(udid).is_some_and(|h| h.way != way);
        let since = match (moved, self.held.get(udid)) {
            (false, Some(h)) => h.since,
            _ => now,
        };
        self.held.insert(
            udid.to_string(),
            Held {
                way,
                since,
                looked: None,
                awaited: false,
            },
        );
    }

    pub fn way(&self, udid: &str) -> Option<Way> {
        self.held.get(udid).map(|h| h.way)
    }

    /// Whether a call cut by a lost connection may be carried over the device's other way.
    pub fn can_move(&self, udid: &str, remembered: bool) -> bool {
        remembered && self.held.contains_key(udid)
    }

    /// Whether the device held over its cable is no longer on it; `cabled` is what usbmuxd lists now.
    pub fn cable_gone(&self, udid: &str, cabled: &[String]) -> bool {
        self.way(udid) == Some(Way::Usb) && !cabled.iter().any(|c| c == udid)
    }

    /// The device a listing should wait for on the network: one held over its cable, turned on for Wi-Fi, not in
    /// `listed`, and not yet waited for since its cable went. Each loss of a cable costs one wait at most, whether
    /// the listing names the device or not.
    pub fn awaited(
        &mut self,
        listed: &[String],
        remembered: &[String],
        named: Option<&str>,
    ) -> Option<String> {
        let (udid, held) = self.held.iter_mut().find(|(udid, h)| {
            h.way == Way::Usb
                && !h.awaited
                && remembered.contains(udid)
                && !listed.contains(udid)
                && named.is_none_or(|n| n == udid.as_str())
        })?;
        held.awaited = true;
        Some(udid.clone())
    }

    /// Whether to ask usbmuxd, before a call, if the cable of a device held over Wi-Fi is back: not within
    /// `BACK_AFTER` of its last move, and at most every `LOOK_EVERY`.
    pub fn look_for_cable(&mut self, udid: &str, remembered: bool, now: Instant) -> bool {
        let Some(held) = self.held.get_mut(udid).filter(|h| h.way == Way::Wifi) else {
            return false;
        };
        let rested = now.duration_since(held.since) >= BACK_AFTER;
        let due = held
            .looked
            .is_none_or(|at| now.duration_since(at) >= LOOK_EVERY);
        if !(remembered && rested && due) {
            return false;
        }
        held.looked = Some(now);
        true
    }
}

/// Lists until `done` says yes or `within` has passed, every `every`; the last listing.
pub async fn listed_within<T, F, L>(
    mut list: L,
    done: impl Fn(&T) -> bool,
    within: Duration,
    every: Duration,
) -> T
where
    L: FnMut() -> F,
    F: Future<Output = T>,
{
    let began = Instant::now();
    loop {
        let listed = list().await;
        if done(&listed) || began.elapsed() + every > within {
            return listed;
        }
        tokio::time::sleep(every).await;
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
    roam: std::sync::Mutex<Roam>,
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
            roam: std::sync::Mutex::default(),
        }
    }

    fn roam(&self) -> std::sync::MutexGuard<'_, Roam> {
        self.roam.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn remembered(&self, udid: &str) -> bool {
        phonedriver_ios::lan::remembered(&self.home)
            .iter()
            .any(|u| u == udid)
    }

    /// The udids usbmuxd lists on a cable now; nothing at all when it does not answer within a second.
    async fn on_cable(&self) -> Vec<String> {
        match tokio::time::timeout(Duration::from_secs(1), transport::cabled()).await {
            Ok(Ok(cabled)) => cabled.into_iter().map(|a| a.udid).collect(),
            _ => Vec::new(),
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
        {
            let cached = self.attached.lock().await;
            if let Some((at, answer)) = cached.as_ref()
                && reuse_attached(at.elapsed(), answer, named)
            {
                return answer.clone();
            }
        }
        let mut answer = self.list_attached().await;
        if let Ok(list) = &answer {
            let udids: Vec<String> = list.iter().map(|a| a.udid.clone()).collect();
            let remembered = phonedriver_ios::lan::remembered(&self.home);
            let waited = self.roam().awaited(&udids, &remembered, named);
            if let Some(udid) = waited {
                let found = |a: &Result<Vec<transport::Attached>, Error>| {
                    a.as_ref().is_ok_and(|l| l.iter().any(|d| d.udid == udid))
                };
                answer =
                    listed_within(|| self.list_attached(), found, FIND_WITHIN, FIND_EVERY).await;
            }
        }
        *self.attached.lock().await = Some((Instant::now(), answer.clone()));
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
        let attached = self.attached(named).await?;
        let mut described = self.described.lock().await;
        let (mut out, mut unasked) = (Vec::new(), Vec::new());
        for attached in attached {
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
        let (way, device) = self.open(id).await?;
        let udid = id.strip_prefix("ios:").unwrap_or(id);
        self.roam().opened(udid, way, Instant::now());
        Ok(device)
    }

    /// The device opened again after its connection went (D1152): for one held over its cable and remembered for
    /// Wi-Fi the listing is taken again, which waits up to `FIND_WITHIN` for it on the network (`attached`), and it is
    /// opened there under its own id. Any other device is opened as at first.
    async fn connect_again(
        &self,
        id: &str,
        display: phonedriver_core::device::DisplayMode,
    ) -> Result<Arc<dyn Device>, Error> {
        let udid = id.strip_prefix("ios:").unwrap_or(id);
        if self.roam().way(udid) == Some(Way::Usb) && self.remembered(udid) {
            let mut cached = self.attached.lock().await;
            let stale_usb = cached.as_ref().is_some_and(|(_, r)| {
                r.as_ref().is_ok_and(|list| {
                    list.iter()
                        .any(|a| a.udid == udid && matches!(a.link, transport::Link::Usb { .. }))
                })
            });
            if stale_usb {
                *cached = None;
            }
        }
        self.connect_on(id, display).await
    }

    fn over(&self, id: &str) -> Option<String> {
        let udid = id.strip_prefix("ios:")?;
        let way = self.roam().way(udid)?;
        self.remembered(udid).then(|| way.name().to_string())
    }

    async fn can_move(&self, id: &str) -> bool {
        let udid = id.strip_prefix("ios:").unwrap_or(id);
        let held = self.roam().way(udid).is_some();
        held && self.roam().can_move(udid, self.remembered(udid))
    }

    async fn is_gone(&self, id: &str) -> bool {
        let udid = id.strip_prefix("ios:").unwrap_or(id);
        if self.roam().way(udid) != Some(Way::Usb) || !self.remembered(udid) {
            return false;
        }
        let cabled = self.on_cable().await;
        self.roam().cable_gone(udid, &cabled)
    }

    fn encrypted(&self, id: &str) -> bool {
        let udid = id.strip_prefix("ios:").unwrap_or(id);
        self.roam().way(udid).is_none_or(|w| w.encrypted(XCODE))
    }

    async fn better(&self, id: &str) -> bool {
        let udid = id.strip_prefix("ios:").unwrap_or(id);
        let remembered = self.roam().way(udid) == Some(Way::Wifi) && self.remembered(udid);
        if !self.roam().look_for_cable(udid, remembered, Instant::now()) {
            return false;
        }
        let back = self.on_cable().await.iter().any(|u| u == udid);
        if back {
            *self.attached.lock().await = None;
        }
        back
    }
}

impl PhysicalSource {
    /// Opens the device `id` and says which way it was reached.
    async fn open(&self, id: &str) -> Result<(Way, Arc<dyn Device>), Error> {
        let udid = id.strip_prefix("ios:").unwrap_or(id);
        let (attached, found) = self
            .each_found(Some(udid), |id| !names(id, udid), |_| true)
            .await?
            .0
            .into_iter()
            .find(|(w, _)| w.udid == udid)
            .ok_or_else(|| Error::DeviceGone { id: id.to_string() })?;
        let found = found?;
        let way = Way::of(&attached.link);
        if self.tier(found.tier) == discovery::Tier::CoreDevice {
            let device = CoreDevice::connect(&attached, &found.model).await?;
            return Ok((
                way,
                Arc::new(match asked_tier() {
                    Some(_) => device,
                    None => device.chosen(),
                }),
            ));
        }
        if !XCODE {
            phonedriver_ios::setup::mount_cached(&attached, &self.home).await?;
            let connecting =
                IosDevice::connect_installed(&attached, &found.name, &found.model, &self.home);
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
                return Ok((
                    way,
                    Arc::new(match asked_tier() {
                        Some(_) => device,
                        None => device.chosen(),
                    }),
                ));
            }
            return Ok((way, Arc::new(started?)));
        }
        let team = self.team()?;
        let connecting =
            IosDevice::connect_physical(&attached, &found.name, &found.model, &team, &self.home);
        let device =
            after_a_second(|| starting_runner(&found.model, &self.home), connecting).await?;
        Ok((way, Arc::new(device)))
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

    #[test]
    fn only_wifi_from_a_mac_is_unencrypted_and_only_a_held_remembered_device_may_move() {
        let wifi = transport::Link::Network {
            addr: "192.168.1.20".parse().unwrap(),
            scope: None,
            pairing: None,
        };
        assert_eq!(Way::of(&wifi), Way::Wifi);
        assert_eq!(Way::of(&transport::Link::Usb { mux_id: 3 }), Way::Usb);
        assert!(Way::Usb.encrypted(true) && Way::Usb.encrypted(false));
        assert!(!Way::Wifi.encrypted(true), "the runner's port, plain TCP");
        assert!(Way::Wifi.encrypted(false), "the remote pairing's tunnel");
        let mut roam = Roam::default();
        assert!(!roam.can_move("A", true), "never opened");
        roam.opened("A", Way::Usb, Instant::now());
        assert!(roam.can_move("A", true));
        assert!(!roam.can_move("A", false), "not turned on for Wi-Fi");
        assert!(!roam.cable_gone("A", &ids(&["A"])));
        assert!(roam.cable_gone("A", &ids(&["B"])));
        roam.opened("A", Way::Wifi, Instant::now());
        assert!(!roam.cable_gone("A", &[]), "already off the cable");
    }

    #[tokio::test(start_paused = true)]
    async fn the_cable_is_looked_for_only_after_a_rest_and_at_most_every_few_seconds() {
        let mut roam = Roam::default();
        let began = Instant::now();
        roam.opened("A", Way::Usb, began);
        assert!(
            !roam.look_for_cable("A", true, began + BACK_AFTER),
            "on the cable"
        );
        roam.opened("A", Way::Wifi, began);
        assert!(!roam.look_for_cable("A", true, began + Duration::from_secs(29)));
        let rested = began + BACK_AFTER;
        assert!(roam.look_for_cable("A", true, rested));
        assert!(!roam.look_for_cable("A", true, rested + Duration::from_secs(4)));
        assert!(roam.look_for_cable("A", true, rested + LOOK_EVERY));
        assert!(!roam.look_for_cable("A", false, rested + LOOK_EVERY * 3));
        roam.opened("A", Way::Wifi, rested + LOOK_EVERY * 4);
        assert!(
            roam.look_for_cable("A", true, rested + LOOK_EVERY * 4),
            "opened again the same way is no move"
        );
        roam.opened("A", Way::Usb, rested + LOOK_EVERY * 5);
        roam.opened("A", Way::Wifi, rested + LOOK_EVERY * 6);
        assert!(
            !roam.look_for_cable("A", true, rested + LOOK_EVERY * 7),
            "moved again: rest"
        );
        assert!(
            !Roam::default().look_for_cable("A", true, rested),
            "never opened"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_is_looked_for_until_it_is_listed_and_no_longer_than_the_bound() {
        let began = Instant::now();
        let mut asked = 0;
        let found = listed_within(
            || {
                asked += 1;
                let now = began.elapsed() >= Duration::from_secs(3);
                async move { now }
            },
            |listed| *listed,
            FIND_WITHIN,
            FIND_EVERY,
        )
        .await;
        assert!(found);
        assert_eq!(asked, 7, "every half second from 0 to 3 s");
        let began = Instant::now();
        let never = listed_within(|| async { false }, |l| *l, FIND_WITHIN, FIND_EVERY).await;
        assert!(!never);
        assert!(began.elapsed() <= FIND_WITHIN, "{:?}", began.elapsed());
        assert!(
            began.elapsed() >= FIND_WITHIN - FIND_EVERY,
            "{:?}",
            began.elapsed()
        );
    }

    #[test]
    fn a_listing_waits_for_a_held_wifi_device_whose_cable_went_once_per_loss() {
        let mut roam = Roam::default();
        let now = Instant::now();
        roam.opened("A", Way::Usb, now);
        roam.opened("B", Way::Usb, now);
        let remembered = ids(&["A"]);
        assert_eq!(
            roam.awaited(&ids(&["A", "B"]), &remembered, None),
            None,
            "both on the cable"
        );
        assert_eq!(
            roam.awaited(&ids(&["A"]), &remembered, None),
            None,
            "B is not turned on for Wi-Fi"
        );
        assert_eq!(roam.awaited(&[], &remembered, None), Some("A".into()));
        assert_eq!(
            roam.awaited(&[], &remembered, None),
            None,
            "waited for once"
        );
        assert_eq!(
            roam.awaited(&[], &remembered, Some("A")),
            None,
            "named call does not repeat the wait for the same loss"
        );
        assert_eq!(roam.awaited(&[], &remembered, Some("C")), None);
        roam.opened("A", Way::Wifi, now);
        assert_eq!(
            roam.awaited(&[], &remembered, Some("A")),
            None,
            "already on Wi-Fi"
        );
        roam.opened("A", Way::Usb, now);
        assert_eq!(
            roam.awaited(&[], &remembered, Some("A")),
            Some("A".into()),
            "a new loss waits once for a named call too"
        );
        assert_eq!(roam.awaited(&[], &remembered, Some("A")), None);
    }
}
