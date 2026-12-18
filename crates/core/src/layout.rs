//! What is drawn wrong on a screen, found on this machine with no model (decision D585): controls and texts that
//! cover each other, text cut short, controls past the screen's side, text too faint to read, and a screen that
//! still shows what the tree says has changed.

use crate::contrast::{self, AA, AA_LARGE, Pixels};
use crate::element::{Actions, Element, ElementState, Ref, Role};
use crate::geometry::{Rect, Size};
use crate::l10n;
use crate::ocr::TextBox;
use crate::raw::{NodeFlags, RawTree};
use crate::render::Rendered;
use crate::taken;

/// What a layout check keeps of a screen, for the next one to tell a frozen frame by.
pub struct Before {
    pub texts: Vec<(String, Rect)>,
    pub pixels: Pixels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Overlap,
    Cut,
    OffScreen,
    Contrast,
    Frozen,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Overlap => "overlap",
            Kind::Cut => "cut",
            Kind::OffScreen => "offscreen",
            Kind::Contrast => "contrast",
            Kind::Frozen => "frozen",
        }
    }
}

/// One problem: its line, which starts with the element's snapshot line, and what fixes it when that is certain.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub kind: Kind,
    pub r#ref: Ref,
    pub line: String,
    pub fix: Option<String>,
    /// The ratio of a contrast finding on a stock iOS control (D746).
    pub stock_ratio: Option<f32>,
}

/// One screen to check: its elements, the raw tree they were made from, and, where this machine can give them, the
/// screenshot and the text read from it.
pub struct Look<'a> {
    pub rendered: &'a Rendered,
    pub raw: &'a RawTree,
    pub boxes: Option<&'a [TextBox]>,
    pub pixels: Option<&'a Pixels>,
    pub before: Option<&'a Before>,
}

/// Bounds within this of each other's edge are one inside the other, not a partial cover.
const NESTED_PT: f32 = 2.0;
/// Compose reports a control's touch area, grown to 48dp, so a control that draws nothing over its neighbour reaches
/// 7.6pt into it (the testbed's `compose` screen, API 37 emulator).
const OVERLAP_PT: f32 = 8.0;
const OVERLAP_PART: f32 = 0.1;
const PAST_EDGE_PT: f32 = 4.0;
/// How far short of its frame's edge cut text may end: a button's padding.
const CUT_REACHES_PT: f32 = 24.0;
/// Two screenshots' pixels this close in every channel were not drawn again.
const SAME_CHANNEL: u8 = 8;

pub fn check(look: &Look) -> Vec<Finding> {
    let r = look.rendered;
    let screen = screen_of(look);
    let raws: Vec<Option<usize>> = r
        .elements
        .iter()
        .map(|e| raw_of(look.raw, e, screen))
        .collect();
    let others = taken::others_over(
        look.raw,
        Size {
            w: screen.w,
            h: screen.h,
        },
    );
    let skipped: Vec<bool> = r
        .elements
        .iter()
        .enumerate()
        .map(|(i, e)| {
            keyboard(look, raws[i], e)
                || raws[i].is_some_and(|n| others.contains(&look.raw.nodes[n].window))
        })
        .collect();
    let mut found: Vec<(usize, Finding)> = Vec::new();
    overlaps(look, &raws, &skipped, &mut found);
    for (i, e) in r.elements.iter().enumerate() {
        if skipped[i] {
            continue;
        }
        if let Some(f) = past_edge(look, raws[i], e, screen).or_else(|| cut(look, e, screen)) {
            found.push((i, f));
        }
        if let Some(f) = faint(look, e, raws[i]) {
            found.push((i, f));
        }
        if let Some(f) = frozen(look, e) {
            found.push((i, f));
        }
    }
    found.sort_by_key(|(i, f)| (f.stock_ratio.is_some(), *i));
    found.into_iter().map(|(_, f)| f).collect()
}

/// The one line that stands for the contrast findings on stock iOS controls, given their ratios.
pub fn stock_line(ratios: &[f32]) -> Option<String> {
    let lowest = ratios.iter().copied().min_by(f32::total_cmp)?;
    let s = if ratios.len() == 1 { "" } else { "s" };
    Some(format!(
        "+ {} contrast finding{s} on iOS buttons and bars, lowest {lowest:.1}:1 (iOS's own tints are under AA): --all lists them",
        ratios.len()
    ))
}

