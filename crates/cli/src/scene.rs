//! A scene: a steps file whose steps name who does them, replayed with a device for each name (decision D340) and
//! saved from several devices in the order the steps were done (decision D341).

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::client::{Client, Failure};

/// The field of a step that names who does it.
pub(crate) const WHO: &str = "as";

/// The field of a step that holds steps of several people to run at once (decision D1141).
pub(crate) const TOGETHER: &str = "together";

/// What a step of a `together` block may do: each runs on a connection of its own, and none of these needs the
/// replay's own state (the camera's feed, a screenshot folder, the files folder, a person). A `launch` is an `act`.
const AT_ONCE: [&str; 10] = [
    "act",
    "wait",
    "check",
    "assert",
    "shell",
    "setting",
    "location",
    "network",
    "app",
    "screenshot",
];

/// The field of a wait, check or assert that bounds how long after the step before it what it waits for may come
/// (decision D1142).
pub(crate) const WITHIN: &str = "within_ms";

/// The step itself, or the steps of its `together` block.
pub(crate) fn each(step: &Value) -> Vec<&Value> {
    match step[TOGETHER].as_array() {
        Some(block) => block.iter().collect(),
        None => vec![step],
    }
}

/// A name in a scene: letters, digits, `_` and `-`.
pub(crate) fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `--as alice=emulator-5554`.
pub(crate) fn parse_person(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((name, device)) if is_name(name) && !device.is_empty() => {
            Ok((name.into(), device.into()))
        }
        _ => Err("expected NAME=DEVICE, where NAME has letters, digits, `_` or `-`".into()),
    }
}

/// The steps of a `together` block, each of its own person, none a block itself; `None` for a step that is no block.
fn block<'a>(file: &str, step: &'a Value, line: usize) -> Result<Option<&'a [Value]>, String> {
    let Some(block) = step.get(TOGETHER) else {
        return Ok(None);
    };
    let at = |why: String| format!("line {line} of {file}: {why}");
    let steps = block
        .as_array()
        .ok_or_else(|| at(format!("\"{TOGETHER}\" is a list of steps, not {block}")))?;
    if steps.is_empty() {
        return Err(at(
            "this together block is empty: give it the steps to run at once".into(),
        ));
    }
    let mut seen: Vec<&str> = Vec::new();
    for inner in steps {
        if inner.get(TOGETHER).is_some() {
            return Err(at("a together block holds steps, not another block".into()));
        }
        within(file, inner, line)?;
        if let Some(what) = inner["manual"].as_str() {
            return Err(at(format!(
                "this together block holds a step done by hand ({what}): give it a line of its own"
            )));
        }
        let method = inner["method"].as_str().unwrap_or_default();
        if !AT_ONCE.contains(&method) {
            return Err(at(format!(
                "a together block runs {} steps, and this one has {}: give that step a line of its own",
                AT_ONCE.join(", "),
                match method {
                    "" => "a step with no method".to_string(),
                    m => format!("a {m} step"),
                }
            )));
        }
        match inner[WHO].as_str().filter(|n| is_name(n)) {
            None => {
                return Err(at(format!(
                    "a step of this together block names nobody: each says who does it, as \"{WHO}\": \"alice\""
                )));
            }
            Some(name) if seen.contains(&name) => {
                return Err(at(format!(
                    "{name} has two steps in one together block: a person does one thing at a time, so give each person one step"
                )));
            }
            Some(name) => seen.push(name),
        }
    }
    Ok(Some(steps))
}

fn within(file: &str, step: &Value, line: usize) -> Result<(), String> {
    let Some(ms) = step.get(WITHIN) else {
        return Ok(());
    };
    if ms.as_u64().is_none_or(|ms| ms == 0) {
        return Err(format!(
            "line {line} of {file}: \"{WITHIN}\" is a number of milliseconds from 1, not {ms}"
        ));
    }
    match step["method"].as_str() {
        Some("wait" | "check" | "assert") => Ok(()),
        _ => Err(format!(
            "line {line} of {file}: \"{WITHIN}\" bounds a wait, a check or an assert, and this step is none of them"
        )),
    }
}

