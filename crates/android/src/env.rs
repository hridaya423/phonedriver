//! The environment `env` pins, through the shell user's `cmd` and `settings` (decision D465). Each command was run on
//! the API 37 emulator: `cmd locale set-device-locale`, `cmd alarm set-timezone`, `settings put system font_scale`
//! and `time_12_24`, `cmd uimode night yes|no|auto`, and the three animation scales under `global`. The status
//! bar's clock is SystemUI's demo mode, the battery is the battery service's override (`dumpsys battery`), and Wi-Fi
//! is `svc wifi` (decision D1135). SystemUI in demo mode stops following the battery and the network, so a bar this
//! code put in demo mode is told them again whenever one is pinned.

use phonedriver_core::env::{
    self, ANIMATIONS, BATTERY, CLOCK, Charge, FONT, LOCALE, SIZE, THEME, TIME, TZ, Values, WIFI,
};

const BROADCAST: &str = "am broadcast -a com.android.systemui.demo -e command";
/// Set while `time` is pinned: its value, read back as the pin.
const PINNED_TIME: &str = "debug.phonedriver.statustime";
/// Set while demo mode is on because `time` put it on: what `sysui_demo_allowed` held before.
const DEMO_ALLOWED_WAS: &str = "debug.phonedriver.demoallowed";
const IN_DEMO: &str = "dumpsys activity service com.android.systemui/.SystemUIService DemoModeController | grep -q isInDemoMode=true";
/// Prints SystemUI's `isInDemoMode=` line, which Android 8 does not have.
pub const DEMO_MODE_DUMP: &str = "(dumpsys activity service com.android.systemui/.SystemUIService DemoModeController | grep isInDemoMode=; true)";

const SCALES: [&str; 3] = [
    "window_animation_scale",
    "transition_animation_scale",
    "animator_duration_scale",
];

/// Prints `key=value` for each key, `null` where a setting holds nothing.
pub fn read_command(keys: &[String]) -> Result<String, String> {
    let mut lines = Vec::new();
    for key in keys {
        lines.push(match key.as_str() {
            LOCALE => "echo locale=$(cmd locale get-device-locale)".to_string(),
            TZ => "echo tz=$(getprop persist.sys.timezone)".to_string(),
            CLOCK => "echo clock=$(settings get system time_12_24)".to_string(),
            FONT => "echo font=$(settings get system font_scale)".to_string(),
            THEME => "echo theme=$(cmd uimode night)".to_string(),
            ANIMATIONS => format!(
                "echo animations=$({})",
                SCALES
                    .iter()
                    .map(|s| format!("settings get global {s}"))
                    .collect::<Vec<_>>()
                    .join("; echo /; ")
            ),
            SIZE => "s=$(wm size | sed -n 's/Override size: //p'); d=$(wm density | sed -n 's/Override density: //p'); if [ -n \"$s\" ] && [ -z \"$d\" ]; then d=$(wm density | sed -n 's/Physical density: //p'); fi; echo size=$s@$d".to_string(),
            TIME => format!("echo time=$({IN_DEMO} && getprop {PINNED_TIME})"),
            BATTERY => "echo battery=$(dumpsys battery | grep -E 'UPDATES STOPPED|powered: |^ *(status|level): ' | tr '\\n' ';')".to_string(),
            WIFI => "echo wifi=$(settings get global wifi_on)".to_string(),
            other => return Err(format!("env has no key `{other}`")),
        });
    }
    Ok(lines.join("; "))
}

/// The values a `read_command` printed.
pub fn parse_read(out: &str) -> Values {
    out.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, raw)| {
            let raw = raw.trim();
            let value = match key {
                LOCALE | TZ => (!raw.is_empty()).then(|| raw.to_string()),
                CLOCK => matches!(raw, "12" | "24").then(|| raw.to_string()),
                FONT => raw.parse::<f32>().ok().map(env::scale),
                THEME => match raw.rsplit(' ').next() {
                    Some("yes") => Some("dark".to_string()),
                    Some("no") => Some("light".to_string()),
                    _ => None,
                },
                ANIMATIONS => animations(raw),
                SIZE => (raw != "@").then(|| raw.to_string()),
                TIME => (!raw.is_empty()).then(|| raw.to_string()),
                BATTERY => overridden_battery(raw),
                WIFI => match raw {
                    "1" | "2" => Some("on".to_string()),
                    "0" | "3" => Some("off".to_string()),
                    _ => None,
                },
                _ => None,
            };
            (key.to_string(), value)
        })
        .collect()
}

