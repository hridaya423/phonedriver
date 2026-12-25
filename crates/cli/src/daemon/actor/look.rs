//! A `tap` on text that is not on screen looks for it where the screen scrolls, and puts the screen back when the
//! text is nowhere (decision D140).

use std::collections::HashMap;

use phonedriver_core::element::Role;
use phonedriver_core::gesture::PULL_LEAD;
use phonedriver_core::refs::RefTable;

use super::content::Scrolled;
use super::*;
use crate::daemon::session::{Way, looks};

/// How many drags a `tap` makes down a page, and again each way along a strip, looking for text that is not on screen. Six show as much of a list as the
/// eight drags of a `scroll` that this began with, which was twice the most a recorded agent's `scroll` needed
/// after such a tap was refused (1 or 4 drags, 8 runs). A `scroll` with `until` looks further. The bound is on how
/// far the search looks, and so on its time (a miss costs 6.5 s, D140): a pull the system's gesture areas shorten
/// (D264) spends only its share of a pull, so a strip against an edge is looked along as far as before, in more
/// drags.
const LOOK_DRAGS: f32 = 6.0;

/// How far the finger travels on each drag, as a share of what scrolls. More than a scroll's 60%, since the rows
/// are read after every drag and not by the agent, and it leaves a fifth of what scrolls on screen from one read to
/// the next, which is what tells how far the rows moved. The finger stays a tenth away from both ends: 41 points on
/// a row of tabs as wide as a phone, outside the strip at the screen's edge where Android takes a drag for Back.
const LOOK_DISTANCE: f32 = 0.8;

/// How far past a bar a row is moved that lay under it.
const BAR_MARGIN: f32 = 16.0;

/// How often the way back is dragged and then read: the drags back themselves, and two more rounds for what they
/// left. With one round after the drags back, the testbed's row of tabs ended 16 points off in 1 run of 25; with
/// two, 49 runs ended within two pixels of where the row began, 44 of them on it (API 37 emulator).
const BACK_ROUNDS: u32 = 3;

/// One way a look went: the screen before each drag and after the last, and for each drag how far the finger
/// travelled and how far that moved the rows.
struct Leg {
    way: Way,
    screens: Vec<Rendered>,
    drags: Vec<(f32, Option<f32>)>,
}

/// How far the rows under `holder` moved against `direction` from one read to the next: the shift most of their
/// edges share. A row is told by its role and label, where one element under `holder` has them in each read. Its
/// ref does not tell it: a row that comes back to the screen at another place than it left is given a new one. An
/// edge counts when it lies inside what scrolls in both reads. One that lies on its border may belong to a row
/// that is cut off there, which is the only part of a row 150 points tall that two reads share. `None` when no edge
/// is inside in both, as with cards a screen tall.
pub(super) fn shifted(
    before: &Rendered,
    after: &Rendered,
    holder: Ref,
    direction: Direction,
) -> Option<f32> {
    let ((was_in, was), (is_in, is)) = (
        rows(before, holder, direction)?,
        rows(after, holder, direction)?,
    );
    let inside = |edge: f32, [from, to]: [f32; 2]| edge > from + 0.5 && edge < to - 0.5;
    let mut shifts: Vec<(f32, u32)> = Vec::new();
    for (row, was) in &was {
        let (Some(was), Some(Some(is))) = (was, is.get(row)) else {
            continue;
        };
        for (was, is) in was.iter().zip(is) {
            if !inside(*was, was_in) || !inside(*is, is_in) {
                continue;
            }
            let shift = match direction {
                Direction::Down | Direction::Right => was - is,
                Direction::Up | Direction::Left => is - was,
            };
            match shifts.iter_mut().find(|(s, _)| (*s - shift).abs() <= 0.5) {
                Some((_, n)) => *n += 1,
                None => shifts.push((shift, 1)),
            }
        }
    }
    shifts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then(b.0.abs().total_cmp(&a.0.abs())))
        .map(|(shift, _)| shift)
}

