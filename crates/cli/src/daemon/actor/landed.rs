//! Android tap routing and click reports (D1830). WebView 125 omits aria-hidden overlays from its tree
//! and sends no click events. Only a click on the named node can distinguish those pages from clear ones.

use phonedriver_core::device::Click;
use phonedriver_core::raw::RawNode;

use super::*;

/// Clock takes its notification down and puts it up again at every change to an alarm that is due soon, about 0.45 s
/// after the change, and as it comes down its window covers the whole app for a moment (Android 14).
const BANNER_MAY_RETURN: Duration = Duration::from_secs(30);
const CLICK_COMES_LATE: Duration = Duration::from_millis(150);

/// The control a tap is for, as the read it was named on had it.
pub(super) struct Meant {
    app: AppId,
    node: RawNode,
    /// The identities of the control and all in it.
    own: HashSet<String>,
    presses: bool,
    in_a_page: bool,
    /// It is in a dialog that shares the screen with the keyboard: Clock's label dialog went up 106 points after two
    /// reads alike, and the tap for its `OK` hit the keyboard (Android 14).
    by_the_keyboard: bool,
}

fn up(tree: &RawTree, i: usize) -> impl Iterator<Item = usize> + '_ {
    std::iter::successors(tree.nodes[i].parent, |&p| tree.nodes[p].parent)
}

fn meant(tree: &RawTree, named: &RawNode) -> Option<Meant> {
    let id = named.source_id.as_ref()?;
    let named = tree
        .nodes
        .iter()
        .position(|n| n.window == named.window && n.source_id.as_ref() == Some(id))?;
    let web = up(tree, named).find(|&a| tree.nodes[a].role == Role::WebView);
    let taps = |i: usize| tree.nodes[i].actions.contains(Actions::TAP);
    let control = std::iter::once(named)
        .chain(up(tree, named).take_while(|&a| Some(a) != web))
        .find(|&i| taps(i));
    let i = control.unwrap_or(named);
    let node = tree.nodes[i].clone();
    let app = tree
        .windows
        .iter()
        .find(|w| w.id == node.window)?
        .package
        .clone()?;
    let own = tree
        .nodes
        .iter()
        .enumerate()
        .filter(|(j, n)| n.window == node.window && (*j == i || up(tree, *j).any(|a| a == i)))
        .filter_map(|(_, n)| n.source_id.clone())
        .collect();
    Some(Meant {
        presses: control.is_some() && !node.role.is_text_entry() && node.role != Role::Menu,
        app: AppId(app),
        own,
        node,
        in_a_page: web.is_some(),
        by_the_keyboard: web.is_none() && super::pick::dialog_and_keyboard(tree).is_some(),
    })
}

impl Meant {
    fn hit(&self, clicks: &[Click]) -> bool {
        clicks.iter().any(|c| {
            c.window == self.node.window && c.node.as_ref().is_some_and(|n| self.own.contains(n))
        })
    }

    /// The other app a click went to.
    fn missed(&self, clicks: &[Click]) -> Option<String> {
        clicks
            .iter()
            .filter_map(|c| c.package.clone())
            .find(|p| *p != self.app.0)
    }
}

impl Actor {
    /// The control the tap on `r` at `at` is for, on the read the agent's screen came from.
    pub(super) fn meant(&self, s: &Session, r: Ref) -> Option<Meant> {
        let shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        let tree = shown.as_ref()?;
        let node = s.refs.checked_node(s.last.as_ref()?, tree, r).ok()?;
        meant(tree, node)
    }

    /// Notes where a system window lies over the app, as it may be back there before the next tap.
    pub(super) fn note_banner(&self, tree: &RawTree) {
        if !phonedriver_core::taken::system_over_front(tree, self.screen_size())
            .is_some_and(|(cover, _)| !cover.call)
        {
            return;
        }
        *self.banner_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(self.now());
    }

    fn a_banner_may_return(&self) -> bool {
        let last = self.banner_at.lock().unwrap_or_else(|e| e.into_inner());
        last.is_some_and(|when| self.now().saturating_sub(when) < BANNER_MAY_RETURN)
    }

    /// Presses the control itself where something else may take the finger. `false` where the point is not in
    /// doubt or the control takes no press of its own: nothing was sent.
    pub(super) async fn pressed_itself(
        &mut self,
        device: &dyn Device,
        meant: &Meant,
    ) -> Result<bool, Error> {
        let doubt = meant.in_a_page
            || meant.by_the_keyboard
            || self.a_banner_may_return()
            || self.setting_boxes;
        if !meant.presses || !doubt {
            return Ok(false);
        }
        let sent = self.watching(device.click(&meant.app, &meant.node)).await?;
        if !sent && meant.in_a_page {
            return Err(Error::Refused {
                detail: "the web control changed or no longer accepts a click, so nothing was sent"
                    .into(),
            });
        }
        Ok(sent)
    }

    /// Fails the tap when the platform says another app took it, and tells of no click on the control.
    pub(super) async fn landed(
        &mut self,
        device: &dyn Device,
        meant: Meant,
        named: &str,
    ) -> Result<(), Error> {
        let mut clicks = device.take_clicks();
        let before = self
            .tapped_before
            .replace((meant.node.window, meant.own.clone()));
        if let Some((window, ids)) = before {
            clicks
                .retain(|c| c.window != window || c.node.as_ref().is_none_or(|n| !ids.contains(n)));
        }
        if meant.hit(&clicks) || meant.missed(&clicks).is_none() {
            return Ok(());
        }
        tokio::time::sleep(CLICK_COMES_LATE).await;
        clicks.extend(device.take_clicks());
        let Some(other) = meant.missed(&clicks).filter(|_| !meant.hit(&clicks)) else {
            return Ok(());
        };
        self.settles
            .push(json!({"tap_taken": {"by": other, "clicks": clicks.len()}}));
        Err(Error::Refused {
            detail: format!(
                "{} came over {named} and took the tap, so {named} was not pressed; check what that did before going on",
                self.app_called(&other)
            ),
        })
    }
}