/// The reply's text for what `check` found, at most `lines` findings of it. The contrast findings on stock iOS controls
/// are counted in one line after the others, or with `all` listed after them.
pub fn report(found: &[Finding], all: bool, lines: usize) -> String {
    let (listed, folded): (Vec<&Finding>, Vec<&Finding>) =
        found.iter().partition(|f| all || f.stock_ratio.is_none());
    let folded: Vec<f32> = folded.iter().filter_map(|f| f.stock_ratio).collect();
    let mut said = if !listed.is_empty() {
        let s = if listed.len() == 1 { "" } else { "s" };
        format!("\nlayout: {} finding{s}", listed.len())
    } else if folded.is_empty() {
        "\nlayout: nothing drawn wrong found".to_string()
    } else {
        "\nlayout: nothing else drawn wrong found".to_string()
    };
    for f in listed.iter().take(lines) {
        said.push('\n');
        said.push_str(&f.line);
        if let Some(fix) = &f.fix {
            said.push_str("\n  ");
            said.push_str(fix);
        }
    }
    if listed.len() > lines {
        said.push_str(&format!("\nand {} more", listed.len() - lines));
    }
    if let Some(line) = stock_line(&folded) {
        said.push('\n');
        said.push_str(&line);
    }
    said
}

/// The texts of a screen that a later check compares with.
pub fn texts(r: &Rendered) -> Vec<(String, Rect)> {
    r.elements
        .iter()
        .filter(|e| !hidden_text(e))
        .filter_map(|e| Some((e.label.clone()?, e.bounds)))
        .collect()
}

fn screen_of(look: &Look) -> Rect {
    match &look.rendered.header.device {
        Some(d) => Rect {
            x: 0.0,
            y: 0.0,
            w: d.screen.w,
            h: d.screen.h,
        },
        None => look
            .raw
            .windows
            .iter()
            .map(|w| w.bounds)
            .reduce(|a, b| a.union(b))
            .unwrap_or(Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            }),
    }
}

fn close(a: Rect, b: Rect, by: f32) -> bool {
    (a.x - b.x).abs() <= by
        && (a.y - b.y).abs() <= by
        && (a.w - b.w).abs() <= by
        && (a.h - b.h).abs() <= by
}

fn raw_of(raw: &RawTree, e: &Element, screen: Rect) -> Option<usize> {
    let framed: Vec<usize> = (0..raw.nodes.len())
        .filter(|&i| {
            raw.nodes[i]
                .bounds
                .clip(screen)
                .is_some_and(|b| close(b, e.bounds, 0.5))
        })
        .collect();
    framed
        .iter()
        .copied()
        .find(|&i| raw.nodes[i].label == e.label && raw.nodes[i].role == e.role)
        .or_else(|| {
            framed
                .iter()
                .copied()
                .find(|&i| raw.nodes[i].role == e.role)
        })
        .or_else(|| framed.first().copied())
}

fn keyboard(look: &Look, raw: Option<usize>, e: &Element) -> bool {
    e.role == Role::Keyboard
        || raw.is_some_and(|i| {
            let window = look.raw.nodes[i].window;
            look.raw
                .windows
                .iter()
                .any(|w| w.id == window && w.kind == "input_method")
        })
}

fn scrolls(raw: &RawTree, i: usize, ways: Actions) -> bool {
    raw.nodes[i].actions.intersects(ways)
        || (ways == Actions::SCROLL && raw.nodes[i].flags.contains(NodeFlags::SCROLLABLE))
}

/// The nearest node around node `i` that scrolls one of `ways`.
fn scroller(raw: &RawTree, i: usize, ways: Actions) -> Option<usize> {
    let mut at = raw.nodes[i].parent;
    while let Some(p) = at {
        if scrolls(raw, p, ways) {
            return Some(p);
        }
        at = raw.nodes[p].parent;
    }
    None
}

