//! The timed finger paths behind `swipe` and `scroll` (architecture 10.1).

use crate::device::{Gesture, TimedPoint};
use crate::error::Direction;
use crate::geometry::{Point, Rect};

/// A scroll is a drag that moves in this many steps over `MOVE_MS`, then holds still for `HOLD_MS` before the lift,
/// so the list stops under the finger instead of flinging (competitor `android.py:444-478`).
const STEPS: u32 = 10;
const MOVE_MS: u32 = 250;
const HOLD_MS: u32 = 150;
const DOUBLE_TAP_MS: u32 = 80;
/// Android 8 flings a list that lifts after a gap with no touch samples; stationary samples every 25 ms read as stopped.
const HOLD_SAMPLE_MS: u32 = 25;
/// A fast swipe lifts while still moving.
const FAST_STEPS: u32 = 6;
const FAST_MS: u32 = 90;
/// A scroll moves the finger this share of the container, starting 20% from its edge.
pub const SCROLL_DISTANCE: f32 = 0.6;

fn along(d: Direction) -> (f32, f32) {
    match d {
        Direction::Up => (0.0, -1.0),
        Direction::Down => (0.0, 1.0),
        Direction::Left => (-1.0, 0.0),
        Direction::Right => (1.0, 0.0),
    }
}

/// One finger from `from` to `to`, then still for `hold_ms`.
pub fn drag(from: Point, to: Point, steps: u32, move_ms: u32, hold_ms: u32) -> Gesture {
    let mut path: Vec<TimedPoint> = (0..=steps)
        .map(|i| {
            let f = i as f32 / steps as f32;
            TimedPoint {
                at: Point {
                    x: from.x + (to.x - from.x) * f,
                    y: from.y + (to.y - from.y) * f,
                },
                t_ms: move_ms * i / steps,
            }
        })
        .collect();
    if hold_ms > 0 {
        let mut t = HOLD_SAMPLE_MS;
        while t < hold_ms {
            path.push(TimedPoint {
                at: to,
                t_ms: move_ms + t,
            });
            t += HOLD_SAMPLE_MS;
        }
        path.push(TimedPoint {
            at: to,
            t_ms: move_ms + hold_ms,
        });
    }
    Gesture {
        fingers: vec![path],
    }
}

/// The finger moves in `direction` across `distance` (0 to 1) of the container, centered in it.
pub fn swipe(area: Rect, direction: Direction, distance: f32, fast: bool) -> Gesture {
    let (dx, dy) = along(direction);
    let half = length(area, direction, distance) / 2.0;
    let c = area.center();
    path(
        Point {
            x: c.x - dx * half,
            y: c.y - dy * half,
        },
        direction,
        length(area, direction, distance),
        fast,
    )
}

/// Like `swipe`, but the finger goes down at `start`.
pub fn swipe_from(
    start: Point,
    area: Rect,
    direction: Direction,
    distance: f32,
    fast: bool,
) -> Gesture {
    path(start, direction, length(area, direction, distance), fast)
}

fn length(area: Rect, direction: Direction, distance: f32) -> f32 {
    let (dx, _) = along(direction);
    let extent = if dx != 0.0 { area.w } else { area.h };
    extent * distance.clamp(0.0, 1.0)
}

fn path(from: Point, direction: Direction, len: f32, fast: bool) -> Gesture {
    let (dx, dy) = along(direction);
    let to = Point {
        x: from.x + dx * len,
        y: from.y + dy * len,
    };
    if fast {
        drag(from, to, FAST_STEPS, FAST_MS, 0)
    } else {
        drag(from, to, STEPS, MOVE_MS, HOLD_MS)
    }
}

/// Shows more of what lies in `direction`: the finger moves the other way, 60% of the container, and stops before it lifts.
pub fn scroll(area: Rect, direction: Direction) -> Gesture {
    swipe(area, direction.opposite(), SCROLL_DISTANCE, false)
}

