//! Standing orders: what to do about an interruption the agent knows is coming (decision D150).

use std::fmt;

use crate::alert;
use crate::element::{Actions, ElementState, Role};
use crate::geometry::Size;
use crate::prune::Node;
use crate::raw::RawTree;
use crate::render::Rendered;
use crate::text::fold;

/// What to do with a system alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertOrder {
    Allow,
    Deny,
    Stop,
}

/// One standing order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    /// Tap the control with exactly this label when it interrupts.
    Dismiss(String),
    Alerts(AlertOrder),
    /// Every request the page made during the action goes in its reply, not only the failed ones (decision D215).
    Net,
    /// The reply names the frames, janky frames, worst frame and memory of the action when they are notable (decision D445).
    Perf,
}

impl Order {
    /// `dismiss:"No thanks"` (the quotes are optional) or `alerts:allow|deny|stop`.
    pub fn parse(text: &str) -> Result<Order, String> {
        let text = text.trim();
        let (kind, rest) = text.split_once(':').unwrap_or((text, ""));
        let rest = rest.trim();
        match text {
            "net" => return Ok(Order::Net),
            "perf" => return Ok(Order::Perf),
            _ => {}
        }
        match kind.trim() {
            "dismiss" => {
                let label = rest
                    .strip_prefix('"')
                    .and_then(|r| r.strip_suffix('"'))
                    .unwrap_or(rest);
                if label.trim().is_empty() {
                    return Err(format!(
                        "`{text}` names no label; write `dismiss:\"No thanks\"`"
                    ));
                }
                Ok(Order::Dismiss(label.to_string()))
            }
            "alerts" => match rest {
                "allow" => Ok(Order::Alerts(AlertOrder::Allow)),
                "deny" => Ok(Order::Alerts(AlertOrder::Deny)),
                "stop" => Ok(Order::Alerts(AlertOrder::Stop)),
                _ => Err(format!(
                    "`{text}` is not an alerts order; use alerts:allow, alerts:deny or alerts:stop"
                )),
            },
            _ => Err(format!(
                "`{text}` is not a standing order; use dismiss:\"<label>\", alerts:allow|deny|stop, net or perf"
            )),
        }
    }

    pub fn parse_all(texts: &[String]) -> Result<Vec<Order>, String> {
        texts.iter().map(|t| Order::parse(t)).collect()
    }
}

impl fmt::Display for Order {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Order::Dismiss(label) => write!(f, "dismiss:\"{label}\""),
            Order::Alerts(AlertOrder::Allow) => f.write_str("alerts:allow"),
            Order::Alerts(AlertOrder::Deny) => f.write_str("alerts:deny"),
            Order::Alerts(AlertOrder::Stop) => f.write_str("alerts:stop"),
            Order::Net => f.write_str("net"),
            Order::Perf => f.write_str("perf"),
        }
    }
}

/// The orders of a call: the session's, then the call's own. An `alerts` order of the call replaces the session's.
pub fn merged(session: &[Order], call: &[Order]) -> Vec<Order> {
    let mut all: Vec<Order> = session.to_vec();
    for order in call {
        if matches!(order, Order::Alerts(_)) {
            all.retain(|o| !matches!(o, Order::Alerts(_)));
        }
        if !all.contains(order) {
            all.push(order.clone());
        }
    }
    all
}

/// Where the interruption is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Alert,
    Dialog,
    Page,
}

/// The control an order taps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub r#ref: crate::element::Ref,
    pub label: String,
    /// `dismissed`, `allowed` or `denied`.
    pub did: &'static str,
    pub layer: Layer,
}

const ALLOW_IDS: &[&str] = &[
    "permission_allow_button",
    "permission_allow_foreground_only_button",
    "permission_allow_one_time_button",
];
const DENY_IDS: &[&str] = &[
    "permission_deny_button",
    "permission_deny_and_dont_ask_again_button",
];
const ALLOW_LABELS: &[&str] = &[
    "Allow",
    "Allow While Using App",
    "Allow Full Access",
    "Allow Once",
];
const DENY_LABELS: &[&str] = &["Don't Allow", "Deny"];