/// The names the steps of `file` use, in the order they first appear; empty when no step names anyone. `lines` holds
/// each step's line in the file. A scene where some step names nobody, or names someone with a value that is not a
/// name, is refused with that line, as are a `together` block that cannot run at once and a `within_ms` on a step
/// that waits for nothing.
pub(crate) fn names(file: &str, steps: &[Value], lines: &[usize]) -> Result<Vec<String>, String> {
    for (step, line) in steps.iter().zip(lines) {
        within(file, step, *line)?;
        block(file, step, *line)?;
    }
    if steps
        .iter()
        .all(|s| s.get(WHO).is_none() && s.get(TOGETHER).is_none())
    {
        return Ok(Vec::new());
    }
    let mut names: Vec<String> = Vec::new();
    for (step, line) in steps.iter().zip(lines) {
        if let Some(block) = block(file, step, *line)? {
            for name in block.iter().filter_map(|s| s[WHO].as_str()) {
                if !names.iter().any(|n| n == name) {
                    names.push(name.to_string());
                }
            }
            continue;
        }
        match step[WHO].as_str().filter(|n| is_name(n)) {
            Some(name) if !names.iter().any(|n| n == name) => names.push(name.to_string()),
            Some(_) => {}
            None if step.get(WHO).is_none() => {
                return Err(format!(
                    "line {line} of {file} names nobody: in a scene every step says who does it, as \"{WHO}\": \"alice\""
                ));
            }
            None => {
                return Err(format!(
                    "line {line} of {file} has \"{WHO}\": {}, which is not a name: use letters, digits, `_` or `-`",
                    step[WHO]
                ));
            }
        }
    }
    Ok(names)
}

/// The device each name of a scene runs on, as the daemon resolved it.
pub(crate) struct Cast {
    devices: BTreeMap<String, Value>,
    width: usize,
}

