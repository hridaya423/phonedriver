//! A Simulator screen read through simio's accessibility translator renders the lines the runner's snapshot of the
//! same screen renders, or is left to the runner (decision D156). Each pair of fixtures was captured from one screen
//! of the iOS 26.5 Simulator on 2026-11-28 (`keyboard` on 2026-12-03): the runner's
//! snapshot reply and simio's `tree` reply.

use phonedriver_core::element::Role;
use phonedriver_core::geometry::Size;
use phonedriver_core::prune::prune;
use phonedriver_core::refs::RefTable;
use phonedriver_core::render::{Filters, Header, Rendered};
use phonedriver_ios::map;
use phonedriver_ios::simtree::{self, Unfit};
use serde_json::Value;

const SCREEN: Size = Size { w: 402.0, h: 874.0 };

fn fixture(name: &str, source: &str) -> Value {
    let path = format!(
        "{}/tests/fixtures/axp/{name}.{source}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn rendered(wire: &Value) -> (String, Vec<String>, bool) {
    let tree = map::raw_tree(wire.clone(), SCREEN).unwrap();
    let nodes = prune(&tree);
    let refs = RefTable::default().assign(&tree, &nodes);
    let windows = tree.windows.iter().map(|w| w.kind.clone()).collect();
    let keyboard = tree.nodes.iter().any(|n| n.role == Role::Keyboard);
    let text = Rendered::build(nodes, &refs, Header::default())
        .text(&Filters::default())
        .unwrap();
    (without_refs(&text), windows, keyboard)
}

/// The runner's tree holds a list element for the keyboard screen's collection view, which has no line but takes a
/// ref, so the numbers differ by one; the lines are what the agent reads.
fn without_refs(text: &str) -> String {
    text.lines()
        .map(|l| {
            let indent = l.len() - l.trim_start().len();
            let rest = l.trim_start();
            let rest = rest.strip_prefix('@').map_or(rest, |r| {
                r.trim_start_matches(|c: char| c.is_ascii_alphanumeric())
                    .trim_start()
            });
            format!("{}{rest}", &l[..indent])
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn by_axp(name: &str) -> Result<(String, Vec<String>, bool), Unfit> {
    simtree::translate(&fixture(name, "axp"), false).map(|t| rendered(&t.wire))
}

fn by_runner(name: &str) -> (String, Vec<String>, bool) {
    rendered(&fixture(name, "runner"))
}

fn same(name: &str) {
    let (axp_text, axp_windows, axp_keyboard) =
        by_axp(name).unwrap_or_else(|e| panic!("{name}: {e:?}"));
    let (text, windows, keyboard) = by_runner(name);
    assert_eq!(axp_text, text, "{name}: the lines differ");
    assert_eq!(axp_windows, windows, "{name}: the windows differ");
    assert_eq!(axp_keyboard, keyboard, "{name}: the keyboard differs");
}

#[test]
fn the_testbeds_taps_tab_renders_the_same_lines_through_either_tree() {
    same("taps");
}

#[test]
fn the_testbeds_text_tab_with_the_keyboards_suggestions_renders_the_same_lines_through_either_tree()
{
    same("keyboard");
    let top = |wire: &Value| {
        let tree = map::raw_tree(wire.clone(), SCREEN).unwrap();
        let keyboard = tree.windows.iter().find(|w| w.kind == "input_method");
        keyboard.unwrap().bounds.y
    };
    let axp = simtree::translate(&fixture("keyboard", "axp"), false).unwrap();
    assert_eq!(top(&axp.wire), top(&fixture("keyboard", "runner")));
}

#[test]
fn a_permission_prompt_over_the_home_screen_renders_the_same_lines_through_either_tree() {
    same("alert");
}

/// Settings' root list as simio reads it since it asks for a scroll view's content size (decision D1156), and the lines
/// the runner's snapshot of the same screen printed in the same session (iPhone 17 Pro Simulator, iOS 26.5,
/// 2026-12-04).
#[test]
fn settings_list_cut_off_by_the_screen_renders_the_runners_lines_with_its_pages() {
    let (text, _, keyboard) = by_axp("settings_list").unwrap_or_else(|e| panic!("{e:?}"));
    let runner = r#"text "Settings"
list "2 pages" scrollable↓
  button "Apple Account, Sign in to access your iCloud data, the App Store, Apple services and more."
  button "General"
  button "Accessibility"
  button "Action Button"
  button "Apple Intelligence & Siri"
  button "Camera"
  button "Home Screen & App Library"
  button "Search"
  button "StandBy"
  button "Screen Time"
  button "Passcode"
group "Toolbar"
  searchbox "Search"
    button "Dictate""#;
    assert_eq!(text.trim_end(), runner);
    assert!(!keyboard);
}
