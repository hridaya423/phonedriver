//! The tree the agent last sent this connection, which its next replies may be told in terms of (decision D636).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use phonedriver_core::error::Error;
use phonedriver_core::raw::RawTree;
use serde_json::{Value, json};

use crate::map;

pub(crate) struct Held {
    generation: u64,
    /// The nodes as the last reply said them, each with the `p` it had then: a patch lists the parent of every node,
    /// so that `p` is only where the next rebuild writes, and it is there to write over.
    nodes: Vec<Value>,
    tree: RawTree,
}

#[derive(Default)]
pub(crate) struct TreeMemo {
    held: Mutex<Option<Arc<Held>>>,
    looking: AtomicBool,
    acted: AtomicBool,
    walk_once: AtomicBool,
    remarks: Mutex<Vec<String>>,
}

fn unfit(detail: &str) -> Error {
    Error::Transport {
        detail: format!("the agent sent a tree patch that does not fit: {detail}"),
    }
}

/// The nodes a patch describes: each item is `[start, count]`, that run of `base`, or a node of its own.
fn rebuild(base: &[Value], patch: &Value) -> Result<Vec<Value>, Error> {
    let items = patch.as_array().ok_or_else(|| unfit("no patch"))?;
    let mut nodes = Vec::with_capacity(base.len());
    for item in items {
        match item {
            Value::Array(run) => {
                let at = |i: usize| run.get(i).and_then(Value::as_u64).map(|v| v as usize);
                let (start, count) = at(0)
                    .zip(at(1))
                    .ok_or_else(|| unfit("a run is two numbers"))?;
                let run = start
                    .checked_add(count)
                    .and_then(|end| base.get(start..end))
                    .ok_or_else(|| unfit("a run outside the tree held"))?;
                nodes.extend_from_slice(run);
            }
            Value::Object(_) => nodes.push(item.clone()),
            _ => return Err(unfit("an item is a run or a node")),
        }
    }
    Ok(nodes)
}

/// The tree a patch's nodes stand for, parsed as a whole reply of the same screen would be: the reply's windows,
/// bar and cut, and the nodes with the parent the reply lists for each. The nodes leave here as the next patch of
/// them must find them.
fn parsed(
    reply: &Value,
    mut nodes: Vec<Value>,
    parents: &[Value],
    density: f32,
) -> Result<(RawTree, Vec<Value>), Error> {
    if parents.len() != nodes.len() {
        return Err(unfit("as many parents as nodes"));
    }
    for (node, parent) in nodes.iter_mut().zip(parents) {
        match node.get_mut("p") {
            Some(slot) => slot.clone_from(parent),
            None => node["p"] = parent.clone(),
        }
    }
    let mut tree = json!({"windows": reply["windows"]});
    tree["nodes"] = Value::Array(nodes);
    for key in ["bar", "cut"] {
        if let Some(value) = reply.get(key) {
            tree[key] = value.clone();
        }
    }
    let parsed = map::raw_tree(&tree, density)?;
    let nodes = match tree["nodes"].take() {
        Value::Array(nodes) => nodes,
        _ => Vec::new(),
    };
    Ok((parsed, nodes))
}