fn is_control(e: &Element) -> bool {
    e.actions.intersects(Actions::TAP | Actions::EDIT)
        || matches!(
            e.role,
            Role::Button
                | Role::Switch
                | Role::Checkbox
                | Role::Radio
                | Role::Slider
                | Role::TextField
                | Role::SearchField
                | Role::SecureField
                | Role::Tab
                | Role::MenuItem
        )
}

fn is_words(e: &Element) -> bool {
    matches!(e.role, Role::Text | Role::Heading | Role::Link)
        && e.label.as_deref().is_some_and(|l| !l.trim().is_empty())
}

fn placed(e: &Element) -> bool {
    !e.actions.intersects(Actions::SCROLL)
        && e.bounds.w > 0.0
        && e.bounds.h > 0.0
        && (is_words(e) || (is_control(e) && (e.role != Role::Other || e.label.is_some())))
}

fn around(r: &Rendered, mut j: usize, i: usize) -> bool {
    while let Some(p) = r.parents[j] {
        if p == i {
            return true;
        }
        j = p;
    }
    false
}

fn grown(r: Rect, by: f32) -> Rect {
    Rect {
        x: r.x - by,
        y: r.y - by,
        w: r.w + 2.0 * by,
        h: r.h + 2.0 * by,
    }
}

fn nested(a: Rect, b: Rect) -> bool {
    grown(a, NESTED_PT).contains(b) || grown(b, NESTED_PT).contains(a)
}

/// The Pixel launcher's search widget lays unnamed 56dp touch targets over its 48dp pill, a tappable image they reach
/// 4pt above and below (API 37 emulator).
fn touch_target_on(target: &Element, t: Rect, image: &Element, i: Rect) -> bool {
    target.label.is_none()
        && image.role == Role::Image
        && image.actions.intersects(Actions::TAP)
        && grown(i, OVERLAP_PT).contains(t)
}

fn overlaps(
    look: &Look,
    raws: &[Option<usize>],
    skipped: &[bool],
    found: &mut Vec<(usize, Finding)>,
) {
    let r = look.rendered;
    let placed: Vec<(usize, usize)> = (0..r.elements.len())
        .filter(|&i| placed(&r.elements[i]) && !skipped[i])
        .filter_map(|i| Some((i, raws[i]?)))
        .collect();
    for (n, &(i, a)) in placed.iter().enumerate() {
        for &(j, b) in &placed[n + 1..] {
            let (first, second) = (&r.elements[i], &r.elements[j]);
            let (Some(one), Some(other)) = (drawn(look.raw, a, first), drawn(look.raw, b, second))
            else {
                continue;
            };
            let Some(shared) = one.clip(other) else {
                continue;
            };
            let smaller = one.area().min(other.area());
            if shared.w <= OVERLAP_PT
                || shared.h <= OVERLAP_PT
                || shared.area() < OVERLAP_PART * smaller
                || nested(one, other)
                || touch_target_on(first, one, second, other)
                || touch_target_on(second, other, first, one)
                || around(r, j, i)
                || look.raw.nodes[a].window != look.raw.nodes[b].window
                || scroller(look.raw, a, Actions::SCROLL) != scroller(look.raw, b, Actions::SCROLL)
            {
                continue;
            }
            found.push((
                i,
                Finding {
                    kind: Kind::Overlap,
                    r#ref: first.r#ref,
                    line: format!(
                        "{}: overlaps {} by {:.0}x{:.0}pt",
                        r.line(first),
                        r.line(second),
                        shared.w,
                        shared.h
                    ),
                    fix: None,
                    stock_ratio: None,
                },
            ));
        }
    }
}

/// Where `e` can draw. XCTest reports a picker wheel's frame past the picker that clips it (37pt above and below on
/// iOS 26.5), so two pickers one under the other would read as covering each other.
fn drawn(raw: &RawTree, i: usize, e: &Element) -> Option<Rect> {
    let node = &raw.nodes[i];
    match node.parent {
        Some(p) if node.class.ends_with("PickerWheel") => e.bounds.clip(raw.nodes[p].bounds),
        _ => Some(e.bounds),
    }
}

fn finding(look: &Look, kind: Kind, e: &Element, what: String, fix: Option<String>) -> Finding {
    Finding {
        kind,
        r#ref: e.r#ref,
        line: format!("{}: {what}", look.rendered.line(e)),
        fix,
        stock_ratio: None,
    }
}

