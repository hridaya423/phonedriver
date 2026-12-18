//! The ways into an app from outside: the links it answers and the components it exports (decisions D456 to D464),
//! and the fixed inputs `routes --fuzz` sends to each link.

use serde::{Deserialize, Serialize};

/// Which paths a link answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "path", rename_all = "snake_case")]
pub enum Path {
    Any,
    Exact(String),
    Prefix(String),
    Pattern(String),
}

/// A URL the app declares it opens, and the screen that takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub scheme: String,
    pub host: Option<String>,
    pub path: Path,
    /// The activity that answers it, as `.Name` within the package or a full class name.
    pub activity: String,
}

impl Link {
    /// The link as an address to give `open`: a wildcard path is shown as `*`, and a path pattern as it is written
    /// (`.` for any character and `*` for any run of them).
    pub fn address(&self) -> String {
        if self.is_scheme_alone() {
            return format!("{}://*", self.scheme);
        }
        let host = self.host.as_deref().unwrap_or("");
        let path = match &self.path {
            Path::Any => "/*".to_string(),
            Path::Exact(p) => p.clone(),
            Path::Prefix(p) => format!("{p}*"),
            Path::Pattern(p) => p.clone(),
        };
        format!("{}://{host}{path}", self.scheme)
    }

    fn is_scheme_alone(&self) -> bool {
        self.host.is_none() && self.path == Path::Any
    }

    /// An address with the wildcard filled in by `segment`. A link that is a scheme alone takes the segment where
    /// the host goes; one with a path and no host cannot be sent as one address.
    pub fn with_segment(&self, segment: &str) -> Option<String> {
        if self.is_scheme_alone() {
            return Some(format!("{}://{segment}", self.scheme));
        }
        let host = self.host.as_deref()?;
        let path = match &self.path {
            Path::Any => format!("/{segment}"),
            Path::Exact(p) => p.clone(),
            Path::Prefix(p) => format!("{p}{segment}"),
            Path::Pattern(p) => p.replace(".*", segment).replace('*', segment),
        };
        Some(format!("{}://{host}{path}", self.scheme))
    }

    fn takes_a_segment(&self) -> bool {
        match &self.path {
            Path::Any | Path::Prefix(_) => true,
            Path::Pattern(p) => p.contains('*'),
            Path::Exact(_) => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Component {
    Activity,
    Service,
    Receiver,
    Provider,
}

impl Component {
    pub fn word(self) -> &'static str {
        match self {
            Component::Activity => "activity",
            Component::Service => "service",
            Component::Receiver => "receiver",
            Component::Provider => "provider",
        }
    }
}

/// A component other apps may start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exported {
    pub component: Component,
    pub name: String,
    /// The actions its intent filters answer.
    pub answers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Routes {
    pub links: Vec<Link>,
    pub exported: Vec<Exported>,
}

/// A segment sent in place of a link's wildcard, each chosen to break a parser that trusts its input.
const SEGMENTS: &[(&str, &str)] = &[
    ("empty", ""),
    ("zero", "0"),
    ("minus one", "-1"),
    ("int max", "2147483647"),
    ("past long max", "9223372036854775808"),
    ("text", "abc"),
    ("2000 characters", "LONG"),
    (
        "unicode",
        "%C3%BCn%C3%AFc%C3%B6d%C3%A9%E2%9C%93%F0%9F%98%80",
    ),
    ("nul", "%00"),
    ("bad escape", "%zz"),
    ("parent folders", "..%2F..%2Fetc"),
    ("quotes", "%27%22%3C%3E"),
    ("space", "a%20b"),
    ("null", "null"),
];

const QUERIES: &[(&str, &str)] = &[
    ("empty query", "?"),
    ("one key", "?x=1"),
    ("empty values", "?a=&b="),
    ("repeated key", "?a=1&a=2"),
];

/// One address sent to the app, and what it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub what: &'static str,
    pub url: String,
}

/// The fixed inputs for one link: the wildcard filled with each segment, then the link with each query form. A link
/// with a path and no host gives none.
pub fn inputs(link: &Link) -> Vec<Input> {
    let long = "a".repeat(2000);
    let mut out = Vec::new();
    if link.takes_a_segment() {
        for (what, segment) in SEGMENTS {
            let segment = if *segment == "LONG" {
                long.as_str()
            } else {
                segment
            };
            if let Some(url) = link.with_segment(segment) {
                out.push(Input { what, url });
            }
        }
    }
    if let Some(base) = link.with_segment("1") {
        for (what, query) in QUERIES {
            out.push(Input {
                what,
                url: format!("{base}{query}"),
            });
        }
    }
    out
}

/// An address cut for a line: a long input shows its length.
pub fn shown_url(url: &str) -> String {
    if url.chars().count() > 80 {
        let head: String = url.chars().take(40).collect();
        format!("{head}…({} characters)", url.chars().count())
    } else {
        url.to_string()
    }
}

/// A crash, and the inputs of one link that caused the same exception.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crash {
    pub link: String,
    pub first: Input,
    pub exception: String,
    pub more: usize,
}

/// The first line of a crash's text.
pub fn exception_line(text: &str) -> String {
    text.lines().next().unwrap_or("").trim().to_string()
}

/// Crashes grouped by link and exception class, the first input of each shown and the others counted.
pub fn group(found: Vec<(String, Input, String)>) -> Vec<Crash> {
    let mut out: Vec<Crash> = Vec::new();
    for (link, input, exception) in found {
        let class = exception.split(':').next().unwrap_or("").to_string();
        match out
            .iter_mut()
            .find(|c| c.link == link && c.exception.split(':').next().unwrap_or("") == class)
        {
            Some(c) => c.more += 1,
            None => out.push(Crash {
                link,
                first: input,
                exception,
                more: 0,
            }),
        }
    }
    out
}
