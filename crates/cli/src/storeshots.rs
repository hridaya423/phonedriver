//! `store-shots` (decision D471 to D473): the pictures an app store asks for, taken at the marked moments of a saved
//! run, at the store sizes, in each language, with the status bar dressed.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine;
use phonedriver_core::device::png_size;
use serde_json::{Value, json};

use crate::client::{Client, Failure};
use crate::commands::{Globals, Replay, pin_for_a_run, put_back_after_a_run};

pub struct Preset {
    pub name: &'static str,
    pub android: bool,
    pub w: u32,
    pub h: u32,
    pub density: u32,
    pub store: &'static str,
}

/// Portrait sizes from Apple's "Screenshot specifications" (developer.apple.com/help/app-store-connect/reference/app-information/screenshot-specifications,
/// read 2026-12-02) and Google Play's "Add preview assets" (support.google.com/googleplay/android-developer/answer/9866151,
/// read 2026-12-02): Apple takes the listed pixel sizes exactly; Google takes 320 to 3840 px on a side and, for tablets,
/// 16:9 between 1080 and 7680 px.
pub const PRESETS: [Preset; 8] = [
    Preset {
        name: "iphone-6.9",
        android: false,
        w: 1320,
        h: 2868,
        density: 0,
        store: "App Store, iPhone Dynamic Island (large display)",
    },
    Preset {
        name: "iphone-6.7",
        android: false,
        w: 1290,
        h: 2796,
        density: 0,
        store: "App Store, iPhone Dynamic Island (large display)",
    },
    Preset {
        name: "iphone-6.5",
        android: false,
        w: 1284,
        h: 2778,
        density: 0,
        store: "App Store, iPhone Face ID (large display)",
    },
    Preset {
        name: "iphone-6.3",
        android: false,
        w: 1206,
        h: 2622,
        density: 0,
        store: "App Store, iPhone Dynamic Island (medium display), required",
    },
    Preset {
        name: "ipad-13",
        android: false,
        w: 2064,
        h: 2752,
        density: 0,
        store: "App Store, iPad 13-inch, required for iPad apps",
    },
    Preset {
        name: "android-phone",
        android: true,
        w: 1080,
        h: 1920,
        density: 420,
        store: "Google Play, phone, 9:16",
    },
    Preset {
        name: "android-tablet-7",
        android: true,
        w: 1080,
        h: 1920,
        density: 280,
        store: "Google Play, 7-inch tablet, 9:16",
    },
    Preset {
        name: "android-tablet-10",
        android: true,
        w: 1440,
        h: 2560,
        density: 240,
        store: "Google Play, 10-inch tablet, 9:16",
    },
];

pub fn preset(name: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.name == name)
}

pub fn names() -> String {
    PRESETS
        .iter()
        .map(|p| format!("{} ({})", p.name, p.store))
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Clone)]
pub struct Shot {
    pub name: String,
    pub locale: String,
    pub size: String,
    pub file: String,
    pub got: (u32, u32),
    pub want: (u32, u32),
}

/// A shot's name becomes a file name, so it holds no path.
pub fn shot_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        return Ok(());
    }
    Err(format!(
        "`{name}` is not a name for a shot: letters, digits, `-`, `_` and `.`, up to 40"
    ))
}

/// Where a `shot` step puts its picture while `store-shots` replays the run.
pub struct Sink {
    pub dir: PathBuf,
    pub locale: String,
    pub size: String,
    pub want: (u32, u32),
    pub taken: Mutex<Vec<Shot>>,
}