fn edges(b: Rect, direction: Direction) -> [f32; 2] {
    match direction {
        Direction::Down | Direction::Up => [b.y, b.y + b.h],
        Direction::Right | Direction::Left => [b.x, b.x + b.w],
    }
}

type Rows<'a> = HashMap<(Role, &'a str), Option<[f32; 2]>>;

/// The edges of what scrolls, and of each labelled element under it whose role and label no other one there has.
/// What a bar under it holds is no row: it stays put, and a page whose own rows had no name read as unmoved.
fn rows(now: &Rendered, holder: Ref, direction: Direction) -> Option<([f32; 2], Rows<'_>)> {
    let top = now.index_of(holder)?;
    let mut rows = Rows::new();
    for (i, e) in now.elements.iter().enumerate() {
        let up: Vec<usize> = std::iter::successors(now.parents[i], |&p| now.parents[p]).collect();
        let Some(held) = up.iter().position(|&p| p == top) else {
            continue;
        };
        let web = up
            .iter()
            .copied()
            .find(|&p| now.elements[p].role == Role::WebView);
        let barred = std::iter::once(i)
            .chain(up[..held].iter().copied())
            .any(|p| now.is_bar(p, web));
        if let Some(label) = e.label.as_deref().filter(|_| !barred) {
            rows.entry((e.role, label))
                .and_modify(|twice| *twice = None)
                .or_insert(Some(edges(e.bounds, direction)));
        }
    }
    Some((edges(now.elements[top].bounds, direction), rows))
}

pub(super) fn differs(before: &Rendered, now: &Rendered) -> bool {
    !matches!(diff(before, now), DiffOrFull::Diff(c) if c.is_empty())
}

pub(super) fn usual_wait(cfg: Config) -> (Config, Duration) {
    let usual = Config::action().expect_change;
    let late = cfg
        .expect_change
        .unwrap_or_default()
        .saturating_sub(usual.unwrap_or_default());
    let expect_change = cfg.expect_change.min(usual);
    (
        Config {
            expect_change,
            ..cfg
        },
        late,
    )
}

fn extent(area: Rect, direction: Direction) -> f32 {
    match direction {
        Direction::Down | Direction::Up => area.h,
        Direction::Right | Direction::Left => area.w,
    }
}

fn unique_rows(now: &Rendered, holder: Ref) -> Option<Vec<(Role, &str)>> {
    let (_, rows) = rows(now, holder, Direction::Down)?;
    let unique: Vec<_> = rows
        .into_iter()
        .filter_map(|(row, edges)| edges.map(|_| row))
        .collect();
    (!unique.is_empty()).then_some(unique)
}

fn share_a_row(a: &Rendered, b: &Rendered, holder: Ref) -> bool {
    unique_rows(a, holder)
        .zip(unique_rows(b, holder))
        .is_some_and(|(a, b)| a.iter().any(|row| b.contains(row)))
}

/// `Pager`: the pull back showed the rows of the read before the drag again, so nothing lay between. `Pulled`
/// carries whether the read after the pull back shares a row with either read.
pub(super) enum Skip {
    No,
    Pager(Box<Rendered>),
    Pulled(Box<Rendered>, bool),
}

/// Where across `area` a pull up or down goes so that it starts on no picker that the leg's `screens` showed: beside
/// the rows that hold their wheels, on the right when there is room, since a drag that starts on a picker turns it
/// (`pick::picker_rows`). The testbed's form on the iOS 26.5 Simulator: pulls back down the middle went down on its
/// Birthday wheels and turned them, 3 looks in 3. `None` keeps the middle.
fn beside_pickers<'a>(
    area: Rect,
    direction: Direction,
    screens: impl Iterator<Item = &'a Rendered>,
) -> Option<f32> {
    if !matches!(direction, Direction::Up | Direction::Down) {
        return None;
    }
    let rows: Vec<Rect> = screens.flat_map(super::pick::picker_rows).collect();
    let left = rows.iter().map(|r| r.x).reduce(f32::min)?;
    let right = rows.iter().map(|r| r.x + r.w).reduce(f32::max)?;
    let end = area.x + area.w;
    if end - right >= 8.0 {
        Some((right + end) / 2.0)
    } else if left - area.x > 16.0 {
        Some((area.x + left) / 2.0)
    } else {
        None
    }
}

