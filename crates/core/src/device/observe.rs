use async_trait::async_trait;
use tokio::sync::watch;

use super::{AppExit, AppId, DeviceCore, LogReply, LogRequest, PageSpot, Result, WebPage};
use crate::error::{Error, Op};
use crate::network::{LogWait, LogWaited, NetworkView};
use crate::notice::Notices;

/// What apps do beyond the screen: faults, requests, logs, cost and the pages and sources behind a screen.
#[async_trait]
pub trait DeviceObserve: DeviceCore {
    /// The crashes and unanswering apps the device tells of as they happen (decision D681); `None` on a device
    /// that only has a log to read.
    fn faults(&self) -> Option<watch::Receiver<crate::fault::Faults>> {
        None
    }
    /// The requests the page in front made, as its browser reported them (decision D214); `None` on a device that
    /// cannot see any.
    fn requests(&self) -> Option<std::sync::Arc<crate::requests::Requests>> {
        None
    }
    /// Whether the only requests this device sees are those of a web page (decision D987).
    fn requests_from_pages_only(&self) -> bool {
        false
    }
    /// What `app` drew since the counters were last reset, and the memory it holds now (decision D445). With `reset`
    /// the frame counters start again after the read, so the next read counts the frames of what comes between.
    async fn perf(&self, _app: &AppId, _reset: bool) -> Result<crate::perf::Reading> {
        Err(Error::Unsupported {
            op: Op::Perf,
            reason: "this device reads no frame times or memory per app; an Android device does",
        })
    }
    /// The memory `app`'s process holds now, in kilobytes; `None` when it is not running (decision D612).
    async fn memory_kb(&self, app: &AppId) -> Result<Option<u64>> {
        Ok(self.perf(app, false).await?.memory_kb)
    }
    /// What `app` keeps on disk now: its preference files, its files and its SQLite tables (decision D452).
    async fn storage(&self, _app: &AppId) -> Result<crate::storage::Snapshot> {
        Err(Error::Unsupported {
            op: Op::Storage,
            reason: "this device cannot read an app's data; an Android emulator, or a debuggable app on a phone, can",
        })
    }
    /// The counters that say what `app` costs a battery: the wake locks its uid holds now, its CPU time and the
    /// device's power estimate for it (decision D449).
    async fn drain(&self, _app: &AppId) -> Result<crate::drain::Reading> {
        Err(Error::Unsupported {
            op: Op::Drain,
            reason: "this device reads no battery counters per app; an Android device does",
        })
    }
    /// The links `app` answers and the components that answer an intent filter (decision D456).
    async fn routes(&self, _app: &AppId) -> Result<crate::routes::Routes> {
        Err(Error::Unsupported {
            op: Op::Routes,
            reason: "this device lists no routes of an app; an Android device does",
        })
    }
    /// How long after a crash [`Device::logs`] may still not name it; zero where the log has it at once.
    fn crash_report_delay(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
    async fn logs(&self, _req: &LogRequest) -> Result<LogReply> {
        Err(Error::Unsupported {
            op: Op::Logs,
            reason: "this device's app logs cannot be read; Android devices have them",
        })
    }
    /// What became of `app`'s process in the last `since`, from the device's log: faster than a crash report, and
    /// without the function.
    async fn app_exit(&self, _app: &AppId, _since: std::time::Duration) -> Result<AppExit> {
        Err(Error::Unsupported {
            op: Op::Logs,
            reason: "this device's log does not say how an app ended",
        })
    }
    /// Waits for a log line, from now on, that holds one of `req.patterns`; the device streams its own log.
    async fn log_wait(&self, _req: &LogWait) -> Result<LogWaited> {
        Err(Error::Unsupported {
            op: Op::Logs,
            reason: "this device's log cannot be followed; Android devices and the iOS Simulator can",
        })
    }
    /// The networks the device is on, their DNS, and always-on VPN state, as the platform reports them.
    async fn network(&self) -> Result<NetworkView> {
        Err(Error::Unsupported {
            op: Op::Network,
            reason: "this device's networks cannot be read; Android devices can",
        })
    }
    /// The notifications the device is showing, newest first, with the time on its own clock.
    async fn notifications(&self) -> Result<Notices> {
        Err(Error::Unsupported {
            op: Op::Notifications,
            reason: "this device's notifications cannot be listed; an Android device's and an iOS Simulator's can",
        })
    }
    /// The web page `app` shows (the app in front when `None`), read from the browser and not from the screen.
    async fn page(&self, app: Option<&AppId>) -> Result<WebPage> {
        let _ = app;
        Err(Error::Unsupported {
            op: Op::Page,
            reason: "this device's web pages cannot be read whole; on Android, Chrome's and a debug build's can",
        })
    }
    /// Scrolls the web page in front to its one control or text of that name, and says where it then is; `None` when
    /// it has none, or several, or this device cannot.
    async fn page_to(&self, name: &str) -> Result<Option<PageSpot>> {
        let _ = name;
        Ok(None)
    }
    /// Where the app's own code made what `app` shows now, from a framework's debug build (decision D333). It is read
    /// only when asked: an ordinary snapshot never calls it.
    async fn sight(&self, app: &AppId) -> Result<crate::sight::Sight> {
        let _ = app;
        Err(Error::Unsupported {
            op: Op::Sight,
            reason: "this device gives no source lines; on Android, a Flutter or React Native debug build and an app's layout views do",
        })
    }
}