/// The battery the person or `env` set in the battery service; `None` while it reports the real one, which
/// `dumpsys battery reset` goes back to.
fn overridden_battery(raw: &str) -> Option<String> {
    if !raw.contains("UPDATES STOPPED") {
        return None;
    }
    let field = |name: &str| {
        raw.split(';')
            .find_map(|f| f.trim().strip_prefix(name))
            .map(str::trim)
    };
    let level: u8 = field("level:")?.parse().ok()?;
    let charge = if !raw.contains("powered: true") {
        Charge::Unplugged
    } else if field("status:") == Some("5") {
        Charge::Charged
    } else {
        Charge::Charging
    };
    Some(format!("{level}:{}", charge.word()))
}

/// Hands SystemUI's demo mode the battery the battery service reports now.
fn show_battery() -> String {
    format!(
        "L=$(dumpsys battery | sed -n 's/^ *level: //p') && P=false && {{ ! dumpsys battery | grep -q 'powered: true' || P=true; }} && {BROADCAST} battery -e level $L -e plugged $P"
    )
}

/// Hands SystemUI's demo mode the battery, Wi-Fi (`wifi`, or what the device holds) and mobile signal.
fn show_the_real_bar(wifi: Option<&str>) -> String {
    let show = format!("{BROADCAST} network -e wifi show -e level 4 -e fully true");
    let hide = format!("{BROADCAST} network -e wifi hide");
    let wifi = match wifi {
        Some("on") => show,
        Some(_) => hide,
        None => {
            format!("case \"$(settings get global wifi_on)\" in 1|2) {show} ;; *) {hide} ;; esac")
        }
    };
    format!(
        "{} && {wifi} && {BROADCAST} network -e mobile show -e level 4 -e datatype none -e fully true",
        show_battery()
    )
}

/// Pins the status bar's clock, putting SystemUI in demo mode when it is not there already (as `demo on` leaves
/// it); `None` takes the pin off, leaving demo mode when this put it there and showing `demo on`'s 9:41 when not.
fn time_command(value: Option<&str>, wifi: Option<&str>) -> Result<String, String> {
    let Some(value) = value else {
        return Ok(format!(
            "if [ -n \"$(getprop {PINNED_TIME})\" ] || [ -n \"$(getprop {DEMO_ALLOWED_WAS})\" ]; then a=$(getprop {DEMO_ALLOWED_WAS}); if [ -n \"$a\" ]; then {} && {BROADCAST} exit && if [ \"$a\" = null ]; then settings delete global sysui_demo_allowed; else settings put global sysui_demo_allowed \"$a\"; fi && setprop {DEMO_ALLOWED_WAS} ''; else {BROADCAST} clock -e hhmm 0941; fi && setprop {PINNED_TIME} ''; fi",
            show_battery()
        ));
    };
    if env::check(TIME, value).as_deref() != Ok(value) {
        return Err(format!("`{value}` is not a time env writes"));
    }
    let clock = match env::unix_ms(value) {
        Some(ms) => format!("-e millis {ms}"),
        None => format!("-e hhmm {}", value.replace(':', "")),
    };
    Ok(format!(
        "if ! {IN_DEMO}; then if [ -z \"$(getprop {DEMO_ALLOWED_WAS})\" ]; then setprop {DEMO_ALLOWED_WAS} \"$(settings get global sysui_demo_allowed)\"; fi && settings put global sysui_demo_allowed 1 && {BROADCAST} enter && {}; fi && {BROADCAST} clock {clock} && setprop {PINNED_TIME} '{value}'",
        show_the_real_bar(wifi)
    ))
}

/// `off` when every scale is 0, `on` when none is set, else the three as they are (`null` for one not set), so
/// that putting them back leaves each as it was.
fn animations(raw: &str) -> Option<String> {
    let scales: Vec<String> = raw
        .replace(['\n', ' '], "")
        .split('/')
        .map(str::to_string)
        .collect();
    if scales.len() != 3 {
        return None;
    }
    if scales.iter().all(|s| s == "null") {
        return Some("on".into());
    }
    if scales
        .iter()
        .all(|s| s.parse::<f32>().is_ok_and(|f| f == 0.0))
    {
        return Some("off".into());
    }
    Some(scales.join("/"))
}

