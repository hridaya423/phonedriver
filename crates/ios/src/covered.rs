//! A list the app has hidden under a view of its own (Settings' search with no results) is still in XCTest's tree, row
//! by row and marked on screen by its frame: 30 labelled elements behind `No Results for …` on an iOS 26.5 Simulator,
//! each reported invisible by XCTest's visibility attribute and the text over them visible. Asking for that attribute
//! with the tree took 2 s instead of 70 ms there, and 14 s instead of 450 ms on a list of 2,710 elements, so the
//! runner is asked about a few elements, and only where text lies over a list's rows as the list's sibling
//! (decision D964).

use serde_json::Value;

/// A list with text over its rows, and the rows whose visibility settles whether the app hides the list.
#[derive(Debug, PartialEq)]
pub struct Cover {
    list: usize,
    text: usize,
    rows: Vec<usize>,
}

impl Cover {
    /// The nodes to ask about: the covering text first, then the rows.
    pub fn ask(&self) -> Vec<usize> {
        std::iter::once(self.text)
            .chain(self.rows.iter().copied())
            .collect()
    }
}

fn kind(n: &Value) -> &str {
    n["cls"]
        .as_str()
        .map_or("", |c| c.trim_start_matches("XCUIElementType"))
}

fn frame(n: &Value) -> [f64; 4] {
    std::array::from_fn(|i| n["b"][i].as_f64().unwrap_or(0.0))
}

fn visible(n: &Value) -> bool {
    n["f"].as_str().is_some_and(|f| f.contains('V'))
}

fn named(n: &Value) -> bool {
    n["text"].as_str().is_some_and(|t| !t.trim().is_empty())
}

fn inside(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] >= b[0] && a[1] >= b[1] && a[2] <= b[2] && a[3] <= b[3]
}

