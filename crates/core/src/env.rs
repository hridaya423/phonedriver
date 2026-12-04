//! The environment a saved run depends on (decision D465): the keys `env` pins, how a value is written, and the
//! steps a device is given to read or write them.

use serde::{Deserialize, Serialize};

pub const LOCALE: &str = "locale";
pub const TZ: &str = "tz";
pub const CLOCK: &str = "clock";
pub const FONT: &str = "font";
pub const THEME: &str = "theme";
pub const ANIMATIONS: &str = "animations";
/// The screen as `1080x1920@420`: its pixels and its density, on an Android emulator.
pub const SIZE: &str = "size";
/// The status bar's clock, as `09:41` or as an instant that the device shows in its own time zone.
pub const TIME: &str = "time";
/// The battery as `<level>:<unplugged|charging|charged>`.
pub const BATTERY: &str = "battery";
pub const WIFI: &str = "wifi";
/// The status bar dressing of `demo on`, which keeps its own record and is pinned and put back through `demo`.
pub const DEMO: &str = "demo";

/// The keys a device reads and writes, in the order a reply lists them.
pub const KEYS: [&str; 10] = [
    LOCALE, TZ, CLOCK, FONT, THEME, ANIMATIONS, SIZE, TIME, BATTERY, WIFI,
];

/// Whether the status bar `demo` dresses is where `key` is held: the time everywhere, and on the iOS Simulator the
/// battery and Wi-Fi too, which it can only show there.
pub fn on_status_bar(key: &str, simulator: bool) -> bool {
    key == TIME || (simulator && (key == BATTERY || key == WIFI))
}

/// Pairs an Android emulator and the iOS Simulator both take, for a refusal to offer.
pub const WORDS: &str = "locale=de-DE clock=24 font=1.3 theme=dark demo=on";

/// A value as the device holds it: `None` where the device holds none, so that putting it back deletes the value.
pub type Values = Vec<(String, Option<String>)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvStep {
    /// Whether the device has each value, asked before anything is written; answers nothing.
    Check(Values),
    /// What each key is now.
    Read(Vec<String>),
    /// Writes each key, `None` taking the value away, and answers what each is afterwards.
    Put(Values),
}

/// One pinned key: what it was before the first pin, and what the pin wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    pub key: String,
    pub was: Option<String>,
    pub set: String,
}

/// The text of a value for a person: `default` where the device holds none.
pub fn shown(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or("default")
}

/// Splits `key=value` and checks the pair, answering the key and the value in the form a device is given.
pub fn parse(pair: &str) -> Result<(String, String), String> {
    let (key, value) = pair
        .split_once('=')
        .ok_or_else(|| format!("`{pair}` is not key=value; for example {WORDS}"))?;
    let key = key.trim().to_ascii_lowercase();
    let value = value.trim();
    if key == DEMO {
        return match value {
            "on" | "off" => Ok((key, value.to_string())),
            _ => Err("demo takes on or off: `demo=on`".into()),
        };
    }
    check(&key, value).map(|v| (key, v))
}