fn past_edge(look: &Look, raw: Option<usize>, e: &Element, screen: Rect) -> Option<Finding> {
    let i = raw?;
    // Android reports a page that is sliding in as a window short of one edge, its frames past the other (issue #53;
    // Settings at 720x1280@320 read 8pt past the right edge on a screen drawn whole).
    if !placed(e) || look.rendered.header.partial {
        return None;
    }
    let node = &look.raw.nodes[i];
    let (past, side) = clipped_at(node.bounds, node.own_width, screen).unwrap_or_else(|| {
        let whole = node.bounds;
        let left = screen.x - whole.x;
        let right = whole.x + whole.w - (screen.x + screen.w);
        if right > left {
            (right, "the right edge")
        } else {
            (left, "the left edge")
        }
    });
    if past <= PAST_EDGE_PT
        || e.bounds.w <= PAST_EDGE_PT
        || scroller(look.raw, i, Actions::SCROLL_LEFT | Actions::SCROLL_RIGHT).is_some()
    {
        return None;
    }
    Some(finding(
        look,
        Kind::OffScreen,
        e,
        format!("{past:.0}pt of it is past {side} of the screen"),
        None,
    ))
}

/// How much of a view Android cut off at the screen's sides: its frame ends at one and the view is wider than the
/// frame. A frame clipped by something inside the screen says nothing about the screen.
fn clipped_at(shown: Rect, own: Option<f32>, screen: Rect) -> Option<(f32, &'static str)> {
    let hidden = own? - shown.w;
    let at_left = shown.x <= screen.x + 0.5;
    let at_right = shown.x + shown.w >= screen.x + screen.w - 0.5;
    let side = match (at_left, at_right) {
        (true, true) => "the sides",
        (true, false) => "the left edge",
        (false, true) => "the right edge",
        (false, false) => return None,
    };
    Some((hidden, side))
}

fn centred_in(b: Rect, r: Rect) -> bool {
    r.contains_point(b.center())
}

fn cut(look: &Look, e: &Element, screen: Rect) -> Option<Finding> {
    let boxes = look.boxes?;
    if !e.children.is_empty() || hidden_text(e) || !(is_words(e) || e.role == Role::Button) {
        return None;
    }
    let label = e.label.clone()?;
    let shows = l10n::clipped(&[(label, e.bounds)], boxes).pop()?.shows;
    let read: Vec<&TextBox> = boxes
        .iter()
        .filter(|b| centred_in(b.bounds, e.bounds))
        .collect();
    let right = read
        .iter()
        .map(|b| b.bounds.x + b.bounds.w)
        .fold(0.0, f32::max);
    let tall = read.iter().map(|b| b.bounds.h).fold(0.0, f32::max);
    let top = read.iter().map(|b| b.bounds.y).fold(f32::MAX, f32::min);
    let bottom = read
        .iter()
        .map(|b| b.bounds.y + b.bounds.h)
        .fold(0.0, f32::max);
    let first_of_two =
        e.bounds.h >= 2.2 * tall && e.bounds.center().y - (top + bottom) / 2.0 > tall / 2.0;
    let ellipsis = shows.ends_with("...") || shows.ends_with('…');
    if !ellipsis && (first_of_two || e.bounds.x + e.bounds.w - right > CUT_REACHES_PT) {
        return None;
    }
    let off = e.bounds.x > screen.x + 0.5 && e.bounds.x + e.bounds.w >= screen.x + screen.w - 0.5;
    Some(if off {
        finding(
            look,
            Kind::OffScreen,
            e,
            format!("runs off the right edge of the screen, which shows \"{shows}\""),
            None,
        )
    } else {
        finding(
            look,
            Kind::Cut,
            e,
            format!("cut off, the screen shows \"{shows}\""),
            None,
        )
    })
}

