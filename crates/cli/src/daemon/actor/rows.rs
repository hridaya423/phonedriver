//! Rows of a page that is read as running text, and lists shown a page at a time (decision D1417). A web page's rows
//! lose the boxes that hold them (WebView 125 leaves out a card's `div`), so a row that has no `Return` runs into the
//! next one's.

use phonedriver_core::raw::RawNode;
use phonedriver_core::text::fold;

use super::reach::{PAGE_LISTS, whole_words};
use super::*;

/// How much further apart two rows are than the lines of one, for the gaps to tell them; a page with a bare heading,
/// a line and a button in each row has 17, 15 and 17 or 18 points (WebView 125).
const APART: f32 = 4.0;
/// How much two lines drawn alike can differ by.
const SAME: f32 = 1.5;

/// Whichever of `controls` stands in the row with the text `row`, all as indices of `nodes`. `None` also when the
/// page does not tell for certain: another row's control is worse than none.
pub(super) fn control_in_row(nodes: &[RawNode], controls: &[usize], row: &str) -> Option<usize> {
    let row = fold(row);
    let says = |i: usize| nodes[i].label.as_deref().or(nodes[i].value.as_deref());
    let mut holds = vec![false; nodes.len()];
    for n in nodes {
        if let Some(p) = n.parent {
            holds[p] = true;
        }
    }
    let way = |i: usize| std::iter::successors(Some(i), |&i| nodes[i].parent);
    let leaf = |i: usize| {
        let part = way(i).skip(1).any(|j| controls.contains(&j));
        !holds[i] && !part && says(i).is_some_and(|t| !t.trim().is_empty())
    };
    let within = |i: usize, top: usize| way(i).any(|j| j == top);
    let pressed = |i: usize| nodes[i].actions.intersects(Actions::TAP | Actions::EDIT);
    let branch = |i: usize, top: usize| way(i).take_while(|&j| j != top).last().unwrap_or(i);
    let texts = |top: usize| {
        let all = (0..nodes.len()).filter(move |&i| within(i, top));
        all.filter(|&i| leaf(i) && !pressed(i)).count()
    };
    let one = |at: usize| -> Option<usize> {
        let top = way(at)
            .skip(1)
            .find(|&p| controls.iter().any(|&c| within(c, p)))?;
        let inside: Vec<usize> = controls
            .iter()
            .copied()
            .filter(|&c| within(c, top))
            .collect();
        if let [only] = inside.as_slice()
            && controls.len() > 1
        {
            return Some(*only);
        }
        // The one control of the page, in a box of its own among rows as wide and, but for its line of controls, as high.
        let box_of = |i: usize| nodes[i].bounds;
        let beside = (0..nodes.len()).filter(|&i| {
            let (a, b) = (box_of(i), box_of(top));
            let row = (a.x - b.x).abs() < SAME && (a.w - b.w).abs() < SAME;
            i != top && nodes[i].parent == nodes[top].parent && row && b.h < 2.0 * a.h
        });
        let boxed = inside.len() == 1 && beside.count() > 1;
        let own = branch(at, top);
        if own != at && texts(own) > 1 && inside.iter().any(|&c| texts(branch(c, top)) > 0) {
            return None;
        }
        let items: Vec<usize> = (0..nodes.len())
            .filter(|&i| within(i, top) && (leaf(i) || inside.contains(&i)))
            .collect();
        let start = items.iter().position(|&i| i == at)?;
        let end = start + items[start..].iter().position(|i| inside.contains(i))?;
        let said = |part: &[usize]| part.iter().filter(|&&i| !pressed(i)).count();
        let ends: Vec<usize> = (0..items.len())
            .filter(|&i| inside.contains(&items[i]))
            .collect();
        let runs = ends
            .iter()
            .enumerate()
            .map(|(n, &e)| said(&items[n.checked_sub(1).map_or(0, |n| ends[n] + 1)..e]));
        if ends.len() > 1 && said(&items[start..end]) > runs.min()? {
            return None;
        }
        let bounds = |i: usize| nodes[items[i]].bounds;
        // What is off the screen has no height left.
        let seen = |i: usize| bounds(i).h > 0.0 && bounds(i + 1).h > 0.0;
        if ends.len() < 2 && !(start..end).all(seen) {
            return None;
        }
        let gap = |i: usize| bounds(i + 1).y - bounds(i).y - bounds(i).h;
        let between = (0..items.len() - 1)
            .filter(|&i| pressed(items[i]) && !pressed(items[i + 1]))
            .filter(|&i| seen(i) && gap(i) >= 0.0)
            .map(gap)
            .reduce(f32::min);
        let inner = (start..end).filter(|&i| seen(i)).map(gap);
        let (least, most) = (inner.clone().reduce(f32::min), inner.reduce(f32::max));
        let alike = |i: usize| {
            let (a, b) = (nodes[at].bounds, bounds(i));
            (a.x - b.x).abs() < SAME && (a.h - b.h).abs() < SAME
        };
        let fits = match (between, least, most) {
            (Some(rows), Some(least), Some(most)) if rows - least >= APART => {
                most < (rows + least) / 2.0
            }
            // The gaps tell nothing: a second line drawn as the row's own text can be the next row's.
            _ if boxed && start == 0 => true,
            _ => {
                let names: Vec<usize> = (0..items.len()).filter(|&i| alike(i)).collect();
                let shortest = names.windows(2).map(|w| said(&items[w[0]..w[1]])).min();
                let as_a_row = shortest.is_some_and(|row| said(&items[start..end]) <= row);
                !(start + 1..end).any(alike) && (ends.len() > 1 || end - start <= 2 || as_a_row)
            }
        };
        fits.then_some(items[end])
    };
    let mut found = (0..nodes.len())
        .filter(|&i| leaf(i) && !controls.contains(&i))
        .filter(|&i| says(i).is_some_and(|t| !whole_words(&fold(t), &row).is_empty()))
        .filter_map(one);
    let first = found.next()?;
    found.all(|f| f == first).then_some(first)
}

