//! `heatmap` (decision D540 to D543): every tap of recorded runs drawn on the screens it landed on, with the spots
//! tapped to no effect marked. It reads what the daemon's traces already keep (the touch of each tap, the reply, and,
//! with `PHONEDRIVER_TRACE_SCREENS=1`, the screenshots) and records nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use phonedriver_video::heat::{self, Kind, Panel, Spot};
use serde_json::Value;

/// A spot is taps within this many points of its centre.
pub(crate) const SPOT_RADIUS: f32 = 40.0;
/// A rage-tap is this many taps that changed nothing...
pub(crate) const RAGE_TAPS: usize = 3;
/// ... within this many milliseconds.
pub(crate) const RAGE_WITHIN_MS: u64 = 2000;
/// The screens drawn, the busiest first; the others are counted in the report.
const PANELS_MAX: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub struct Tap {
    pub x: f32,
    pub y: f32,
    pub t: u64,
    pub changed: bool,
    pub label: Option<String>,
    pub screen: Option<PathBuf>,
    pub run: String,
    pub device: Option<String>,
}

fn drew_nothing(reply: &str) -> bool {
    let reply = reply.to_lowercase();
    ["no change", "nothing changed", "nothing was drawn"]
        .iter()
        .any(|p| reply.contains(p))
}

fn quoted(reply: &str) -> Option<String> {
    let start = reply.find('"')? + 1;
    let end = reply[start..].find('"')? + start;
    Some(reply[start..end].to_string()).filter(|t| !t.is_empty())
}

/// Whether a traced `screenshot` call kept the whole screen at one pixel a point, which a tap's place is measured in.
/// A cut-out and a `store-shots` picture at the screen's own pixels are neither (D666).
fn whole_in_points(params: &Value) -> bool {
    params["within"].is_null()
        && ["unlabeled", "unexplained", "pixels"]
            .iter()
            .all(|flag| params[flag] != true)
}

/// Whether a traced touch went down and up at one place: the drags a `tap` makes to find its text are touches too.
fn tapped(touch: &Value) -> bool {
    touch["sent"] != false
        && touch["from"][0].is_number()
        && (touch["to"].is_null() || touch["to"] == touch["from"])
}

/// Whether a traced touch went down at one place and lifted at another.
fn dragged(touch: &Value) -> bool {
    touch["sent"] != false && touch["to"][0].is_number() && touch["to"] != touch["from"]
}

/// Whether a call left a picture taken before it behind: it reached another screen, a drag of it moved this one, or
/// it failed after it touched the screen, which it may have changed (D691).
fn moved_on(line: &Value, method: &str) -> bool {
    let acted = line["touches"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["sent"] != false && t["from"][0].is_number())
        .any(|t| line["ok"] != true || pulled(line, method, t));
    line["new_screen"] == true || acted
}

/// Whether a touch was a drag that moved the screen: one a `tap` made to find its text, or one that changed what the
/// screen shows.
fn pulled(line: &Value, method: &str, touch: &Value) -> bool {
    dragged(touch)
        && (tap_of(line, method, touch).is_some()
            || touch["changed"].as_bool().or(line["changed"].as_bool()) != Some(false))
}

/// The tap that made a touch: the call's own action, or the step of a `batch` that the daemon marked it with, which
/// it does only for a step that ran (D668).
fn tap_of<'a>(line: &'a Value, method: &str, touch: &Value) -> Option<&'a Value> {
    let action = match method {
        "batch" => &line["params"]["steps"][usize::try_from(touch["step"].as_u64()?).ok()?],
        _ => &line["params"]["action"],
    };
    (action["kind"] == "tap").then_some(action)
}