/// The `shot` step: a plain replay passes it by, `store-shots` takes the picture.
pub async fn take(
    sink: Option<&Sink>,
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    params: &Value,
) -> Result<Value, Failure> {
    let name = params["name"].as_str().unwrap_or_default().to_string();
    let Some(sink) = sink else {
        return Ok(
            json!({"summary": format!("shot \"{name}\" passed by: `store-shots` takes it")}),
        );
    };
    shot_name(&name).map_err(Failure::Local)?;
    let r = client
        .call("screenshot", with(json!({"inline": true, "pixels": true})))
        .await?;
    let bytes = r["data_b64"]
        .as_str()
        .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
        .ok_or_else(|| Failure::Local(format!("shot \"{name}\": the device gave no picture")))?;
    let got = png_size(&bytes)
        .ok_or_else(|| Failure::Local(format!("shot \"{name}\": the picture is not a PNG")))?;
    let folder = sink.dir.join(&sink.size).join(&sink.locale);
    std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::write(folder.join(format!("{name}.png")), bytes))
        .map_err(|e| {
            Failure::Local(format!(
                "shot \"{name}\": cannot write {}: {e}",
                folder.display()
            ))
        })?;
    let file = format!("{}/{}/{name}.png", sink.size, sink.locale);
    sink.taken
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Shot {
            name: name.clone(),
            locale: sink.locale.clone(),
            size: sink.size.clone(),
            file: file.clone(),
            got,
            want: sink.want,
        });
    Ok(json!({"summary": format!("shot \"{name}\" -> {file} ({}x{})", got.0, got.1)}))
}

pub struct Args {
    pub file: PathBuf,
    pub sizes: Vec<String>,
    pub locales: Vec<String>,
    pub out: Option<PathBuf>,
    pub vars: Vec<(String, String)>,
}