/// `boxes` without what was read over an element whose text `holds` something the reply must not say. A finding quotes
/// what the screen shows of a text, and a part of a secret passes a mask that looks for whole secrets.
pub fn readable(
    boxes: Vec<TextBox>,
    rendered: &Rendered,
    holds: impl Fn(&str) -> bool,
) -> Vec<TextBox> {
    let kept: Vec<&Element> = rendered
        .elements
        .iter()
        .filter(|e| {
            [&e.label, &e.value, &e.hint]
                .into_iter()
                .flatten()
                .any(|t| holds(t))
        })
        .collect();
    boxes
        .into_iter()
        .filter(|b| !kept.iter().any(|e| centred_in(b.bounds, e.bounds)))
        .collect()
}

fn hidden_text(e: &Element) -> bool {
    e.role == Role::SecureField || e.state.contains(ElementState::PASSWORD)
}

/// A button, or anything in a system bar, alert or action sheet, outside a web page (D746). The tree gives an app's
/// own button the class it gives one in Apple's colours.
fn stock_control(raw: &RawTree, i: usize) -> bool {
    let kind = |i: usize| raw.nodes[i].class.strip_prefix("XCUIElementType");
    let up = || std::iter::successors(Some(i), |&i| raw.nodes[i].parent).filter_map(kind);
    !up().any(|k| k == "WebView")
        && (kind(i) == Some("Button")
            || up().any(|k| {
                matches!(
                    k,
                    "TabBar" | "NavigationBar" | "Toolbar" | "Alert" | "Sheet"
                )
            }))
}

fn faint(look: &Look, e: &Element, raw: Option<usize>) -> Option<Finding> {
    let (boxes, pixels) = (look.boxes?, look.pixels?);
    if !(is_words(e) || e.role == Role::Button)
        || !e.children.is_empty()
        || !e.state.contains(ElementState::ENABLED)
        || hidden_text(e)
    {
        return None;
    }
    let label = l10n::plain(e.label.as_deref()?);
    let measured: Vec<(contrast::Contrast, Option<contrast::Type>)> = boxes
        .iter()
        .filter(|b| centred_in(b.bounds, e.bounds))
        .filter(|b| {
            let read = l10n::plain(&b.text);
            // A part of a text under three characters could be read out of anything drawn there.
            !read.is_empty()
                && (read == label || read.chars().count() >= 3 && label.contains(&read))
        })
        .filter_map(|b| {
            Some((
                contrast::measure(pixels, b.bounds)?,
                contrast::type_of(pixels, b.bounds, &b.text),
            ))
        })
        .collect();
    let best = measured
        .iter()
        .map(|(c, _)| *c)
        .max_by(|a, b| a.ratio.total_cmp(&b.ratio))?;
    let mut types: Vec<contrast::Type> = measured.iter().filter_map(|(_, t)| *t).collect();
    types.sort_by(|a, b| a.points.total_cmp(&b.points));
    let large = types.get(types.len() / 2).is_some_and(|t| t.large());
    let (ground, ratio) = (best.background, best.ratio);
    if contrast::passes_aa(ratio, large) {
        return None;
    }
    let hex = |c: [u8; 3]| format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
    let (need, kind) = if large {
        (AA_LARGE, "large")
    } else {
        (AA, "normal")
    };
    let (grey, way) = contrast::readable_grey(ground, need);
    // Rounded down, so a text just under the line never reads as on it.
    let shown = (ratio * 10.0).floor() / 10.0;
    let mut found = finding(
        look,
        Kind::Contrast,
        e,
        format!(
            "contrast {shown:.1}:1 on {}, under WCAG AA's {need}:1 for {kind} text",
            hex(ground)
        ),
        Some(format!(
            "fix: {} or {way} on {} reaches {need}:1",
            hex([grey; 3]),
            hex(ground)
        )),
    );
    found.stock_ratio = raw.filter(|&i| stock_control(look.raw, i)).map(|_| shown);
    Some(found)
}

