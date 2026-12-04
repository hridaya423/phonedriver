use super::{DeviceCore, Recorded, Result};
use crate::error::{Error, Op};
use crate::files::Shelf;
use async_trait::async_trait;

/// Files on the device and recordings of its screen.
#[async_trait]
pub trait DeviceFiles: DeviceCore {
    /// Starts writing the screen's video to an MP4 file at `path`, from the picture now on screen. `fps` asks a device
    /// whose encoder is held below it for that many frames a second; a device that records at its own rate ignores it.
    async fn record_start(&self, _path: &std::path::Path, _fps: Option<u32>) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::Record,
            reason: "this device has no video stream to record; Android devices and the iOS Simulator record",
        })
    }
    /// Ends the recording and finishes its file. `None` when none was running.
    async fn record_stop(&self) -> Result<Option<Recorded>> {
        Err(Error::Unsupported {
            op: Op::Record,
            reason: "this device has no video stream to record; Android devices and the iOS Simulator record",
        })
    }
    /// Writes `bytes` as the file `name` in a folder of the device's shared storage and tells the device's media
    /// index, so a picture shows in the gallery. Answers the file's path on the device. A file already there is
    /// not replaced.
    async fn file_push(&self, _to: Shelf, _name: &str, _bytes: &[u8]) -> Result<String> {
        Err(Error::Unsupported {
            op: Op::Files,
            reason: "files cannot be copied to or from this device; an Android device's Pictures and Download folders and a Simulator's photo library can",
        })
    }
    /// The bytes of the file at `path`, which `files::shared` made. A file over `limit` bytes is refused.
    async fn file_pull(&self, _path: &str, _limit: u64) -> Result<Vec<u8>> {
        Err(Error::Unsupported {
            op: Op::Files,
            reason: "files cannot be copied to or from this device; an Android device's Pictures and Download folders and a Simulator's photo library can",
        })
    }
    /// Every file under the shelves a pull may read, or under `folder` (which `files::folder` made), with the
    /// device's clock. Hidden files and folders are left out.
    async fn file_list(&self, _folder: Option<&str>) -> Result<crate::files::Listing> {
        Err(Error::Unsupported {
            op: Op::Files,
            reason: "files cannot be copied to or from this device; an Android device's Pictures and Download folders and a Simulator's photo library can",
        })
    }
}
