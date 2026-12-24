use super::{App, AppId, AppOp, DeviceCore, Installed, Result, Shortcut, Url};
use crate::error::{Error, Op};
use async_trait::async_trait;

/// Installing, starting, stopping and watching apps.
#[async_trait]
pub trait DeviceApps: DeviceCore {
    /// Opens `url`, in `app` when given, and returns the app that handles it when the platform says which.
    async fn open_url(&self, url: &Url, app: Option<&AppId>) -> Result<Option<AppId>>;
    async fn apps(&self) -> Result<Vec<App>>;
    /// Brings `app` to the front. With `fresh` it opens on its first screen, whatever screens its task still holds.
    async fn launch(&self, app: &AppId, fresh: bool) -> Result<()>;
    async fn foreground(&self) -> Result<Option<AppId>>;
    /// Whether `front`, another app than `app`, shows a screen that `app` opened in its own task: `app` is then in
    /// front (decision D979).
    async fn shows_within(&self, _app: &AppId, _front: &AppId) -> Result<bool> {
        Ok(false)
    }
    /// The app the system's Home goes to, so a reply can name it the home screen; `None` where the device does not say.
    async fn home_app(&self) -> Result<Option<AppId>> {
        Ok(None)
    }
    /// `app`'s launcher shortcuts, read now; `None` where the platform gives no way to list another app's.
    async fn shortcuts(&self, _app: &AppId) -> Result<Option<Vec<Shortcut>>> {
        Ok(None)
    }
    /// Starts the shortcut `id` of `app`.
    async fn start_shortcut(&self, _app: &AppId, _id: &str) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::Launch,
            reason: "this device gives no way to start an app's shortcuts",
        })
    }
    /// Opens the page of `app` that declares `title` as its own, as Android's Settings does with its pages, and says
    /// whether one page did (decision D1418).
    async fn open_page(&self, _app: &AppId, _title: &str) -> Result<bool> {
        Ok(false)
    }
    /// Whether this device hears of an app's requests only from a launch made for them (decision D420).
    fn watches_launches(&self) -> bool {
        false
    }
    /// Whether an app that runs without being watched must be stopped to be watched; false where the requests are
    /// heard from outside the app.
    fn watch_needs_restart(&self) -> bool {
        true
    }
    /// Whether `app` runs now under a launch made for its requests.
    async fn watching(&self, _app: &AppId) -> Result<bool> {
        Ok(false)
    }
    /// Brings `app` to the front, started so that its requests are heard (decision D420).
    async fn launch_watched(&self, _app: &AppId) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::Launch,
            reason: "this device hears no app's requests from a launch",
        })
    }
    /// Stops `app` and starts it again with phonedriver's Compose reader in it, so a source read names each Compose
    /// element's file and line (decision D865).
    async fn launch_sourced(&self, _app: &AppId) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::Launch,
            reason: "only an Android app built with Jetpack Compose starts with source lines; launch without `--source`",
        })
    }
    /// Whether `app` has a process now, so a launch can tell a cold start from bringing a running app to the
    /// front. `None` when the platform cannot tell.
    async fn running(&self, _app: &AppId) -> Result<Option<bool>> {
        Ok(None)
    }
    /// Grants runtime permissions to an installed app, before it is launched.
    async fn grant(&self, _app: &AppId, _permissions: &[String]) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::Launch,
            reason: "this device cannot grant permissions",
        })
    }
    /// Takes runtime permissions away from an installed app, so its next request asks again.
    async fn revoke(&self, _app: &AppId, _permissions: &[String]) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot revoke permissions",
        })
    }
    /// Delivers a push notification with this JSON `payload` to an installed app, as the platform's push service
    /// would, so the app's handling of it can be tested.
    async fn push(&self, _app: &AppId, _payload: &str) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot be sent a push notification to test an app with",
        })
    }
    /// Installs the app file at `path` (on the daemon's machine).
    async fn install(&self, _path: &std::path::Path) -> Result<Installed> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot install apps",
        })
    }
    /// A token that changes when the app is removed and installed again, so a record of an install can tell that
    /// app from a later one under the same id. `None` where the device has no such token.
    async fn installed_at(&self, _app: &AppId) -> Result<Option<String>> {
        Ok(None)
    }
    /// A token that changes when the app's package is replaced, which stops the app. `None` where the device has no
    /// such token.
    async fn updated_at(&self, _app: &AppId) -> Result<Option<String>> {
        Ok(None)
    }
    /// The installed app's version as its store shows it, with its build number: `4.37.1 (437001)`. `None` where
    /// the device cannot tell.
    async fn app_build(&self, _app: &AppId) -> Result<Option<String>> {
        Ok(None)
    }
    async fn app_op(&self, _op: AppOp, _app: &AppId) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot stop, clear or remove apps",
        })
    }
    /// Saves the data of `app` into the empty folder `dest` and returns how many bytes it holds. The app is stopped.
    async fn app_data_save(&self, _app: &AppId, _dest: &std::path::Path) -> Result<u64> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot save an app's data",
        })
    }
    /// Replaces the data of `app` with what `app_data_save` put in `from`. The app is stopped.
    async fn app_data_restore(&self, _app: &AppId, _from: &std::path::Path) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot put an app's data back",
        })
    }
}
