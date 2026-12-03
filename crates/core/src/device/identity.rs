use async_trait::async_trait;
use tokio::sync::broadcast;

use super::{AppId, DeviceEvent, DeviceInfo, Profile, Result, ScreenState};
use crate::error::{Error, Op};

/// What the device is and the state of the session with it.
#[async_trait]
pub trait DeviceCore: Send + Sync {
    fn info(&self) -> &DeviceInfo;
    /// What a person and an agent should read once a session about how this device is driven, when that was
    /// chosen for them rather than asked for (decision D261).
    fn notice(&self) -> Option<&'static str> {
        None
    }
    /// Gives up on a connection that has stopped answering: what waits for the device fails at once, as when the
    /// connection drops (decision D823).
    fn sever(&self) {}
    /// Names the running agent behind this device, where there is one: another name is another agent, whose screens
    /// are new (decision D930).
    fn agent(&self) -> Option<String> {
        None
    }
    /// The id of the virtual display this device works on, when it works on one.
    fn hidden_display(&self) -> Option<u32> {
        None
    }
    /// The user profile this lane's apps run as, when phonedriver made one for it (decision D615).
    fn profile(&self) -> Option<Profile> {
        None
    }
    /// Gives this lane a profile, or keeps the one it has, and installs `apps` into it. `true` when it was made now.
    async fn profile_new(&self, _apps: &[AppId]) -> Result<(Profile, bool)> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "only an Android device has user profiles",
        })
    }
    /// Removes this lane's profile and everything in it; `None` when it has none.
    async fn profile_remove(&self) -> Result<Option<Profile>> {
        Ok(None)
    }
    /// Told as each call starts whether it only looks. Only such a call's tree reads may rest on an earlier walk;
    /// every read of a call that can act is walked (decision D640). A device never told walks every time.
    fn call_begins(&self, _only_looks: bool) {}
    /// Drains what was learned about the device that a call's trace line and `why` keep and no reply says (D641).
    fn take_remarks(&self) -> Vec<String> {
        Vec::new()
    }
    /// What a report handed to someone else calls this device, when `info().model` is a name its owner gave it.
    fn shared_model(&self) -> Option<String> {
        None
    }
    fn events(&self) -> broadcast::Receiver<DeviceEvent>;
    /// The phone's own serial number, which stays the same when its connection changes. `None` where the device's id
    /// already is that.
    async fn hardware_serial(&self) -> Result<Option<String>> {
        Ok(None)
    }
    /// A device with no screen power or lock state reports an awake, unlocked screen.
    async fn screen_state(&self) -> Result<ScreenState> {
        Ok(ScreenState {
            on: true,
            locked: false,
            secure: false,
            focused: true,
            assumed: false,
        })
    }
    async fn wake(&self) -> Result<()> {
        Ok(())
    }
    /// The person allowed input again after a `DeviceEvent::Stopped` (decision D238).
    async fn resume(&self) -> Result<()> {
        Ok(())
    }
}