/// The commands that write each value; `None` takes the setting away.
pub fn put_command(values: &Values) -> Result<String, String> {
    let mut steps = Vec::new();
    let wifi = values
        .iter()
        .find(|(k, _)| k == WIFI)
        .and_then(|(_, v)| v.as_deref());
    for (key, value) in values.iter().filter(|(k, _)| k != TIME) {
        let v = value.as_deref();
        match (key.as_str(), v) {
            (LOCALE, Some(v)) => steps.push(format!("cmd locale set-device-locale {}", quoted(v)?)),
            (TZ, Some(v)) => steps.push(format!("cmd alarm set-timezone {}", quoted(v)?)),
            (CLOCK, Some(v)) => {
                steps.push(format!("settings put system time_12_24 {}", quoted(v)?))
            }
            (CLOCK, None) => steps.push("settings delete system time_12_24".into()),
            (FONT, Some(v)) => steps.push(format!("settings put system font_scale {}", quoted(v)?)),
            (FONT, None) => steps.push("settings delete system font_scale".into()),
            (THEME, Some("dark")) => steps.push("cmd uimode night yes".into()),
            (THEME, Some("light")) => steps.push("cmd uimode night no".into()),
            (THEME, None) => steps.push("cmd uimode night auto".into()),
            (ANIMATIONS, v) => {
                let each: Vec<String> = match v {
                    Some("off") => vec!["0".into(); 3],
                    None | Some("on") => vec!["null".into(); 3],
                    Some(raw) => raw.split('/').map(str::to_string).collect(),
                };
                if each.len() != 3 {
                    return Err(format!("animations={v:?} is not on, off or three scales"));
                }
                for (s, scale) in SCALES.iter().zip(each) {
                    steps.push(if scale == "null" {
                        format!("settings delete global {s}")
                    } else {
                        format!("settings put global {s} {}", quoted(&scale)?)
                    });
                }
            }
            (SIZE, v) => {
                let (px, dpi) = v.and_then(|v| v.split_once('@')).unwrap_or(("", ""));
                steps.push(if px.is_empty() {
                    "wm size reset".to_string()
                } else {
                    format!("wm size {}", quoted(px)?)
                });
                steps.push(if dpi.is_empty() {
                    "wm density reset".to_string()
                } else {
                    format!("wm density {}", quoted(dpi)?)
                });
            }
            (BATTERY, Some(v)) => {
                let (level, charge) =
                    env::battery(v).ok_or_else(|| format!("`{v}` is not a battery env writes"))?;
                let (ac, status) = match charge {
                    Charge::Unplugged => ("", 3),
                    Charge::Charging => (" && dumpsys battery set ac 1", 2),
                    Charge::Charged => (" && dumpsys battery set ac 1", 5),
                };
                steps.push(format!(
                    "dumpsys battery unplug{ac} && dumpsys battery set status {status} && dumpsys battery set level {level}"
                ));
            }
            (BATTERY, None) => steps.push("dumpsys battery reset".into()),
            (WIFI, Some("on")) => steps.push("svc wifi enable".into()),
            (WIFI, Some("off")) => steps.push("svc wifi disable".into()),
            (LOCALE | TZ | WIFI, None) => {
                return Err(format!(
                    "{key} has no default to take back to: the device always holds one"
                ));
            }
            (key, _) => return Err(format!("env has no value of {key} for this device: {v:?}")),
        }
    }
    match values.iter().find(|(k, _)| k == TIME) {
        Some((_, time)) => steps.push(time_command(time.as_deref(), wifi)?),
        None if values.iter().any(|(k, _)| k == BATTERY || k == WIFI) => steps.push(format!(
            "if [ -n \"$(getprop {DEMO_ALLOWED_WAS})\" ]; then {}; fi",
            show_the_real_bar(wifi)
        )),
        None => {}
    }
    Ok(steps.join(" && "))
}

