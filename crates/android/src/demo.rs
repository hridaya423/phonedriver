//! SystemUI's demo mode (decision D315): the commands that dress the status bar, and what they change. SystemUI
//! acts on `com.android.systemui.demo` broadcasts only while global `sysui_demo_allowed` is 1. Whether the bar is in
//! demo mode is in SystemUI's dump of its `DemoModeController` (`isInDemoMode=`): on API 37 a broadcast's `enter`
//! leaves global `sysui_tuner_demo_on` at 0, so no setting tells. The API 37 SystemUI has no receiver for the demo
//! `notifications` command, so the icons are hidden with the status bar's own disable flag, which `dumpsys
//! statusbar` reads back as bit 0x20000 of `mDisabled1`; it is not demo mode, so `exit` does not clear it.

use phonedriver_core::demo::Before;
use phonedriver_core::error::{Error, NOT_PUT_BACK, Op};

const ALLOWED: &str = "global/sysui_demo_allowed";
const KEYS: [&str; 1] = [ALLOWED];
const ICONS: &str = "statusbar/notification-icons";
const IN_DEMO: &str = "isInDemoMode=";
const DISABLED: &str = "mDisabled1=";
const NOTIFICATION_ICONS_BIT: u64 = 0x20000;
const BROADCAST: &str = "am broadcast -a com.android.systemui.demo -e command";

fn split(key: &str) -> (&str, &str) {
    key.split_once('/').unwrap_or(("global", key))
}

/// Prints the values `on` changes, one per line, `null` for one the device holds no value for, then the status
/// bar's `mDisabled1=` line and SystemUI's `isInDemoMode=` line when its dump has one.
pub fn read_command() -> String {
    let mut steps: Vec<String> = KEYS
        .iter()
        .map(|k| {
            let (ns, name) = split(k);
            format!("settings get {ns} {name}")
        })
        .collect();
    steps.push(format!("dumpsys statusbar | grep -m1 {DISABLED}"));
    steps.push(format!(
        "(dumpsys activity service com.android.systemui/.SystemUIService DemoModeController | grep -E '{IN_DEMO}|^ *clock *:'; true)"
    ));
    steps.join(" && ")
}

/// The values, and whether SystemUI says the bar is in demo mode.
pub fn parse_read(out: &str) -> Result<(Vec<Before>, bool), String> {
    let in_demo = out.lines().any(|l| l.trim() == format!("{IN_DEMO}true"));
    let disabled = out
        .lines()
        .find_map(|l| l.trim().strip_prefix(DISABLED))
        .ok_or("`dumpsys statusbar` gave no mDisabled1 line, so hidden notification icons could not be put back")?;
    let disabled = u64::from_str_radix(disabled.trim_start_matches("0x"), 16)
        .map_err(|_| format!("`dumpsys statusbar` gave mDisabled1={disabled}"))?;
    let icons = if disabled & NOTIFICATION_ICONS_BIT == 0 {
        "shown"
    } else {
        "hidden"
    };
    let lines: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty()
                && !l.starts_with(IN_DEMO)
                && !l.starts_with(DISABLED)
                && !l.starts_with("clock")
        })
        .collect();
    if lines.len() != KEYS.len() {
        return Err(format!(
            "`settings get` gave {} lines for {} keys",
            lines.len(),
            KEYS.len()
        ));
    }
    let mut was: Vec<Before> = KEYS
        .iter()
        .zip(lines)
        .map(|(key, v)| Before {
            key: key.to_string(),
            was: (v != "null").then(|| v.to_string()),
        })
        .collect();
    was.push(Before {
        key: ICONS.into(),
        was: Some(icons.into()),
    });
    Ok((was, in_demo))
}