impl TreeMemo {
    pub(crate) fn held(&self) -> Option<Arc<Held>> {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// A call that can act may have changed what nothing on the device will announce, so the next call that looks has
    /// its reads walked until one is answered (decisions D640, D1102). They still name the tree held, so the answer
    /// can be `same` or a patch.
    pub(crate) fn call_begins(&self, only_looks: bool) {
        if !only_looks {
            self.acted.store(true, Ordering::SeqCst);
        } else if self.acted.swap(false, Ordering::SeqCst) {
            self.walk_once.store(true, Ordering::SeqCst);
        }
        self.looking.store(only_looks, Ordering::SeqCst);
    }

    pub(crate) fn take_remarks(&self) -> Vec<String> {
        std::mem::take(&mut *self.remarks.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// `fresh` has the agent walk even when it could say `same`: so for every read but those of a call that only
    /// looks.
    pub(crate) fn request(&self, held: Option<&Held>) -> Value {
        let mut request = json!({"op": "tree"});
        if let Some(held) = held {
            request["have"] = held.generation.into();
        }
        if !self.looking.load(Ordering::SeqCst) || self.walk_once.load(Ordering::SeqCst) {
            request["fresh"] = true.into();
        }
        if auditing() {
            request["audit"] = true.into();
        }
        request
    }

    /// The tree a reply to a `tree` request naming `base` stands for. A reply that does not fit forgets what was
    /// held, so the next read asks for the whole tree.
    pub(crate) fn accept(
        &self,
        base: Option<Arc<Held>>,
        reply: &Value,
        density: f32,
    ) -> Result<RawTree, Error> {
        let taken = Self::take(base.as_deref(), reply, density);
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        match taken {
            Ok((tree, new)) => {
                self.walk_once.store(false, Ordering::SeqCst);
                if let Some(new) = new
                    && held.as_ref().is_none_or(|h| h.generation < new.generation)
                {
                    *held = Some(Arc::new(new));
                }
                Ok(tree)
            }
            Err(e) => {
                *held = None;
                Err(e)
            }
        }
    }

    fn take(
        base: Option<&Held>,
        reply: &Value,
        density: f32,
    ) -> Result<(RawTree, Option<Held>), Error> {
        let generation = reply["gen"].as_u64();
        if reply["same"] == true {
            let base = base
                .filter(|b| Some(b.generation) == generation)
                .ok_or_else(|| unfit("unchanged from a tree that is not held"))?;
            return Ok((base.tree.clone(), None));
        }
        let (tree, nodes) = if let Some(patch) = reply.get("patch") {
            let base = base
                .filter(|b| Some(b.generation) == reply["from"].as_u64())
                .ok_or_else(|| unfit("a patch of a tree that is not held"))?;
            let nodes = rebuild(&base.nodes, patch)?;
            let parents = reply["p"].as_array().ok_or_else(|| unfit("no parents"))?;
            parsed(reply, nodes, parents, density)?
        } else {
            let tree = map::raw_tree(reply, density)?;
            let nodes = reply["nodes"].as_array().cloned().unwrap_or_default();
            (tree, nodes)
        };
        let new = generation.map(|generation| Held {
            generation,
            nodes,
            tree: tree.clone(),
        });
        Ok((tree, new))
    }
}

/// `PHONEDRIVER_TREE_AUDIT` has every reply come with a whole walk of the same moment, to count the answers that
/// differ from it.
fn auditing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PHONEDRIVER_TREE_AUDIT").is_some())
}

/// Keeps what a reply caught, an app that changes unannounced, as a remark for the call's trace, and says it in the
/// daemon's log; under audit the log also says how the tree the reply stood for compares with a whole one. No tree
/// text is written.
pub(crate) fn report(memo: &TreeMemo, device: &str, reply: &Value, tree: &RawTree, density: f32) {
    let apps: Vec<&str> = reply["distrusted"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !apps.is_empty() {
        let remark = format!(
            "{} changed the screen with no accessibility event and nothing drawn; every read of it is walked from now on",
            apps.join(", ")
        );
        eprintln!("{device}: {remark}");
        memo.remarks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(remark);
    }
    let Some(whole) = reply.get("audit") else {
        return;
    };
    let kind = if reply["same"] == true {
        "same"
    } else if reply.get("patch").is_some() {
        "patch"
    } else {
        "whole"
    };
    let verdict = match map::raw_tree(whole, density) {
        Ok(whole) if whole == *tree => "match",
        _ if reply["audit_stirred"] == true => "raced",
        _ => "MISMATCH",
    };
    eprintln!(
        "{device}: tree audit {kind} {verdict} ({} nodes)",
        tree.nodes.len()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(parent: i64, text: &str) -> Value {
        json!({"p": parent, "w": 1, "cls": "android.widget.TextView", "text": text,
               "b": [0, 0, 100, 40], "f": "vVe", "n": text})
    }

    fn full(generation: u64, nodes: &[Value]) -> Value {
        json!({"gen": generation, "bar": 142,
               "windows": [{"id": 1, "type": "application", "package": "a.b", "layer": 0, "bounds": [0, 0, 1080, 2424]}],
               "nodes": nodes})
    }

    fn screen() -> Vec<Value> {
        vec![
            node(-1, "root"),
            node(0, "first row of the list"),
            node(1, "inside the first row"),
            node(0, "second row of the list"),
        ]
    }

    #[test]
    fn every_patch_the_agent_planner_wrote_rebuilds_its_list() {
        let cases = include_str!("../tests/fixtures/tree_patches.jsonl");
        let mut count = 0;
        for line in cases.lines() {
            let case: Value = serde_json::from_str(line).unwrap();
            let old = case["old"].as_array().unwrap();
            let now = case["now"].as_array().unwrap();
            assert_eq!(&rebuild(old, &case["patch"]).unwrap(), now);
            count += 1;
        }
        assert!(count >= 20, "{count} cases");
    }

    #[test]
    fn a_reply_that_does_not_fit_is_an_error_and_the_next_read_asks_for_the_whole_tree() {
        let broken = [
            json!({"gen": 9, "same": true}),
            json!({"gen": 5, "from": 3, "windows": [], "patch": [[0, 1]], "p": [-1]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [[3, 2]], "p": [-1, 0]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [[0, 2]], "p": [-1]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [[18446744073709551615u64, 2]], "p": [-1, 0]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [[0, 18446744073709551615u64]], "p": [-1, 0]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [7], "p": [-1]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": 7, "p": [-1]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [[0, 1]]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [[0, 1]], "p": 7}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [[0, 2]], "p": [-1, 0, 1]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [[0, 1]], "p": [0]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [[0, 1]], "p": [1]}),
        ];
        for reply in broken {
            let memo = TreeMemo::default();
            memo.accept(None, &full(4, &screen()), 2.0).unwrap();
            let e = memo.accept(memo.held(), &reply, 2.0).unwrap_err();
            assert!(matches!(e, Error::Transport { .. }), "{reply}: {e:?}");
            assert!(memo.held().is_none(), "{reply}");
        }
    }

    /// A patch reply of `whole`, as the agent writes one: its windows and bar, the runs it lists and every parent.
    fn patch_of(whole: &Value, from: u64, patch: Value, parents: Vec<Value>) -> Value {
        let mut reply = json!({"gen": from + 1, "from": from, "patch": patch, "p": parents,
                               "windows": whole["windows"]});
        for key in ["bar", "cut"] {
            if let Some(value) = whole.get(key) {
                reply[key] = value.clone();
            }
        }
        reply
    }

    /// Screens the agent was recorded saying, so a patch of each stands for the tree its whole reply did.
    const SCREENS: [(&str, &str); 5] = [
        (
            "real settings",
            include_str!("../../core/tests/fixtures/android/real_settings_main.json"),
        ),
        (
            "honor wikipedia",
            include_str!("../../core/tests/fixtures/android/honor_wikipedia_main.json"),
        ),
        (
            "hn front page",
            include_str!("../../core/tests/fixtures/android/hn_front_page.json"),
        ),
        (
            "chrome fixed bar",
            include_str!("../../core/tests/fixtures/android/chrome_fixed_bar.json"),
        ),
        (
            "flutter form",
            include_str!("../../core/tests/fixtures/android/flutter_form.json"),
        ),
    ];

    #[test]
    fn a_patch_of_a_recorded_screen_parses_to_the_tree_its_whole_reply_parsed_to() {
        for (name, json) in SCREENS {
            let mut whole: Value = serde_json::from_str(json).unwrap();
            whole["gen"] = 1.into();
            let density = whole["density"].as_f64().unwrap_or(2.625) as f32;
            let nodes = whole["nodes"].as_array().unwrap().clone();
            let parents: Vec<Value> = nodes.iter().map(|n| n["p"].clone()).collect();
            let memo = TreeMemo::default();
            let want = memo.accept(None, &whole, density).unwrap();
            for held in 2..4 {
                let patch = patch_of(&whole, held - 1, json!([[0, nodes.len()]]), parents.clone());
                let got = memo.accept(memo.held(), &patch, density).unwrap();
                assert_eq!(got, want, "{name}, generation {held}");
            }
            let replaced = nodes.len() / 2;
            let mut edited = nodes.clone();
            edited[replaced]["desc"] = json!("changed");
            let mut again = whole.clone();
            again["nodes"] = Value::Array(edited.clone());
            again["gen"] = 4.into();
            let want = TreeMemo::default().accept(None, &again, density).unwrap();
            let plan = json!([
                [0, replaced],
                edited[replaced],
                [replaced + 1, nodes.len() - replaced - 1]
            ]);
            let patch = patch_of(&again, 3, plan, parents.clone());
            let got = memo.accept(memo.held(), &patch, density).unwrap();
            assert_eq!(got, want, "{name}, one node replaced");
        }
    }

    /// A patch lists the parent of every node: the ones it lists are the ones the tree gets, not those of the walk
    /// the runs come from, which the host keeps only to rebuild them.
    #[test]
    fn a_patch_takes_the_parents_it_lists_not_those_of_the_walk_it_patches() {
        let memo = TreeMemo::default();
        memo.accept(None, &full(1, &screen()), 2.0).unwrap();
        for (round, parents) in [[-1, 0, 0, 0], [-1, 0, 1, 0]].into_iter().enumerate() {
            let once = [
                node(-1, "root"),
                node(0, "first row of the list"),
                node(parents[2], "inside the first row"),
                node(0, "second row of the list"),
            ];
            let whole = full(round as u64 + 20, &once);
            let want = TreeMemo::default().accept(None, &whole, 2.0).unwrap();
            let patch = patch_of(
                &whole,
                round as u64 + 1,
                json!([[0, 4]]),
                parents.iter().map(|p| json!(p)).collect(),
            );
            let got = memo.accept(memo.held(), &patch, 2.0).unwrap();
            assert_eq!(got, want, "round {round}");
            assert_eq!(got.nodes[2].parent, usize::try_from(parents[2]).ok());
        }
    }

    #[test]
    fn a_read_may_rest_on_an_earlier_walk_only_while_a_call_that_looks_runs() {
        let memo = TreeMemo::default();
        let asked = |memo: &TreeMemo| memo.request(memo.held().as_deref());
        assert_eq!(asked(&memo), json!({"op": "tree", "fresh": true}));
        memo.accept(None, &full(4, &screen()), 2.0).unwrap();
        memo.call_begins(true);
        assert_eq!(asked(&memo), json!({"op": "tree", "have": 4}));
        memo.call_begins(true);
        assert_eq!(asked(&memo), json!({"op": "tree", "have": 4}));
        memo.call_begins(false);
        assert_eq!(
            asked(&memo),
            json!({"op": "tree", "have": 4, "fresh": true})
        );
        memo.call_begins(true);
        assert_eq!(
            asked(&memo),
            json!({"op": "tree", "have": 4, "fresh": true}),
            "the first read after a call that acted is walked, and may come as a patch of the tree held"
        );
        memo.accept(memo.held(), &json!({"gen": 4, "same": true}), 2.0)
            .unwrap();
        assert_eq!(asked(&memo), json!({"op": "tree", "have": 4}));
    }

    #[test]
    fn a_late_reply_does_not_replace_a_newer_tree() {
        let memo = TreeMemo::default();
        memo.accept(None, &full(6, &screen()), 2.0).unwrap();
        memo.accept(None, &full(5, &screen()[..1]), 2.0).unwrap();
        assert_eq!(memo.request(memo.held().as_deref())["have"], json!(6));
    }
}
