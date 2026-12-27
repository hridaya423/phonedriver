use async_trait::async_trait;
use tokio::sync::mpsc;

use super::{
    AppId, Button, Click, ClipboardOp, DeviceCore, FieldWindow, Gesture, Key, Result, TextInput,
    Touch,
};
use crate::element::Element;
use crate::error::{Error, Op};
use crate::raw::RawNode;

/// A text field the platform is asked to set the text of, named the way a long click names a node: by the identity it
/// was read with, in its window, with the class and the bounds it was read at (decisions D1328, D1357). Reading it
/// again is the device's own, so nothing here says where it is now.
#[derive(Debug, Clone)]
pub struct FillField {
    pub node: RawNode,
    pub text: String,
    /// Text a person must not see in a log: no device can set it, and one that cannot say so must refuse (D16).
    pub sensitive: bool,
}

/// What a fill did: how many of its fields, in the order asked, were set before the first one it refused. Every field
/// from that one on was not asked, so the caller sets them the way it always has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Filled {
    pub set: usize,
    /// How many of those, from the first on, read back as asked before the next one took the focus.
    pub read: usize,
}

/// Touches, keys, text and the clipboard.
#[async_trait]
pub trait DeviceInput: DeviceCore {
    /// Returns once every input sent before has been confirmed, with the failure of one that was not delivered. The
    /// iOS runner answers a tap when the finger is up, before XCTest confirms it (decision D672), and the daemon asks
    /// here before it settles (D673). Other inputs answer once confirmed.
    async fn landed(&self) -> Result<()> {
        Ok(())
    }
    async fn gesture(&self, g: Gesture) -> Result<()>;

