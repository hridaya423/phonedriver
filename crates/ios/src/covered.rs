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

fn within(nodes: &[Value], list: usize) -> Vec<bool> {
    let mut under = vec![false; nodes.len()];
    for i in list + 1..nodes.len() {
        under[i] = nodes[i]["p"]
            .as_u64()
            .map(|p| p as usize)
            .is_some_and(|p| p == list || under.get(p) == Some(&true));
    }
    under
}

/// The lists of a runner's snapshot with text over their rows.
pub fn covers(reply: &Value) -> Vec<Cover> {
    let Some(nodes) = reply["nodes"].as_array() else {
        return Vec::new();
    };
    let Some(screen) = nodes.first().map(frame) else {
        return Vec::new();
    };
    let keys_top = nodes
        .iter()
        .filter(|n| kind(n) == "Keyboard" || n["id"] == "inputView")
        .map(|n| frame(n)[1])
        .fold(screen[3], f64::min);
    let clear = [screen[0], screen[1], screen[2], keys_top];
    let mut found = Vec::new();
    for (list, l) in nodes.iter().enumerate() {
        if !matches!(kind(l), "Table" | "CollectionView" | "ScrollView") || !visible(l) {
            continue;
        }
        let under = within(nodes, list);
        let of = |wanted: &[&str]| -> Vec<usize> {
            (0..nodes.len())
                .filter(|&i| {
                    let n = &nodes[i];
                    under[i]
                        && wanted.contains(&kind(n))
                        && visible(n)
                        && named(n)
                        && inside(frame(n), clear)
                })
                .collect()
        };
        let mut rows = of(&["Button", "Link", "Switch"]);
        if rows.len() < 2 {
            rows = of(&["Button", "Link", "Switch", "StaticText"]);
        }
        if rows.len() < 2 {
            continue;
        }
        let over = (list + 1..nodes.len()).find(|&i| {
            let n = &nodes[i];
            n["p"] == l["p"]
                && kind(n) == "StaticText"
                && visible(n)
                && named(n)
                && inside(frame(n), frame(l))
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
    let under = within(nodes, cover.list);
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

    #[test]
    fn one_row_xctest_calls_visible_keeps_the_whole_list() {
        let mut reply = no_results();
        let found = covers(&reply);
        let before = labels(&reply);
        hide(&mut reply, &found[0], &[true, false, true, false]);
        hide(&mut reply, &found[0], &[false, false, false, false]);
        hide(&mut reply, &found[0], &[]);
        assert_eq!(labels(&reply), before);
    }

    #[test]
    fn a_list_with_nothing_over_its_rows_is_not_asked_about() {
        let node = |p: i32, cls: &str, text: &str, b: [f32; 4]| json!({"p": p, "cls": format!("XCUIElementType{cls}"), "text": text, "b": b, "f": "vVe"});
        let reply = json!({"nodes": [
            node(-1, "Application", "App", [0.0, 0.0, 402.0, 874.0]),
            node(0, "Table", "", [0.0, 100.0, 402.0, 700.0]),
            node(1, "Button", "One", [0.0, 100.0, 402.0, 150.0]),
            node(1, "Button", "Two", [0.0, 150.0, 402.0, 200.0]),
            node(0, "StaticText", "A title above the list", [0.0, 50.0, 402.0, 90.0]),
            node(0, "StaticText", "A note below the rows", [0.0, 600.0, 402.0, 620.0]),
            node(0, "NavigationBar", "", [0.0, 100.0, 402.0, 150.0]),
            node(6, "StaticText", "A bar's own title", [0.0, 100.0, 402.0, 150.0]),
        ]});
        assert_eq!(covers(&reply), []);
    }
}