/// The layer the screen's interruption is in, as the indices of the elements in it, or `None` when nothing
/// interrupts. An interruption is a system alert (`alert::find`), a dialog window of the app (`header.popup`), an
/// element the platform calls a dialog or alert (an iOS sheet), or, when `page` is set, the app's own front window:
/// the first screen of a launch is the one place a first-run page can be told from the page the agent wants.
fn layer(
    tree: &RawTree,
    nodes: &[Node],
    now: &Rendered,
    screen: Size,
    page: bool,
) -> Option<(Layer, Vec<usize>)> {
    if now.front_unclear() || nodes.len() != now.elements.len() {
        return None;
    }
    let in_window = |window: i32| -> Vec<usize> {
        (0..nodes.len())
            .filter(|&i| tree.nodes[nodes[i].raw].window == window)
            .collect()
    };
    if let Some((window, _)) = alert::find(tree, screen).first() {
        let members = in_window(*window);
        if !members.is_empty() {
            return Some((Layer::Alert, members));
        }
    }
    let front = tree.windows.iter().find(|w| {
        w.kind == "application"
            && w.package.is_some()
            && !alert::find(tree, screen).iter().any(|(id, _)| *id == w.id)
    });
    if now.header.popup
        && let Some(w) = front
    {
        return Some((Layer::Dialog, in_window(w.id)));
    }
    if let Some(sheet) = now
        .elements
        .iter()
        .rposition(|e| matches!(e.role, Role::Dialog | Role::Alert))
    {
        let inside = |mut i: usize| loop {
            if i == sheet {
                return true;
            }
            match now.parents[i] {
                Some(p) => i = p,
                None => return false,
            }
        };
        let members: Vec<usize> = (0..nodes.len()).filter(|&i| inside(i)).collect();
        return Some((Layer::Dialog, members));
    }
    // An iOS sheet has no element of its own: the Simulator's tree held the region that closes it, `dismiss popup`,
    // and the sheet's text and buttons beside it (iOS 26.5). A tap anywhere but the sheet lands on that region.
    if let Some(region) = now
        .elements
        .iter()
        .position(|e| e.id.as_deref() == Some("PopoverDismissRegion"))
    {
        let members: Vec<usize> = (0..nodes.len()).filter(|&i| i != region).collect();
        return Some((Layer::Dialog, members));
    }
    if page && let Some(w) = front {
        return Some((Layer::Page, in_window(w.id)));
    }
    None
}

fn pressable(now: &Rendered, members: &[usize], mut i: usize) -> Option<usize> {
    loop {
        let e = &now.elements[i];
        if e.actions.intersects(Actions::TAP) {
            return Some(i);
        }
        i = now.parents[i].filter(|p| members.contains(p))?;
    }
}

fn labelled(now: &Rendered, members: &[usize], want: &str) -> Vec<usize> {
    let want = fold(want);
    let mut found = Vec::new();
    for &i in members {
        let e = &now.elements[i];
        let reads = e.label.as_deref().is_some_and(|l| fold(l) == want)
            || e.hint
                .as_deref()
                .is_some_and(|h| h.split(" · ").any(|p| fold(p) == want));
        if !reads {
            continue;
        }
        if let Some(target) = pressable(now, members, i)
            && now.elements[target].state.contains(ElementState::ENABLED)
            && !found.contains(&target)
        {
            found.push(target);
        }
    }
    found
}

fn answer(
    tree: &RawTree,
    nodes: &[Node],
    now: &Rendered,
    members: &[usize],
    ids: &[&str],
    labels: &[&str],
    by_label: bool,
) -> Option<usize> {
    let by_id = ids.iter().find_map(|want| {
        members.iter().copied().find(|&i| {
            let id = tree.nodes[nodes[i].raw].resource_id.as_deref();
            id.and_then(|id| id.rsplit('/').next()) == Some(*want)
                && now.elements[i].actions.intersects(Actions::TAP)
        })
    });
    by_id.or_else(|| {
        if !by_label {
            return None;
        }
        labels.iter().find_map(|want| {
            let hits = labelled(now, members, want);
            (hits.len() == 1).then(|| hits[0])
        })
    })
}

