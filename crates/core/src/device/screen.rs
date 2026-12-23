use async_trait::async_trait;
use tokio::sync::watch;

use super::{AppId, Capabilities, DeviceCore, FrameRef, Image, Quality, Result, VideoFeed};
use crate::calendar::CalendarNames;
use crate::geometry::{Point, Rect, Size};
use crate::raw::RawTree;

/// Reading what the screen shows: its tree, its frames and its pictures.
#[async_trait]
pub trait DeviceScreen: DeviceCore {
    async fn tree(&self) -> Result<RawTree>;
    /// `None` when the device has no frame stream and settle polls screenshots.
    fn frames(&self) -> Option<watch::Receiver<FrameRef>>;
    /// The frames numbered after `seq` that the stream still holds, oldest first: `frames()` gives only the newest, and
    /// a settle reads every frame that arrived while it awaited something else. Empty for a device that keeps none.
    fn frames_after(&self, _seq: u64) -> Vec<FrameRef> {
        Vec::new()
    }
    /// When the last gesture that was held back was made: an iOS Simulator holds a touch near the top while it looks
    /// for a notification banner over it. The wait for the screen's answer starts there (decision D882).
    fn gesture_held_until(&self) -> Option<tokio::time::Instant> {
        None
    }
    /// What the frame stream shows moving by itself, for a device whose `frames()` come from a `FrameStore`.
    fn motion(&self) -> Option<std::sync::Arc<crate::motion::Tracker>> {
        None
    }
    /// Waits until `frames()` has delivered what the screen showed when this was called. `None` when the device
    /// cannot tell, and its stream is taken as current. `Some(Ok(Some(t)))`: the device last presented a frame at
    /// `t` on its own clock (`FrameRef::device_us`), so the frames are not all delivered until one stamped `t` or
    /// later has come (decision D284).
    async fn stream_current(&self) -> Option<Result<Option<u64>>> {
        None
    }
    /// The parts of the screen the system draws by itself, the status bar with its clock and the home indicator: a
    /// change wholly inside one is not an app's answer to a tap elsewhere (decision D277). Empty when not known.
    fn system_bars(&self) -> Vec<Rect> {
        Vec::new()
    }
    /// Whether a web view's page can reach this device's tree a moment after the web view itself, so a read that
    /// finds a web view with nothing readable in it waits for the page (decision D283). Seen only on an iOS
    /// Simulator read through the runner; elsewhere no read waits for it.
    fn web_page_lags(&self) -> bool {
        false
    }
    /// Moves the reads, for the rest of the session, to a route that tells what scrolls, when the route they take
    /// cannot tell and the screen may hold a list (decision D312). True when the next read goes by that route.
    async fn read_what_scrolls(&self) -> bool {
        false
    }
    /// Whether `frames()` follows the screen as it is drawn, so a change made during an input shows when it happens.
    fn frames_follow(&self) -> bool {
        self.info().capabilities.contains(Capabilities::FRAMES)
    }
    /// Whether `tree()` answers in tens of milliseconds and shows a page from its first moment, so a reply can be
    /// made from reads that begin with the input (decisions D1356, D1368).
    fn tree_leads(&self) -> bool {
        self.info().id.starts_with("android:")
    }
    async fn screenshot(&self, q: Quality) -> Result<Image>;
    /// The screen at its own pixels, which a store asks for: `screenshot` is one pixel to the point.
    async fn screenshot_pixels(&self) -> Result<Image> {
        self.screenshot(Quality(100)).await
    }
    /// The encoded stream, for a watcher that decodes it itself. `None` when the device sends no H.264.
    fn video(&self) -> Option<VideoFeed> {
        None
    }
    /// The parts of the screen where a touch that goes down starts a system gesture (Back at the sides, Home at the
    /// bottom, the notification shade at the top), in points, as the platform reports them now (decision D264).
    /// Empty when it reports none: three-button navigation has no side areas, and an iOS device says nothing.
    async fn gesture_zones(&self) -> Vec<Rect> {
        Vec::new()
    }
    /// What the system draws over the app for a moment right now, in points, with its shadow: each Android toast
    /// (`toast`), such as the "pasted from your clipboard" bubble, and a heads-up notification (`notification`). Empty
    /// where the platform names none.
    async fn overlays(&self) -> Vec<(&'static str, Rect)> {
        Vec::new()
    }
    /// The frame of the element a touch at `at` reaches, where the platform can be asked and answers: an iOS
    /// Simulator. It tells which of two elements is on top where the tree has no drawing order.
    async fn hit(&self, _at: Point) -> Result<Option<Rect>> {
        Ok(None)
    }
    /// The names of the months and of the halves of the day in the language `app` (the app in front when `None`)
    /// is drawn in, or `None` when the device cannot tell (decision D125).
    async fn calendar_names(&self, _app: Option<&AppId>) -> Result<Option<CalendarNames>> {
        Ok(None)
    }
    /// How many times the apps with a Compose reader have applied changes from recomposing, as one word to compare
    /// before and after a read (decision D908); `None` when no reader runs.
    async fn compose_changes(&self) -> Option<String> {
        None
    }
    /// The platform's own tree JSON with a `density` key, for saving fixtures; `None` when the platform has none.
    /// The screen size now, for a device that cannot announce a rotation as `DisplayChanged` in time for the next
    /// header. `None` means the daemon tracks the size from events.
    fn current_screen(&self) -> Option<Size> {
        None
    }
    /// True when a window of `tree` is secure (`FLAG_SECURE`): its pixels are black while its tree reads.
    fn secure_content_hidden(&self, _tree: &RawTree) -> bool {
        false
    }
    async fn capture_tree(&self) -> Result<Option<String>> {
        Ok(None)
    }
}
