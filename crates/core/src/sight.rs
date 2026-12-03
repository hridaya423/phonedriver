//! Source Sight (decisions D332 and D333): the file and line in the app's own code that made an element, as a
//! framework's debug build reports it. A location is shown only when the app said it: an element's id names the
//! widget that carries it, or its label is the text of the app's own widgets made at one place. Never a guess.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::time::Instant;

use crate::element::Element;
use crate::geometry::Rect;
use crate::render::Rendered;

/// How far a measured view may differ from an element's bounds, in points, and still be the same view.
const BOUNDS_SLACK: f32 = 1.5;

/// The least share of their union a Compose call's box and an element's must both cover. Compose widens an
/// element's accessibility box beyond its layout box on its own: on the API 37 emulator a list item's covered 0.80
/// of the union, a text field's 0.78 (docs/spikes/compose-source.md).
const MIN_OVERLAP: f32 = 0.5;

/// Calls whose overlaps differ by less than this have the same box.
const SAME_OVERLAP: f32 = 0.01;

/// What the app's own code made on the screen now, read from a framework's debug build.
#[derive(Clone, PartialEq)]
pub struct Sight {
    /// The build, in words: `Flutter debug build`.
    pub framework: String,
    /// The app's package root on the machine that built it, with `/` between folders. It is never shown: a path in
    /// a reply is relative to the folder the command runs in, or to this root.
    pub root: String,
    /// The widgets made by files under `root`, parents before their children.
    pub made: Vec<Made>,
    /// Something the read could not do that a person should know, ended on the closing line.
    pub note: Option<String>,
    /// What the app's Compose reader counted as it read the screen, `pid=changes:layout`, to compare with the count
    /// before the screen was read (decision D908).
    pub drawn: Option<String>,
}

/// The build machine's folders hold a person's user name, so they stay out of every debug print and trace.
impl fmt::Debug for Sight {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sight")
            .field("framework", &self.framework)
            .field("made", &self.made.len())
            .finish_non_exhaustive()
    }
}

/// One widget the app's code made.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Made {
    /// Its type: `ElevatedButton`, `Text`, `Semantics`.
    pub widget: String,
    /// The file that made it, relative to the package root: `lib/main.dart`.
    pub file: String,
    pub line: u32,
    pub column: u32,
    /// The nearest widget above it that the app's code also made, as an index into `Sight::made`.
    pub parent: Option<usize>,
    /// A text widget's text.
    pub text: Option<String>,
    /// The identifier a semantics widget gives what is under it (`Semantics(identifier: 'b1')`).
    pub identifier: Option<String>,
    /// Where the view that shows the text is on screen, when the build can measure it.
    pub bounds: Option<Rect>,
    /// This entry is the element's own view (one an Android layout declares), so its id or its label names it
    /// directly. A Flutter widget entry is part of a tree and is found through its parents.
    pub exact: bool,
    /// The few attributes of a layout element that an accessibility fix reads, as the layout wrote them:
    /// `layout_width` `24dp`, `contentDescription` `Share`.
    pub attrs: Vec<(String, String)>,
    /// This entry is a Compose call, found by where it is drawn: `bounds` is its box (decision D866).
    pub boxed: bool,
    /// A Compose call's box without its own modifiers, when that differs: an element drawn inside the app's own
    /// padding matches this one (decision D901).
    pub inner: Option<Rect>,
    /// A Compose call whose line cannot be told after a recomposition: an element it draws gets no line rather than
    /// the line of a call around it (decision D904).
    pub unsure: bool,
    /// A Compose call inside a loop: each round draws another element from this one line.
    pub repeats: bool,
}

/// Where one element was made.
#[derive(Debug, Clone, PartialEq)]
pub struct Spot {
    /// The file as a person opens it from the folder the command runs in.
    pub path: String,
    pub line: u32,
    pub column: u32,
    pub widget: String,
    /// The line of the text widget that gives its label, when that is another line of the same file.
    pub label_line: Option<u32>,
}

/// Why an element has no location, when it has a label or an id to look for.
#[derive(Debug, Clone, PartialEq)]
pub enum Unplaced {
    /// No widget of the app's own code has the element's id or text.
    NotMade,
    /// The app's widgets that carry the element's text were made in this many places.
    Places(usize),
    /// The Compose call drawn there lost its line in a recomposition.
    Unsure,
}

