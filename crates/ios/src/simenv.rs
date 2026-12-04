//! The environment `env` pins on a Simulator (decision D465): `simctl ui` for the theme and the text size, and the
//! Simulator's global preferences, written with `defaults` inside it, for the language, the region and the 24-hour
//! clock. A running app keeps the language it started with; the next start uses the new one. Each command was run
//! on an iOS 26.5 Simulator (Settings showed `Einstellungen` in dark, in the largest text, with a 22:42 clock).
//! The time, battery and Wi-Fi are `simctl status_bar` overrides (decision D1135), which change the status bar
//! alone: apps keep the Mac's network.

use std::collections::BTreeSet;
use std::path::Path;

use phonedriver_core::env::{
    self, BATTERY, CLOCK, Charge, FONT, LOCALE, THEME, TIME, Values, WIFI,
};

const LANGUAGES: &str = "AppleLanguages";
const REGION: &str = "AppleLocale";
const FORCE_24: &str = "AppleICUForce24HourTime";

fn spawn(udid: &str, args: &[&str]) -> Vec<String> {
    ["spawn", udid, "defaults"]
        .iter()
        .chain(args)
        .map(|s| s.to_string())
        .collect()
}

fn ui(udid: &str, what: &str, value: Option<&str>) -> Vec<String> {
    let mut c = vec!["ui".to_string(), udid.to_string(), what.to_string()];
    c.extend(value.map(str::to_string));
    c
}

/// The `simctl` commands that read `key`: the first is the one whose output `parse` takes.
pub fn read(udid: &str, key: &str) -> Result<Vec<String>, String> {
    Ok(match key {
        THEME => ui(udid, "appearance", None),
        FONT => ui(udid, "content_size", None),
        LOCALE => spawn(udid, &["read", "-g", LANGUAGES]),
        CLOCK => spawn(udid, &["read", "-g", FORCE_24]),
        TIME | BATTERY | WIFI => status_bar(udid, &["list"]),
        other => return Err(unsupported(other)),
    })
}

/// The value a read printed; `None` where the preference does not exist.
pub fn parse(key: &str, out: &str, failed: bool) -> Option<String> {
    let out = out.trim();
    match key {
        THEME => matches!(out, "light" | "dark").then(|| out.to_string()),
        FONT => env::category_scale(out),
        LOCALE => out
            .lines()
            .map(|l| {
                l.trim()
                    .trim_matches(|c| c == '"' || c == ',' || c == '(' || c == ')')
            })
            .find(|l| !l.is_empty())
            .and_then(|l| env::check(env::LOCALE, l).ok()),
        CLOCK if failed => None,
        CLOCK => Some(if out == "1" { "24" } else { "12" }.to_string()),
        TIME | BATTERY | WIFI => overrides(out)
            .into_iter()
            .filter_map(Result::ok)
            .find(|o| o.key == key)
            .and_then(|o| o.value),
        _ => None,
    }
}

fn status_bar(udid: &str, args: &[&str]) -> Vec<String> {
    ["status_bar", udid]
        .iter()
        .chain(args)
        .map(|s| s.to_string())
        .collect()
}

/// One line of `simctl status_bar list`: the key `env` pins it as, if one, its value as `env` writes it, and the
/// `override` flags that set it again.
struct Override {
    key: &'static str,
    value: Option<String>,
    flags: Vec<String>,
}

const NETWORKS: [(&str, &str); 11] = [
    ("0", "hide"),
    ("1", "wifi"),
    ("6", "3g"),
    ("7", "4g"),
    ("8", "lte"),
    ("9", "lte-a"),
    ("10", "lte+"),
    ("11", "5g"),
    ("12", "5g+"),
    ("13", "5g-uwb"),
    ("14", "5g-uc"),
];
const WIFI_MODES: [(&str, &str); 3] = [("1", "searching"), ("2", "failed"), ("3", "active")];
const CELL_MODES: [(&str, &str); 4] = [
    ("0", "notSupported"),
    ("1", "searching"),
    ("2", "failed"),
    ("3", "active"),
];
const BATTERY_STATES: [(&str, &str, Charge); 3] = [
    ("0", "discharging", Charge::Unplugged),
    ("1", "charging", Charge::Charging),
    ("2", "charged", Charge::Charged),
];