/// A value of `key` in the form a device is given, or why it is not one.
pub fn check(key: &str, value: &str) -> Result<String, String> {
    let wrong = |what: &str| format!("{key}={value}: {what}");
    match key {
        LOCALE => locale(value).ok_or_else(|| {
            wrong("a locale is a language, then a script or a region: `de`, `de-DE`, `zh-Hans-CN`")
        }),
        TZ => {
            let plain = !value.is_empty()
                && value.len() <= 64
                && value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '+' | '-'));
            if plain && (value.contains('/') || value == "UTC") {
                Ok(value.to_string())
            } else {
                Err(wrong(
                    "a time zone is a name from the tz database, on an Android emulator: `Europe/Berlin`, `Asia/Kolkata`, `UTC`",
                ))
            }
        }
        CLOCK => match value {
            "12" | "24" => Ok(value.to_string()),
            _ => Err(wrong("the clock is 12 or 24 hours: `clock=24`")),
        },
        FONT => value
            .parse::<f32>()
            .ok()
            .filter(|f| (0.5..=3.0).contains(f))
            .map(scale)
            .ok_or_else(|| {
                wrong("a font scale is a number from 0.5 to 3, where 1 is the default: `font=1.3`")
            }),
        THEME => match value {
            "light" | "dark" => Ok(value.to_string()),
            _ => Err(wrong("the theme is light or dark: `theme=dark`")),
        },
        ANIMATIONS => match value {
            "on" | "off" => Ok(value.to_string()),
            _ => Err(wrong(
                "animations, which an Android emulator pins, are on or off",
            )),
        },
        SIZE => {
            let ok = value.split_once('@').is_some_and(|(px, dpi)| {
                px.split_once('x').is_some_and(|(w, h)| {
                    [w, h, dpi].iter().all(|n| {
                        !n.is_empty() && n.len() <= 5 && n.chars().all(|c| c.is_ascii_digit())
                    })
                })
            });
            if ok {
                Ok(value.to_string())
            } else {
                Err(wrong(
                    "a size is pixels and density, `<width>x<height>@<density>`, and only an Android emulator takes one",
                ))
            }
        }
        TIME => time(value).ok_or_else(|| {
            wrong("a time is a clock, `9:41`, or an instant with its zone, `2026-12-01T09:41:00Z`")
        }),
        BATTERY => battery(value)
            .map(|(level, charge)| format!("{level}:{}", charge.word()))
            .ok_or_else(|| {
                wrong(
                    "a battery is a level from 0 to 100, then `:unplugged` (the default), `:charging` or `:charged`: `battery=15`",
                )
            }),
        WIFI => match value {
            "on" | "off" => Ok(value.to_string()),
            _ => Err(wrong("wifi is on or off: `wifi=off`")),
        },
        _ => Err(format!(
            "`{key}` is not a key env pins; the keys are {}, {DEMO}",
            KEYS.join(", ")
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Charge {
    Unplugged,
    Charging,
    /// Plugged in and full.
    Charged,
}

impl Charge {
    pub fn word(self) -> &'static str {
        match self {
            Charge::Unplugged => "unplugged",
            Charge::Charging => "charging",
            Charge::Charged => "charged",
        }
    }
}

/// A battery's level and charge: `15`, `15:unplugged`, `100:charging`.
pub fn battery(value: &str) -> Option<(u8, Charge)> {
    let (level, charge) = match value.split_once(':') {
        Some((level, charge)) => {
            let charge = [Charge::Unplugged, Charge::Charging, Charge::Charged]
                .into_iter()
                .find(|c| c.word().eq_ignore_ascii_case(charge))?;
            (level, charge)
        }
        None => (value, Charge::Unplugged),
    };
    let level = digits(level, 1..=3)?;
    (level <= 100).then_some((level as u8, charge))
}

fn digits(text: &str, count: std::ops::RangeInclusive<usize>) -> Option<u32> {
    (count.contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())?
}

fn clock(text: &str) -> Option<(u32, u32)> {
    let (h, m) = text.split_once(':')?;
    let (h, m) = (digits(h, 1..=2)?, digits(m, 2..=2)?);
    (h < 24 && m < 60).then_some((h, m))
}

fn time(value: &str) -> Option<String> {
    match value.contains('T') {
        true => instant(value).map(|(written, _)| written),
        false => clock(value).map(|(h, m)| format!("{h:02}:{m:02}")),
    }
}

/// The milliseconds since 1970 of a `time` written as an instant; `None` for a clock such as `09:41`.
pub fn unix_ms(value: &str) -> Option<i64> {
    instant(value).map(|(_, ms)| ms)
}

/// `YYYY-MM-DDTHH:MM[:SS[.F]]` then `Z` or `±HH:MM`, written with seconds and milliseconds, which
/// `simctl status_bar` needs, and the milliseconds since 1970 it names.
fn instant(value: &str) -> Option<(String, i64)> {
    let (date, rest) = value.split_once('T')?;
    let (body, zone, offset) = match rest.strip_suffix('Z') {
        Some(body) => (body, "Z".to_string(), 0),
        None => {
            let at = rest.rfind(['+', '-'])?;
            let (body, zone) = rest.split_at(at);
            let (sign, hm) = zone.split_at(1);
            let (h, m) = clock(hm).filter(|_| hm.len() == 5)?;
            let minutes = i64::from(h * 60 + m);
            let offset = if sign == "-" { -minutes } else { minutes };
            (body, zone.to_string(), offset)
        }
    };
    let mut date = date.split('-');
    let year = digits(date.next()?, 4..=4)?;
    let month = digits(date.next()?, 2..=2)?;
    let day = digits(date.next()?, 2..=2)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if date.next().is_some() || !(1..=days).contains(&day) {
        return None;
    }
    let mut parts = body.splitn(3, ':');
    let (h, m) = (parts.next()?, parts.next()?);
    let (h, m) = clock(&format!("{h}:{m}")).filter(|_| h.len() == 2)?;
    let (second, milli) = match parts.next() {
        None => (0, 0),
        Some(seconds) => {
            let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, "0"));
            digits(fraction, 1..=9)?;
            let milli: u32 = format!("{fraction:0<3}")[..3].parse().ok()?;
            (digits(whole, 2..=2).filter(|s| *s < 60)?, milli)
        }
    };
    let (y, mo) = match month {
        1 | 2 => (i64::from(year) - 1, i64::from(month) + 9),
        _ => (i64::from(year), i64::from(month) - 3),
    };
    let era = y.div_euclid(400);
    let of_era = y.rem_euclid(400);
    let of_year = (153 * mo + 2) / 5 + i64::from(day) - 1;
    let since_1970 = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
    let seconds = since_1970 * 86_400 + i64::from(h * 3600 + m * 60 + second) - offset * 60;
    Some((
        format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{second:02}.{milli:03}{zone}"),
        seconds * 1000 + i64::from(milli),
    ))
}