fn frozen(look: &Look, e: &Element) -> Option<Finding> {
    let (boxes, now, before) = (look.boxes?, look.pixels?, look.before?);
    if hidden_text(e) {
        return None;
    }
    let label = e.label.as_deref()?;
    // By place: iOS gives a text whose words changed a new ref.
    let here = || {
        let at_e = |(_, at): &&(String, Rect)| close(*at, e.bounds, 1.0);
        before.texts.iter().filter(at_e).map(|(was, _)| was)
    };
    if here().any(|was| was == label) {
        return None;
    }
    let shows: String = boxes
        .iter()
        .filter(|b| centred_in(b.bounds, e.bounds))
        .map(|b| b.text.trim())
        .collect::<Vec<_>>()
        .join(" ");
    let seen = l10n::plain(&shows);
    if seen.contains(&l10n::plain(label)) {
        return None;
    }
    here().find(|was| {
        let was = l10n::plain(was);
        !was.is_empty() && seen.contains(&was)
    })?;
    let then = &before.pixels;
    let same = (then.w, then.h) == (now.w, now.h)
        && then
            .inside(e.bounds)
            .zip(now.inside(e.bounds))
            .all(|(a, b)| (0..3).all(|k| a[k].abs_diff(b[k]) <= SAME_CHANNEL));
    same.then(|| {
        finding(
            look,
            Kind::Frozen,
            e,
            format!("frozen, the screen still shows \"{shows}\" and drew nothing there since the tree changed"),
            None,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Scale;
    use crate::prune::prune;
    use crate::refs::RefTable;
    use crate::render::{DeviceLine, Header, Orientation};

    const W: f32 = 400.0;
    const H: f32 = 800.0;

    fn screen(nodes: &[String]) -> (Rendered, RawTree) {
        let root =
            r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,800],"f":"vVe"}"#;
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","bounds":[0,0,400,800]}}],"nodes":[{root},{}]}}"#,
            nodes.join(",")
        );
        made(&json)
    }

    fn made(json: &str) -> (Rendered, RawTree) {
        let tree = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        let pruned = prune(&tree);
        let refs = RefTable::default().assign(&tree, &pruned);
        let header = Header {
            device: Some(DeviceLine {
                id: "android:emulator-5554".into(),
                model: "Fake".into(),
                os: "Fake 1".into(),
                screen: Size { w: W, h: H },
                orientation: Orientation::Portrait,
                notice: None,
            }),
            ..Header::default()
        };
        (Rendered::build(pruned, &refs, header), tree)
    }

    fn node(
        parent: i32,
        class: &str,
        text: &str,
        b: [i32; 4],
        flags: &str,
        actions: &str,
    ) -> String {
        let [l, t, r, bottom] = b;
        format!(
            r#"{{"p":{parent},"w":1,"cls":"{class}","text":"{text}","b":[{l},{t},{r},{bottom}],"f":"{flags}","a":[{actions}]}}"#
        )
    }

    fn button(text: &str, b: [i32; 4]) -> String {
        node(0, "android.widget.Button", text, b, "vVe", r#""tap""#)
    }

    fn read(text: &str, x: f32, y: f32, w: f32, h: f32) -> TextBox {
        TextBox {
            text: text.into(),
            bounds: Rect { x, y, w, h },
            confidence: 1.0,
        }
    }

    fn lines(look: &Look) -> Vec<String> {
        check(look)
            .into_iter()
            .map(|f| match f.fix {
                Some(fix) => format!("{}\n{fix}", f.line),
                None => f.line,
            })
            .collect()
    }

    fn look<'a>(
        screen: &'a (Rendered, RawTree),
        boxes: Option<&'a [TextBox]>,
        pixels: Option<&'a Pixels>,
        before: Option<&'a Before>,
    ) -> Look<'a> {
        Look {
            rendered: &screen.0,
            raw: &screen.1,
            boxes,
            pixels,
            before,
        }
    }

    #[test]
    fn nothing_read_over_a_text_that_holds_a_secret_is_quoted() {
        let s = screen(&[
            button("Token Sn0mW4zR8nB3c for the build", [16, 100, 166, 148]),
            button("Continue to payment details", [16, 200, 166, 248]),
        ]);
        let boxes = vec![
            read("Token Sn0mW4...", 24.0, 114.0, 134.0, 18.0),
            read("Continue to paym...", 24.0, 214.0, 134.0, 18.0),
        ];
        let kept = readable(boxes, &s.0, |line| line.contains("Sn0mW4zR8nB3c"));
        assert_eq!(
            lines(&look(&s, Some(&kept), None, None)),
            [
                "@e2 button \"Continue to payment details\": cut off, the screen shows \"Continue to paym...\""
            ]
        );
    }
}
