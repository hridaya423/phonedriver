//! Gestures and keys as HID input for the CoreDevice tier (architecture 7.2).

use idevice::core_device::TouchscreenContact;
use phonedriver_core::device::{Gesture, Key, LONG_ERASE};
use phonedriver_core::geometry::Point;

use crate::display::Display;

/// Time between touch reports while a finger moves (120 Hz).
pub const TICK_MS: u32 = 8;
/// A finger that stops before it lifts creeps this many points either way at each report. The phone's list flung 23
/// rows after a 488-point drag that held still for 150 ms (the app saw no touch samples in the hold, so its velocity
/// was the drag's); with the creep it moved 7 to 8 rows, as far as the finger.
const CREEP: f32 = 0.5;
/// A tap has no duration of its own; the finger stays down this long.
pub const TAP_HOLD_MS: u32 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub at_ms: u32,
    pub contacts: Vec<TouchscreenContact>,
}

fn position_at(path: &[phonedriver_core::device::TimedPoint], t: u32) -> Point {
    let Some(next) = path.iter().position(|p| p.t_ms >= t) else {
        return path[path.len() - 1].at;
    };
    if next == 0 || path[next].t_ms == t {
        return path[next].at;
    }
    let (a, b) = (path[next - 1], path[next]);
    let f = (t - a.t_ms) as f32 / (b.t_ms - a.t_ms) as f32;
    Point {
        x: a.at.x + (b.at.x - a.at.x) * f,
        y: a.at.y + (b.at.y - a.at.y) * f,
    }
}

/// The touch reports that play `g` on `display`, whichever way up it is: contacts at every tick while any finger
/// is down, and one last report with every contact lifted.
pub fn schedule(g: &Gesture, display: &Display) -> Vec<Step> {
    let fingers: Vec<_> = g.fingers.iter().filter(|f| !f.is_empty()).take(5).collect();
    let longest = fingers
        .iter()
        .map(|f| f[f.len() - 1].t_ms)
        .max()
        .unwrap_or(0);
    let duration = if longest == 0 { TAP_HOLD_MS } else { longest };
    let contacts = |t: u32, touching: bool| -> Vec<TouchscreenContact> {
        fingers
            .iter()
            .enumerate()
            .map(|(i, path)| {
                let mut at = position_at(path, t);
                let end = path[path.len() - 1];
                let rest = path
                    .iter()
                    .rposition(|p| p.at != end.at)
                    .map(|i| path[i + 1].t_ms);
                if touching && rest.is_some_and(|rest| t > rest && t < end.t_ms) {
                    at.y += if (t / TICK_MS).is_multiple_of(2) {
                        CREEP
                    } else {
                        -CREEP
                    };
                }
                let (x, y) = display.panel_point(at);
                TouchscreenContact {
                    identity: i as u8,
                    touching,
                    x,
                    y,
                }
            })
            .collect()
    };
    let mut steps = Vec::new();
    let mut t = 0;
    while t < duration {
        steps.push(Step {
            at_ms: t,
            contacts: contacts(t, true),
        });
        t += TICK_MS;
    }
    steps.push(Step {
        at_ms: duration,
        contacts: contacts(duration, false),
    });
    steps
}

pub const MOD_SHIFT: u16 = 0xE1;
pub const MOD_GUI: u16 = 0xE3;
pub const USAGE_V: u16 = 0x19;
const USAGE_A: u16 = 0x04;

pub fn key_usage(k: Key) -> u16 {
    match k {
        Key::Enter => 0x28,
        Key::Escape => 0x29,
        Key::Backspace => 0x2A,
        Key::Tab => 0x2B,
        Key::ArrowRight => 0x4F,
        Key::ArrowLeft => 0x50,
        Key::ArrowDown => 0x51,
        Key::ArrowUp => 0x52,
    }
}

/// The HID keyboard usage and whether Shift is held for a US-layout character; `None` for characters the US
/// layout cannot type.
pub fn char_usage(c: char) -> Option<(u16, bool)> {
    Some(match c {
        'a'..='z' => (0x04 + (c as u16 - 'a' as u16), false),
        'A'..='Z' => (0x04 + (c as u16 - 'A' as u16), true),
        '1'..='9' => (0x1E + (c as u16 - '1' as u16), false),
        '0' => (0x27, false),
        '!' => (0x1E, true),
        '@' => (0x1F, true),
        '#' => (0x20, true),
        '$' => (0x21, true),
        '%' => (0x22, true),
        '^' => (0x23, true),
        '&' => (0x24, true),
        '*' => (0x25, true),
        '(' => (0x26, true),
        ')' => (0x27, true),
        '\n' => (0x28, false),
        '\t' => (0x2B, false),
        '\u{8}' => (0x2A, false),
        ' ' => (0x2C, false),
        '-' => (0x2D, false),
        '_' => (0x2D, true),
        '=' => (0x2E, false),
        '+' => (0x2E, true),
        '[' => (0x2F, false),
        '{' => (0x2F, true),
        ']' => (0x30, false),
        '}' => (0x30, true),
        '\\' => (0x31, false),
        '|' => (0x31, true),
        ';' => (0x33, false),
        ':' => (0x33, true),
        '\'' => (0x34, false),
        '"' => (0x34, true),
        '`' => (0x35, false),
        '~' => (0x35, true),
        ',' => (0x36, false),
        '<' => (0x36, true),
        '.' => (0x37, false),
        '>' => (0x37, true),
        '/' => (0x38, false),
        '?' => (0x38, true),
        _ => return None,
    })
}

