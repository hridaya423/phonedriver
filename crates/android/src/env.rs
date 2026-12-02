//! The environment `env` pins, through the shell user's `cmd` and `settings` (decision D465). Each command was run on
//! the API 37 emulator: `cmd locale set-device-locale`, `cmd alarm set-timezone`, `settings put system font_scale`
//! and `time_12_24`, `cmd uimode night yes|no|auto`, and the three animation scales under `global`.

use phonedriver_core::env::{self, ANIMATIONS, CLOCK, FONT, LOCALE, SIZE, THEME, TZ, Values};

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
                _ => None,
            };
            (key.to_string(), value)
        })
        .collect()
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
    for (key, value) in values {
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
            (LOCALE | TZ, None) => {
                return Err(format!(
                    "{key} has no default to take back to: the device always holds one"
                ));
            }
            (key, _) => return Err(format!("env has no value of {key} for this device: {v:?}")),
        }
    }
    Ok(steps.join(" && "))
}

/// The width and height a PNG's header gives, or `None` when the bytes do not start as one.
pub fn png_size(head: &[u8]) -> Option<(u32, u32)> {
    if head.len() < 24 || head[..8] != [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return None;
    }
    let n = |i: usize| u32::from_be_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
    Some((n(16), n(20)))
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
        assert!(read_command(&["battery".to_string()]).is_err());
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
        assert_eq!(png_size(&png), Some((1080, 1920)));
        assert_eq!(png_size(b"not a picture at all, not at all"), None);
        assert!(
            read_command(&["size".to_string()])
                .unwrap()
                .contains("Physical density")
        );
    }
}
