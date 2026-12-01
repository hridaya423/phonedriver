//! Source Sight (decisions D332 and D333): the file and line in the app's own code that made an element, as a
//! framework's debug build reports it. A location is shown only when the app said it: an element's id names the
//! widget that carries it, or its label is the text of the app's own widgets made at one place. Never a guess.

use std::fmt;
use std::path::Path;

use crate::element::Element;
use crate::geometry::Rect;
use crate::render::Rendered;

/// How far a measured view may differ from an element's bounds, in points, and still be the same view.
const BOUNDS_SLACK: f32 = 1.5;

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
}

impl Sight {
    fn below(&self, top: usize) -> impl Iterator<Item = usize> + '_ {
        (top + 1..self.made.len()).take_while(move |&i| self.descends(i, top))
    }

    fn descends(&self, mut i: usize, top: usize) -> bool {
        while let Some(p) = self.made[i].parent {
            if p == top {
                return true;
            }
            i = p;
        }
        false
    }

    /// The widget that made `e`, by its id first and then by its label.
    pub fn locate(&self, e: &Element) -> Result<(usize, Option<usize>), Unplaced> {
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

    /// The one place among `texts` whose view is where `e` is, when the build measured the views.
    fn by_bounds(&self, texts: &[usize], e: &Element) -> Option<(usize, Option<usize>)> {
        let same = |b: &Rect| {
            [
                (b.x, e.bounds.x),
                (b.y, e.bounds.y),
                (b.w, e.bounds.w),
                (b.h, e.bounds.h),
            ]
            .iter()
            .all(|(a, b)| (a - b).abs() <= BOUNDS_SLACK)
        };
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

/// The part of an Android resource name after `:id/`: Flutter gives a semantics identifier as the whole name.
fn short_id(id: &str) -> &str {
    id.split_once(":id/").map_or(id, |(_, name)| name)
}

impl Spot {
    /// `lib/main.dart:118:11  ElevatedButton (label at :121)`, as `where` prints it.
    pub fn line(&self) -> String {
        let mut s = format!(
            "{}:{}:{}  {}",
            self.path, self.line, self.column, self.widget
        );
        if let Some(l) = self.label_line {
            s.push_str(&format!(" (label at :{l})"));
        }
        s
    }
}

/// A snapshot's text with `  ← lib/main.dart:118` after each element line whose element has a location, and the
/// closing line that says how many have one: `source: Flutter debug build, 9 of 13 elements`.
pub fn annotate(text: &str, rendered: &Rendered, sight: &Sight, folder: Option<&Path>) -> String {
    let mut out = String::with_capacity(text.len() + 256);
    let (mut lines, mut placed) = (0, 0);
    for (n, line) in text.split('\n').enumerate() {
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
    out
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
    fn the_snapshot_gains_a_location_after_each_placed_line_and_one_closing_line() {
        let r = screen();
        let text = r.text(&Filters::default()).unwrap();
        let out = annotate(&text, &r, &taps(), None);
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
}