/// Whether SystemUI's `DemoModeController` dump lists no receiver for the `clock` command, so the bar keeps the real
/// time (the Honor X8's MagicOS: `clock : [ ]` in demo mode, while the emulator's lists the clock).
pub fn clock_without_receiver(out: &str) -> bool {
    out.lines().any(|l| {
        l.trim()
            .strip_prefix("clock")
            .and_then(|r| r.trim_start().strip_prefix(':'))
            .is_some_and(|r| {
                let r = r.trim();
                r.starts_with('[') && r.ends_with(']') && r[1..r.len() - 1].trim().is_empty()
            })
    })
}

/// Why `on` must not start, when the bar is in demo mode already: its dressing would be written down as what was
/// there, and `off` would put it back.
pub fn dressed_by_another(in_demo: bool, was: &[Before]) -> Option<String> {
    if in_demo {
        return Some("the status bar is in demo mode already, set by something other than phonedriver (SystemUI says isInDemoMode=true); `adb shell am broadcast -a com.android.systemui.demo -e command exit` ends it".into());
    }
    was.iter()
        .any(|b| b.key == ICONS && b.was.as_deref() == Some("hidden"))
        .then(|| {
            "the status bar's notification icons are hidden already, by something other than phonedriver (`dumpsys statusbar` says mDisabled1 has 0x20000); `adb shell cmd statusbar send-disable-flag` shows them".into()
        })
}

pub fn on_command() -> String {
    format!(
        "settings put global sysui_demo_allowed 1 && {}",
        dress_command()
    )
}

/// The broadcasts that dress the bar, and the flag that hides the notification icons.
pub fn dress_command() -> String {
    [
        format!("{BROADCAST} enter"),
        format!("{BROADCAST} clock -e hhmm 0941"),
        format!("{BROADCAST} battery -e level 100 -e plugged false -e powersave false"),
        format!("{BROADCAST} network -e wifi show -e level 4 -e fully true"),
        format!("{BROADCAST} network -e mobile show -e level 4 -e datatype none -e fully true"),
        "cmd statusbar send-disable-flag notification-icons".to_string(),
    ]
    .join(" && ")
}

/// Why `on` must not answer that the bar is dressed: SystemUI still says it is not in demo mode.
pub fn not_dressed() -> Error {
    Error::Refused {
        detail: "demo on: SystemUI did not enter demo mode (its dump says isInDemoMode=false after the broadcasts were sent twice); the bar is as it was".into(),
    }
}

fn quote(v: &str) -> String {
    format!("'{}'", v.replace('\'', "'\\''"))
}

/// The battery's level and whether a charger is in (AC, USB, wireless or a dock), from `dumpsys battery`.
pub fn real_battery(dump: &str) -> Option<(u32, bool)> {
    let field = |name: &str| {
        dump.lines()
            .find_map(|l| l.trim().strip_prefix(name).map(str::trim))
    };
    let level = field("level:")?.parse().ok()?;
    let plugged = [
        "AC powered:",
        "USB powered:",
        "Wireless powered:",
        "Dock powered:",
    ]
    .iter()
    .any(|p| field(p) == Some("true"));
    Some((level, plugged))
}

/// Hands SystemUI the real battery while still in demo mode, takes the bar out of demo mode, then puts each value
/// back, deleting one that was absent, and shows the notification icons again. SystemUI keeps the demo's last
/// battery on the bar after `exit` until the battery service next sends its values, so the last demo battery is the
/// real one. `exit` goes before the settings: SystemUI ignores it once `sysui_demo_allowed` is back to 0.
pub fn off_command(was: &[Before], battery: (u32, bool)) -> Result<String, String> {
    let (level, plugged) = battery;
    let mut steps = vec![
        format!("{BROADCAST} battery -e level {level} -e plugged {plugged}"),
        format!("{BROADCAST} exit"),
    ];
    for b in was {
        if b.key == ICONS {
            steps.push("cmd statusbar send-disable-flag".into());
            continue;
        }
        if !KEYS.contains(&b.key.as_str()) {
            return Err(format!(
                "the demo record names {}, which `demo on` never changes on Android",
                b.key
            ));
        }
        let (ns, name) = split(&b.key);
        steps.push(match &b.was {
            Some(v) => format!("settings put {ns} {name} {}", quote(v)),
            None => format!("settings delete {ns} {name}"),
        });
    }
    Ok(steps.join(" && "))
}