/// What the orders do on this screen, if anything. `tree` and `nodes` are the raw tree `now` was built from and its
/// pruned nodes; `page` is set after a `launch` or `open`; `expected` is the element the next step of the chain
/// touches, when it is on this screen: an interruption that holds it is what the chain wants, so no order fires.
pub fn pick(
    orders: &[Order],
    tree: &RawTree,
    nodes: &[Node],
    now: &Rendered,
    screen: Size,
    page: bool,
    expected: Option<crate::element::Ref>,
) -> Option<Pick> {
    if orders.is_empty() {
        return None;
    }
    let (layer, members) = layer(tree, nodes, now, screen, page)?;
    if expected
        .and_then(|r| now.index_of(r))
        .is_some_and(|i| members.contains(&i))
    {
        return None;
    }
    let alerts = orders.iter().rev().find_map(|o| match o {
        Order::Alerts(a) => Some(*a),
        Order::Dismiss(_) | Order::Net | Order::Perf => None,
    });
    if layer == Layer::Alert && alerts == Some(AlertOrder::Stop) {
        return None;
    }
    let chosen = |i: usize, did: &'static str| {
        let e = &now.elements[i];
        Some(Pick {
            r#ref: e.r#ref,
            label: e
                .label
                .clone()
                .or_else(|| e.value.clone())
                .unwrap_or_default(),
            did,
            layer,
        })
    };
    if layer == Layer::Alert {
        let by_label = members.first().is_some_and(|&i| {
            let window = tree.nodes[nodes[i].raw].window;
            tree.windows
                .iter()
                .any(|w| w.id == window && w.kind == "alert")
        });
        let wanted = match alerts {
            Some(AlertOrder::Allow) => Some((ALLOW_IDS, ALLOW_LABELS, "allowed")),
            Some(AlertOrder::Deny) => Some((DENY_IDS, DENY_LABELS, "denied")),
            _ => None,
        };
        if let Some((ids, labels, did)) = wanted
            && let Some(i) = answer(tree, nodes, now, &members, ids, labels, by_label)
        {
            return chosen(i, did);
        }
    }
    orders.iter().find_map(|o| {
        let Order::Dismiss(label) = o else {
            return None;
        };
        match labelled(now, &members, label).as_slice() {
            [one] => chosen(*one, "dismissed"),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Scale;
    use crate::prune::prune;
    use crate::refs::RefTable;
    use crate::render::Header;

    const PHONE: Size = Size { w: 411.4, h: 923.4 };

    fn screen(json: &str) -> (RawTree, Vec<Node>, Rendered) {
        let tree = RawTree::from_android_json(json, Scale { density: 2.625 }).unwrap();
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        let alerts = alert::find(&tree, PHONE)
            .into_iter()
            .map(|(_, a)| a)
            .collect();
        let front = tree
            .windows
            .iter()
            .find(|w| w.kind == "application" && w.package.is_some());
        let popup =
            front.is_some_and(|w| w.bounds.x > 1.0 && w.bounds.x + w.bounds.w < PHONE.w - 1.0);
        let header = Header {
            alerts,
            popup,
            ..Header::default()
        };
        let now = Rendered::build(nodes.clone(), &refs, header);
        (tree, nodes, now)
    }

    fn orders(texts: &[&str]) -> Vec<Order> {
        texts.iter().map(|t| Order::parse(t).unwrap()).collect()
    }

    fn page(extra: &str) -> String {
        format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example.shop","bounds":[0,0,1080,2424]}}],
            "nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,1080,2424],"f":"vVe"}},
            {{"p":0,"w":1,"cls":"android.widget.TextView","text":"Welcome","b":[0,100,1080,200],"f":"vVe"}},
            {extra}]}}"#
        )
    }

    const NO_THANKS: &str = r#"{"p":0,"w":1,"cls":"android.widget.Button","text":"No thanks","b":[100,2000,980,2100],"f":"vVe","a":["tap"]}"#;

    #[test]
    fn orders_parse_with_or_without_quotes_and_print_back() {
        assert_eq!(
            Order::parse("dismiss:\"No thanks\"").unwrap(),
            Order::Dismiss("No thanks".into())
        );
        assert_eq!(
            Order::parse("dismiss:Stay signed out").unwrap(),
            Order::Dismiss("Stay signed out".into())
        );
        assert_eq!(
            Order::parse("alerts:deny").unwrap().to_string(),
            "alerts:deny"
        );
        assert!(Order::parse("alerts:maybe").is_err());
        assert!(Order::parse("dismiss:").is_err());
        assert!(Order::parse("tap:Yes").is_err());
    }

    #[test]
    fn a_call_alerts_order_replaces_the_sessions_and_dismissals_add() {
        let all = merged(
            &orders(&["alerts:allow", "dismiss:\"A\""]),
            &orders(&["alerts:deny", "dismiss:\"B\""]),
        );
        assert_eq!(
            all.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["dismiss:\"A\"", "alerts:deny", "dismiss:\"B\""]
        );
    }

    #[test]
    fn a_label_on_an_ordinary_screen_is_not_tapped() {
        let (tree, nodes, now) = screen(&page(NO_THANKS));
        let o = orders(&["dismiss:\"No thanks\""]);
        assert_eq!(pick(&o, &tree, &nodes, &now, PHONE, false, None), None);
    }

    #[test]
    fn the_first_screen_of_a_launch_is_an_interruption_for_an_exact_label_only() {
        let (tree, nodes, now) = screen(&page(NO_THANKS));
        let hit = pick(
            &orders(&["dismiss:\"No thanks\""]),
            &tree,
            &nodes,
            &now,
            PHONE,
            true,
            None,
        )
        .unwrap();
        assert_eq!(
            (hit.label.as_str(), hit.did, hit.layer),
            ("No thanks", "dismissed", Layer::Page)
        );
        for near in [
            "dismiss:\"No\"",
            "dismiss:\"No thanks, ever\"",
            "dismiss:\"thanks\"",
        ] {
            assert_eq!(
                pick(&orders(&[near]), &tree, &nodes, &now, PHONE, true, None),
                None,
                "{near}"
            );
        }
    }

    #[test]
    fn a_label_that_is_text_and_not_a_control_is_not_tapped() {
        let text = r#"{"p":0,"w":1,"cls":"android.widget.TextView","text":"No thanks","b":[100,2000,980,2100],"f":"vVe"}"#;
        let (tree, nodes, now) = screen(&page(text));
        let o = orders(&["dismiss:\"No thanks\""]);
        assert_eq!(pick(&o, &tree, &nodes, &now, PHONE, true, None), None);
    }

    #[test]
    fn two_controls_with_the_label_are_not_guessed_between() {
        let two = format!(
            "{NO_THANKS},{}",
            r#"{"p":0,"w":1,"cls":"android.widget.Button","text":"No thanks","b":[100,2200,980,2300],"f":"vVe","a":["tap"]}"#
        );
        let (tree, nodes, now) = screen(&page(&two));
        let o = orders(&["dismiss:\"No thanks\""]);
        assert_eq!(pick(&o, &tree, &nodes, &now, PHONE, true, None), None);
    }

    #[test]
    fn the_next_steps_own_target_in_the_interruption_means_no_order_fires() {
        let (tree, nodes, now) = screen(&page(NO_THANKS));
        let target = now
            .elements
            .iter()
            .find(|e| e.label.as_deref() == Some("No thanks"))
            .unwrap()
            .r#ref;
        let o = orders(&["dismiss:\"No thanks\""]);
        assert_eq!(
            pick(&o, &tree, &nodes, &now, PHONE, true, Some(target)),
            None
        );
    }

    #[test]
    fn the_permission_dialog_is_answered_by_its_button_ids() {
        let (tree, nodes, now) = screen(include_str!(
            "../tests/fixtures/android/real_permission_dialog.json"
        ));
        let allow = pick(
            &orders(&["alerts:allow"]),
            &tree,
            &nodes,
            &now,
            PHONE,
            false,
            None,
        )
        .unwrap();
        assert_eq!(
            (allow.label.as_str(), allow.did),
            ("While using the app", "allowed")
        );
        let deny = pick(
            &orders(&["alerts:deny"]),
            &tree,
            &nodes,
            &now,
            PHONE,
            false,
            None,
        )
        .unwrap();
        assert_eq!((deny.label.as_str(), deny.did), ("Don’t allow", "denied"));
        assert_eq!(
            pick(
                &orders(&["alerts:stop"]),
                &tree,
                &nodes,
                &now,
                PHONE,
                false,
                None
            ),
            None
        );
        assert_eq!(pick(&[], &tree, &nodes, &now, PHONE, false, None), None);
    }

    #[test]
    fn stop_keeps_a_dismissal_out_of_an_alert_and_a_dismissal_works_in_one_without_it() {
        let (tree, nodes, now) = screen(include_str!(
            "../tests/fixtures/android/real_permission_dialog.json"
        ));
        let dismiss = "dismiss:\"Only this time\"";
        assert!(pick(&orders(&[dismiss]), &tree, &nodes, &now, PHONE, false, None).is_some());
        assert_eq!(
            pick(
                &orders(&[dismiss, "alerts:stop"]),
                &tree,
                &nodes,
                &now,
                PHONE,
                false,
                None
            ),
            None
        );
    }

    #[test]
    fn an_android_alert_that_is_not_a_permission_request_is_not_answered_by_allow() {
        let tree = r#"{"windows":[{"id":5,"type":"system","package":"com.android.systemui","bounds":[100,900,980,1500]}],
            "nodes":[
            {"p":-1,"w":5,"cls":"android.widget.LinearLayout","id":"android:id/parentPanel","b":[100,900,980,1500],"f":"vVe"},
            {"p":0,"w":5,"cls":"android.widget.TextView","id":"android:id/alertTitle","text":"Allow USB debugging?","b":[120,920,960,1000],"f":"vVe"},
            {"p":0,"w":5,"cls":"android.widget.Button","id":"android:id/button1","text":"Allow","b":[120,1100,960,1200],"f":"vVe","a":["tap"]}]}"#;
        let (tree, nodes, now) = screen(tree);
        assert!(!now.header.alerts.is_empty());
        let allow = pick(
            &orders(&["alerts:allow"]),
            &tree,
            &nodes,
            &now,
            PHONE,
            false,
            None,
        );
        assert_eq!(allow, None);
    }

    #[test]
    fn an_ios_sheet_is_a_dialog_by_the_region_that_closes_it() {
        let sheet = |region: bool| {
            let region = if region {
                r#"{"p":0,"cls":"XCUIElementTypeOther","id":"PopoverDismissRegion","text":"dismiss popup","b":[0,0,402,874],"f":"vVe","a":["tap"]},"#
            } else {
                ""
            };
            let tree = RawTree::from_ios_json(&format!(
                r#"{{"nodes":[
                {{"p":-1,"cls":"XCUIElementTypeApplication","text":"Testbed","b":[0,0,402,874],"f":"vVe"}},
                {region}
                {{"p":0,"cls":"XCUIElementTypeStaticText","text":"Try the new layout?","b":[130,571,272,591],"f":"vVe"}},
                {{"p":0,"cls":"XCUIElementTypeButton","text":"Not now","b":[170,614,232,634],"f":"vVe","a":["tap"]}}]}}"#
            ))
            .unwrap();
            let nodes = prune(&tree);
            let refs = RefTable::default().assign(&tree, &nodes);
            let now = Rendered::build(nodes.clone(), &refs, Header::default());
            let screen = Size { w: 402.0, h: 874.0 };
            pick(
                &orders(&["dismiss:\"Not now\""]),
                &tree,
                &nodes,
                &now,
                screen,
                false,
                None,
            )
            .map(|p| p.label)
        };
        assert_eq!(sheet(true), Some("Not now".into()));
        assert_eq!(sheet(false), None, "the same button on a plain screen");
    }

    #[test]
    fn an_ios_permission_alert_is_answered_by_its_labels() {
        let mut tree = RawTree::from_ios_json(
            r#"{"nodes":[
            {"p":-1,"cls":"XCUIElementTypeAlert","text":"“Testbed” Would Like to Send You Notifications","b":[50,300,350,500],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeButton","text":"Don’t Allow","b":[60,380,340,420],"f":"vVe","a":["tap"]},
            {"p":0,"cls":"XCUIElementTypeButton","text":"Allow","b":[60,430,340,470],"f":"vVe","a":["tap"]}]}"#,
        )
        .unwrap();
        for n in &mut tree.nodes {
            n.window = -2;
        }
        tree.windows.push(crate::raw::RawWindow {
            title: None,
            id: -2,
            kind: "alert".into(),
            package: Some("com.apple.springboard".into()),
            layer: 2,
            bounds: crate::geometry::Rect {
                x: 50.0,
                y: 300.0,
                w: 300.0,
                h: 200.0,
            },
        });
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        let screen = Size { w: 402.0, h: 874.0 };
        let alerts = alert::find(&tree, screen)
            .into_iter()
            .map(|(_, a)| a)
            .collect();
        let header = Header {
            alerts,
            ..Header::default()
        };
        let now = Rendered::build(nodes.clone(), &refs, header);
        let pick_of = |o: &[&str]| pick(&orders(o), &tree, &nodes, &now, screen, false, None);
        assert_eq!(
            pick_of(&["alerts:allow"]).map(|p| p.label),
            Some("Allow".into())
        );
        assert_eq!(
            pick_of(&["alerts:deny"]).map(|p| p.label),
            Some("Don’t Allow".into())
        );
    }
}