fn quoted(v: &str) -> Result<&str, String> {
    if !v.is_empty()
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '+' | '-' | '.'))
    {
        Ok(v)
    } else {
        Err(format!("`{v}` is not a value env writes"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(v: &'a Values, key: &str) -> &'a Option<String> {
        &v.iter().find(|(k, _)| k == key).unwrap().1
    }

    #[test]
    fn what_the_device_prints_is_read_as_values() {
        let out = "locale=en-US\ntz=Europe/London\nclock=null\nfont=1.3\ntheme=Night mode: yes\nanimations=1.0/1.0/null\n";
        let v = parse_read(out);
        assert_eq!(get(&v, "locale").as_deref(), Some("en-US"));
        assert_eq!(get(&v, "tz").as_deref(), Some("Europe/London"));
        assert_eq!(get(&v, "clock"), &None);
        assert_eq!(get(&v, "font").as_deref(), Some("1.3"));
        assert_eq!(get(&v, "theme").as_deref(), Some("dark"));
        assert_eq!(get(&v, "animations").as_deref(), Some("1.0/1.0/null"));
        assert_eq!(get(&parse_read("theme=Night mode: auto\n"), "theme"), &None);
        assert_eq!(
            get(&parse_read("animations=0/0.0/0\n"), "animations").as_deref(),
            Some("off")
        );
        assert_eq!(
            get(&parse_read("animations=null/null/null\n"), "animations").as_deref(),
            Some("on")
        );
        assert_eq!(
            get(&parse_read("animations=0.5/1.0/null\n"), "animations").as_deref(),
            Some("0.5/1.0/null")
        );
    }

    #[test]
    fn a_read_asks_for_each_key_once_and_no_other() {
        let keys: Vec<String> = ["locale", "font"].map(String::from).to_vec();
        let cmd = read_command(&keys).unwrap();
        assert!(
            cmd.contains("cmd locale get-device-locale") && cmd.contains("font_scale"),
            "{cmd}"
        );
        assert!(read_command(&["volume".to_string()]).is_err());
    }

    /// The lines are those the API 37 emulator printed for `dumpsys battery`, real and after `unplug` and `set`.
    #[test]
    fn a_battery_is_read_only_while_the_battery_service_holds_an_override() {
        let battery = |raw: &str| get(&parse_read(&format!("battery={raw}\n")), "battery").clone();
        assert_eq!(
            battery("AC powered: true; USB powered: false; status: 2; level: 100;"),
            None,
            "the real battery"
        );
        let held = "(UPDATES STOPPED -- use 'reset' to restart); AC powered: false; USB powered: false; Wireless powered: false; Dock powered: false; status: 3; level: 15;";
        assert_eq!(battery(held).as_deref(), Some("15:unplugged"));
        let plugged = held.replace("AC powered: false", "AC powered: true");
        assert_eq!(
            battery(&plugged.replace("status: 3", "status: 2")).as_deref(),
            Some("15:charging")
        );
        assert_eq!(
            battery(&plugged.replace("status: 3", "status: 5")).as_deref(),
            Some("15:charged")
        );
        let wifi = |raw: &str| get(&parse_read(&format!("wifi={raw}\n")), "wifi").clone();
        assert_eq!(wifi("1").as_deref(), Some("on"));
        assert_eq!(wifi("2").as_deref(), Some("on"));
        assert_eq!(wifi("0").as_deref(), Some("off"));
        assert_eq!(wifi("3").as_deref(), Some("off"));
        assert_eq!(wifi("null"), None);
        let time = |raw: &str| get(&parse_read(&format!("time={raw}\n")), "time").clone();
        assert_eq!(time("09:41").as_deref(), Some("09:41"));
        assert_eq!(time(""), None);
        let cmd = read_command(&["time".into(), "battery".into(), "wifi".into()]).unwrap();
        assert!(
            cmd.contains("isInDemoMode=true && getprop debug.phonedriver.statustime")
                && cmd.contains("tr '\\n' ';'")
                && cmd.contains("settings get global wifi_on"),
            "{cmd}"
        );
    }

    #[test]
    fn battery_and_wifi_are_written_and_taken_back() {
        let put =
            |k: &str, v: Option<&str>| put_command(&vec![(k.to_string(), v.map(str::to_string))]);
        let sync_when_ours = "if [ -n \"$(getprop debug.phonedriver.demoallowed)\" ]; then";
        for (value, set) in [
            (
                "15:unplugged",
                "dumpsys battery unplug && dumpsys battery set status 3 && dumpsys battery set level 15",
            ),
            (
                "50:charging",
                "dumpsys battery unplug && dumpsys battery set ac 1 && dumpsys battery set status 2 && dumpsys battery set level 50",
            ),
            (
                "100:charged",
                "dumpsys battery unplug && dumpsys battery set ac 1 && dumpsys battery set status 5 && dumpsys battery set level 100",
            ),
        ] {
            let cmd = put("battery", Some(value)).unwrap();
            assert!(
                cmd.starts_with(set) && cmd.contains(sync_when_ours),
                "{cmd}"
            );
        }
        assert!(
            put("battery", None)
                .unwrap()
                .starts_with("dumpsys battery reset && ")
        );
        let off = put("wifi", Some("off")).unwrap();
        assert!(
            off.starts_with("svc wifi disable && ") && off.contains("network -e wifi hide"),
            "{off}"
        );
        assert!(!off.contains("settings get global wifi_on"), "{off}");
        assert!(
            put("wifi", Some("on"))
                .unwrap()
                .starts_with("svc wifi enable")
        );
        assert!(put("wifi", None).unwrap_err().contains("no default"));
        for bad in ["15", "150:unplugged; reboot", "15:unplugged; reboot"] {
            let cmd = put("battery", Some(bad));
            assert!(
                cmd.is_err() || !cmd.clone().unwrap().contains("reboot"),
                "{bad}: {cmd:?}"
            );
        }
        assert!(put("wifi", Some("off; reboot")).is_err());
    }

    #[test]
    fn a_pinned_time_puts_systemui_in_demo_mode_and_the_pin_off_leaves_it() {
        let put = |v: &[(&str, Option<&str>)]| {
            put_command(
                &v.iter()
                    .map(|(k, v)| (k.to_string(), v.map(str::to_string)))
                    .collect(),
            )
        };
        let on = put(&[("time", Some("09:41")), ("wifi", Some("off"))]).unwrap();
        let enter = on.find("-e command enter").unwrap();
        assert!(on.find("svc wifi disable").unwrap() < enter, "{on}");
        assert!(on.contains("network -e wifi hide"), "{on}");
        assert!(
            on.contains("if [ -z \"$(getprop debug.phonedriver.demoallowed)\" ]; then setprop debug.phonedriver.demoallowed \"$(settings get global sysui_demo_allowed)\"; fi && settings put global sysui_demo_allowed 1"),
            "{on}"
        );
        assert!(
            on.ends_with(
                "-e command clock -e hhmm 0941 && setprop debug.phonedriver.statustime '09:41'"
            ),
            "{on}"
        );
        let instant = put(&[("time", Some("2026-12-01T09:41:00.000Z"))]).unwrap();
        assert!(
            instant.contains("clock -e millis 1796118060000 && "),
            "{instant}"
        );
        let off = put(&[("time", None), ("battery", None)]).unwrap();
        assert!(off.find("dumpsys battery reset").unwrap() < off.find("-e command exit").unwrap());
        assert!(off.contains(
            "if [ -n \"$(getprop debug.phonedriver.statustime)\" ] || [ -n \"$(getprop debug.phonedriver.demoallowed)\" ]; then"
        ));
        assert!(
            off.contains("if [ \"$a\" = null ]; then settings delete global sysui_demo_allowed")
        );
        assert!(off.contains(
            "else am broadcast -a com.android.systemui.demo -e command clock -e hhmm 0941; fi"
        ));
        assert!(
            put(&[("time", Some("9:41"))]).is_err(),
            "not as check writes it"
        );
        assert!(put(&[("time", Some("09:41'; reboot; '"))]).is_err());
    }

    #[test]
    fn each_value_has_a_command_and_none_takes_the_setting_away() {
        let put =
            |k: &str, v: Option<&str>| put_command(&vec![(k.to_string(), v.map(str::to_string))]);
        assert_eq!(
            put("locale", Some("de-DE")).unwrap(),
            "cmd locale set-device-locale de-DE"
        );
        assert_eq!(
            put("tz", Some("Europe/Berlin")).unwrap(),
            "cmd alarm set-timezone Europe/Berlin"
        );
        assert_eq!(
            put("clock", Some("24")).unwrap(),
            "settings put system time_12_24 24"
        );
        assert_eq!(
            put("clock", None).unwrap(),
            "settings delete system time_12_24"
        );
        assert_eq!(
            put("font", Some("1.3")).unwrap(),
            "settings put system font_scale 1.3"
        );
        assert_eq!(put("theme", Some("dark")).unwrap(), "cmd uimode night yes");
        assert_eq!(put("theme", None).unwrap(), "cmd uimode night auto");
        assert!(
            put("animations", Some("off"))
                .unwrap()
                .matches("settings put global")
                .count()
                == 3
        );
        assert!(
            put("animations", None)
                .unwrap()
                .matches("settings delete global")
                .count()
                == 3
        );
        assert!(put("tz", Some("Europe/Berlin; reboot")).is_err());
        assert_eq!(
            put("size", Some("1080x1920@420")).unwrap(),
            "wm size 1080x1920 && wm density 420"
        );
        assert_eq!(
            put("size", None).unwrap(),
            "wm size reset && wm density reset"
        );
        assert_eq!(
            get(&parse_read("size=1080x1920@420\n"), "size").as_deref(),
            Some("1080x1920@420")
        );
        assert_eq!(get(&parse_read("size=@\n"), "size"), &None);
        let mut png = vec![
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R',
        ];
        png.extend(1080u32.to_be_bytes());
        png.extend(1920u32.to_be_bytes());
        assert_eq!(phonedriver_core::device::png_size(&png), Some((1080, 1920)));
        assert_eq!(
            phonedriver_core::device::png_size(b"not a picture at all, not at all"),
            None
        );
        assert!(
            read_command(&["size".to_string()])
                .unwrap()
                .contains("Physical density")
        );
    }
}