/// SystemUI fades the notification icons out after the flag is set, and the flag, and SystemUI's own
/// `mDisabledFlags`, read set before it has. Seen on the API 37 emulator (emulator-5558 and emulator-5562,
/// 2026-12-01), in recordings with `dumpsys statusbar` polled every 35 ms: the icons were gone 0.09 to 0.76 s after
/// the flag read 0x20000 in 9 recordings, and 1.07 s after it in a tenth, the first `on` after airplane mode was
/// turned on.
pub const ON_DRAWN: std::time::Duration = std::time::Duration::from_millis(1200);
/// After `exit`, SystemUI shows its charging chip (a dark pill with the level and a bolt) over the battery when the
/// charger is in, since the demo's battery was not charging; and it fades the notification icons back in. Seen on
/// the API 37 emulator (emulator-5558, 2026-12-01): the chip was in the screenshot taken as `off` answered in 10 of
/// 10 rounds, gone from the one taken 3 s later in 10 of 10, and in one recording shown from 0.24 s to 3.58 s after
/// the flag read 0; the icons were whole 0.51 s after the flag read 0 (emulator-5562).
pub const OFF_DRAWN: std::time::Duration = std::time::Duration::from_millis(3600);

/// What `off` left as it was not, read after it: each value not as it was, and the bar still in demo mode.
pub fn left_after_off(was: &[Before], now: &[Before], in_demo: bool) -> Result<(), Error> {
    let mut left = not_put_back(was, now);
    if in_demo {
        left.push("the status bar is still in demo mode (SystemUI says isInDemoMode=true)".into());
    }
    if left.is_empty() {
        return Ok(());
    }
    Err(Error::Refused {
        detail: format!("{NOT_PUT_BACK}{}", left.join("; ")),
    })
}

/// The values not as they were, each as "key is now x, was y".
pub fn not_put_back(was: &[Before], now: &[Before]) -> Vec<String> {
    let shown = |v: &Option<String>| v.clone().unwrap_or_else(|| "absent".into());
    was.iter()
        .filter_map(|b| {
            let n = now.iter().find(|n| n.key == b.key)?;
            (n.was != b.was)
                .then(|| format!("{} is {}, was {}", b.key, shown(&n.was), shown(&b.was)))
        })
        .collect()
}