fn named(table: &[(&str, &'static str)], number: &str) -> Option<&'static str> {
    table.iter().find(|(n, _)| *n == number).map(|(_, w)| *w)
}

fn flags(pairs: &[(&str, &str)]) -> Vec<String> {
    pairs
        .iter()
        .flat_map(|(flag, value)| [flag.to_string(), value.to_string()])
        .collect()
}

/// The overrides a `status_bar list` shows, each `Err` with a line that could not be set again. The numbers it prints
/// are those an iOS 26.5 Simulator printed after setting each name.
fn overrides(listed: &str) -> Vec<Result<Override, String>> {
    listed
        .lines()
        .map(str::trim_start)
        .filter(|l| {
            !l.is_empty()
                && !l.starts_with("Current Status Bar Overrides")
                && !l.chars().all(|c| c == '=')
        })
        .map(|line| override_of(line).ok_or_else(|| line.to_string()))
        .collect()
}

fn override_of(line: &str) -> Option<Override> {
    let (name, rest) = line.split_once(':')?;
    let rest = rest.strip_prefix(' ').unwrap_or(rest);
    let first = rest.split(", ").next()?.trim_end();
    let second = |label: &str| {
        let (found, value) = line.split(", ").nth(1)?.split_once(": ")?;
        (found == label).then(|| value.trim())
    };
    let plain = |key, value, flags| Some(Override { key, value, flags });
    match name {
        "Time" => plain(
            TIME,
            Some(rest.trim_end().to_string()),
            flags(&[("--time", rest.trim_end())]),
        ),
        "DataNetworkType" => plain(
            "",
            None,
            flags(&[("--dataNetwork", named(&NETWORKS, first)?)]),
        ),
        "WiFi Mode" => {
            let bars = second("WiFi Bars")?;
            match named(&WIFI_MODES, first) {
                Some(mode) => plain(
                    WIFI,
                    Some(match mode {
                        "active" => "on".to_string(),
                        "failed" => "off".to_string(),
                        other => other.to_string(),
                    }),
                    flags(&[("--wifiMode", mode), ("--wifiBars", bars)]),
                ),
                None => plain("", None, Vec::new()),
            }
        }
        "Cell Mode" => plain(
            "",
            None,
            flags(&[
                ("--cellularMode", named(&CELL_MODES, first)?),
                ("--cellularBars", second("Cell Bars")?),
            ]),
        ),
        "Operator Name" => plain("", None, flags(&[("--operatorName", rest)])),
        "Battery State" => {
            let level = second("Battery Level")?;
            let (_, state, charge) = BATTERY_STATES.iter().find(|(n, _, _)| *n == first)?;
            plain(
                BATTERY,
                Some(format!("{level}:{}", charge.word())),
                flags(&[("--batteryState", state), ("--batteryLevel", level)]),
            )
        }
        _ => None,
    }
}

fn set_flags(key: &str, value: &str) -> Result<Vec<String>, String> {
    let wrong = || format!("`{value}` is not a {key} env writes");
    Ok(match key {
        TIME => flags(&[("--time", value)]),
        BATTERY => {
            let (level, charge) = env::battery(value).ok_or_else(wrong)?;
            let (_, state, _) = BATTERY_STATES
                .iter()
                .find(|(_, _, c)| *c == charge)
                .ok_or_else(wrong)?;
            flags(&[
                ("--batteryState", state),
                ("--batteryLevel", &level.to_string()),
            ])
        }
        WIFI => match value {
            "on" => flags(&[("--wifiMode", "active"), ("--wifiBars", "3")]),
            "off" => flags(&[("--wifiMode", "failed")]),
            "searching" => flags(&[("--wifiMode", "searching")]),
            _ => return Err(wrong()),
        },
        other => return Err(unsupported(other)),
    })
}

/// The `simctl status_bar` commands that make a status bar holding `listed` hold `puts` of `time`, `battery` and
/// `wifi`. `override` adds to what is there; since nothing takes one override away, taking one away clears the list
/// and sets the others again. Setting only the Wi-Fi mode also lists the data network `wifi`, which goes with it.
pub fn status_bar_writes(
    udid: &str,
    listed: &str,
    puts: &Values,
) -> Result<Vec<Vec<String>>, String> {
    let held = overrides(listed);
    let removed: Vec<&str> = puts
        .iter()
        .filter(|(_, v)| v.is_none())
        .map(|(k, _)| k.as_str())
        .collect();
    let goes = |o: &Override| {
        removed.contains(&o.key)
            || (removed.contains(&WIFI) && o.flags == ["--dataNetwork", "wifi"])
    };
    let clears = held.iter().any(|o| o.as_ref().is_ok_and(goes));
    let mut set = Vec::new();
    let mut commands = Vec::new();
    if clears {
        commands.push(status_bar(udid, &["clear"]));
        for o in held {
            let o = o.map_err(|line| {
                format!(
                    "the status bar also holds `{line}`, which env cannot set again after clearing; `xcrun simctl status_bar {udid} clear` removes every override"
                )
            })?;
            if !goes(&o) && !puts.iter().any(|(k, v)| v.is_some() && k == o.key) {
                set.extend(o.flags);
            }
        }
    }
    for (key, value) in puts {
        if let Some(value) = value {
            set.extend(set_flags(key, value)?);
        }
    }
    if !set.is_empty() {
        let mut command = status_bar(udid, &["override"]);
        command.extend(set);
        commands.push(command);
    }
    Ok(commands)
}

/// What a write of `wanted` reports once the Simulator is read back: it holds the nearest of 12 text sizes, so a font
/// whose nearest size is the one it now holds is reported as the scale that was asked. An instant is listed as the
/// time of day the Mac's time zone gives it, so an instant that was set is reported as asked.
pub fn reported(key: &str, wanted: Option<&str>, read: Option<String>) -> Option<String> {
    match (key, wanted) {
        (FONT, Some(want))
            if read.as_deref() == env::category(want).and_then(env::category_scale).as_deref() =>
        {
            Some(want.to_string())
        }
        (TIME, Some(want)) if read.is_some() && env::unix_ms(want).is_some() => {
            Some(want.to_string())
        }
        _ => read,
    }
}

/// The languages, scripts and regions a runtime has locale data for, read from the names in the table of contents of
/// its ICU data file, `usr/share/icu/icudt*.dat`: a header whose length is its first two bytes, then a count and, for
/// each entry, the offsets of its name and its data, little endian.
#[derive(Default)]
pub struct Locales {
    languages: BTreeSet<String>,
    scripts: BTreeSet<String>,
    regions: BTreeSet<String>,
}

impl Locales {
    /// Those of the runtime whose system folder is `system`; `None` where it has no such file to read.
    pub fn of(system: &Path) -> Option<Locales> {
        let file = std::fs::read_dir(system.join("usr/share/icu"))
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("icudt") && n.ends_with(".dat"))
            })?;
        Locales::read(&std::fs::read(file).ok()?)
    }

    fn read(data: &[u8]) -> Option<Locales> {
        let word = |at: usize| {
            let bytes = data.get(at..at.checked_add(4)?)?;
            Some(u32::from_le_bytes(bytes.try_into().ok()?) as usize)
        };
        let base = usize::from(u16::from_le_bytes(data.get(..2)?.try_into().ok()?));
        let mut found = Locales::default();
        for entry in 0..word(base)? {
            let at = base.checked_add(word(base + 4 + 8 * entry)?)?;
            let name = data.get(at..)?.split(|b| *b == 0).next()?;
            let Some(locale) = std::str::from_utf8(name)
                .ok()
                .and_then(|n| n.split_once('/'))
                .and_then(|(_, n)| n.strip_suffix(".res"))
                .filter(|n| !n.contains('/') && *n != "res_index")
            else {
                continue;
            };
            let mut parts = locale.split('_');
            let Some(language) = parts.next().filter(|l| {
                (2..=3).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_lowercase())
            }) else {
                continue;
            };
            found.languages.insert(language.into());
            for part in parts {
                match part.len() {
                    4 => found.scripts.insert(part.into()),
                    2 | 3 => found.regions.insert(part.into()),
                    _ => false,
                };
            }
        }
        (!found.languages.is_empty()).then_some(found)
    }

    /// What of `locale`, written as `env::check` writes one, the runtime does not have.
    pub fn missing(&self, locale: &str) -> Option<String> {
        let mut parts = locale.split('-');
        let language = parts.next().unwrap_or_default();
        if !self.languages.contains(language) {
            return Some(format!("language `{language}`"));
        }
        parts.find_map(|part| {
            let (kind, known) = if part.len() == 4 {
                ("script", &self.scripts)
            } else {
                ("region", &self.regions)
            };
            (!known.contains(part)).then(|| format!("{kind} `{part}`"))
        })
    }
}

