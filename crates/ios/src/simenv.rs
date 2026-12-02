//! The environment `env` pins on a Simulator (decision D465): `simctl ui` for the theme and the text size, and the
//! Simulator's global preferences, written with `defaults` inside it, for the language, the region and the 24-hour
//! clock. A running app keeps the language it started with; the next start uses the new one. Each command was run
//! on an iOS 26.5 Simulator (Settings showed `Einstellungen` in dark, in the largest text, with a 22:42 clock).

use std::collections::BTreeSet;
use std::path::Path;

use phonedriver_core::env::{self, CLOCK, FONT, LOCALE, THEME};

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
        _ => None,
    }
}

/// What a write of `wanted` reports once the Simulator is read back: it holds the nearest of 12 text sizes, so a font
/// whose nearest size is the one it now holds is reported as the scale that was asked.
pub fn reported(key: &str, wanted: Option<&str>, read: Option<String>) -> Option<String> {
    match (key, wanted) {
        (FONT, Some(want))
            if read.as_deref() == env::category(want).and_then(env::category_scale).as_deref() =>
        {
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