/// Why nothing may be dressed, from a read of the bar: SystemUI's dump does not say whether it is in demo mode, so
/// `on` could not be checked. Android 8 gives no such line, and has no `send-disable-flag` to undo the icons with.
pub fn cannot_tell(dump: &str) -> Option<Error> {
    (!dump.lines().any(|l| l.trim().starts_with(IN_DEMO))).then_some(Error::Unsupported {
        op: Op::Demo,
        reason: "this Android's SystemUI does not say whether the status bar is in demo mode, so `demo on` could not be checked or undone (seen on Android 8)",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn before(key: &str, was: Option<&str>) -> Before {
        Before {
            key: key.into(),
            was: was.map(String::from),
        }
    }

    const HONOR_DUMP: &str =
        "null\n    mDisabled1=0x0\n      isInDemoMode=true\n        clock : [ ]\n";

    #[test]
    fn a_system_ui_that_does_not_say_whether_it_is_in_demo_mode_is_not_dressed() {
        assert!(matches!(
            cannot_tell("null\n  mDisabled1=0x0\n"),
            Some(Error::Unsupported { op: Op::Demo, .. })
        ));
        assert!(cannot_tell(HONOR_DUMP).is_none());
    }

    #[test]
    fn the_clock_line_of_the_dump_does_not_count_as_a_value() {
        let (was, in_demo) = parse_read(HONOR_DUMP).unwrap();
        assert_eq!(was, [before(ALLOWED, None), before(ICONS, Some("shown"))]);
        assert!(in_demo);
    }

    #[test]
    fn a_clock_with_no_receiver_is_told_from_one_that_has_one() {
        assert!(clock_without_receiver(HONOR_DUMP));
        assert!(clock_without_receiver("clock : []"));
        assert!(!clock_without_receiver(
            "        clock : [ClockController@1f]\n"
        ));
        assert!(!clock_without_receiver(
            "null\n    mDisabled1=0x0\n      isInDemoMode=true\n"
        ));
        assert!(read_command().contains("clock"));
    }

    #[test]
    fn a_value_the_device_does_not_hold_is_written_down_as_absent() {
        let (was, in_demo) =
            parse_read("null\n    mDisabled1=0x0\n      isInDemoMode=false\n").unwrap();
        assert_eq!(was, [before(ALLOWED, None), before(ICONS, Some("shown"))]);
        assert!(!in_demo);
        assert!(parse_read("0\n1\n    mDisabled1=0x0\n").is_err());
        assert!(
            parse_read("0\n").is_err(),
            "no mDisabled1 line: the icons cannot be put back exactly"
        );
    }

    /// Seen on the API 37 emulator: `cmd statusbar send-disable-flag notification-icons` makes `dumpsys statusbar`
    /// say `mDisabled1=0x20000`, and the bar shows no notification icon while the shade still lists it.
    #[test]
    fn notification_icons_someone_else_hid_are_refused_and_other_flags_are_not() {
        let (was, _) = parse_read("0\n    mDisabled1=0x20000\n").unwrap();
        assert!(
            dressed_by_another(false, &was)
                .unwrap()
                .contains("notification icons")
        );
        let (was, _) = parse_read("0\n    mDisabled1=0x800000\n").unwrap();
        assert_eq!(dressed_by_another(false, &was), None);
    }

    /// Seen on the API 37 emulator: after `enter` the dump says `isInDemoMode=true` and `sysui_tuner_demo_on` is 0.
    #[test]
    fn a_bar_systemui_says_is_in_demo_mode_is_refused_and_one_only_allowed_is_not() {
        let read = |out: &str| parse_read(&format!("1\n    mDisabled1=0x0\n{out}")).unwrap();
        let (was, in_demo) = read("      isInDemoMode=true\n");
        assert!(
            dressed_by_another(in_demo, &was)
                .unwrap()
                .contains("isInDemoMode=true")
        );
        let (was, in_demo) = read("      isInDemoMode=false\n");
        assert_eq!(dressed_by_another(in_demo, &was), None);
        let (_, in_demo) = read("");
        assert!(
            !in_demo,
            "a SystemUI without the dump line is taken as not in demo mode"
        );
    }

    #[test]
    fn on_allows_demo_mode_before_its_broadcasts_and_leaves_the_touch_marks_alone() {
        let on = on_command();
        let steps: Vec<&str> = on.split(" && ").collect();
        assert_eq!(steps[0], "settings put global sysui_demo_allowed 1");
        assert!(steps[1].ends_with("command enter"));
        assert!(on.contains("hhmm 0941") && on.contains("level 100 -e plugged false"));
        assert!(on.contains("cmd statusbar send-disable-flag notification-icons"));
        assert!(
            !on.contains("notifications -e visible"),
            "no receiver on API 37"
        );
        assert!(!on.contains("show_touches") && !read_command().contains("show_touches"));
    }

    /// Seen on the API 37 emulator (emulator-5554, guest load up to 24, 2026-12-01): in 1 round of 10 the flag hid
    /// the icons but the bar kept its real clock, SystemUI having taken `enter` before it saw `sysui_demo_allowed`
    /// at 1, and `on` answered that the bar was dressed. The dressing can be sent again without the setting.
    #[test]
    fn the_dressing_can_be_sent_again_without_the_setting() {
        let dress = dress_command();
        assert_eq!(
            on_command(),
            format!("settings put global sysui_demo_allowed 1 && {dress}")
        );
        assert!(dress.starts_with("am broadcast -a com.android.systemui.demo -e command enter"));
        assert!(!dress.contains("settings"));
        assert!(dress.ends_with("cmd statusbar send-disable-flag notification-icons"));
        assert!(not_dressed().to_string().contains("isInDemoMode=false"));
    }

    #[test]
    fn off_exits_first_then_puts_back_or_deletes_each_value() {
        let off = off_command(
            &[before(ALLOWED, Some("it's")), before(ICONS, Some("shown"))],
            (100, false),
        )
        .unwrap();
        let steps: Vec<&str> = off.split(" && ").collect();
        assert_eq!(
            steps[1..],
            [
                "am broadcast -a com.android.systemui.demo -e command exit",
                "settings put global sysui_demo_allowed 'it'\\''s'",
                "cmd statusbar send-disable-flag",
            ]
        );
        assert!(
            off_command(&[before(ALLOWED, None)], (100, false))
                .unwrap()
                .contains("settings delete global sysui_demo_allowed")
        );
        assert!(off_command(&[before("system/show_touches", Some("0"))], (100, false)).is_err());
    }

    #[test]
    fn what_off_left_says_to_run_off_again_and_not_to_check_the_connection() {
        let was = [before(ALLOWED, Some("0"))];
        let now = [before(ALLOWED, Some("1"))];
        let e = left_after_off(&was, &now, true).unwrap_err();
        let text = format!("{e} {}", e.hint());
        assert!(
            text.contains("global/sysui_demo_allowed is 1, was 0"),
            "{text}"
        );
        assert!(text.contains("still in demo mode"), "{text}");
        assert!(text.contains("`phonedriver demo off`"), "{text}");
        assert!(
            !text.contains("doctor") && !text.contains("connection"),
            "{text}"
        );
        assert!(left_after_off(&was, &was, false).is_ok());
    }

    /// Seen on a fresh API 37 emulator: after `exit` the bar kept the demo's battery, white and not charging, while
    /// `dumpsys battery` said AC powered, status 2. Handing SystemUI the real level and charger while still in demo
    /// mode leaves it the true picture.
    #[test]
    fn off_hands_systemui_the_real_battery_before_it_exits() {
        let dump = "Current Battery Service state:\n  AC powered: true\n  USB powered: false\n  Wireless powered: false\n  Dock powered: false\n  status: 2\n  level: 87\n  Capacity level: -1\n";
        assert_eq!(real_battery(dump), Some((87, true)));
        assert_eq!(
            real_battery(&dump.replace("AC powered: true", "AC powered: false")),
            Some((87, false))
        );
        assert_eq!(
            real_battery(
                &dump
                    .replace("USB powered: false", "USB powered: true")
                    .replace("AC powered: true", "AC powered: false")
            ),
            Some((87, true))
        );
        assert_eq!(real_battery("Current Battery Service state:\n"), None);
        let off = off_command(&[before(ALLOWED, Some("0"))], (87, true)).unwrap();
        let steps: Vec<&str> = off.split(" && ").collect();
        assert_eq!(
            steps[..2],
            [
                "am broadcast -a com.android.systemui.demo -e command battery -e level 87 -e plugged true",
                "am broadcast -a com.android.systemui.demo -e command exit",
            ]
        );
        assert!(
            !off.contains("dumpsys battery"),
            "nothing is set on the battery service"
        );
    }

    #[test]
    fn what_was_not_put_back_is_named() {
        let was = [before(ALLOWED, None), before(ICONS, Some("shown"))];
        let now = [before(ALLOWED, Some("1")), before(ICONS, Some("hidden"))];
        assert_eq!(
            not_put_back(&was, &now),
            [
                "global/sysui_demo_allowed is 1, was absent",
                "statusbar/notification-icons is hidden, was shown"
            ]
        );
    }
}