fn across(mut pull: Gesture, x: Option<f32>) -> Gesture {
    if let Some(x) = x {
        for point in &mut pull.fingers[0] {
            point.at.x = x;
        }
    }
    pull
}

impl Leg {
    fn area(&self, screen: &Rendered) -> Option<Rect> {
        let holder = screen.index_of(self.way.holder)?;
        Some(above_keyboard(
            super::reads::above_foot(
                screen,
                holder,
                screen.above_floating_strip(screen.elements[holder].bounds),
            ),
            screen.header.keyboard,
        ))
    }

    /// How far the rows are from where the leg began, when every drag's shift could be read.
    fn gone(&self) -> Option<f32> {
        self.drags.iter().map(|(_, shift)| *shift).sum()
    }

    /// How far the rows were from where the leg began at each of its screens.
    fn offsets(&self) -> impl Iterator<Item = f32> + '_ {
        let mut at = 0.0;
        std::iter::once(0.0).chain(self.drags.iter().map(move |(_, shift)| {
            at += shift.unwrap_or_default();
            at
        }))
    }

    /// How far the rows on `now` are from where the leg began: read against the first of the leg's screens that
    /// shares an edge with it, which is the first one only when the rows are nearly back.
    fn off(&self, now: &Rendered) -> Option<f32> {
        let (holder, direction) = (self.way.holder, self.way.direction);
        self.screens
            .iter()
            .zip(self.offsets())
            .find_map(|(screen, at)| Some(at + shifted(screen, now, holder, direction)?))
    }

    /// The length of a drag that moves nothing: what at least two drags lost alike, among those the next drag shows
    /// were not cut short by the end of the list. An Android list loses a pull's first move, `PULL_LEAD` (15.8 of
    /// its 16 points on the API 37 emulator, where a point is 2.625 pixels), and a list that follows the finger
    /// from where it went down would lose nothing. One drag alone does not say: of the testbed's six drags down,
    /// one in ten lost a step more (552.8 points moved where the others moved 622.1) because the app was late, and
    /// some moved 10.7 more. The first drag's loss sent each drag back 34.7 points too far, so the row of tabs was
    /// pulled into its start and the tap that followed did nothing while the row gave that back; the least loss
    /// left the list 10.7 short.
    fn lost(&self) -> Option<f32> {
        let losses: Vec<f32> = self
            .drags
            .windows(2)
            .filter(|pair| pair[1].1.is_some_and(|next| next > 1.0))
            .filter_map(|pair| Some(pair[0].0 - pair[0].1?))
            .collect();
        let alike = |loss: f32| losses.iter().filter(|l| (*l - loss).abs() <= 1.0).count();
        losses
            .iter()
            .filter(|loss| alike(**loss) >= 2)
            .max_by(|a, b| {
                alike(**a)
                    .cmp(&alike(**b))
                    .then((*b - PULL_LEAD).abs().total_cmp(&(*a - PULL_LEAD).abs()))
            })
            .map(|loss| loss.clamp(0.0, PULL_LEAD))
    }
}

impl Actor {
    pub(super) async fn shown_late(
        &mut self,
        s: &mut Session,
        cfg: Config,
        late: Duration,
        now: Rendered,
    ) -> Result<Rendered, Error> {
        if late.is_zero() {
            return Ok(now);
        }
        let cfg = Config {
            expect_change: Some(late),
            ..cfg
        };
        self.settle(cfg, self.now()).await;
        self.fresh(s).await
    }