/// Runs one of `write`'s commands. `defaults delete` of a preference that is not there exits 1 (`Domain
/// (kCFPreferencesAnyApplication) not found`), as after a put-back that was stopped halfway; it is done, not failed,
/// when the key cannot be read although the Simulator's global preferences can.
pub async fn run_write<E, F: Future<Output = Result<String, E>>>(
    command: Vec<String>,
    mut run: impl FnMut(Vec<String>) -> F,
) -> Result<(), E> {
    let Err(failed) = run(command.clone()).await else {
        return Ok(());
    };
    if command.get(3).is_none_or(|verb| verb != "delete") {
        return Err(failed);
    }
    let mut read = command;
    read[3] = "read".into();
    if run(read.clone()).await.is_ok() {
        return Err(failed);
    }
    read.pop();
    match run(read).await {
        Ok(_) => Ok(()),
        Err(_) => Err(failed),
    }
}

/// The `simctl` commands that write `value` of `key`; `None` takes the preference away.
pub fn write(udid: &str, key: &str, value: Option<&str>) -> Result<Vec<Vec<String>>, String> {
    Ok(match (key, value) {
        (THEME, Some(v)) => vec![ui(udid, "appearance", Some(v))],
        (FONT, Some(v)) => {
            let category = env::category(v).ok_or_else(|| format!("font={v} is not a scale"))?;
            vec![ui(udid, "content_size", Some(category))]
        }
        (LOCALE, Some(v)) => vec![
            spawn(udid, &["write", "-g", LANGUAGES, "-array", v]),
            spawn(
                udid,
                &["write", "-g", REGION, "-string", &v.replace('-', "_")],
            ),
        ],
        (LOCALE, None) => vec![
            spawn(udid, &["delete", "-g", LANGUAGES]),
            spawn(udid, &["delete", "-g", REGION]),
        ],
        (CLOCK, Some(v)) => vec![spawn(
            udid,
            &[
                "write",
                "-g",
                FORCE_24,
                "-bool",
                if v == "24" { "YES" } else { "NO" },
            ],
        )],
        (CLOCK, None) => vec![spawn(udid, &["delete", "-g", FORCE_24])],
        (THEME | FONT, None) => {
            return Err(format!(
                "{key} has no default to take back to: the Simulator always holds one"
            ));
        }
        (other, _) => return Err(unsupported(other)),
    })
}