impl Sight {
    fn below(&self, top: usize) -> impl Iterator<Item = usize> + '_ {
        (top + 1..self.made.len()).take_while(move |&i| self.descends(i, top))
    }

    /// Whether `i` is under `top`. A parent comes before its child, so the walk only goes back and always ends,
    /// whatever a reader sent.
    fn descends(&self, mut i: usize, top: usize) -> bool {
        while let Some(p) = self.made[i].parent.filter(|&p| p < i) {
            if p == top {
                return true;
            }
            i = p;
        }
        false
    }

    /// The widget that made `e`: the Compose call drawn where it is, else by its id and then by its label.
    pub fn locate(&self, e: &Element) -> Result<(usize, Option<usize>), Unplaced> {
        if let Some(found) = self.locate_boxed(e) {
            return found.map(|i| (i, None));
        }
        if self.made.iter().any(|m| m.exact) {
            return self.locate_exact(e).map(|i| (i, None));
        }
        let label = e.label.as_deref().map(str::trim).filter(|l| !l.is_empty());
        if let Some(id) = e.id.as_deref().map(short_id).filter(|id| !id.is_empty()) {
            let carriers: Vec<usize> = (0..self.made.len())
                .filter(|&i| self.made[i].identifier.as_deref() == Some(id))
                .collect();
            if let [one] = carriers[..]
                && let Some(made) = self.below(one).next()
            {
                let text = label.and_then(|l| {
                    std::iter::once(made)
                        .chain(self.below(made))
                        .find(|&i| self.made[i].text.as_deref().map(str::trim) == Some(l))
                });
                return Ok((made, text));
            }
        }
        let Some(label) = label else {
            return Err(Unplaced::NotMade);
        };
        let texts: Vec<usize> = (0..self.made.len())
            .filter(|&i| self.made[i].text.as_deref().map(str::trim) == Some(label))
            .collect();
        let mut places: Vec<(&str, u32, u32)> = texts
            .iter()
            .map(|&i| {
                (
                    self.made[i].file.as_str(),
                    self.made[i].line,
                    self.made[i].column,
                )
            })
            .collect();
        places.sort_unstable();
        places.dedup();
        match places.len() {
            0 => Err(Unplaced::NotMade),
            1 => Ok((texts[0], None)),
            n => self.by_bounds(&texts, e).ok_or(Unplaced::Places(n)),
        }
    }

    /// The entry for `e` among the entries that are views themselves: by its id, else by its text when the element
    /// or the view has no id; an id declared more than once is told apart by the text. Several entries at one line
    /// are that line; several lines are none.
    pub(crate) fn locate_exact(&self, e: &Element) -> Result<usize, Unplaced> {
        let label = e.label.as_deref().map(str::trim).filter(|l| !l.is_empty());
        let id = e.id.as_deref().map(short_id).filter(|id| !id.is_empty());
        let labelled = |m: &Made| label.is_some() && m.text.as_deref().map(str::trim) == label;
        let said = |m: &Made| labelled(m) && (id.is_none() || m.identifier.is_none());
        let keep = |f: &dyn Fn(&Made) -> bool| -> Vec<usize> {
            (0..self.made.len())
                .filter(|&i| self.made[i].exact && f(&self.made[i]))
                .collect()
        };
        let mut found = match id {
            Some(id) => keep(&|m| m.identifier.as_deref() == Some(id)),
            None => Vec::new(),
        };
        if found.is_empty() {
            found = keep(&said);
        }
        if self.places(&found) > 1 {
            let narrow: Vec<usize> = found
                .iter()
                .copied()
                .filter(|&i| labelled(&self.made[i]))
                .collect();
            if !narrow.is_empty() {
                found = narrow;
            }
        }
        match self.places(&found) {
            0 => Err(Unplaced::NotMade),
            1 => Ok(found[0]),
            n => Err(Unplaced::Places(n)),
        }
    }

    /// The Compose call whose box overlaps `e`'s the most, by at least `MIN_OVERLAP` of their union, and the innermost
    /// of calls with that same box. `None` when no call is drawn there.
    fn locate_boxed(&self, e: &Element) -> Option<Result<usize, Unplaced>> {
        let scored: Vec<(usize, f32)> = (0..self.made.len())
            .filter(|&i| self.made[i].boxed)
            .filter_map(|i| {
                let m = &self.made[i];
                let outer = overlap(m.bounds.as_ref()?, &e.bounds);
                let inner = m.inner.as_ref().map_or(0.0, |b| overlap(b, &e.bounds));
                Some((i, outer.max(inner)))
            })
            .filter(|&(_, o)| o >= MIN_OVERLAP)
            .collect();
        let best = scored.iter().map(|&(_, o)| o).reduce(f32::max)?;
        let top: Vec<usize> = scored
            .iter()
            .filter(|&&(_, o)| best - o < SAME_OVERLAP)
            .map(|&(i, _)| i)
            .collect();
        let mut over = vec![false; self.made.len()];
        let mut seen = vec![false; self.made.len()];
        for &j in &top {
            let mut i = j;
            while let Some(p) = self.made[i].parent.filter(|&p| p < i) {
                over[p] = true;
                if seen[p] {
                    break;
                }
                seen[p] = true;
                i = p;
            }
        }
        let inner: Vec<usize> = top.iter().copied().filter(|&i| !over[i]).collect();
        if inner.iter().any(|&i| self.made[i].unsure) {
            return Some(Err(Unplaced::Unsure));
        }
        Some(match self.places(&inner) {
            1 => Ok(inner[0]),
            n => Err(Unplaced::Places(n)),
        })
    }

    fn places(&self, v: &[usize]) -> usize {
        let mut p: Vec<(&str, u32)> = v
            .iter()
            .map(|&i| (self.made[i].file.as_str(), self.made[i].line))
            .collect();
        p.sort_unstable();
        p.dedup();
        p.len()
    }

    /// The one place among `texts` whose view is where `e` is, when the build measured the views.
    fn by_bounds(&self, texts: &[usize], e: &Element) -> Option<(usize, Option<usize>)> {
        let same = |b: &Rect| near(b, &e.bounds);
        let here: Vec<usize> = texts
            .iter()
            .copied()
            .filter(|&i| self.made[i].bounds.as_ref().is_some_and(same))
            .collect();
        let first = *here.first()?;
        let at = |i: usize| (&self.made[i].file, self.made[i].line, self.made[i].column);
        here.iter()
            .all(|&i| at(i) == at(first))
            .then_some((first, None))
    }

    /// Where `e` was made, its file shown from `folder` when the file is there.
    pub fn spot(&self, e: &Element, folder: Option<&Path>) -> Result<Spot, Unplaced> {
        let (made, text) = self.locate(e)?;
        let m = &self.made[made];
        let label_line = text
            .map(|t| &self.made[t])
            .filter(|t| t.file == m.file && t.line != m.line)
            .map(|t| t.line);
        Ok(Spot {
            path: self.shown(&m.file, folder),
            line: m.line,
            column: m.column,
            widget: m.widget.clone(),
            label_line,
        })
    }

    /// For an Android app, whose layout files are named by their place in the package (`res/layout/shop.xml`):
    /// each file found once under `folder` gets its path from there and its line moves to where the tag begins, a
    /// file found nowhere under it is a library's and not the app's, so its entries go, and a file found twice keeps
    /// its name. A Compose call's file is named alone (`ComposeScreen.kt`) and gets its path the same way, but stays
    /// when it is not found. A folder that holds none of the files is not the project, and nothing changes.
    pub fn placed(mut self, folder: Option<&Path>) -> Sight {
        let Some(folder) = folder.filter(|_| self.root.is_empty()) else {
            return self;
        };
        let mut wanted: Vec<String> = self
            .made
            .iter()
            .filter(|m| (m.exact || m.boxed) && !m.unsure)
            .map(|m| m.file.clone())
            .collect();
        wanted.sort_unstable();
        wanted.dedup();
        let found = under(folder, &wanted);
        if found.values().all(Vec::is_empty) {
            return self;
        }
        let kept: Vec<bool> = self
            .made
            .iter()
            .map(|m| !m.exact || found.get(&m.file).is_some_and(|f| !f.is_empty()))
            .collect();
        self.keep(&kept);
        let mut texts: HashMap<String, Option<String>> = HashMap::new();
        for m in &mut self.made {
            if let Some([one]) = found.get(&m.file).map(Vec::as_slice) {
                m.file = one.clone();
                let src = texts
                    .entry(one.clone())
                    .or_insert_with(|| std::fs::read_to_string(folder.join(one)).ok());
                if m.exact
                    && let Some(src) = src
                {
                    m.line = tag_start(src, m.line);
                }
                if m.boxed && !m.unsure && !src.as_deref().is_some_and(|s| calls_on(s, m)) {
                    m.unsure = true;
                }
            }
        }
        self
    }

    /// Keeps the entries `kept` marks, each under its nearest kept parent.
    fn keep(&mut self, kept: &[bool]) {
        let mut at = vec![None; self.made.len()];
        let mut n = 0;
        for (i, &k) in kept.iter().enumerate() {
            if k {
                at[i] = Some(n);
                n += 1;
            }
        }
        let up: Vec<Option<usize>> = self.made.iter().map(|m| m.parent).collect();
        for (i, m) in self.made.iter_mut().enumerate() {
            let mut p = up[i].filter(|&p| p < i);
            m.parent = loop {
                match p {
                    Some(q) if at[q].is_some() => break at[q],
                    Some(q) => p = up[q].filter(|&r| r < q),
                    None => break None,
                }
            };
        }
        let mut i = 0;
        self.made.retain(|_| {
            i += 1;
            kept[i - 1]
        });
    }

    /// `file` relative to `folder` when it is under it and there, else relative to the package root.
    pub fn shown(&self, file: &str, folder: Option<&Path>) -> String {
        let whole = format!("{}/{file}", self.root.trim_end_matches('/'));
        let Some(folder) = folder else {
            return file.to_string();
        };
        let base = folder.to_string_lossy().replace('\\', "/");
        let base = base.trim_end_matches('/');
        let under = whole
            .strip_prefix(base)
            .or_else(|| {
                (whole.len() >= base.len() && whole[..base.len()].eq_ignore_ascii_case(base))
                    .then(|| &whole[base.len()..])
            })
            .and_then(|rest| rest.strip_prefix('/'));
        match under {
            Some(rel) if !base.is_empty() && folder.join(rel).is_file() => rel.to_string(),
            _ => file.to_string(),
        }
    }
}