    /// Moves `target`, a row under a bar at the foot of the screen, out from under it with one drag as long as it needs,
    /// and finds it again (decision D1378). A row the screen's edge cuts is taken to be as tall as the one above it, and
    /// moved once more when it was taller (decision D1391). `None` where nothing that scrolls down holds it or the drags
    /// left it there.
    pub(super) async fn clear_of_the_bar(
        &mut self,
        s: &mut Session,
        consent: &Consent,
        cfg: Config,
        target: &Target,
        covered: &Element,
    ) -> Result<Option<Resolved>, Error> {
        let mut covered = covered.clone();
        for _ in 0..2 {
            let now = self.screen_for_guard(s).await?;
            let Some((i, (_, bar, Direction::Down))) = now
                .index_of(covered.r#ref)
                .and_then(|i| Some((i, now.covered_by(i)?)))
            else {
                return Ok(None);
            };
            let Some(list) = looks(&now).into_iter().find_map(|way| {
                let holder = now.index_of(way.holder)?;
                (way.direction == Direction::Down && now.ancestors(i).any(|a| a == holder))
                    .then_some(now.elements[holder].bounds)
            }) else {
                return Ok(None);
            };
            let row = now.elements[i].bounds;
            let above = now.elements[..i]
                .iter()
                .rev()
                .find(|e| e.role == now.elements[i].role && e.bounds.y + e.bounds.h <= row.y + 1.0);
            let tall = match row.y + row.h >= list.y + list.h - 1.0 {
                true => above.map_or(row.h, |e| e.bounds.h.max(row.h)),
                false => row.h,
            };
            let finger = row.y + tall - bar.y + PULL_LEAD + BAR_MARGIN;
            if finger > LOOK_DISTANCE * list.h {
                return Ok(None);
            }
            let x = beside_pickers(list, Direction::Down, std::iter::once(&now));
            let drag = across(gesture::pull(list, Direction::Up, finger), x);
            self.guard_touch(s, consent, &drag, false, Some(&now), None)
                .await?;
            let moved = self.scrolled(s, cfg, drag).await?;
            let Ok(found) = s.resolve(target, &moved.now) else {
                return Ok(None);
            };
            if found.covered.is_none() && !found.under_keyboard {
                return Ok(Some(found));
            }
            match found.element {
                Some(e) if !found.under_keyboard => covered = e,
                _ => return Ok(None),
            }
        }
        Ok(None)
    }

    /// Looks for the text a `tap` named where the screen shows no such text, nothing close to it, and something that
    /// scrolls: the drags of the `scroll` the refusal used to name, each way in turn, until the text resolves, the
    /// way ends (what scrolls says it goes no further, or two drags change nothing) or `LOOK_DRAGS`, which each way
    /// along a strip has to itself. A strip looked along to its end is put back before it is looked along the other
    /// way, so that way starts where the agent saw the strip and its drags are not spent on what the first way showed.
    ///
    /// A look that finds nothing puts the screen back, so a refused tap leaves it as the agent saw it. The rows get
    /// their refs from the table as it was before the look: left to the reads in between, a row that came back by
    /// way of another place kept the ref it was given there (Settings, API 37 emulator: every row but the first
    /// had a new one).
    pub(super) async fn look_for(
        &mut self,
        s: &mut Session,
        consent: &Consent,
        cfg: Config,
        target: &Target,
    ) -> Result<(Resolved, String), Error> {
        let (quick, late) = usual_wait(cfg);
        let held = s.refs.clone();
        let mut now = self.fresh(s).await?;
        let mut looked = Vec::new();
        let mut over = Vec::new();
        let mut legs: Vec<Leg> = Vec::new();
        let mut left = LOOK_DRAGS;
        let mut stayed = false;
        let mut ways: std::collections::VecDeque<_> = looks(&now).into();
        while let Some(way) = ways.pop_front() {
            if matches!(way.direction, Direction::Left | Direction::Right) {
                left = LOOK_DRAGS;
            }
            if left <= 0.0 {
                continue;
            }
            if let Some(same) = legs.iter().position(|leg| leg.way.holder == way.holder) {
                let other_way = legs.remove(same);
                stayed |= !self.back(s, consent, cfg, &other_way).await?;
                now = self.fresh(s).await?;
            }
            let mut leg = Leg {
                way,
                screens: Vec::new(),
                drags: Vec::new(),
            };
            let (mut moved, mut idle, mut repeats) = (0u32, 0u32, 0u32);
            let (mut pulling, mut ahead) = (true, None);
            let mut covered = false;
            let zones = self.zones().await?;
            let found = loop {
                match s.resolve(target, &now) {
                    Ok(found)
                        if (found.covered.is_none()
                            && found.element.as_ref().is_none_or(|e| {
                                gesture::tap_clear(e.bounds, found.at, &zones).is_some()
                                    || (matches!(way.direction, Direction::Up | Direction::Down)
                                        && gesture::in_side_strip(e.bounds, found.at, &zones))
                            })
                            && leg.area(&now).is_none_or(|a| a.contains_point(found.at)))
                            || idle >= 2 =>
                    {
                        break Some(found);
                    }
                    Ok(_) | Err(Error::NotFound { .. } | Error::StaleRef { .. }) => {}
                    Err(e) => return Err(e),
                }
                let Some(whole) = leg.area(&now).filter(|_| way.goes_on(&now)) else {
                    break None;
                };
                let Ok(area) = self
                    .drag_room(whole, way.direction, (1.0 - LOOK_DISTANCE) / 2.0)
                    .await
                else {
                    covered = leg.drags.is_empty();
                    break None;
                };
                if idle >= 2 || left <= 0.0 {
                    break None;
                }
                let finger = LOOK_DISTANCE * extent(area, way.direction);
                left -= match area == whole {
                    true => 1.0,
                    false => {
                        (finger - PULL_LEAD)
                            / (LOOK_DISTANCE * extent(whole, way.direction) - PULL_LEAD)
                    }
                };
                let x = beside_pickers(area, way.direction, leg.screens.iter().chain([&now]));
                let drag = across(gesture::pull(area, way.direction.opposite(), finger), x);
                self.guard_touch(s, consent, &drag, false, Some(&now), None)
                    .await?;
                let Scrolled {
                    now: mut next,
                    at_the_end,
                    ..
                } = self.scrolled(s, quick, drag).await?;
                let mut changed = differs(&now, &next);
                if !changed && !at_the_end && idle == 0 {
                    next = self.shown_late(s, cfg, late, next).await?;
                    changed = differs(&now, &next);
                }
                // A sheet that springs back shows again what it showed before, every time; a form that returns to
                // its focused field does it once or twice and then goes on.
                repeats += u32::from(changed && leg.screens.iter().any(|b| alike(b, &next)));
                idle = match (changed, at_the_end) {
                    (true, _) if repeats > REPEATS => 2,
                    (true, _) => 0,
                    (false, true) => idle.max(1) + 1,
                    (false, false) => idle + 1,
                };
                moved += u32::from(changed);
                let shift = if changed {
                    shifted(&now, &next, way.holder, way.direction)
                } else {
                    Some(0.0)
                };
                leg.drags.push((finger, shift));
                leg.screens.push(std::mem::replace(&mut now, next));
                let before = ahead.take();
                let missing = match s.resolve(target, &now) {
                    Ok(found) => found.covered.is_some(),
                    Err(Error::NotFound { .. } | Error::StaleRef { .. }) => true,
                    Err(_) => false,
                };
                if !(changed && pulling && missing && left > 0.0) {
                    continue;
                }
                let before = before
                    .as_deref()
                    .unwrap_or(&leg.screens[leg.screens.len() - 1]);
                let (back, bridged) = match Box::pin(self.over_a_skip(
                    s,
                    consent,
                    cfg,
                    before,
                    &now,
                    way.holder,
                    way.direction,
                ))
                .await?
                {
                    Skip::No => continue,
                    Skip::Pager(back) => {
                        pulling = false;
                        (back, false)
                    }
                    Skip::Pulled(back, bridged) => (back, bridged),
                };
                left -= 1.0;
                let pulled = shifted(&now, &back, way.holder, way.direction);
                leg.drags.push((-0.5 * extent(area, way.direction), pulled));
                let seen = std::mem::replace(&mut now, *back);
                ahead = bridged.then(|| Box::new(seen.clone()));
                leg.screens.push(seen);
            };
            if covered {
                over.push(way.words());
                looked.push(format!(
                    "not {}: the system's gesture area covers it",
                    way.words()
                ));
                continue;
            }
            let name = way.direction.name();
            let forward = leg.drags.iter().filter(|(finger, _)| *finger > 0.0).count();
            let made = plural(forward as u64, "time");
            if let Some(found) = found {
                looked.push(format!("{name} {made}"));
                return Ok((found, format!("scrolled {}, then ", looked.join(" and "))));
            }
            if idle >= 2 || !way.goes_on(&now) {
                over.push(way.words());
                if moved > 0 {
                    let end = match way.direction {
                        Direction::Up | Direction::Left => "start",
                        Direction::Down | Direction::Right => "end",
                    };
                    looked.push(format!("{name} to the {end}"));
                }
            } else {
                looked.push(format!("{name} {made}"));
            }
            leg.screens.push(now.clone());
            legs.push(leg);
            // A page whose title folds away scrolls first, and the list inside it only then (Settings, API 34).
            if moved > 0
                && let Some(inner) = looks(&now).into_iter().find(|w| {
                    matches!(w.direction, Direction::Down)
                        && !legs.iter().any(|leg| leg.way.holder == w.holder)
                        && !ways.iter().any(|other| other.holder == w.holder)
                })
            {
                ways.push_front(inner);
            }
        }
        for leg in legs.iter().rev() {
            stayed |= !self.back(s, consent, cfg, leg).await?;
        }
        self.passed = legs.into_iter().flat_map(|leg| leg.screens).collect();
        let now = self.reread(s, held).await?;
        match s.resolve(target, &now) {
            Err(Error::NotFound {
                query,
                similar,
                mut scrolls,
                above,
                dialog,
                screen,
                covered,
                held,
                ..
            }) => {
                scrolls.retain(|way| !over.contains(way));
                Err(Error::NotFound {
                    query,
                    similar,
                    scrolls,
                    looked: looked.into(),
                    stayed,
                    above,
                    dialog,
                    covered,
                    held,
                    screen,
                })
            }
            found => found.map(|found| (found, String::new())),
        }
    }

    /// A drag that holds still before it lifts can still carry a list past more than it shows: the React Native
    /// testbed's list moved 15 to 17 rows of the 14 it showed on a `scroll down` (API 37 emulator), so the rows
    /// between two reads were never on screen (decision D309). When the read after a drag shares no row with the one
    /// before it, pulls back half of what scrolls, once, and reads.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn over_a_skip(
        &mut self,
        s: &mut Session,
        consent: &Consent,
        cfg: Config,
        before: &Rendered,
        after: &Rendered,
        holder: Ref,
        direction: Direction,
    ) -> Result<Skip, Error> {
        let Some(was) = unique_rows(before, holder) else {
            return Ok(Skip::No);
        };
        let Some(at) = after.index_of(holder) else {
            return Ok(Skip::No);
        };
        if unique_rows(after, holder).is_none_or(|is| was.iter().any(|row| is.contains(row))) {
            return Ok(Skip::No);
        }
        let whole = above_keyboard(after.elements[at].bounds, after.header.keyboard);
        let Ok(area) = self.drag_room(whole, direction, 0.25).await else {
            return Ok(Skip::No);
        };
        let x = beside_pickers(area, direction, [before, after].into_iter());
        let pull = across(
            gesture::pull(area, direction, extent(area, direction) / 2.0),
            x,
        );
        self.guard_touch(s, consent, &pull, false, Some(after), None)
            .await?;
        let back = self.scrolled(s, cfg, pull).await?.now;
        let again = unique_rows(&back, holder).is_some_and(|rows| {
            rows.len() == was.len() && rows.iter().all(|row| was.contains(row))
        });
        if again {
            return Ok(Skip::Pager(Box::new(back)));
        }
        let bridged = share_a_row(before, &back, holder) || share_a_row(after, &back, holder);
        Ok(Skip::Pulled(Box::new(back), bridged))
    }