const NEXT: &[&str] = &["next", "next page", "›", "»", ">"];
const BEFORE: &[&str] = &["previous", "prev", "previous page", "‹", "«", "<"];
/// The most pages of a list a step goes through or a `read` reads.
const PAGES: usize = 12;
/// How long the page may take to show the next part of its list.
const TURN: Duration = Duration::from_secs(4);
/// How near the count of the pages its `Next` stands, in characters of the page's text.
const NEAR: usize = 24;

/// `Previous · Page 2 of 3 · Next`, or `6-10 of 14` between the same two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Pager {
    pub at: usize,
    pub of: usize,
}

pub(super) fn pager(text: &str) -> Option<Pager> {
    let text: Vec<char> = fold(text).chars().collect();
    let number = |at: usize, back: bool| -> Option<(usize, usize)> {
        let digit = |i: &usize| text.get(*i).is_some_and(char::is_ascii_digit);
        let run: Vec<usize> = match back {
            true => (0..at).rev().take_while(digit).collect(),
            false => (at..text.len()).take_while(digit).collect(),
        };
        let (from, to) = (*run.iter().min()?, *run.iter().max()?);
        let n: String = text[from..=to].iter().collect();
        Some((n.parse().ok()?, if back { from } else { to + 1 }))
    };
    let parts = [" of ", " / ", "/"];
    (0..text.len()).find_map(|i| {
        let part = parts
            .iter()
            .find(|p| text[i..].iter().take(p.len()).copied().eq(p.chars()))?;
        let (at, from) = number(i, true)?;
        let (of, to) = number(i + part.len(), false)?;
        let around = |a: usize, b: usize| text[a..b].iter().collect::<String>();
        let near = format!(
            "{} {}",
            around(from.saturating_sub(NEAR), from),
            around(to, (to + NEAR).min(text.len()))
        );
        let named = |names: &[&str]| names.iter().any(|n| near.contains(n));
        if !named(NEXT) || !named(BEFORE) {
            return None;
        }
        let dash = from
            .checked_sub(1)
            .filter(|&d| matches!(text[d], '-' | '–'));
        let (at, of) = match dash.and_then(|d| number(d, true)) {
            Some((first, _)) if first <= at => {
                let each = match at == of && first > 1 {
                    // The last part of the list can be shorter than the others.
                    true => return None,
                    false => at - first + 1,
                };
                ((first - 1) / each + 1, of.div_ceil(each))
            }
            _ => (at, of),
        };
        (1 <= at && at <= of && of > 1).then_some(Pager { at, of })
    })
}

