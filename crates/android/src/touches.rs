//! A person's touches, read from the device's own input devices with `getevent` as the shell user (decision D230).
//! `input tap` and the agent's own injected touches never reach this stream: only the touchscreen's events do (on
//! the emulator, the console's `event mouse`, which is how its window's mouse arrives). Both multi-touch protocols
//! of the kernel's `multi-touch-protocol.rst` are read (D256): B, whose fingers are slots and whose lift is a
//! tracking id of -1 (the emulator), and A, whose every frame lists the fingers down as blocks each closed by
//! `SYN_MT_REPORT`, and whose lift is a frame with none (the Honor X8's `input_mt_wrapper`).

use std::collections::HashMap;

use phonedriver_core::device::Touch;
use phonedriver_core::geometry::Point;

const EV_SYN: u16 = 0;
const EV_ABS: u16 = 3;
const SYN_REPORT: u16 = 0;
const SYN_MT_REPORT: u16 = 2;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;

/// The command that streams every input device's events with their times.
pub const STREAM: &str = "getevent -t";
/// The command that lists the input devices and their ranges.
pub const LIST: &str = "getevent -p";

#[derive(Debug, Clone, Copy, PartialEq)]
struct Range {
    min: i64,
    max: i64,
    /// The value the listing gave: evdev sends an axis only when it changes, so a first touch where the finger last
    /// was sends no position. The kernel keeps a slotted screen's positions per slot and lists 0 for them whatever
    /// they are, so on such a screen 0 is no position.
    now: i64,
}