/// The taps of one trace file, each with the newest screenshot the trace kept before it.
pub fn read_trace(text: &str, dir: &Path, run: &str) -> Vec<Tap> {
    let mut taps = Vec::new();
    let mut screens: BTreeMap<Option<String>, PathBuf> = BTreeMap::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let device = v["device"].as_str().map(str::to_string);
        match v["method"].as_str() {
            Some("screenshot") if whole_in_points(&v["params"]) => {
                if let Some(name) = v["screen"].as_str() {
                    screens.insert(device.clone(), dir.join(name));
                }
            }
            Some(method @ ("act" | "batch")) if v["ok"] == true => {
                let touches: Vec<&Value> = v["touches"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|t| tapped(t) && tap_of(&v, method, t).is_some())
                    .collect();
                let pulled_at = v["touches"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|t| pulled(&v, method, t))
                    .map(|t| t["at_ms"].as_u64().unwrap_or(0));
                let last = touches.iter().filter_map(|t| t["at_ms"].as_u64()).max();
                let reply = v["reply"].as_str().unwrap_or_default();
                let at = v["t"].as_u64().unwrap_or(0);
                for touch in &touches {
                    let Some(action) = tap_of(&v, method, touch) else {
                        continue;
                    };
                    let changed = touch["changed"]
                        .as_bool()
                        .or_else(|| v["changed"].as_bool())
                        .unwrap_or(!drew_nothing(reply));
                    let alone = touches
                        .iter()
                        .filter(|t| t["step"] == touch["step"])
                        .count()
                        == 1;
                    let each = match alone {
                        true => action["count"].as_u64().unwrap_or(1).max(1),
                        false => 1,
                    };
                    let after = match (last, touch["at_ms"].as_u64()) {
                        (Some(last), Some(own)) => last - own,
                        _ => 0,
                    };
                    let tap = Tap {
                        x: touch["from"][0].as_f64().unwrap_or(0.0) as f32,
                        y: touch["from"][1].as_f64().unwrap_or(0.0) as f32,
                        t: at.saturating_sub(after),
                        changed,
                        label: quoted(reply),
                        screen: screens
                            .get(&device)
                            .filter(|_| {
                                touch["after_new_screen"] != true
                                    && pulled_at
                                        .is_none_or(|at| touch["at_ms"].as_u64().unwrap_or(0) < at)
                            })
                            .cloned(),
                        run: run.to_string(),
                        device: device.clone(),
                    };
                    taps.extend(std::iter::repeat_n(tap, each as usize));
                }
            }
            _ => {}
        }
        if moved_on(&v, v["method"].as_str().unwrap_or_default()) {
            screens.remove(&device);
        }
    }
    taps
}

pub struct Found {
    pub spot: Spot,
    pub label: Option<String>,
    pub runs: usize,
}

/// The spots of some taps: taps within [`SPOT_RADIUS`] of one another, each with its kind.
pub fn spots(taps: &[&Tap]) -> Vec<Found> {
    let mut groups: Vec<Vec<&Tap>> = Vec::new();
    for tap in taps {
        let near = groups.iter_mut().find(|g| {
            let (cx, cy) = centre(g);
            ((tap.x - cx).powi(2) + (tap.y - cy).powi(2)).sqrt() <= SPOT_RADIUS
        });
        match near {
            Some(g) => g.push(tap),
            None => groups.push(vec![tap]),
        }
    }
    groups
        .into_iter()
        .map(|mut g| {
            let (x, y) = centre(&g);
            g.sort_by_key(|t| t.t);
            let silent = g.iter().filter(|t| !t.changed).count();
            let mut hands: BTreeMap<(&str, Option<&str>), Vec<&Tap>> = BTreeMap::new();
            for &t in &g {
                hands
                    .entry((t.run.as_str(), t.device.as_deref()))
                    .or_default()
                    .push(t);
            }
            let rage = hands.values().any(|one| {
                one.windows(RAGE_TAPS).any(|w| {
                    w.iter().all(|t| !t.changed) && w[RAGE_TAPS - 1].t - w[0].t <= RAGE_WITHIN_MS
                })
            });
            let kind = if rage {
                Kind::Rage
            } else if silent == g.len() {
                Kind::Dead
            } else {
                Kind::Tap
            };
            let mut labels: BTreeMap<&str, usize> = BTreeMap::new();
            for t in &g {
                if let Some(l) = &t.label {
                    *labels.entry(l).or_default() += 1;
                }
            }
            let mut runs: Vec<&str> = g.iter().map(|t| t.run.as_str()).collect();
            runs.sort();
            runs.dedup();
            Found {
                spot: Spot {
                    x,
                    y,
                    taps: g.len() as u32,
                    kind,
                },
                label: labels
                    .into_iter()
                    .max_by_key(|(_, n)| *n)
                    .map(|(l, _)| l.to_string()),
                runs: runs.len(),
            }
        })
        .collect()
}