const SKIPPED: [&str; 9] = [
    "build",
    "target",
    ".git",
    ".gradle",
    ".idea",
    "node_modules",
    "Pods",
    ".dart_tool",
    ".cxx",
];

/// For each wanted file (a name or a path ending in one), the paths under `folder` that are it, from `folder`.
fn under(folder: &Path, wanted: &[String]) -> std::collections::HashMap<String, Vec<String>> {
    let mut found: std::collections::HashMap<String, Vec<String>> =
        wanted.iter().map(|w| (w.clone(), Vec::new())).collect();
    let mut todo = vec![(folder.to_path_buf(), String::new(), 0)];
    let mut seen = 0;
    while let Some((dir, rel, depth)) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if depth < 14 && seen < 200_000 && !SKIPPED.contains(&name.as_str()) {
                    todo.push((entry.path(), path, depth + 1));
                }
            } else {
                for w in wanted {
                    if path == *w || path.ends_with(&format!("/{w}")) {
                        found.entry(w.clone()).or_default().push(path.clone());
                    }
                }
            }
        }
    }
    found
}

/// The compiled XML keeps the line a start tag ends on; the tag begins on the nearest line above that opens one.
fn tag_start(src: &str, line: u32) -> u32 {
    let lines: Vec<&str> = src.lines().collect();
    let mut at = line as usize;
    if at == 0 || at > lines.len() {
        return line;
    }
    while at > 1 {
        let t = lines[at - 1].trim_start();
        if t.starts_with('<')
            && !t.starts_with("</")
            && !t.starts_with("<!--")
            && !t.starts_with("<?")
        {
            break;
        }
        at -= 1;
    }
    at as u32
}

