//! The part of each tool's argument schema the model sees on every turn. The server still accepts every argument;
//! the ones left out here were never used by an agent in the audited runs (`docs/audits/token-audit.md`) or are named
//! in the tool's description, and the hints that need one name it. `then` is shown: it saves whole model turns, and
//! without it only an agent that loaded the skill could know it.
//!
//! Below that, `PHONEDRIVER_MCP_PROFILE=compact` advertises six operations instead of the whole list (decision D1324).
//! It changes what the list shows and nothing else: every tool, argument and guard is taken as before.

use serde_json::{Map, Value, json};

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

/// What the compact profile shows for one tool in place of the whole list's description and argument schema.
pub struct Compact {
    pub description: &'static str,
    /// The arguments it shows: name, kind, and whether a call has to give it. The server takes the rest.
    pub args: &'static [(&'static str, Kind, bool)],
}

/// An argument's type in the compact profile, which has no room for what a description of it would say.
#[derive(Clone, Copy)]
pub enum Kind {
    Text,
    Flag,
    List,
    Number,
}

impl Kind {
    fn schema(self) -> Value {
        match self {
            Kind::Text => json!({"type": "string"}),
            Kind::Flag => json!({"type": "boolean"}),
            Kind::List => json!({"type": "array"}),
            Kind::Number => json!({"type": "integer"}),
        }
    }
}

impl Compact {
    /// The whole input schema the list shows for this tool.
    pub fn schema(&self) -> Map<String, Value> {
        let mut properties = Map::new();
        for (name, kind, _) in self.args {
            properties.insert((*name).to_string(), kind.schema());
        }
        let required: Vec<Value> = self
            .args
            .iter()
            .filter(|(_, _, needed)| *needed)
            .map(|(name, _, _)| json!(name))
            .collect();
        let mut schema = Map::new();
        schema.insert("type".into(), json!("object"));
        schema.insert("properties".into(), Value::Object(properties));
        if !required.is_empty() {
            schema.insert("required".into(), Value::Array(required));
        }
        schema
    }
}

/// The six operations the compact profile advertises (decision D1324). A step of `batch` is the whole surface of
/// the rest, so its description carries the steps' own arguments, a text target that outlives a reordered list, and
/// the long press a plain tap leaves out: an agent that reads the six needs nothing else.
const COMPACT: &[(&str, Compact)] = &[
    (
        "devices",
        Compact {
            description: "List devices. `use` sets the id later calls go to; `<id>+name` is a lane with its own screen.",
            args: &[("use", Kind::Text, false)],
        },
    ),
    (
        "snapshot",
        Compact {
            description: "Screen as lines like `@e4 button \"Save\"`: `@e4` names that element for a `batch` step. `find` keeps the lines with a word (`A|B`); `diff` only what changed.",
            args: &[("find", Kind::Text, false), ("diff", Kind::Flag, false)],
        },
    ),
    (
        "batch",
        Compact {
            description: "One call for a whole flow: steps run in order, stop at the first failure, and reply with one numbered list and one diff. A step is `{\"tool\":\"tap\",\"target\":\"Save\"}`. Tap: `target` (a text, `@e4` or `x,y`), `long` ms, `then` texts. Type: `text`, `into`, `submit`. Set: `fields` of `field` and `value`. Swipe: `direction`, or `from` and `to`. Scroll: `direction`, `until` a text. Press: `key` (back, home, enter). Launch: `app` or `url`. Wait: `condition`. Check: `target`, `equals`, `as` a name. Check same: `target`, `from` a name an earlier check bound. Assert: `that` (text, no-text, screen, audit, net-clean, storage). Snapshot: `find`. A text target is found on the screen as its step runs, so it still means that element after a list reorders; `@e4` names what the snapshot showed.",
            args: &[
                ("steps", Kind::List, true),
                ("timeout_ms", Kind::Number, false),
            ],
        },
    ),
    (
        "wait",
        Compact {
            description: "Hold until `condition`: `settled`, a text, `A|B`, `@e4`, or `gone:<text>`. `human` waits for the person (password, code, captcha).",
            args: &[
                ("condition", Kind::Text, false),
                ("human", Kind::Text, false),
                ("timeout_ms", Kind::Number, false),
            ],
        },
    ),
    (
        "screenshot",
        Compact {
            description: "The screen as an image, for what the lines cannot say: a canvas, a map, a photo. `unexplained` cuts out just those parts; `within` an `@e4` crops to one element; `compare` replies with the changes as text.",
            args: &[
                ("within", Kind::Text, false),
                ("unexplained", Kind::Flag, false),
                ("compare", Kind::Flag, false),
            ],
        },
    ),
    (
        "replay",
        Compact {
            description: "Run a saved steps file in one call. `save: true` saves what this session did as one; `from` starts at a step; `vars` fills its blanks.",
            args: &[("file", Kind::Text, true)],
        },
    ),
];

/// The compact profile's entry for `tool`, or none for a tool it does not advertise. The server takes those too.
pub fn compact(tool: &str) -> Option<&'static Compact> {
    COMPACT
        .iter()
        .find(|(name, _)| *name == tool)
        .map(|(_, entry)| entry)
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
}