    async fn reread(&mut self, s: &mut Session, refs: RefTable) -> Result<Rendered, Error> {
        s.refs = refs;
        self.fresh(s).await
    }

    /// Drags the rows of `leg` back to where they were when it began, and says whether they are there. The distance
    /// is what the screen showed, not a count of drags: the last drag forward is cut short where the list ends, and
    /// as many whole drags back left a list short of where it began from its middle, and at its top went on
    /// pulling, which is how a feed is told to refresh.
    ///
    /// A round is equal pulls that follow each other with no read between, each checked for the guard against the
    /// screen the leg read nearest to where it starts, then a read that says how far off the rows still are. They
    /// are off after the first round about one time in ten on the emulator: the first pull back from the end of
    /// the testbed's row of tabs moved 20 to 68 points less than its length while the row gave back the stretch of
    /// the drag that had reached its end, and a pull the app is late for loses a step (API 37 emulator). A pull
    /// shorter than twice the touch slop is not made, since a touch that hardly moves is a tap.
    async fn back(
        &mut self,
        s: &mut Session,
        consent: &Consent,
        cfg: Config,
        leg: &Leg,
    ) -> Result<bool, Error> {
        let Some(mut off) = leg.gone() else {
            return Ok(false);
        };
        let direction = leg.way.direction;
        let lost = leg.lost().unwrap_or(PULL_LEAD);
        let device = self.device()?;
        let mut seen = leg.screens[leg.screens.len() - 1].clone();
        for _ in 0..BACK_ROUNDS {
            let Some(area) = leg.area(&seen) else {
                return Ok(false);
            };
            let Ok(area) = self
                .drag_room(area, direction, (1.0 - LOOK_DISTANCE) / 2.0)
                .await
            else {
                return Ok(false);
            };
            let reach = LOOK_DISTANCE * extent(area, direction) - lost;
            let pulls = (off.abs() / reach - 0.01).ceil().max(1.0);
            let each = off.abs() / pulls;
            if off.abs() < 1.0 || each + lost < 2.0 * guard::TOUCH_SLOP {
                return Ok(true);
            }
            let toward = match off > 0.0 {
                true => direction,
                false => direction.opposite(),
            };
            let x = beside_pickers(area, direction, leg.screens.iter());
            let before = self.before_the_input(s, true).await;
            let mut started = self.begin_action();
            for n in 0..pulls as usize {
                let from = off - off.signum() * each * n as f32;
                let nearest = leg
                    .offsets()
                    .enumerate()
                    .min_by(|a, b| (a.1 - from).abs().total_cmp(&(b.1 - from).abs()))
                    .map_or(0, |(i, _)| i);
                let pull = across(gesture::pull(area, toward, each + lost), x);
                self.guard_touch(s, consent, &pull, false, Some(&leg.screens[nearest]), None)
                    .await?;
                started = self.begin_action();
                self.watching(device.scroll(pull)).await?;
            }
            self.after_the_drag(before.as_ref(), cfg, started).await;
            seen = self.fresh(s).await?;
            let Some(now) = leg.off(&seen) else {
                return Ok(false);
            };
            off = now;
        }
        Ok(off.abs() < PULL_LEAD)
    }
}

/// How often a drag may show an earlier screen before the page is taken to go no further.
const REPEATS: u32 = 3;

/// Two screens that list the same things in the same places.
fn alike(a: &Rendered, b: &Rendered) -> bool {
    let what = |e: &Element| {
        (
            e.label.clone(),
            e.value.clone(),
            e.bounds.x as i32,
            e.bounds.y as i32,
        )
    };
    a.elements.len() == b.elements.len()
        && a.elements.iter().map(what).eq(b.elements.iter().map(what))
}