/// The share of two boxes' union that both cover.
fn overlap(a: &Rect, b: &Rect) -> f32 {
    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    if w <= 0.0 || h <= 0.0 {
        return 0.0;
    }
    let both = w * h;
    both / (a.w * a.h + b.w * b.h - both)
}

fn near(a: &Rect, b: &Rect) -> bool {
    [(a.x, b.x), (a.y, b.y), (a.w, b.w), (a.h, b.h)]
        .iter()
        .all(|(a, b)| (a - b).abs() <= BOUNDS_SLACK)
}

/// The part of an Android resource name after `:id/`: Flutter gives a semantics identifier as the whole name.
fn short_id(id: &str) -> &str {
    id.split_once(":id/").map_or(id, |(_, name)| name)
}

impl Spot {
    /// `lib/main.dart:118:11  ElevatedButton (label at :121)`, as `where` prints it.
    pub fn line(&self) -> String {
        let mut s = match self.column {
            0 => format!("{}:{}  {}", self.path, self.line, self.widget),
            c => format!("{}:{}:{c}  {}", self.path, self.line, self.widget),
        };
        if let Some(l) = self.label_line {
            s.push_str(&format!(" (label at :{l})"));
        }
        s
    }
}

/// Whether a Compose call's line is in its file and names the call there (decision D906): `Text` on the line of
/// `Text("Pay")`, `colorScheme` for the getter `<get-colorScheme>`.
fn calls_on(src: &str, m: &Made) -> bool {
    let name = m.widget.trim_start_matches("<get-").trim_end_matches('>');
    m.line
        .checked_sub(1)
        .and_then(|at| src.lines().nth(at as usize))
        .is_some_and(|line| !name.is_empty() && line.contains(name))
}