/// `de_de` and `DE-de` as `de-DE`; `zh-hans-cn` as `zh-Hans-CN`.
fn locale(value: &str) -> Option<String> {
    let parts: Vec<&str> = value.split(['-', '_']).collect();
    let (language, rest) = parts.split_first()?;
    if !(2..=3).contains(&language.len()) || !language.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let mut out = vec![language.to_ascii_lowercase()];
    for (i, part) in rest.iter().enumerate() {
        let letters = part.chars().all(|c| c.is_ascii_alphabetic());
        match part.len() {
            4 if letters && i == 0 => {
                let (a, b) = part.split_at(1);
                out.push(format!(
                    "{}{}",
                    a.to_ascii_uppercase(),
                    b.to_ascii_lowercase()
                ));
            }
            2 if letters && i + 1 == rest.len() => out.push(part.to_ascii_uppercase()),
            3 if part.chars().all(|c| c.is_ascii_digit()) && i + 1 == rest.len() => {
                out.push((*part).to_string());
            }
            _ => return None,
        }
    }
    Some(out.join("-"))
}

/// A font scale as one number: `1.3`, `2.0`, `0.85`.
pub fn scale(f: f32) -> String {
    let text = format!("{f:.2}");
    let text = text.trim_end_matches('0');
    if text.ends_with('.') {
        format!("{text}0")
    } else {
        text.to_string()
    }
}

/// How far two scales may differ and still be the same one: a device keeps three decimals.
pub fn same_scale(a: &str, b: &str) -> bool {
    matches!((a.parse::<f32>(), b.parse::<f32>()), (Ok(a), Ok(b)) if (a - b).abs() < 0.005)
}