/// `area` cut back, along `direction`'s axis, to the part where a drag neither goes down nor lifts inside one of
/// `zones`, the screen's system gesture areas (decision D264). Android takes a touch that goes down in one for Back,
/// Home or the notification shade, not for the app under it, and each edge takes only a drag away from it: Back a
/// sideways one from a side, Home an upward one from the bottom, the shade a downward one from the top. So a sideways
/// drag minds the tall zones and an upright one the wide zones. A zone counts when it crosses the line the drag runs
/// on, holds one end of `area`, and reaches past `margin`, the share of `area`'s length the drag keeps from each end
/// (0.1 for a search's pull, 0.2 for `scroll`): a drag whose ends are already clear is left as it was. `area` comes
/// back as it was when no zone counts, and `None` when what is left is shorter than three times `PULL_LEAD`.
pub fn clear_of(area: Rect, direction: Direction, zones: &[Rect], margin: f32) -> Option<Rect> {
    let across = matches!(direction, Direction::Left | Direction::Right);
    let (line, start, end) = if across {
        (area.y + area.h / 2.0, area.x, area.x + area.w)
    } else {
        (area.x + area.w / 2.0, area.y, area.y + area.h)
    };
    let (mut lo, mut hi) = (start, end);
    let kept = margin * (end - start);
    for z in zones {
        let (z_line, z_lo, z_hi) = if across {
            ((z.y, z.y + z.h), z.x, z.x + z.w)
        } else {
            ((z.x, z.x + z.w), z.y, z.y + z.h)
        };
        if (z.h > z.w) != across || line < z_line.0 || line > z_line.1 || z_hi <= lo || z_lo >= hi {
            continue;
        }
        if z_lo <= lo && z_hi > start + kept {
            lo = lo.max(z_hi);
        } else if z_hi >= hi && z_lo < end - kept {
            hi = hi.min(z_lo);
        }
    }
    if (lo, hi) == (start, end) {
        return Some(area);
    }
    if hi - lo < 3.0 * PULL_LEAD {
        return None;
    }
    Some(if across {
        Rect {
            x: lo,
            w: hi - lo,
            ..area
        }
    } else {
        Rect {
            y: lo,
            h: hi - lo,
            ..area
        }
    })
}

/// The first move of a `pull`, in points: past the touch slop of Android (8 dp).
pub const PULL_LEAD: f32 = 16.0;

/// A drag of `travel` points in `direction`, centered in `area`, that holds before it lifts as a scroll does and
/// makes its first move `PULL_LEAD` long whatever the travel. An Android list follows the finger from the first move
/// that takes it past the touch slop, and that move itself moves nothing: in ten even steps a drag lost a tenth of
/// its travel (the testbed's list and Settings, API 37 emulator: 166.1, 332.6 and 498.7 points for drags of 184.6,
/// 369.2 and 553.8). With a first move of one length every pull loses that length, so pulls of other lengths can
/// take back what some moved. It moves at a scroll's pace: at 120 ms a pull back left Settings 58.7 points from
/// where it began, and one along the testbed's row of tabs changed the page (API 37 emulator).
pub fn pull(area: Rect, direction: Direction, travel: f32) -> Gesture {
    let (dx, dy) = along(direction);
    let c = area.center();
    let at = |d: f32| Point {
        x: c.x + dx * (d - travel / 2.0),
        y: c.y + dy * (d - travel / 2.0),
    };
    let step = MOVE_MS / STEPS;
    let mut gesture = drag(
        at(PULL_LEAD.min(travel)),
        at(travel),
        STEPS - 1,
        MOVE_MS - step,
        HOLD_MS,
    );
    let path = &mut gesture.fingers[0];
    for point in path.iter_mut() {
        point.t_ms += step;
    }
    path.insert(
        0,
        TimedPoint {
            at: at(0.0),
            t_ms: 0,
        },
    );
    gesture
}

/// One tap, or `count` taps 80 ms apart, or one press that lifts after `long_ms`.
pub fn tap(at: Point, count: u32, long_ms: Option<u32>) -> Gesture {
    let up = long_ms.unwrap_or(0);
    let fingers = (0..count.max(1))
        .map(|i| {
            let t = i * (up + DOUBLE_TAP_MS);
            vec![TimedPoint { at, t_ms: t }, TimedPoint { at, t_ms: t + up }]
        })
        .collect();
    Gesture { fingers }
}

