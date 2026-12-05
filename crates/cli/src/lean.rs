//! The part of each tool's argument schema the model sees on every turn. The server still accepts every argument;
//! the ones left out here were never used by an agent in the audited runs (`docs/audits/token-audit.md`) or are named
//! in the tool's description, and the hints that need one name it. `then` is shown: it saves whole model turns, and
//! without it only an agent that loaded the skill could know it.

use serde_json::{Map, Value};

const HIDDEN: &[(&str, &[&str])] = &[
    ("devices", &["resume", "autonomous"]),
    (
        "snapshot",
        &["diff", "interactive", "within", "max_lines", "pixels"],
    ),
    ("tap", &["role", "count", "autonomous", "expect", "keep"]),
    ("type", &["mode", "append", "autonomous", "expect", "keep"]),
    (
        "swipe",
        &["from", "distance", "fast", "autonomous", "expect", "keep"],
    ),
    ("scroll", &["in", "max", "autonomous", "expect", "keep"]),
    ("press", &["autonomous", "expect", "keep"]),
    ("shell", &["grep", "head", "settle", "force", "secret"]),
    ("batch", &["timeout_ms", "autonomous", "keep"]),
    ("set", &["timeout_ms", "autonomous", "expect", "keep"]),
    ("setting", &["force", "value"]),
    ("logs", &["head", "since", "net", "failed", "paths"]),
    (
        "replay",
        &[
            "save",
            "vars",
            "screens",
            "from",
            "any_build",
            "expect",
            "keep",
            "as",
            "persona",
            "invariants",
            "chaos",
        ],
    ),
    (
        "screenshot",
        &[
            "compare",
            "record",
            "within",
            "unlabeled",
            "unexplained",
            "fps",
            "ripples",
        ],
    ),
    ("apps", &["grep", "permissions", "payload"]),
    ("files", &["list", "to"]),
    ("launch", &["vars"]),
    ("wait", &["human", "log", "vpn"]),
];

/// What `devices` also hides when every call already goes to one device (`--device` or `PHONEDRIVER_DEVICE`).
const PINNED: &[&str] = &["use", "boot", "release"];

pub fn lean(tool: &str, schema: &mut Map<String, Value>, pinned: bool) {
    let Some(Value::Object(props)) = schema.get_mut("properties") else {
        return;
    };
    props.remove("device");
    for (name, hidden) in HIDDEN {
        if *name == tool {
            for h in *hidden {
                props.remove(*h);
            }
        }
    }
    if pinned && tool == "devices" {
        for h in PINNED {
            props.remove(*h);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn schema() -> Map<String, Value> {
        json!({"type":"object","properties":{
            "device":{"type":"string"},"target":{"type":"string"},"role":{"type":"string"},"count":{"type":"integer"}
        },"required":["target"]})
        .as_object()
        .unwrap()
        .clone()
    }

    #[test]
    fn a_tool_loses_the_device_argument_and_its_unused_arguments_only() {
        let mut s = schema();
        lean("tap", &mut s, false);
        let props = s["properties"].as_object().unwrap();
        assert_eq!(props.keys().collect::<Vec<_>>(), ["target"]);
        assert_eq!(s["required"], json!(["target"]));
    }

    #[test]
    fn devices_and_set_hide_the_arguments_a_hint_names_when_they_are_needed() {
        for (tool, hidden) in [
            ("devices", &["resume", "autonomous"][..]),
            ("set", &["autonomous", "timeout_ms", "expect", "keep"][..]),
        ] {
            let mut props = Map::new();
            for name in hidden.iter().chain(&["kept"]) {
                props.insert((*name).into(), json!({"type": "boolean"}));
            }
            let mut s = Map::new();
            s.insert("properties".into(), Value::Object(props));
            lean(tool, &mut s, false);
            let left = s["properties"].as_object().unwrap();
            assert_eq!(left.keys().collect::<Vec<_>>(), ["kept"], "{tool}");
        }
    }

    #[test]
    fn a_pinned_server_s_devices_offers_no_way_to_pick_one() {
        let props = |pinned: bool| {
            let mut s = json!({"type":"object","properties":{
                "use":{"type":"string"},"boot":{"type":"string"},"release":{"type":"boolean"}
            }})
            .as_object()
            .unwrap()
            .clone();
            lean("devices", &mut s, pinned);
            s["properties"].as_object().unwrap().len()
        };
        assert_eq!((props(false), props(true)), (3, 0));
    }

    #[test]
    fn a_tool_with_nothing_listed_keeps_everything_but_the_device() {
        let mut s = schema();
        lean("network", &mut s, false);
        let props = s["properties"].as_object().unwrap();
        assert_eq!(props.len(), 3);
        assert!(!props.contains_key("device"));
    }
}