fn unsupported(key: &str) -> String {
    match key {
        env::TZ => {
            "tz is not pinned on the Simulator: it takes its time zone from the Mac it runs on"
                .into()
        }
        env::SIZE => "size is not pinned on the Simulator: its screen is its model's; run on a Simulator of the model you need".into(),
        env::ANIMATIONS => {
            "animations are not pinned on iOS: it has no animation scale to set".into()
        }
        other => format!("env has no key `{other}`"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn taking_away_a_preference_that_is_already_gone_is_done_and_a_dead_simulator_is_not() {
        let delete = write("U", "clock", None).unwrap().remove(0);
        for (booted, there, done) in [
            (true, false, true),
            (true, true, false),
            (false, false, false),
        ] {
            let outcome = run_write(delete.clone(), |c| async move {
                match (c[3].as_str(), c.len()) {
                    ("read", 6) if booted && there => Ok(String::new()),
                    ("read", 5) if booted => Ok(String::new()),
                    _ => Err("exit 1"),
                }
            })
            .await;
            assert_eq!(outcome.is_ok(), done, "booted {booted}, there {there}");
        }
        let write = write("U", "theme", Some("dark")).unwrap().remove(0);
        let outcome = run_write(write, |_| async { Err::<String, _>("exit 1") }).await;
        assert!(outcome.is_err());
    }

    fn icu(names: &[&str]) -> Vec<u8> {
        let mut data = vec![0u8; 32];
        data[0] = 32;
        let table = 4 + 8 * names.len();
        data.extend((names.len() as u32).to_le_bytes());
        let mut text = Vec::new();
        for name in names {
            data.extend(((table + text.len()) as u32).to_le_bytes());
            data.extend(0u32.to_le_bytes());
            text.extend(name.bytes());
            text.push(0);
        }
        data.extend(text);
        data
    }

    #[test]
    fn a_locale_the_runtime_has_no_data_for_is_named_by_the_part_it_lacks() {
        let held = Locales::read(&icu(&[
            "icudt78l/de.res",
            "icudt78l/de_CH.res",
            "icudt78l/en_US.res",
            "icudt78l/es_419.res",
            "icudt78l/zh_Hans_CN.res",
            "icudt78l/res_index.res",
            "icudt78l/lang/zz.res",
        ]))
        .unwrap();
        for has in ["de", "de-CH", "de-US", "es-419", "zh-Hans-CN", "zh-Hans"] {
            assert_eq!(held.missing(has), None, "{has}");
        }
        for (locale, lacks) in [
            ("zz", "language `zz`"),
            ("xx-YY", "language `xx`"),
            ("res", "language `res`"),
            ("de-YY", "region `YY`"),
            ("zh-Abcd", "script `Abcd`"),
        ] {
            assert_eq!(held.missing(locale).as_deref(), Some(lacks), "{locale}");
        }
        assert!(Locales::read(&[]).is_none() && Locales::read(&icu(&[])).is_none());
    }

    #[test]
    fn every_value_of_the_example_a_refusal_gives_is_one_the_simulator_takes() {
        for pair in env::WORDS.split(' ') {
            let (key, value) = env::parse(pair).unwrap();
            if key != env::DEMO {
                assert!(write("U", &key, Some(&value)).is_ok(), "{pair}");
            }
        }
    }

    #[test]
    fn what_simctl_and_defaults_print_is_read_as_values() {
        assert_eq!(parse("theme", "dark\n", false).as_deref(), Some("dark"));
        assert_eq!(
            parse("font", "extra-extra-extra-large\n", false).as_deref(),
            Some("1.35")
        );
        assert_eq!(
            parse("locale", "(\n    \"en-GB\"\n)\n", false).as_deref(),
            Some("en-GB")
        );
        assert_eq!(
            parse("locale", "(\n    \"zh-Hans-CN\",\n    \"en\"\n)\n", false).as_deref(),
            Some("zh-Hans-CN")
        );
        assert_eq!(parse("clock", "1\n", false).as_deref(), Some("24"));
        assert_eq!(parse("clock", "0\n", false).as_deref(), Some("12"));
        assert_eq!(parse("clock", "does not exist", true), None);
    }

    #[test]
    fn a_font_the_simulator_holds_as_its_nearest_size_is_reported_as_asked() {
        assert_eq!(
            reported("font", Some("1.3"), Some("1.35".into())).as_deref(),
            Some("1.3")
        );
        assert_eq!(
            reported("font", Some("1.3"), Some("1.0".into())).as_deref(),
            Some("1.0")
        );
        assert_eq!(
            reported("theme", Some("dark"), Some("dark".into())).as_deref(),
            Some("dark")
        );
        assert_eq!(
            reported("font", None, Some("1.0".into())).as_deref(),
            Some("1.0")
        );
        assert!(read("U", "tz").is_err() && read("U", "size").is_err());
    }

    /// Copied from `simctl status_bar list` on an iOS 26.5 Simulator.
    const LISTED: &str = "Current Status Bar Overrides:\n=============================\nTime: 09:41\nDataNetworkType: 1\nWiFi Mode: 2, WiFi Bars: 3\nBattery State: 0, Battery Level: 15, Not Charging: 0\n";
    const DRESSED: &str = "Current Status Bar Overrides:\n=============================\nTime: 09:41\nDataNetworkType: 11\nWiFi Mode: 3, WiFi Bars: 3\nCell Mode: 3, Cell Bars: 4\nOperator Name: \nBattery State: 2, Battery Level: 100, Not Charging: 0\n";
    const EMPTY: &str = "Current Status Bar Overrides:\n=============================\n";

    fn puts(v: &[(&str, Option<&str>)]) -> Values {
        v.iter()
            .map(|(k, v)| (k.to_string(), v.map(str::to_string)))
            .collect()
    }

    #[test]
    fn the_status_bar_list_is_read_as_time_battery_and_wifi() {
        assert_eq!(read("U", "time").unwrap(), ["status_bar", "U", "list"]);
        assert_eq!(parse("time", LISTED, false).as_deref(), Some("09:41"));
        assert_eq!(
            parse("battery", LISTED, false).as_deref(),
            Some("15:unplugged")
        );
        assert_eq!(parse("wifi", LISTED, false).as_deref(), Some("off"));
        assert_eq!(
            parse("battery", DRESSED, false).as_deref(),
            Some("100:charged")
        );
        assert_eq!(parse("wifi", DRESSED, false).as_deref(), Some("on"));
        for key in ["time", "battery", "wifi"] {
            assert_eq!(parse(key, EMPTY, false), None, "{key}");
        }
        assert_eq!(
            reported(
                "time",
                Some("2026-12-01T09:41:00.000Z"),
                Some("09:41".into())
            )
            .as_deref(),
            Some("2026-12-01T09:41:00.000Z")
        );
        assert_eq!(
            reported("time", Some("10:00"), Some("09:41".into())).as_deref(),
            Some("09:41")
        );
        assert_eq!(
            reported("time", Some("2026-12-01T09:41:00.000Z"), None),
            None
        );
    }

    #[test]
    fn the_status_bar_is_set_by_override_and_a_removal_clears_and_sets_the_rest_again() {
        let u = "U";
        assert_eq!(
            status_bar_writes(u, EMPTY, &puts(&[("battery", Some("15:charging"))])).unwrap(),
            [[
                "status_bar",
                u,
                "override",
                "--batteryState",
                "charging",
                "--batteryLevel",
                "15"
            ]]
        );
        let set = status_bar_writes(
            u,
            EMPTY,
            &puts(&[
                ("time", Some("2026-12-01T09:41:00.000+05:30")),
                ("wifi", Some("off")),
            ]),
        )
        .unwrap();
        assert_eq!(
            set,
            [[
                "status_bar",
                u,
                "override",
                "--time",
                "2026-12-01T09:41:00.000+05:30",
                "--wifiMode",
                "failed"
            ]]
        );
        let all = puts(&[("time", None), ("battery", None), ("wifi", None)]);
        assert_eq!(
            status_bar_writes(u, LISTED, &all).unwrap(),
            [["status_bar", u, "clear"]]
        );
        assert!(
            status_bar_writes(u, EMPTY, &all).unwrap().is_empty(),
            "nothing to take away"
        );
        let one = status_bar_writes(u, LISTED, &puts(&[("battery", None)])).unwrap();
        assert_eq!(
            one[1],
            [
                "status_bar",
                u,
                "override",
                "--time",
                "09:41",
                "--dataNetwork",
                "wifi",
                "--wifiMode",
                "failed",
                "--wifiBars",
                "3"
            ]
        );
        let dressed = status_bar_writes(
            u,
            DRESSED,
            &puts(&[("time", None), ("battery", Some("5:unplugged"))]),
        )
        .unwrap();
        assert_eq!(dressed[0], ["status_bar", u, "clear"]);
        assert_eq!(
            dressed[1],
            [
                "status_bar",
                u,
                "override",
                "--dataNetwork",
                "5g",
                "--wifiMode",
                "active",
                "--wifiBars",
                "3",
                "--cellularMode",
                "active",
                "--cellularBars",
                "4",
                "--operatorName",
                "",
                "--batteryState",
                "discharging",
                "--batteryLevel",
                "5"
            ]
        );
        let odd = format!("{EMPTY}Time: 09:41\nSomething New: 4\n");
        assert!(
            status_bar_writes(u, &odd, &puts(&[("time", None)]))
                .unwrap_err()
                .contains("Something New: 4")
        );
        assert!(status_bar_writes(u, &odd, &puts(&[("battery", Some("9:charged"))])).is_ok());
    }

    #[test]
    fn each_value_is_written_the_way_the_simulator_took_it() {
        let u = "UDID";
        assert_eq!(
            write(u, "theme", Some("dark")).unwrap(),
            [["ui", u, "appearance", "dark"]]
        );
        assert_eq!(
            write(u, "font", Some("1.3")).unwrap(),
            [["ui", u, "content_size", "extra-extra-extra-large"]]
        );
        let l = write(u, "locale", Some("de-DE")).unwrap();
        assert_eq!(
            l[0],
            [
                "spawn",
                u,
                "defaults",
                "write",
                "-g",
                "AppleLanguages",
                "-array",
                "de-DE"
            ]
        );
        assert_eq!(
            l[1],
            [
                "spawn",
                u,
                "defaults",
                "write",
                "-g",
                "AppleLocale",
                "-string",
                "de_DE"
            ]
        );
        assert_eq!(
            write(u, "clock", Some("24")).unwrap()[0]
                .last()
                .map(String::as_str),
            Some("YES")
        );
        assert_eq!(write(u, "clock", None).unwrap()[0][3], "delete");
        assert!(
            write(u, "tz", Some("Europe/Berlin"))
                .unwrap_err()
                .contains("time zone from the Mac")
        );
        assert!(
            write(u, "animations", Some("off"))
                .unwrap_err()
                .contains("no animation scale")
        );
    }
}