const PICK_UP_MS: u32 = 400;
const DRAG_MS: u32 = 400;
const DROP_MS: u32 = 100;
const PINCH_MS: u32 = 400;
const PINCH_STEPS: u32 = 10;
const PINCH_NEAR: f32 = 0.04;

/// Presses at `from` and holds so the app starts a drag (a list reorder, a drag and drop), moves to `to`, holds
/// there, then lifts.
pub fn press_drag(from: Point, to: Point) -> Gesture {
    let mut path: Vec<TimedPoint> = (0..PICK_UP_MS / HOLD_SAMPLE_MS)
        .map(|i| TimedPoint {
            at: from,
            t_ms: i * HOLD_SAMPLE_MS,
        })
        .collect();
    let moved = drag(from, to, STEPS, DRAG_MS, DROP_MS);
    path.extend(moved.fingers[0].iter().map(|p| TimedPoint {
        at: p.at,
        t_ms: p.t_ms + PICK_UP_MS,
    }));
    Gesture {
        fingers: vec![path],
    }
}

/// Two fingers on a horizontal line through `center`. `out` spreads them from close together to `distance` (0 to 1)
/// of the screen's shorter side apart, zooming in; otherwise they pinch from there to close together.
pub fn pinch(center: Point, screen: Rect, out: bool, distance: f32) -> Gesture {
    let side = screen.w.min(screen.h);
    let room = (center.x - screen.x)
        .min(screen.x + screen.w - center.x)
        .max(0.0);
    let near = side * PINCH_NEAR;
    let far = (side * distance.clamp(0.1, 0.9) / 2.0)
        .min((room - 4.0).max(near))
        .max(near);
    let (r0, r1) = if out { (near, far) } else { (far, near) };
    let finger = |sign: f32| -> Vec<TimedPoint> {
        (0..=PINCH_STEPS)
            .map(|i| {
                let f = i as f32 / PINCH_STEPS as f32;
                TimedPoint {
                    at: Point {
                        x: center.x + sign * (r0 + (r1 - r0) * f),
                        y: center.y,
                    },
                    t_ms: PINCH_MS * i / PINCH_STEPS,
                }
            })
            .collect()
    };
    Gesture {
        fingers: vec![finger(-1.0), finger(1.0)],
    }
}

/// Where a tap on an element whose point `at` lies in a system bar along the top goes instead (decision D851): the
/// middle of the part of `bounds` below the bar, since the bar takes a touch in it. `at` is kept when nothing of the
/// element lies below, such as a back link in the status bar.
pub fn below_top_bar(bounds: Rect, at: Point, bars: &[Rect]) -> Point {
    let end = bounds.y + bounds.h;
    bars.iter()
        .find(|b| b.y <= 0.0 && b.contains_point(at) && end > b.y + b.h)
        .map_or(at, |b| Point {
            x: at.x,
            y: (b.y + b.h + end) / 2.0,
        })
}

/// A drag that ends moving fast enough to fling the list, for crossing long distances.
pub fn fling(area: Rect, direction: Direction) -> Gesture {
    swipe(area, direction.opposite(), FLING_DISTANCE, true)
}

/// A fling's share of the container.
pub const FLING_DISTANCE: f32 = 0.8;

/// Where a tap on an element whose point `at` lies in a gesture area goes instead (decision D264): the middle of the
/// part of `bounds` outside that area, cut along the area's short side. On an API 37 emulator a tap on a row half
/// under the Home area went home. `at` is kept when it is outside every area, and `None` when nothing of the element
/// is.
pub fn tap_clear(bounds: Rect, at: Point, zones: &[Rect]) -> Option<Point> {
    let (mut top, mut bottom, mut left, mut right) =
        (bounds.y, bounds.y + bounds.h, bounds.x, bounds.x + bounds.w);
    for z in zones {
        let inside = at.x >= z.x && at.x < z.x + z.w && at.y >= z.y && at.y < z.y + z.h;
        if !inside {
            continue;
        }
        match (z.w > z.h, z.y > bounds.y, z.x > bounds.x) {
            (true, true, _) => bottom = bottom.min(z.y),
            (true, false, _) => top = top.max(z.y + z.h),
            (false, _, true) => right = right.min(z.x),
            (false, _, false) => left = left.max(z.x + z.w),
        }
    }
    if (top, bottom, left, right) == (bounds.y, bounds.y + bounds.h, bounds.x, bounds.x + bounds.w)
    {
        return Some(at);
    }
    if bottom <= top || right <= left {
        return None;
    }
    Some(Point {
        x: if left > bounds.x || right < bounds.x + bounds.w {
            (left + right) / 2.0
        } else {
            at.x
        },
        y: if top > bounds.y || bottom < bounds.y + bounds.h {
            (top + bottom) / 2.0
        } else {
            at.y
        },
    })
}