/// A snapshot's text with `  ← lib/main.dart:118` after each element line whose element has a location, and the
/// closing line that says how many have one: `source: Flutter debug build, 9 of 13 elements`. `None` once `until` has
/// passed: each element is matched against every call, and matching that went on past its limit would keep a core
/// busy after the snapshot has answered (decision D899).
pub fn annotate(
    text: &str,
    rendered: &Rendered,
    sight: &Sight,
    folder: Option<&Path>,
    until: Instant,
) -> Option<String> {
    let mut out = String::with_capacity(text.len() + 256);
    let (mut lines, mut placed) = (0, 0);
    for (n, line) in text.split('\n').enumerate() {
        if Instant::now() >= until {
            return None;
        }
        if n > 0 {
            out.push('\n');
        }
        out.push_str(line);
        let Some(e) = element_of(line, rendered) else {
            continue;
        };
        lines += 1;
        if let Ok(spot) = sight.spot(e, folder) {
            placed += 1;
            out.push_str(&format!("  ← {}:{}", spot.path, spot.line));
        }
    }
    out.push_str(&format!(
        "\nsource: {}, {placed} of {lines} elements",
        sight.framework
    ));
    if let Some(note) = &sight.note {
        out.push_str(&format!("; {note}"));
    }
    Some(out)
}