fn centre(g: &[&Tap]) -> (f32, f32) {
    let n = g.len() as f32;
    (
        g.iter().map(|t| t.x).sum::<f32>() / n,
        g.iter().map(|t| t.y).sum::<f32>() / n,
    )
}

/// The trace files an argument names: a file, a folder of them, or the id of one in the daemon's folder.
fn files(arg: &Path, traces: &Path) -> Result<Vec<PathBuf>, String> {
    let named = if arg.is_dir() {
        let mut all: Vec<PathBuf> = std::fs::read_dir(arg)
            .map_err(|e| format!("cannot read {}: {e}", arg.display()))?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
            .collect();
        all.sort();
        all
    } else if arg.is_file() {
        vec![arg.to_path_buf()]
    } else {
        let id = traces.join(format!("{}.jsonl", arg.display()));
        if id.is_file() {
            vec![id]
        } else {
            return Err(format!(
                "{} is no trace file, folder or trace id (the daemon keeps traces in {})",
                arg.display(),
                traces.display()
            ));
        }
    };
    Ok(named)
}

struct Screen {
    png: Option<Vec<u8>>,
    size: Option<(u32, u32)>,
    signature: Vec<u8>,
    taps: Vec<Tap>,
}

pub fn run(inputs: &[PathBuf], out: &Path, traces: &Path) -> Result<String, String> {
    let inputs: Vec<PathBuf> = if inputs.is_empty() {
        vec![traces.to_path_buf()]
    } else {
        inputs.to_vec()
    };
    let mut taps: Vec<Tap> = Vec::new();
    let mut runs = 0usize;
    for arg in &inputs {
        for file in files(arg, traces)? {
            let text = std::fs::read_to_string(&file)
                .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
            let dir = file.parent().unwrap_or(Path::new("."));
            let id = file
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let mut found = read_trace(&text, dir, &id);
            if !found.is_empty() {
                runs += 1;
            }
            taps.append(&mut found);
        }
    }
    if taps.is_empty() {
        return Err("no tap in those traces: a trace keeps the touch of each tap the daemon sent. Run the flow, then `phonedriver heatmap` them; start the daemon with `PHONEDRIVER_TRACE_SCREENS=1` for the screens under the spots".into());
    }
    let mut screens: Vec<Screen> = Vec::new();
    for tap in &taps {
        let png = tap.screen.as_ref().and_then(|p| std::fs::read(p).ok());
        let signature = png
            .as_deref()
            .and_then(|b| heat::signature(b).ok())
            .unwrap_or_default();
        let size = png.as_deref().and_then(phonedriver_core::device::png_size);
        let at = screens.iter_mut().find(|s| {
            if signature.is_empty() {
                s.signature.is_empty() && s.taps[0].device == tap.device
            } else {
                s.size == size && heat::same_screen(&s.signature, &signature)
            }
        });
        match at {
            Some(s) => s.taps.push(tap.clone()),
            None => screens.push(Screen {
                png,
                size,
                signature,
                taps: vec![tap.clone()],
            }),
        }
    }
    screens.sort_by_key(|s| std::cmp::Reverse(s.taps.len()));
    let shown = screens.len().min(PANELS_MAX);
    let mut found: Vec<Vec<Found>> = Vec::new();
    for s in &screens {
        let refs: Vec<&Tap> = s.taps.iter().collect();
        found.push(spots(&refs));
    }
    let spot_lists: Vec<Vec<Spot>> = found[..shown]
        .iter()
        .map(|f| f.iter().map(|x| x.spot).collect())
        .collect();
    let mut panels = Vec::new();
    for (i, s) in screens[..shown].iter().enumerate() {
        let size = match s.size {
            Some(size) => size,
            None => {
                let w = s.taps.iter().map(|t| t.x).fold(0.0, f32::max) + 80.0;
                let h = s.taps.iter().map(|t| t.y).fold(0.0, f32::max) + 80.0;
                (w.max(360.0) as u32, h.max(640.0) as u32)
            }
        };
        panels.push(Panel {
            png: s.png.as_deref(),
            size,
            spots: &spot_lists[i],
        });
    }
    let png = heat::draw(&panels)?;
    std::fs::write(out, png).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    let dead: Vec<&Found> = found
        .iter()
        .flatten()
        .filter(|f| f.spot.kind == Kind::Dead)
        .collect();
    let rage: Vec<&Found> = found
        .iter()
        .flatten()
        .filter(|f| f.spot.kind == Kind::Rage)
        .collect();
    let mut lines = vec![format!(
        "heatmap {} · {} on {} in {} · {} dead, {} rage-tap{}",
        out.display(),
        phonedriver_core::render::plural(taps.len() as u64, "tap"),
        phonedriver_core::render::plural(screens.len() as u64, "screen"),
        phonedriver_core::render::plural(runs as u64, "run"),
        dead.len(),
        rage.len(),
        if rage.len() == 1 { "" } else { "s" },
    )];
    if screens.len() > shown {
        lines[0].push_str(&format!(" · the {shown} busiest screens are drawn"));
    }
    for (what, list) in [("rage-tap", &rage), ("dead zone", &dead)] {
        for f in list {
            let name = f
                .label
                .as_deref()
                .map(|l| format!(" \"{l}\""))
                .unwrap_or_default();
            lines.push(format!(
                "{what}{name} at {:.0},{:.0} · {} in {}, none changed anything",
                f.spot.x,
                f.spot.y,
                phonedriver_core::render::plural(f.spot.taps as u64, "tap"),
                phonedriver_core::render::plural(f.runs as u64, "run"),
            ));
        }
    }
    lines.push("blue: taps that did something · orange: dead zone · red: rage-tap".into());
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(
        t: u64,
        kind: &str,
        reply: &str,
        touches: &[(u64, f64, f64)],
        screen: Option<&str>,
    ) -> String {
        let touches: Vec<Value> = touches
            .iter()
            .map(|(at, x, y)| serde_json::json!({"at_ms": at, "from": [x, y], "to": [x, y], "sent": true}))
            .collect();
        let mut v = serde_json::json!({
            "t": t, "method": "act", "ok": true, "reply": reply, "touches": touches,
            "params": {"action": {"kind": kind}},
        });
        if let Some(s) = screen {
            v = serde_json::json!({"t": t, "method": "screenshot", "ok": true, "screen": s});
        }
        v.to_string()
    }

    #[test]
    fn a_trace_gives_the_taps_with_the_screenshot_before_each() {
        let text = [
            line(900, "", "", &[], Some("a-1.png")),
            line(
                1000,
                "tap",
                "tapped @e3 \"Dead\" · no change after 1255 ms",
                &[(50, 200.0, 400.0)],
                None,
            ),
            line(2000, "swipe", "swiped", &[(60, 1.0, 1.0)], None),
            line(
                3000,
                "tap",
                "tapped @e4 \"Works\"",
                &[(70, 100.0, 300.0)],
                None,
            ),
        ]
        .join("\n");
        let taps = read_trace(&text, Path::new("/x"), "r1");
        assert_eq!(taps.len(), 2);
        assert_eq!(taps[0].label.as_deref(), Some("Dead"));
        assert!(!taps[0].changed && taps[1].changed);
        assert_eq!(taps[0].screen.as_deref(), Some(Path::new("/x/a-1.png")));
    }

    /// A spot is in points, so only a picture of the whole screen at one pixel a point can lie under it.
    #[test]
    fn a_picture_of_part_of_the_screen_or_at_its_own_pixels_is_not_drawn_under_later_taps() {
        for params in [
            serde_json::json!({"within": {"text": "Dead"}}),
            serde_json::json!({"unlabeled": true}),
            serde_json::json!({"unexplained": true}),
            serde_json::json!({"pixels": true}),
        ] {
            let other = serde_json::json!({
                "t": 950, "method": "screenshot", "ok": true, "screen": "a-2.png", "params": params,
            });
            let text = [
                line(900, "", "", &[], Some("a-1.png")),
                other.to_string(),
                line(1000, "tap", "tapped @e3", &[(50, 200.0, 400.0)], None),
            ]
            .join("\n");
            let taps = read_trace(&text, Path::new("/x"), "r1");
            assert_eq!(
                taps[0].screen.as_deref(),
                Some(Path::new("/x/a-1.png")),
                "{params}"
            );
        }
    }

    fn of(line: String, device: &str) -> String {
        let mut v: Value = serde_json::from_str(&line).unwrap();
        v["device"] = device.into();
        v.to_string()
    }

    /// One session can drive two devices, and each has its own screen under its taps (D667).
    #[test]
    fn a_tap_lies_over_the_picture_of_the_device_it_was_sent_to() {
        let tapped = |t| line(t, "tap", "tapped @e3", &[(50, 200.0, 400.0)], None);
        let text = [
            of(line(900, "", "", &[], Some("a-1.png")), "sim:A"),
            of(line(950, "", "", &[], Some("a-2.png")), "android:b"),
            of(tapped(1000), "sim:A"),
            of(tapped(1100), "android:b"),
            of(tapped(1200), "sim:C"),
        ]
        .join("\n");
        let under: Vec<Option<PathBuf>> = read_trace(&text, Path::new("/x"), "r1")
            .into_iter()
            .map(|t| t.screen)
            .collect();
        assert_eq!(
            under,
            [Some("/x/a-1.png".into()), Some("/x/a-2.png".into()), None]
        );
    }

    #[test]
    fn two_devices_whose_pictures_look_alike_at_two_sizes_are_two_panels() {
        let dir = tempfile::tempdir().unwrap();
        let mut text = Vec::new();
        for (device, size) in [("sim:A", (402, 874)), ("sim:B", (440, 956))] {
            let name = format!("{}.png", size.0);
            let sheet = Panel {
                png: None,
                size,
                spots: &[],
            };
            std::fs::write(dir.path().join(&name), heat::draw(&[sheet]).unwrap()).unwrap();
            text.push(of(line(900, "", "", &[], Some(&name)), device));
            text.push(of(
                line(1000, "tap", "tapped @e3", &[(50, 200.0, 400.0)], None),
                device,
            ));
        }
        std::fs::write(dir.path().join("r.jsonl"), text.join("\n")).unwrap();
        let out = dir.path().join("map.png");
        let said = run(&[dir.path().to_path_buf()], &out, dir.path()).unwrap();
        assert!(said.contains("2 taps on 2 screens"), "{said}");
    }

    /// A rage-tap is one finger hammering: a `matrix` that taps a dead button once on each of three devices is not.
    #[test]
    fn silent_taps_of_different_devices_or_runs_are_not_one_rage() {
        let one = |t, run: &str, device: &str| Tap {
            device: Some(device.into()),
            ..tap(10.0, 10.0, t, false, run)
        };
        for taps in [
            [
                one(0, "a", "sim:A"),
                one(1, "b", "sim:A"),
                one(2, "c", "sim:A"),
            ],
            [
                one(0, "a", "sim:A"),
                one(1, "a", "sim:B"),
                one(2, "a", "sim:C"),
            ],
        ] {
            let refs: Vec<&Tap> = taps.iter().collect();
            assert_eq!(spots(&refs)[0].spot.kind, Kind::Dead);
        }
        let own = [
            one(0, "a", "sim:A"),
            one(1, "b", "sim:B"),
            one(2, "a", "sim:A"),
            one(3, "a", "sim:A"),
        ];
        let refs: Vec<&Tap> = own.iter().collect();
        assert_eq!(spots(&refs)[0].spot.kind, Kind::Rage);
    }

    /// A `tap` on text that is off screen drags a list to find it, and a drag is no tap (D668).
    #[test]
    fn the_drags_a_tap_made_to_find_its_text_are_not_drawn() {
        let v = serde_json::json!({
            "t": 9000, "method": "act", "ok": true, "reply": "scrolled down 1 time, then tapped @e20",
            "changed": true, "params": {"action": {"kind": "tap"}},
            "touches": [
                {"at_ms": 5, "from": [201.0, 787.0], "to": [201.0, 87.0], "sent": true},
                {"at_ms": 900, "from": [201.0, 742.0], "to": [201.0, 742.0], "sent": true},
            ],
        });
        let at: Vec<(f32, f32)> = read_trace(&v.to_string(), Path::new("."), "r")
            .iter()
            .map(|t| (t.x, t.y))
            .collect();
        assert_eq!(at, [(201.0, 742.0)]);
    }

    /// A tap found by scrolling landed on a screen that no picture kept before it shows (D668).
    #[test]
    fn a_tap_that_scrolled_to_its_text_and_the_ones_after_it_lie_over_no_earlier_picture() {
        let looked = serde_json::json!({
            "t": 9000, "method": "act", "ok": true, "reply": "scrolled down 1 time, then tapped @e20",
            "params": {"action": {"kind": "tap"}},
            "touches": [
                {"at_ms": 5, "from": [201.0, 787.0], "to": [201.0, 87.0], "sent": true},
                {"at_ms": 900, "from": [201.0, 742.0], "to": [201.0, 742.0], "sent": true},
            ],
        })
        .to_string();
        let plain = line(9100, "tap", "tapped", &[(1, 10.0, 10.0)], None);
        let shot = |t, name| line(t, "", "", &[], Some(name));
        let text = [
            shot(1, "a.png"),
            plain.clone(),
            looked,
            plain.clone(),
            shot(9200, "b.png"),
            plain,
        ]
        .join("\n");
        let under: Vec<Option<PathBuf>> = read_trace(&text, Path::new("/x"), "r")
            .into_iter()
            .map(|t| t.screen)
            .collect();
        let at = |name: &str| Some(Path::new("/x").join(name));
        assert_eq!(under, [at("a.png"), None, None, at("b.png")]);
    }

    /// A picture is of one screen: once a call reaches another, drags this one along, or fails after it touched, a
    /// later tap is not known to lie on it (D691).
    #[test]
    fn a_tap_after_the_screen_moved_on_lies_over_no_earlier_picture() {
        let touch = |to: f64| serde_json::json!({"at_ms": 1, "from": [10.0, 300.0], "to": [10.0, to], "sent": true});
        let call = |kind: &str, ok: bool, to: f64, more: Value| {
            let mut v = serde_json::json!({"t": 5, "method": "act", "ok": ok, "reply": "done", "changed": true,
                "params": {"action": {"kind": kind}}, "touches": [touch(to)]});
            v.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            v.to_string()
        };
        let tap = call("tap", true, 300.0, serde_json::json!({}));
        let after = |between: String| {
            let text = [line(1, "", "", &[], Some("a.png")), between, tap.clone()].join("\n");
            read_trace(&text, Path::new("/x"), "r")
                .pop()
                .unwrap()
                .screen
                .is_some()
        };
        let none = serde_json::json!({});
        let moved = serde_json::json!({"new_screen": true});
        let still = serde_json::json!({"changed": false});
        assert!(after(tap.clone()), "a tap that stayed on its screen");
        assert!(
            !after(call("tap", true, 300.0, moved.clone())),
            "a tap that opened a screen"
        );
        assert!(
            !after(call("scroll", true, 100.0, none.clone())),
            "a scroll"
        );
        assert!(
            after(call("scroll", true, 100.0, still)),
            "a scroll at the end of a list"
        );
        assert!(
            !after(call("tap", false, 300.0, none)),
            "a tap whose call failed"
        );
        let wait = serde_json::json!({"t": 5, "method": "wait", "ok": true, "reply": "found", "new_screen": true});
        assert!(
            !after(wait.to_string()),
            "a wait that ended on another screen"
        );
        let mut first = touch(300.0);
        first["step"] = 0.into();
        let mut second = first.clone();
        second["step"] = 1.into();
        second["after_new_screen"] = true.into();
        let batch = serde_json::json!({"t": 9, "method": "batch", "ok": true, "reply": "batch", "changed": true,
            "params": {"steps": [{"kind": "tap"}, {"kind": "tap"}]}, "touches": [first, second]});
        let text = [line(1, "", "", &[], Some("a.png")), batch.to_string()].join("\n");
        let under: Vec<bool> = read_trace(&text, Path::new("/x"), "r")
            .iter()
            .map(|t| t.screen.is_some())
            .collect();
        assert_eq!(under, [true, false]);
    }

    /// The daemon marks each touch of a `batch` with the step that made it and whether that step changed anything.
    #[test]
    fn the_taps_of_a_batch_are_drawn_each_with_what_its_own_step_did() {
        let touch = |step: u64, x: f64, changed: bool| serde_json::json!({"at_ms": step * 100, "from": [x, 10.0], "to": [x, 10.0], "sent": true, "step": step, "changed": changed});
        let v = serde_json::json!({
            "t": 9000, "method": "batch", "ok": true, "reply": "batch", "changed": true,
            "params": {"steps": [{"kind": "tap"}, {"kind": "type"}, {"kind": "tap"}, {"kind": "tap"}]},
            "touches": [touch(0, 1.0, false), touch(1, 2.0, true), touch(2, 3.0, true),
                {"at_ms": 400, "from": [4.0, 10.0], "to": [4.0, 10.0], "sent": true}],
        });
        let taps: Vec<(f32, bool)> = read_trace(&v.to_string(), Path::new("."), "r")
            .iter()
            .map(|t| (t.x, t.changed))
            .collect();
        assert_eq!(taps, [(1.0, false), (3.0, true)]);
    }

    #[test]
    fn a_tap_with_a_count_is_that_many_taps_and_the_trace_says_whether_anything_changed() {
        let v = serde_json::json!({
            "t": 9000, "method": "act", "ok": true, "reply": "tapped 3 times @e3 \"Dead\"",
            "changed": false, "params": {"action": {"kind": "tap", "count": 3}},
            "touches": [{"at_ms": 5, "from": [206.0, 142.0], "sent": true}],
        });
        let taps = read_trace(&v.to_string(), Path::new("."), "r");
        assert_eq!(taps.len(), 3);
        assert!(taps.iter().all(|t| !t.changed));
        let refs: Vec<&Tap> = taps.iter().collect();
        assert_eq!(spots(&refs)[0].spot.kind, Kind::Rage);
    }

    #[test]
    fn a_count_tap_keeps_each_touch_at_its_own_time() {
        let text = line(
            5000,
            "tap",
            "tapped @e3 \"Dead\" 4 times · no change",
            &[
                (100, 10.0, 10.0),
                (350, 10.0, 10.0),
                (600, 11.0, 10.0),
                (850, 10.0, 11.0),
            ],
            None,
        );
        let taps = read_trace(&text, Path::new("."), "r");
        let times: Vec<u64> = taps.iter().map(|t| t.t).collect();
        assert_eq!(times, [4250, 4500, 4750, 5000]);
    }

    fn tap(x: f32, y: f32, t: u64, changed: bool, run: &str) -> Tap {
        Tap {
            x,
            y,
            t,
            changed,
            label: Some("Dead".into()),
            screen: None,
            run: run.into(),
            device: None,
        }
    }

    #[test]
    fn a_spot_tapped_to_no_effect_is_dead_and_three_quick_ones_are_a_rage_tap() {
        let taps = [
            tap(200.0, 400.0, 0, false, "r1"),
            tap(205.0, 402.0, 60_000, false, "r2"),
            tap(100.0, 100.0, 0, true, "r1"),
            tap(100.0, 101.0, 90_000, false, "r2"),
        ];
        let refs: Vec<&Tap> = taps.iter().collect();
        let found = spots(&refs);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].spot.kind, Kind::Dead);
        assert_eq!(found[0].spot.taps, 2);
        assert_eq!(found[0].runs, 2);
        assert_eq!(found[1].spot.kind, Kind::Tap);
        let quick = [
            tap(50.0, 50.0, 1000, false, "r"),
            tap(50.0, 50.0, 1800, false, "r"),
            tap(51.0, 50.0, 2900, false, "r"),
        ];
        let refs: Vec<&Tap> = quick.iter().collect();
        assert_eq!(spots(&refs)[0].spot.kind, Kind::Rage);
        let slow = [
            tap(50.0, 50.0, 1000, false, "r"),
            tap(50.0, 50.0, 2800, false, "r"),
            tap(51.0, 50.0, 4600, false, "r"),
        ];
        let refs: Vec<&Tap> = slow.iter().collect();
        assert_eq!(spots(&refs)[0].spot.kind, Kind::Dead);
        let changed = [
            tap(50.0, 50.0, 1000, false, "r"),
            tap(50.0, 50.0, 1200, true, "r"),
            tap(51.0, 50.0, 1400, false, "r"),
        ];
        let refs: Vec<&Tap> = changed.iter().collect();
        assert_eq!(spots(&refs)[0].spot.kind, Kind::Tap);
    }
}