impl Actor {
    /// The text of the web page in front, and where it is in its list.
    pub(super) async fn paged(&mut self, now: &Rendered) -> Option<(String, Option<Pager>)> {
        if !self.on_the_web(now) {
            return None;
        }
        let text = self.device().ok()?.page(None).await.ok()?.text;
        // A form of several pages has the same words, and its `Next` sends what was filled in.
        let fills = |e: &Element| {
            let search =
                e.role == Role::SearchField || fold(&super::reach::told(e)).contains("search");
            let field = matches!(e.role, Role::Radio) || e.role.is_text_entry() && !search;
            field && now.in_web_view(e.r#ref)
        };
        let form = now.elements.iter().any(fills);
        let at = pager(&text).filter(|_| !form);
        Some((text, at))
    }

    /// Presses the page's own `Next` or `Previous` and waits for the part of the list it brings. `None` when the page
    /// has no such control or stayed as it was.
    async fn turn_the_page(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        was: Pager,
        on: bool,
    ) -> Result<Option<(String, Pager)>, Error> {
        let mut control = None;
        for name in if on { NEXT } else { BEFORE } {
            let named = |now: &Rendered| {
                let has = |e: &&Element| {
                    super::reach::answers(e)
                        && !e.role.is_text_entry()
                        && e.label.as_deref().is_some_and(|l| fold(l.trim()) == *name)
                };
                now.elements.iter().find(has).map(|e| e.r#ref)
            };
            control = named(&self.fresh(s).await?);
            if control.is_none()
                && self
                    .device()?
                    .page_to(name)
                    .await
                    .unwrap_or_default()
                    .is_some()
            {
                let began = Instant::now();
                while control.is_none() && began.elapsed() < PAGE_LISTS {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    control = named(&self.fresh(s).await?);
                }
            }
            if control.is_some() {
                break;
            }
        }
        let Some(control) = control else {
            return Ok(None);
        };
        let tap = Action::Tap {
            target: Target::Ref { r#ref: control },
            count: None,
            long: None,
            select: None,
        };
        self.press_for(s, params, tap).await?;
        let began = Instant::now();
        while began.elapsed() < TURN {
            let text = self.device()?.page(None).await?.text;
            if let Some(at) = pager(&text).filter(|at| at.of == was.of && at.at != was.at) {
                self.fresh(s).await?;
                return Ok(Some((text, at)));
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Ok(None)
    }

    /// Turns to the page of the list that has `row`, and back to the one it began on when none has.
    pub(super) async fn page_with(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        began: Pager,
        row: &str,
    ) -> Result<bool, Error> {
        let row = fold(row);
        let mut at = began;
        for on in [true, false] {
            for _ in 0..PAGES {
                if at.at == if on { at.of } else { 1 } {
                    break;
                }
                let Some((text, now)) = self.turn_the_page(s, params, at, on).await? else {
                    return Ok(false);
                };
                at = now;
                if !whole_words(&fold(&text), &row).is_empty() {
                    return Ok(true);
                }
            }
        }
        while at.at < began.at {
            let Some((_, now)) = self.turn_the_page(s, params, at, true).await? else {
                break;
            };
            at = now;
        }
        Ok(false)
    }

    /// The text of every other page of the list, in order from the one in front, which is in front again after.
    pub(super) async fn other_pages(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        began: Pager,
    ) -> Result<Vec<(Pager, String)>, Error> {
        let mut texts: Vec<(Pager, String)> = Vec::new();
        let mut at = began;
        for on in [true, false] {
            for _ in 0..PAGES {
                if at.at == if on { at.of } else { 1 } {
                    break;
                }
                let Some((text, now)) = self.turn_the_page(s, params, at, on).await? else {
                    return Ok(texts);
                };
                at = now;
                if now != began && texts.iter().all(|(had, _)| *had != now) {
                    texts.push((now, text));
                }
            }
        }
        while at.at < began.at {
            let Some((_, now)) = self.turn_the_page(s, params, at, true).await? else {
                break;
            };
            at = now;
        }
        texts.sort_by_key(|(at, _)| at.at);
        Ok(texts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phonedriver_core::geometry::Rect;
    use proptest::prelude::*;

    /// Rows as WebView 125 gives them: a table keeps its rows, a card loses its box, and headings with text and
    /// buttons under them are one flat run. Each row says whether it has its button.
    fn page(kind: u8, rows: &[bool], lines: usize) -> (Vec<RawNode>, Vec<Option<usize>>) {
        let blank = RawNode {
            parent: None,
            window: 0,
            resource_id: None,
            class: String::new(),
            role: Role::Other,
            label: None,
            value: None,
            hint: None,
            bounds: Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            },
            own_width: None,
            flags: Default::default(),
            actions: Actions::default(),
            range: None,
            collection: None,
            item: None,
            source_id: None,
            drawing: None,
        };
        let mut nodes: Vec<RawNode> = Vec::new();
        let mut add = |parent: Option<usize>, label: Option<&str>, y: f32, h: f32, tap: bool| {
            nodes.push(RawNode {
                parent,
                label: label.map(String::from),
                bounds: Rect {
                    x: 8.0,
                    y,
                    w: 300.0,
                    h,
                },
                actions: if tap {
                    Actions::TAP
                } else {
                    Actions::default()
                },
                ..blank.clone()
            });
            nodes.len() - 1
        };
        let top = add(None, None, 0.0, 9000.0, false);
        add(Some(top), Some("Lending desk"), 0.0, 30.0, false);
        let list = add(Some(top), None, 40.0, 8000.0, false);
        let mut own = Vec::new();
        let (within, apart) = match kind {
            0 => (0.0, 1.0),
            1 => (0.0, 26.0),
            _ => (17.0, 17.0),
        };
        let mut y = 40.0;
        for (n, has) in rows.iter().enumerate() {
            let row = match kind {
                0 => add(Some(list), None, y, 24.0, false),
                _ => list,
            };
            let mut line = |on: &mut dyn FnMut(Option<usize>, f32) -> usize| {
                let at = on(Some(row), y);
                if kind != 0 {
                    y += 20.0 + within;
                }
                at
            };
            line(&mut |p, y| {
                add(
                    p,
                    Some(&format!("Person {n}")),
                    y,
                    if kind == 2 { 23.0 } else { 20.0 },
                    false,
                )
            });
            for l in 1..lines {
                line(&mut |p, y| add(p, Some(&format!("said {l}")), y, 20.0, false));
            }
            own.push(has.then(|| line(&mut |p, y| add(p, Some("Return"), y, 20.0, true))));
            y += apart - within + if kind == 0 { 24.0 } else { 0.0 };
        }
        (nodes, own)
    }

    proptest! {
        #[test]
        fn a_button_asked_for_in_a_row_is_that_rows_or_none(
            kind in 0u8..3,
            rows in proptest::collection::vec(any::<bool>(), 1..9),
            lines in 1usize..4,
        ) {
            let (nodes, own) = page(kind, &rows, lines);
            let buttons: Vec<usize> = own.iter().flatten().copied().collect();
            for (n, own) in own.iter().enumerate() {
                let found = control_in_row(&nodes, &buttons, &format!("Person {n}"));
                prop_assert!(found.is_none() || found == *own, "row {n}: {found:?}, not {own:?}");
                if rows.iter().all(|has| *has) && rows.len() > 1 {
                    prop_assert_eq!(found, *own);
                }
            }
        }
    }
}
