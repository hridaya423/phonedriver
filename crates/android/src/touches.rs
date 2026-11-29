//! A person's touches, read from the device's own input devices with `getevent` as the shell user (decision D230).
//! `input tap` and the agent's own injected touches never reach this stream: only the touchscreen's events do (on
//! the emulator, the console's `event mouse`, which is how its window's mouse arrives).

use std::collections::HashMap;

use phonedriver_core::device::Touch;
use phonedriver_core::geometry::Point;

const EV_SYN: u16 = 0;
const EV_ABS: u16 = 3;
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
    /// The value when the listing was made: evdev sends an axis only when it changes, so a first touch where the
    /// finger last was sends no position.
    now: i64,
}

impl Range {
    fn share(self, v: i64) -> f32 {
        ((v - self.min) as f32 / (self.max - self.min).max(1) as f32).clamp(0.0, 1.0)
    }
}

/// The touchscreens in a `getevent -p` listing: each device that reports multi-touch positions, with their ranges.
fn screens(listing: &str) -> HashMap<String, (Range, Range)> {
    let mut found = HashMap::new();
    let mut device: Option<String> = None;
    let mut axes: HashMap<u16, Range> = HashMap::new();
    let mut close = |device: &Option<String>, axes: &HashMap<u16, Range>| {
        if let (Some(d), Some(x), Some(y)) = (
            device,
            axes.get(&ABS_MT_POSITION_X),
            axes.get(&ABS_MT_POSITION_Y),
        ) {
            found.insert(d.clone(), (*x, *y));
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
            .rsplit(|c: char| c == ' ' || c == ':')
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
    found
}

/// One touchscreen's fingers, followed through its events, turned into `Touch`es in points.
pub struct Reader {
    screens: HashMap<String, (Range, Range)>,
    size: (f32, f32),
    slot: usize,
    /// Where each slot's finger is, kept after it lifts: the next touch in that slot sends only what changed.
    places: HashMap<usize, (i64, i64)>,
    fingers: std::collections::BTreeSet<usize>,
    down: Option<Down>,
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
        Reader {
            screens: screens(listing),
            size,
            slot: 0,
            places: HashMap::new(),
            fingers: std::collections::BTreeSet::new(),
            down: None,
        }
    }

    pub fn has_a_screen(&self) -> bool {
        !self.screens.is_empty()
    }

    /// Reads one line of `getevent -t` (`[   52863.998204] /dev/input/event2: 0003 0035 00003fff`), and says the
    /// touch it finishes or begins.
    pub fn line(&mut self, line: &str) -> Option<Touch> {
        let (time, rest) = line.trim().strip_prefix('[')?.split_once(']')?;
        let at: f64 = time.trim().parse().ok()?;
        let (device, codes) = rest.trim().split_once(": ")?;
        let (x, y) = *self.screens.get(device.trim())?;
        let mut words = codes.split_whitespace();
        let kind = u16::from_str_radix(words.next()?, 16).ok()?;
        let code = u16::from_str_radix(words.next()?, 16).ok()?;
        let value = u32::from_str_radix(words.next()?, 16).ok()? as i32 as i64;
        let place = self.places.entry(self.slot).or_insert((x.now, y.now));
        match (kind, code) {
            (EV_ABS, ABS_MT_SLOT) => self.slot = value.max(0) as usize,
            (EV_ABS, ABS_MT_TRACKING_ID) if value < 0 => {
                self.fingers.remove(&self.slot);
            }
            (EV_ABS, ABS_MT_TRACKING_ID) => {
                self.fingers.insert(self.slot);
            }
            (EV_ABS, ABS_MT_POSITION_X) => place.0 = value,
            (EV_ABS, ABS_MT_POSITION_Y) => place.1 = value,
            (EV_SYN, 0) => return self.report(at, x, y),
            _ => {}
        }
        None
    }

    fn report(&mut self, at: f64, x: Range, y: Range) -> Option<Touch> {
        let first = self.fingers.first().and_then(|slot| self.places.get(slot));
        let point = first.map(|&(px, py)| Point {
            x: x.share(px) * self.size.0,
            y: y.share(py) * self.size.1,
        });
        let count = self.fingers.len() as u8;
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
        let s = screens(LISTING);
        assert_eq!(s.len(), 1);
        let full = Range {
            min: 0,
            max: 32767,
            now: 0,
        };
        assert_eq!(s["/dev/input/event2"], (full, full));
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
}