/// Whether the device reports `got` for a pinned `want`.
pub fn holds(key: &str, want: &str, got: &Option<String>) -> bool {
    let Some(got) = got else {
        return false;
    };
    match key {
        FONT => same_scale(want, got),
        _ => want == got,
    }
}

/// The text size categories of iOS and the scale each gives the body text (17 points at the default `large`).
pub const CATEGORIES: [(&str, f32); 12] = [
    ("extra-small", 0.82),
    ("small", 0.88),
    ("medium", 0.94),
    ("large", 1.0),
    ("extra-large", 1.12),
    ("extra-extra-large", 1.24),
    ("extra-extra-extra-large", 1.35),
    ("accessibility-medium", 1.65),
    ("accessibility-large", 1.94),
    ("accessibility-extra-large", 2.35),
    ("accessibility-extra-extra-large", 2.76),
    ("accessibility-extra-extra-extra-large", 3.12),
];

/// The category whose scale is nearest `scale`, which `simctl ui content_size` takes.
pub fn category(scale_text: &str) -> Option<&'static str> {
    let want: f32 = scale_text.parse().ok()?;
    CATEGORIES
        .iter()
        .min_by(|a, b| (a.1 - want).abs().total_cmp(&(b.1 - want).abs()))
        .map(|c| c.0)
}