fn meet(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// Each node's parent, as the wire names it, read once.
fn parents_of(nodes: &[Value]) -> Vec<Option<u64>> {
    nodes.iter().map(|n| n["p"].as_u64()).collect()
}

fn within(parents: &[Option<u64>], list: usize) -> Vec<bool> {
    let mut under = vec![false; parents.len()];
    for i in list + 1..parents.len() {
        under[i] = parents[i]
            .map(|p| p as usize)
            .is_some_and(|p| p == list || under.get(p) == Some(&true));
    }
    under
}

/// The kinds of node `covers` tells apart, from a `cls` already read.
const OTHER: u8 = 0;
const LIST: u8 = 1;
const ROW: u8 = 2;
const TEXT: u8 = 3;
const KEYBOARD: u8 = 4;

fn kind_code(kind: &str) -> u8 {
    match kind {
        "Table" | "CollectionView" | "ScrollView" => LIST,
        "Button" | "Link" | "Switch" => ROW,
        "StaticText" => TEXT,
        "Keyboard" => KEYBOARD,
        _ => OTHER,
    }
}

/// The lists of a runner's snapshot with text over their rows.
///
/// A list of 2,710 rows asked for each node's kind twice over and for its parent once more, so the kind and the parent
/// are read once for the whole screen; the name and the frame a row's own search wants are read as the search reaches
/// the row, because a screen of a list and its text over it holds few rows that are candidates and thousands that are
/// not.
pub fn covers(reply: &Value) -> Vec<Cover> {
    let Some(nodes) = reply["nodes"].as_array() else {
        return Vec::new();
    };
    let Some(screen) = nodes.first().map(frame) else {
        return Vec::new();
    };
    let kinds: Vec<u8> = nodes.iter().map(|n| kind_code(kind(n))).collect();
    let lists = (0..nodes.len()).any(|i| kinds[i] == LIST && visible(&nodes[i]));
    if !lists {
        return Vec::new();
    }
    let parents = parents_of(nodes);
    let keys_top = (0..nodes.len())
        .filter(|&i| kinds[i] == KEYBOARD || nodes[i]["id"] == "inputView")
        .map(|i| frame(&nodes[i])[1])
        .fold(screen[3], f64::min);
    let clear = [screen[0], screen[1], screen[2], keys_top];
    let mut found = Vec::new();
    for list in 0..nodes.len() {
        if kinds[list] != LIST || !visible(&nodes[list]) {
            continue;
        }
        let seen = frame(&nodes[list]);
        let under = within(&parents, list);
        let of = |wanted: &[u8]| -> Vec<usize> {
            (0..nodes.len())
                .filter(|&i| {
                    let n = &nodes[i];
                    under[i]
                        && wanted.contains(&kinds[i])
                        && visible(n)
                        && named(n)
                        && inside(frame(n), clear)
                })
                .collect()
        };
        let mut rows = of(&[ROW]);
        if rows.len() < 2 {
            rows = of(&[ROW, TEXT]);
        }
        if rows.len() < 2 {
            continue;
        }
        let over = (list + 1..nodes.len()).find(|&i| {
            let n = &nodes[i];
            parents[i] == parents[list]
                && kinds[i] == TEXT
                && visible(n)
                && named(n)
                && inside(frame(n), seen)
                && rows.iter().any(|&r| meet(frame(&nodes[r]), frame(n)))
        });
        let Some(text) = over else {
            continue;
        };
        let mut sample = vec![rows[0], rows[rows.len() / 2], rows[rows.len() - 1]];
        sample.dedup();
        found.push(Cover {
            list,
            text,
            rows: sample,
        });
    }
    found
}

/// Takes the list of `cover` off the screen when XCTest says the text over it is visible and none of the rows asked
/// about is. `shown` answers [`Cover::ask`] in its order.
pub fn hide(reply: &mut Value, cover: &Cover, shown: &[bool]) {
    if shown.len() != cover.ask().len() || !shown[0] || shown[1..].contains(&true) {
        return;
    }
    let Some(nodes) = reply["nodes"].as_array_mut() else {
        return;
    };
    let under = within(&parents_of(nodes), cover.list);
    for (i, n) in nodes.iter_mut().enumerate() {
        if (i == cover.list || under[i])
            && let Some(f) = n["f"].as_str()
        {
            n["f"] = f.replace(['v', 'V'], "").into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phonedriver_core::geometry::Size;
    use serde_json::json;

    /// Settings' search with no results on an iOS 26.5 Simulator, with XCTest's visibility attribute for each node.
    fn no_results() -> Value {
        serde_json::from_str(include_str!("../tests/fixtures/runner/no_results.json")).unwrap()
    }

    fn labels(reply: &Value) -> Vec<String> {
        let tree = crate::map::raw_tree(reply.clone(), Size { w: 402.0, h: 874.0 }).unwrap();
        phonedriver_core::prune::prune(&tree)
            .into_iter()
            .filter_map(|n| n.label)
            .collect()
    }

    #[test]
    fn rows_under_a_search_with_no_results_are_not_shown() {
        let mut reply = no_results();
        assert!(labels(&reply).iter().any(|l| l == "General"));
        let found = covers(&reply);
        assert_eq!(found.len(), 1, "{found:?}");
        let ask = found[0].ask();
        let name = |i: usize| {
            reply["nodes"][i]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        };
        assert_eq!(name(ask[0]), "No Results for “zzqxv”");
        assert_eq!(ask.len(), 4, "the text and three rows");
        let shown: Vec<bool> = ask.iter().map(|&i| reply["shown"][i] == 1).collect();
        hide(&mut reply, &found[0], &shown);
        let after = labels(&reply);
        assert!(
            after.iter().any(|l| l.starts_with("No Results")),
            "{after:?}"
        );
        for hidden in ["General", "Passcode", "Camera"] {
            assert!(
                !after.iter().any(|l| l == hidden),
                "{hidden} is still shown: {after:?}"
            );
        }
    }

    /// A list with nothing over its rows is asked nothing, so XCTest is never asked for the visibility of a long
    /// list's rows on a screen that hides nothing.
    #[test]
    fn a_list_with_no_text_over_its_rows_is_left_alone() {
        let reply = json!({"nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeTable", "b": [0, 62, 402, 874], "f": "vVeS"},
            {"p": 1, "cls": "XCUIElementTypeCell", "b": [0, 100, 402, 140], "f": "vVe"},
            {"p": 2, "cls": "XCUIElementTypeButton", "text": "General", "b": [16, 100, 386, 140], "f": "vVe"},
            {"p": 1, "cls": "XCUIElementTypeCell", "b": [0, 140, 402, 180], "f": "vVe"},
            {"p": 4, "cls": "XCUIElementTypeButton", "text": "Camera", "b": [16, 140, 386, 180], "f": "vVe"}
        ]});
        assert_eq!(covers(&reply), Vec::new());
    }

    /// A form's rows are text alone and a list of them is still a list with text over it: the rows asked about widen
    /// to `StaticText` when a few texts make no button, no link and no switch.
    #[test]
    fn a_list_of_texts_alone_has_a_cover_and_asks_about_its_text_first() {
        let reply = json!({"nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeTable", "b": [0, 62, 402, 874], "f": "vVeS"},
            {"p": 1, "cls": "XCUIElementTypeCell", "b": [0, 100, 402, 140], "f": "vVe"},
            {"p": 2, "cls": "XCUIElementTypeStaticText", "text": "Alpha", "b": [16, 100, 386, 140], "f": "vVe"},
            {"p": 1, "cls": "XCUIElementTypeCell", "b": [0, 140, 402, 180], "f": "vVe"},
            {"p": 4, "cls": "XCUIElementTypeStaticText", "text": "Beta", "b": [16, 140, 386, 180], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeStaticText", "text": "No Results", "b": [16, 100, 386, 160], "f": "vVe"}
        ]});
        let found = covers(&reply);
        assert_eq!(found.len(), 1, "{found:?}");
        let ask = found[0].ask();
        assert_eq!(ask[0], 6, "the text over the list is asked about first");
        assert_eq!(ask.len(), 3, "the text and the two rows it has");
    }
}