impl Cast {
    /// The device of the step's person.
    pub fn device(&self, step: &Value) -> Value {
        step[WHO]
            .as_str()
            .and_then(|n| self.devices.get(n))
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// The device of `name`.
    pub fn of(&self, name: &str) -> Value {
        self.devices.get(name).cloned().unwrap_or(Value::Null)
    }

    /// The step's person, padded so the steps of all of them line up.
    pub fn who(&self, step: &Value) -> String {
        format!(
            "{:<w$}  ",
            step[WHO].as_str().unwrap_or_default(),
            w = self.width
        )
    }

    pub fn has(&self, name: &str) -> bool {
        self.devices.contains_key(name)
    }

    /// Who is on `device`, as a person typed it (`emulator-5554`) or as the daemon names it (`android:emulator-5554`).
    pub fn name_of(&self, device: &str) -> Option<&str> {
        self.devices
            .iter()
            .find(|(_, id)| {
                id.as_str().is_some_and(|id| {
                    id == device || id.split_once(':').is_some_and(|(_, bare)| bare == device)
                })
            })
            .map(|(name, _)| name.as_str())
    }

    pub fn count(&self) -> usize {
        self.devices.len()
    }
}

/// The `--as` pairs as the person gave them, for a hint to run the scene again.
pub(crate) fn flags(people: &[(String, String)]) -> String {
    people
        .iter()
        .map(|(name, device)| format!(" --as {name}={device}"))
        .collect()
}

/// Binds each name of the file to a device the daemon knows, before any step runs. `names` are the file's, `people`
/// the `--as` pairs given. None when neither has any: the file is replayed on one device, as before scenes.
pub(crate) async fn bind(
    file: &str,
    names: &[String],
    people: &[(String, String)],
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
) -> Result<Option<Cast>, Failure> {
    if names.is_empty() && people.is_empty() {
        return Ok(None);
    }
    if people.is_empty() {
        let given: String = names
            .iter()
            .map(|n| format!(" --as {n}=<device>"))
            .collect();
        return Err(refused(&format!(
            "{file} is a scene of {}: run it with `phonedriver replay {file}{given}`",
            and(names)
        )));
    }
    if names.is_empty() {
        return Err(refused(&format!(
            "{file} names nobody, so `--as` binds no one: replay it with `--device`, or put \"{WHO}\" in each of its steps"
        )));
    }
    let mut devices = BTreeMap::new();
    for (name, given) in people {
        if devices.contains_key(name) {
            return Err(refused(&format!("{name} is given twice with `--as`")));
        }
        if !names.contains(name) {
            return Err(refused(&format!(
                "{file} has no step for {name}: its steps name {}",
                and(names)
            )));
        }
        let mut params = with(json!({}));
        params["device"] = json!(given);
        let id = match client.call("device", params).await {
            Ok(mut r) => r["device"].take(),
            Err(Failure::Rpc(mut e)) => {
                e.message = format!("--as {name}={given}: {}", e.message);
                if let Some(ids) = e.data["hint"]
                    .as_str()
                    .and_then(|h| h.split_once("to one of: "))
                    .map(|(_, ids)| ids.to_string())
                {
                    e.data["hint"] = json!(format!("Bind {name} with `--as` to one of: {ids}"));
                }
                return Err(Failure::Rpc(e));
            }
            Err(other) => return Err(other),
        };
        if let Some((other, _)) = devices.iter().find(|(_, d)| **d == id) {
            return Err(refused(&format!(
                "{other} and {name} are both on {}: a scene needs a device for each",
                id.as_str().unwrap_or(given)
            )));
        }
        devices.insert(name.clone(), id);
    }
    let unbound: Vec<String> = names
        .iter()
        .filter(|n| !devices.contains_key(*n))
        .cloned()
        .collect();
    if !unbound.is_empty() {
        return Err(refused(&format!(
            "{file} has steps for {} and no `--as` gives {} a device",
            and(&unbound),
            if unbound.len() == 1 { "it" } else { "them" }
        )));
    }
    let width = names.iter().map(|n| n.chars().count()).max().unwrap_or(0);
    Ok(Some(Cast { devices, width }))
}

/// Puts the steps of each person's journal into one list, in the order the daemon kept them, each step naming its
/// person. `kept` holds, per person, the steps and their places from `journal`.
pub(crate) fn merged(kept: Vec<(String, Vec<Value>, Vec<u64>)>) -> Vec<Value> {
    let mut all: Vec<(u64, Value)> = kept
        .into_iter()
        .flat_map(|(name, steps, order)| {
            steps.into_iter().zip(order).map(move |(mut step, at)| {
                step[WHO] = json!(name);
                (at, step)
            })
        })
        .collect();
    all.sort_by_key(|(at, _)| *at);
    all.into_iter().map(|(_, step)| step).collect()
}

/// A `camera` step that shows a device's screen names the person on that device, so a replay with other devices
/// shows theirs. One whose device is no one of the scene cannot be replayed and becomes a manual step.
pub(crate) fn name_screens(steps: &mut [Value], cast: &Cast) {
    for step in steps.iter_mut().filter(|s| s["method"] == "camera") {
        let Some(device) = step["params"]["from_device"].as_str().map(str::to_string) else {
            continue;
        };
        match cast.name_of(&device) {
            Some(name) => {
                step["params"]["from"] = json!(name);
                if let Some(p) = step["params"].as_object_mut() {
                    p.remove("from_device");
                }
            }
            None => {
                let who = step[WHO].clone();
                *step = json!({"manual": format!("a screenshot of {device}, which is not one of this scene's devices, was put in front of the camera here: do it again with `sensor camera show --from <device>`"), WHO: who});
            }
        }
    }
}

fn and(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn refused(detail: &str) -> Failure {
    Failure::Rpc(
        phonedriver_core::error::Error::Refused {
            detail: detail.to_string(),
        }
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_of_two_journals_go_in_the_order_they_were_kept() {
        let s = |t: &str| json!({"method": "act", "params": {"t": t}});
        let all = merged(vec![
            ("alice".into(), vec![s("a1"), s("a2")], vec![3, 7]),
            ("bob".into(), vec![s("b1"), s("b2")], vec![5, 9]),
        ]);
        let got: Vec<(&str, &str)> = all
            .iter()
            .map(|v| (v[WHO].as_str().unwrap(), v["params"]["t"].as_str().unwrap()))
            .collect();
        assert_eq!(
            got,
            [
                ("alice", "a1"),
                ("bob", "b1"),
                ("alice", "a2"),
                ("bob", "b2")
            ]
        );
    }

    #[test]
    fn a_camera_step_that_shows_a_screen_names_the_person_on_it_and_one_that_cannot_is_manual() {
        let cast = Cast {
            devices: [
                ("alice".to_string(), json!("android:emulator-5554")),
                ("bob".to_string(), json!("android:emulator-5558")),
            ]
            .into(),
            width: 5,
        };
        let shows =
            |from: &str| json!({"as": "bob", "method": "camera", "params": {"from_device": from}});
        let mut steps = vec![
            shows("emulator-5554"),
            shows("android:emulator-5554"),
            shows("emulator-5999"),
        ];
        name_screens(&mut steps, &cast);
        assert_eq!(steps[0]["params"], json!({"from": "alice"}));
        assert_eq!(steps[1]["params"], json!({"from": "alice"}));
        assert!(
            steps[2]["manual"]
                .as_str()
                .unwrap()
                .contains("emulator-5999")
        );
        assert_eq!(steps[2]["as"], "bob");
    }

    #[test]
    fn a_scene_with_a_step_that_names_nobody_is_refused_with_its_line() {
        let steps = [json!({"as": "alice"}), json!({}), json!({"as": "bob"})];
        let e = names("chat.steps", &steps, &[1, 3, 4]).unwrap_err();
        assert!(e.starts_with("line 3 of chat.steps names nobody"), "{e}");
        assert_eq!(
            names("chat.steps", &[json!({}), json!({})], &[1, 2]).unwrap(),
            Vec::<String>::new()
        );
        let e = names("chat.steps", &[json!({"as": "a b"})], &[1]).unwrap_err();
        assert!(e.contains("line 1") && e.contains("not a name"), "{e}");
    }
}