/// The element whose line this is: the line's first word is its ref.
fn element_of<'a>(line: &str, rendered: &'a Rendered) -> Option<&'a Element> {
    let word = line.trim_start().split(' ').next()?;
    let n: u32 = word.strip_prefix("@e")?.parse().ok()?;
    rendered
        .elements
        .iter()
        .find(|e| e.r#ref == crate::element::Ref(n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::Filters;

    fn made(widget: &str, line: u32, parent: Option<usize>) -> Made {
        Made {
            widget: widget.into(),
            file: "lib/main.dart".into(),
            line,
            column: 11,
            parent,
            ..Made::default()
        }
    }

    /// The Taps screen of the Flutter testbed as its debug build's inspector gave it on the API 37 emulator: each
    /// button is wrapped by `tagged()`, whose `Semantics` is made on line 105 for all of them.
    pub(crate) fn taps() -> Sight {
        let mut m = vec![made("ListView", 113, None)];
        let button = |m: &mut Vec<Made>, id: &str, widget: &str, line: u32, text: &str| {
            let sem = m.len();
            m.push(Made {
                identifier: Some(id.into()),
                ..made("Semantics", 105, Some(0))
            });
            let b = m.len();
            m.push(made(widget, line, Some(sem)));
            m.push(Made {
                text: Some(text.into()),
                ..made("Text", line + 3, Some(b))
            });
        };
        button(&mut m, "b1", "ElevatedButton", 118, "Elevated");
        button(&mut m, "b2", "FilledButton", 126, "Filled");
        button(&mut m, "b3", "OutlinedButton", 134, "Outlined");
        button(&mut m, "b4", "TextButton", 142, "Plain");
        let sem = m.len();
        m.push(Made {
            identifier: Some("b5".into()),
            ..made("Semantics", 105, Some(0))
        });
        m.push(made("GestureDetector", 150, Some(sem)));
        m.push(made("Container", 153, Some(sem + 1)));
        m.push(Made {
            text: Some("Quiet".into()),
            ..made("Text", 157, Some(sem + 2))
        });
        let sem = m.len();
        m.push(Made {
            identifier: Some("icon_star".into()),
            ..made("Semantics", 105, Some(0))
        });
        m.push(made("IconButton", 165, Some(sem)));
        m.push(made("Icon", 168, Some(sem + 1)));
        m.push(Made {
            text: Some("Nothing here changes when you tap.".into()),
            ..made("Text", 172, Some(0))
        });
        Sight {
            framework: "Flutter debug build".into(),
            note: None,
            drawn: None,
            root: "/home/someone-made-up/src/shop".into(),
            made: m,
        }
    }

    fn screen() -> Rendered {
        let json = include_str!("../tests/fixtures/android/flutter_taps.json");
        let density = serde_json::from_str::<serde_json::Value>(json).unwrap()["density"]
            .as_f64()
            .unwrap() as f32;
        let tree = crate::raw::RawTree::from_android_json(json, crate::geometry::Scale { density })
            .unwrap();
        let nodes = crate::prune::prune(&tree);
        let refs = crate::refs::RefTable::default().assign(&tree, &nodes);
        Rendered::build(nodes, &refs, crate::render::Header::default())
    }

    fn element<'a>(r: &'a Rendered, label: Option<&str>, id: Option<&str>) -> &'a Element {
        r.elements
            .iter()
            .find(|e| {
                label.is_none_or(|l| e.label.as_deref() == Some(l))
                    && id.is_none_or(|i| e.has_id(i))
            })
            .unwrap()
    }

    #[test]
    fn an_id_names_the_widget_the_app_made_under_its_semantics_and_the_label_names_the_text_line() {
        let r = screen();
        let s = taps();
        let spot = s.spot(element(&r, Some("Elevated"), None), None).unwrap();
        assert_eq!(
            spot.line(),
            "lib/main.dart:118:11  ElevatedButton (label at :121)"
        );
        let star = s.spot(element(&r, None, Some("icon_star")), None).unwrap();
        assert_eq!(star.line(), "lib/main.dart:165:11  IconButton");
        let quiet = s.spot(element(&r, Some("Quiet"), None), None).unwrap();
        assert_eq!(
            quiet.line(),
            "lib/main.dart:150:11  GestureDetector (label at :157)"
        );
    }

    #[test]
    fn a_label_alone_names_the_text_made_at_one_place_and_two_places_name_none() {
        let r = screen();
        let mut s = taps();
        for m in &mut s.made {
            m.identifier = None;
        }
        let e = element(&r, Some("Elevated"), None);
        assert_eq!(
            s.spot(e, None).unwrap().line(),
            "lib/main.dart:121:11  Text"
        );
        let note = element(&r, Some("Nothing here changes when you tap."), None);
        assert_eq!(s.spot(note, None).unwrap().line, 172);
        s.made.push(Made {
            text: Some("Elevated".into()),
            ..made("Text", 300, Some(0))
        });
        assert_eq!(s.spot(e, None), Err(Unplaced::Places(2)));
        s.made.last_mut().unwrap().line = 121;
        assert_eq!(s.spot(e, None).unwrap().line, 121, "one place made both");
    }

    #[test]
    fn a_compose_call_is_placed_by_the_box_that_overlaps_the_element_most_and_the_innermost_of_equal_boxes()
     {
        let r = screen();
        let mut s = taps();
        let elevated = element(&r, Some("Elevated"), None).bounds;
        let filled = element(&r, Some("Filled"), None).bounds;
        let boxed = |widget: &str, line, parent, bounds| Made {
            file: "ComposeScreen.kt".into(),
            column: 0,
            bounds: Some(bounds),
            boxed: true,
            ..made(widget, line, parent)
        };
        let first = s.made.len();
        s.made.push(boxed(
            "Column",
            64,
            None,
            Rect {
                x: 0.0,
                y: 0.0,
                w: 2000.0,
                h: 4000.0,
            },
        ));
        s.made.push(boxed(
            "Button",
            66,
            Some(first),
            Rect {
                y: elevated.y + 2.0,
                h: elevated.h - 4.0,
                ..elevated
            },
        ));
        s.made.push(boxed(
            "Text",
            69,
            Some(first + 1),
            Rect {
                x: elevated.x + 12.0,
                y: elevated.y + 10.0,
                w: elevated.w - 24.0,
                h: elevated.h - 20.0,
            },
        ));
        s.made.push(boxed("Greeting", 10, Some(first), filled));
        s.made.push(boxed("Text", 30, Some(first + 3), filled));
        let at = |label| s.spot(element(&r, Some(label), None), None).unwrap().line();
        assert_eq!(at("Elevated"), "ComposeScreen.kt:66  Button");
        assert_eq!(at("Filled"), "ComposeScreen.kt:30  Text");
        assert_eq!(
            at("Quiet"),
            "lib/main.dart:150:11  GestureDetector (label at :157)",
            "an element no call's box covers is found as before"
        );
        s.made[first + 4].line = 31;
        s.made[first + 4].parent = Some(first);
        assert_eq!(
            s.spot(element(&r, Some("Filled"), None), None),
            Err(Unplaced::Places(2)),
            "two calls side by side with the element's box are two places"
        );
    }

    #[test]
    fn a_library_layout_left_out_for_the_folder_keeps_each_compose_call_under_its_own_parent() {
        let dir = std::env::temp_dir().join(format!("pd-sight-parents-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("app/src/main/res/layout")).unwrap();
        std::fs::write(dir.join("app/src/main/res/layout/own.xml"), "").unwrap();
        std::fs::write(dir.join("app/src/main/Cond.kt"), "").unwrap();
        let r = screen();
        let elevated = element(&r, Some("Elevated"), None).clone();
        let view = |file: &str, id: &str| Made {
            file: file.into(),
            identifier: Some(id.into()),
            exact: true,
            ..made("TextView", 3, None)
        };
        let call = |widget: &str, line, parent, bounds| Made {
            file: "Cond.kt".into(),
            bounds: Some(bounds),
            boxed: true,
            ..made(widget, line, parent)
        };
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            w: 2000.0,
            h: 4000.0,
        };
        let s = Sight {
            framework: "Compose and Android layouts".into(),
            root: String::new(),
            made: vec![
                view("res/layout/abc_screen_simple.xml", "action_bar_root"),
                view("res/layout/own.xml", "own"),
                call("Column", 28, None, whole),
                call("Button", 29, Some(2), elevated.bounds),
                call("Text", 29, Some(3), elevated.bounds),
            ],
            note: None,
            drawn: None,
        }
        .placed(Some(&dir));
        let parents: Vec<(&str, Option<&str>)> = s
            .made
            .iter()
            .map(|m| {
                (
                    m.widget.as_str(),
                    m.parent.map(|p| s.made[p].widget.as_str()),
                )
            })
            .collect();
        assert_eq!(
            parents,
            [
                ("TextView", None),
                ("Column", None),
                ("Button", Some("Column")),
                ("Text", Some("Button"))
            ]
        );
        let mut looped = s.clone();
        looped.made[1].parent = Some(3);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(looped.locate(&elevated).map(|(i, _)| i)).unwrap());
        assert!(
            rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok(),
            "a parent that comes after its child ends the walk up"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_label_made_at_two_places_is_placed_by_the_view_that_is_where_the_element_is() {
        let r = screen();
        let mut s = taps();
        for m in &mut s.made {
            m.identifier = None;
        }
        let e = element(&r, Some("Elevated"), None);
        let b = e.bounds;
        let at = |line, dx: f32| Made {
            text: Some("Elevated".into()),
            bounds: Some(Rect { x: b.x + dx, ..b }),
            ..made("Text", line, Some(0))
        };
        s.made.retain(|m| m.text.as_deref() != Some("Elevated"));
        s.made.push(at(300, 200.0));
        s.made.push(at(310, 1.0));
        assert_eq!(s.spot(e, None).unwrap().line, 310);
        s.made.last_mut().unwrap().bounds = Some(Rect { x: b.x + 90.0, ..b });
        assert_eq!(s.spot(e, None), Err(Unplaced::Places(2)));
        s.made.last_mut().unwrap().bounds = None;
        assert_eq!(s.spot(e, None), Err(Unplaced::Places(2)));
    }

    #[test]
    fn a_path_is_shown_from_the_folder_the_command_runs_in_only_when_the_file_is_there() {
        let dir = std::env::temp_dir().join(format!("pd-sight-{}", std::process::id()));
        let app = dir.join("apps").join("shop");
        std::fs::create_dir_all(app.join("lib")).unwrap();
        std::fs::write(app.join("lib/main.dart"), "").unwrap();
        let mut s = taps();
        s.root = format!("{}/apps/shop", dir.to_string_lossy().replace('\\', "/"));
        assert_eq!(
            s.shown("lib/main.dart", Some(&dir)),
            "apps/shop/lib/main.dart"
        );
        assert_eq!(s.shown("lib/main.dart", Some(&app)), "lib/main.dart");
        assert_eq!(s.shown("lib/other.dart", Some(&dir)), "lib/other.dart");
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        assert_eq!(s.shown("lib/main.dart", Some(&elsewhere)), "lib/main.dart");
        assert_eq!(s.shown("lib/main.dart", None), "lib/main.dart");
        assert!(!format!("{s:?}").contains("shop"), "{s:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_layout_line_moves_up_from_where_the_tag_ends_to_where_it_begins() {
        let dir = std::env::temp_dir().join(format!("pd-sight-open-{}", std::process::id()));
        let res = dir.join("res/layout");
        std::fs::create_dir_all(&res).unwrap();
        std::fs::write(
            res.join("shop.xml"),
            "<LinearLayout>\n    <!-- one -->\n    <Button\n        android:id=\"@+id/buy\"\n        android:text=\"Buy\" />\n    <Button android:id=\"@+id/sell\" />\n</LinearLayout>\n",
        )
        .unwrap();
        let entry = |id: &str, line: u32| Made {
            file: "res/layout/shop.xml".into(),
            line,
            identifier: Some(id.into()),
            exact: true,
            ..Made::default()
        };
        let kt = dir.join("app/src/main/java/dev/x");
        std::fs::create_dir_all(&kt).unwrap();
        std::fs::write(kt.join("Screen.kt"), "fun a() {}\n").unwrap();
        let call = |file: &str| Made {
            file: file.into(),
            line: 1,
            boxed: true,
            ..Made::default()
        };
        let s = Sight {
            framework: "Android layouts".into(),
            root: String::new(),
            made: vec![
                entry("buy", 5),
                entry("sell", 6),
                call("Screen.kt"),
                call("Button.kt"),
            ],
            note: None,
            drawn: None,
        }
        .placed(Some(&dir));
        assert_eq!(s.made[0].line, 3);
        assert_eq!(s.made[1].line, 6);
        assert_eq!(s.made[2].file, "app/src/main/java/dev/x/Screen.kt");
        assert_eq!(
            (s.made[3].file.as_str(), s.made[3].line),
            ("Button.kt", 1),
            "a call's file found nowhere keeps its name and its line"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_compose_line_past_its_file_or_on_another_call_is_not_given() {
        let dir = std::env::temp_dir().join(format!("pd-sight-calls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("Edge.kt"),
            "fun e() {\n    Column {\n        Text(\"a\", color = MaterialTheme.colorScheme.primary)\n    }\n}\n",
        )
        .unwrap();
        let call = |widget: &str, line| Made {
            widget: widget.into(),
            file: "Edge.kt".into(),
            line,
            boxed: true,
            ..Made::default()
        };
        let s = Sight {
            framework: "Compose and Android layouts".into(),
            root: String::new(),
            made: vec![
                call("Column", 2),
                call("Text", 3),
                call("<get-colorScheme>", 3),
                call("Text", 2),
                call("Box", 339),
            ],
            note: None,
            drawn: None,
        }
        .placed(Some(&dir));
        let unsure: Vec<bool> = s.made.iter().map(|m| m.unsure).collect();
        assert_eq!(unsure, [false, false, false, true, true]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_snapshot_gains_a_location_after_each_placed_line_and_one_closing_line() {
        let r = screen();
        let text = r.text(&Filters::default()).unwrap();
        let later = Instant::now() + std::time::Duration::from_secs(60);
        let out = annotate(&text, &r, &taps(), None, later).unwrap();
        assert!(out.contains("\"Elevated\"  ← lib/main.dart:118\n"), "{out}");
        assert!(
            out.contains("button #icon_star  ← lib/main.dart:165\n"),
            "{out}"
        );
        let lines = text
            .lines()
            .filter(|l| l.trim_start().starts_with('@'))
            .count();
        assert!(
            out.ends_with(&format!(
                "\nsource: Flutter debug build, 7 of {lines} elements"
            )),
            "{out}"
        );
        assert_eq!(out.lines().count(), text.lines().count() + 1);
        assert!(!out.contains("someone-made-up"));
    }

    fn view(widget: &str, file: &str, line: u32, id: Option<&str>, text: Option<&str>) -> Made {
        Made {
            widget: widget.into(),
            file: file.into(),
            line,
            identifier: id.map(Into::into),
            text: text.map(Into::into),
            exact: true,
            ..Made::default()
        }
    }

    fn native(made: Vec<Made>) -> Sight {
        Sight {
            framework: "Android layouts".into(),
            note: None,
            drawn: None,
            root: String::new(),
            made,
        }
    }

    #[test]
    fn a_view_is_placed_by_its_id_at_the_line_its_layout_declares_it() {
        let r = screen();
        let s = native(vec![
            view(
                "Button",
                "res/layout/taps.xml",
                10,
                Some("b1"),
                Some("Elevated"),
            ),
            view(
                "Button",
                "res/layout/taps.xml",
                17,
                Some("b2"),
                Some("Filled"),
            ),
        ]);
        let e = element(&r, Some("Elevated"), None);
        assert_eq!(
            s.spot(e, None).unwrap().line(),
            "res/layout/taps.xml:10  Button"
        );
    }

    #[test]
    fn an_id_in_two_layouts_is_told_apart_by_the_label_and_otherwise_names_none() {
        let r = screen();
        let e = element(&r, Some("Elevated"), None);
        let mut s = native(vec![
            view("Button", "res/layout/a.xml", 4, Some("b1"), Some("Other")),
            view(
                "Button",
                "res/layout/b.xml",
                9,
                Some("b1"),
                Some("Elevated"),
            ),
        ]);
        assert_eq!(
            s.spot(e, None).unwrap().line(),
            "res/layout/b.xml:9  Button"
        );
        s.made[0].text = Some("Elevated".into());
        assert_eq!(s.spot(e, None), Err(Unplaced::Places(2)));
        s.made[0].line = 9;
        s.made[0].file = "res/layout/b.xml".into();
        assert_eq!(s.spot(e, None).unwrap().line, 9, "one place declared both");
    }

    #[test]
    fn a_label_alone_places_a_view_only_when_the_view_has_no_other_id() {
        let r = screen();
        let e = element(&r, Some("Elevated"), None);
        let s = native(vec![view(
            "Button",
            "res/layout/a.xml",
            4,
            Some("other"),
            Some("Elevated"),
        )]);
        assert_eq!(s.spot(e, None), Err(Unplaced::NotMade));
        let s = native(vec![view(
            "Button",
            "res/layout/a.xml",
            4,
            None,
            Some("Elevated"),
        )]);
        assert_eq!(s.spot(e, None).unwrap().line, 4);
    }
}