    /// Substitute a verified collection scroll for this fling. Send at most one input.
    async fn fling_to_row(
        &self,
        g: Gesture,
        _app: &str,
        _list: &RawNode,
        _prefix: &str,
        _row: u32,
    ) -> Result<()> {
        self.gesture(g).await
    }
    /// Performs the platform's own long click on `target`, a node of `app`'s screen that a caller resolved from a read
    /// it holds (decision D1328). No touch is sent and nothing falls back to one: a device that cannot ask its platform
    /// for a node refuses with `Unsupported` rather than tapping where the node is. The caller keeps the guards above
    /// this — the approval guard, the aim, the settle whose diff reads the effect — and the device answers once.
    async fn long_click(&self, _app: &AppId, _target: &RawNode) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::Gesture,
            reason: "this device cannot perform the platform's own long click on a node",
        })
    }
    /// Presses `target`, a node of `app`'s screen, with the platform's own click, which goes to that node whatever is
    /// drawn over its point (decision D1830). `false` when the node was no longer as it was read, or the device has no
    /// such click: nothing was sent then. The caller keeps the guards above this, and the platform is asked once.
    async fn click(&self, _app: &AppId, _target: &RawNode) -> Result<bool> {
        Ok(false)
    }
    /// The views the platform said took a click since this was last asked, oldest first. A device that is not told
    /// says none, which proves nothing about a tap.
    fn take_clicks(&self) -> Vec<Click> {
        Vec::new()
    }
    /// Tells the device which windows, by id, the next touch was checked against. A device that can list its own
    /// windows just before it touches sends nothing and refuses with `AIM_CHANGED` when a window outside them (not the
    /// keyboard, a bar or an overlay of the accessibility service) has appeared since. `None` forgets it.
    fn aim(&self, _windows: Option<Vec<i32>>) {}
    /// Names the app the next `text` or Enter key is meant for, and the window of the field when it is aimed at one.
    /// A device that can ask which app and window would get the keys right before it sends them sends nothing, and
    /// refuses with `KEYS_ELSEWHERE` for another app and with `KEYS_IN_WINDOW` for a window that was beside the
    /// field's. Both are for that one send.
    fn keys_for(&self, _app: Option<String>, _window: Option<FieldWindow>) {}
    /// Tells the device the whole text about to be sent in runs, so a Simulator can decide once whether its HID
    /// keyboard handles all of it (length cap, smart punctuation across run boundaries) rather than piece by piece.
    fn text_runs_for(&self, _whole: Option<&TextInput>) {}
    /// Puts the caret of the focused field of `app` after its last character without a touch. `false` when the device
    /// cannot, and the caller taps there instead.
    async fn caret_to_end(&self, _app: Option<&str>) -> Result<bool> {
        Ok(false)
    }
    /// A scroll: a drag after which the list rests where the finger held still before the lift. A device whose
    /// `gesture` already stops it there plays it as a gesture.
    async fn scroll(&self, g: Gesture) -> Result<()> {
        self.gesture(g).await
    }
    /// A drag that ends held still before the lift (`drag`), after which what it moved rests where the finger held. A
    /// device whose `gesture` already rests it there plays it as a gesture.
    async fn drag(&self, g: Gesture) -> Result<()> {
        self.gesture(g).await
    }
    async fn key(&self, k: Key) -> Result<()>;
    async fn button(&self, b: Button) -> Result<()>;
    /// Whether a key sent since the last call waited past the time an app gives the keyboard to answer it (2.5 s on
    /// Android): the app then handles the key itself and handles it again when the keyboard answers (decision D319).
    /// Reading it forgets it.
    fn key_maybe_twice(&self) -> bool {
        false
    }
    /// Whether more than [`LONG_ERASE`] backspaces sent at once empty the focused field whatever it holds, because
    /// the device selects all and deletes once.
    fn long_erase_empties(&self) -> bool {
        false
    }
    async fn text(&self, t: TextInput) -> Result<()>;
    /// Sets the value of `field` as read on `app`'s screen, on that app's own element. `false` when nothing was set:
    /// `app` is not in front, no element of it is where the field was read, or the element is not the field (a web
    /// page's field is drawn by another process and cannot be set).
    async fn set_field(&self, _app: &AppId, _field: &Element, _t: TextInput) -> Result<bool> {
        Err(Error::Unsupported {
            op: Op::Text,
            reason: "this device cannot set a field where it is",
        })
    }
    /// Sets the text of each of `fields`, in order, each with the input focus and none with a touch: the platform
    /// writes a node it is shown. `app` is the app whose own window each node must be in. The device checks every
    /// field against a walk taken for it — still that node, visible, enabled, editable, offering the platform's own set
    /// — and stops at the first it refuses rather than tapping it or asking again (decision D1357). A device that
    /// cannot write a node where it is does not fall back to a touch either.
    async fn fill(&self, _app: &AppId, _fields: &[FillField]) -> Result<Filled> {
        Err(Error::Unsupported {
            op: Op::Text,
            reason: "this device cannot set the text of a node without a touch",
        })
    }
    async fn clipboard(&self, op: ClipboardOp) -> Result<Option<String>>;
    /// The touches a person makes on the device itself, from now until the receiver is dropped (decision D230), each
    /// with the moment it arrived here: a caller busy with the device reads them later (decision D654).
    async fn touches(&self) -> Result<mpsc::UnboundedReceiver<(tokio::time::Instant, Touch)>> {
        Err(Error::Unsupported {
            op: Op::Teach,
            reason: "this device's own touches cannot be read; on Android they can, and on any device the live page's takeover can teach",
        })
    }
    /// Goes back. Returns how, when the platform has more than one way (`nav-button`, `edge-swipe`).
    async fn back(&self) -> Result<Option<&'static str>> {
        self.button(Button::Back).await.map(|()| None)
    }
    /// Closes the on-screen keyboard, which the caller has seen is shown. Returns how. Android's back button closes
    /// it before it goes back.
    async fn hide_keyboard(&self) -> Result<Option<&'static str>> {
        self.back().await?;
        Ok(Some("back"))
    }
}
