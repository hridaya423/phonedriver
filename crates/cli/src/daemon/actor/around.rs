//! `look around`: a drawn page larger than the screen, moved under the finger and laid together as one picture, and
//! taps on that picture (decision D1411).

use phonedriver_video::pan::{Area, Shot, Whole, ended, moved, moving};

use super::*;

/// How many pictures a look around takes, and how many screens it goes from where it began to each side.
const SHOTS: usize = 48;
const SIDES: i32 = 3;
/// The share of the drawing a drag moves it by: what is left overlaps with the picture before.
const DRAG: f32 = 0.75;
/// A move of fewer pixels than this is none: the edge was reached.
const EDGE: i32 = 6;
/// How many pictures a drag is given to come to rest.
const STILL: usize = 12;
/// How long after one picture the next is asked for, to see whether the drawing is at rest.
const BESIDE: Duration = Duration::from_millis(100);
/// How many drags a tap on the whole takes to get there.
const TOWARD: usize = 12;

struct Walk {
    area: Area,
    at: (i32, i32),
    last: Shot,
    /// The share of the finger's way that the drawing went at the last drag.
    follows: f32,
    /// How far to the left and to the right something was drawn.
    span: std::ops::RangeInclusive<i32>,
    shots: Vec<(Shot, (i32, i32))>,
}

impl Walk {
    /// The way to `now` by the earlier picture that shares the most with it.
    fn beside(&self, now: &Shot, meant: (i32, i32)) -> Option<(i32, i32)> {
        let to = (self.at.0 - meant.0, self.at.1 - meant.1);
        let shares = |at: &(i32, i32)| {
            let over = |a: i32, b: i32, of: usize| (of as i32 - (a - b).abs()).max(0);
            over(at.0, to.0, self.area.w) * over(at.1, to.1, self.area.h)
        };
        let (shot, at) = self.shots.iter().max_by_key(|(_, at)| shares(at))?;
        if shares(at) * 5 < (self.area.w * self.area.h) as i32 {
            return None;
        }
        let by = moved(shot, now, self.area, (at.0 - to.0, at.1 - to.1))?;
        Some((self.at.0 - at.0 + by.0, self.at.1 - at.1 + by.1))
    }
}

