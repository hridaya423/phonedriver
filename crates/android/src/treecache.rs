//! The tree the agent last sent this connection, which its next replies may be told in terms of (decision D636).

use std::sync::{Arc, Mutex};

use phonedriver_core::error::Error;
use phonedriver_core::raw::RawTree;
use serde_json::{Value, json};

use crate::map;

pub(crate) struct Held {
    generation: u64,
    nodes: Vec<Value>,
    tree: RawTree,
}

#[derive(Default)]
pub(crate) struct TreeMemo(Mutex<Option<Arc<Held>>>);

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

fn without_parent(mut node: Value) -> Value {
    if let Some(map) = node.as_object_mut() {
        map.remove("p");
    }
    node
}

fn parsed(
    reply: &Value,
    nodes: &[Value],
    parents: &[Value],
    density: f32,
) -> Result<RawTree, Error> {
    if parents.len() != nodes.len() {
        return Err(unfit("as many parents as nodes"));
    }
    let nodes: Vec<Value> = nodes
        .iter()
        .zip(parents)
        .map(|(node, parent)| {
            let mut node = node.clone();
            node["p"] = parent.clone();
            node
        })
        .collect();
    let mut tree = json!({"windows": reply["windows"], "nodes": nodes});
    if let Some(bar) = reply.get("bar") {
        tree["bar"] = bar.clone();
    }
    map::raw_tree(&tree, density)
}

impl TreeMemo {
    pub(crate) fn held(&self) -> Option<Arc<Held>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(crate) fn request(held: Option<&Held>) -> Value {
        let mut request = json!({"op": "tree"});
        if let Some(held) = held {
            request["have"] = held.generation.into();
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
        let mut held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match taken {
            Ok((tree, new)) => {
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
            (parsed(reply, &nodes, parents, density)?, nodes)
        } else {
            let tree = map::raw_tree(reply, density)?;
            let nodes = reply["nodes"].as_array().cloned().unwrap_or_default();
            (tree, nodes.into_iter().map(without_parent).collect())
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

/// Says in the daemon's log what a reply caught: an app that changes unannounced, and under audit how the tree it
/// stood for compares with a whole one. No tree text is written.
pub(crate) fn report(device: &str, reply: &Value, tree: &RawTree, density: f32) {
    if let Some(apps) = reply.get("distrusted") {
        eprintln!(
            "{device}: {apps} changed its screen with no accessibility event and nothing drawn; its screen is walked on every read from now on"
        );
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
    fn an_unchanged_reply_is_the_tree_already_held() {
        let memo = TreeMemo::default();
        assert_eq!(TreeMemo::request(None), json!({"op": "tree"}));
        let first = memo.accept(None, &full(4, &screen()), 2.0).unwrap();
        let held = memo.held();
        assert_eq!(
            TreeMemo::request(held.as_deref()),
            json!({"op": "tree", "have": 4})
        );
        let again = memo
            .accept(held, &json!({"gen": 4, "same": true}), 2.0)
            .unwrap();
        assert_eq!(again, first);
    }

    #[test]
    fn a_patched_tree_is_the_tree_a_whole_reply_would_have_given() {
        let memo = TreeMemo::default();
        memo.accept(None, &full(4, &screen()), 2.0).unwrap();
        let mut changed = screen();
        changed.insert(1, node(0, "a banner that arrived"));
        changed[3] = node(2, "inside the first row, later");
        changed[2] = node(0, "first row of the list");
        changed[4] = node(0, "second row of the list");
        let mut fresh = full(5, &changed);
        fresh.as_object_mut().unwrap().remove("bar");
        let patch = json!({"gen": 5, "from": 4, "windows": fresh["windows"],
            "patch": [[0, 1], without_parent(changed[1].clone()), [1, 1], without_parent(changed[3].clone()), [3, 1]],
            "p": [-1, 0, 0, 2, 0]});
        let patched = memo.accept(memo.held(), &patch, 2.0).unwrap();
        assert_eq!(patched, map::raw_tree(&fresh, 2.0).unwrap());
        let held = memo.held();
        let after = memo
            .accept(held, &json!({"gen": 5, "same": true}), 2.0)
            .unwrap();
        assert_eq!(after, patched);
    }

    #[test]
    fn a_reply_that_does_not_fit_is_an_error_and_the_next_read_asks_for_the_whole_tree() {
        let broken = [
            json!({"gen": 9, "same": true}),
            json!({"gen": 5, "from": 3, "windows": [], "patch": [[0, 1]], "p": [-1]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [[3, 2]], "p": [-1, 0]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [[0, 2]], "p": [-1]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [[18446744073709551615u64, 2]], "p": [-1, 0]}),
            json!({"gen": 5, "from": 4, "windows": [], "patch": [7], "p": [-1]}),
        ];
        for reply in broken {
            let memo = TreeMemo::default();
            memo.accept(None, &full(4, &screen()), 2.0).unwrap();
            let e = memo.accept(memo.held(), &reply, 2.0).unwrap_err();
            assert!(matches!(e, Error::Transport { .. }), "{reply}: {e:?}");
            assert!(memo.held().is_none(), "{reply}");
        }
    }

    #[test]
    fn a_late_reply_does_not_replace_a_newer_tree() {
        let memo = TreeMemo::default();
        memo.accept(None, &full(6, &screen()), 2.0).unwrap();
        memo.accept(None, &full(5, &screen()[..1]), 2.0).unwrap();
        assert_eq!(TreeMemo::request(memo.held().as_deref())["have"], json!(6));
    }
}