/// The chords that type `text` on a keyboard that has just been made, in order; `None` when it holds a character
/// the US layout has no key for.
///
/// iOS attaches a new keyboard on its own time, and the first Shift it hears can stay down until another is let go
/// ("HELLO World" for "Hello World"; 11 of 38 new daemons at a 300 ms wait, and now and then a later keyboard). So
/// that first Shift is followed by one of its own: 0 of 20 new daemons then at 12 ms between keys, 2 of 20 at 25 ms
/// (iPhone 13 Pro Max, iOS 27.0.1, D842).
///
/// More than [`LONG_ERASE`] backspaces and nothing else select all and delete once, as the runner's long erase does
/// (decision D925), led by a bare Shift since the first modified key an app hears can be dropped (iOS 26.5).
pub fn keystrokes(text: &str) -> Option<Vec<Vec<u16>>> {
    if text.len() > LONG_ERASE && text.bytes().all(|b| b == 8) {
        return Some(vec![
            vec![MOD_SHIFT],
            vec![MOD_GUI, USAGE_A],
            vec![key_usage(Key::Backspace)],
        ]);
    }
    let (mut out, mut previous, mut shifted) = (Vec::new(), None, false);
    for c in text.chars() {
        for chord in chords(previous.replace(c), c)? {
            let first_shift = !shifted && chord.contains(&MOD_SHIFT);
            out.push(chord);
            if first_shift {
                shifted = true;
                out.push(vec![MOD_SHIFT]);
            }
        }
    }
    Some(out)
}

/// The chords that type `c` after `previous`.
///
/// iOS capitalizes for a hardware keyboard as it does for its own: at the start of a field and after `.`, `!` or `?`
/// a plain `o` arrived as `O`. A Shift pressed and let go before the letter turns that off for it, and changes
/// nothing where nothing was to be capitalized (iPhone 13 Pro Max, iOS 27.0.1, decision D838).
fn chords(previous: Option<char>, c: char) -> Option<Vec<Vec<u16>>> {
    let (usage, shift) = char_usage(c)?;
    let key = if shift {
        vec![MOD_SHIFT, usage]
    } else {
        vec![usage]
    };
    let starts_a_word = c.is_ascii_lowercase() && !previous.is_some_and(char::is_alphabetic);
    Some(if starts_a_word {
        vec![vec![MOD_SHIFT], key]
    } else {
        vec![key]
    })
}

#[cfg(test)]
mod tests {
    use phonedriver_core::device::TimedPoint;

    use super::*;

    #[test]
    fn the_first_shift_of_a_new_keyboard_is_followed_by_one_of_its_own() {
        let (shift, o, k, h, i) = (MOD_SHIFT, 0x12, 0x0E, 0x0B, 0x0C);
        let all = |text| keystrokes(text).unwrap();
        assert_eq!(
            all("Hi H"),
            [
                vec![shift, h],
                vec![shift],
                vec![i],
                vec![0x2C],
                vec![shift, h]
            ]
        );
        assert_eq!(all("ok"), [vec![shift], vec![shift], vec![o], vec![k]]);
        assert_eq!(all("7\u{8}"), [vec![0x24], vec![0x2A]]);
        assert_eq!(keystrokes("oké"), None);
    }

    const SCREEN: &Display = &Display {
        panel: (1000, 2000),
        scale: 1.0,
        turn: 0,
        native: 0,
    };

    fn at(x: f32, y: f32, t_ms: u32) -> TimedPoint {
        TimedPoint {
            at: Point { x, y },
            t_ms,
        }
    }

    #[test]
    fn a_finger_that_holds_before_the_lift_keeps_creeping_so_the_list_does_not_fling() {
        let g = Gesture {
            fingers: vec![vec![
                at(500.0, 1500.0, 0),
                at(500.0, 500.0, 100),
                at(500.0, 500.0, 250),
            ]],
        };
        let steps = schedule(&g, SCREEN);
        let held: Vec<_> = steps
            .iter()
            .filter(|s| s.at_ms > 100 && s.at_ms < 250)
            .map(|s| s.contacts[0].y)
            .collect();
        let last = steps.last().unwrap();
        let end = last.contacts[0].y;
        assert!(!last.contacts[0].touching);
        assert!(held.iter().any(|&y| y != end), "{held:?}");
        assert!(held.iter().all(|&y| y.abs_diff(end) <= 2 * 33), "{held:?}");
    }

    #[test]
    fn letters_digits_and_symbols_map_to_us_layout_usages() {
        assert_eq!(char_usage('a'), Some((0x04, false)));
        assert_eq!(char_usage('Z'), Some((0x1D, true)));
        assert_eq!(char_usage('0'), Some((0x27, false)));
        assert_eq!(char_usage('?'), Some((0x38, true)));
        assert_eq!(char_usage('é'), None);
        assert_eq!(key_usage(Key::Enter), 0x28);
    }
}