pub async fn run(client: &mut Client, g: &Globals, args: Args) -> Result<String, Failure> {
    let with = |mut p: Value| {
        if let Some(d) = &g.device {
            p["device"] = json!(d);
        }
        p
    };
    let id = client.call("device", with(json!({}))).await?["device"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let android = id.starts_with("android:");
    let mut sizes: Vec<&'static Preset> = Vec::new();
    for name in &args.sizes {
        let p = preset(name).ok_or_else(|| {
            Failure::Local(format!(
                "`{name}` is not a store size; the sizes are {}",
                names()
            ))
        })?;
        if p.android != android {
            return Err(Failure::Local(format!(
                "{name} is a {} size and this device is {}: {}",
                if p.android {
                    "Google Play"
                } else {
                    "App Store"
                },
                if android {
                    "an Android device"
                } else {
                    "an iPhone or iPad"
                },
                if android {
                    "an Android emulator takes `android-phone`, `android-tablet-7` and `android-tablet-10`"
                } else {
                    "a Simulator or phone has the size of its model: run on the model the size is for"
                }
            )));
        }
        sizes.push(p);
    }
    if sizes.is_empty() {
        let defaults: &[&str] = if android {
            &["android-phone", "android-tablet-10"]
        } else {
            &[]
        };
        sizes = defaults.iter().filter_map(|n| preset(n)).collect();
    }
    if sizes.is_empty() {
        return Err(Failure::Local(format!(
            "store-shots needs `--sizes` for an iPhone or iPad: a device is the size of its model, so name the size this one is ({})",
            names()
        )));
    }
    let locales: Vec<Option<String>> = if args.locales.is_empty() {
        vec![None]
    } else {
        args.locales.iter().cloned().map(Some).collect()
    };
    for l in &args.locales {
        phonedriver_core::env::check("locale", l).map_err(Failure::Local)?;
    }
    if !Replay::read(&args.file, 1, args.vars.clone())?
        .steps
        .iter()
        .any(|s| s["method"] == "shot")
    {
        return Err(Failure::Local(format!(
            "{} has no `shot` step, so there is no picture to take: mark each moment with `phonedriver store-shots mark <name>` before `save`",
            args.file.display()
        )));
    }
    let base = crate::envfile::chosen(&args.file, None, false)
        .map_err(Failure::Local)?
        .map(|(_, pairs)| pairs)
        .unwrap_or_default();
    let out = args.out.clone().unwrap_or_else(|| {
        PathBuf::from(format!(
            "store-shots-{}",
            args.file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("run")
        ))
    });
    std::fs::create_dir_all(&out)
        .map_err(|e| Failure::Local(format!("cannot create {}: {e}", out.display())))?;
    let act = |action: Value| with(json!({"action": action, "settle": true}));
    let mut shots: Vec<Shot> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for locale in &locales {
        for size in &sizes {
            let mut pairs: Vec<(String, String)> = base
                .iter()
                .filter(|(k, _)| !matches!(k.as_str(), "locale" | "size" | "demo"))
                .cloned()
                .collect();
            if let Some(l) = locale {
                pairs.push((
                    "locale".into(),
                    phonedriver_core::env::check("locale", l).map_err(Failure::Local)?,
                ));
            }
            if size.android {
                pairs.push((
                    "size".into(),
                    format!("{}x{}@{}", size.w, size.h, size.density),
                ));
            }
            pairs.push(("demo".into(), "on".into()));
            let tag = format!("{} {}", size.name, locale.as_deref().unwrap_or("as is"));
            pin_for_a_run(client, &with, Path::new("this picture"), &pairs).await?;
            let mut run = match Replay::read(&args.file, 1, args.vars.clone()) {
                Ok(run) => run,
                Err(f) => {
                    let _ = put_back_after_a_run(client, &with).await;
                    return Err(f);
                }
            };
            run.shots = Some(Sink {
                dir: out.clone(),
                locale: locale.clone().unwrap_or_else(|| "default".into()),
                size: size.name.to_string(),
                want: (size.w, size.h),
                taken: Mutex::new(Vec::new()),
            });
            let played = run.play(client, &act, &with, true).await;
            let back = put_back_after_a_run(client, &with).await;
            let taken = run
                .shots
                .take()
                .map(|s| s.taken.into_inner().unwrap_or_else(|e| e.into_inner()))
                .unwrap_or_default();
            if let Err(f) = played {
                notes.push(format!(
                    "{tag}: {}",
                    f.message().lines().next().unwrap_or_default()
                ));
            }
            if let Err(why) = back {
                notes.push(format!("{tag}: {why}"));
            }
            shots.extend(taken);
        }
    }
    let right = shots.iter().filter(|s| s.got == s.want).count();
    let manifest = json!({
        "run": args.file.display().to_string(),
        "device": id,
        "shots": shots.iter().map(|s| json!({
            "name": s.name, "locale": s.locale, "size": s.size, "file": s.file,
            "width": s.got.0, "height": s.got.1, "expected": [s.want.0, s.want.1],
            "exact": s.got == s.want,
        })).collect::<Vec<_>>(),
    });
    std::fs::write(
        out.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap_or_default(),
    )
    .map_err(|e| Failure::Local(format!("cannot write the manifest: {e}")))?;
    if g.json {
        return answer(manifest.to_string(), &notes);
    }
    let mut lines = vec![format!(
        "store-shots {} · {} in {}/ · {right} at the store size{} · manifest.json",
        args.file.display(),
        phonedriver_core::render::plural(shots.len() as u64, "picture"),
        out.display(),
        if right == shots.len() {
            String::new()
        } else {
            format!(", {} not", shots.len() - right)
        }
    )];
    for s in shots.iter().filter(|s| s.got != s.want) {
        lines.push(format!(
            "not the size: {} is {}x{}, {} takes {}x{}",
            s.file, s.got.0, s.got.1, s.size, s.want.0, s.want.1
        ));
    }
    lines.extend(notes.iter().cloned());
    answer(lines.join("\n"), &notes)
}

fn answer(said: String, failures: &[String]) -> Result<String, Failure> {
    if failures.is_empty() {
        Ok(said)
    } else {
        Err(Failure::Report(said))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_png_header_gives_its_size() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(1320u32.to_be_bytes());
        png.extend(2868u32.to_be_bytes());
        assert_eq!(png_size(&png), Some((1320, 2868)));
        assert_eq!(png_size(b"not a png at all, not at all"), None);
    }

    #[test]
    fn every_store_size_has_a_name_and_the_android_ones_a_density() {
        assert_eq!(preset("iphone-6.9").map(|p| (p.w, p.h)), Some((1320, 2868)));
        assert_eq!(preset("ipad-13").map(|p| (p.w, p.h)), Some((2064, 2752)));
        assert!(
            PRESETS
                .iter()
                .filter(|p| p.android)
                .all(|p| p.density > 0 && p.w * 16 == p.h * 9)
        );
        assert!(preset("iphone-9").is_none());
    }
}