impl Actor {
    async fn drawing(&mut self, s: &mut Session) -> Result<Shot, Error> {
        let shot = ScreenshotParams {
            inline_only: true,
            ..Default::default()
        };
        let data = self.screenshot(s, shot).await?.data_b64.unwrap_or_default();
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| e.to_string())
            .and_then(|png| Shot::of(&png))
            .map_err(|detail| Error::Transport { detail })
    }

    /// Moves the drawing by about `(x, y)` pixels with a finger in the middle of `area`.
    async fn pan(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        area: Area,
        (x, y): (i32, i32),
    ) -> Result<(), Error> {
        let mid = (
            area.x as f32 + area.w as f32 / 2.0,
            area.y as f32 + area.h as f32 / 2.0,
        );
        let point = |side: f32| Point {
            x: mid.0 + side * x as f32 / 2.0,
            y: mid.1 + side * y as f32 / 2.0,
        };
        let g = gesture::pan(point(-1.0), point(1.0));
        let consent = Consent {
            approval: params.approval.filter(|a| *a == Approval::Autonomous),
            ask: params.ask.clone(),
            approved: None,
        };
        self.guard_touch(s, &consent, &g, false, None, None).await?;
        self.begin_action();
        let device = self.device()?;
        self.watching(device.drag(g)).await?;
        s.unsure = true;
        Ok(())
    }

    /// The drawing once two pictures of it are alike.
    async fn at_rest_drawn(&mut self) -> Result<Shot, Error> {
        let device = self.device()?;
        let picture = async |after: Duration| {
            tokio::time::sleep(after).await;
            let png = device.screenshot(Quality(100)).await?.bytes;
            Shot::of(&png).map_err(|detail| Error::Transport { detail })
        };
        let (mut now, mut again) = tokio::try_join!(picture(Duration::ZERO), picture(BESIDE))?;
        for _ in 0..STILL {
            if moving(&now, &again).is_none() {
                break;
            }
            now = again;
            again = picture(BESIDE).await?;
        }
        Ok(again)
    }

    /// Drags once and notes where the screen then stands. `None` when nothing moved, else whether the drawing ended.
    async fn drag_on(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        walk: &mut Walk,
        by: (i32, i32),
        known: bool,
    ) -> Result<Option<bool>, Error> {
        self.pan(s, params, walk.area, by).await?;
        let now = self.at_rest_drawn().await?;
        if !known && moving(&walk.last, &now).is_none() {
            return Ok(None);
        }
        let went = |v: i32| (v as f32 * walk.follows) as i32;
        let meant = (went(by.0), went(by.1));
        // Too little is drawn on both: a picture taken beside it says where it is, or it is taken to follow the finger as it did before.
        let gone = moved(&walk.last, &now, walk.area, meant)
            .or_else(|| walk.beside(&now, meant))
            .unwrap_or(meant);
        // Less is a drag that the edge cut short.
        let share = (gone.0 + gone.1) as f32 / (by.0 + by.1) as f32;
        if share > 0.6 {
            walk.follows = share;
        }
        if gone.0.abs() <= EDGE && gone.1.abs() <= EDGE {
            return Ok(None);
        }
        let over = ended(&walk.last, &now, walk.area);
        let at = (walk.at.0 - gone.0, walk.at.1 - gone.1);
        if !over {
            walk.span = *walk.span.start().min(&at.0)..=*walk.span.end().max(&at.0);
        }
        let before = std::mem::replace(&mut walk.last, now);
        walk.shots
            .push((before, std::mem::replace(&mut walk.at, at)));
        Ok(Some(over))
    }

    /// One drag of the walk. Says whether there is more that way: past the end of the drawing it goes back, so that
    /// the next drag has something to be measured by.
    async fn step(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        walk: &mut Walk,
        by: (i32, i32),
    ) -> Result<bool, Error> {
        let to = walk.at.0 - by.0;
        let known = by.1 == 0 && walk.span.contains(&to);
        match self.drag_on(s, params, walk, by, known).await? {
            None => Ok(false),
            Some(false) => Ok(true),
            // Another row was drawn there, so this one has a gap and not its end.
            Some(true) if known => Ok(true),
            Some(true) => {
                self.drag_on(s, params, walk, (-by.0, -by.1), false).await?;
                walk.shots.pop();
                Ok(false)
            }
        }
    }

    pub(super) async fn look_around(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        step: usize,
    ) -> Result<ActionResult, Error> {
        self.whole = None;
        let screen = self.screen_rect();
        self.without_keyboard(s).await?;
        let first = self.drawing(s).await?;
        let all = Area {
            x: 0,
            y: (screen.h * 0.2) as usize,
            w: screen.w as usize,
            h: (screen.h * 0.6) as usize,
        };
        let reach = |of: usize| (of as f32 * DRAG) as i32;
        // What moves is the drawing, and what stands still the bars around it.
        let mut area: Option<Area> = None;
        let mut last = first;
        for by in [
            (-reach(all.w), 0),
            (reach(all.w), 0),
            (0, -reach(all.h)),
            (0, reach(all.h)),
        ] {
            self.pan(s, params, all, by).await?;
            let now = self.at_rest_drawn().await?;
            if let Some(found) = moving(&last, &now) {
                area = Some(area.map_or(found, |a| a.with(found)));
            }
            last = now;
        }
        let Some(area) = area else {
            return Err(Error::Refused {
                detail: "nothing on this screen moves under the finger, so there is no more of it to look at; `zoom in` first if it is small".into(),
            });
        };
        // Little moves where little is drawn: the element that holds it says how large it is.
        let around = self.fresh(s).await?;
        let mid = screen.center();
        let holder = around
            .elements
            .iter()
            .filter_map(|e| e.bounds.clip(screen))
            .filter(|b| b.contains_point(mid) && b.w * b.h > screen.w * screen.h / 4.0)
            .min_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h)))
            .map(|b| Area {
                x: b.x.ceil() as usize,
                y: b.y.ceil() as usize,
                w: b.w as usize,
                h: b.h as usize,
            });
        let area = match holder {
            Some(b) => {
                let moves = area.within(b);
                match moves.w * moves.h * 2 < b.w * b.h {
                    true => b,
                    false => moves,
                }
            }
            None => area,
        };
        let mut walk = Walk {
            area,
            at: (0, 0),
            last,
            follows: 1.0,
            span: 0..=0,
            shots: Vec::new(),
        };
        let (dx, dy) = (reach(area.w), reach(area.h));
        let (wide, high) = (area.w as i32, area.h as i32);
        let mut cut = [false; 4];
        while walk.at.0 > -SIDES * wide {
            if !self.step(s, params, &mut walk, (dx, 0)).await? {
                cut[0] = true;
                break;
            }
        }
        while walk.at.1 > -SIDES * high {
            if !self.step(s, params, &mut walk, (0, dy)).await? {
                cut[1] = true;
                break;
            }
        }
        walk.shots.clear();
        let mut way = -1;
        let mut rows: Vec<(i32, i32, i32)> = Vec::new();
        'rows: loop {
            let began = walk.at;
            loop {
                let end = match way {
                    -1 => walk.at.0 >= SIDES * wide,
                    _ => walk.at.0 <= -SIDES * wide,
                };
                if end || !self.step(s, params, &mut walk, (way * dx, 0)).await? {
                    cut[2] |= way < 0 && !end;
                    break;
                }
                if walk.shots.len() >= SHOTS {
                    break 'rows;
                }
            }
            way = -way;
            rows.push((began.1, began.0.min(walk.at.0), began.0.max(walk.at.0)));
            if walk.at.1 >= SIDES * high {
                break;
            }
            if !self.step(s, params, &mut walk, (0, -dy)).await? {
                cut[3] = true;
                break;
            }
            if walk.shots.len() >= SHOTS {
                break;
            }
        }
        // A row ended where nothing was drawn, and another row went on beyond that.
        let (left, right) = (
            rows.iter().map(|r| r.1).min().unwrap_or(0),
            rows.iter().map(|r| r.2).max().unwrap_or(0),
        );
        let mut gaps: Vec<(i32, i32)> = Vec::new();
        for (y, from, to) in rows {
            for (from, to) in [(left, from), (to, right)] {
                let many = (to - from + EDGE) / dx;
                let rest = (to - from) % dx > wide / 8;
                gaps.extend((0..many + i32::from(rest)).map(|i| (from + i * dx, y)));
            }
        }
        while walk.shots.len() < SHOTS {
            let far = |to: &(i32, i32)| (to.0 - walk.at.0).abs() + (to.1 - walk.at.1).abs();
            let Some(next) = (0..gaps.len()).min_by_key(|&i| far(&gaps[i])) else {
                break;
            };
            let to = gaps.swap_remove(next);
            while walk.shots.len() < SHOTS {
                let off = (walk.at.0 - to.0, walk.at.1 - to.1);
                let by = match (off.0.abs() > EDGE * 4, off.1.abs() > EDGE * 4) {
                    (_, true) => (0, off.1.clamp(-dy, dy)),
                    (true, false) => (off.0.clamp(-dx, dx), 0),
                    (false, false) => break,
                };
                if self
                    .drag_on(s, params, &mut walk, by, true)
                    .await?
                    .is_none()
                {
                    break;
                }
            }
        }
        walk.shots.push((walk.last, walk.at));
        let whole = Whole::of(area, &walk.shots).ok_or_else(unreachable_state)?;
        let parts = whole
            .parts()
            .map_err(|detail| Error::Transport { detail })?;
        let mut done = self.look(s, None).await?;
        done.rows = Vec::new();
        done.nochange = None;
        let (w, h) = whole.size();
        done.summary = format!(
            "looked around: {w}x{h} in {} below; `tap X,Y on part N` moves there and taps",
            phonedriver_core::render::plural(parts.len() as u64, "part")
        );
        let more: Vec<&str> = ["left", "top", "right", "bottom"]
            .into_iter()
            .zip(cut)
            .filter_map(|(side, reached)| (!reached).then_some(side))
            .collect();
        if !more.is_empty() {
            done.summary
                .push_str(&format!(" · it goes on at the {}", more.join(", ")));
        }
        let unseen: Vec<String> = whole.unseen().iter().map(ToString::to_string).collect();
        if !unseen.is_empty() {
            done.summary.push_str(&format!(
                " · the grey on part {} was not seen: `drag` there and `screenshot` if it matters",
                unseen.join(", ")
            ));
        }
        for (i, png) in parts.into_iter().enumerate() {
            let data = base64::engine::general_purpose::STANDARD.encode(png);
            self.pictures
                .push((format!("step {step}, part {}", i + 1), data));
        }
        self.whole = Some(whole);
        Ok(done)
    }

    /// Moves the drawing until a point of the last `look around` is on the screen, and taps it there.
    pub(super) async fn tap_on_part(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        part: usize,
        (x, y): (f32, f32),
    ) -> Result<ActionResult, Error> {
        let lost = |why: &str| Error::Refused {
            detail: format!("{why}; `look around` again"),
        };
        let mut whole = self
            .whole
            .take()
            .ok_or_else(|| lost("there is no picture from a `look around`"))?;
        let Some(to) = whole.place(part, x, y) else {
            self.whole = Some(whole);
            return Err(Error::Refused {
                detail: format!("part {part} has no point {x:.0},{y:.0}"),
            });
        };
        let area = whole.area;
        let mut found = None;
        for _ in 0..TOWARD {
            let now = self.at_rest_drawn().await?;
            let Some(at) = whole.stands(&now) else {
                break;
            };
            whole.now = at;
            let off = (to.0 - at.0, to.1 - at.1);
            let inside = |v: i32, of: usize| {
                let edge = of as i32 / 8;
                match v {
                    v if v < edge => v - of as i32 / 2,
                    v if v > of as i32 - edge => v - of as i32 / 2,
                    _ => 0,
                }
            };
            let need = (inside(off.0, area.w), inside(off.1, area.h));
            let there = off.0 >= 0 && off.1 >= 0 && off.0 < area.w as i32 && off.1 < area.h as i32;
            if need == (0, 0) || there && found == Some(at) {
                let action = Action::Tap {
                    target: Target::Point {
                        point: crate::wire::PointJson {
                            x: (area.x as i32 + off.0) as f32,
                            y: (area.y as i32 + off.1) as f32,
                        },
                    },
                    count: None,
                    long: None,
                    select: None,
                };
                self.whole = Some(whole);
                let mut tap = params.clone();
                tap.action = action;
                return Box::pin(self.act(s, tap)).await;
            }
            found = Some(at);
            let most = |v: i32, of: usize| {
                let far = (of as f32 * DRAG) as i32;
                -v.clamp(-far, far)
            };
            let by = (most(need.0, area.w), most(need.1, area.h));
            self.pan(s, params, area, by).await?;
            whole.now = (at.0 - by.0, at.1 - by.1);
        }
        Err(lost("the screen no longer shows a part of that picture"))
    }
}