/// The scale a category stands for, as `check` writes one.
pub fn category_scale(name: &str) -> Option<String> {
    CATEGORIES.iter().find(|c| c.0 == name).map(|c| scale(c.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pair_is_written_the_way_a_device_is_given_it() {
        assert_eq!(
            parse("locale=de_de").unwrap(),
            ("locale".into(), "de-DE".into())
        );
        assert_eq!(parse("Locale=zh-hans-cn").unwrap().1, "zh-Hans-CN");
        assert_eq!(parse("locale=es-419").unwrap().1, "es-419");
        assert_eq!(parse("font=1.30").unwrap().1, "1.3");
        assert_eq!(parse("font=2").unwrap().1, "2.0");
        assert_eq!(parse("tz=Europe/Berlin").unwrap().1, "Europe/Berlin");
        assert_eq!(parse("tz=UTC").unwrap().1, "UTC");
        assert_eq!(parse("demo=on").unwrap(), ("demo".into(), "on".into()));
        assert_eq!(parse("size=1080x1920@420").unwrap().1, "1080x1920@420");
    }

    #[test]
    fn a_time_is_a_wall_clock_or_an_instant_written_one_way() {
        for (given, written) in [
            ("time=9:41", "09:41"),
            ("time=23:59", "23:59"),
            ("time=00:00", "00:00"),
            ("time=2026-12-01T09:41:00Z", "2026-12-01T09:41:00.000Z"),
            ("time=2026-12-01T09:41Z", "2026-12-01T09:41:00.000Z"),
            (
                "time=2026-12-01T09:41+05:30",
                "2026-12-01T09:41:00.000+05:30",
            ),
            (
                "time=2024-02-29T23:59:59.25-08:00",
                "2024-02-29T23:59:59.250-08:00",
            ),
        ] {
            assert_eq!(
                parse(given).unwrap(),
                ("time".into(), written.into()),
                "{given}"
            );
        }
        for wrong in [
            "24:00",
            "9:60",
            "941",
            "09:41:00",
            "2026-12-01",
            "2026-12-01T09:41:00",
            "2026-13-01T09:41Z",
            "2026-02-29T10:00Z",
            "2026-12-01T25:00Z",
            "2026-12-01T09:41+24:00",
            "09:41; reboot",
            "",
        ] {
            let why = parse(&format!("time={wrong}")).unwrap_err();
            assert!(why.contains("a time is"), "{wrong}: {why}");
        }
    }

    #[test]
    fn an_instant_names_its_milliseconds_since_1970() {
        for (value, ms) in [
            ("2026-12-01T09:41:00Z", 1_796_118_060_000),
            ("2026-12-01T09:41+05:30", 1_796_098_260_000),
            ("2024-02-29T23:59:59.25-08:00", 1_709_279_999_250),
            ("2000-03-01T00:00Z", 951_868_800_000),
            ("1969-12-31T23:59Z", -60_000),
        ] {
            assert_eq!(unix_ms(value), Some(ms), "{value}");
            let written = check(TIME, value).unwrap();
            assert_eq!(check(TIME, &written).unwrap(), written);
            assert_eq!(unix_ms(&written), Some(ms), "{written}");
        }
        assert_eq!(unix_ms("09:41"), None);
        assert!(on_status_bar(TIME, false) && on_status_bar(WIFI, true));
        assert!(!on_status_bar(BATTERY, false) && !on_status_bar(THEME, true));
    }

    #[test]
    fn a_battery_is_a_level_and_unplugged_unless_it_says_otherwise() {
        for (given, written) in [
            ("battery=50", "50:unplugged"),
            ("battery=0", "0:unplugged"),
            ("battery=015:Unplugged", "15:unplugged"),
            ("battery=100:charging", "100:charging"),
            ("battery=100:charged", "100:charged"),
        ] {
            assert_eq!(parse(given).unwrap().1, written, "{given}");
        }
        for wrong in [
            "101",
            "-1",
            "",
            "full",
            "50:",
            "50:full",
            "+5",
            "50:charging; rm",
        ] {
            let why = parse(&format!("battery={wrong}")).unwrap_err();
            assert!(why.contains("a battery is"), "{wrong}: {why}");
        }
        assert_eq!(parse("wifi=on").unwrap().1, "on");
        assert_eq!(parse("WiFi=off").unwrap(), ("wifi".into(), "off".into()));
        assert!(
            parse("wifi=maybe")
                .unwrap_err()
                .contains("wifi is on or off")
        );
    }

    #[test]
    fn a_wrong_pair_says_what_it_was_and_what_is_right() {
        for (pair, said) in [
            ("locale", "key=value"),
            ("locale=german", "a locale is"),
            ("locale=de-D", "a locale is"),
            ("tz=Berlin", "a time zone is"),
            ("tz=Europe/Berlin; rm", "a time zone is"),
            ("clock=13", "12 or 24"),
            ("font=9", "from 0.5 to 3"),
            ("font=big", "from 0.5 to 3"),
            ("theme=blue", "light or dark"),
            ("animations=slow", "on or off"),
            ("demo=maybe", "on or off"),
            ("size=1080x1920", "pixels and density"),
            ("volume=5", "not a key env pins"),
        ] {
            let why = parse(pair).unwrap_err();
            assert!(why.contains(said), "{pair}: {why}");
        }
    }

    #[test]
    fn a_refusal_offers_no_value_that_a_simulator_would_then_refuse() {
        let why = parse("size=1080x1920").unwrap_err();
        assert!(!why.contains("@420"), "{why}");
        for pair in ["size=1080x1920", "tz=Berlin", "animations=slow"] {
            let why = parse(pair).unwrap_err();
            assert!(why.contains("Android emulator"), "{pair}: {why}");
        }
    }

    #[test]
    fn a_font_scale_matches_the_one_a_device_reports() {
        assert!(holds(FONT, "1.3", &Some("1.3000001".into())));
        assert!(!holds(FONT, "1.3", &Some("1.15".into())));
        assert!(!holds(THEME, "dark", &None));
    }

    #[test]
    fn a_scale_has_the_nearest_ios_category_and_every_category_comes_back_as_itself() {
        assert_eq!(category("1.0"), Some("large"));
        assert_eq!(category("1.3"), Some("extra-extra-extra-large"));
        assert_eq!(
            category("3.0"),
            Some("accessibility-extra-extra-extra-large")
        );
        for (name, _) in CATEGORIES {
            assert_eq!(category(&category_scale(name).unwrap()), Some(name));
        }
    }
}