/// Whether `at`, in a gesture area `tap_clear` found no way out of, is in a strip along a side of the screen that
/// holds the whole width of `bounds`: a scroll up or down leaves the element in it (decision D976).
pub fn in_side_strip(bounds: Rect, at: Point, zones: &[Rect]) -> bool {
    zones.iter().any(|z| {
        z.h > z.w && z.contains_point(at) && bounds.x >= z.x && bounds.x + bounds.w <= z.x + z.w
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 0.0,
        y: 100.0,
        w: 400.0,
        h: 800.0,
    };

    fn path(g: &Gesture) -> &[TimedPoint] {
        &g.fingers[0]
    }

    #[test]
    fn a_pull_makes_its_first_move_the_same_length_whatever_its_travel() {
        for travel in [26.0, 300.0, 640.0] {
            let g = pull(AREA, Direction::Up, travel);
            let p = path(&g);
            assert_eq!((p[0].at.x, p[0].t_ms), (200.0, 0));
            assert!((p[0].at.y - (500.0 + travel / 2.0)).abs() < 0.01);
            assert!(
                (p[0].at.y - p[1].at.y - PULL_LEAD).abs() < 0.01 && p[1].t_ms == 25,
                "{travel}: {:?}",
                &p[..2]
            );
            assert!((p[10].at.y - (500.0 - travel / 2.0)).abs() < 0.01);
            assert_eq!(p[10].t_ms, 250);
            let last = p.last().unwrap();
            assert_eq!((last.at.y, last.t_ms), (p[10].at.y, 400));
            assert!(p.windows(2).all(|w| w[1].t_ms - w[0].t_ms <= 25));
        }
        let sideways = pull(AREA, Direction::Left, 200.0);
        let p = path(&sideways);
        assert_eq!((p[0].at.x, p[1].at.x, p[0].at.y), (300.0, 284.0, 500.0));
    }

    #[test]
    fn scrolling_down_drags_up_from_20_percent_below_the_middle_and_holds_before_the_lift() {
        let g = scroll(AREA, Direction::Down);
        let p = path(&g);
        assert_eq!(g.fingers.len(), 1);
        assert_eq!((p[0].at.x, p[0].t_ms), (200.0, 0));
        assert!((p[0].at.y - 740.0).abs() < 0.01 && (p[10].at.y - 260.0).abs() < 0.01);
        assert_eq!(p[10].t_ms, 250);
        let last = p.last().unwrap();
        assert_eq!((last.at.y, last.t_ms), (p[10].at.y, 400));
        let held: Vec<u32> = p[11..].iter().map(|t| t.t_ms).collect();
        assert!(
            held.windows(2).all(|w| w[1] - w[0] <= 25) && held[0] <= 275,
            "{held:?}"
        );
        assert!(p.windows(2).all(|w| w[1].at.y <= w[0].at.y));
        assert!(p.windows(2).all(|w| w[1].t_ms >= w[0].t_ms));
    }

    #[test]
    fn a_drag_and_drop_holds_before_it_moves_and_after_it_arrives() {
        let g = press_drag(Point { x: 50.0, y: 200.0 }, Point { x: 300.0, y: 600.0 });
        let p = path(&g);
        assert_eq!(g.fingers.len(), 1);
        let first_move = p.iter().find(|t| t.at != p[0].at).unwrap();
        assert!(first_move.t_ms >= 400, "{first_move:?}");
        assert!(p[..16].iter().all(|t| t.at == p[0].at));
        let last = p.last().unwrap();
        assert_eq!((last.at.x, last.at.y), (300.0, 600.0));
        assert!(last.t_ms >= 400 + 400 + 100);
        assert!(p.windows(2).all(|w| w[1].t_ms >= w[0].t_ms));
    }

    #[test]
    fn a_pinch_out_spreads_two_fingers_apart_and_a_pinch_in_closes_them() {
        let screen = Rect {
            x: 0.0,
            y: 0.0,
            w: 400.0,
            h: 800.0,
        };
        let c = Point { x: 200.0, y: 400.0 };
        let out = pinch(c, screen, true, 0.5);
        assert_eq!(out.fingers.len(), 2);
        let gap = |g: &Gesture, i: usize| g.fingers[1][i].at.x - g.fingers[0][i].at.x;
        assert!(gap(&out, 0) < 40.0 && (gap(&out, 10) - 200.0).abs() < 0.01);
        let inn = pinch(c, screen, false, 0.5);
        assert!((gap(&inn, 0) - 200.0).abs() < 0.01 && gap(&inn, 10) < 40.0);
        assert!(out.fingers[0].iter().all(|t| t.at.y == 400.0));
        let edge = pinch(Point { x: 20.0, y: 400.0 }, screen, true, 0.9);
        assert!(edge.fingers[0].iter().all(|t| t.at.x >= 0.0));
    }

    #[test]
    fn a_fast_swipe_lifts_while_moving_at_over_a_thousand_points_a_second() {
        let g = swipe(AREA, Direction::Left, 0.5, true);
        let p = path(&g);
        let n = p.len();
        assert!(
            p.windows(2).all(|w| w[1].at.x < w[0].at.x),
            "monotonic left"
        );
        let last =
            (p[n - 2].at.x - p[n - 1].at.x) / ((p[n - 1].t_ms - p[n - 2].t_ms) as f32 / 1000.0);
        assert!(last > 1000.0, "{last}");
    }

    #[test]
    fn a_swipe_from_a_point_starts_exactly_there() {
        let g = swipe_from(Point { x: 50.0, y: 600.0 }, AREA, Direction::Up, 0.5, false);
        assert_eq!((path(&g)[0].at.x, path(&g)[0].at.y), (50.0, 600.0));
        assert!((path(&g)[10].at.y - 200.0).abs() < 0.01);
    }

    #[test]
    fn swipe_distance_is_a_share_of_the_container_along_the_axis() {
        let g = swipe(AREA, Direction::Up, 0.5, false);
        let p = path(&g);
        assert!((p[0].at.y - p[10].at.y - 400.0).abs() < 0.01);
        let g = swipe(AREA, Direction::Right, 0.5, false);
        assert!((path(&g)[10].at.x - path(&g)[0].at.x - 200.0).abs() < 0.01);
    }

    #[test]
    fn a_double_tap_is_two_fingers_80_ms_apart_that_never_overlap() {
        let g = tap(Point { x: 10.0, y: 20.0 }, 2, None);
        assert_eq!(g.fingers.len(), 2);
        assert_eq!(g.fingers[0].first().unwrap().t_ms, 0);
        assert_eq!(g.fingers[0].last().unwrap().t_ms, 0);
        assert_eq!(g.fingers[1].first().unwrap().t_ms, 80);
        assert_eq!(g.fingers[1].last().unwrap().t_ms, 80);
    }

    #[test]
    fn a_long_press_lifts_after_the_requested_time() {
        let g = tap(Point { x: 10.0, y: 20.0 }, 1, Some(800));
        let p = path(&g);
        assert_eq!((p[0].t_ms, p.last().unwrap().t_ms), (0, 800));
        assert_eq!(p[0].at, p.last().unwrap().at);
    }

    #[test]
    fn a_tap_whose_point_is_in_a_back_area_or_the_shade_goes_to_the_part_of_the_element_outside_it()
    {
        let back = Rect {
            x: 0.0,
            y: 0.0,
            w: 30.0,
            h: 800.0,
        };
        let shade = Rect {
            x: 0.0,
            y: 0.0,
            w: 360.0,
            h: 66.0,
        };
        let narrow = Rect {
            x: 0.0,
            y: 300.0,
            w: 50.0,
            h: 40.0,
        };
        assert_eq!(
            tap_clear(narrow, narrow.center(), &[back]),
            Some(Point { x: 40.0, y: 320.0 })
        );
        let under_shade = Rect {
            x: 100.0,
            y: 40.0,
            w: 80.0,
            h: 40.0,
        };
        assert_eq!(
            tap_clear(under_shade, under_shade.center(), &[shade]),
            Some(Point { x: 140.0, y: 73.0 })
        );
        let clear = Rect {
            x: 100.0,
            y: 300.0,
            w: 80.0,
            h: 40.0,
        };
        assert_eq!(
            tap_clear(clear, clear.center(), &[back, shade]),
            Some(clear.center())
        );
        let covered = Rect {
            x: 0.0,
            y: 300.0,
            w: 24.0,
            h: 40.0,
        };
        assert_eq!(tap_clear(covered, covered.center(), &[back]), None);
    }

    #[test]
    fn a_drag_inside_an_element_at_an_edge_keeps_out_of_the_gesture_areas_and_one_that_touches_none_is_as_before()
     {
        let back = [
            Rect {
                x: 0.0,
                y: 0.0,
                w: 30.0,
                h: 923.0,
            },
            Rect {
                x: 381.0,
                y: 0.0,
                w: 30.0,
                h: 923.0,
            },
        ];
        let home = Rect {
            x: 0.0,
            y: 891.0,
            w: 411.0,
            h: 32.0,
        };
        let strip = Rect {
            x: 211.0,
            y: 300.0,
            w: 200.0,
            h: 48.0,
        };
        assert_eq!(
            clear_of(strip, Direction::Right, &back, 0.1),
            Some(Rect { w: 170.0, ..strip })
        );
        let tabs = Rect {
            x: 0.0,
            y: 54.0,
            w: 411.0,
            h: 48.0,
        };
        assert_eq!(
            clear_of(tabs, Direction::Left, &back, 0.1),
            Some(tabs),
            "a pull keeps 41 points from each end, already clear of 30-point areas"
        );
        assert_eq!(
            clear_of(tabs, Direction::Left, &back, 0.05),
            Some(Rect {
                x: 30.0,
                w: 351.0,
                ..tabs
            }),
            "a drag that keeps 20 points from each end is moved in"
        );
        let sheet = Rect {
            x: 0.0,
            y: 673.0,
            w: 411.0,
            h: 250.0,
        };
        assert_eq!(
            clear_of(sheet, Direction::Down, &[back[0], back[1], home], 0.1),
            Some(Rect { h: 218.0, ..sheet }),
            "a vertical drag runs down the middle, clear of the sides"
        );
        let middle = Rect {
            x: 40.0,
            y: 200.0,
            w: 331.0,
            h: 400.0,
        };
        assert_eq!(
            clear_of(middle, Direction::Down, &[back[0], back[1], home], 0.1),
            Some(middle)
        );
        assert_eq!(clear_of(middle, Direction::Right, &back, 0.1), Some(middle));
        let rail = Rect {
            x: 0.0,
            y: 100.0,
            w: 60.0,
            h: 48.0,
        };
        assert_eq!(
            clear_of(rail, Direction::Right, &back, 0.1),
            None,
            "30 points is too short a drag"
        );
        let chip = Rect {
            x: 100.0,
            y: 100.0,
            w: 20.0,
            h: 20.0,
        };
        assert_eq!(
            clear_of(chip, Direction::Right, &back, 0.1),
            Some(chip),
            "an element no area touches drags as it did, however short"
        );
        assert_eq!(clear_of(rail, Direction::Right, &[], 0.1), Some(rail));
        let shade = Rect {
            x: 0.0,
            y: 0.0,
            w: 411.0,
            h: 66.0,
        };
        let high_tabs = Rect { y: 24.0, ..tabs };
        assert_eq!(
            clear_of(high_tabs, Direction::Right, &[shade], 0.1),
            Some(high_tabs),
            "the shade takes a drag down, not one sideways"
        );
        let column = Rect {
            x: 0.0,
            y: 100.0,
            w: 30.0,
            h: 600.0,
        };
        assert_eq!(clear_of(column, Direction::Down, &back, 0.1), Some(column));
    }
}
