//! A clean screen for a recording (decision D315): what `demo on` changes on a device, and what each value was.

use serde::{Deserialize, Serialize};

/// One value `demo on` changes, as it was before: `None` when the device held no value for it, which `demo off`
/// deletes rather than writing a default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Before {
    pub key: String,
    pub was: Option<String>,
}

/// The clock: a status bar whose system UI lists no receiver for the demo clock command keeps the real time.
pub const PART_CLOCK: &str = "clock";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DemoStep {
    /// The values `On` will change, as they are now. Refused when something else already dressed the screen, since
    /// its dressing would be taken for what was there.
    Read,
    /// 9:41, battery full and not charging, Wi-Fi and mobile signal full, no notification icons. Answers the parts of
    /// the dressing the device's status bar has no receiver for, by their `PART_*` name, so the reply can leave
    /// them out.
    On,
    /// Puts back what `Read` gave.
    Off { was: Vec<Before> },
}
