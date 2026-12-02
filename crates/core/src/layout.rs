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

    fn label(text: &str, b: [i32; 4]) -> String {
        node(0, "android.widget.TextView", text, b, "vVe", "")
    }

    fn read(text: &str, x: f32, y: f32, w: f32, h: f32) -> TextBox {
        TextBox {
            text: text.into(),
            bounds: Rect { x, y, w, h },
            confidence: 1.0,
        }
    }

    fn white() -> Pixels {
        Pixels {
            w: 400,
            h: 800,
            rgb: vec![255; 400 * 800 * 3],
            per_point: 1.0,
        }
    }

    fn paint(p: &mut Pixels, r: [u32; 4], colour: [u8; 3]) {
        let [x, y, w, h] = r;
        for row in y..y + h {
            for col in x..x + w {
                let i = ((row * p.w + col) * 3) as usize;
                p.rgb[i..i + 3].copy_from_slice(&colour);
            }
        }
    }

    /// Strokes of `colour`, a quarter of the box, as letters are.
    fn letters(p: &mut Pixels, r: [u32; 4], colour: [u8; 3]) {
        let [x, y, w, h] = r;
        for col in (x..x + w).step_by(4) {
            paint(p, [col, y, 1, h], colour);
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
    fn two_controls_that_partly_cover_each_other_are_found_and_nesting_and_a_bar_over_a_list_are_not()
     {
        let s = screen(&[
            button("Pay now", [16, 48, 186, 104]),
            button("Cancel order", [110, 80, 280, 136]),
            label("Delivery estimate", [16, 160, 170, 184]),
            label("Arrives Thursday", [70, 170, 220, 194]),
            node(
                0,
                "android.widget.FrameLayout",
                "",
                [16, 220, 380, 300],
                "vVe",
                r#""tap""#,
            ),
            button("Inside the card", [30, 230, 200, 278]),
            node(
                0,
                "androidx.recyclerview.widget.RecyclerView",
                "",
                [0, 320, 400, 700],
                "vVeS",
                r#""scroll_down""#,
            ),
            node(
                7,
                "android.widget.Button",
                "Row nine",
                [16, 640, 384, 700],
                "vVe",
                r#""tap""#,
            ),
            button("Floating", [300, 620, 396, 690]),
            button("Left half", [16, 720, 200, 770]),
            button("Right half", [198, 720, 384, 770]),
            button("Compose switch", [0, 450, 52, 508]),
            label("Compose field", [8, 500, 392, 540]),
        ]);
        assert_eq!(
            lines(&look(&s, None, None, None)),
            [
                "@e1 button \"Pay now\": overlaps @e2 button \"Cancel order\" by 76x24pt",
                "@e3 text \"Delivery estimate\": overlaps @e4 text \"Arrives Thursday\" by 100x14pt",
            ],
            "{}",
            s.0.text(&Default::default()).unwrap()
        );
    }

    #[test]
    fn a_text_the_screen_shows_cut_is_found_and_a_whole_one_or_a_wrapped_one_is_not() {
        let s = screen(&[
            button("Continue to payment details", [16, 100, 166, 148]),
            label("Terms and conditions apply", [16, 200, 360, 224]),
            label(
                "A sentence that wraps onto a second line",
                [16, 300, 180, 348],
            ),
            label("Subscribe to the newsletter", [16, 400, 360, 424]),
        ]);
        let boxes = [
            read("Continue to pa...", 24.0, 114.0, 130.0, 18.0),
            read("Terms and conditions apply", 16.0, 202.0, 220.0, 18.0),
            read("A sentence that wraps", 16.0, 302.0, 160.0, 18.0),
            read("Subscribe to", 16.0, 402.0, 100.0, 18.0),
        ];
        assert_eq!(
            lines(&look(&s, Some(&boxes), None, None)),
            [
                "@e1 button \"Continue to payment details\": cut off, the screen shows \"Continue to pa...\""
            ]
        );
    }

    #[test]
    fn unnamed_touch_targets_a_little_past_a_tappable_background_image_do_not_cover_it() {
        let image = |label: &str, b: [i32; 4]| {
            let [l, t, r, bottom] = b;
            format!(
                r#"{{"p":0,"w":1,"cls":"android.widget.ImageView","desc":"{label}","b":[{l},{t},{r},{bottom}],"f":"vVe","a":["tap"]}}"#
            )
        };
        let target = |text, b| node(0, "android.widget.FrameLayout", text, b, "vVe", r#""tap""#);
        // The Pixel launcher's search widget (API 37): a 48pt pill with 56pt touch targets laid over it.
        let s = screen(&[
            image("Google search", [30, 626, 382, 674]),
            target("", [30, 622, 78, 678]),
            target("", [78, 622, 286, 678]),
            target("", [286, 622, 334, 678]),
            target("", [334, 622, 382, 678]),
            image("Banner", [30, 100, 382, 148]),
            target("", [60, 128, 108, 184]),
            image("Poster", [30, 240, 382, 288]),
            target("Buy", [60, 236, 108, 292]),
        ]);
        let found = lines(&look(&s, None, None, None));
        let named: Vec<&str> = ["Google search", "Banner", "Poster"]
            .into_iter()
            .filter(|n| found.iter().any(|line| line.contains(n)))
            .collect();
        assert_eq!(
            named,
            ["Banner", "Poster"],
            "{found:#?}\n{}",
            s.0.text(&Default::default()).unwrap()
        );
    }

    #[test]
    fn contrast_on_stock_ios_controls_is_counted_after_the_apps_own_findings() {
        let at = |parent: i32, class: &str, text: &str, b: [i32; 4], actions: &str| {
            let [l, t, r, bottom] = b;
            format!(
                r#"{{"p":{parent},"cls":"XCUIElementType{class}","text":"{text}","b":[{l},{t},{r},{bottom}],"f":"vVe","a":[{actions}]}}"#
            )
        };
        let tap = r#""tap""#;
        let nodes = [
            at(-1, "Application", "", [0, 0, 400, 800], ""),
            at(0, "NavigationBar", "", [0, 0, 400, 90], ""),
            at(1, "StaticText", "Account", [16, 48, 120, 72], ""),
            at(0, "Button", "Show alert", [16, 100, 200, 124], tap),
            at(
                0,
                "StaticText",
                "Offer ends tonight",
                [16, 200, 200, 224],
                "",
            ),
            at(0, "WebView", "", [0, 260, 400, 340], ""),
            at(5, "Button", "Submit order", [16, 280, 200, 304], tap),
            at(0, "TabBar", "", [0, 700, 400, 800], ""),
            at(7, "Button", "Library", [16, 720, 120, 744], tap),
            at(0, "Button", "Pay now", [16, 400, 186, 456], tap),
            at(0, "Button", "Cancel order", [110, 430, 280, 486], tap),
        ];
        let tree = RawTree::from_ios_json(&format!(
            r#"{{"app":{{"bundle_id":"com.example","pid":1}},"nodes":[{}]}}"#,
            nodes.join(",")
        ))
        .unwrap();
        let pruned = prune(&tree);
        let refs = RefTable::default().assign(&tree, &pruned);
        let s = (
            Rendered::build(pruned, &refs, made(r#"{"windows":[],"nodes":[]}"#).0.header),
            tree,
        );
        let mut p = white();
        let mut boxes = Vec::new();
        for (text, y, grey) in [
            ("Account", 50, 0x8a),
            ("Show alert", 102, 0x8a),
            ("Offer ends tonight", 202, 0x8a),
            ("Submit order", 282, 0x8a),
            ("Library", 722, 0x94),
        ] {
            letters(&mut p, [16, y, 100, 11], [grey; 3]);
            boxes.push(read(text, 16.0, y as f32, 100.0, 14.0));
        }
        let found = check(&look(&s, Some(&boxes), Some(&p), None));
        let told: Vec<(&str, bool)> = found
            .iter()
            .map(|f| {
                let name = f.line.split('"').nth(1).unwrap();
                (name, f.stock_ratio.is_some())
            })
            .collect();
        assert_eq!(
            told,
            [
                ("Offer ends tonight", false),
                ("Submit order", false),
                ("Pay now", false),
                ("Account", true),
                ("Show alert", true),
                ("Library", true),
            ],
            "{}",
            s.0.text(&Default::default()).unwrap()
        );
        let folded = report(&found, false, 20);
        assert!(
            folded.starts_with("\nlayout: 3 findings\n")
                && folded.ends_with(
                    "\n+ 3 contrast findings on iOS buttons and bars, lowest 3.0:1 (iOS's own tints are under AA): --all lists them"
                )
                && !folded.contains("Show alert"),
            "{folded}"
        );
        let all = report(&found, true, 20);
        assert!(
            all.starts_with("\nlayout: 6 findings\n")
                && all.find("Pay now").unwrap() < all.find("Show alert").unwrap()
                && !all.contains("--all"),
            "{all}"
        );
        let cut = report(&found, false, 2);
        assert!(cut.contains("\nand 1 more\n+ 3 contrast findings"), "{cut}");
        let stock: Vec<Finding> = found
            .into_iter()
            .filter(|f| f.stock_ratio.is_some())
            .collect();
        let only = report(&stock, false, 20);
        assert!(
            only.starts_with("\nlayout: nothing else drawn wrong found\n+ 3 contrast"),
            "{only}"
        );
    }

    #[test]
    fn two_picker_wheels_whose_frames_reach_past_their_pickers_do_not_cover_each_other() {
        let picker = |b| node(0, "XCUIElementTypePicker", "", b, "vVe", "");
        let wheel = |parent, text, b| {
            node(
                parent,
                "XCUIElementTypePickerWheel",
                text,
                b,
                "vVe",
                r#""tap""#,
            )
        };
        let s = screen(&[
            picker([32, 479, 352, 695]),
            wheel(1, "January", [113, 441, 246, 732]),
            picker([32, 750, 352, 966]),
            wheel(3, "09", [135, 712, 194, 1003]),
        ]);
        assert!(
            lines(&look(&s, None, None, None)).is_empty(),
            "{:?}",
            lines(&look(&s, None, None, None))
        );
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

    #[test]
    fn a_control_past_the_side_edge_is_found_unless_a_sideways_list_holds_it() {
        let s = screen(&[
            button("Apply discount code", [300, 100, 520, 148]),
            node(
                0,
                "android.widget.HorizontalScrollView",
                "",
                [0, 200, 400, 260],
                "vVeS",
                r#""scroll_right""#,
            ),
            node(
                2,
                "android.widget.Button",
                "Next page",
                [360, 200, 480, 260],
                "vVe",
                r#""tap""#,
            ),
            button("Whole", [16, 300, 200, 348]),
        ]);
        assert_eq!(
            lines(&look(&s, None, None, None)),
            [
                "@e1 button \"Apply discount code\": 120pt of it is past the right edge of the screen"
            ]
        );
        let mut sliding = screen(&[button("Internet", [24, 100, 408, 148])]);
        sliding.0.header.partial = true;
        assert!(lines(&look(&sliding, None, None, None)).is_empty());
        let clipped = screen(&[button("Apply discount code", [300, 100, 400, 148])]);
        let boxes = [read("Apply dis", 316.0, 114.0, 82.0, 18.0)];
        assert_eq!(
            lines(&look(&clipped, Some(&boxes), None, None)),
            [
                "@e1 button \"Apply discount code\": runs off the right edge of the screen, which shows \"Apply dis\""
            ]
        );
    }

    /// Android clips a frame to the screen; the view's own width, which the agent adds, says what is past it.
    #[test]
    fn a_frame_android_clipped_at_the_edge_is_found_from_the_views_own_width_with_no_picture() {
        let wide = |text: &str, b: [i32; 4], own: i32| {
            button(text, b).replace(r#""f":"#, &format!(r#""ow":{own},"f":"#))
        };
        let s = screen(&[
            wide("Apply discount code", [290, 100, 400, 148], 220),
            wide("Back to the cart", [0, 200, 60, 248], 150),
            wide("Clipped by its own box", [16, 300, 100, 348], 300),
            wide("Wider than the screen", [0, 400, 400, 448], 480),
        ]);
        assert_eq!(
            lines(&look(&s, None, None, None)),
            [
                "@e1 button \"Apply discount code\": 110pt of it is past the right edge of the screen",
                "@e2 button \"Back to the cart\": 90pt of it is past the left edge of the screen",
                "@e4 button \"Wider than the screen\": 80pt of it is past the sides of the screen",
            ]
        );
    }

    /// A heads-up notification reports its chevron's touch area into the button under it (API 37 emulator, "12
    /// timers expired" over Contacts); it is not the app that is being checked.
    #[test]
    fn nothing_in_another_apps_window_over_the_front_app_is_a_finding() {
        let two = |window: u32, top: u32| {
            format!(
                r#"{{"p":-1,"w":{window},"cls":"android.widget.FrameLayout","b":[0,{top},400,{}],"f":"vVe"}},
                {{"p":{{root}},"w":{window},"cls":"android.widget.Button","text":"Expand {window}","b":[300,{},380,{}],"f":"vVe","a":["tap"]}},
                {{"p":{{root}},"w":{window},"cls":"android.widget.Button","text":"Stop all {window}","b":[16,{},384,{}],"f":"vVe","a":["tap"]}}"#,
                top + 200,
                top + 20,
                top + 90,
                top + 80,
                top + 140
            )
        };
        let json = format!(
            r#"{{"windows":[{{"id":9,"type":"system","package":"com.android.systemui","layer":2,"bounds":[0,0,400,200]}},
                {{"id":1,"type":"application","package":"com.example","bounds":[0,0,400,800]}}],"nodes":[{},{}]}}"#,
            two(9, 0).replace("{root}", "0"),
            two(1, 400).replace("{root}", "3")
        );
        let own = ["@e3 button \"Expand 1\": overlaps @e4 button \"Stop all 1\" by 80x10pt"];
        assert_eq!(lines(&look(&made(&json), None, None, None)), own);
        // A permission dialog is an alert, and may be the only application window listed (the testbed's `map`
        // screen); it is checked, the notification over it is not.
        let alone = json.replace(
            r#""package":"com.example","bounds":[0,0,400,800]"#,
            r#""package":"com.google.android.permissioncontroller","bounds":[0,380,400,640]"#,
        );
        assert_eq!(lines(&look(&made(&alone), None, None, None)), own);
    }

    #[test]
    fn text_under_wcag_aa_for_its_size_is_found_with_a_fix_and_readable_disabled_and_photo_backed_text_is_not()
     {
        let s = screen(&[
            label("Offer ends tonight", [16, 100, 200, 124]),
            label("Prices include tax", [16, 200, 200, 224]),
            node(
                0,
                "android.widget.Button",
                "Disabled",
                [16, 300, 200, 348],
                "vV",
                r#""tap""#,
            ),
            label("Over a picture", [16, 400, 200, 424]),
            label("Summer sale today", [16, 500, 300, 536]),
            label("Last order tonight", [16, 600, 300, 636]),
            label("B0", [16, 700, 60, 724]),
        ]);
        let boxes = [
            read("Offer ends tonight", 16.0, 102.0, 160.0, 14.0),
            read("Prices include tax", 16.0, 202.0, 160.0, 14.0),
            read("Disabled", 60.0, 314.0, 80.0, 14.0),
            read("Over a picture", 16.0, 402.0, 160.0, 14.0),
            read("Summer sale today", 16.0, 502.0, 200.0, 24.0),
            read("Last order tonight", 16.0, 602.0, 200.0, 24.0),
            read("B0", 16.0, 702.0, 24.0, 11.0),
        ];
        let mut p = white();
        letters(&mut p, [16, 102, 160, 11], [0x8a, 0x8a, 0x8a]);
        letters(&mut p, [16, 202, 160, 11], [0x44, 0x44, 0x44]);
        letters(&mut p, [60, 314, 80, 11], [0xbb, 0xbb, 0xbb]);
        for stripe in 0..8 {
            let shade = 30 * stripe as u8;
            paint(
                &mut p,
                [16 + 20 * stripe, 402, 20, 11],
                [shade, shade, shade],
            );
        }
        // Large text: 3:1 is enough for the first and not reached by the second.
        letters(&mut p, [16, 502, 200, 24], [0x8a, 0x8a, 0x8a]);
        letters(&mut p, [16, 602, 200, 24], [0xbb, 0xbb, 0xbb]);
        // A text of two characters, read whole.
        letters(&mut p, [16, 702, 24, 11], [0x8a, 0x8a, 0x8a]);
        assert_eq!(
            lines(&look(&s, Some(&boxes), Some(&p), None)),
            [
                "@e1 text \"Offer ends tonight\": contrast 3.4:1 on #FFFFFF, under WCAG AA's 4.5:1 for normal text\nfix: #767676 or darker on #FFFFFF reaches 4.5:1",
                "@e6 text \"Last order tonight\": contrast 1.9:1 on #FFFFFF, under WCAG AA's 3:1 for large text\nfix: #949494 or darker on #FFFFFF reaches 3:1",
                "@e7 text \"B0\": contrast 3.4:1 on #FFFFFF, under WCAG AA's 4.5:1 for normal text\nfix: #767676 or darker on #FFFFFF reaches 4.5:1",
            ]
        );
        let mut dark = white();
        paint(&mut dark, [0, 0, 400, 800], [0x12, 0x12, 0x12]);
        letters(&mut dark, [16, 102, 160, 11], [0x44, 0x44, 0x44]);
        letters(&mut dark, [16, 202, 160, 11], [0xee, 0xee, 0xee]);
        let boxes = &boxes[..2];
        assert_eq!(
            lines(&look(&s, Some(boxes), Some(&dark), None)),
            [
                "@e1 text \"Offer ends tonight\": contrast 1.9:1 on #121212, under WCAG AA's 4.5:1 for normal text\nfix: #7D7D7D or lighter on #121212 reaches 4.5:1"
            ]
        );
    }

    #[test]
    fn a_text_the_tree_changed_while_the_screen_still_shows_the_old_one_is_frozen() {
        let old = screen(&[
            label("Total 10 EUR", [16, 100, 236, 144]),
            label("Count 1", [16, 200, 236, 244]),
        ]);
        let new = screen(&[
            label("Total 99 EUR", [16, 100, 236, 144]),
            label("Count 2", [16, 200, 236, 244]),
        ]);
        let mut first = white();
        letters(&mut first, [16, 110, 160, 24], [0, 0, 0]);
        letters(&mut first, [16, 210, 100, 24], [0, 0, 0]);
        let mut second = white();
        letters(&mut second, [16, 110, 160, 24], [0, 0, 0]);
        letters(&mut second, [18, 210, 100, 24], [0, 0, 0]);
        let before = Before {
            texts: texts(&old.0),
            pixels: first,
        };
        assert_eq!(before.texts.len(), 2);
        let boxes = [
            read("Total 10 EUR", 16.0, 110.0, 160.0, 24.0),
            read("Count 2", 16.0, 210.0, 100.0, 24.0),
        ];
        let frozen = [
            "@e1 text \"Total 99 EUR\": frozen, the screen still shows \"Total 10 EUR\" and drew nothing there since the tree changed",
        ];
        assert_eq!(
            lines(&look(&new, Some(&boxes), Some(&second), Some(&before))),
            frozen
        );
        let mut beside = before;
        let whole = beside.texts[0].1;
        beside.texts.push(("Total 99 EUR".into(), whole));
        assert!(
            lines(&look(&new, Some(&boxes), Some(&second), Some(&beside))).is_empty(),
            "the words were already there, beside others at the same place"
        );
    }
}