impl Range {
    fn share(self, v: i64) -> f32 {
        ((v - self.min) as f32 / (self.max - self.min).max(1) as f32).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Screen {
    x: Range,
    y: Range,
    /// Protocol B: the device reports `ABS_MT_SLOT`.
    slots: bool,
}

/// The touchscreens in a `getevent -p` listing: each device that reports multi-touch positions, with their ranges;
/// and whether a device reports single-touch positions only.
fn screens(listing: &str) -> (HashMap<String, Screen>, bool) {
    let mut found = HashMap::new();
    let mut single = false;
    let mut device: Option<String> = None;
    let mut axes: HashMap<u16, Range> = HashMap::new();
    let mut close = |device: &Option<String>, axes: &HashMap<u16, Range>| {
        let has = |code| axes.contains_key(&code);
        match (
            device,
            axes.get(&ABS_MT_POSITION_X),
            axes.get(&ABS_MT_POSITION_Y),
        ) {
            (Some(d), Some(x), Some(y)) => {
                found.insert(
                    d.clone(),
                    Screen {
                        x: *x,
                        y: *y,
                        slots: has(ABS_MT_SLOT),
                    },
                );
            }
            _ => single |= has(ABS_X) && has(ABS_Y),
        }
    };
    for line in listing.lines() {
        if let Some(rest) = line.strip_prefix("add device ") {
            close(&device, &axes);
            axes.clear();
            device = rest
                .split_once(": ")
                .map(|(_, path)| path.trim().to_string());
            continue;
        }
        let Some((head, tail)) = line.split_once(": value") else {
            continue;
        };
        let code = head
            .rsplit([' ', ':'])
            .find(|w| !w.is_empty())
            .and_then(|w| u16::from_str_radix(w, 16).ok());
        let field = |name: &str| {
            tail.split(',')
                .find_map(|part| part.trim().strip_prefix(name)?.trim().parse::<i64>().ok())
        };
        let now = tail
            .split(',')
            .next()
            .and_then(|v| v.trim().parse::<i64>().ok());
        if let (Some(code), Some(min), Some(max), Some(now)) =
            (code, field("min"), field("max"), now)
        {
            axes.insert(code, Range { min, max, now });
        }
    }
    close(&device, &axes);
    (found, single)
}

/// Why a device with touch positions gives no touch to read, said before watching starts.
pub const SINGLE_TOUCH: &str = "this device's touchscreen sends single-touch positions (`ABS_X`, `ABS_Y` and `BTN_TOUCH`, no `ABS_MT_POSITION_X`), which teach does not read; teach it from the live page's takeover";

/// Said for a touch whose position the stream never sent.
pub const NO_PLACE: &str = "the first touch here repeats the place of one made before the watching began, so the screen sent no position for it";

/// Said once when a touchscreen has sent events for this long with no touch read from them.
const UNREAD_AFTER: f64 = 3.0;
pub const UNREAD: &str = "teach could read none of this panel's touches in 3 s (end with Enter, then teach from the live page's takeover)";

/// One touchscreen's fingers, followed through its events, turned into `Touch`es in points.
pub struct Reader {
    screens: HashMap<String, Screen>,
    single: bool,
    size: (f32, f32),
    slot: usize,
    /// Where each slot's finger is, kept after it lifts: the next touch in that slot sends only what changed.
    places: HashMap<usize, (Option<i64>, Option<i64>)>,
    fingers: std::collections::BTreeSet<usize>,
    /// The fingers down now began where no position was sent for them.
    lost: bool,
    /// Protocol A: the block being read, and the fingers of the frame so far.
    block: (Option<i64>, Option<i64>),
    frame: Vec<(i64, i64)>,
    down: Option<Down>,
    /// When the first frame came while no touch had begun yet.
    unread_since: Option<f64>,
    read_one: bool,
}

struct Down {
    from: Point,
    to: Point,
    at: f64,
    most: u8,
}

impl Reader {
    /// `size` is the screen upright, in points.
    pub fn new(listing: &str, size: (f32, f32)) -> Reader {
        let (screens, single) = screens(listing);
        Reader {
            screens,
            single,
            size,
            slot: 0,
            places: HashMap::new(),
            fingers: std::collections::BTreeSet::new(),
            lost: false,
            block: (None, None),
            frame: Vec::new(),
            down: None,
            unread_since: None,
            read_one: false,
        }
    }

    /// Why no touch can be read from this device, when none can.
    pub fn unreadable(&self) -> Option<&'static str> {
        match (self.screens.is_empty(), self.single) {
            (false, _) => None,
            (true, true) => Some(SINGLE_TOUCH),
            (true, false) => Some(
                "the shell user can read no touchscreen on this device (`getevent -p` lists none with touch positions)",
            ),
        }
    }

    /// Reads one line of `getevent -t` (`[   52863.998204] /dev/input/event2: 0003 0035 00003fff`), and says the
    /// touch it finishes or begins.
    pub fn line(&mut self, line: &str) -> Option<Touch> {
        let (time, rest) = line.trim().strip_prefix('[')?.split_once(']')?;
        let at: f64 = time.trim().parse().ok()?;
        let (device, codes) = rest.trim().split_once(": ")?;
        let screen = *self.screens.get(device.trim())?;
        let (x, y) = (screen.x, screen.y);
        let mut words = codes.split_whitespace();
        let kind = u16::from_str_radix(words.next()?, 16).ok()?;
        let code = u16::from_str_radix(words.next()?, 16).ok()?;
        let value = u32::from_str_radix(words.next()?, 16).ok()? as i32 as i64;
        if (kind, code) == (EV_SYN, SYN_REPORT) {
            return self.frame(at, screen);
        }
        if !screen.slots {
            match (kind, code) {
                (EV_ABS, ABS_MT_POSITION_X) => self.block.0 = Some(value),
                (EV_ABS, ABS_MT_POSITION_Y) => self.block.1 = Some(value),
                (EV_SYN, SYN_MT_REPORT) => {
                    if let (Some(px), Some(py)) = std::mem::take(&mut self.block) {
                        self.frame.push((px, py));
                    }
                }
                _ => {}
            }
            return None;
        }
        let known = |v: i64| (v != 0).then_some(v);
        let place = self
            .places
            .entry(self.slot)
            .or_insert((known(x.now), known(y.now)));
        match (kind, code) {
            (EV_ABS, ABS_MT_SLOT) => self.slot = value.max(0) as usize,
            (EV_ABS, ABS_MT_TRACKING_ID) if value < 0 => {
                self.fingers.remove(&self.slot);
            }
            (EV_ABS, ABS_MT_TRACKING_ID) => {
                self.fingers.insert(self.slot);
            }
            (EV_ABS, ABS_MT_POSITION_X) => place.0 = Some(value),
            (EV_ABS, ABS_MT_POSITION_Y) => place.1 = Some(value),
            _ => {}
        }
        None
    }

    /// The end of one frame of events: where the first finger is and how many are down.
    fn frame(&mut self, at: f64, screen: Screen) -> Option<Touch> {
        let (first, count) = if screen.slots {
            let first = self.fingers.first().and_then(|slot| self.places.get(slot));
            let first = first.and_then(|&(x, y)| x.zip(y));
            let count = self.fingers.len();
            if self.lost || (count > 0 && first.is_none() && self.down.is_none()) {
                let began = !self.lost;
                self.lost = count > 0;
                self.read_one = true;
                return began.then_some(Touch::Unplaced { why: NO_PLACE });
            }
            (first, count)
        } else {
            let frame = std::mem::take(&mut self.frame);
            (frame.first().copied(), frame.len())
        };
        let point = first.map(|(px, py)| Point {
            x: screen.x.share(px) * self.size.0,
            y: screen.y.share(py) * self.size.1,
        });
        let touch = self.report(at, point, count as u8);
        if touch.is_some() {
            self.read_one = true;
        }
        touch.or_else(|| self.unread(at))
    }

    fn unread(&mut self, at: f64) -> Option<Touch> {
        if self.read_one {
            return None;
        }
        let since = *self.unread_since.get_or_insert(at);
        if at - since < UNREAD_AFTER {
            return None;
        }
        self.read_one = true;
        Some(Touch::Unplaced { why: UNREAD })
    }

    fn report(&mut self, at: f64, point: Option<Point>, count: u8) -> Option<Touch> {
        match (&mut self.down, point) {
            (None, Some(p)) => {
                self.down = Some(Down {
                    from: p,
                    to: p,
                    at,
                    most: count,
                });
                Some(Touch::Down { at: p })
            }
            (Some(d), Some(p)) => {
                d.to = p;
                d.most = d.most.max(count);
                None
            }
            (Some(_), None) if count == 0 => {
                let d = self.down.take()?;
                Some(Touch::Up {
                    from: d.from,
                    to: d.to,
                    ms: ((at - d.at) * 1000.0).max(0.0) as u32,
                    fingers: d.most,
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = "add device 11: /dev/input/event2
  name:     \"virtio_input_multi_touch_1\"
  events:
    KEY (0001): 0141  014b
    ABS (0003): 0000  : value 0, min 0, max 32767, fuzz 0, flat 0, resolution 0
                0001  : value 0, min 0, max 32767, fuzz 0, flat 0, resolution 0
                002f  : value 0, min 0, max 10, fuzz 0, flat 0, resolution 0
                0035  : value 0, min 0, max 32767, fuzz 0, flat 0, resolution 0
                0036  : value 0, min 0, max 32767, fuzz 0, flat 0, resolution 0
                0039  : value 0, min 0, max 65535, fuzz 0, flat 0, resolution 0
add device 12: /dev/input/event1
  name:     \"AT Translated Set 2 keyboard\"
  events:
    KEY (0001): 0001  0002
";

    fn read(lines: &str) -> Vec<Touch> {
        let mut r = Reader::new(LISTING, (411.4, 923.4));
        lines.lines().filter_map(|l| r.line(l)).collect()
    }

    #[test]
    fn the_listing_names_the_touchscreen_and_its_ranges() {
        let (s, single) = screens(LISTING);
        assert_eq!((s.len(), single), (1, false));
        let full = Range {
            min: 0,
            max: 32767,
            now: 0,
        };
        assert_eq!(
            s["/dev/input/event2"],
            Screen {
                x: full,
                y: full,
                slots: true
            }
        );
        let (honor, _) = screens(HONOR_LISTING);
        assert!(!honor["/dev/input/event5"].slots);
    }

    #[test]
    fn a_console_tap_on_the_emulator_is_a_down_and_an_up_at_one_place() {
        let got = read(
            "[   52863.998204] /dev/input/event2: 0003 0039 00000000
[   52863.998204] /dev/input/event2: 0003 0035 00003fff
[   52863.998204] /dev/input/event2: 0003 0036 00003f5d
[   52863.998204] /dev/input/event2: 0003 003a 00000400
[   52863.998204] /dev/input/event2: 0000 0000 00000000
[   52864.023200] /dev/input/event2: 0003 003a 00000000
[   52864.023200] /dev/input/event2: 0003 0039 ffffffff
[   52864.023200] /dev/input/event2: 0000 0000 00000000",
        );
        let Touch::Down { at } = got[0] else {
            panic!("{got:?}")
        };
        assert!(
            (at.x - 205.7).abs() < 0.2 && (at.y - 457.1).abs() < 0.2,
            "{at:?}"
        );
        assert_eq!(
            got[1],
            Touch::Up {
                from: at,
                to: at,
                ms: 24,
                fingers: 1
            }
        );
    }

    #[test]
    fn a_touch_where_the_last_one_was_sends_no_position_and_is_still_read_there() {
        let got = read(
            "[   2455.073826] /dev/input/event2: 0003 0039 00000000
[   2455.073826] /dev/input/event2: 0003 0035 00007683
[   2455.073826] /dev/input/event2: 0003 0036 00007972
[   2455.073826] /dev/input/event2: 0000 0000 00000000
[   2455.224723] /dev/input/event2: 0003 0039 ffffffff
[   2455.224723] /dev/input/event2: 0000 0000 00000000
[   2458.313893] /dev/input/event2: 0003 0039 00000000
[   2458.313893] /dev/input/event2: 0003 0036 00003972
[   2458.313893] /dev/input/event2: 0000 0000 00000000
[   2458.467269] /dev/input/event2: 0003 0039 ffffffff
[   2458.467269] /dev/input/event2: 0000 0000 00000000",
        );
        assert_eq!(got.len(), 4, "{got:?}");
        let (Touch::Down { at: first }, Touch::Down { at: second }) = (got[0], got[2]) else {
            panic!("{got:?}")
        };
        assert_eq!(first.x, second.x);
        assert!(second.y < first.y, "{got:?}");
    }

    #[test]
    fn a_first_touch_where_the_finger_was_before_the_reading_began_is_read_there() {
        let mut r = Reader::new(
            &LISTING.replace("0035  : value 0,", "0035  : value 16383,"),
            (411.4, 923.4),
        );
        let got: Vec<Touch> = "[   1.0] /dev/input/event2: 0003 0039 00000005
[   1.0] /dev/input/event2: 0003 0036 00003fff
[   1.0] /dev/input/event2: 0000 0000 00000000"
            .lines()
            .filter_map(|l| r.line(l))
            .collect();
        let [Touch::Down { at }] = got[..] else {
            panic!("{got:?}")
        };
        assert!((at.x - 205.7).abs() < 0.2, "{at:?}");
    }

    /// A slotted touchscreen's listing says 0 for its positions whatever the slots hold, and evdev sends an axis only
    /// when it changes: a first touch in the same column as the last one before the reading sends no X, and a console
    /// mouse on the same pixel sends neither.
    #[test]
    fn a_first_touch_whose_position_was_not_sent_is_not_placed_at_the_screens_edge() {
        let got = read(
            "[   1.000] /dev/input/event2: 0003 0039 00000005
[   1.000] /dev/input/event2: 0003 0036 00003fff
[   1.000] /dev/input/event2: 0000 0000 00000000
[   1.050] /dev/input/event2: 0003 0036 00003ff0
[   1.050] /dev/input/event2: 0000 0000 00000000
[   1.100] /dev/input/event2: 0003 0039 ffffffff
[   1.100] /dev/input/event2: 0000 0000 00000000
[   2.000] /dev/input/event2: 0003 0039 00000006
[   2.000] /dev/input/event2: 0003 0035 00003fff
[   2.000] /dev/input/event2: 0000 0000 00000000
[   2.100] /dev/input/event2: 0003 0039 ffffffff
[   2.100] /dev/input/event2: 0000 0000 00000000",
        );
        let [
            Touch::Unplaced { why },
            Touch::Down { at },
            Touch::Up { from, .. },
        ] = got[..]
        else {
            panic!("{got:?}")
        };
        assert_eq!(why, NO_PLACE);
        assert!(
            (at.x - 205.7).abs() < 0.2 && (at.y - 461.5).abs() < 0.5,
            "{at:?}"
        );
        assert_eq!(from, at);
    }

    #[test]
    fn a_drag_ends_where_the_finger_left_and_a_second_finger_is_counted() {
        let got = read(
            "[   1.000] /dev/input/event2: 0003 0039 00000001
[   1.000] /dev/input/event2: 0003 0035 00000000
[   1.000] /dev/input/event2: 0003 0036 00007fff
[   1.000] /dev/input/event2: 0000 0000 00000000
[   1.100] /dev/input/event2: 0003 002f 00000001
[   1.100] /dev/input/event2: 0003 0039 00000002
[   1.100] /dev/input/event2: 0003 0035 00007fff
[   1.100] /dev/input/event2: 0003 0036 00007fff
[   1.100] /dev/input/event2: 0003 002f 00000000
[   1.100] /dev/input/event2: 0003 0036 00000000
[   1.100] /dev/input/event2: 0000 0000 00000000
[   1.300] /dev/input/event2: 0003 0039 ffffffff
[   1.300] /dev/input/event2: 0003 002f 00000001
[   1.300] /dev/input/event2: 0003 0039 ffffffff
[   1.300] /dev/input/event2: 0000 0000 00000000
[   1.400] /dev/input/event1: 0001 0002 00000001",
        );
        assert_eq!(got.len(), 2, "{got:?}");
        let Touch::Up {
            from,
            to,
            ms,
            fingers,
        } = got[1]
        else {
            panic!("{got:?}")
        };
        assert_eq!((from.x, from.y.round()), (0.0, 923.0));
        assert_eq!((to.x, to.y), (0.0, 0.0));
        assert_eq!((ms, fingers), (300, 2));
    }

    const HONOR_LISTING: &str = include_str!("../tests/fixtures/honor_x8_getevent_p.txt");

    /// The Honor X8 (TFY-LX2, Android 13), 1080x2388 px at density 3: the owner's first six touches of a recording
    /// of `getevent -lt /dev/input/event5`, written as `getevent -t` prints them.
    #[test]
    fn the_honor_x8s_protocol_a_touches_are_read_where_the_testbed_saw_them() {
        let mut r = Reader::new(HONOR_LISTING, (360.0, 796.0));
        let got: Vec<Touch> = include_str!("../tests/fixtures/honor_x8_touches.txt")
            .lines()
            .filter_map(|l| r.line(l))
            .collect();
        let ups: Vec<(Point, Point, u32, u8)> = got
            .iter()
            .filter_map(|t| match *t {
                Touch::Up {
                    from,
                    to,
                    ms,
                    fingers,
                } => Some((from, to, ms, fingers)),
                _ => None,
            })
            .collect();
        assert_eq!(got.len(), 12, "{got:?}");
        assert_eq!(
            ups.iter().map(|u| (u.2, u.3)).collect::<Vec<_>>(),
            [(364, 2), (51, 1), (45, 1), (64, 1), (60, 1), (129, 1)]
        );
        let near = |p: Point, x: f32, y: f32| (p.x - x).abs() < 1.0 && (p.y - y).abs() < 1.0;
        assert!(near(ups[2].0, 216.0, 183.3), "b2 at {:?}", ups[2].0);
        assert!(near(ups[3].0, 134.7, 274.0), "b5 at {:?}", ups[3].0);
        assert!(near(ups[1].0, 47.0, 59.4), "the Taps tab at {:?}", ups[1].0);
        assert!(
            near(ups[4].0, 135.1, 41.4),
            "the Text tab at {:?}",
            ups[4].0
        );
        assert!(
            near(ups[5].0, 233.2, 623.6) && near(ups[5].1, 272.6, 363.1),
            "the swipe {ups:?}"
        );
    }

    const PROTOCOL_A: &str = "add device 1: /dev/input/event5
  name:     \"a protocol A panel\"
  events:
    ABS (0003): 0035  : value 0, min 0, max 1079, fuzz 0, flat 0, resolution 0
                0036  : value 0, min 0, max 2387, fuzz 0, flat 0, resolution 0
";

    fn read_a(lines: &str) -> Vec<Touch> {
        let mut r = Reader::new(PROTOCOL_A, (360.0, 796.0));
        lines.lines().filter_map(|l| r.line(l)).collect()
    }

    /// Written from the kernel's `multi-touch-protocol.rst`, protocol A: two blocks in one frame are two fingers.
    #[test]
    fn two_fingers_in_one_protocol_a_frame_are_counted() {
        let got = read_a(
            "[   1.000] /dev/input/event5: 0003 0035 00000100
[   1.000] /dev/input/event5: 0003 0036 00000200
[   1.000] /dev/input/event5: 0000 0002 00000000
[   1.000] /dev/input/event5: 0000 0000 00000000
[   1.050] /dev/input/event5: 0003 0035 00000100
[   1.050] /dev/input/event5: 0003 0036 00000200
[   1.050] /dev/input/event5: 0000 0002 00000000
[   1.050] /dev/input/event5: 0003 0035 00000300
[   1.050] /dev/input/event5: 0003 0036 00000400
[   1.050] /dev/input/event5: 0000 0002 00000000
[   1.050] /dev/input/event5: 0000 0000 00000000
[   1.100] /dev/input/event5: 0000 0002 00000000
[   1.100] /dev/input/event5: 0000 0000 00000000",
        );
        let [Touch::Down { .. }, Touch::Up { ms, fingers, .. }] = got[..] else {
            panic!("{got:?}")
        };
        assert_eq!((ms, fingers), (100, 2));
    }

    /// A protocol A panel need not send tracking ids; this one sends none, and lifts with a bare `SYN_REPORT`.
    #[test]
    fn a_protocol_a_panel_with_no_tracking_id_is_read() {
        let got = read_a(
            "[   2.000] /dev/input/event5: 0003 0035 0000021b
[   2.000] /dev/input/event5: 0003 0036 0000047a
[   2.000] /dev/input/event5: 0000 0002 00000000
[   2.000] /dev/input/event5: 0000 0000 00000000
[   2.040] /dev/input/event5: 0000 0000 00000000",
        );
        let [
            Touch::Down { at },
            Touch::Up {
                from, ms, fingers, ..
            },
        ] = got[..]
        else {
            panic!("{got:?}")
        };
        assert_eq!((from, ms, fingers), (at, 40, 1));
        assert!(
            (at.x - 180.0).abs() < 0.5 && (at.y - 382.2).abs() < 0.5,
            "{at:?}"
        );
    }

    #[test]
    fn a_single_touch_panel_is_refused_by_what_it_sends() {
        let listing = "add device 3: /dev/input/event3
  name:     \"single-touch panel\"
  events:
    KEY (0001): 014a
    ABS (0003): 0000  : value 0, min 0, max 4095, fuzz 0, flat 0, resolution 0
                0001  : value 0, min 0, max 4095, fuzz 0, flat 0, resolution 0
";
        assert_eq!(
            Reader::new(listing, (360.0, 796.0)).unreadable(),
            Some(SINGLE_TOUCH)
        );
        assert_eq!(Reader::new(LISTING, (411.4, 923.4)).unreadable(), None);
        assert!(Reader::new("", (1.0, 1.0)).unreadable().is_some());
    }

    #[test]
    fn events_that_make_no_touch_for_3_s_are_said_once() {
        let frames: String = (0..40)
            .map(|i| {
                let t = 1.0 + f64::from(i) * 0.1;
                format!(
                    "[   {t:.3}] /dev/input/event2: 0003 0035 00000100\n[   {t:.3}] /dev/input/event2: 0000 0000 00000000\n"
                )
            })
            .collect();
        assert_eq!(read(&frames), [Touch::Unplaced { why: UNREAD }]);
    }

    #[test]
    fn a_first_touch_held_still_for_4_s_is_not_called_unread() {
        let mut frames = String::from(
            "[   1.000] /dev/input/event2: 0003 0039 00000001\n[   1.000] /dev/input/event2: 0003 0035 00000100\n[   1.000] /dev/input/event2: 0003 0036 00000100\n",
        );
        for i in 0..40 {
            let t = 1.0 + f64::from(i) * 0.1;
            frames.push_str(&format!(
                "[   {t:.3}] /dev/input/event2: 0003 003a 00000400\n[   {t:.3}] /dev/input/event2: 0000 0000 00000000\n"
            ));
        }
        frames.push_str(
            "[   5.100] /dev/input/event2: 0003 0039 ffffffff\n[   5.100] /dev/input/event2: 0000 0000 00000000\n",
        );
        let got = read(&frames);
        assert!(
            matches!(got[..], [Touch::Down { .. }, Touch::Up { ms: 4100, .. }]),
            "{got:?}"
        );
    }
}
